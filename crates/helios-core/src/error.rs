//! The one error type of the core. Adapters map [`Error::code`] onto their protocol.

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidInput(String),
    #[error("{message}")]
    UnsupportedParameter { param: String, message: String },
    #[error("{0}")]
    InvalidProject(String),
    #[error("{0}")]
    InvalidAccessKey(String),
    #[error("{0}")]
    PermissionDenied(String),
    #[error("{0}")]
    ModelNotFound(String),
    #[error("{0}")]
    ChatNotFound(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    RunConflict(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("{0}")]
    Upstream(String),
    #[error("{0}")]
    NotConfigured(String),
    #[error("{0}")]
    Timeout(String),
    #[error("the orchestrator could not produce a valid plan: {0}")]
    InvalidPlan(String),
    #[error("{0}")]
    NoUncensoredModel(String),
    /// No model is designated for what an agent needs.
    #[error("{0}")]
    NoSuitableModel(String),
    #[error("database error: {0}")]
    Database(String),
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Internal(String),
}

impl Error {
    /// Stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "invalid_request",
            Self::UnsupportedParameter { .. } => "unsupported_parameter",
            Self::InvalidProject(_) => "invalid_project",
            Self::InvalidAccessKey(_) => "invalid_access_key",
            Self::PermissionDenied(_) => "permission_denied",
            Self::ModelNotFound(_) => "model_not_found",
            Self::ChatNotFound(_) => "chat_not_found",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::RunConflict(_) => "run_conflict",
            Self::RateLimited(_) => "rate_limited",
            Self::Upstream(_) => "upstream_error",
            Self::NotConfigured(_) => "not_configured",
            Self::Timeout(_) => "timeout",
            Self::InvalidPlan(_) => "invalid_plan",
            Self::NoUncensoredModel(_) => "no_uncensored_model",
            Self::NoSuitableModel(_) => "no_suitable_model",
            Self::Database(_) => "database",
            Self::Config(_) => "config",
            Self::Internal(_) => "internal",
        }
    }
}
