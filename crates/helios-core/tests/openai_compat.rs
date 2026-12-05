//! The OpenAI-compatible client against a local fake endpoint (no external services).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use helios_core::config::Secret;
use helios_core::providers::metered::collect;
use helios_core::providers::openai_compat::{OpenAiCompat, http_client};
use helios_core::providers::{ChatCall, FinishReason, Message, ProviderErrorKind, Purpose};
use tokio_util::sync::CancellationToken;

async fn serve(router: Router) -> OpenAiCompat {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    OpenAiCompat::new(http_client(), &format!("http://{address}/v1"), Secret::new("sk-test-secret"))
}

fn call() -> ChatCall {
    ChatCall::new("m", Purpose::Test, vec![Message::user("hi")])
}

/// An SSE response delivered in the given network fragments.
fn sse(fragments: Vec<&'static str>) -> Response {
    let stream = futures::stream::iter(fragments.into_iter().map(|f| Ok::<_, std::io::Error>(Bytes::from(f))));
    ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(stream)).into_response()
}

#[tokio::test]
async fn split_lines_done_marker_and_final_usage() {
    let client = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            sse(vec![
                ": keep-alive\n\ndata: {\"choices\":[{\"delta\":{\"con",
                "tent\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n",
                "\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n",
            ])
        }),
    ))
    .await;
    let stream = client.chat(&call(), CancellationToken::new()).await.unwrap();
    let mut deltas = Vec::new();
    let done = collect(stream, |t| deltas.push(t.to_string())).await.unwrap();
    assert_eq!(deltas, ["Hel", "lo"]);
    assert_eq!(done.text, "Hello");
    assert_eq!(done.finish_reason, FinishReason::Stop);
    assert_eq!((done.usage.prompt_tokens, done.usage.completion_tokens), (4, 2));
}

#[tokio::test]
async fn a_plain_json_completion_is_accepted() {
    let client = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            axum::Json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": "plain"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1}
            }))
        }),
    ))
    .await;
    let stream = client.chat(&call(), CancellationToken::new()).await.unwrap();
    assert_eq!(collect(stream, |_| ()).await.unwrap().text, "plain");
}

async fn failing(status: StatusCode) -> (ProviderErrorKind, String, usize) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let client = serve(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                (status, axum::Json(serde_json::json!({"error": {"message": "bad key sk-test-secret"}})))
            }
        }),
    ))
    .await;
    let error = client.chat(&call(), CancellationToken::new()).await.err().expect("an error");
    (error.kind, error.message, hits.load(Ordering::SeqCst))
}

#[tokio::test]
async fn only_transient_failures_are_retried_once_and_secrets_are_redacted() {
    let (kind, message, hits) = failing(StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!((kind, hits), (ProviderErrorKind::Server, 2));
    assert!(!message.contains("sk-test-secret"), "{message}");

    let (kind, _, hits) = failing(StatusCode::TOO_MANY_REQUESTS).await;
    assert_eq!((kind, hits), (ProviderErrorKind::RateLimited, 2));

    for (status, expected) in [
        (StatusCode::UNAUTHORIZED, ProviderErrorKind::Auth),
        (StatusCode::FORBIDDEN, ProviderErrorKind::Forbidden),
        (StatusCode::NOT_FOUND, ProviderErrorKind::NotFound),
        (StatusCode::BAD_REQUEST, ProviderErrorKind::BadRequest),
    ] {
        let (kind, _, hits) = failing(status).await;
        assert_eq!((kind, hits), (expected, 1), "{status}");
    }
}

#[tokio::test]
async fn cancellation_ends_a_hanging_stream() {
    let client = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let head = futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from(
                "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n",
            ))]);
            let stream = futures::StreamExt::chain(head, futures::stream::pending());
            ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(stream))
        }),
    ))
    .await;
    let cancel = CancellationToken::new();
    let stream = client.chat(&call(), cancel.clone()).await.unwrap();
    let trigger = cancel.clone();
    let error = tokio::time::timeout(Duration::from_secs(5), collect(stream, move |_| trigger.cancel()))
        .await
        .expect("cancellation must not hang")
        .unwrap_err();
    assert_eq!(error.kind, ProviderErrorKind::Cancelled);
}
