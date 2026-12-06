//! OpenAI Chat Completions wire types. Unknown request fields are ignored: OpenAI clients add new
//! ones over time.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::media::{Media, MediaKind};
use crate::providers::{TokenUsage, ToolCallRequest};
use crate::runs::{RunStatus, UsageBreakdown};

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct RequestMessage {
    /// `system`, `developer`, `user`, `assistant` or `tool`.
    #[serde(default)]
    pub role: String,
    /// A string or an array of content parts (`text`, `image_url`).
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub content: Value,
    #[serde(default)]
    #[schema(value_type = Option<Vec<Object>>)]
    pub tool_calls: Option<Vec<ToolCallRequest>>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct StreamOptions {
    #[serde(default)]
    pub include_usage: bool,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct ChatCompletionRequest {
    /// Gravity Agent id or name.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub messages: Vec<RequestMessage>,
    pub stream: Option<bool>,
    pub stream_options: Option<StreamOptions>,
    #[schema(value_type = Option<Vec<Object>>)]
    pub tools: Option<Vec<Value>>,
    #[schema(value_type = Option<Object>)]
    pub tool_choice: Option<Value>,
    pub parallel_tool_calls: Option<bool>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_tokens: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    #[schema(value_type = Option<Object>)]
    pub stop: Option<Value>,
    pub seed: Option<i64>,
    #[schema(value_type = Option<Object>)]
    pub response_format: Option<Value>,
    /// Free text recorded in the trace; not an identity.
    pub user: Option<String>,
    /// `helios_project`, `helios_chat_id` and `helios_wait` are read.
    #[schema(value_type = Option<Object>)]
    pub metadata: Option<Map<String, Value>>,
    /// Only `1`.
    pub n: Option<i64>,
    #[schema(value_type = Option<Object>)]
    pub logprobs: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub audio: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub modalities: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub prediction: Option<Value>,
}

/// The `x-helios-*` request headers.
#[derive(Debug, Clone, Default)]
pub struct ChatHeaders {
    pub project: Option<String>,
    pub chat_id: Option<String>,
    pub wait: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

impl From<TokenUsage> for Usage {
    fn from(u: TokenUsage) -> Self {
        Self { prompt_tokens: u.prompt_tokens, completion_tokens: u.completion_tokens, total_tokens: u.total() }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ResponseMessage {
    pub role: &'static str,
    /// `null` when the answer consists of tool calls only.
    pub content: Option<String>,
    /// Pictures of the answer: `{"type": "image_url", "image_url": {"url": "data:image/…"}}`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<Object>)]
    pub images: Vec<Value>,
    /// Videos: `{"type": "video_url", "video_url": {"url": "data:video/…"}}`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<Object>)]
    pub videos: Vec<Value>,
    /// Audio files: `{"type": "audio_url", "audio_url": {"url": "data:audio/…"}}`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<Object>)]
    pub audios: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<Object>)]
    pub tool_calls: Vec<ToolCallRequest>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Choice {
    pub index: u32,
    pub message: ResponseMessage,
    pub finish_reason: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct HeliosInfo {
    pub chat_id: Uuid,
    pub run_id: Uuid,
    pub project: String,
    pub project_id: Uuid,
    /// `SIMPLE` or `COMPLEX` once planned.
    pub complexity: Option<String>,
    /// `running` when the run is still working (`x-helios-wait: async` or sync timeout).
    pub status: RunStatus,
    pub usage_breakdown: UsageBreakdown,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ChatCompletion {
    pub id: String,
    /// Always `chat.completion`.
    pub object: &'static str,
    pub created: i64,
    pub model: String,
    pub choices: Vec<Choice>,
    /// Sum over all model calls of the run.
    pub usage: Usage,
    pub helios: HeliosInfo,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ToolCallDelta {
    pub index: u32,
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[schema(value_type = Object)]
    pub function: crate::providers::FunctionCall,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct Delta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// As in [`ResponseMessage`]; each file arrives whole, in one chunk.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Vec<Object>>)]
    pub images: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Vec<Object>>)]
    pub videos: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Vec<Object>>)]
    pub audios: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ChunkChoice {
    pub index: u32,
    pub delta: Delta,
    pub finish_reason: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ChatCompletionChunk {
    pub id: String,
    /// Always `chat.completion.chunk`.
    pub object: &'static str,
    pub created: i64,
    pub model: String,
    pub choices: Vec<ChunkChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// The files of one kind as OpenAI-style `<kind>_url` parts.
pub(crate) fn media_parts(media: &[Arc<Media>], kind: MediaKind) -> Vec<Value> {
    let key = format!("{}_url", kind.as_str());
    media
        .iter()
        .filter(|m| m.kind == kind)
        .map(|m| serde_json::json!({ "type": key, key.as_str(): { "url": m.url } }))
        .collect()
}

/// Builds the chunks of one streamed completion.
#[derive(Debug, Clone)]
pub struct Chunks {
    pub id: String,
    pub created: i64,
    pub model: String,
}

impl Chunks {
    fn chunk(&self, choices: Vec<ChunkChoice>, usage: Option<Usage>) -> ChatCompletionChunk {
        ChatCompletionChunk {
            id: self.id.clone(),
            object: "chat.completion.chunk",
            created: self.created,
            model: self.model.clone(),
            choices,
            usage,
        }
    }

    fn delta(&self, delta: Delta, finish_reason: Option<&'static str>) -> ChatCompletionChunk {
        self.chunk(vec![ChunkChoice { index: 0, delta, finish_reason }], None)
    }

    pub fn role(&self) -> ChatCompletionChunk {
        self.delta(Delta { role: Some("assistant"), content: Some(String::new()), ..Default::default() }, None)
    }

    pub fn content(&self, text: String) -> ChatCompletionChunk {
        self.delta(Delta { content: Some(text), ..Default::default() }, None)
    }

    pub fn media(&self, media: &Arc<Media>) -> ChatCompletionChunk {
        let one = |kind| Some(media_parts(std::slice::from_ref(media), kind)).filter(|p| !p.is_empty());
        let delta = Delta {
            images: one(MediaKind::Image),
            videos: one(MediaKind::Video),
            audios: one(MediaKind::Audio),
            ..Default::default()
        };
        self.delta(delta, None)
    }

    pub fn tool_calls(&self, calls: &[ToolCallRequest]) -> ChatCompletionChunk {
        let calls = calls
            .iter()
            .zip(0u32..)
            .map(|(c, index)| ToolCallDelta {
                index,
                id: c.id.clone(),
                kind: c.kind.clone(),
                function: c.function.clone(),
            })
            .collect();
        self.delta(Delta { tool_calls: Some(calls), ..Default::default() }, None)
    }

    pub fn finish(&self, finish_reason: &'static str) -> ChatCompletionChunk {
        self.delta(Delta::default(), Some(finish_reason))
    }

    /// Sent after the finish chunk when `stream_options.include_usage` is set, as OpenAI does.
    pub fn usage(&self, usage: Usage) -> ChatCompletionChunk {
        self.chunk(Vec::new(), Some(usage))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn chunks() -> Chunks {
        Chunks { id: "chatcmpl-1".into(), created: 7, model: "A".into() }
    }

    #[test]
    fn chunk_field_names_match_openai() {
        let base = |choices: Value| json!({"id":"chatcmpl-1","object":"chat.completion.chunk","created":7,"model":"A","choices":choices});
        assert_eq!(
            serde_json::to_value(chunks().role()).unwrap(),
            base(json!([{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]))
        );
        assert_eq!(
            serde_json::to_value(chunks().content("hi".into())).unwrap(),
            base(json!([{"index":0,"delta":{"content":"hi"},"finish_reason":null}]))
        );
        assert_eq!(
            serde_json::to_value(chunks().finish("stop")).unwrap(),
            base(json!([{"index":0,"delta":{},"finish_reason":"stop"}]))
        );
        let calls = [ToolCallRequest::new("call_1", "f", "{}")];
        assert_eq!(
            serde_json::to_value(chunks().tool_calls(&calls)).unwrap(),
            base(json!([{"index":0,"delta":{"tool_calls":[
                {"index":0,"id":"call_1","type":"function","function":{"name":"f","arguments":"{}"}}
            ]},"finish_reason":null}]))
        );
        let mut usage = base(json!([]));
        usage["usage"] = json!({"prompt_tokens":1,"completion_tokens":2,"total_tokens":3});
        let u = TokenUsage { prompt_tokens: 1, completion_tokens: 2, cached_tokens: 0 };
        assert_eq!(serde_json::to_value(chunks().usage(u.into())).unwrap(), usage);
    }

    #[test]
    fn completion_message_shape() {
        let message = ResponseMessage {
            role: "assistant",
            content: None,
            images: vec![],
            videos: vec![],
            audios: vec![],
            tool_calls: vec![],
        };
        assert_eq!(serde_json::to_value(message).unwrap(), json!({"role":"assistant","content":null}));
    }

    #[test]
    fn unknown_request_fields_are_ignored() {
        let r: ChatCompletionRequest =
            serde_json::from_value(json!({"model":"m","messages":[],"brand_new_option":{"a":1}})).unwrap();
        assert_eq!(r.model, "m");
    }
}
