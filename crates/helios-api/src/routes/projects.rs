//! Managing projects and conversations (docs/PROJECTS.md §5). Part of `/v1`, so a chat client uses
//! it with the same access key it chats with.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use helios_core::Error;
use helios_core::projects::{
    ConversationDetail, ConversationUpdate, ConversationView, NewConversation, NewProject, ProjectUpdate, ProjectView,
    Session,
};
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use super::openai::AccessKey;
use super::openai_error::{OpenAiError, OpenAiErrorBody};
use crate::AppState;

type Reply<T> = Result<Json<T>, OpenAiError>;

/// An id that is not a UUID names nothing.
fn id(value: &str) -> Result<Uuid, OpenAiError> {
    Uuid::parse_str(value).map_err(|_| Error::NotFound("no such project or conversation".into()).into())
}

fn json<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, OpenAiError> {
    match body {
        Ok(Json(value)) => Ok(value),
        Err(rejection) => Err(Error::InvalidInput(rejection.body_text()).into()),
    }
}

/// The caller (with Gravity entitlements) and their active conversation. A user who has none yet
/// gets "First Project" with "First Conversation".
#[utoipa::path(get, path = "/v1/session", tag = "projects",
    responses((status = 200, body = Session), (status = 401, body = OpenAiErrorBody)))]
pub async fn session(State(app): State<AppState>, AccessKey(caller): AccessKey) -> Reply<Session> {
    Ok(Json(app.session(&caller).await?))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Administrators: only their own projects.
    #[serde(default)]
    pub own: bool,
}

/// Your projects; administrators see everyone's.
#[utoipa::path(get, path = "/v1/projects", tag = "projects", params(ListQuery),
    responses((status = 200, body = Vec<ProjectView>), (status = 401, body = OpenAiErrorBody)))]
pub async fn list(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Query(query): Query<ListQuery>,
) -> Reply<Vec<ProjectView>> {
    Ok(Json(app.projects(&caller, query.own).await?))
}

#[utoipa::path(post, path = "/v1/projects", tag = "projects", request_body = NewProject,
    responses((status = 201, body = ProjectView), (status = 400, body = OpenAiErrorBody),
        (status = 404, body = OpenAiErrorBody), (status = 409, body = OpenAiErrorBody)))]
pub async fn create(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    body: Result<Json<NewProject>, JsonRejection>,
) -> Result<(StatusCode, Json<ProjectView>), OpenAiError> {
    Ok((StatusCode::CREATED, Json(app.create_project(&caller, json(body)?).await?)))
}

#[utoipa::path(get, path = "/v1/projects/{project_id}", tag = "projects", params(("project_id" = Uuid, Path,)),
    responses((status = 200, body = ProjectView), (status = 404, body = OpenAiErrorBody)))]
pub async fn get(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(project_id): Path<String>,
) -> Reply<ProjectView> {
    Ok(Json(app.project_details(&caller, id(&project_id)?).await?))
}

/// Rename a project or change its Agents (owner only). A new Agent replaces the identity memory of
/// every conversation.
#[utoipa::path(patch, path = "/v1/projects/{project_id}", tag = "projects", request_body = ProjectUpdate,
    params(("project_id" = Uuid, Path,)),
    responses((status = 200, body = ProjectView), (status = 403, body = OpenAiErrorBody),
        (status = 404, body = OpenAiErrorBody), (status = 409, body = OpenAiErrorBody)))]
pub async fn update(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(project_id): Path<String>,
    body: Result<Json<ProjectUpdate>, JsonRejection>,
) -> Reply<ProjectView> {
    Ok(Json(app.update_project(&caller, id(&project_id)?, json(body)?).await?))
}

/// Delete a project, its conversations and their Singularity collections (owner only).
#[utoipa::path(delete, path = "/v1/projects/{project_id}", tag = "projects",
    params(("project_id" = Uuid, Path,)),
    responses((status = 204), (status = 403, body = OpenAiErrorBody), (status = 404, body = OpenAiErrorBody),
        (status = 409, body = OpenAiErrorBody)))]
pub async fn delete(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(project_id): Path<String>,
) -> Result<StatusCode, OpenAiError> {
    app.delete_project(&caller, id(&project_id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/v1/projects/{project_id}/conversations", tag = "projects",
    params(("project_id" = Uuid, Path,)),
    responses((status = 200, body = Vec<ConversationView>), (status = 404, body = OpenAiErrorBody)))]
pub async fn conversations(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(project_id): Path<String>,
) -> Reply<Vec<ConversationView>> {
    Ok(Json(app.conversations(&caller, id(&project_id)?).await?))
}

/// Start a conversation (owner only). It becomes the active one unless `activate` is false.
#[utoipa::path(post, path = "/v1/projects/{project_id}/conversations", tag = "projects",
    request_body = NewConversation, params(("project_id" = Uuid, Path,)),
    responses((status = 201, body = ConversationView), (status = 403, body = OpenAiErrorBody),
        (status = 404, body = OpenAiErrorBody)))]
pub async fn create_conversation(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(project_id): Path<String>,
    body: Result<Json<NewConversation>, JsonRejection>,
) -> Result<(StatusCode, Json<ConversationView>), OpenAiError> {
    let created = app.create_conversation(&caller, id(&project_id)?, json(body)?).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// A conversation with its stored transcript.
#[utoipa::path(get, path = "/v1/conversations/{conversation_id}", tag = "projects",
    params(("conversation_id" = Uuid, Path,)),
    responses((status = 200, body = ConversationDetail), (status = 404, body = OpenAiErrorBody)))]
pub async fn conversation(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(conversation_id): Path<String>,
) -> Reply<ConversationDetail> {
    Ok(Json(app.conversation(&caller, id(&conversation_id)?).await?))
}

#[utoipa::path(patch, path = "/v1/conversations/{conversation_id}", tag = "projects",
    request_body = ConversationUpdate, params(("conversation_id" = Uuid, Path,)),
    responses((status = 200, body = ConversationView), (status = 403, body = OpenAiErrorBody),
        (status = 404, body = OpenAiErrorBody)))]
pub async fn rename_conversation(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(conversation_id): Path<String>,
    body: Result<Json<ConversationUpdate>, JsonRejection>,
) -> Reply<ConversationView> {
    Ok(Json(app.rename_conversation(&caller, id(&conversation_id)?, json(body)?).await?))
}

/// Delete a conversation and its Singularity collection (owner only).
#[utoipa::path(delete, path = "/v1/conversations/{conversation_id}", tag = "projects",
    params(("conversation_id" = Uuid, Path,)),
    responses((status = 204), (status = 403, body = OpenAiErrorBody), (status = 404, body = OpenAiErrorBody),
        (status = 409, body = OpenAiErrorBody)))]
pub async fn delete_conversation(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(conversation_id): Path<String>,
) -> Result<StatusCode, OpenAiError> {
    app.delete_conversation(&caller, id(&conversation_id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Make this the active conversation: where requests without `x-helios-chat-id` go.
#[utoipa::path(post, path = "/v1/conversations/{conversation_id}/activate", tag = "projects",
    params(("conversation_id" = Uuid, Path,)),
    responses((status = 200, body = ConversationView), (status = 403, body = OpenAiErrorBody),
        (status = 404, body = OpenAiErrorBody)))]
pub async fn activate(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(conversation_id): Path<String>,
) -> Reply<ConversationView> {
    Ok(Json(app.activate_conversation(&caller, id(&conversation_id)?).await?))
}
