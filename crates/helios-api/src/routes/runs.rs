//! Live run status and stop, for the operator or for the run's own caller (docs §7).

use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use helios_core::runs::control::RunAccess;
use helios_core::runs::manager::RunSnapshot;
use uuid::Uuid;

use crate::AppState;
use crate::admin_auth::is_admin;
use crate::error::{ApiError, ApiResult, ErrorBody};

/// The admin token, else the access key that started the run.
pub struct RunCaller(pub RunAccess);

impl FromRequestParts<AppState> for RunCaller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        if is_admin(app, &parts.headers) {
            return Ok(Self(RunAccess::Admin));
        }
        let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
        let caller = app.caller(header("x-access-key"), header(header::AUTHORIZATION.as_str()))?;
        Ok(Self(RunAccess::Caller(caller.user_fp)))
    }
}

/// Status of a run and its agents.
#[utoipa::path(get, path = "/api/v1/runs/{run_id}", tag = "runs", params(("run_id" = Uuid, Path,)),
    responses((status = 200, body = RunSnapshot), (status = 404, body = ErrorBody)))]
pub async fn get(
    State(app): State<AppState>,
    RunCaller(access): RunCaller,
    Path(run_id): Path<Uuid>,
) -> ApiResult<Json<RunSnapshot>> {
    Ok(Json(app.run_snapshot(run_id, &access).await?))
}

/// Stop an active run.
#[utoipa::path(post, path = "/api/v1/runs/{run_id}/cancel", tag = "runs", params(("run_id" = Uuid, Path,)),
    responses((status = 202), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn cancel(
    State(app): State<AppState>,
    RunCaller(access): RunCaller,
    Path(run_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    app.cancel_run(run_id, &access).await?;
    Ok(StatusCode::ACCEPTED)
}
