//! An in-memory [`Catalog`].

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

use crate::auth::Caller;
use crate::error::{Error, Result};
use crate::gravity::{Agent, Catalog, Identity, ItemKey, ItemMeta, McpTool, Picture, Skill};

/// Access keys the fake accepts / treats specially.
pub const GOOD_KEY: &str = "good-key";
pub const NO_ENTITLEMENT_KEY: &str = "no-entitlements";

#[derive(Default)]
pub struct FakeCatalog {
    pub agents: Vec<Agent>,
    pub tools: Vec<McpTool>,
    pub skills: Vec<Skill>,
    /// Number of calls that reached the fake (to observe caching).
    pub calls: AtomicUsize,
}

pub fn meta(id: &str, name: &str, description: &str) -> ItemMeta {
    ItemMeta {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        visibility: "internal".into(),
        version: 1,
        creator: "tester".into(),
        created_at: 1_764_806_400,
    }
}

pub fn agent(id: &str, name: &str, system_prompt: &str) -> Agent {
    Agent { meta: meta(id, name, "An agent"), system_prompt: system_prompt.into(), ..Default::default() }
}

pub fn tool(name: &str, description: &str, body: &str) -> McpTool {
    McpTool { meta: meta(name, name, description), body: body.into(), nebula_references: Vec::new() }
}

impl FakeCatalog {
    pub const AGENT_ID: &str = "3f0c0000-0000-4000-8000-000000000001";

    /// One Agent named "Research Assistant".
    pub fn with_agent() -> Self {
        Self {
            agents: vec![agent(Self::AGENT_ID, "Research Assistant", "You are a meticulous research assistant.")],
            ..Default::default()
        }
    }

    fn check(&self, caller: &Caller) -> Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match caller.access_key.expose() {
            NO_ENTITLEMENT_KEY => Err(Error::PermissionDenied("this user has no entitlements in Gravity".into())),
            key if key.starts_with(GOOD_KEY) => Ok(()),
            _ => Err(Error::InvalidAccessKey("Gravity did not accept the access key".into())),
        }
    }
}

/// Every good key is its own user; a key containing `admin` is an administrator's.
pub fn identity_of(key: &str) -> Identity {
    let user_id = key.bytes().fold(0i64, |sum, b| (sum * 31 + i64::from(b)) % 1_000_000_007);
    let is_admin = key.contains("admin");
    Identity {
        user_id,
        username: if key == GOOD_KEY { "Marie Curie".into() } else { format!("user {user_id}") },
        entitlements: vec![if is_admin { "admin".into() } else { "article".into() }],
        is_admin,
    }
}

fn matches(meta: &ItemMeta, key: &ItemKey) -> bool {
    match key {
        ItemKey::Id(id) => &meta.id == id,
        ItemKey::Name(name) => meta.name.eq_ignore_ascii_case(name),
    }
}

fn missing() -> Error {
    Error::NotFound("not found in Gravity or not visible to this access key".into())
}

#[async_trait]
impl Catalog for FakeCatalog {
    async fn identity(&self, caller: &Caller) -> Result<Identity> {
        self.check(caller)?;
        Ok(identity_of(caller.access_key.expose()))
    }

    async fn get_agent(&self, caller: &Caller, key: &ItemKey) -> Result<Agent> {
        self.check(caller)?;
        self.agents.iter().find(|a| matches(&a.meta, key)).cloned().ok_or_else(missing)
    }

    async fn list_agents(&self, caller: &Caller) -> Result<Vec<Agent>> {
        self.check(caller)?;
        Ok(self.agents.iter().map(|a| Agent { system_prompt: String::new(), ..a.clone() }).collect())
    }

    async fn discover_mcp_tools(&self, caller: &Caller, query: &str, limit: usize) -> Result<Vec<ItemMeta>> {
        self.check(caller)?;
        let query = query.to_lowercase();
        Ok(self
            .tools
            .iter()
            .filter(|t| format!("{} {}", t.meta.name, t.meta.description).to_lowercase().contains(&query))
            .take(limit)
            .map(|t| t.meta.clone())
            .collect())
    }

    async fn get_mcp_tool(&self, caller: &Caller, name: &str) -> Result<McpTool> {
        self.check(caller)?;
        self.tools.iter().find(|t| t.meta.name.eq_ignore_ascii_case(name)).cloned().ok_or_else(missing)
    }

    async fn get_skill(&self, caller: &Caller, name: &str) -> Result<Skill> {
        self.check(caller)?;
        self.skills.iter().find(|s| s.meta.name.eq_ignore_ascii_case(name)).cloned().ok_or_else(missing)
    }

    async fn picture(&self, path: &str) -> Result<Picture> {
        Ok(Picture { content_type: "image/png".into(), bytes: path.as_bytes().to_vec() })
    }

    async fn reachable(&self) -> bool {
        true
    }
}
