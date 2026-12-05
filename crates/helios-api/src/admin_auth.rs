//! `HELIOS_ADMIN_TOKEN` as `Authorization: Bearer` on the admin surface (`/api/v1/*`, except the
//! status endpoint the SPA needs to find out whether to ask for a token). Empty token = open.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::AppState;

/// Compare without leaking the position of the first difference through timing.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn needs_admin(path: &str) -> bool {
    // The run endpoints also accept the run's own access key and check that themselves.
    path.starts_with("/api/") && path != "/api/v1/status" && !path.starts_with("/api/v1/runs/")
}

pub fn is_admin(app: &AppState, headers: &HeaderMap) -> bool {
    let expected = app.config.admin_token.expose();
    expected.is_empty() || bearer(headers).is_some_and(|token| same(token, expected))
}

pub async fn require_admin(State(app): State<AppState>, request: Request, next: Next) -> Response {
    if needs_admin(request.uri().path()) && !is_admin(&app, request.headers()) {
        let body = serde_json::json!({
            "error": { "code": "unauthorized", "message": "the admin token is missing or wrong" }
        });
        return (StatusCode::UNAUTHORIZED, axum::Json(body)).into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_status_endpoint_is_open() {
        assert!(needs_admin("/api/v1/providers"));
        assert!(!needs_admin("/api/v1/runs/x/cancel"));
        assert!(needs_admin("/api/v1/status/x"));
        assert!(!needs_admin("/api/v1/status"));
        assert!(!needs_admin("/v1/models"));
        assert!(!needs_admin("/health"));
    }

    #[test]
    fn token_comparison() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
    }
}
