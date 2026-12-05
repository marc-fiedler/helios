//! A small MCP server (streamable HTTP) on an ephemeral port.

use std::sync::{Arc, Mutex};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Annotations, CallToolResult, ContentBlock, ImageContent, Role, ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{schemars, tool, tool_handler, tool_router};

/// What the server saw.
#[derive(Default)]
pub struct Seen {
    /// Arguments of every `search` call.
    pub searches: Mutex<Vec<String>>,
    /// `Authorization` headers of incoming requests.
    pub authorization: Mutex<Vec<String>>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchParams {
    /// What to look for.
    pub query: String,
}

#[derive(Clone)]
struct Incidents(Arc<Seen>);

#[tool_router]
impl Incidents {
    #[tool(description = "Search incident tickets")]
    async fn search(&self, Parameters(p): Parameters<SearchParams>) -> String {
        self.0.searches.lock().unwrap_or_else(|e| e.into_inner()).push(p.query.clone());
        format!("INC-1: outage matching {}", p.query)
    }

    #[tool(description = "A very large answer")]
    async fn dump(&self) -> String {
        "x".repeat(40_000)
    }

    #[tool(description = "A chart, plus a screenshot only the model should see")]
    async fn chart(&self) -> CallToolResult {
        let private = ImageContent::new("cHJpdmF0ZQ==", "image/png")
            .with_annotations(Annotations::default().with_audience(vec![Role::Assistant]));
        CallToolResult::success(vec![ContentBlock::image("Y2hhcnQ=", "image/png"), ContentBlock::Image(private)])
    }

    #[tool(description = "Always fails")]
    async fn broken(&self) -> Result<String, String> {
        Err("the ticket system is on fire".into())
    }
}

#[tool_handler]
impl rmcp::ServerHandler for Incidents {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

/// Serve until the process ends; returns the URL of the MCP endpoint.
pub async fn spawn(seen: Arc<Seen>) -> String {
    let handler = seen.clone();
    let service: StreamableHttpService<Incidents, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(Incidents(handler.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );
    let record = axum::middleware::from_fn(move |request: axum::extract::Request, next: axum::middleware::Next| {
        let seen = seen.clone();
        async move {
            if let Some(value) = request.headers().get("authorization").and_then(|v| v.to_str().ok()) {
                seen.authorization.lock().unwrap_or_else(|e| e.into_inner()).push(value.to_string());
            }
            next.run(request).await
        }
    });
    let router = axum::Router::new().nest_service("/mcp", service).layer(record);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind fake MCP server");
    let address = listener.local_addr().expect("local address");
    tokio::spawn(async move { axum::serve(listener, router).await });
    format!("http://{address}/mcp")
}
