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
    /// group -> (expires_at, {items, source}) — live symbol universes, refreshed daily
    pub universe_cache: Arc<DashMap<String, (Instant, Value)>>,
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

/// Local matches from the (live, cached) universe: symbol or name contains the
/// query. Yahoo's search is globally ranked and capped, so a generic word like
/// "bank" never surfaces .JK names on its own — the universe guarantees the
/// card's own market shows up first, instantly.
async fn universe_matches(state: &AppState, group: &str, query: &str) -> Vec<Value> {
    let (exchange, kind) = match group {
        "idx" => ("JKT", "EQUITY"),
        "commodity" => ("FUT", "FUTURE"),
        "us" => ("US", "EQUITY"),
        _ => return Vec::new(),
    };
    let q = query.to_lowercase();
    let (items, _) = load_universe(state, group).await;
    // rank: ticker prefix > name prefix > substring, then alphabetical
    let mut hits: Vec<(u8, String, Value)> = items
        .into_iter()
        .filter_map(|it| {
            let sym = it["symbol"].as_str().unwrap_or("").to_lowercase();
            let name = it["name"].as_str().unwrap_or("").to_lowercase();
            let rank = if sym.starts_with(&q) {
                0
            } else if name.starts_with(&q) {
                1
            } else if sym.contains(&q) || name.contains(&q) {
                2
            } else {
                return None;
            };
            Some((rank, sym, it))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    hits.into_iter()
        .take(8)
        .map(|(_, _, it)| {
            json!({
                "symbol": it["symbol"].clone(),
                "name": it["name"].clone(),
                "exchange": exchange,
                "type": kind,
            })
        })
        .collect()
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
    // universe first (instant, reliable), then Yahoo extras not already listed
    let mut results = universe_matches(&state, group, query).await;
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
            if results.iter().any(|r| r["symbol"] == symbol) {
                continue;
            }
            results.push(json!({
                "symbol": symbol,
                "name": it["shortname"].as_str().or_else(|| it["longname"].as_str()).unwrap_or(""),
                "exchange": it["exchange"].as_str().unwrap_or(""),
                "type": quote_type,
            }));
            if results.len() >= 12 {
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

// ---------------------------------------------------------------------------
// Symbol universe — fetched LIVE from free sources and cached (24h), so new
// listings appear automatically without editing any file:
//   us        S&P 500 constituents — datasets/s-and-p-500-companies (GitHub, maintained)
//   idx       every IDX-listed company — Yahoo lookup enumerated via "Tbk", paged
//   commodity curated flagship futures + any Yahoo futures whose name is a commodity
// The embedded JSON snapshots are only a fallback when an upstream is unreachable.
// ---------------------------------------------------------------------------
const UNIVERSE_US: &str = include_str!("../data/universe_us.json");
const UNIVERSE_IDX: &str = include_str!("../data/universe_idx.json");
const UNIVERSE_COMMODITY: &str = include_str!("../data/universe_commodity.json");
const UNIVERSE_TTL_LIVE: Duration = Duration::from_secs(24 * 3600);
const UNIVERSE_TTL_FALLBACK: Duration = Duration::from_secs(3600);

fn universe_fallback(raw: &str) -> Vec<Value> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn uitem(symbol: &str, name: &str) -> Value {
    json!({ "symbol": symbol, "name": name })
}

/// Minimal CSV field splitter that honours double quotes (names contain commas).
fn csv_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    for ch in line.chars() {
        match ch {
            '"' => in_q = !in_q,
            ',' if !in_q => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out
}

async fn fetch_sp500(http: &reqwest::Client) -> anyhow::Result<Vec<Value>> {
    let body = http
        .get("https://raw.githubusercontent.com/datasets/s-and-p-500-companies/main/data/constituents.csv")
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let mut items: Vec<Value> = body
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f = csv_fields(l);
            let sym = f.first()?.trim();
            let name = f.get(1)?.trim();
            (!sym.is_empty()).then(|| uitem(&sym.replace('.', "-"), name))
        })
        .collect();
    anyhow::ensure!(items.len() >= 400, "sp500 list too short ({})", items.len());
    items.sort_by(|a, b| a["symbol"].as_str().cmp(&b["symbol"].as_str()));
    Ok(items)
}

async fn yahoo_lookup(
    http: &reqwest::Client,
    query: &str,
    kind: &str,
    count: u32,
    start: u32,
) -> anyhow::Result<Vec<Value>> {
    let params: [(&str, String); 7] = [
        ("formatted", "false".into()),
        ("lang", "en-US".into()),
        ("region", "US".into()),
        ("query", query.into()),
        ("type", kind.into()),
        ("count", count.to_string()),
        ("start", start.to_string()),
    ];
    let v: Value = http
        .get("https://query2.finance.yahoo.com/v1/finance/lookup")
        .header("User-Agent", CAL_UA)
        .query(&params)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(v["finance"]["result"][0]["documents"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

/// Every IDX-listed company: almost all carry "Tbk" (Terbuka) in their name, so
/// paging Yahoo's lookup for that word enumerates the exchange (~800+ names).
async fn fetch_idx(http: &reqwest::Client) -> anyhow::Result<Vec<Value>> {
    let mut seen = std::collections::BTreeMap::<String, String>::new();
    let mut start = 0u32;
    loop {
        let docs = yahoo_lookup(http, "Tbk", "equity", 500, start).await?;
        for d in &docs {
            if let Some(sym) = d["symbol"].as_str() {
                if sym.ends_with(".JK") {
                    seen.entry(sym.to_string())
                        .or_insert_with(|| d["shortName"].as_str().unwrap_or("").to_string());
                }
            }
        }
        if docs.len() < 500 || start >= 2500 {
            break;
        }
        start += 500;
    }
    anyhow::ensure!(seen.len() >= 300, "idx list too short ({})", seen.len());
    let mut items = vec![uitem("^JKSE", "IHSG (Jakarta Composite)")];
    items.extend(seen.into_iter().map(|(s, n)| uitem(&s, &n)));
    Ok(items)
}

const COMMODITY_KEYWORDS: &[&str] = &[
    "gold", "silver", "platinum", "palladium", "copper", "aluminum", "zinc", "nickel", "lithium",
    "uranium", "cobalt", "crude", "brent", "gasoline", "heating oil", "ulsd", "natural gas",
    "propane", "ethanol", "wheat", "corn", "soybean", "oat", "rice", "sorghum", "canola",
    "coffee", "cotton", "sugar", "cocoa", "orange juice", "cattle", "hog", "lumber", "milk",
    "cheese", "butter", "whey",
];
const COMMODITY_EXCLUDE: &[&str] = &[
    "micro", "e-mini", "mini", "tas", "btic", "e-nano", "spot", "index", "ratio", "stock",
];

fn is_commodity_name(name: &str) -> bool {
    let n = name.to_lowercase();
    COMMODITY_KEYWORDS.iter().any(|k| n.contains(k)) && !COMMODITY_EXCLUDE.iter().any(|x| n.contains(x))
}

/// Curated flagships first (gold/silver/oil/… guaranteed), then any other
/// Yahoo-listed futures whose name reads like a commodity (lumber, zinc, uranium…).
async fn fetch_commodities(http: &reqwest::Client) -> Vec<Value> {
    let mut items = universe_fallback(UNIVERSE_COMMODITY);
    let mut have: std::collections::HashSet<String> = items
        .iter()
        .filter_map(|i| i["symbol"].as_str().map(str::to_string))
        .collect();
    for start in [0u32, 200] {
        let Ok(docs) = yahoo_lookup(http, "=F", "future", 200, start).await else {
            break;
        };
        let n = docs.len();
        for d in docs {
            let (Some(sym), Some(name)) = (d["symbol"].as_str(), d["shortName"].as_str()) else {
                continue;
            };
            if !sym.ends_with("=F") || have.contains(sym) || !is_commodity_name(name) {
                continue;
            }
            // drop the ",Dec-2026" contract-month suffix for a cleaner label
            let clean = name.split(',').next().unwrap_or(name).trim().to_string();
            have.insert(sym.to_string());
            items.push(uitem(sym, &clean));
        }
        if n < 200 {
            break;
        }
    }
    items
}

/// Cached live universe for a group; falls back to the embedded snapshot and
/// retries sooner (1h) when an upstream was down.
async fn load_universe(state: &AppState, group: &str) -> (Vec<Value>, &'static str) {
    if let Some(e) = state.universe_cache.get(group) {
        if Instant::now() < e.0 {
            let items = e.1["items"].as_array().cloned().unwrap_or_default();
            let src: &'static str = if e.1["source"] == "live" { "live" } else { "fallback" };
            return (items, src);
        }
    }
    let (items, source): (Vec<Value>, &'static str) = match group {
        "us" => match fetch_sp500(&state.http).await {
            Ok(v) => (v, "live"),
            Err(e) => {
                tracing::warn!("universe us: {e:#} — using embedded fallback");
                (universe_fallback(UNIVERSE_US), "fallback")
            }
        },
        "idx" => match fetch_idx(&state.http).await {
            Ok(v) => (v, "live"),
            Err(e) => {
                tracing::warn!("universe idx: {e:#} — using embedded fallback");
                (universe_fallback(UNIVERSE_IDX), "fallback")
            }
        },
        "commodity" => (fetch_commodities(&state.http).await, "live"),
        _ => return (Vec::new(), "fallback"),
    };
    let ttl = if source == "live" { UNIVERSE_TTL_LIVE } else { UNIVERSE_TTL_FALLBACK };
    state.universe_cache.insert(
        group.to_string(),
        (Instant::now() + ttl, json!({ "items": items.clone(), "source": source })),
    );
    (items, source)
}

/// Pre-warm all three universes at startup so the first Home load is instant.
pub async fn warm_universe(state: AppState) {
    for g in ["us", "idx", "commodity"] {
        let (items, source) = load_universe(&state, g).await;
        tracing::info!(group = g, count = items.len(), source, "universe loaded");
    }
}

#[derive(Deserialize)]
pub struct UniverseQuery {
    pub group: String,
}

pub async fn universe(
    State(state): State<AppState>,
    Query(q): Query<UniverseQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !matches!(q.group.as_str(), "us" | "idx" | "commodity") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("unknown group {}", q.group) })),
        ));
    }
    let (items, source) = load_universe(&state, &q.group).await;
    Ok(Json(json!({
        "group": q.group,
        "count": items.len(),
        "source": source,
        "items": items,
    })))
}

// ---------------------------------------------------------------------------
// Paper trading — a LOCAL SIMULATED account (no real broker, no real money).
// Fills happen at the live quote; cash and positions live in Postgres.
// ---------------------------------------------------------------------------
fn db_off() -> (StatusCode, Json<Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "error": "persistence disabled — set DATABASE_URL to enable trading" })),
    )
}

fn db_err(e: anyhow::Error) -> (StatusCode, Json<Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": format!("db: {e}") })),
    )
}

#[derive(Deserialize)]
pub struct DepositBody {
    pub amount: f64,
    pub note: Option<String>,
}

/// Add (or, with a negative amount, withdraw) simulated cash.
pub async fn trade_deposit(
    State(state): State<AppState>,
    Json(b): Json<DepositBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !b.amount.is_finite() || b.amount == 0.0 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "amount must be a non-zero number" })),
        ));
    }
    match state.db.trade_deposit(b.amount, b.note.as_deref()).await {
        Ok(Some(id)) => Ok(Json(json!({ "id": id, "amount": b.amount }))),
        Ok(None) => Err(db_off()),
        Err(e) => Err(db_err(e)),
    }
}

#[derive(Deserialize)]
pub struct OrderBody {
    pub symbol: String,
    pub group: String,
    pub side: String,
    pub qty: f64,
}

/// Market order filled at the live quote. Buys need enough cash; sells need
/// enough position.
pub async fn trade_order(
    State(state): State<AppState>,
    Json(b): Json<OrderBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !state.db.enabled() {
        return Err(db_off());
    }
    let side = b.side.to_lowercase();
    if side != "buy" && side != "sell" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "side must be buy or sell" })),
        ));
    }
    if !b.qty.is_finite() || b.qty <= 0.0 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "qty must be > 0" })),
        ));
    }
    let symbol = b.symbol.trim().to_uppercase();
    let quote = crate::history::fetch_quote(&state.http, &symbol, &b.group)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": format!("quote: {e}") })),
            )
        })?;
    let price = quote["price"].as_f64().unwrap_or(0.0);
    if price <= 0.0 {
        return Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "no live price for symbol" })),
        ));
    }
    let total = b.qty * price;
    if side == "buy" {
        let cash = state.db.trade_cash().await.map_err(db_err)?;
        if cash + 1e-9 < total {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("insufficient cash: have {cash:.2}, need {total:.2}") })),
            ));
        }
    } else {
        let held = state
            .db
            .trade_positions()
            .await
            .map_err(db_err)?
            .into_iter()
            .find(|p| p.symbol == symbol)
            .map(|p| p.qty)
            .unwrap_or(0.0);
        if held + 1e-9 < b.qty {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("insufficient position: hold {held}, selling {}", b.qty) })),
            ));
        }
    }
    match state.db.trade_record(&symbol, &b.group, &side, b.qty, price).await {
        Ok(Some(id)) => Ok(Json(json!({
            "id": id, "symbol": symbol, "side": side, "qty": b.qty,
            "price": price, "total": total, "ts": now_ms(),
        }))),
        Ok(None) => Err(db_off()),
        Err(e) => Err(db_err(e)),
    }
}

/// Cash, open positions with live P&L, total equity, and recent activity.
pub async fn trade_portfolio(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !state.db.enabled() {
        return Ok(Json(json!({ "enabled": false, "cash": 0.0, "equity": 0.0, "positions": [], "ledger": [] })));
    }
    let cash = state.db.trade_cash().await.map_err(db_err)?;
    let positions = state.db.trade_positions().await.map_err(db_err)?;
    let ledger = state.db.trade_ledger(100).await.map_err(db_err)?;
    let mut equity = cash;
    let mut enriched = Vec::with_capacity(positions.len());
    for p in positions {
        let price = crate::history::fetch_quote(&state.http, &p.symbol, &p.group)
            .await
            .ok()
            .and_then(|q| q["price"].as_f64());
        let (market_value, pnl, pnl_pct) = match price {
            Some(px) => {
                let mv = p.qty * px;
                equity += mv;
                let pct = if p.avg_cost > 0.0 { (px - p.avg_cost) / p.avg_cost * 100.0 } else { 0.0 };
                (Some(mv), Some((px - p.avg_cost) * p.qty), Some(pct))
            }
            None => (None, None, None),
        };
        enriched.push(json!({
            "symbol": p.symbol, "group": p.group, "qty": p.qty, "avg_cost": p.avg_cost,
            "price": price, "market_value": market_value, "pnl": pnl, "pnl_pct": pnl_pct,
        }));
    }
    Ok(Json(json!({
        "enabled": true, "cash": cash, "equity": equity,
        "positions": enriched, "ledger": ledger, "ts": now_ms(),
    })))
}
