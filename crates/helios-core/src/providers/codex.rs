//! OpenAI Codex CLI (docs/spikes/S2-codex.md).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::DateTime;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::claude_code::{suggested, test_cli};
use super::cli::{self, Invocation, LineParser, Scratch, render_prompt};
use super::registry::{ProviderKind, ProviderKindDescriptor, descriptor};
use super::types::*;
use super::{LlmProvider, ProviderSettings, schema};
use crate::mcp::spec::{McpServerSpec, Transport};

/// Everything that lets the model run commands, read files or reach the network on its own.
/// `code_mode_host` stays on: MCP tools are reached through it (spike S2).
const DISABLED_FEATURES: [&str; 19] = [
    "shell_tool",
    "unified_exec",
    "shell_snapshot",
    "apps",
    "plugins",
    "remote_plugin",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "in_app_browser",
    "image_generation",
    "view_image",
    "multi_agent",
    "multi_agent_v2",
    "hooks",
    "skill_search",
    "tool_suggest",
    "goals",
    "deferred_executor",
];

pub struct Codex {
    binary: String,
    api_key: Option<String>,
    workdir: PathBuf,
    limit: Arc<Semaphore>,
}

/// A TOML basic string (JSON strings are valid TOML basic strings).
fn toml_string(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

fn toml_array(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|s| toml_string(s)).collect::<Vec<_>>().join(","))
}

fn server_key(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

/// `-c` overrides for the granted servers. Secrets travel in environment variables, not in the
/// process list.
fn mcp_overrides(servers: &[McpServerSpec], env: &mut BTreeMap<String, String>) -> Vec<String> {
    let mut overrides = Vec::new();
    let mut variable = 0;
    for server in servers {
        let prefix = format!("mcp_servers.{}", server_key(&server.name));
        match &server.transport {
            Transport::Http { url, headers } => {
                overrides.push(format!("{prefix}.url={}", toml_string(url)));
                let mut mapped = Vec::new();
                for (header, value) in headers {
                    let name = format!("HELIOS_MCP_{variable}");
                    variable += 1;
                    env.insert(name.clone(), value.clone());
                    mapped.push(format!("{}={}", toml_string(header), toml_string(&name)));
                }
                if !mapped.is_empty() {
                    overrides.push(format!("{prefix}.env_http_headers={{{}}}", mapped.join(",")));
                }
            }
            Transport::Stdio { command, args, env: server_env } => {
                overrides.push(format!("{prefix}.command={}", toml_string(command)));
                overrides.push(format!("{prefix}.args={}", toml_array(args)));
                let names: Vec<String> = server_env.keys().cloned().collect();
                env.extend(server_env.clone());
                if !names.is_empty() {
                    overrides.push(format!("{prefix}.env_vars={}", toml_array(&names)));
                }
            }
        }
        overrides.push(format!("{prefix}.default_tools_approval_mode=\"approve\""));
    }
    overrides
}

impl Codex {
    pub fn new(settings: &ProviderSettings, workdir: PathBuf, limit: Arc<Semaphore>) -> Self {
        let api_key = (settings.config.get("auth_mode").map(String::as_str) == Some("api_key"))
            .then(|| settings.secret("api_key").expose().to_string());
        Self { binary: settings.config_or("binary", "codex"), api_key, workdir, limit }
    }

    fn environment(&self, scratch: &Scratch) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        if let Some(key) = &self.api_key {
            env.insert("OPENAI_API_KEY".into(), key.clone());
            env.insert("CODEX_API_KEY".into(), key.clone());
            // Keep the host's ChatGPT login out of API-key calls.
            env.insert("CODEX_HOME".into(), scratch.path().display().to_string());
        }
        env
    }

    pub(crate) fn invocation(&self, call: &ChatCall) -> Result<Invocation, ProviderError> {
        let scratch = Scratch::create(&self.workdir)?;
        let (system, prompt) = render_prompt(&call.messages);
        let mut env = self.environment(&scratch);
        let mut args: Vec<String> = [
            "exec",
            "--json",
            "--sandbox",
            "read-only",
            "--skip-git-repo-check",
            "--ephemeral",
            "--ignore-user-config",
            "--ignore-rules",
            "--strict-config",
        ]
        .map(String::from)
        .to_vec();
        for feature in DISABLED_FEATURES {
            args.extend(["--disable".to_string(), feature.to_string()]);
        }
        args.extend(["-C".to_string(), scratch.work().display().to_string()]);
        if !call.model.is_empty() {
            args.extend(["--model".to_string(), call.model.clone()]);
        }
        let mut overrides = vec!["web_search=\"disabled\"".to_string()];
        if !system.is_empty() {
            overrides.push(format!("developer_instructions={}", toml_string(&system)));
        }
        overrides.extend(mcp_overrides(&call.mcp_servers, &mut env));
        for o in overrides {
            args.extend(["-c".to_string(), o]);
        }
        let schema = call.response_format.as_ref().and_then(|f| f.pointer("/json_schema/schema"));
        if let Some(wanted) = schema {
            let path = scratch.write("schema.json", &schema::strict(wanted.clone()).to_string())?;
            args.extend(["--output-schema".to_string(), path.display().to_string()]);
        }
        args.push("-".to_string());
        Ok(Invocation { binary: self.binary.clone(), args, env, stdin: prompt, scratch })
    }

    /// Ask `codex app-server` for the account's rate limits; costs no model call.
    async fn read_rate_limits(&self) -> Result<Value, ProviderError> {
        let scratch = Scratch::create(&self.workdir)?;
        let env = self.environment(&scratch);
        let mut command = tokio::process::Command::new(&self.binary);
        command
            .arg("app-server")
            .env_clear()
            .envs(cli::environment(&env, |name| std::env::var(name).ok()))
            .current_dir(scratch.work())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let fail = |what: &str| ProviderError::new(ProviderErrorKind::Server, format!("codex app-server: {what}"));
        let mut child = command.spawn().map_err(|e| fail(&e.to_string()))?;
        let mut input = child.stdin.take().ok_or_else(|| fail("no input pipe"))?;
        let mut lines = BufReader::new(child.stdout.take().ok_or_else(|| fail("no output pipe"))?).lines();
        let exchange = async {
            let hello = json!({"method": "initialize", "id": 1, "params": {"clientInfo": {"name": "helios", "version": crate::VERSION}}});
            let requests =
                [hello, json!({"method": "initialized"}), json!({"method": "account/rateLimits/read", "id": 2})];
            for request in requests {
                input.write_all(format!("{request}\n").as_bytes()).await.map_err(|e| fail(&e.to_string()))?;
            }
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                if message.get("id") == Some(&json!(2)) {
                    return Ok(message);
                }
            }
            Err(fail("no answer"))
        };
        tokio::time::timeout(Duration::from_secs(30), exchange).await.map_err(|_| fail("timed out"))?
    }
}

/// The 5-hour (`primary`) and weekly (`secondary`) windows.
pub fn parse_rate_limits(message: &Value) -> Option<QuotaSnapshot> {
    let limits = message.pointer("/result/rateLimits")?;
    let window = |name: &str| {
        let w = limits.get(name).filter(|w| w.is_object());
        (
            w.and_then(|w| w.get("usedPercent")).and_then(Value::as_f64).map(|p| p as f32),
            w.and_then(|w| w.get("resetsAt")).and_then(Value::as_i64).and_then(|t| DateTime::from_timestamp(t, 0)),
        )
    };
    let (session_used_pct, session_resets_at) = window("primary");
    let (weekly_used_pct, weekly_resets_at) = window("secondary");
    (session_used_pct.is_some() || weekly_used_pct.is_some()).then_some(QuotaSnapshot {
        session_used_pct,
        session_resets_at,
        weekly_used_pct,
        weekly_resets_at,
        credits_remaining: None,
    })
}

#[async_trait]
impl LlmProvider for Codex {
    fn descriptor(&self) -> &'static ProviderKindDescriptor {
        descriptor(ProviderKind::CodexCli)
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        Ok(suggested(self.descriptor()))
    }

    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        let version = cli::version(&self.binary).await?;
        Ok(cli::run(self.invocation(&call)?, Parser::default(), self.limit.clone(), version, cancel))
    }

    async fn quota(&self) -> Result<Option<QuotaSnapshot>, ProviderError> {
        Ok(parse_rate_limits(&self.read_rate_limits().await?))
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        test_cli(self, &self.binary).await
    }
}

/// Reads `codex exec --json`.
#[derive(Default)]
pub struct Parser {
    wrote_text: bool,
    done: bool,
}

impl LineParser for Parser {
    fn line(&mut self, v: &Value) -> Result<Vec<ChatEvent>, ProviderError> {
        let mut events = Vec::new();
        match v.get("type").and_then(Value::as_str).unwrap_or_default() {
            "item.completed" => {
                let item = &v["item"];
                match item.get("type").and_then(Value::as_str) {
                    Some("agent_message") => {
                        let text = item["text"].as_str().unwrap_or_default();
                        if !text.is_empty() {
                            let separator = if self.wrote_text { "\n\n" } else { "" };
                            self.wrote_text = true;
                            events.push(ChatEvent::TextDelta(format!("{separator}{text}")));
                        }
                    }
                    // `codex` is the CLI's own resource listing, not a granted server.
                    Some("mcp_tool_call") if item["server"] != "codex" => {
                        let error = item.get("error").filter(|e| !e.is_null());
                        let result = match error {
                            Some(e) => e.to_string(),
                            None => content_text(&item["result"]["content"]),
                        };
                        events.push(ChatEvent::ExternalTool {
                            name: format!(
                                "{}__{}",
                                item["server"].as_str().unwrap_or_default(),
                                item["tool"].as_str().unwrap_or_default()
                            ),
                            arguments: item["arguments"].clone(),
                            result_preview: result.chars().take(2_000).collect(),
                            is_error: error.is_some(),
                        });
                    }
                    // Reasoning summaries and warnings are not part of the answer.
                    _ => {}
                }
            }
            "turn.completed" => {
                let n = |key: &str| v.pointer(&format!("/usage/{key}")).and_then(Value::as_u64).unwrap_or(0);
                events.push(ChatEvent::Usage(TokenUsage {
                    prompt_tokens: n("input_tokens"),
                    completion_tokens: n("output_tokens"),
                    cached_tokens: n("cached_input_tokens"),
                }));
                events.push(ChatEvent::Done { finish_reason: FinishReason::Stop });
                self.done = true;
            }
            "turn.failed" => {
                let message = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("the turn failed");
                let lower = message.to_lowercase();
                let kind = if lower.contains("rate limit") || lower.contains("usage limit") {
                    ProviderErrorKind::RateLimited
                } else {
                    ProviderErrorKind::Server
                };
                return Err(ProviderError::new(kind, format!("Codex: {message}")));
            }
            _ => {}
        }
        Ok(events)
    }

    fn finish(&mut self) -> Result<Vec<ChatEvent>, ProviderError> {
        if self.done { Ok(Vec::new()) } else { Err(ProviderError::protocol("Codex ended without completing the turn")) }
    }
}
