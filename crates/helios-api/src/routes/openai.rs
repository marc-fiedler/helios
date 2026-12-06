//! The OpenAI-compatible surface (docs/CHAT_API.md).

use std::convert::Infallible;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use helios_core::Error;
use helios_core::auth::Caller;
use helios_core::chat::respond::ChunkStream;
use helios_core::chat::types::{ChatCompletion, ChatCompletionRequest, ChatHeaders};
use helios_core::models::{ModelList, ModelObject};

use super::openai_error::{OpenAiError, OpenAiErrorBody, body_of};
use crate::AppState;

/// The caller identified by `x-access-key` or `Authorization: Bearer`.
pub struct AccessKey(pub Caller);

impl FromRequestParts<AppState> for AccessKey {
    type Rejection = OpenAiError;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
        let caller = app.caller(header("x-access-key"), header(header::AUTHORIZATION.as_str()))?;
        Ok(Self(caller.with_snakenet_token(header("x-snakenet-token"))?))
    }
}

/// The Gravity Agents visible to the caller, as OpenAI models.
#[utoipa::path(get, path = "/v1/models", tag = "openai",
    responses((status = 200, body = ModelList), (status = 401, body = OpenAiErrorBody)))]
pub async fn models(State(app): State<AppState>, AccessKey(caller): AccessKey) -> Result<Json<ModelList>, OpenAiError> {
    Ok(Json(app.models(&caller).await?))
}

/// One Agent by id or name.
#[utoipa::path(get, path = "/v1/models/{model}", tag = "openai", params(("model" = String, Path,)),
    responses((status = 200, body = ModelObject), (status = 404, body = OpenAiErrorBody)))]
pub async fn model(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(model): Path<String>,
) -> Result<Json<ModelObject>, OpenAiError> {
    Ok(Json(app.model(&caller, &model).await?))
}

/// The Agent's picture, proxied from Gravity so clients only ever talk to Helios.
#[utoipa::path(get, path = "/v1/models/{model}/picture", tag = "openai", params(("model" = String, Path,)),
    responses((status = 200, description = "Image bytes", content_type = "image/png"),
        (status = 404, body = OpenAiErrorBody)))]
pub async fn model_picture(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    Path(model): Path<String>,
) -> Result<Response, OpenAiError> {
    let picture = app.model_picture(&caller, &model).await?;
    let headers = [(header::CONTENT_TYPE, picture.content_type), (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into())];
    Ok((headers, picture.bytes).into_response())
}

fn chat_headers(headers: &HeaderMap) -> ChatHeaders {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    ChatHeaders { project: get("x-helios-project"), chat_id: get("x-helios-chat-id"), wait: get("x-helios-wait") }
}

/// Server-Sent Events: chunks, a mid-stream error as one event, then `[DONE]`.
fn sse(app: &AppState, chunks: ChunkStream) -> Response {
    let events = async_stream::stream! {
        let mut chunks = chunks;
        while let Some(item) = chunks.next().await {
            match item {
                Ok(chunk) => yield Ok::<_, Infallible>(Event::default().json_data(&chunk).unwrap_or_default()),
                Err(error) => {
                    tracing::warn!(error = %error, "stream failed");
                    yield Ok(Event::default().json_data(body_of(&error)).unwrap_or_default());
                    break;
                }
            }
        }
        yield Ok(Event::default().data("[DONE]"));
    };
    let keep_alive = KeepAlive::new().interval(app.config.keepalive).text("keep-alive");
    Sse::new(events).keep_alive(keep_alive).into_response()
}

/// Chat with a Gravity Agent (OpenAI Chat Completions). With `stream: true` the response is an SSE
/// stream of `chat.completion.chunk` events ending in `data: [DONE]`.
#[utoipa::path(post, path = "/v1/chat/completions", tag = "openai", request_body = ChatCompletionRequest,
    params(
        ("x-helios-project" = Option<String>, Header, description = "Project id or name; default: the active conversation"),
        ("x-helios-chat-id" = Option<String>, Header, description = "Continue a specific chat"),
        ("x-helios-wait" = Option<String>, Header, description = "Non-streaming: sync (default) or async"),
    ),
    responses(
        (status = 200, body = ChatCompletion, description = "The completion, or an SSE stream"),
        (status = 400, body = OpenAiErrorBody), (status = 401, body = OpenAiErrorBody),
        (status = 404, body = OpenAiErrorBody), (status = 503, body = OpenAiErrorBody),
    ))]
pub async fn chat_completions(
    State(app): State<AppState>,
    AccessKey(caller): AccessKey,
    headers: HeaderMap,
    body: Result<Json<ChatCompletionRequest>, JsonRejection>,
) -> Result<Response, OpenAiError> {
    let Json(request) = body.map_err(|rejection| Error::InvalidInput(rejection.body_text()))?;
    let start = app.chat(caller, &request, &chat_headers(&headers)).await?;
    let ids = [
        ("x-helios-chat-id", start.chat_id.to_string()),
        ("x-helios-run-id", start.run_id.to_string()),
        ("x-helios-project", start.project.clone()),
        ("x-helios-project-id", start.project_id.to_string()),
    ];
    let mut response = if start.request.stream {
        sse(&app, app.chunk_stream(start))
    } else {
        match app.completion(start).await {
            Ok(completion) => Json(completion).into_response(),
            Err(error) => OpenAiError(error).into_response(),
        }
    };
    for (name, value) in ids {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    Ok(response)
}
