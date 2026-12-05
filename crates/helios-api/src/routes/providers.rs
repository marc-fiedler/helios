//! Provider and model administration (docs/PROVIDERS.md §5).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use helios_core::providers::admin::{
    DiscoveredEntry, ModelUpdate, ModelView, NewModel, NewProvider, ProviderUpdate, ProviderView,
};
use helios_core::providers::{ProviderKindDescriptor, TestReport, descriptors};
use helios_core::stats::providers::{ProviderStats, ProviderSummary};
use uuid::Uuid;

use crate::AppState;
use crate::error::{ApiResult, ErrorBody};
use crate::extract::ApiJson;

/// Provider kinds with the form schema and capabilities of each.
#[utoipa::path(get, path = "/api/v1/provider-kinds", tag = "providers",
    responses((status = 200, body = [ProviderKindDescriptor])))]
pub async fn kinds() -> Json<&'static [ProviderKindDescriptor]> {
    Json(descriptors())
}

/// All providers with their models.
#[utoipa::path(get, path = "/api/v1/providers", tag = "providers",
    responses((status = 200, body = [ProviderView])))]
pub async fn list(State(app): State<AppState>) -> ApiResult<Json<Vec<ProviderView>>> {
    Ok(Json(app.list_providers().await?))
}

/// Add a provider. Secrets are stored encrypted and never returned.
#[utoipa::path(post, path = "/api/v1/providers", tag = "providers", request_body = NewProvider,
    responses((status = 201, body = ProviderView), (status = 400, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn create(
    State(app): State<AppState>,
    ApiJson(new): ApiJson<NewProvider>,
) -> ApiResult<(StatusCode, Json<ProviderView>)> {
    Ok((StatusCode::CREATED, Json(app.create_provider(new).await?)))
}

#[utoipa::path(get, path = "/api/v1/providers/{id}", tag = "providers", params(("id" = Uuid, Path,)),
    responses((status = 200, body = ProviderView), (status = 404, body = ErrorBody)))]
pub async fn get(State(app): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<Json<ProviderView>> {
    Ok(Json(app.get_provider(id).await?))
}

/// Change a provider. Omitted secrets keep their value; an empty string clears one.
#[utoipa::path(put, path = "/api/v1/providers/{id}", tag = "providers", params(("id" = Uuid, Path,)),
    request_body = ProviderUpdate,
    responses((status = 200, body = ProviderView), (status = 404, body = ErrorBody)))]
pub async fn update(
    State(app): State<AppState>,
    Path(id): Path<Uuid>,
    ApiJson(update): ApiJson<ProviderUpdate>,
) -> ApiResult<Json<ProviderView>> {
    Ok(Json(app.update_provider(id, update).await?))
}

/// Delete a provider and its models (refused while the orchestrator settings use one).
#[utoipa::path(delete, path = "/api/v1/providers/{id}", tag = "providers", params(("id" = Uuid, Path,)),
    responses((status = 204), (status = 409, body = ErrorBody)))]
pub async fn delete(State(app): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<StatusCode> {
    app.delete_provider(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/providers/{id}/models", tag = "providers", params(("id" = Uuid, Path,)),
    responses((status = 200, body = [ModelView])))]
pub async fn list_models(State(app): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<Json<Vec<ModelView>>> {
    Ok(Json(app.list_models(id).await?))
}

#[utoipa::path(post, path = "/api/v1/providers/{id}/models", tag = "providers", params(("id" = Uuid, Path,)),
    request_body = NewModel,
    responses((status = 201, body = ModelView), (status = 409, body = ErrorBody)))]
pub async fn add_model(
    State(app): State<AppState>,
    Path(id): Path<Uuid>,
    ApiJson(new): ApiJson<NewModel>,
) -> ApiResult<(StatusCode, Json<ModelView>)> {
    Ok((StatusCode::CREATED, Json(app.add_model(id, new).await?)))
}

/// Edit a model, including its `censored` flag.
#[utoipa::path(put, path = "/api/v1/providers/{id}/models/{model_id}", tag = "providers",
    params(("id" = Uuid, Path,), ("model_id" = Uuid, Path, description = "Helios's model id")),
    request_body = ModelUpdate,
    responses((status = 200, body = ModelView), (status = 404, body = ErrorBody)))]
pub async fn update_model(
    State(app): State<AppState>,
    Path((id, model_id)): Path<(Uuid, Uuid)>,
    ApiJson(update): ApiJson<ModelUpdate>,
) -> ApiResult<Json<ModelView>> {
    Ok(Json(app.update_model(id, model_id, update).await?))
}

#[utoipa::path(delete, path = "/api/v1/providers/{id}/models/{model_id}", tag = "providers",
    params(("id" = Uuid, Path,), ("model_id" = Uuid, Path, description = "Helios's model id")),
    responses((status = 204), (status = 409, body = ErrorBody)))]
pub async fn remove_model(
    State(app): State<AppState>,
    Path((id, model_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    app.remove_model(id, model_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Check credentials and reachability.
#[utoipa::path(post, path = "/api/v1/providers/{id}/test", tag = "providers", params(("id" = Uuid, Path,)),
    responses((status = 200, body = TestReport), (status = 502, body = ErrorBody)))]
pub async fn test(State(app): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<Json<TestReport>> {
    Ok(Json(app.test_provider(id).await?))
}

/// Models the provider offers, marking the ones already added.
#[utoipa::path(post, path = "/api/v1/providers/{id}/models/discover", tag = "providers", params(("id" = Uuid, Path,)),
    responses((status = 200, body = [DiscoveredEntry]), (status = 502, body = ErrorBody)))]
pub async fn discover(State(app): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<Json<Vec<DiscoveredEntry>>> {
    Ok(Json(app.discover_models(id).await?))
}

/// Usage and quota of every provider.
#[utoipa::path(get, path = "/api/v1/providers/stats", tag = "providers",
    responses((status = 200, body = [ProviderSummary])))]
pub async fn all_stats(State(app): State<AppState>) -> ApiResult<Json<Vec<ProviderSummary>>> {
    Ok(Json(app.provider_summaries().await?))
}

/// Usage, quota, top models and agents, tokens per day and recent calls of one provider.
#[utoipa::path(get, path = "/api/v1/providers/{id}/stats", tag = "providers", params(("id" = Uuid, Path,)),
    responses((status = 200, body = ProviderStats), (status = 404, body = ErrorBody)))]
pub async fn stats(State(app): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<Json<ProviderStats>> {
    Ok(Json(app.provider_stats(id).await?))
}
