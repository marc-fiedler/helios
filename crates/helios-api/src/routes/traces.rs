//! Traces of runs and chats (docs/OBSERVABILITY.md §5).

use axum::Json;
use axum::extract::{Path, Query, State};
use helios_core::retention::PurgeReport;
use helios_core::traces::{ChatDetail, EventPage, TraceDetail, TracePage, TraceQuery};
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::AppState;
use crate::error::{ApiResult, ErrorBody};

/// Runs, newest first, with filters and cursor paging.
#[utoipa::path(get, path = "/api/v1/traces", tag = "traces", params(TraceQuery),
    responses((status = 200, body = TracePage), (status = 400, body = ErrorBody)))]
pub async fn list(State(app): State<AppState>, Query(query): Query<TraceQuery>) -> ApiResult<Json<TracePage>> {
    Ok(Json(app.traces(query).await?))
}

/// Purge all traces and call logs. Cannot be undone. Chats, messages and memory stay.
#[utoipa::path(delete, path = "/api/v1/traces", tag = "traces",
    responses((status = 200, body = PurgeReport)))]
pub async fn purge(State(app): State<AppState>) -> ApiResult<Json<PurgeReport>> {
    Ok(Json(app.purge_traces().await?))
}

/// One run with its plan, agents, model calls, tool calls and events.
#[utoipa::path(get, path = "/api/v1/traces/{run_id}", tag = "traces", params(("run_id" = Uuid, Path,)),
    responses((status = 200, body = TraceDetail), (status = 404, body = ErrorBody)))]
pub async fn get(State(app): State<AppState>, Path(run_id): Path<Uuid>) -> ApiResult<Json<TraceDetail>> {
    Ok(Json(app.trace(run_id).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct After {
    /// Id of the last event already seen.
    #[serde(default)]
    pub after: i64,
}

/// Events newer than `after`, for following a live run.
#[utoipa::path(get, path = "/api/v1/traces/{run_id}/events", tag = "traces",
    params(("run_id" = Uuid, Path,), After),
    responses((status = 200, body = EventPage), (status = 404, body = ErrorBody)))]
pub async fn events(
    State(app): State<AppState>,
    Path(run_id): Path<Uuid>,
    Query(query): Query<After>,
) -> ApiResult<Json<EventPage>> {
    Ok(Json(app.trace_events(run_id, query.after).await?))
}

/// A chat's messages and runs.
#[utoipa::path(get, path = "/api/v1/chats/{chat_id}", tag = "traces", params(("chat_id" = Uuid, Path,)),
    responses((status = 200, body = ChatDetail), (status = 404, body = ErrorBody)))]
pub async fn chat(State(app): State<AppState>, Path(chat_id): Path<Uuid>) -> ApiResult<Json<ChatDetail>> {
    Ok(Json(app.chat_detail(chat_id).await?))
}
