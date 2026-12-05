//! `HELIOS_*` settings.
//!
//! Every default works against the local development services; secrets have no default. Parsing
//! goes through a lookup function so tests never touch the process environment.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use crate::error::{Error, Result};

/// A secret string whose `Debug` and `Display` never reveal the value.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The clear-text value. Call only at the point of use.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() { "Secret(empty)" } else { "Secret(«redacted»)" })
    }
}

/// How much prompt/output text trace events keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceContent {
    Full,
    Preview,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Json,
}

#[derive(Debug, Clone, Copy)]
pub struct Features {
    pub openapi: bool,
    pub swagger_ui: bool,
    pub spa: bool,
    pub memory: bool,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub bind: SocketAddr,
    pub database_url: Secret,
    pub database_max_connections: u32,
    pub secret_key: Secret,
    pub snakenet_token: Secret,
    pub gravity_grpc_url: String,
    pub gravity_web_url: String,
    pub gravity_cache: Duration,
    pub singularity_grpc_url: String,
    pub project_collection_prefix: String,
    pub default_project: String,
    pub memory_hits: usize,
    pub admin_token: Secret,
    pub max_agents: usize,
    pub max_parallel_agents: usize,
    /// How long a worker model may send nothing before another one is tried.
    pub model_response_timeout: Duration,
    pub agent_timeout: Duration,
    pub run_timeout: Duration,
    pub sync_wait: Duration,
    /// Runs one caller may have working at once; control turns do not count.
    pub max_runs_per_user: usize,
    pub plan_repair_attempts: u32,
    pub max_tool_rounds: u32,
    pub keepalive: Duration,
    /// The largest picture, video or audio file handed to a client.
    pub max_media_bytes: usize,
    pub mcp_allow_stdio: bool,
    pub cli_workdir: PathBuf,
    pub trace_content: TraceContent,
    pub trace_retention_days: u32,
    pub quota_poll: Duration,
    pub features: Features,
    pub log_format: LogFormat,
    pub spa_dir: PathBuf,
}

impl Config {
    /// Read the process environment (after loading `.env` when present).
    pub fn from_env() -> Result<Self> {
        dotenvy::dotenv().ok();
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let env = Env(&lookup);
        let host: IpAddr = env.parse("HELIOS_HOST", IpAddr::from([127, 0, 0, 1]))?;
        let port: u16 = env.parse("HELIOS_PORT", 8440)?;
        let swagger_ui = env.flag("HELIOS_FEATURE_SWAGGER_UI", true)?;
        let trace_content = match env.string("HELIOS_TRACE_CONTENT", "full").as_str() {
            "full" => TraceContent::Full,
            "preview" => TraceContent::Preview,
            "none" => TraceContent::None,
            other => return Err(invalid("HELIOS_TRACE_CONTENT", other, "full | preview | none")),
        };
        let log_format = match env.string("HELIOS_LOG_FORMAT", "pretty").as_str() {
            "pretty" => LogFormat::Pretty,
            "json" => LogFormat::Json,
            other => return Err(invalid("HELIOS_LOG_FORMAT", other, "pretty | json")),
        };
        let default_project = env.string("HELIOS_DEFAULT_PROJECT", "default");
        let project_collection_prefix = env.string("HELIOS_PROJECT_COLLECTION_PREFIX", "helios-project-");
        if project_collection_prefix.len() >= 64 {
            return Err(Error::Config("HELIOS_PROJECT_COLLECTION_PREFIX must be shorter than 64 characters".into()));
        }
        let config = Self {
            bind: SocketAddr::new(host, port),
            database_url: Secret::new(
                env.string("HELIOS_DATABASE_URL", "postgres://helios:helios@localhost:5432/helios"),
            ),
            database_max_connections: env.positive("HELIOS_DATABASE_MAX_CONNECTIONS", 10)?,
            secret_key: Secret::new(env.string("HELIOS_SECRET_KEY", "")),
            snakenet_token: Secret::new(env.string("HELIOS_SNAKENET_TOKEN", "")),
            gravity_grpc_url: env.string("HELIOS_GRAVITY_GRPC_URL", "http://localhost:50051"),
            gravity_web_url: env.string("HELIOS_GRAVITY_WEB_URL", "http://localhost:8000"),
            gravity_cache: env.secs("HELIOS_GRAVITY_CACHE_SECS", 60)?,
            singularity_grpc_url: env.string("HELIOS_SINGULARITY_GRPC_URL", "http://localhost:8421"),
            project_collection_prefix,
            default_project,
            memory_hits: env.parse("HELIOS_MEMORY_HITS", 5)?,
            admin_token: Secret::new(env.string("HELIOS_ADMIN_TOKEN", "")),
            max_agents: env.positive("HELIOS_MAX_AGENTS", 8)? as usize,
            max_parallel_agents: env.positive("HELIOS_MAX_PARALLEL_AGENTS", 4)? as usize,
            model_response_timeout: env.positive_secs("HELIOS_MODEL_RESPONSE_TIMEOUT_SECS", 240)?,
            agent_timeout: env.positive_secs("HELIOS_AGENT_TIMEOUT_SECS", 600)?,
            run_timeout: env.positive_secs("HELIOS_RUN_TIMEOUT_SECS", 1800)?,
            sync_wait: env.secs("HELIOS_SYNC_WAIT_SECS", 300)?,
            max_runs_per_user: env.positive("HELIOS_MAX_RUNS_PER_USER", 3)? as usize,
            plan_repair_attempts: env.parse("HELIOS_PLAN_REPAIR_ATTEMPTS", 1)?,
            max_tool_rounds: env.positive("HELIOS_MAX_TOOL_ROUNDS", 12)?,
            max_media_bytes: env.positive("HELIOS_MAX_MEDIA_MB", 25)? as usize * 1024 * 1024,
            keepalive: env.positive_secs("HELIOS_KEEPALIVE_SECS", 15)?,
            mcp_allow_stdio: env.flag("HELIOS_MCP_ALLOW_STDIO", false)?,
            cli_workdir: lookup("HELIOS_CLI_WORKDIR")
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("helios-cli")),
            trace_content,
            trace_retention_days: env.positive("HELIOS_TRACE_RETENTION_DAYS", 30)?,
            quota_poll: env.positive_secs("HELIOS_QUOTA_POLL_SECS", 300)?,
            features: Features {
                openapi: env.flag("HELIOS_FEATURE_OPENAPI", true)?,
                swagger_ui,
                spa: env.flag("HELIOS_FEATURE_SPA", true)?,
                memory: env.flag("HELIOS_FEATURE_MEMORY", true)?,
            },
            log_format,
            spa_dir: PathBuf::from(env.string("HELIOS_SPA_DIR", "web/dist")),
        };
        Ok(config)
    }

    /// Swagger UI needs the OpenAPI document, so it implies it.
    pub fn serves_openapi(&self) -> bool {
        self.features.openapi || self.features.swagger_ui
    }

    /// Settings `serve` cannot start without.
    pub fn require_serve_secrets(&self) -> Result<()> {
        if self.secret_key.is_empty() {
            return Err(Error::Config(
                "HELIOS_SECRET_KEY is not set. Generate one with `helios gen-key` and put it in .env".into(),
            ));
        }
        if self.snakenet_token.is_empty() {
            return Err(Error::Config(
                "HELIOS_SNAKENET_TOKEN is not set. Ask a Gravity administrator for the shared gRPC token".into(),
            ));
        }
        Ok(())
    }
}

struct Env<'a>(&'a dyn Fn(&str) -> Option<String>);

impl Env<'_> {
    /// Unset and blank values both mean "use the default".
    fn get(&self, key: &str) -> Option<String> {
        (self.0)(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    fn string(&self, key: &str, default: &str) -> String {
        self.get(key).unwrap_or_else(|| default.to_string())
    }

    fn parse<T: std::str::FromStr>(&self, key: &str, default: T) -> Result<T> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| invalid(key, &v, std::any::type_name::<T>())),
        }
    }

    fn positive(&self, key: &str, default: u32) -> Result<u32> {
        match self.parse(key, default)? {
            0 => Err(invalid(key, "0", "a number above 0")),
            n => Ok(n),
        }
    }

    fn secs(&self, key: &str, default: u64) -> Result<Duration> {
        Ok(Duration::from_secs(self.parse(key, default)?))
    }

    fn positive_secs(&self, key: &str, default: u64) -> Result<Duration> {
        match self.parse(key, default)? {
            0 => Err(invalid(key, "0", "a number of seconds above 0")),
            n => Ok(Duration::from_secs(n)),
        }
    }

    fn flag(&self, key: &str, default: bool) -> Result<bool> {
        match self.get(key).as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => Ok(default),
            Some("true" | "1" | "yes" | "on") => Ok(true),
            Some("false" | "0" | "no" | "off") => Ok(false),
            Some(other) => Err(invalid(key, other, "true | false")),
        }
    }
}

fn invalid(key: &str, value: &str, expected: &str) -> Error {
    Error::Config(format!("{key}: invalid value {value:?}, expected {expected}"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(pairs: &[(&str, &str)]) -> Result<Config> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn defaults_match_the_architecture_table() {
        let c = config(&[]).unwrap();
        assert_eq!(c.bind.to_string(), "127.0.0.1:8440");
        assert_eq!(c.gravity_cache, Duration::from_secs(60));
        assert_eq!(c.max_agents, 8);
        assert_eq!(c.max_parallel_agents, 4);
        assert_eq!(c.max_runs_per_user, 3);
        assert_eq!(c.run_timeout, Duration::from_secs(1800));
        assert_eq!(c.project_collection_prefix, "helios-project-");
        assert_eq!(c.trace_content, TraceContent::Full);
        assert!(!c.mcp_allow_stdio);
        assert!(c.features.openapi && c.features.swagger_ui && c.features.spa && c.features.memory);
        assert!(c.require_serve_secrets().is_err());
    }

    #[test]
    fn invalid_values_name_the_variable() {
        for (key, value) in [
            ("HELIOS_PORT", "abc"),
            ("HELIOS_HOST", "localhost:1"),
            ("HELIOS_TRACE_CONTENT", "everything"),
            ("HELIOS_MAX_AGENTS", "0"),
            ("HELIOS_FEATURE_SPA", "maybe"),
            ("HELIOS_RUN_TIMEOUT_SECS", "-1"),
        ] {
            let err = config(&[(key, value)]).unwrap_err().to_string();
            assert!(err.contains(key), "{err}");
        }
    }

    #[test]
    fn swagger_implies_openapi() {
        let c = config(&[("HELIOS_FEATURE_OPENAPI", "false")]).unwrap();
        assert!(c.serves_openapi());
        let c = config(&[("HELIOS_FEATURE_OPENAPI", "false"), ("HELIOS_FEATURE_SWAGGER_UI", "false")]).unwrap();
        assert!(!c.serves_openapi());
    }

    #[test]
    fn debug_output_never_contains_secrets() {
        let c = config(&[
            ("HELIOS_SECRET_KEY", "super-secret-key"),
            ("HELIOS_SNAKENET_TOKEN", "snake-token-value"),
            ("HELIOS_ADMIN_TOKEN", "admin-token-value"),
            ("HELIOS_DATABASE_URL", "postgres://u:db-password@h/d"),
        ])
        .unwrap();
        let debug = format!("{c:?}");
        for secret in ["super-secret-key", "snake-token-value", "admin-token-value", "db-password"] {
            assert!(!debug.contains(secret), "{secret} leaked");
        }
        c.require_serve_secrets().unwrap();
    }
}
