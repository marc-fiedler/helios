//! Per-run MCP connections: each granted server is opened at most once, shared by the run's
//! workers, and closed when the pool is dropped (docs/INTEGRATIONS.md §4.4).

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::service::RunningService;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{RoleClient, ServiceExt};
use serde_json::Value;
use tokio::sync::OnceCell;

use super::spec::{McpServerSpec, Transport};
use crate::media::Media;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct McpFunction {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

pub struct McpServer {
    pub name: String,
    pub functions: Vec<McpFunction>,
    service: RunningService<RoleClient, ()>,
}

#[derive(Debug, Clone)]
pub struct CallResult {
    pub text: String,
    pub media: Vec<Media>,
    pub is_error: bool,
}

async fn connect_service(spec: &McpServerSpec) -> Result<RunningService<RoleClient, ()>, String> {
    match &spec.transport {
        Transport::Http { url, headers } => {
            let mut custom = HashMap::new();
            for (name, value) in headers {
                let name = http::HeaderName::from_str(name).map_err(|_| format!("invalid header name {name:?}"))?;
                let mut value = http::HeaderValue::from_str(value).map_err(|_| "invalid header value".to_string())?;
                value.set_sensitive(true);
                custom.insert(name, value);
            }
            let config = StreamableHttpClientTransportConfig::with_uri(url.as_str()).custom_headers(custom);
            ().serve(StreamableHttpClientTransport::from_config(config)).await.map_err(|e| e.to_string())
        }
        Transport::Stdio { command, args, env } => {
            let mut process = tokio::process::Command::new(command);
            // The server sees its own variables, never Helios's secrets.
            process.args(args).env_clear();
            for name in ["PATH", "HOME", "TMPDIR", "LANG"] {
                if let Ok(value) = std::env::var(name) {
                    process.env(name, value);
                }
            }
            process.envs(env).kill_on_drop(true);
            let transport = TokioChildProcess::new(process).map_err(|e| format!("cannot start the process: {e}"))?;
            ().serve(transport).await.map_err(|e| e.to_string())
        }
    }
}

impl McpServer {
    async fn connect(spec: &McpServerSpec) -> Result<Self, String> {
        let open = async {
            let service = connect_service(spec).await?;
            let tools = service.list_all_tools().await.map_err(|e| format!("tools/list failed: {e}"))?;
            let functions = tools
                .into_iter()
                .map(|t| McpFunction {
                    name: t.name.to_string(),
                    description: t.description.map(|d| d.to_string()).unwrap_or_default(),
                    schema: Value::Object((*t.input_schema).clone()),
                })
                .collect();
            Ok::<_, String>(Self { name: spec.name.clone(), functions, service })
        };
        tokio::time::timeout(CONNECT_TIMEOUT, open).await.map_err(|_| "connecting timed out".to_string())?
    }

    pub async fn call(&self, function: &str, arguments: Value) -> CallResult {
        let mut params = CallToolRequestParams::new(function.to_string());
        if let Value::Object(map) = arguments {
            params = params.with_arguments(map);
        }
        let error = |text: String| CallResult { text, media: Vec::new(), is_error: true };
        match tokio::time::timeout(CALL_TIMEOUT, self.service.call_tool(params)).await {
            Err(_) => error(format!("the call timed out after {} s", CALL_TIMEOUT.as_secs())),
            Ok(Err(e)) => error(format!("the call failed: {e}")),
            Ok(Ok(result)) => {
                let mut media = Vec::new();
                let mut text = result
                    .content
                    .iter()
                    .map(|block| match block {
                        ContentBlock::Text(t) => t.text.clone(),
                        other => {
                            let value = serde_json::to_value(other).unwrap_or_default();
                            match Media::for_user(&value) {
                                // The model needs to know it exists, not its base64.
                                Some(file) => {
                                    let note = format!("[{} delivered to the user]", file.kind.as_str());
                                    media.push(file);
                                    note
                                }
                                None => value.to_string(),
                            }
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.is_empty()
                    && let Some(structured) = result.structured_content
                {
                    text = structured.to_string();
                }
                CallResult { text, media, is_error: result.is_error.unwrap_or(false) }
            }
        }
    }
}

type Slot = Arc<OnceCell<Result<Arc<McpServer>, String>>>;

#[derive(Default)]
pub struct McpPool {
    servers: Mutex<HashMap<String, Slot>>,
}

impl McpPool {
    /// The connection for `spec`, opened on first use. A failure is remembered for the run.
    pub async fn open(&self, spec: &McpServerSpec) -> Result<Arc<McpServer>, String> {
        let slot = self.servers.lock().unwrap_or_else(|e| e.into_inner()).entry(spec.name.clone()).or_default().clone();
        slot.get_or_init(|| async { McpServer::connect(spec).await.map(Arc::new) }).await.clone()
    }

    /// Drop every connection.
    pub fn close(&self) {
        self.servers.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
