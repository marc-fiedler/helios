//! The gRPC catalog client and its cache against the in-process fake Gravity.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use helios_core::Error;
use helios_core::auth::Caller;
use helios_core::config::Secret;
use helios_core::gravity::{CachedCatalog, Catalog, GrpcCatalog, ItemKey};
use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY, NO_ENTITLEMENT_KEY, agent};
use helios_core::testing::gravity_server::{SNAKENET_TOKEN, spawn};

fn caller(key: &str) -> Caller {
    Caller { access_key: Secret::new(key), user_fp: format!("fp-{key}"), snakenet_token: None }
}

async fn client(fake: Arc<FakeCatalog>) -> GrpcCatalog {
    GrpcCatalog::new(&spawn(fake).await, Secret::new(SNAKENET_TOKEN)).unwrap()
}

#[tokio::test]
async fn statuses_map_to_helios_errors() {
    let client = client(Arc::new(FakeCatalog::with_agent())).await;
    let name = ItemKey::parse("research assistant");
    let found = client.get_agent(&caller(GOOD_KEY), &name).await.unwrap();
    assert_eq!(found.meta.id, FakeCatalog::AGENT_ID);
    assert!(found.system_prompt.contains("research"));
    let by_id = client.get_agent(&caller(GOOD_KEY), &ItemKey::parse(FakeCatalog::AGENT_ID)).await.unwrap();
    assert_eq!(by_id.meta.name, "Research Assistant");

    assert!(matches!(client.get_agent(&caller("wrong"), &name).await, Err(Error::InvalidAccessKey(_))));
    assert!(matches!(client.get_agent(&caller(NO_ENTITLEMENT_KEY), &name).await, Err(Error::PermissionDenied(_))));
    let unknown = ItemKey::parse("nobody");
    assert!(matches!(client.get_agent(&caller(GOOD_KEY), &unknown).await, Err(Error::NotFound(_))));
}

#[tokio::test]
async fn listing_pages_through_every_agent() {
    let agents = (0..450).map(|i| agent(&format!("id-{i}"), &format!("Agent {i}"), "p")).collect();
    let client = client(Arc::new(FakeCatalog { agents, ..Default::default() })).await;
    assert_eq!(client.list_agents(&caller(GOOD_KEY)).await.unwrap().len(), 450);
}

#[tokio::test]
async fn unreachable_gravity_is_an_upstream_error() {
    let client = GrpcCatalog::new("http://127.0.0.1:1", Secret::new(SNAKENET_TOKEN)).unwrap();
    assert!(!client.reachable().await);
    let result = client.get_agent(&caller(GOOD_KEY), &ItemKey::parse("x")).await;
    assert!(matches!(result, Err(Error::Upstream(_))), "{result:?}");
}

#[tokio::test]
async fn cache_hits_per_user_and_remembers_not_found_but_not_bad_keys() {
    let fake = Arc::new(FakeCatalog::with_agent());
    let cache = CachedCatalog::new(fake.clone(), Duration::from_secs(60));
    let name = ItemKey::parse("Research Assistant");
    let calls = || fake.calls.load(Ordering::SeqCst);

    assert!(!cache.get_agent(&caller(GOOD_KEY), &name).await.unwrap().cached);
    assert!(cache.get_agent(&caller(GOOD_KEY), &name).await.unwrap().cached);
    assert_eq!(calls(), 1);
    // Another user does not share the entry.
    cache.get_agent(&caller("good-key-2"), &name).await.unwrap();
    assert_eq!(calls(), 2);

    let unknown = ItemKey::parse("nobody");
    for _ in 0..2 {
        assert!(matches!(cache.get_agent(&caller(GOOD_KEY), &unknown).await, Err(Error::NotFound(_))));
    }
    assert_eq!(calls(), 3);

    for _ in 0..2 {
        assert!(cache.get_agent(&caller("wrong"), &name).await.is_err());
    }
    assert_eq!(calls(), 5);

    let off = CachedCatalog::new(fake.clone(), Duration::ZERO);
    off.get_agent(&caller(GOOD_KEY), &name).await.unwrap();
    off.get_agent(&caller(GOOD_KEY), &name).await.unwrap();
    assert_eq!(calls(), 7);
}

#[tokio::test]
#[ignore = "needs Gravity and HELIOS_TEST_ACCESS_KEY + HELIOS_SNAKENET_TOKEN"]
async fn live_gravity_lists_agents() {
    let (Ok(key), Ok(token)) = (std::env::var("HELIOS_TEST_ACCESS_KEY"), std::env::var("HELIOS_SNAKENET_TOKEN")) else {
        eprintln!("skipped: set HELIOS_TEST_ACCESS_KEY and HELIOS_SNAKENET_TOKEN");
        return;
    };
    let url = std::env::var("HELIOS_GRAVITY_GRPC_URL").unwrap_or_else(|_| "http://localhost:50051".into());
    let client = GrpcCatalog::new(&url, Secret::new(token)).unwrap();
    let agents = client.list_agents(&caller(&key)).await.expect("listing agents");
    eprintln!("{} agents visible", agents.len());
}

#[tokio::test]
async fn a_caller_token_replaces_the_configured_one_and_does_not_share_the_cache() {
    let fake = Arc::new(FakeCatalog::with_agent());
    let cache = CachedCatalog::new(Arc::new(client(fake).await), Duration::from_secs(60));
    let name = ItemKey::parse("Research Assistant");
    cache.get_agent(&caller(GOOD_KEY), &name).await.unwrap();

    let wrong = caller(GOOD_KEY).with_snakenet_token(Some("wrong")).unwrap();
    assert!(matches!(cache.get_agent(&wrong, &name).await, Err(Error::InvalidAccessKey(_))));
    let right = caller(GOOD_KEY).with_snakenet_token(Some(SNAKENET_TOKEN)).unwrap();
    assert!(!cache.get_agent(&right, &name).await.unwrap().cached);
}

#[tokio::test]
async fn picture_paths_outside_media_are_refused() {
    let client = GrpcCatalog::new("http://127.0.0.1:1", Secret::new(SNAKENET_TOKEN)).unwrap();
    for path in ["http://evil.example/x", "//evil.example/x", "/admin", "/media/../admin", "/media/a?b"] {
        let result = client.picture(path).await;
        assert!(matches!(&result, Err(Error::Upstream(m)) if m.contains("unexpected")), "{path}: {result:?}");
    }
}
