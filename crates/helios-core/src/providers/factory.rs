//! Turns stored settings into a callable provider. Tests substitute their own factory.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;
use uuid::Uuid;

use super::LlmProvider;
use super::claude_code::ClaudeCode;
use super::codex::Codex;
use super::google_ai_studio::GoogleAiStudio;
use super::huggingface::HuggingFace;
use super::registry::{DEFAULT_MAX_CONCURRENCY, ProviderKind};
use crate::config::Secret;

/// A provider's decrypted settings, only alive while an instance is built and used.
#[derive(Clone)]
pub struct ProviderSettings {
    pub id: Uuid,
    pub kind: ProviderKind,
    pub name: String,
    pub config: BTreeMap<String, String>,
    pub credentials: BTreeMap<String, String>,
}

impl std::fmt::Debug for ProviderSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSettings").field("id", &self.id).field("name", &self.name).finish_non_exhaustive()
    }
}

impl ProviderSettings {
    pub fn config_or(&self, key: &str, default: &str) -> String {
        self.config.get(key).cloned().unwrap_or_else(|| default.to_string())
    }

    pub fn secret(&self, key: &str) -> Secret {
        Secret::new(self.credentials.get(key).cloned().unwrap_or_default())
    }
}

pub trait ProviderFactory: Send + Sync {
    fn build(&self, settings: &ProviderSettings) -> Arc<dyn LlmProvider>;
}

pub struct DefaultFactory {
    http: reqwest::Client,
    cli_workdir: PathBuf,
    max_turns: u32,
    /// CLI concurrency limits live as long as the process, not as one instance.
    limits: Mutex<HashMap<(Uuid, u32), Arc<Semaphore>>>,
}

impl DefaultFactory {
    pub fn new(cli_workdir: PathBuf, max_turns: u32) -> Self {
        Self { http: super::openai_compat::http_client(), cli_workdir, max_turns, limits: Mutex::default() }
    }

    fn limit(&self, settings: &ProviderSettings) -> Arc<Semaphore> {
        let size: u32 = settings.config_or("max_concurrency", DEFAULT_MAX_CONCURRENCY).parse().unwrap_or(2).max(1);
        let mut limits = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        limits.entry((settings.id, size)).or_insert_with(|| Arc::new(Semaphore::new(size as usize))).clone()
    }
}

impl ProviderFactory for DefaultFactory {
    fn build(&self, settings: &ProviderSettings) -> Arc<dyn LlmProvider> {
        let workdir = self.cli_workdir.clone();
        match settings.kind {
            ProviderKind::Huggingface => Arc::new(HuggingFace::new(self.http.clone(), settings)),
            ProviderKind::GoogleAiStudio => Arc::new(GoogleAiStudio::new(self.http.clone(), settings)),
            ProviderKind::ClaudeCodeCli => {
                Arc::new(ClaudeCode::new(settings, workdir, self.limit(settings), self.max_turns))
            }
            ProviderKind::CodexCli => Arc::new(Codex::new(settings, workdir, self.limit(settings))),
        }
    }
}
