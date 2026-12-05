//! Stand-ins for the neighbouring services, for local development and the smoke test:
//! `cargo run -p helios-core --features testing --example fake-services`.

use std::sync::Arc;

use helios_core::testing::catalog::{FakeCatalog, GOOD_KEY};
use helios_core::testing::gravity_server::{SNAKENET_TOKEN, spawn_on};
use helios_core::testing::memory::{self, FakeMemory};

#[tokio::main]
async fn main() {
    let address = std::env::var("FAKE_GRAVITY_ADDR").unwrap_or_else(|_| "127.0.0.1:8498".into());
    let url = spawn_on(Arc::new(FakeCatalog::with_agent()), &address).await;
    println!("fake Gravity on {url} (snakenet token {SNAKENET_TOKEN}, access key {GOOD_KEY})");
    let address = std::env::var("FAKE_SINGULARITY_ADDR").unwrap_or_else(|_| "127.0.0.1:8497".into());
    let url = memory::spawn_on(Arc::new(FakeMemory::default()), &address).await;
    println!("fake Singularity on {url}");
    std::future::pending::<()>().await;
}
