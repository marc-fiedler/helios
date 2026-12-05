//! Serving the single-page application.
//!
//! Static files come from `HELIOS_SPA_DIR` (default `web/dist`, produced by `npm run build`).
//! Unknown paths fall back to `index.html` so client-side routes survive a reload. Paths owned by
//! the backend never fall through to the SPA: a switched-off surface answers with a JSON 404, not
//! an HTML 200.

use std::path::Path;

use axum::Json;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

const RESERVED_PREFIXES: &[&str] = &["/v1", "/api", "/health", "/openapi.json", "/swagger-ui"];

fn is_reserved(path: &str) -> bool {
    RESERVED_PREFIXES.iter().any(|p| path.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

/// Router serving the SPA (or, with the feature off, only JSON 404s).
pub fn service(dir: &Path, enabled: bool) -> axum::Router {
    let index = dir.join("index.html");
    let built = index.is_file();
    if enabled && !built {
        tracing::warn!(dir = %dir.display(), "SPA not built (run `npm install && npm run build` in web/); serving a placeholder");
    }
    let files = ServeDir::new(dir).fallback(ServeFile::new(index));
    axum::Router::new().fallback(move |request: Request<Body>| {
        let files = files.clone();
        async move {
            if !enabled || is_reserved(request.uri().path()) {
                return not_found(request.uri().path());
            }
            if !built {
                return Html(PLACEHOLDER).into_response();
            }
            // `ServeDir`'s error type is `Infallible`: failures are already responses.
            let Ok(response) = files.oneshot(request).await;
            response.into_response()
        }
    })
}

fn not_found(path: &str) -> Response {
    let body = serde_json::json!({ "error": { "code": "not_found", "message": format!("no route for {path} (is the feature enabled?)") } });
    (StatusCode::NOT_FOUND, Json(body)).into_response()
}

const PLACEHOLDER: &str = r#"<!doctype html><html lang="en" class="dark"><head><meta charset="utf-8"><title>Helios</title>
<style>body{background:#08060d;color:#fff;font-family:system-ui,sans-serif;display:grid;place-items:center;min-height:100vh;margin:0}
main{max-width:34rem;padding:2rem}code,a{color:#ffc247}</style></head><body><main>
<h1>Helios</h1><p>The SPA has not been built. Run <code>npm install &amp;&amp; npm run build</code> in <code>web/</code>.</p>
<p>API docs: <a href="/swagger-ui">/swagger-ui</a></p></main></body></html>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_paths_are_reserved() {
        for path in ["/v1", "/v1/nope", "/api", "/api/v1/unknown", "/health", "/openapi.json", "/swagger-ui/x"] {
            assert!(is_reserved(path), "{path}");
        }
        for path in ["/", "/providers", "/traces/abc", "/v1x", "/apis", "/assets/app.js"] {
            assert!(!is_reserved(path), "{path}");
        }
    }

    async fn get(router: axum::Router, path: &str) -> (StatusCode, String) {
        let response = router.oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn fallthrough_serves_index_for_client_routes_only() {
        let dir = std::env::temp_dir().join(format!("helios-spa-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<html>spa-index</html>").unwrap();

        let (status, body) = get(service(&dir, true), "/providers/123").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("spa-index"));

        let (status, body) = get(service(&dir, true), "/api/v1/unknown").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("\"not_found\""));

        let (status, _) = get(service(&dir, false), "/providers").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
