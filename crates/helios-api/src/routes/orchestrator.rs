//! Orchestrator settings (docs/ORCHESTRATOR.md §1).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use helios_core::orchestrator::settings::{OrchestratorUpdate, OrchestratorView};

use crate::AppState;
use crate::error::{ApiResult, ErrorBody};
use crate::extract::ApiJson;

#[utoipa::path(get, path = "/api/v1/orchestrator", tag = "orchestrator",
    responses((status = 200, body = OrchestratorView)))]
pub async fn get(State(app): State<AppState>) -> ApiResult<Json<OrchestratorView>> {
    Ok(Json(app.orchestrator_settings().await?))
}

/// Save the settings; the referenced models must exist and be enabled.
#[utoipa::path(put, path = "/api/v1/orchestrator", tag = "orchestrator", request_body = OrchestratorUpdate,
    responses((status = 200, body = OrchestratorView), (status = 400, body = ErrorBody)))]
pub async fn put(
    State(app): State<AppState>,
    ApiJson(update): ApiJson<OrchestratorUpdate>,
) -> ApiResult<Json<OrchestratorView>> {
    Ok(Json(app.save_orchestrator_settings(update).await?))
}

/// Remove the settings; chat requests answer 503 until new ones are saved.
#[utoipa::path(delete, path = "/api/v1/orchestrator", tag = "orchestrator", responses((status = 204)))]
pub async fn delete(State(app): State<AppState>) -> ApiResult<StatusCode> {
    app.reset_orchestrator_settings().await?;
    Ok(StatusCode::NO_CONTENT)
}
