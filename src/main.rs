mod alerts;
mod api;
mod config;
mod db;
mod history;
mod hub;
mod indicators;
mod market;
mod model;
mod orders;
mod quant;
mod screener;
mod sources;
mod workspace;
mod ws;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::{get, post};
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

    let cfg = Arc::new(config::Config::from_env()?);
    let hub = Arc::new(hub::Hub::new());
    tracing::info!(?cfg, "configuration loaded");

    sources::spawn_all(cfg.clone(), hub.clone());

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;

    let market = market::Market::through(cfg.market_proxy.clone(), cfg.mock)?;
    let streams = market::stream::Streams::new(market.clone(), &cfg.binance_ws_base);

    // M3: optional Postgres. Disabled gracefully when DATABASE_URL is unset.
    let db = db::Db::connect(cfg.database_url.as_deref()).await;
    tokio::spawn(score_loop(db.clone(), http.clone()));
    let store = workspace::Store::open(
        db.pool().cloned(),
        cfg.database_url.is_some(),
        std::path::Path::new(&cfg.workspace_file),
    )
    .await;
    let alerts = alerts::Engine::new(store.clone(), hub.clone(), streams.clone());
    tokio::spawn(alerts.clone().run());

    let state = api::AppState {
        cfg: cfg.clone(),
        hub,
        http,
        db,
        fx_cache: Arc::new(DashMap::new()),
        cal_cache: Arc::new(DashMap::new()),
        universe_cache: Arc::new(DashMap::new()),
        market,
        streams,
        store,
        alerts,
    };

    // Live symbol universes (S&P 500, IDX, commodities) — warm the cache now.
    tokio::spawn(api::warm_universe(state.clone()));
    // Pending paper orders (only with Postgres).
    tokio::spawn(orders::fill_loop(state.clone()));

    let app = Router::new()
        .route("/api/health", get(api::health))
        .route("/api/snapshot", get(api::snapshot))
        .route("/api/news", get(api::news))
        .route("/api/forex", get(api::forex))
        .route("/api/currencies", get(api::currencies))
        .route("/api/calendar", get(api::calendar))
        .route("/api/search", get(api::search))
        .route("/api/quote", get(api::quote))
        .route("/api/history", get(api::history))
        .route("/api/universe", get(api::universe))
        .route("/api/trade/deposit", post(api::trade_deposit))
        .route("/api/trade/order", post(api::trade_order))
        .route("/api/trade/portfolio", get(api::trade_portfolio))
        .route(
            "/api/predictions",
            get(api::predictions).post(api::create_prediction),
        )
        .route("/ws", get(ws::ws_handler))
        .merge(market::routes::router())
        .route("/api/screener", post(screener::screener))
        .merge(alerts::router())
        .merge(workspace::router())
        .merge(orders::router())
        .merge(quant::routes::router())
        // M1: permissive CORS for local dev; locked down in the hardening milestone.
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr = format!("0.0.0.0:{}", cfg.port);
    tracing::info!("listening on {addr}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// M3: periodically resolve predictions whose horizon has elapsed, scoring each
/// against the latest price. No-ops entirely when persistence is disabled.
async fn score_loop(db: db::Db, http: reqwest::Client) {
    if !db.enabled() {
        return;
    }
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let now = model::now_ms();
        let due = match db.due_predictions(now).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("scoring: due query failed: {e:#}");
                continue;
            }
        };
        for p in due {
            match history::fetch_candles(&http, &p.symbol, &p.group, "1d", "1m").await {
                Ok(c) if !c.is_empty() => {
                    let price_after = c[c.len() - 1].close;
                    let up = price_after >= p.price_at;
                    let correct = match p.verdict.as_str() {
                        "bull" => up,
                        "bear" => !up,
                        // neutral: correct if price stayed within 0.5%
                        _ => (price_after - p.price_at).abs() / p.price_at < 0.005,
                    };
                    if let Err(e) = db.resolve_prediction(p.id, price_after, correct).await {
                        tracing::warn!("scoring: resolve {} failed: {e:#}", p.id);
                    }
                }
                // No price available yet — leave it for the next cycle.
                _ => {}
            }
        }
    }
}
