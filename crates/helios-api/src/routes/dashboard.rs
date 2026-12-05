//! Dashboard aggregates (docs/OBSERVABILITY.md §7).

use axum::Json;
use axum::extract::{Query, State};
use helios_core::stats::dashboard::{Dashboard, Window};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::AppState;
use crate::error::ApiResult;

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DashboardQuery {
    /// `24h`, `7d` (default) or `30d`.
    #[serde(default)]
    #[param(inline)]
    pub window: Window,
}

/// Requests, tokens, throughput, latency, outcomes, top lists and plan quality.
#[utoipa::path(get, path = "/api/v1/stats", tag = "traces", params(DashboardQuery),
    responses((status = 200, body = Dashboard)))]
pub async fn stats(State(app): State<AppState>, Query(query): Query<DashboardQuery>) -> ApiResult<Json<Dashboard>> {
    Ok(Json(app.dashboard(query.window).await?))
}
