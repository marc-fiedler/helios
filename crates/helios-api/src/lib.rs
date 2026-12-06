//! # Helios — HTTP surfaces
//!
//! axum routes over [`helios_core::Helios`]. Every handler carries `#[utoipa::path]`, so the
//! OpenAPI document is generated from the code and cannot drift.
//!
//! * `HELIOS_FEATURE_OPENAPI`    → `GET /openapi.json`
//! * `HELIOS_FEATURE_SWAGGER_UI` → `GET /swagger-ui` (implies the OpenAPI document)

pub mod admin_auth;
pub mod error;
pub mod extract;
pub mod routes;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use helios_core::Helios;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use utoipa_swagger_ui::SwaggerUi;

pub type AppState = Arc<Helios>;

pub const OPENAPI_PATH: &str = "/openapi.json";
pub const SWAGGER_PATH: &str = "/swagger-ui";

/// Chat histories with inline pictures are large; anything bigger is refused.
pub const MAX_BODY_BYTES: usize = 20 * 1024 * 1024;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Helios API",
        description = "Helios — a multi-stage AI agent orchestrator and router behind an OpenAI-compatible chat API.",
        license(name = "Proprietary")
    ),
    modifiers(&SecuritySchemes),
    tags(
        (name = "openai", description = "OpenAI-compatible chat API (access key)"),
        (name = "projects", description = "Your projects and conversations (access key)"),
        (name = "system", description = "Health and status"),
        (name = "providers", description = "LLM providers and models (admin)"),
        (name = "orchestrator", description = "Orchestrator settings (admin)"),
        (name = "traces", description = "Runs and chats (admin)"),
        (name = "runs", description = "Live run status and stop (admin or the run's access key)"),
    )
)]
struct ApiDoc;

/// Bearer authentication for Swagger UI's "Authorize" button.
struct SecuritySchemes;

impl utoipa::Modify for SecuritySchemes {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some("`/v1`: the Gravity access key. `/api/v1`: HELIOS_ADMIN_TOKEN."))
                    .build(),
            ),
        );
        openapi.security =
            Some(vec![utoipa::openapi::security::SecurityRequirement::new("bearer", Vec::<String>::new())]);
    }
}

fn api_router(_app: Option<&AppState>) -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(routes::openai::chat_completions))
        .routes(routes!(routes::openai::models))
        .routes(routes!(routes::openai::model))
        .routes(routes!(routes::openai::model_picture))
        .routes(routes!(routes::projects::session))
        .routes(routes!(routes::projects::list, routes::projects::create))
        .routes(routes!(routes::projects::get, routes::projects::update, routes::projects::delete))
        .routes(routes!(routes::projects::conversations, routes::projects::create_conversation))
        .routes(routes!(
            routes::projects::conversation,
            routes::projects::rename_conversation,
            routes::projects::delete_conversation
        ))
        .routes(routes!(routes::projects::activate))
        .routes(routes!(routes::system::health))
        .routes(routes!(routes::system::status))
        .routes(routes!(routes::orchestrator::get, routes::orchestrator::put, routes::orchestrator::delete))
        .routes(routes!(routes::dashboard::stats))
        .routes(routes!(routes::runs::get))
        .routes(routes!(routes::runs::cancel))
        .routes(routes!(routes::traces::list, routes::traces::purge))
        .routes(routes!(routes::traces::get))
        .routes(routes!(routes::traces::events))
        .routes(routes!(routes::traces::chat))
        .routes(routes!(routes::providers::kinds))
        .routes(routes!(routes::providers::list, routes::providers::create))
        .routes(routes!(routes::providers::get, routes::providers::update, routes::providers::delete))
        .routes(routes!(routes::providers::all_stats))
        .routes(routes!(routes::providers::stats))
        .routes(routes!(routes::providers::test))
        .routes(routes!(routes::providers::discover))
        .routes(routes!(routes::providers::list_models, routes::providers::add_model))
        .routes(routes!(routes::providers::update_model, routes::providers::remove_model))
}

/// The generated OpenAPI document (also exported by `helios openapi`).
pub fn openapi() -> utoipa::openapi::OpenApi {
    api_router(None).split_for_parts().1
}

/// Build the router, including the documentation routes enabled by the feature toggles.
pub fn router(app: AppState) -> Router {
    let swagger = app.config.features.swagger_ui;
    let serve_openapi = app.config.serves_openapi();
    let (router, spec) = api_router(Some(&app)).split_for_parts();
    let mut router = router
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(axum::middleware::from_fn_with_state(app.clone(), admin_auth::require_admin))
        .with_state(app);

    if swagger {
        router = router.merge(SwaggerUi::new(SWAGGER_PATH).url(OPENAPI_PATH, spec));
    } else if serve_openapi {
        router = router.route(OPENAPI_PATH, axum::routing::get(move || async move { axum::Json(spec) }));
    }
    router
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_document_covers_every_surface() {
        let spec = openapi();
        let paths: Vec<&String> = spec.paths.paths.keys().collect();
        for expected in [
            "/v1/chat/completions",
            "/api/v1/orchestrator",
            "/api/v1/stats",
            "/api/v1/traces",
            "/api/v1/runs/{run_id}",
            "/api/v1/runs/{run_id}/cancel",
            "/api/v1/traces/{run_id}",
            "/api/v1/traces/{run_id}/events",
            "/api/v1/chats/{chat_id}",
            "/v1/models",
            "/v1/models/{model}",
            "/v1/models/{model}/picture",
            "/v1/session",
            "/v1/projects",
            "/v1/projects/{project_id}",
            "/v1/projects/{project_id}/conversations",
            "/v1/conversations/{conversation_id}",
            "/v1/conversations/{conversation_id}/activate",
            "/health",
            "/api/v1/status",
            "/api/v1/provider-kinds",
            "/api/v1/providers",
            "/api/v1/providers/{id}",
            "/api/v1/providers/stats",
            "/api/v1/providers/{id}/stats",
            "/api/v1/providers/{id}/test",
            "/api/v1/providers/{id}/models/discover",
            "/api/v1/providers/{id}/models",
            "/api/v1/providers/{id}/models/{model_id}",
        ] {
            assert!(spec.paths.paths.contains_key(expected), "missing {expected}; have {paths:?}");
        }
    }
}
