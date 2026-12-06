//! A tonic server implementing Gravity's catalog over a [`FakeCatalog`], on an ephemeral port.

use std::sync::Arc;

use helios_proto::gravity::v1 as pb;
use pb::agent_catalog_server::{AgentCatalog, AgentCatalogServer};
use pb::identity_server::{Identity, IdentityServer};
use pb::mcp_tool_catalog_server::{McpToolCatalog, McpToolCatalogServer};
use pb::skill_catalog_server::{SkillCatalog, SkillCatalogServer};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status};

use super::catalog::FakeCatalog;
use crate::auth::Caller;
use crate::config::Secret;
use crate::error::Error;
use crate::gravity::{Agent, Catalog, ItemKey, ItemMeta};

/// The shared secret the fake expects.
pub const SNAKENET_TOKEN: &str = "test-snakenet-token";

#[derive(Clone)]
struct Server(Arc<FakeCatalog>);

fn caller<T>(request: &Request<T>) -> Result<Caller, Status> {
    let get = |name: &str| request.metadata().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    if get("x-snakenet-token").as_deref() != Some(SNAKENET_TOKEN) {
        return Err(Status::unauthenticated("bad snakenet token"));
    }
    let key = get("x-access-key").ok_or_else(|| Status::unauthenticated("no access key"))?;
    Ok(Caller { access_key: Secret::new(key), user_fp: "fake".into(), snakenet_token: None })
}

fn status(error: Error) -> Status {
    match error {
        Error::InvalidAccessKey(m) => Status::unauthenticated(m),
        Error::PermissionDenied(m) => Status::permission_denied(m),
        Error::NotFound(m) => Status::not_found(m),
        other => Status::internal(other.to_string()),
    }
}

fn key(request: pb::GetRequest) -> ItemKey {
    match request.key {
        Some(pb::get_request::Key::Id(id)) => ItemKey::Id(id),
        Some(pb::get_request::Key::Name(name)) => ItemKey::Name(name),
        None => ItemKey::Name(String::new()),
    }
}

fn meta(m: &ItemMeta) -> Option<pb::ItemMetadata> {
    Some(pb::ItemMetadata {
        id: m.id.clone(),
        name: m.name.clone(),
        description: m.description.clone(),
        visibility: m.visibility.clone(),
        published_version: m.version,
        creator: m.creator.clone(),
        version_author: m.creator.clone(),
        created_at: Some(prost_types::Timestamp { seconds: m.created_at, nanos: 0 }),
        version_created_at: None,
    })
}

fn agent(a: &Agent) -> pb::Agent {
    pb::Agent {
        metadata: meta(&a.meta),
        system_prompt: a.system_prompt.clone(),
        skills: a
            .skills
            .iter()
            .map(|(name, description)| pb::SkillReference {
                name: name.clone(),
                description: description.clone(),
                ..Default::default()
            })
            .collect(),
        image: a.image_path.clone().map(|path| pb::AgentImage { path, ..Default::default() }),
    }
}

fn page<T>(items: Vec<T>, request: &pb::SearchRequest) -> (Vec<T>, i32) {
    let total = items.len() as i32;
    let size = if request.page_size <= 0 { 50 } else { request.page_size.min(200) };
    (items.into_iter().skip(request.page_offset.max(0) as usize).take(size as usize).collect(), total)
}

#[tonic::async_trait]
impl Identity for Server {
    async fn who_am_i(&self, r: Request<pb::WhoAmIRequest>) -> Result<Response<pb::User>, Status> {
        let user = self.0.identity(&caller(&r)?).await.map_err(status)?;
        Ok(Response::new(pb::User {
            id: user.user_id,
            pseudonym: user.username.clone(),
            username: user.username,
            entitlements: user.entitlements,
            is_admin: user.is_admin,
        }))
    }
}

#[tonic::async_trait]
impl AgentCatalog for Server {
    async fn search(&self, r: Request<pb::SearchRequest>) -> Result<Response<pb::SearchAgentsResponse>, Status> {
        let found = self.0.list_agents(&caller(&r)?).await.map_err(status)?;
        let (agents, total_count) = page(found.iter().map(agent).collect(), r.get_ref());
        Ok(Response::new(pb::SearchAgentsResponse { agents, total_count }))
    }

    async fn discover(&self, r: Request<pb::SearchRequest>) -> Result<Response<pb::SearchAgentsResponse>, Status> {
        <Self as AgentCatalog>::search(self, r).await
    }

    async fn get(&self, r: Request<pb::GetRequest>) -> Result<Response<pb::Agent>, Status> {
        let caller = caller(&r)?;
        let found = self.0.get_agent(&caller, &key(r.into_inner())).await.map_err(status)?;
        Ok(Response::new(agent(&found)))
    }
}

#[tonic::async_trait]
impl McpToolCatalog for Server {
    async fn search(&self, r: Request<pb::SearchRequest>) -> Result<Response<pb::SearchMcpToolsResponse>, Status> {
        <Self as McpToolCatalog>::discover(self, r).await
    }

    async fn discover(&self, r: Request<pb::SearchRequest>) -> Result<Response<pb::SearchMcpToolsResponse>, Status> {
        let caller = caller(&r)?;
        let found = self.0.discover_mcp_tools(&caller, &r.get_ref().query, 200).await.map_err(status)?;
        let tools = found.iter().map(|m| pb::McpTool { metadata: meta(m), ..Default::default() }).collect();
        let (tools, total_count) = page(tools, r.get_ref());
        Ok(Response::new(pb::SearchMcpToolsResponse { tools, total_count }))
    }

    async fn get(&self, r: Request<pb::GetRequest>) -> Result<Response<pb::McpTool>, Status> {
        let caller = caller(&r)?;
        let tool = self.0.get_mcp_tool(&caller, key(r.into_inner()).value()).await.map_err(status)?;
        Ok(Response::new(pb::McpTool {
            metadata: meta(&tool.meta),
            body: tool.body,
            nebula_references: tool.nebula_references,
        }))
    }
}

#[tonic::async_trait]
impl SkillCatalog for Server {
    async fn search(&self, _: Request<pb::SearchRequest>) -> Result<Response<pb::SearchSkillsResponse>, Status> {
        Err(Status::unimplemented("not faked"))
    }

    async fn discover(&self, _: Request<pb::SearchRequest>) -> Result<Response<pb::SearchSkillsResponse>, Status> {
        Err(Status::unimplemented("not faked"))
    }

    async fn get(&self, r: Request<pb::GetRequest>) -> Result<Response<pb::Skill>, Status> {
        let caller = caller(&r)?;
        let skill = self.0.get_skill(&caller, key(r.into_inner()).value()).await.map_err(status)?;
        Ok(Response::new(pb::Skill { metadata: meta(&skill.meta), body: skill.body, views: 0, downloads: 0 }))
    }
}

/// Serve the catalog on an ephemeral port until the process ends; returns the gRPC URL.
pub async fn spawn(catalog: Arc<FakeCatalog>) -> String {
    spawn_on(catalog, "127.0.0.1:0").await
}

pub async fn spawn_on(catalog: Arc<FakeCatalog>, address: &str) -> String {
    let listener = tokio::net::TcpListener::bind(address).await.expect("bind fake Gravity");
    let address = listener.local_addr().expect("local address");
    let server = Server(catalog);
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(IdentityServer::new(server.clone()))
            .add_service(AgentCatalogServer::new(server.clone()))
            .add_service(McpToolCatalogServer::new(server.clone()))
            .add_service(SkillCatalogServer::new(server))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    format!("http://{address}")
}
