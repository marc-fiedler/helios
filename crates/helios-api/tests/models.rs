//! `/v1/models` end to end: HTTP → core → gRPC → fake Gravity.

mod common;

use axum::http::StatusCode;
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY, NO_ENTITLEMENT_KEY};

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn models_lists_agents_and_reports_openai_errors() {
    let app = common::app(FakeCatalog::with_agent(), &[("HELIOS_ADMIN_TOKEN", "admin-secret")]).await;

    let (status, body) = app.send("GET", "/v1/models", &[], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "invalid_access_key");
    assert_eq!(body["error"]["type"], "invalid_request_error");

    let (status, body) = app.send("GET", "/v1/models", &[("x-access-key", GOOD_KEY)], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["object"], "list");
    assert_eq!(body["data"][0]["id"], FakeCatalog::AGENT_ID);
    assert_eq!(body["data"][0]["object"], "model");
    assert_eq!(body["data"][0]["owned_by"], "gravity:tester");
    assert_eq!(body["data"][0]["helios"]["name"], "Research Assistant");

    // The same key as a bearer token, and the Agent by name.
    let bearer = format!("Bearer {GOOD_KEY}");
    let (status, body) = app.send("GET", "/v1/models/research%20assistant", &[("authorization", &bearer)], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], FakeCatalog::AGENT_ID);

    for (key, status, code) in [
        ("wrong", StatusCode::UNAUTHORIZED, "invalid_access_key"),
        (NO_ENTITLEMENT_KEY, StatusCode::FORBIDDEN, "permission_denied"),
    ] {
        let (got, body) = app.send("GET", "/v1/models", &[("x-access-key", key)], "").await;
        assert_eq!((got, body["error"]["code"].as_str()), (status, Some(code)));
    }
    let (status, body) = app.send("GET", "/v1/models/nobody", &[("x-access-key", GOOD_KEY)], "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "model_not_found");
    assert_eq!(body["error"]["param"], "model");

    // The admin surface needs its own token.
    let (status, _) = app.send("GET", "/api/v1/providers", &[("x-access-key", GOOD_KEY)], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app.send("GET", "/api/v1/providers", &[("authorization", "Bearer admin-secret")], "").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app.send("GET", "/api/v1/status", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    app.drop_database().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn agent_pictures_are_proxied_and_need_the_key() {
    let mut catalog = FakeCatalog::with_agent();
    catalog.agents[0].image_path = Some("/media/abc/file".into());
    // The picture bytes come from Gravity's web host: a stand-in for it.
    let web = axum::Router::new()
        .route("/media/abc/file", axum::routing::get(|| async { ([("content-type", "image/png")], "PNGBYTES") }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, web).await });
    let app = common::app(catalog, &[("HELIOS_GRAVITY_WEB_URL", &web_url)]).await;

    let key = [("x-access-key", GOOD_KEY)];
    let path = format!("/v1/models/{}/picture", FakeCatalog::AGENT_ID);
    let (_, body) = app.send("GET", "/v1/models", &key, "").await;
    assert_eq!(body["data"][0]["helios"]["picture"], path.as_str());

    let (status, headers, body) = app.raw("GET", &path, &key, "").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "PNGBYTES"));
    assert_eq!(headers["content-type"], "image/png");

    let (status, _) = app.send("GET", &path, &[("x-access-key", "wrong")], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let wrong_token = [("x-access-key", GOOD_KEY), ("x-snakenet-token", "wrong")];
    let (status, _) = app.send("GET", &path, &wrong_token, "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    app.drop_database().await;
}
