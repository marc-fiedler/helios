//! One tiny call per real provider. Each test is skipped unless its variables are set:
//! `HELIOS_TEST_HF_TOKEN` + `HELIOS_TEST_HF_MODEL`, `HELIOS_TEST_GOOGLE_API_KEY` +
//! `HELIOS_TEST_GOOGLE_MODEL`.

use std::collections::BTreeMap;

use helios_core::mcp::spec::normalize;
use helios_core::providers::metered::collect;
use helios_core::providers::{
    ChatCall, DefaultFactory, Message, ProviderFactory, ProviderKind, ProviderSettings, Purpose,
};
use helios_core::testing::mcp_server::{Seen, spawn};
use tokio_util::sync::CancellationToken;

async fn tiny_call(kind: ProviderKind, secret_field: &str, token_var: &str, model_var: &str) {
    let (Ok(token), Ok(model)) = (std::env::var(token_var), std::env::var(model_var)) else {
        eprintln!("skipped: set {token_var} and {model_var}");
        return;
    };
    let provider = DefaultFactory::new(std::env::temp_dir().join("helios-live"), 4).build(&ProviderSettings {
        id: uuid::Uuid::new_v4(),
        kind,
        name: "live".into(),
        config: BTreeMap::new(),
        credentials: BTreeMap::from([(secret_field.to_string(), token)]),
    });
    let mut call = ChatCall::new(model, Purpose::Test, vec![Message::user("Reply with the single word: pong")]);
    call.sampling.max_tokens = Some(64);
    let stream = provider.chat(call, CancellationToken::new()).await.expect("the call starts");
    let completion = collect(stream, |_| ()).await.expect("the call completes");
    assert!(!completion.text.is_empty());
}

#[tokio::test]
#[ignore = "needs a real Hugging Face token"]
async fn hugging_face() {
    tiny_call(ProviderKind::Huggingface, "token", "HELIOS_TEST_HF_TOKEN", "HELIOS_TEST_HF_MODEL").await;
}

#[tokio::test]
#[ignore = "needs a real Google AI Studio key"]
async fn google_ai_studio() {
    tiny_call(ProviderKind::GoogleAiStudio, "api_key", "HELIOS_TEST_GOOGLE_API_KEY", "HELIOS_TEST_GOOGLE_MODEL").await;
}

/// A real call through an installed CLI with its host login.
async fn cli_call(kind: ProviderKind, binary_var: &str, model_var: &str) {
    let Ok(binary) = std::env::var(binary_var) else {
        eprintln!("skipped: set {binary_var} (and optionally {model_var})");
        return;
    };
    let provider = DefaultFactory::new(std::env::temp_dir().join("helios-live"), 4).build(&ProviderSettings {
        id: uuid::Uuid::new_v4(),
        kind,
        name: "live".into(),
        config: BTreeMap::from([("binary".to_string(), binary)]),
        credentials: BTreeMap::new(),
    });
    let model = std::env::var(model_var).unwrap_or_default();
    let call = ChatCall::new(model, Purpose::Test, vec![Message::user("Reply with the single word: pong")]);
    let stream = provider.chat(call, CancellationToken::new()).await.expect("the call starts");
    let completion = collect(stream, |_| ()).await.expect("the call completes");
    assert!(completion.text.to_lowercase().contains("pong"), "{}", completion.text);
    assert!(completion.usage.completion_tokens > 0);
}

#[tokio::test]
#[ignore = "uses the Claude CLI login: set HELIOS_TEST_CLAUDE_BIN"]
async fn claude_code_cli() {
    cli_call(ProviderKind::ClaudeCodeCli, "HELIOS_TEST_CLAUDE_BIN", "HELIOS_TEST_CLAUDE_MODEL").await;
}

#[tokio::test]
#[ignore = "uses the Codex CLI login: set HELIOS_TEST_CODEX_BIN"]
async fn codex_cli() {
    cli_call(ProviderKind::CodexCli, "HELIOS_TEST_CODEX_BIN", "HELIOS_TEST_CODEX_MODEL").await;
}

/// The CLI mounts a granted HTTP MCP server, with its secret header, and calls it.
async fn cli_mcp_call(kind: ProviderKind, binary_var: &str, model_var: &str) {
    let Ok(binary) = std::env::var(binary_var) else {
        eprintln!("skipped: set {binary_var}");
        return;
    };
    let seen = std::sync::Arc::new(Seen::default());
    let url = spawn(seen.clone()).await;
    let body = serde_json::json!({"url": url, "headers": {"Authorization": "Bearer live-mcp-token"}}).to_string();
    let provider = DefaultFactory::new(std::env::temp_dir().join("helios-live"), 6).build(&ProviderSettings {
        id: uuid::Uuid::new_v4(),
        kind,
        name: "live".into(),
        config: BTreeMap::from([("binary".to_string(), binary)]),
        credentials: BTreeMap::new(),
    });
    let model = std::env::var(model_var).unwrap_or_default();
    let prompt = "Use the incident search tool with the query 'database' and report the ticket id it returns.";
    let mut call = ChatCall::new(model, Purpose::Test, vec![Message::user(prompt)]);
    call.mcp_servers = vec![normalize("incidents", &body, false).expect("spec")];
    let stream = provider.chat(call, CancellationToken::new()).await.expect("the call starts");
    let completion = collect(stream, |_| ()).await.expect("the call completes");
    assert_eq!(*seen.searches.lock().unwrap(), ["database"], "{}", completion.text);
    assert!(completion.text.contains("INC-1"), "{}", completion.text);
    assert!(seen.authorization.lock().unwrap().iter().any(|a| a == "Bearer live-mcp-token"));
}

#[tokio::test]
#[ignore = "uses the Claude CLI login: set HELIOS_TEST_CLAUDE_BIN"]
async fn claude_code_cli_mcp() {
    cli_mcp_call(ProviderKind::ClaudeCodeCli, "HELIOS_TEST_CLAUDE_BIN", "HELIOS_TEST_CLAUDE_MODEL").await;
}

#[tokio::test]
#[ignore = "uses the Codex CLI login: set HELIOS_TEST_CODEX_BIN"]
async fn codex_cli_mcp() {
    cli_mcp_call(ProviderKind::CodexCli, "HELIOS_TEST_CODEX_BIN", "HELIOS_TEST_CODEX_MODEL").await;
}

/// The installed CLI reports its models; no model call.
async fn cli_models(kind: ProviderKind, binary_var: &str) {
    let Ok(binary) = std::env::var(binary_var) else {
        eprintln!("skipped: set {binary_var}");
        return;
    };
    let provider = DefaultFactory::new(std::env::temp_dir().join("helios-live"), 4).build(&ProviderSettings {
        id: uuid::Uuid::new_v4(),
        kind,
        name: "live".into(),
        config: BTreeMap::from([("binary".to_string(), binary)]),
        credentials: BTreeMap::new(),
    });
    let models = provider.list_models().await.expect("the CLI lists its models");
    eprintln!("{:?}", models.iter().map(|m| &m.model_id).collect::<Vec<_>>());
    assert!(!models.is_empty());
}

#[tokio::test]
#[ignore = "uses the Claude CLI login: set HELIOS_TEST_CLAUDE_BIN"]
async fn claude_code_cli_models() {
    cli_models(ProviderKind::ClaudeCodeCli, "HELIOS_TEST_CLAUDE_BIN").await;
}

#[tokio::test]
#[ignore = "uses the Codex CLI login: set HELIOS_TEST_CODEX_BIN"]
async fn codex_cli_models() {
    cli_models(ProviderKind::CodexCli, "HELIOS_TEST_CODEX_BIN").await;
}
