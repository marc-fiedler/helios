//! `helios` — the server binary.
//!
//! ```text
//! helios [serve]    OpenAI-compatible API + admin API + SPA (default)
//! helios openapi    print the OpenAPI document and exit (no services needed)
//! helios gen-key    print a fresh HELIOS_SECRET_KEY and exit
//! ```

mod spa;

use std::sync::Arc;
use std::time::Duration;

use aes_gcm::aead::OsRng;
use aes_gcm::{Aes256Gcm, KeyInit};
use anyhow::Context;
use base64::Engine;
use clap::{Parser, Subcommand};
use helios_core::config::LogFormat;
use helios_core::{Config, Helios};
use tokio_util::sync::CancellationToken;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

/// How long running tasks may finish after a shutdown signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);

#[derive(Parser)]
#[command(name = "helios", version, about = "Helios — AI agent orchestrator behind an OpenAI-compatible API")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the API and the SPA (default).
    Serve,
    /// Print the OpenAPI document as JSON and exit.
    Openapi,
    /// Print a fresh HELIOS_SECRET_KEY (base64, 32 bytes) and exit.
    GenKey,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command.unwrap_or(Command::Serve) {
        Command::Openapi => {
            println!("{}", serde_json::to_string_pretty(&helios_api::openapi())?);
            Ok(())
        }
        Command::GenKey => {
            let key = Aes256Gcm::generate_key(&mut OsRng);
            println!("{}", base64::engine::general_purpose::STANDARD.encode(key));
            Ok(())
        }
        Command::Serve => serve().await,
    }
}

async fn serve() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    init_tracing(config.log_format);
    let bind = config.bind;
    tracing::info!(%bind, "starting Helios v{}", helios_core::VERSION);
    let app = Helios::connect(config).await.context("starting Helios")?;

    let stop = CancellationToken::new();
    app.start_background(stop.clone());
    let router = helios_api::router(Arc::clone(&app))
        .fallback_service(spa::service(&app.config.spa_dir, app.config.features.spa))
        .layer(TraceLayer::new_for_http());

    let listener = tokio::net::TcpListener::bind(bind).await.with_context(|| format!("binding {bind}"))?;
    tracing::info!("listening on http://{bind}");
    if app.config.features.swagger_ui {
        tracing::info!("Swagger UI:  http://{bind}{}", helios_api::SWAGGER_PATH);
    }
    let drain = {
        let app = Arc::clone(&app);
        let stop = stop.clone();
        tokio::spawn(async move {
            stop.cancelled().await;
            app.shutdown(SHUTDOWN_GRACE).await;
        })
    };
    let signal = stop.clone();
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("shutting down: no new connections; waiting for running tasks");
            signal.cancel();
        })
        .await?;
    stop.cancel();
    drain.await.context("shutting down")?;
    Ok(())
}

/// Ctrl-C, or SIGTERM as sent by `docker stop`.
async fn shutdown_signal() {
    let interrupt = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = interrupt => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = interrupt.await;
}

fn init_tracing(format: LogFormat) {
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "info,helios=debug".into());
    let builder = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(helios_core::log_filter(&filter)))
        .with_writer(std::io::stderr);
    match format {
        LogFormat::Json => builder.json().init(),
        LogFormat::Pretty => builder.init(),
    }
}
