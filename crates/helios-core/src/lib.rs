//! # Helios core
//!
//! All business logic lives here as methods on [`Helios`]; the HTTP surfaces are thin adapters.
//! See `docs/ARCHITECTURE.md`.

pub mod auth;
pub mod chat;
pub mod config;
pub mod crypto;
pub mod error;
pub mod gravity;
mod locks;
pub mod mcp;
pub mod media;
pub mod memory;
pub mod models;
pub mod orchestrator;
pub mod persona;
pub mod projects;
pub mod providers;
pub mod retention;
pub mod runs;
pub mod specialisation;
pub mod stats;
pub mod status;
pub mod store;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod trace;
pub mod traces;

use std::sync::Arc;

pub use config::Config;
pub use error::{Error, Result};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The outbound dependencies, each behind a trait so tests can substitute them.
pub struct Dependencies {
    pub catalog: Arc<dyn gravity::Catalog>,
    pub providers: Arc<dyn providers::ProviderFactory>,
    pub memory: Arc<dyn memory::Memory>,
    pub memory_timing: memory::Timing,
    pub secret_resolver: Arc<dyn mcp::secrets::SecretResolver>,
}

impl Dependencies {
    pub fn from_config(config: &Config) -> Result<Self> {
        let grpc = gravity::GrpcCatalog::new(&config.gravity_grpc_url, config.snakenet_token.clone())?
            .with_web_url(&config.gravity_web_url);
        Ok(Self {
            catalog: Arc::new(gravity::CachedCatalog::new(Arc::new(grpc), config.gravity_cache)),
            providers: Arc::new(providers::DefaultFactory::new(config.cli_workdir.clone(), config.max_tool_rounds)),
            memory: Arc::new(memory::GrpcMemory::new(&config.singularity_grpc_url)?),
            memory_timing: Default::default(),
            secret_resolver: Arc::new(mcp::secrets::EnvSecretResolver::new()),
        })
    }
}

/// The log filter the server uses for a requested `RUST_LOG`. `rmcp` logs whole tool arguments and
/// results at debug level, which may hold secrets and user content, so it is capped whatever was
/// asked for (later directives win).
pub fn log_filter(requested: &str) -> String {
    format!("{requested},rmcp=warn")
}

/// The one facade every surface calls.
pub struct Helios {
    pub config: Config,
    pub(crate) store: store::Store,
    pub(crate) secrets: crypto::SecretBox,
    pub(crate) catalog: Arc<dyn gravity::Catalog>,
    pub(crate) providers: Arc<dyn providers::ProviderFactory>,
    pub(crate) runs: runs::RunManager,
    /// Which models are awake and which just failed.
    pub(crate) activity: orchestrator::activity::ModelActivity,
    /// Why a provider's quota could not be read at the last poll.
    pub(crate) quota_errors: std::sync::Mutex<std::collections::HashMap<uuid::Uuid, String>>,
    pub(crate) tracer: trace::Tracer,
    pub(crate) memory: Arc<dyn memory::Memory>,
    pub(crate) memory_writer: memory::MemoryWriter,
    pub(crate) secret_resolver: Arc<dyn mcp::secrets::SecretResolver>,
    /// Held while a conversation's memory is written or the conversation is deleted.
    pub(crate) chat_locks: locks::Locks<uuid::Uuid>,
    /// Held while a user's projects or active conversation are resolved or removed.
    pub(crate) user_locks: locks::Locks<i64>,
}

impl Helios {
    /// Validate the required secrets, connect to PostgreSQL and apply migrations.
    pub async fn connect(config: Config) -> Result<Arc<Self>> {
        let dependencies = Dependencies::from_config(&config)?;
        Self::connect_with(config, dependencies).await
    }

    pub async fn connect_with(config: Config, dependencies: Dependencies) -> Result<Arc<Self>> {
        config.require_serve_secrets()?;
        let secrets = crypto::SecretBox::from_base64(config.secret_key.expose())?;
        let store = store::Store::connect(&config).await?;
        if config.admin_token.is_empty() {
            tracing::warn!("HELIOS_ADMIN_TOKEN is empty: the admin surface is open to anyone who can reach it");
        }
        let Dependencies { catalog, providers, memory, memory_timing, secret_resolver } = dependencies;
        let memory_writer = memory::MemoryWriter::new(memory_timing);
        let tracer = trace::Tracer::start(store.clone(), config.trace_content);
        let interrupted = store.interrupt_stale_runs().await?;
        if interrupted > 0 {
            tracing::warn!(runs = interrupted, "marked runs of a previous process as interrupted");
        }
        let activity = orchestrator::activity::ModelActivity::with_history(store.model_history().await?);
        Ok(Arc::new(Self {
            config,
            store,
            secrets,
            catalog,
            providers,
            runs: Default::default(),
            activity,
            quota_errors: Default::default(),
            tracer,
            memory,
            memory_writer,
            secret_resolver,
            chat_locks: Default::default(),
            user_locks: Default::default(),
        }))
    }

    /// Chats whose transcript is still waiting to reach Singularity.
    pub fn memory_backlog(&self) -> usize {
        self.memory_writer.backlog()
    }

    /// Write everything still buffered. Call before the process ends.
    pub async fn flush(&self) {
        self.tracer.flush().await;
    }
}
