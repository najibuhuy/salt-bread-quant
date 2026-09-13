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
use crate::db::{Db, NewPrediction};
use crate::hub::Hub;
use crate::model::now_ms;

const FX_TABLE_TTL: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub hub: Arc<Hub>,
    pub http: reqwest::Client,
    pub db: Db,
    /// base currency -> (fetched_at, full rates table) for arbitrary pair lookups
    pub fx_cache: Arc<DashMap<String, (Instant, Value)>>,
    /// cached economic-calendar payload (MACRO_SOURCE), refreshed every 15 min
    pub cal_cache: Arc<DashMap<String, (Instant, Value)>>,
}

pub async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "ts": now_ms(),
        "groups": {
            "MARKET_SOURCE": { "crypto_symbols": state.cfg.crypto_symbols },
            "FINANCIAL_SOURCE": {
                "stock_symbols": state.cfg.stock_symbols,
                "idx_symbols": state.cfg.idx_symbols,
                "commodity_symbols": state.cfg.commodity_symbols,
                "forex_pairs": state.cfg.forex_pairs.iter().map(|(b, q)| format!("{b}/{q}")).collect::<Vec<_>>(),
                "finnhub": state.cfg.finnhub_key.is_some(),
                "twelvedata": state.cfg.twelvedata_key.is_some(),
            },
            "NEWS_SOURCE": { "feeds": state.cfg.news_feeds },
        },
        "persistence": state.db.enabled(),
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

#[derive(Deserialize)]
pub struct HistoryQuery {
    pub symbol: String,
    pub group: String,
    pub range: Option<String>,
    pub interval: Option<String>,
}

/// OHLC history for the Statistics page — candles for ANY instrument, sourced
/// from Yahoo (reachable from all networks) regardless of instrument class.
pub async fn history(
    State(state): State<AppState>,
    Query(q): Query<HistoryQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let range = q.range.as_deref().unwrap_or("6mo");
    let interval = q.interval.as_deref().unwrap_or("1d");
    let candles =
        crate::history::fetch_candles(&state.http, &q.symbol, &q.group, range, interval)
            .await
            .map_err(|e| {
                (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "error": format!("history: {e}") })),
                )
            })?;
    Ok(Json(json!({
        "symbol": q.symbol,
        "group": q.group,
        "range": range,
        "interval": interval,
        "candles": candles,
    })))
}

/// Journal a prediction made in the Statistics page (scored later by the horizon task).
pub async fn create_prediction(
    State(state): State<AppState>,
    Json(p): Json<NewPrediction>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    match state.db.insert_prediction(&p).await {
        Ok(Some(id)) => Ok(Json(json!({ "id": id, "saved": true }))),
        Ok(None) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "persistence disabled — set DATABASE_URL to enable the prediction journal",
                "saved": false
            })),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("db: {e}") })),
        )),
    }
}

/// The Learning page: all journaled predictions and their outcomes.
pub async fn predictions(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let items = state.db.list_predictions(500).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("db: {e}") })),
        )
    })?;
    Ok(Json(json!({ "enabled": state.db.enabled(), "items": items })))
}

const CAL_TTL: Duration = Duration::from_secs(900);
const CAL_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// MACRO_SOURCE — upcoming high/medium-impact economic events (ForexFactory
/// weekly feed, keyless). Cached 15 min; returns events sorted ascending.
pub async fn calendar(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if let Some(e) = state.cal_cache.get("cal") {
        if e.0.elapsed() < CAL_TTL {
            return Ok(Json(e.1.clone()));
        }
    }
    let url = "https://nfs.faireconomy.media/ff_calendar_thisweek.json";
    let raw: Value = state
        .http
        .get(url)
        .header("User-Agent", CAL_UA)
        .send()
        .await
        .map_err(upstream_err)?
        .json()
        .await
        .map_err(upstream_err)?;

    let now = now_ms();
    let mut events: Vec<Value> = Vec::new();
    if let Some(arr) = raw.as_array() {
        for e in arr {
            let impact = e["impact"].as_str().unwrap_or("");
            if impact != "High" && impact != "Medium" {
                continue; // compact view: only the events that move markets
            }
            let date_str = e["date"].as_str().unwrap_or("");
            let Some(ts) = chrono::DateTime::parse_from_rfc3339(date_str)
                .ok()
                .map(|d| d.timestamp_millis())
            else {
                continue;
            };
            // upcoming, plus events from the last 2h so "just happened" still shows
            if ts < now - 2 * 3_600_000 {
                continue;
            }
            events.push(json!({
                "title": e["title"].as_str().unwrap_or(""),
                "country": e["country"].as_str().unwrap_or(""),
                "impact": impact,
                "ts": ts,
                "forecast": e["forecast"].as_str().unwrap_or(""),
                "previous": e["previous"].as_str().unwrap_or(""),
            }));
        }
    }
    events.sort_by_key(|e| e["ts"].as_i64().unwrap_or(0));
    events.truncate(30);

    let out = json!({ "ts": now, "events": events });
    state
        .cal_cache
        .insert("cal".to_string(), (Instant::now(), out.clone()));
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    pub q: String,
    /// optional card group ("idx" | "us" | "commodity") — the backend filters
    /// results to symbols that belong to that group.
    pub group: Option<String>,
}

/// Whether a Yahoo search hit belongs to the requested card group. The backend
/// owns this domain rule so the frontend renders results verbatim.
fn group_matches(group: &str, symbol: &str, quote_type: &str) -> bool {
    match group {
        "idx" => symbol.ends_with(".JK") || symbol == "^JKSE",
        "commodity" => quote_type == "FUTURE" || symbol.ends_with("=F") || quote_type == "ETF",
        "us" => !symbol.contains('.') && matches!(quote_type, "EQUITY" | "ETF" | "INDEX"),
        _ => true, // no/unknown group → return everything
    }
}

/// Symbol search (Yahoo, keyless), filtered by group server-side — powers the
/// "add a stock/commodity" box on Home.
pub async fn search(
    State(state): State<AppState>,
    Query(sq): Query<SearchQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let query = sq.q.trim();
    if query.is_empty() {
        return Ok(Json(json!({ "results": [] })));
    }
    let group = sq.group.as_deref().unwrap_or("");
    let resp = state
        .http
        .get("https://query1.finance.yahoo.com/v1/finance/search")
        .header("User-Agent", CAL_UA)
        .query(&[("q", query), ("quotesCount", "15"), ("newsCount", "0")])
        .send()
        .await
        .map_err(upstream_err)?;
    let v: Value = resp.json().await.map_err(upstream_err)?;
    let mut results = Vec::new();
    if let Some(arr) = v["quotes"].as_array() {
        for it in arr {
            let Some(symbol) = it["symbol"].as_str() else {
                continue;
            };
            if symbol.is_empty() {
                continue;
            }
            let quote_type = it["quoteType"].as_str().unwrap_or("");
            if !group_matches(group, symbol, quote_type) {
                continue;
            }
            results.push(json!({
                "symbol": symbol,
                "name": it["shortname"].as_str().or_else(|| it["longname"].as_str()).unwrap_or(""),
                "exchange": it["exchange"].as_str().unwrap_or(""),
                "type": quote_type,
            }));
            if results.len() >= 8 {
                break;
            }
        }
    }
    Ok(Json(json!({ "results": results })))
}

#[derive(Deserialize)]
pub struct QuoteQuery {
    pub symbol: String,
    pub group: Option<String>,
}

/// Latest quote for a single (searched) symbol — for pinned Home watchlist rows.
pub async fn quote(
    State(state): State<AppState>,
    Query(q): Query<QuoteQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let group = q.group.as_deref().unwrap_or("stock");
    crate::history::fetch_quote(&state.http, &q.symbol, group)
        .await
        .map(Json)
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("quote: {e}") })),
            )
        })
}

/// Placeholder map kept for future use (symbol metadata endpoint in M2).
#[allow(dead_code)]
pub type SymbolMeta = HashMap<String, Value>;
