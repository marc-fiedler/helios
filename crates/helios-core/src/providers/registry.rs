//! The provider kinds Helios knows, with the form schema the SPA renders from.
//!
//! Adding a kind: a new module implementing `LlmProvider`, a [`ProviderKind`] variant and a
//! descriptor here, plus a migration extending the `providers.kind` CHECK.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Huggingface,
    GoogleAiStudio,
    ClaudeCodeCli,
    CodexCli,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Huggingface => "huggingface",
            Self::GoogleAiStudio => "google_ai_studio",
            Self::ClaudeCodeCli => "claude_code_cli",
            Self::CodexCli => "codex_cli",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        descriptors()
            .iter()
            .find(|d| d.kind.as_str() == s)
            .map(|d| d.kind)
            .ok_or_else(|| Error::InvalidInput(format!("unknown provider kind {s:?}")))
    }

    pub fn is_cli(self) -> bool {
        matches!(self, Self::ClaudeCodeCli | Self::CodexCli)
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FieldSpec {
    pub name: &'static str,
    pub label: &'static str,
    /// Stored encrypted and never returned.
    pub secret: bool,
    pub required: bool,
    pub default: Option<&'static str>,
    pub help: &'static str,
    /// Allowed values; empty = free text.
    pub options: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum QuotaKind {
    None,
    /// Session and weekly usage windows.
    Windows,
    /// Remaining credits.
    Credits,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Capabilities {
    pub streaming: bool,
    pub tool_calls: bool,
    pub json_schema_output: bool,
    pub model_listing: bool,
    /// The provider runs MCP tool loops itself (CLI kinds).
    pub runs_mcp_itself: bool,
    pub quota: QuotaKind,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProviderKindDescriptor {
    pub kind: ProviderKind,
    pub label: &'static str,
    pub description: &'static str,
    pub fields: &'static [FieldSpec],
    pub capabilities: Capabilities,
    pub suggested_models: &'static [&'static str],
}

const fn field(name: &'static str, label: &'static str, help: &'static str) -> FieldSpec {
    FieldSpec { name, label, secret: false, required: false, default: None, help, options: &[] }
}

const fn secret(name: &'static str, label: &'static str, help: &'static str) -> FieldSpec {
    FieldSpec { name, label, secret: true, required: false, default: None, help, options: &[] }
}

pub const HF_DEFAULT_BASE_URL: &str = "https://router.huggingface.co/v1";
pub const GOOGLE_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";
pub const DEFAULT_MAX_CONCURRENCY: &str = "2";

const MAX_CONCURRENCY: FieldSpec = FieldSpec {
    default: Some(DEFAULT_MAX_CONCURRENCY),
    ..field("max_concurrency", "Max. parallel calls", "Subscription CLIs rate-limit hard.")
};

static DESCRIPTORS: [ProviderKindDescriptor; 4] = [
    ProviderKindDescriptor {
        kind: ProviderKind::Huggingface,
        label: "Hugging Face Endpoint",
        description: "OpenAI-compatible endpoint: a dedicated Inference Endpoint (TGI/vLLM) or the Inference Providers router.",
        fields: &[
            FieldSpec {
                required: true,
                default: Some(HF_DEFAULT_BASE_URL),
                ..field("base_url", "Base URL", "Ends before /chat/completions, e.g. https://router.huggingface.co/v1")
            },
            FieldSpec { required: true, ..secret("token", "Access token", "Hugging Face token (hf_…)") },
        ],
        capabilities: Capabilities {
            streaming: true,
            tool_calls: true,
            json_schema_output: true,
            model_listing: true,
            runs_mcp_itself: false,
            quota: QuotaKind::Credits,
        },
        suggested_models: &[],
    },
    ProviderKindDescriptor {
        kind: ProviderKind::GoogleAiStudio,
        label: "Google AI Studio",
        description: "Gemini models through the OpenAI-compatible endpoint.",
        fields: &[
            FieldSpec { required: true, ..secret("api_key", "API key", "AI Studio key") },
            FieldSpec {
                default: Some(GOOGLE_DEFAULT_BASE_URL),
                ..field("base_url", "Base URL", "OpenAI-compatible Gemini endpoint")
            },
        ],
        capabilities: Capabilities {
            streaming: true,
            tool_calls: true,
            json_schema_output: true,
            model_listing: true,
            runs_mcp_itself: false,
            quota: QuotaKind::None,
        },
        suggested_models: &[],
    },
    ProviderKindDescriptor {
        kind: ProviderKind::ClaudeCodeCli,
        label: "Claude Code CLI",
        description: "Runs the `claude` CLI installed next to Helios (subscription or API key).",
        fields: &[
            FieldSpec { default: Some("claude"), ..field("binary", "Binary", "Name on PATH or absolute path") },
            FieldSpec {
                default: Some("login"),
                options: &["login", "token", "api_key"],
                ..field("auth_mode", "Authentication", "login = the host's existing `claude` login")
            },
            secret("oauth_token", "OAuth token", "From `claude setup-token`; for auth mode token"),
            secret("api_key", "Anthropic API key", "For auth mode api_key (API billing)"),
            MAX_CONCURRENCY,
        ],
        capabilities: Capabilities {
            streaming: true,
            tool_calls: false,
            json_schema_output: true,
            model_listing: false,
            runs_mcp_itself: true,
            quota: QuotaKind::Windows,
        },
        suggested_models: &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5", "claude-fable-5-2"],
    },
    ProviderKindDescriptor {
        kind: ProviderKind::CodexCli,
        label: "OpenAI Codex CLI",
        description: "Runs the `codex` CLI installed next to Helios (ChatGPT plan or API key).",
        fields: &[
            FieldSpec { default: Some("codex"), ..field("binary", "Binary", "Name on PATH or absolute path") },
            FieldSpec {
                default: Some("login"),
                options: &["login", "api_key"],
                ..field("auth_mode", "Authentication", "login = the host's existing `codex login`")
            },
            secret("api_key", "OpenAI API key", "For auth mode api_key"),
            MAX_CONCURRENCY,
        ],
        capabilities: Capabilities {
            streaming: true,
            tool_calls: false,
            json_schema_output: true,
            model_listing: false,
            runs_mcp_itself: true,
            quota: QuotaKind::Windows,
        },
        suggested_models: &["gpt-5-codex", "gpt-5"],
    },
];

pub fn descriptors() -> &'static [ProviderKindDescriptor] {
    &DESCRIPTORS
}

pub fn descriptor(kind: ProviderKind) -> &'static ProviderKindDescriptor {
    DESCRIPTORS.iter().find(|d| d.kind == kind).expect("every kind has a descriptor")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_one_descriptor_and_round_trips() {
        for d in descriptors() {
            assert_eq!(ProviderKind::parse(d.kind.as_str()).unwrap(), d.kind);
            assert_eq!(serde_json::to_value(d.kind).unwrap(), d.kind.as_str());
            assert_eq!(descriptor(d.kind).label, d.label);
        }
        assert!(ProviderKind::parse("openai").is_err());
    }
}
