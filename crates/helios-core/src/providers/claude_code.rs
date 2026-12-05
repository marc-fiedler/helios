//! Claude Code CLI (docs/spikes/S1-claude-code.md).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::cli::{self, Invocation, LineParser, Scratch, render_prompt};
use super::registry::{ProviderKind, ProviderKindDescriptor, descriptor};
use super::types::*;
use super::{LlmProvider, ProviderSettings};
use crate::mcp::spec::{McpServerSpec, Transport};
use crate::media::Media;

pub struct ClaudeCode {
    binary: String,
    env: BTreeMap<String, String>,
    workdir: PathBuf,
    limit: Arc<Semaphore>,
    max_turns: u32,
}

/// A server name usable in `mcp__<server>`.
fn server_key(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
}

fn mcp_config(servers: &[McpServerSpec]) -> Value {
    let mut map = Map::new();
    for server in servers {
        let entry = match &server.transport {
            Transport::Http { url, headers } => json!({ "type": "http", "url": url, "headers": headers }),
            Transport::Stdio { command, args, env } => json!({ "command": command, "args": args, "env": env }),
        };
        map.insert(server_key(&server.name), entry);
    }
    json!({ "mcpServers": map })
}

/// The JSON Schema a call asks for, without the draft declaration the CLI rejects.
fn schema_of(call: &ChatCall) -> Option<Value> {
    let format = call.response_format.as_ref()?;
    let mut schema = match format.get("type").and_then(Value::as_str) {
        Some("json_schema") => format.pointer("/json_schema/schema")?.clone(),
        Some("json_object") => json!({ "type": "object" }),
        _ => return None,
    };
    schema.as_object_mut()?.remove("$schema");
    Some(schema)
}

impl ClaudeCode {
    pub fn new(settings: &ProviderSettings, workdir: PathBuf, limit: Arc<Semaphore>, max_turns: u32) -> Self {
        let mut env = BTreeMap::new();
        match settings.config.get("auth_mode").map(String::as_str) {
            Some("token") => {
                env.insert("CLAUDE_CODE_OAUTH_TOKEN".into(), settings.secret("oauth_token").expose().into());
            }
            Some("api_key") => {
                env.insert("ANTHROPIC_API_KEY".into(), settings.secret("api_key").expose().into());
            }
            _ => {}
        }
        Self { binary: settings.config_or("binary", "claude"), env, workdir, limit, max_turns }
    }

    /// The command line; separate so tests can check it.
    pub(crate) fn invocation(&self, call: &ChatCall) -> Result<Invocation, ProviderError> {
        let scratch = Scratch::create(&self.workdir)?;
        let (system, prompt) = render_prompt(&call.messages);
        let system = scratch.write("system.txt", &system)?;
        let mcp = scratch.write("mcp.json", &mcp_config(&call.mcp_servers).to_string())?;
        let mut args: Vec<String> = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--no-session-persistence",
            "--disable-slash-commands",
        ]
        .map(String::from)
        .to_vec();
        let mut option = |name: &str, value: String| args.extend([name.to_string(), value]);
        if !call.model.is_empty() {
            option("--model", call.model.clone());
        }
        option("--system-prompt-file", system.display().to_string());
        option("--mcp-config", mcp.display().to_string());
        option("--max-turns", self.max_turns.max(2).to_string());
        if let Some(schema) = schema_of(call) {
            option("--json-schema", schema.to_string());
        }
        for server in &call.mcp_servers {
            option("--allowedTools", format!("mcp__{}", server_key(&server.name)));
        }
        Ok(Invocation { binary: self.binary.clone(), args, env: self.env.clone(), stdin: prompt, scratch })
    }
}

#[async_trait]
impl LlmProvider for ClaudeCode {
    fn descriptor(&self) -> &'static ProviderKindDescriptor {
        descriptor(ProviderKind::ClaudeCodeCli)
    }

    async fn list_models(&self) -> Result<Vec<DiscoveredModel>, ProviderError> {
        // The CLI has no listing command; the SDK handshake reports the account's models without
        // a model call.
        let scratch = Scratch::create(&self.workdir)?;
        let args = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--no-session-persistence",
        ];
        let request = json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}});
        let answer =
            cli::ask(&self.binary, &args, &self.env, &scratch, &[request], |m| m["type"] == "control_response").await?;
        parse_models(&answer)
    }

    async fn chat(&self, call: ChatCall, cancel: CancellationToken) -> Result<ChatStream, ProviderError> {
        let version = cli::version(&self.binary).await?;
        let parser = Parser::new(schema_of(&call).is_some());
        Ok(cli::run(self.invocation(&call)?, parser, self.limit.clone(), version, cancel))
    }

    async fn test(&self) -> Result<TestReport, ProviderError> {
        test_cli(self, &self.binary).await
    }
}

/// The models in the answer to the `initialize` control request, under their full ids so a stored
/// model does not move when an alias such as `opus` does.
pub fn parse_models(message: &Value) -> Result<Vec<DiscoveredModel>, ProviderError> {
    let listed = message
        .pointer("/response/response/models")
        .and_then(Value::as_array)
        .ok_or_else(|| ProviderError::protocol("Claude Code returned no model list; update the CLI"))?;
    let mut models: Vec<DiscoveredModel> = Vec::new();
    // `default` repeats one of the others; it only counts when nothing else names its model.
    let (default, named): (Vec<&Value>, Vec<&Value>) = listed.iter().partition(|m| m["value"] == "default");
    for (entry, is_default) in named.into_iter().map(|m| (m, false)).chain(default.into_iter().map(|m| (m, true))) {
        let resolved = entry["resolvedModel"].as_str();
        let Some(id) = resolved.or(entry["value"].as_str().filter(|_| !is_default)) else { continue };
        if models.iter().any(|m| m.model_id == id) {
            continue;
        }
        let name = entry["displayName"].as_str().filter(|_| !is_default).unwrap_or(id);
        models.push(DiscoveredModel { model_id: id.to_string(), display_name: name.to_string(), context_window: None });
    }
    Ok(models)
}

/// A trivial prompt with the CLI's default model.
pub(crate) async fn test_cli(provider: &dyn LlmProvider, binary: &str) -> Result<TestReport, ProviderError> {
    let version = cli::version(binary).await?;
    let started = std::time::Instant::now();
    let call = ChatCall::new("", Purpose::Test, vec![Message::user("Reply with the single word: ok")]);
    let stream = provider.chat(call, CancellationToken::new()).await?;
    let answer = tokio::time::timeout(std::time::Duration::from_secs(120), super::metered::collect(stream, |_| ()))
        .await
        .map_err(|_| ProviderError::new(ProviderErrorKind::Server, "the CLI did not answer in time"))??;
    Ok(TestReport {
        latency_ms: started.elapsed().as_millis() as u64,
        detail: format!("answered: {}", answer.text.chars().take(40).collect::<String>()),
        cli_version: Some(version),
    })
}

/// Reads `--output-format stream-json`.
pub struct Parser {
    structured: bool,
    saw_partial: bool,
    wrote_text: bool,
    new_message: bool,
    tools: HashMap<String, (String, Value)>,
    done: bool,
}

fn window(info: &Value, name: &str) -> (Option<f32>, Option<DateTime<Utc>>) {
    let window = info.pointer(&format!("/unifiedWindows/{name}"));
    let used = window.and_then(|w| w.get("utilization")).and_then(Value::as_f64).map(|u| (u * 100.0) as f32);
    let resets =
        window.and_then(|w| w.get("resetsAt")).and_then(Value::as_i64).and_then(|t| DateTime::from_timestamp(t, 0));
    (used, resets)
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        other => content_text(other),
    }
}

impl Parser {
    pub fn new(structured: bool) -> Self {
        Self {
            structured,
            saw_partial: false,
            wrote_text: false,
            new_message: false,
            tools: HashMap::new(),
            done: false,
        }
    }

    fn text(&mut self, text: &str) -> Option<ChatEvent> {
        // With a schema the answer is the structured result, not the narration.
        if self.structured || text.is_empty() {
            return None;
        }
        let separate = std::mem::take(&mut self.new_message) && self.wrote_text;
        self.wrote_text = true;
        Some(ChatEvent::TextDelta(if separate { format!("\n\n{text}") } else { text.to_string() }))
    }
}

impl LineParser for Parser {
    fn line(&mut self, v: &Value) -> Result<Vec<ChatEvent>, ProviderError> {
        let mut events = Vec::new();
        match v.get("type").and_then(Value::as_str).unwrap_or_default() {
            "stream_event" => {
                let event = &v["event"];
                match event.get("type").and_then(Value::as_str) {
                    Some("message_start") => self.new_message = true,
                    Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                        self.saw_partial = true;
                        events.extend(self.text(event["delta"]["text"].as_str().unwrap_or_default()));
                    }
                    _ => {}
                }
            }
            "assistant" => {
                for block in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                    match block.get("type").and_then(Value::as_str) {
                        // Already streamed when partial messages are on.
                        Some("text") if !self.saw_partial => {
                            self.new_message = true;
                            events.extend(self.text(block["text"].as_str().unwrap_or_default()));
                        }
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or_default().to_string();
                            let id = block["id"].as_str().unwrap_or_default().to_string();
                            if name.starts_with("mcp__") {
                                self.tools.insert(id, (name, block["input"].clone()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                for block in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                    let id = block.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
                    if let Some((name, arguments)) = self.tools.remove(id) {
                        let parts = block["content"].as_array().into_iter().flatten();
                        events.extend(parts.filter_map(Media::for_user).map(ChatEvent::Media));
                        events.push(ChatEvent::ExternalTool {
                            name: name.trim_start_matches("mcp__").to_string(),
                            arguments,
                            result_preview: result_text(&block["content"]).chars().take(2_000).collect(),
                            is_error: block.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                        });
                    }
                }
            }
            "rate_limit_event" => {
                let info = &v["rate_limit_info"];
                let (session_used_pct, session_resets_at) = window(info, "five_hour");
                let (weekly_used_pct, weekly_resets_at) = window(info, "seven_day");
                if session_used_pct.is_some() || weekly_used_pct.is_some() {
                    events.push(ChatEvent::Quota(QuotaSnapshot {
                        session_used_pct,
                        session_resets_at,
                        weekly_used_pct,
                        weekly_resets_at,
                        credits_remaining: None,
                        billing_mode: None,
                    }));
                }
            }
            "result" => {
                let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or_default();
                let failed = v.get("is_error").and_then(Value::as_bool).unwrap_or(false) || subtype != "success";
                if failed {
                    let message = v.get("result").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(subtype);
                    let lower = message.to_lowercase();
                    let kind = if lower.contains("rate limit") || lower.contains("usage limit") {
                        ProviderErrorKind::RateLimited
                    } else if lower.contains("authentication") || lower.contains("log in") || lower.contains("login") {
                        ProviderErrorKind::Auth
                    } else {
                        ProviderErrorKind::Server
                    };
                    return Err(ProviderError::new(kind, format!("Claude Code: {message}")));
                }
                if self.structured {
                    let output = v.get("structured_output").filter(|o| !o.is_null());
                    let text = match output {
                        Some(o) => o.to_string(),
                        None => v.get("result").and_then(Value::as_str).unwrap_or_default().to_string(),
                    };
                    events.push(ChatEvent::TextDelta(text));
                } else if !self.wrote_text
                    && let Some(text) = v.get("result").and_then(Value::as_str)
                {
                    events.extend(self.text(text));
                }
                let n = |key: &str| v.pointer(&format!("/usage/{key}")).and_then(Value::as_u64).unwrap_or(0);
                let cached = n("cache_read_input_tokens");
                events.push(ChatEvent::Usage(TokenUsage {
                    prompt_tokens: n("input_tokens") + n("cache_creation_input_tokens") + cached,
                    completion_tokens: n("output_tokens"),
                    cached_tokens: cached,
                }));
                events.push(ChatEvent::Done { finish_reason: FinishReason::Stop });
                self.done = true;
            }
            _ => {}
        }
        Ok(events)
    }

    fn finish(&mut self) -> Result<Vec<ChatEvent>, ProviderError> {
        if self.done { Ok(Vec::new()) } else { Err(ProviderError::protocol("Claude Code ended without a result")) }
    }
}
