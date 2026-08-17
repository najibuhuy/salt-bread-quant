mod api;
mod config;
mod hub;
mod model;
mod sources;
mod ws;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use dashmap::DashMap;
use tower_http::cors::CorsLayer;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,salt_bread_quant=debug")),
        )
        .init();

    let cfg = Arc::new(config::Config::from_env());
    let hub = Arc::new(hub::Hub::new());
    tracing::info!(?cfg, "configuration loaded");

    sources::spawn_all(cfg.clone(), hub.clone());

    let state = api::AppState {
        cfg: cfg.clone(),
        hub,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?,
        fx_cache: Arc::new(DashMap::new()),
    };

    let app = Router::new()
        .route("/api/health", get(api::health))
        .route("/api/snapshot", get(api::snapshot))
        .route("/api/news", get(api::news))
        .route("/api/forex", get(api::forex))
        .route("/api/currencies", get(api::currencies))
        .route("/ws", get(ws::ws_handler))
        // M1: permissive CORS for local dev; locked down in the hardening milestone.
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr = format!("0.0.0.0:{}", cfg.port);
    tracing::info!("listening on {addr}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
