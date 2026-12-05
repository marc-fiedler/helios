//! The OpenAI error shape of `/v1`: `{"error": {"message", "type", "param", "code"}}`.

use axum::Json;
use axum::response::{IntoResponse, Response};
use helios_core::Error;
use serde::Serialize;
use utoipa::ToSchema;

use crate::error::status_of;

#[derive(Debug, Serialize, ToSchema)]
pub struct OpenAiErrorBody {
    pub error: OpenAiErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OpenAiErrorDetail {
    pub message: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub param: Option<String>,
    pub code: &'static str,
}

/// Build the body of a core error; also used for mid-stream error events.
pub fn body_of(error: &Error) -> OpenAiErrorBody {
    let status = status_of(error);
    let kind = if status.as_u16() == 429 {
        "rate_limit_error"
    } else if status.is_server_error() {
        "api_error"
    } else {
        "invalid_request_error"
    };
    let param = match error {
        Error::ModelNotFound(_) => Some("model".to_string()),
        Error::UnsupportedParameter { param, .. } => Some(param.clone()),
        _ => None,
    };
    // Internal details stay in the logs.
    let (message, code) = match error {
        Error::Database(_) | Error::Internal(_) | Error::Config(_) => {
            ("Helios could not process the request.".to_string(), "internal_error")
        }
        other => (other.to_string(), other.code()),
    };
    OpenAiErrorBody { error: OpenAiErrorDetail { message, kind, param, code } }
}

pub struct OpenAiError(pub Error);

impl From<Error> for OpenAiError {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for OpenAiError {
    fn into_response(self) -> Response {
        let status = status_of(&self.0);
        if status.is_server_error() {
            tracing::error!(error = %self.0, "request failed");
        }
        (status, Json(body_of(&self.0))).into_response()
    }
}
