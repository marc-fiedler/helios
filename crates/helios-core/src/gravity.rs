//! Gravity's read-only catalog: Agents, Skills and MCP Tools (docs/INTEGRATIONS.md §2).
//!
//! Every call runs with the requesting user's key, so Helios never widens what a user can see.
//! [`CachedCatalog`] adds a short per-user TTL cache on top of any [`Catalog`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use helios_proto::gravity::v1 as pb;
use pb::agent_catalog_client::AgentCatalogClient;
use pb::identity_client::IdentityClient;
use pb::mcp_tool_catalog_client::McpToolCatalogClient;
use pb::skill_catalog_client::SkillCatalogClient;
use sha2::{Digest, Sha256};
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request, Status};

use crate::auth::Caller;
use crate::config::Secret;
use crate::error::{Error, Result};

const GET_DEADLINE: Duration = Duration::from_secs(5);
const SEARCH_DEADLINE: Duration = Duration::from_secs(10);
const NEGATIVE_TTL: Duration = Duration::from_secs(10);
const MAX_AGENTS_LISTED: usize = 1000;
const PAGE_SIZE: i32 = 200;
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const MAX_PICTURE: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemMeta {
    pub id: String,
    pub name: String,
    pub description: String,
    pub visibility: String,
    pub version: i32,
    pub creator: String,
    /// Unix seconds.
    pub created_at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Agent {
    pub meta: ItemMeta,
    pub system_prompt: String,
    /// `(name, description)` of the attached Skills.
    pub skills: Vec<(String, String)>,
    /// Public path of the picture on Gravity's web host, when the Agent has one.
    pub image_path: Option<String>,
    /// Served from the cache.
    pub cached: bool,
}

#[derive(Debug, Clone)]
pub struct Picture {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct McpTool {
    pub meta: ItemMeta,
    /// JSON document describing an MCP server.
    pub body: String,
    pub nebula_references: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Skill {
    pub meta: ItemMeta,
    pub body: String,
}

/// The Gravity user behind an access key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    /// Gravity's stable user id: what projects belong to.
    pub user_id: i64,
    pub username: String,
    pub entitlements: Vec<String>,
    /// Sees every user's projects and conversations.
    pub is_admin: bool,
}

/// An item addressed by id or by (case-insensitive) name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ItemKey {
    Id(String),
    Name(String),
}

impl ItemKey {
    /// A UUID is an id; anything else is a name.
    pub fn parse(value: &str) -> Self {
        if uuid::Uuid::parse_str(value).is_ok() { Self::Id(value.to_string()) } else { Self::Name(value.to_string()) }
    }

    pub fn value(&self) -> &str {
        match self {
            Self::Id(v) | Self::Name(v) => v,
        }
    }
}

#[async_trait]
pub trait Catalog: Send + Sync {
    /// Who the access key belongs to, with their current entitlements.
    async fn identity(&self, caller: &Caller) -> Result<Identity>;
    async fn get_agent(&self, caller: &Caller, key: &ItemKey) -> Result<Agent>;
    /// All Agents visible to the caller (metadata only).
    async fn list_agents(&self, caller: &Caller) -> Result<Vec<Agent>>;
    /// Name/description matches (metadata only).
    async fn discover_mcp_tools(&self, caller: &Caller, query: &str, limit: usize) -> Result<Vec<ItemMeta>>;
    async fn get_mcp_tool(&self, caller: &Caller, name: &str) -> Result<McpTool>;
    async fn get_skill(&self, caller: &Caller, name: &str) -> Result<Skill>;
    /// The bytes behind an [`Agent::image_path`]. Only call it for an Agent the caller may see.
    async fn picture(&self, path: &str) -> Result<Picture>;
    /// Whether the service accepts connections.
    async fn reachable(&self) -> bool;
}

pub struct GrpcCatalog {
    endpoint: Endpoint,
    channel: Channel,
    snakenet_token: Secret,
    web_url: String,
    http: reqwest::Client,
}

fn meta(m: Option<pb::ItemMetadata>) -> ItemMeta {
    let m = m.unwrap_or_default();
    ItemMeta {
        id: m.id,
        name: m.name,
        description: m.description,
        visibility: m.visibility,
        version: m.published_version,
        creator: m.creator,
        created_at: m.created_at.map_or(0, |t| t.seconds),
    }
}

fn agent(a: pb::Agent) -> Agent {
    Agent {
        meta: meta(a.metadata),
        system_prompt: a.system_prompt,
        skills: a.skills.into_iter().map(|s| (s.name, s.description)).collect(),
        image_path: a.image.map(|i| i.path).filter(|p| !p.is_empty()),
        cached: false,
    }
}

fn map_status(status: Status) -> Error {
    match status.code() {
        Code::Unauthenticated => Error::InvalidAccessKey("Gravity did not accept the access key".into()),
        Code::PermissionDenied => Error::PermissionDenied("this user has no entitlements in Gravity".into()),
        Code::NotFound => Error::NotFound("not found in Gravity or not visible to this access key".into()),
        code => Error::Upstream(format!("Gravity call failed: {code:?}")),
    }
}

fn transient(status: &Status) -> bool {
    matches!(status.code(), Code::Unavailable | Code::DeadlineExceeded)
}

impl GrpcCatalog {
    /// Connects lazily: Helios starts even while Gravity is down.
    pub fn new(url: &str, snakenet_token: Secret) -> Result<Self> {
        let endpoint = Endpoint::from_shared(url.to_string())
            .map_err(|_| Error::Config(format!("HELIOS_GRAVITY_GRPC_URL is not a valid URL: {url}")))?
            .connect_timeout(Duration::from_secs(3));
        let channel = endpoint.connect_lazy();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(SEARCH_DEADLINE)
            .build()
            .map_err(|e| Error::Config(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self { endpoint, channel, snakenet_token, web_url: "http://localhost:8000".into(), http })
    }

    /// Gravity's web host, which serves the Agent pictures (gRPC only names them).
    pub fn with_web_url(mut self, url: &str) -> Self {
        self.web_url = url.trim_end_matches('/').to_string();
        self
    }

    fn request<T>(&self, caller: &Caller, message: T, deadline: Duration) -> Result<Request<T>> {
        let mut request = Request::new(message);
        request.set_timeout(deadline);
        let token = caller.snakenet_token.as_ref().unwrap_or(&self.snakenet_token);
        let token = token.expose().parse().map_err(|_| {
            Error::Config("HELIOS_SNAKENET_TOKEN contains characters gRPC metadata cannot carry".into())
        })?;
        let key = caller
            .access_key
            .expose()
            .parse()
            .map_err(|_| Error::InvalidAccessKey("the access key contains invalid characters".into()))?;
        request.metadata_mut().insert("x-snakenet-token", token);
        request.metadata_mut().insert("x-access-key", key);
        Ok(request)
    }

    fn agents(&self) -> AgentCatalogClient<Channel> {
        AgentCatalogClient::new(self.channel.clone()).max_decoding_message_size(MAX_MESSAGE)
    }

    fn tools(&self) -> McpToolCatalogClient<Channel> {
        McpToolCatalogClient::new(self.channel.clone()).max_decoding_message_size(MAX_MESSAGE)
    }
}

/// Run a call, retrying once when Gravity is briefly unavailable.
macro_rules! with_retry {
    ($self:ident, $caller:ident, $client:expr, $method:ident, $message:expr, $deadline:expr) => {{
        let message = $message;
        let mut attempt = 0;
        loop {
            let request = $self.request($caller, message.clone(), $deadline)?;
            match $client.$method(request).await {
                Ok(response) => break response.into_inner(),
                Err(status) if attempt == 0 && transient(&status) => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Err(status) => return Err(map_status(status)),
            }
        }
    }};
}

fn get_request(key: &ItemKey) -> pb::GetRequest {
    use pb::get_request::Key;
    pb::GetRequest {
        key: Some(match key {
            ItemKey::Id(id) => Key::Id(id.clone()),
            ItemKey::Name(name) => Key::Name(name.clone()),
        }),
    }
}

#[async_trait]
impl Catalog for GrpcCatalog {
    async fn identity(&self, caller: &Caller) -> Result<Identity> {
        let mut client = IdentityClient::new(self.channel.clone()).max_decoding_message_size(MAX_MESSAGE);
        let user = with_retry!(self, caller, client, who_am_i, pb::WhoAmIRequest {}, GET_DEADLINE);
        let is_admin = user.is_admin || user.entitlements.iter().any(|e| e == "admin");
        Ok(Identity { user_id: user.id, username: user.username, entitlements: user.entitlements, is_admin })
    }

    async fn get_agent(&self, caller: &Caller, key: &ItemKey) -> Result<Agent> {
        Ok(agent(with_retry!(self, caller, self.agents(), get, get_request(key), GET_DEADLINE)))
    }

    async fn list_agents(&self, caller: &Caller) -> Result<Vec<Agent>> {
        let mut all = Vec::new();
        loop {
            let message =
                pb::SearchRequest { query: String::new(), page_size: PAGE_SIZE, page_offset: all.len() as i32 };
            let page = with_retry!(self, caller, self.agents(), search, message, SEARCH_DEADLINE);
            let received = page.agents.len();
            all.extend(page.agents.into_iter().map(agent));
            if received == 0 || all.len() >= page.total_count.max(0) as usize || all.len() >= MAX_AGENTS_LISTED {
                all.truncate(MAX_AGENTS_LISTED);
                return Ok(all);
            }
        }
    }

    async fn discover_mcp_tools(&self, caller: &Caller, query: &str, limit: usize) -> Result<Vec<ItemMeta>> {
        let message = pb::SearchRequest { query: query.to_string(), page_size: limit as i32, page_offset: 0 };
        let page = with_retry!(self, caller, self.tools(), discover, message, SEARCH_DEADLINE);
        Ok(page.tools.into_iter().map(|t| meta(t.metadata)).collect())
    }

    async fn get_mcp_tool(&self, caller: &Caller, name: &str) -> Result<McpTool> {
        let key = ItemKey::Name(name.to_string());
        let tool = with_retry!(self, caller, self.tools(), get, get_request(&key), GET_DEADLINE);
        Ok(McpTool { meta: meta(tool.metadata), body: tool.body, nebula_references: tool.nebula_references })
    }

    async fn get_skill(&self, caller: &Caller, name: &str) -> Result<Skill> {
        let key = ItemKey::Name(name.to_string());
        let mut client = SkillCatalogClient::new(self.channel.clone()).max_decoding_message_size(MAX_MESSAGE);
        let skill = with_retry!(self, caller, client, get, get_request(&key), GET_DEADLINE);
        Ok(Skill { meta: meta(skill.metadata), body: skill.body })
    }

    async fn picture(&self, path: &str) -> Result<Picture> {
        // The path comes from the catalog: only ever a media file on the configured host.
        if !path.starts_with("/media/") || path.contains("..") || path.contains(['?', '#', '\\']) {
            return Err(Error::Upstream("Gravity named an unexpected picture path".into()));
        }
        let failed = |_| Error::Upstream("could not load the picture from Gravity".into());
        let mut response = self.http.get(format!("{}{path}", self.web_url)).send().await.map_err(failed)?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Error::NotFound("the Agent's picture no longer exists".into()));
        }
        if !response.status().is_success() {
            return Err(Error::Upstream(format!("Gravity answered {} for the picture", response.status())));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if !matches!(content_type.as_str(), "image/png" | "image/jpeg") {
            return Err(Error::Upstream("Gravity's picture is not a PNG or JPEG".into()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            if bytes.len() + chunk.len() > MAX_PICTURE {
                return Err(Error::Upstream("Gravity's picture is too large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(Picture { content_type, bytes })
    }

    async fn reachable(&self) -> bool {
        tokio::time::timeout(Duration::from_secs(2), self.endpoint.connect()).await.is_ok_and(|r| r.is_ok())
    }
}

#[derive(Clone)]
enum Cached {
    Identity(Identity),
    Agent(Agent),
    Agents(Vec<Agent>),
    Metas(Vec<ItemMeta>),
    Tool(McpTool),
    Skill(Skill),
    NotFound(String),
}

type CacheKey = (String, &'static str, String);

/// Per-user TTL cache. `NOT_FOUND` is remembered briefly; authentication failures never, so a
/// re-enabled key works at once.
pub struct CachedCatalog {
    inner: Arc<dyn Catalog>,
    ttl: Duration,
    entries: Mutex<HashMap<CacheKey, (Instant, Cached)>>,
}

impl CachedCatalog {
    pub fn new(inner: Arc<dyn Catalog>, ttl: Duration) -> Self {
        Self { inner, ttl, entries: Mutex::new(HashMap::new()) }
    }

    fn lookup(&self, key: &CacheKey) -> Option<Cached> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let (expires, value) = entries.get(key)?;
        (*expires > Instant::now()).then(|| value.clone())
    }

    fn store(&self, key: CacheKey, value: Cached, ttl: Duration) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= 2000 {
            let now = Instant::now();
            entries.retain(|_, (expires, _)| *expires > now);
            if entries.len() >= 2000 {
                entries.clear();
            }
        }
        entries.insert(key, (Instant::now() + ttl, value));
    }

    async fn cached<T>(
        &self,
        key: CacheKey,
        wrap: fn(T) -> Cached,
        unwrap: fn(Cached) -> Option<T>,
        fetch: impl Future<Output = Result<T>> + Send,
    ) -> Result<(T, bool)>
    where
        T: Clone + Send,
    {
        if self.ttl.is_zero() {
            return Ok((fetch.await?, false));
        }
        match self.lookup(&key) {
            Some(Cached::NotFound(message)) => return Err(Error::NotFound(message)),
            Some(value) => {
                if let Some(value) = unwrap(value) {
                    return Ok((value, true));
                }
            }
            None => {}
        }
        match fetch.await {
            Ok(value) => {
                self.store(key, wrap(value.clone()), self.ttl);
                Ok((value, false))
            }
            Err(Error::NotFound(message)) => {
                self.store(key, Cached::NotFound(message.clone()), NEGATIVE_TTL.min(self.ttl));
                Err(Error::NotFound(message))
            }
            Err(e) => Err(e),
        }
    }
}

/// A caller-supplied token is part of the identity of a cache entry: an entry made with a valid
/// token must not answer a request carrying another one.
fn key(caller: &Caller, rpc: &'static str, value: impl Into<String>) -> CacheKey {
    let token = caller.snakenet_token.as_ref().map(|t| hex::encode(Sha256::digest(t.expose())));
    (format!("{}:{}", caller.user_fp, token.unwrap_or_default()), rpc, value.into())
}

#[async_trait]
impl Catalog for CachedCatalog {
    async fn identity(&self, caller: &Caller) -> Result<Identity> {
        let fetch = self.inner.identity(caller);
        let unwrap = |c| match c {
            Cached::Identity(i) => Some(i),
            _ => None,
        };
        Ok(self.cached(key(caller, "identity", ""), Cached::Identity, unwrap, fetch).await?.0)
    }

    async fn get_agent(&self, caller: &Caller, item: &ItemKey) -> Result<Agent> {
        let (mut agent, cached) = self
            .cached(
                key(caller, "agent", format!("{item:?}")),
                Cached::Agent,
                |c| match c {
                    Cached::Agent(a) => Some(a),
                    _ => None,
                },
                self.inner.get_agent(caller, item),
            )
            .await?;
        agent.cached = cached;
        Ok(agent)
    }

    async fn list_agents(&self, caller: &Caller) -> Result<Vec<Agent>> {
        let fetch = self.inner.list_agents(caller);
        let unwrap = |c| match c {
            Cached::Agents(a) => Some(a),
            _ => None,
        };
        Ok(self.cached(key(caller, "agents", ""), Cached::Agents, unwrap, fetch).await?.0)
    }

    async fn discover_mcp_tools(&self, caller: &Caller, query: &str, limit: usize) -> Result<Vec<ItemMeta>> {
        let fetch = self.inner.discover_mcp_tools(caller, query, limit);
        let unwrap = |c| match c {
            Cached::Metas(m) => Some(m),
            _ => None,
        };
        Ok(self.cached(key(caller, "discover", format!("{limit}:{query}")), Cached::Metas, unwrap, fetch).await?.0)
    }

    async fn get_mcp_tool(&self, caller: &Caller, name: &str) -> Result<McpTool> {
        let fetch = self.inner.get_mcp_tool(caller, name);
        let unwrap = |c| match c {
            Cached::Tool(t) => Some(t),
            _ => None,
        };
        Ok(self.cached(key(caller, "tool", name.to_lowercase()), Cached::Tool, unwrap, fetch).await?.0)
    }

    async fn get_skill(&self, caller: &Caller, name: &str) -> Result<Skill> {
        let fetch = self.inner.get_skill(caller, name);
        let unwrap = |c| match c {
            Cached::Skill(s) => Some(s),
            _ => None,
        };
        Ok(self.cached(key(caller, "skill", name.to_lowercase()), Cached::Skill, unwrap, fetch).await?.0)
    }

    async fn picture(&self, path: &str) -> Result<Picture> {
        self.inner.picture(path).await
    }

    async fn reachable(&self) -> bool {
        self.inner.reachable().await
    }
}
