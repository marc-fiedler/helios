//! The CLI parsers against output captured in spikes S1 and S2, and the command lines.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::claude_code::{self, ClaudeCode};
use super::cli::LineParser;
use super::codex::{self, Codex, parse_rate_limits};
use super::types::*;
use super::{ProviderKind, ProviderSettings};
use crate::mcp::spec::{McpServerSpec, Transport};

fn parse(parser: &mut impl LineParser, fixture: &str) -> Vec<ChatEvent> {
    let mut events = Vec::new();
    for line in fixture.lines() {
        events.extend(parser.line(&serde_json::from_str(line).unwrap()).unwrap());
    }
    events.extend(parser.finish().unwrap());
    events
}

fn text(events: &[ChatEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            ChatEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn usage(events: &[ChatEvent]) -> TokenUsage {
    events
        .iter()
        .find_map(|e| match e {
            ChatEvent::Usage(u) => Some(*u),
            _ => None,
        })
        .expect("usage")
}

fn tools(events: &[ChatEvent]) -> Vec<(&str, &str)> {
    events
        .iter()
        .filter_map(|e| match e {
            ChatEvent::ExternalTool { name, result_preview, .. } => Some((name.as_str(), result_preview.as_str())),
            _ => None,
        })
        .collect()
}

#[test]
fn claude_text_usage_and_rate_limits() {
    let events =
        parse(&mut claude_code::Parser::new(false), include_str!("../../tests/fixtures/cli/claude_text.jsonl"));
    assert_eq!(text(&events), "pong", "partial deltas are not repeated by the full message");
    assert_eq!(usage(&events), TokenUsage { prompt_tokens: 643, completion_tokens: 4, cached_tokens: 0 });
    let quota = events
        .iter()
        .find_map(|e| match e {
            ChatEvent::Quota(q) => Some(q.clone()),
            _ => None,
        })
        .expect("quota");
    assert_eq!(quota.session_used_pct, Some(42.0));
    assert_eq!(quota.weekly_used_pct, Some(17.0));
    assert_eq!(quota.session_resets_at.unwrap().timestamp(), 1_796_436_600);
    assert!(matches!(events.last(), Some(ChatEvent::Done { .. })));
}

#[test]
fn claude_tool_use_and_structured_output() {
    let events = parse(&mut claude_code::Parser::new(false), include_str!("../../tests/fixtures/cli/claude_mcp.jsonl"));
    assert_eq!(tools(&events), [("probe__secret_word", "PELICAN-42")]);
    assert!(text(&events).starts_with("PELICAN-42"));

    let events =
        parse(&mut claude_code::Parser::new(true), include_str!("../../tests/fixtures/cli/claude_schema.jsonl"));
    assert_eq!(serde_json::from_str::<Value>(&text(&events)).unwrap(), json!({"answer": "pong"}));
    assert!(tools(&events).is_empty(), "StructuredOutput is not a tool of ours");
}

#[test]
fn claude_failures_and_truncated_output() {
    let mut parser = claude_code::Parser::new(false);
    let error = parser
        .line(&json!({"type":"result","subtype":"success","is_error":true,"result":"Claude usage limit reached"}))
        .unwrap_err();
    assert_eq!(error.kind, ProviderErrorKind::RateLimited);
    assert!(claude_code::Parser::new(false).finish().is_err());
}

#[test]
fn codex_text_tools_and_usage() {
    let events = parse(&mut codex::Parser::default(), include_str!("../../tests/fixtures/cli/codex_text.jsonl"));
    assert_eq!(text(&events), "pong");
    assert_eq!(usage(&events), TokenUsage { prompt_tokens: 17_080, completion_tokens: 5, cached_tokens: 13_696 });

    let events = parse(&mut codex::Parser::default(), include_str!("../../tests/fixtures/cli/codex_mcp.jsonl"));
    let used = tools(&events);
    assert_eq!(used[0], ("probe__secret_word", "PELICAN-42"));
    assert!(used.iter().all(|(name, _)| !name.starts_with("codex__")));

    let mut parser = codex::Parser::default();
    assert!(parser.line(&json!({"type":"turn.failed","error":{"message":"boom"}})).is_err());
    assert!(codex::Parser::default().finish().is_err());
}

#[test]
fn codex_rate_limits() {
    let message = serde_json::from_str(include_str!("../../tests/fixtures/cli/codex_rate_limits.json")).unwrap();
    let quota = parse_rate_limits(&message).unwrap();
    assert_eq!((quota.session_used_pct, quota.weekly_used_pct), (Some(37.0), Some(61.0)));
    assert_eq!(quota.weekly_resets_at.unwrap().timestamp(), 1_797_028_799);
    assert!(parse_rate_limits(&json!({"error": {}})).is_none());
}

fn settings(kind: ProviderKind, pairs: &[(&str, &str)], secrets: &[(&str, &str)]) -> ProviderSettings {
    let map = |p: &[(&str, &str)]| p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    ProviderSettings {
        id: uuid::Uuid::new_v4(),
        kind,
        name: "cli".into(),
        config: map(pairs),
        credentials: map(secrets),
    }
}

fn call_with_server() -> ChatCall {
    let mut call = ChatCall::new("model-x", Purpose::Worker, vec![Message::system("SYS"), Message::user("go")]);
    call.mcp_servers = vec![McpServerSpec {
        name: "jira.readonly".into(),
        transport: Transport::Http {
            url: "https://x/mcp".into(),
            headers: BTreeMap::from([("Authorization".into(), "Bearer mcp-secret-token".into())]),
        },
    }];
    call.response_format = Some(crate::orchestrator::plan::response_format());
    call
}

fn after<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
    args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect()
}

#[test]
fn claude_command_line_grants_only_the_plans_servers_and_no_builtin_tools() {
    let provider = ClaudeCode::new(
        &settings(ProviderKind::ClaudeCodeCli, &[("auth_mode", "token")], &[("oauth_token", "oauth-secret-token")]),
        std::env::temp_dir().join("helios-test-claude"),
        Arc::new(Semaphore::new(1)),
        12,
    );
    let invocation = provider.invocation(&call_with_server()).unwrap();
    let args = &invocation.args;
    assert_eq!(after(args, "--tools"), [""]);
    assert_eq!(after(args, "--allowedTools"), ["mcp__jira_readonly"]);
    assert_eq!(after(args, "--model"), ["model-x"]);
    assert_eq!(after(args, "--setting-sources"), [""]);
    assert!(args.contains(&"--strict-mcp-config".to_string()));
    assert!(!after(args, "--json-schema")[0].contains("$schema"));
    assert_eq!(invocation.env["CLAUDE_CODE_OAUTH_TOKEN"], "oauth-secret-token");
    assert_eq!(invocation.stdin, "go");
    // No secret and no prompt on the command line.
    let joined = args.join(" ");
    assert!(!joined.contains("secret-token") && !joined.contains("SYS"), "{joined}");
    let directory = invocation.scratch.path().to_path_buf();
    assert!(std::fs::read_to_string(directory.join("mcp.json")).unwrap().contains("mcp-secret-token"));
    drop(invocation);
    assert!(!directory.exists());
}

#[test]
fn codex_command_line_disables_local_tools_and_keeps_secrets_in_the_environment() {
    let provider = Codex::new(
        &settings(ProviderKind::CodexCli, &[], &[]),
        std::env::temp_dir().join("helios-test-codex"),
        Arc::new(Semaphore::new(1)),
    );
    let invocation = provider.invocation(&call_with_server()).unwrap();
    let args = &invocation.args;
    let disabled = after(args, "--disable");
    assert!(disabled.contains(&"shell_tool") && disabled.contains(&"unified_exec"));
    assert!(!disabled.contains(&"code_mode_host"), "MCP needs it");
    assert_eq!(after(args, "--sandbox"), ["read-only"]);
    assert!(args.contains(&"--strict-config".to_string()) && args.contains(&"--ignore-user-config".to_string()));
    let overrides = after(args, "-c");
    assert!(overrides.contains(&"mcp_servers.jira_readonly.url=\"https://x/mcp\""));
    assert!(overrides.contains(&"mcp_servers.jira_readonly.env_http_headers={\"Authorization\"=\"HELIOS_MCP_0\"}"));
    assert_eq!(invocation.env["HELIOS_MCP_0"], "Bearer mcp-secret-token");
    assert!(!args.join(" ").contains("mcp-secret-token"));
    assert_eq!(args.last().map(String::as_str), Some("-"));
    let schema = std::fs::read_to_string(after(args, "--output-schema")[0]).unwrap();
    assert!(schema.contains("\"additionalProperties\":false"));
    assert!(!invocation.env.contains_key("OPENAI_API_KEY"));
}

#[test]
fn claude_models_are_listed_once_under_their_full_ids() {
    let answer = json!({"type":"control_response","response":{"subtype":"success","response":{"models":[
        {"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)"},
        {"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5"},
        {"value":"claude-sonnet-4-6","resolvedModel":"claude-sonnet-4-6","displayName":"Sonnet 4.6"}
    ]}}});
    let models = claude_code::parse_models(&answer).unwrap();
    let listed: Vec<_> = models.iter().map(|m| (m.model_id.as_str(), m.display_name.as_str())).collect();
    assert_eq!(listed, [("claude-opus-5-5", "Opus 5.5"), ("claude-sonnet-4-6", "Sonnet 4.6")]);

    let only_default = json!({"response":{"response":{"models":[
        {"value":"default","resolvedModel":"claude-x","displayName":"Default (recommended)"}
    ]}}});
    assert_eq!(claude_code::parse_models(&only_default).unwrap()[0].display_name, "claude-x");
    assert!(claude_code::parse_models(&json!({"response":{"subtype":"error"}})).is_err());
}

#[test]
fn codex_models_skip_hidden_ones_and_carry_the_cursor() {
    let page = json!({"id":2,"result":{"data":[
        {"model":"gpt-a","displayName":"GPT-A","hidden":false},
        {"model":"gpt-internal","displayName":"Internal","hidden":true}
    ],"nextCursor":"more"}});
    let (models, cursor) = codex::parse_models(&page).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!((models[0].model_id.as_str(), models[0].display_name.as_str()), ("gpt-a", "GPT-A"));
    assert_eq!(cursor.as_deref(), Some("more"));
    assert!(codex::parse_models(&json!({"id":2})).is_err());
}

#[test]
fn files_in_mcp_results_of_both_clis_are_passed_on() {
    let media = |events: Vec<ChatEvent>| -> Vec<String> {
        events.into_iter().filter_map(|e| if let ChatEvent::Media(m) = e { Some(m.url) } else { None }).collect()
    };
    let mut claude = claude_code::Parser::new(false);
    claude
        .line(&json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "mcp__paint__draw", "input": {}}]}}))
        .unwrap();
    let result = claude
        .line(&json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": [
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]}]}}))
        .unwrap();
    assert_eq!(media(result), ["data:image/png;base64,AAAA"]);

    let codex = codex::Parser::default()
        .line(&json!({"type": "item.completed", "item": {"type": "mcp_tool_call", "server": "voice", "tool": "say",
            "result": {"content": [{"type": "audio", "data": "BBBB", "mimeType": "audio/mpeg"}]}}}))
        .unwrap();
    assert_eq!(media(codex), ["data:audio/mpeg;base64,BBBB"]);
}
