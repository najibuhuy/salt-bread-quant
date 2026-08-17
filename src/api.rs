use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use dashmap::DashMap;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::Config;
use crate::hub::Hub;
use crate::model::now_ms;

const FX_TABLE_TTL: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub hub: Arc<Hub>,
    pub http: reqwest::Client,
    /// base currency -> (fetched_at, full rates table) for arbitrary pair lookups
    pub fx_cache: Arc<DashMap<String, (Instant, Value)>>,
}

pub async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "ts": now_ms(),
        "groups": {
            "MARKET_SOURCE": { "crypto_symbols": state.cfg.crypto_symbols },
            "FINANCIAL_SOURCE": {
                "stock_symbols": state.cfg.stock_symbols,
                "forex_pairs": state.cfg.forex_pairs.iter().map(|(b, q)| format!("{b}/{q}")).collect::<Vec<_>>(),
                "finnhub": state.cfg.finnhub_key.is_some(),
                "twelvedata": state.cfg.twelvedata_key.is_some(),
            },
            "NEWS_SOURCE": { "feeds": state.cfg.news_feeds },
        },
    }))
}

pub async fn snapshot(State(state): State<AppState>) -> Json<Value> {
    let items: Vec<Value> = state
        .hub
        .snapshot()
        .iter()
        .map(|e| serde_json::to_value(&**e).unwrap_or(Value::Null))
        .collect();
    Json(json!({ "ts": now_ms(), "items": items }))
}

pub async fn news(State(state): State<AppState>) -> Json<Value> {
    let items: Vec<Value> = state
        .hub
        .news_items()
        .iter()
        .map(|e| serde_json::to_value(&**e).unwrap_or(Value::Null))
        .collect();
    Json(json!({ "ts": now_ms(), "items": items }))
}

#[derive(Deserialize)]
pub struct ForexQuery {
    pub base: String,
    pub quote: String,
}

/// Rate for ANY currency pair (the Home page pair-picker), independent of the
/// pre-configured streaming pairs. Cached per base for 5 minutes.
pub async fn forex(
    State(state): State<AppState>,
    Query(q): Query<ForexQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let base = q.base.trim().to_uppercase();
    let quote = q.quote.trim().to_uppercase();
    let table = fx_table(&state, &base).await?;
    let rate = table["rates"][&quote].as_f64().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("unknown quote currency {quote}") })),
        )
    })?;
    Ok(Json(json!({
        "base": base,
        "quote": quote,
        "rate": rate,
        "ts": now_ms(),
        "provider": "open.er-api.com",
    })))
}

/// All supported currency codes, for the pair-picker dropdowns.
pub async fn currencies(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let table = fx_table(&state, "USD").await?;
    let mut codes: Vec<&str> = table["rates"]
        .as_object()
        .map(|m| m.keys().map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    codes.sort_unstable();
    Ok(Json(json!({ "currencies": codes })))
}

async fn fx_table(
    state: &AppState,
    base: &str,
) -> Result<Value, (StatusCode, Json<Value>)> {
    if let Some(entry) = state.fx_cache.get(base) {
        if entry.0.elapsed() < FX_TABLE_TTL {
            return Ok(entry.1.clone());
        }
    }
    let url = format!("https://open.er-api.com/v6/latest/{base}");
    let resp = state.http.get(&url).send().await.map_err(upstream_err)?;
    let v: Value = resp.json().await.map_err(upstream_err)?;
    if v["result"] != "success" {
        return Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("fx provider error for base {base}") })),
        ));
    }
    state
        .fx_cache
        .insert(base.to_string(), (Instant::now(), v.clone()));
    Ok(v)
}

fn upstream_err(e: reqwest::Error) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({ "error": format!("upstream: {e}") })),
    )
}

/// Placeholder map kept for future use (symbol metadata endpoint in M2).
#[allow(dead_code)]
pub type SymbolMeta = HashMap<String, Value>;
