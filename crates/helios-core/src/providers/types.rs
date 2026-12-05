//! The provider-neutral shape of a model call and its result stream (OpenAI-shaped).

use std::pin::Pin;

use chrono::{DateTime, Utc};
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::mcp::spec::McpServerSpec;
use crate::media::Media;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// A function call requested by a model, in OpenAI's wire shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: FunctionCall,
}

fn function_type() -> String {
    "function".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON-encoded arguments, exactly as the model produced them.
    pub arguments: String,
}

impl ToolCallRequest {
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: function_type(),
            function: FunctionCall { name: name.into(), arguments: arguments.into() },
        }
    }

    /// Parsed arguments; an empty string means "no arguments".
    pub fn arguments(&self) -> Result<Value, serde_json::Error> {
        if self.function.arguments.trim().is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        serde_json::from_str(&self.function.arguments)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    /// A string, an array of content parts, or null (assistant tool-call turns).
    #[serde(default)]
    pub content: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn text(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: Value::String(content.into()), tool_calls: Vec::new(), tool_call_id: None }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::text(Role::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::text(Role::User, content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::text(Role::Assistant, content)
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { tool_call_id: Some(tool_call_id.into()), ..Self::text(Role::Tool, content) }
    }

    /// The textual content (text parts joined; pictures are named, not inlined).
    pub fn plain_text(&self) -> String {
        content_text(&self.content)
    }
}

pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                Some("text") => part.get("text").and_then(Value::as_str).map(str::to_string),
                Some("image_url") => Some("[image]".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A function offered to the model (OpenAI function spec).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sampling {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
}

/// Why a call is made; recorded with every `llm_calls` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    Plan,
    Ack,
    Worker,
    Synthesis,
    Control,
    Test,
}

impl Purpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Ack => "ack",
            Self::Worker => "worker",
            Self::Synthesis => "synthesis",
            Self::Control => "control",
            Self::Test => "test",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatCall {
    pub model: String,
    pub purpose: Purpose,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: Option<Value>,
    pub parallel_tool_calls: Option<bool>,
    /// OpenAI `response_format` (`json_object` or `json_schema`).
    pub response_format: Option<Value>,
    pub sampling: Sampling,
    /// Servers a provider that runs MCP itself (CLI kinds) mounts; others get `tools` instead.
    pub mcp_servers: Vec<McpServerSpec>,
    /// The call asks for a picture: the messages are the prompt alone. Providers with a picture
    /// API use that instead of chat completions.
    pub generate_image: bool,
}

impl ChatCall {
    pub fn new(model: impl Into<String>, purpose: Purpose, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            purpose,
            messages,
            tools: Vec::new(),
            tool_choice: None,
            parallel_tool_calls: None,
            response_format: None,
            sampling: Sampling::default(),
            mcp_servers: Vec::new(),
            generate_image: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
}

impl TokenUsage {
    pub fn total(&self) -> u64 {
        self.prompt_tokens + self.completion_tokens
    }

    pub fn add(&mut self, other: TokenUsage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.cached_tokens += other.cached_tokens;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
}

impl FinishReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ToolCalls => "tool_calls",
            Self::ContentFilter => "content_filter",
        }
    }
}

/// Usage limits a provider reports.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct QuotaSnapshot {
    pub session_used_pct: Option<f32>,
    pub session_resets_at: Option<DateTime<Utc>>,
    pub weekly_used_pct: Option<f32>,
    pub weekly_resets_at: Option<DateTime<Utc>>,
    /// USD.
    pub credits_remaining: Option<f64>,
    /// `prepaid` accounts stop at a zero balance; `postpaid` ones are billed beyond it.
    #[serde(default)]
    pub billing_mode: Option<String>,
}

impl QuotaSnapshot {
    /// A window is fully used and has not reset yet, or prepaid credits are spent.
    pub fn exhausted(&self, now: DateTime<Utc>) -> bool {
        let full = |pct: Option<f32>, resets: Option<DateTime<Utc>>| {
            pct.is_some_and(|p| p >= 100.0) && resets.is_some_and(|r| r > now)
        };
        let spent = self.billing_mode.as_deref() == Some("prepaid") && self.credits_remaining.is_some_and(|c| c <= 0.0);
        spent
            || full(self.session_used_pct, self.session_resets_at)
            || full(self.weekly_used_pct, self.weekly_resets_at)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    TextDelta(String),
    /// A file the model or a tool of the provider's own loop produced.
    Media(Media),
    /// A complete call (providers assemble streamed fragments).
    ToolCall(ToolCallRequest),
    Usage(TokenUsage),
    Quota(QuotaSnapshot),
    /// The version of the CLI that serves the call.
    CliVersion(String),
    /// A tool the provider ran by itself (CLI kinds), for the trace.
    ExternalTool {
        name: String,
        arguments: Value,
        result_preview: String,
        is_error: bool,
    },
    Done {
        finish_reason: FinishReason,
    },
}

pub type ChatStream = Pin<Box<dyn Stream<Item = Result<ChatEvent, ProviderError>> + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderErrorKind {
    Auth,
    Forbidden,
    NotFound,
    BadRequest,
    RateLimited,
    Server,
    Connect,
    Protocol,
    Unsupported,
    Cancelled,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::Protocol, message)
    }

    pub fn cancelled() -> Self {
        Self::new(ProviderErrorKind::Cancelled, "the call was cancelled")
    }

    pub fn retryable(&self) -> bool {
        matches!(self.kind, ProviderErrorKind::RateLimited | ProviderErrorKind::Server | ProviderErrorKind::Connect)
    }
}

impl From<ProviderError> for crate::Error {
    fn from(err: ProviderError) -> Self {
        match err.kind {
            ProviderErrorKind::RateLimited => crate::Error::RateLimited(format!("provider rate limit: {err}")),
            _ => crate::Error::Upstream(format!("provider error: {err}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DiscoveredModel {
    /// The provider's identifier, sent verbatim in calls.
    pub model_id: String,
    pub display_name: String,
    pub context_window: Option<u32>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TestReport {
    pub latency_ms: u64,
    pub detail: String,
    /// CLI kinds only.
    pub cli_version: Option<String>,
}
