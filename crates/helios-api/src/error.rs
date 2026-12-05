//! Mapping of core errors onto the admin surface: `{"error": {"code", "message"}}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use helios_core::Error;
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorDetail {
    /// Stable machine-readable code, e.g. `invalid_request`, `not_found`, `conflict`.
    pub code: String,
    pub message: String,
}

pub struct ApiError(pub Error);

pub type ApiResult<T> = Result<T, ApiError>;

impl From<Error> for ApiError {
    fn from(err: Error) -> Self {
        Self(err)
    }
}

/// The HTTP status of a core error, shared by both surfaces.
pub fn status_of(error: &Error) -> StatusCode {
    match error {
        Error::InvalidInput(_) | Error::UnsupportedParameter { .. } | Error::InvalidProject(_) => {
            StatusCode::BAD_REQUEST
        }
        Error::InvalidAccessKey(_) => StatusCode::UNAUTHORIZED,
        Error::PermissionDenied(_) => StatusCode::FORBIDDEN,
        Error::ModelNotFound(_) | Error::ChatNotFound(_) | Error::NotFound(_) => StatusCode::NOT_FOUND,
        Error::Conflict(_) | Error::RunConflict(_) => StatusCode::CONFLICT,
        Error::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
        Error::Upstream(_) | Error::InvalidPlan(_) => StatusCode::BAD_GATEWAY,
        Error::NotConfigured(_) | Error::NoUncensoredModel(_) | Error::NoSuitableModel(_) | Error::Database(_) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        Error::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        Error::Config(_) | Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_of(&self.0);
        if status.is_server_error() {
            tracing::error!(error = %self.0, "request failed");
        }
        let body = ErrorBody { error: ErrorDetail { code: self.0.code().to_string(), message: self.0.to_string() } };
        (status, Json(body)).into_response()
    }
}
