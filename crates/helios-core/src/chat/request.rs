//! Validation and normalisation of a chat request (docs/CHAT_API.md §4.1).

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::types::{ChatCompletionRequest, ChatHeaders};
use crate::error::{Error, Result};
use crate::providers::{Message, Role, Sampling, ToolSpec, content_text};

/// How a non-streaming request waits for a COMPLEX run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitMode {
    Sync,
    Async,
}

#[derive(Debug, Clone)]
pub struct NormalizedRequest {
    pub model: String,
    pub stream: bool,
    pub include_usage: bool,
    pub wait: WaitMode,
    /// Client `system` / `developer` messages, joined.
    pub instructions: Option<String>,
    /// `user`, `assistant` and `tool` messages in order.
    pub history: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: Option<Value>,
    pub parallel_tool_calls: Option<bool>,
    pub sampling: Sampling,
    pub response_format: Option<Value>,
    pub client_user: Option<String>,
    pub project: Option<String>,
    pub chat_id: Option<String>,
}

impl NormalizedRequest {
    pub fn first_user_text(&self) -> String {
        self.history.iter().find(|m| m.role == Role::User).map(Message::plain_text).unwrap_or_default()
    }

    pub fn last_user_text(&self) -> String {
        self.history.iter().rev().find(|m| m.role == Role::User).map(Message::plain_text).unwrap_or_default()
    }
}

fn unsupported(param: &str, why: &str) -> Error {
    Error::UnsupportedParameter { param: param.into(), message: format!("'{param}' {why}") }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidInput(message.into())
}

fn check_content(content: &Value, role: &str, has_tool_calls: bool) -> Result<()> {
    match content {
        Value::String(_) => Ok(()),
        Value::Null if role == "assistant" && has_tool_calls => Ok(()),
        Value::Null if role == "assistant" => Ok(()),
        Value::Array(parts) => {
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") if part.get("text").is_some_and(Value::is_string) => {}
                    Some("image_url") if part.pointer("/image_url/url").is_some_and(Value::is_string) => {}
                    other => return Err(invalid(format!("unsupported content part {other:?}"))),
                }
            }
            Ok(())
        }
        _ => Err(invalid(format!("message with role '{role}' needs string content or content parts"))),
    }
}

fn tool_spec(tool: &Value) -> Result<ToolSpec> {
    if tool.get("type").and_then(Value::as_str) != Some("function") {
        return Err(unsupported("tools", "only supports entries of type 'function'"));
    }
    let function = tool.get("function").ok_or_else(|| invalid("a tool needs a 'function' object"))?;
    let name = function.get("name").and_then(Value::as_str).unwrap_or_default();
    let valid =
        !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c));
    if !valid {
        return Err(invalid(format!("invalid function name {name:?}")));
    }
    if name.starts_with("helios_") || name.contains("__") {
        return Err(invalid(format!("function name {name:?} collides with Helios's reserved names")));
    }
    Ok(ToolSpec {
        name: name.to_string(),
        description: function.get("description").and_then(Value::as_str).unwrap_or_default().to_string(),
        parameters: function.get("parameters").cloned().unwrap_or_else(|| serde_json::json!({"type": "object"})),
    })
}

pub fn normalize(request: &ChatCompletionRequest, headers: &ChatHeaders) -> Result<NormalizedRequest> {
    if request.model.trim().is_empty() {
        return Err(invalid("'model' is required: a Gravity Agent id or name"));
    }
    if request.n.is_some_and(|n| n != 1) {
        return Err(unsupported("n", "only supports 1"));
    }
    if !matches!(request.logprobs, None | Some(Value::Null) | Some(Value::Bool(false))) {
        return Err(unsupported("logprobs", "is not supported"));
    }
    for (name, value) in [("audio", &request.audio), ("prediction", &request.prediction)] {
        if !matches!(value, None | Some(Value::Null)) {
            return Err(unsupported(name, "is not supported"));
        }
    }
    let text_only = |v: &Value| v.as_array().is_some_and(|a| a.iter().all(|m| m == "text"));
    if request.modalities.as_ref().is_some_and(|m| !m.is_null() && !text_only(m)) {
        return Err(unsupported("modalities", "only supports text"));
    }
    if let Some(format) = request.response_format.as_ref().filter(|f| !f.is_null())
        && !matches!(format.get("type").and_then(Value::as_str), Some("text" | "json_object" | "json_schema"))
    {
        return Err(unsupported("response_format", "must be text, json_object or json_schema"));
    }

    let mut instructions = Vec::new();
    let mut history = Vec::new();
    for m in &request.messages {
        let has_calls = m.tool_calls.as_ref().is_some_and(|c| !c.is_empty());
        let role = match m.role.as_str() {
            "system" | "developer" => {
                check_content(&m.content, &m.role, false)?;
                instructions.push(content_text(&m.content));
                continue;
            }
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            other => return Err(invalid(format!("unsupported message role {other:?}"))),
        };
        check_content(&m.content, &m.role, has_calls)?;
        if role == Role::Tool && m.tool_call_id.as_deref().is_none_or(str::is_empty) {
            return Err(invalid("a tool message needs 'tool_call_id'"));
        }
        history.push(Message {
            role,
            content: m.content.clone(),
            tool_calls: m.tool_calls.clone().unwrap_or_default(),
            tool_call_id: m.tool_call_id.clone(),
        });
    }
    if !history.iter().any(|m| m.role == Role::User) {
        return Err(invalid("'messages' needs at least one user message"));
    }

    let tools: Vec<ToolSpec> = request.tools.iter().flatten().map(tool_spec).collect::<Result<_>>()?;
    let metadata =
        |key: &str| request.metadata.as_ref().and_then(|m| m.get(key)).and_then(Value::as_str).map(str::to_string);
    let setting = |header: &Option<String>, key: &str| {
        header.clone().filter(|v| !v.trim().is_empty()).or_else(|| metadata(key)).map(|v| v.trim().to_string())
    };
    let wait = match setting(&headers.wait, "helios_wait").as_deref() {
        None | Some("sync") => WaitMode::Sync,
        Some("async") => WaitMode::Async,
        Some(other) => return Err(invalid(format!("x-helios-wait must be 'sync' or 'async', not {other:?}"))),
    };

    Ok(NormalizedRequest {
        model: request.model.trim().to_string(),
        stream: request.stream.unwrap_or(false),
        include_usage: request.stream_options.as_ref().is_some_and(|o| o.include_usage),
        wait,
        instructions: (!instructions.is_empty()).then(|| instructions.join("\n\n")),
        history,
        tool_choice: request.tool_choice.clone().filter(|v| !v.is_null()),
        parallel_tool_calls: request.parallel_tool_calls.filter(|_| !tools.is_empty()),
        tools,
        sampling: Sampling {
            temperature: request.temperature,
            top_p: request.top_p,
            max_tokens: request.max_tokens,
            max_completion_tokens: request.max_completion_tokens,
            stop: request.stop.clone().filter(|v| !v.is_null()),
            seed: request.seed,
        },
        response_format: request
            .response_format
            .clone()
            .filter(|f| !f.is_null() && f.get("type").and_then(Value::as_str) != Some("text")),
        client_user: request.user.clone(),
        project: setting(&headers.project, "helios_project"),
        chat_id: setting(&headers.chat_id, "helios_chat_id"),
    })
}

/// Identity of a visible message, used to recognise turns a client resends.
pub fn message_hash(message: &Message) -> String {
    let content = match &message.content {
        Value::Null => String::new(),
        other => content_text(other).trim().to_string(),
    };
    let images: Vec<&str> = message
        .content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.pointer("/image_url/url").and_then(Value::as_str))
        .collect();
    let calls: Vec<&str> = message.tool_calls.iter().map(|c| c.id.as_str()).collect();
    let canonical = serde_json::json!([message.role.as_str(), content, images, calls, message.tool_call_id]);
    hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
}

/// What to do with the stored transcript, given what the client sent.
#[derive(Debug, PartialEq, Eq)]
pub struct TranscriptUpdate {
    /// Truncate the stored transcript to this many messages first.
    pub keep: Option<usize>,
    /// Indices into the incoming history of the messages to append, in order.
    pub append: Vec<usize>,
}

/// Clients resend the whole history; some send only the new input. A conversation is shared by
/// everything a user sends to it, so a client may also know only its latest part, or nothing of it.
///
/// Messages are matched by content hash from where the client's history starts in the transcript.
/// The stored tail is only dropped when the client clearly rewrote history: it regenerated (sent a
/// shorter history) or edited a user turn. A client that named no conversation and sent no answer
/// only ever appends. Any other difference — typically a long run's answer that landed after a
/// status question, which the client never saw in that place — keeps what is stored and appends
/// what is unknown.
pub fn reconcile(stored: &[(Role, String)], incoming: &[(Role, String)], explicit: bool) -> TranscriptUpdate {
    let append = |indices: Vec<usize>| TranscriptUpdate { keep: None, append: indices };
    let append_from = |from: usize| (from..incoming.len()).collect::<Vec<_>>();
    let same = |s: &[(Role, String)], i: &[(Role, String)]| s.iter().zip(i).take_while(|(s, i)| s.1 == i.1).count();
    if !explicit && incoming.iter().all(|(role, _)| *role != Role::Assistant) {
        // The same input again (a retry) is already there.
        let repeated = stored.len() >= incoming.len()
            && same(&stored[stored.len() - incoming.len()..], incoming) == incoming.len();
        return append(if repeated { Vec::new() } else { append_from(0) });
    }
    if stored.is_empty() {
        return append(append_from(0));
    }
    // The longest match wins, the latest one among equals; the very start counts when it matches.
    let offset = if same(stored, incoming) > 0 {
        0
    } else {
        (0..stored.len()).max_by_key(|&at| (same(&stored[at..], incoming), at)).unwrap_or(0)
    };
    let tail = &stored[offset..];
    let common = same(tail, incoming);
    let unknown = |known: &[(Role, String)]| {
        (common..incoming.len()).filter(|i| !known.iter().any(|s| s.1 == incoming[*i].1)).collect::<Vec<_>>()
    };
    if common == 0 {
        return append(unknown(stored));
    }
    if common == tail.len() {
        return append(append_from(common));
    }
    let rewrite = |keep: usize| TranscriptUpdate { keep: Some(keep), append: append_from(common) };
    if common == incoming.len() {
        // One message that matches somewhere in the middle is new input, not a regeneration.
        let regenerated = offset == 0 || common >= 2 || tail[1..].iter().all(|(role, _)| *role != Role::User);
        return if regenerated { rewrite(offset + common) } else { append(append_from(0)) };
    }
    if incoming[common].0 == Role::User && tail[common].0 == Role::User {
        return rewrite(offset + common);
    }
    append(unknown(&tail[common..]))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn request(value: Value) -> Result<NormalizedRequest> {
        normalize(&serde_json::from_value(value).unwrap(), &ChatHeaders::default())
    }

    #[test]
    fn splits_instructions_from_history_and_reads_metadata() {
        let r = request(json!({"model":"A","messages":[
            {"role":"system","content":"s1"},
            {"role":"developer","content":[{"type":"text","text":"s2"}]},
            {"role":"user","content":"q"}
        ],"metadata":{"helios_project":"acme","helios_wait":"async"}}))
        .unwrap();
        assert_eq!(r.instructions.as_deref(), Some("s1\n\ns2"));
        assert_eq!(r.history.len(), 1);
        assert_eq!(r.project.as_deref(), Some("acme"));
        assert_eq!(r.wait, WaitMode::Async);
        assert!(!r.stream);
    }

    #[test]
    fn headers_win_over_metadata() {
        let body = serde_json::from_value(json!({"model":"A","messages":[{"role":"user","content":"q"}],
            "metadata":{"helios_project":"b"}}))
        .unwrap();
        let headers = ChatHeaders { project: Some("h".into()), ..Default::default() };
        assert_eq!(normalize(&body, &headers).unwrap().project.as_deref(), Some("h"));
    }

    #[test]
    fn rejects_what_cannot_be_honoured() {
        let user = json!([{"role":"user","content":"q"}]);
        for (extra, param) in [
            (json!({"n":2}), "n"),
            (json!({"logprobs":true}), "logprobs"),
            (json!({"audio":{}}), "audio"),
            (json!({"modalities":["audio"]}), "modalities"),
            (json!({"prediction":{}}), "prediction"),
            (json!({"response_format":{"type":"xml"}}), "response_format"),
        ] {
            let mut body = json!({"model":"A","messages":user});
            body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            match request(body) {
                Err(Error::UnsupportedParameter { param: got, .. }) => assert_eq!(got, param),
                other => panic!("{param}: {other:?}"),
            }
        }
        request(json!({"model":"A","messages":user,"n":1,"logprobs":false,"modalities":["text"]})).unwrap();
        assert!(request(json!({"model":"","messages":user})).is_err());
        assert!(request(json!({"model":"A","messages":[]})).is_err());
        assert!(request(json!({"model":"A","messages":[{"role":"function","content":"x"}]})).is_err());
        assert!(request(json!({"model":"A","messages":[{"role":"tool","content":"x"}]})).is_err());
        let reserved =
            json!({"model":"A","messages":user,"tools":[{"type":"function","function":{"name":"helios_x"}}]});
        assert!(request(reserved).is_err());
    }

    fn turns(items: &[&str]) -> Vec<(Role, String)> {
        items
            .iter()
            .map(|s| {
                let role = if s.starts_with('u') { Role::User } else { Role::Assistant };
                (role, s.to_string())
            })
            .collect()
    }

    fn check(stored: &[&str], incoming: &[&str], keep: Option<usize>, append: &[usize]) {
        let update = reconcile(&turns(stored), &turns(incoming), true);
        assert_eq!(update, TranscriptUpdate { keep, append: append.to_vec() }, "{stored:?} / {incoming:?}");
    }

    #[test]
    fn only_new_turns_are_appended() {
        // The usual resend.
        check(&["u1", "a1"], &["u1", "a1", "u2"], None, &[2]);
        // Only the new input (explicit chat id).
        check(&["u1", "a1"], &["u2"], None, &[0]);
        // Regenerate: the stored answer goes away.
        check(&["u1", "a1"], &["u1"], Some(1), &[]);
        // An edited user turn replaces the tail.
        check(&["u1", "a1", "u2", "a2"], &["u1", "a1", "u2b"], Some(2), &[2]);
        // A new chat.
        check(&[], &["u1"], None, &[0]);
    }

    #[test]
    fn an_answer_that_landed_after_a_status_question_survives() {
        let stored = ["u1", "a-ack", "u2", "a2", "a-final"];
        // The client never got the final answer.
        check(&stored, &["u1", "a-ack", "u2", "a2", "u3"], None, &[4]);
        // The client got it in the original stream, in a different place.
        check(&stored, &["u1", "a-final", "u2", "a2", "u3"], None, &[4]);
    }

    #[test]
    fn a_client_that_knows_only_part_of_a_conversation_never_wipes_it() {
        let stored = ["u1", "a1", "u2", "a2"];
        // A fresh chat of a client without conversation ids, then its follow-up with the id.
        assert_eq!(
            reconcile(&turns(&stored), &turns(&["u3"]), false),
            TranscriptUpdate { keep: None, append: vec![0] }
        );
        let after = ["u1", "a1", "u2", "a2", "u3", "a3"];
        check(&after, &["u3", "a3", "u4"], None, &[2]);
        // The fresh chat starts with the same words as the conversation did.
        check(&["u1", "a1", "u1", "a9"], &["u1", "a9", "u4"], None, &[2]);
        // Nothing in common at all.
        check(&stored, &["u7", "a7", "u8"], None, &[0, 1, 2]);
        // Repeating an old message is new input; regenerating the latest answer is not.
        check(&after, &["u2"], None, &[0]);
        check(&after, &["u3"], Some(5), &[]);
        // A retry of an unanswered input is stored once.
        assert_eq!(reconcile(&turns(&["u1"]), &turns(&["u1"]), false), TranscriptUpdate { keep: None, append: vec![] });
    }

    #[test]
    fn hashes_ignore_surrounding_whitespace_only() {
        let a = message_hash(&Message::assistant("answer"));
        assert_eq!(a, message_hash(&Message::assistant("answer\n")));
        assert_ne!(a, message_hash(&Message::user("answer")));
        assert_ne!(a, message_hash(&Message::assistant("answer!")));
    }
}
