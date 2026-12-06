//! The gRPC memory client against the fake Singularity, and optionally the real one.

use std::sync::Arc;

use helios_core::memory::{Dialog, GrpcMemory, Memory, MemoryQuery, Turn};
use helios_core::testing::memory::{FakeMemory, spawn_on};

fn dialog(collection: &str, id: &str, user: &str) -> Dialog {
    Dialog {
        collection: collection.into(),
        dialog_id: id.into(),
        title: "Pelican migration".into(),
        turns: vec![Turn {
            speaker: "user".into(),
            content: "When do the pelicans leave for the south?".into(),
            timestamp: chrono::Utc::now(),
        }],
        labels: vec!["helios".into(), format!("user:{user}")],
        external_id: format!("helios:chat:{id}"),
        previous: None,
        topics: vec!["pelicans".into()],
        topic_scope: user.into(),
        pictures: Vec::new(),
    }
}

fn query(collection: &str, user: &str) -> MemoryQuery {
    MemoryQuery {
        pictures: false,
        collection: collection.into(),
        query: "pelicans".into(),
        labels: vec![format!("user:{user}")],
        limit: 5,
    }
}

#[tokio::test]
async fn round_trip_over_grpc() {
    let fake = Arc::new(FakeMemory::default());
    let client = GrpcMemory::new(&spawn_on(fake.clone(), "127.0.0.1:0").await).unwrap();
    assert!(client.reachable().await);
    assert_eq!(client.ingest_dialog(&dialog("c", "1", "a")).await.unwrap().status, "created");
    assert_eq!(client.ingest_dialog(&dialog("c", "1", "a")).await.unwrap().status, "updated");
    assert_eq!(client.search(&query("c", "a")).await.unwrap()[0].source_key, "dialog:1");
    assert!(client.search(&query("c", "someone-else")).await.unwrap().is_empty());
    fake.down.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(client.search(&query("c", "a")).await.unwrap_err().transient);
}

#[tokio::test]
#[ignore = "writes to the real Singularity: set HELIOS_TEST_SINGULARITY=1"]
async fn live_singularity_finds_an_ingested_dialog() {
    if std::env::var("HELIOS_TEST_SINGULARITY").is_err() {
        eprintln!("skipped: set HELIOS_TEST_SINGULARITY=1");
        return;
    }
    let url = std::env::var("HELIOS_SINGULARITY_GRPC_URL").unwrap_or_else(|_| "http://localhost:8421".into());
    let client = GrpcMemory::new(&url).unwrap();
    let collection = "helios-project-helios-test";
    client.ingest_dialog(&dialog(collection, "helios-live-test", "live-test")).await.expect("ingest");
    let hits = client.search(&query(collection, "live-test")).await.expect("search");
    assert!(hits.iter().any(|h| h.source_key == "dialog:helios-live-test"), "{hits:?}");
}
