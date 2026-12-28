//! The HTTP side of `docs/market-api.md`.

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Request, State};
use axum::http::header;
use axum::http::request::Parts;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::id::MarketId;
use super::interval::Interval;
use super::session::Session;
use super::{info::Info, search, ws, Depth, MarketError, Result};
use crate::api::AppState;

/// A query whose faults are told as every other error is.
pub struct Query<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for Query<T> {
    type Rejection = MarketError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self> {
        let axum::extract::Query(q) = axum::extract::Query::from_request_parts(parts, state).await?;
        Ok(Self(q))
    }
}

/// The same for a JSON body.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = MarketError;

    async fn from_request(req: Request, state: &S) -> Result<Self> {
        let Json(b) = Json::from_request(req, state).await?;
        Ok(Self(b))
    }
}

impl From<QueryRejection> for MarketError {
    fn from(e: QueryRejection) -> Self {
        Self::Bad(e.body_text())
    }
}

impl From<JsonRejection> for MarketError {
    fn from(e: JsonRejection) -> Self {
        Self::Bad(e.body_text())
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/market/search", get(search_))
        .route("/api/market/info", get(info))
        .route("/api/market/bars", get(bars))
        .route("/api/market/export.csv", get(export))
        .route("/api/market/quotes", get(quotes))
        .route("/api/market/extended", get(extended))
        .route("/api/market/news", get(news))
        .route("/api/market/depth", get(depth))
        .route("/api/market/perp", get(perp))
        .route("/api/market/oi", get(oi))
        .route("/api/market/footprint", get(footprint))
        .route("/api/market/liqmap", get(liqmap))
        .route("/api/market/gex", get(gex))
        .route("/api/heatmap", get(heatmap))
        .route("/ws/market", get(ws::ws_handler))
}

pub fn interval(key: &str) -> Result<Interval> {
    Interval::parse(key).ok_or_else(|| {
        let key: String = key.chars().take(12).collect();
        MarketError::Bad(format!("bad interval {key:?}; use one like 1m, 4h, 1d, 1w or 1M"))
    })
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    ex: Option<String>,
    limit: Option<usize>,
}

async fn search_(State(s): State<AppState>, Query(q): Query<SearchQuery>) -> Result<Json<Value>> {
    Ok(Json(search::answer(s.market.search(&q.q, q.ex.as_deref(), q.limit.unwrap_or(30)).await?)))
}

#[derive(Deserialize)]
struct IdQuery {
    id: String,
    limit: Option<usize>,
}

async fn info(State(s): State<AppState>, Query(q): Query<IdQuery>) -> Result<Json<Info>> {
    Ok(Json(s.market.info(&MarketId::parse(&q.id)?).await?))
}

#[derive(Deserialize)]
struct BarsQuery {
    id: String,
    interval: String,
    session: Option<String>,
    end: Option<i64>,
    limit: Option<usize>,
}

fn source(id: &MarketId, mock: bool) -> String {
    match id.crypto() {
        _ if mock => "mock".into(),
        Some(ex) => ex.prefix().to_lowercase(),
        None => "yahoo".into(),
    }
}

async fn bars(State(s): State<AppState>, Query(q): Query<BarsQuery>) -> Result<Json<Value>> {
    let (id, iv, session) = (MarketId::parse(&q.id)?, interval(&q.interval)?, Session::parse(q.session.as_deref())?);
    let page = s.market.bars_of(&id, iv, session, q.end, q.limit.unwrap_or(1000)).await?;
    Ok(Json(json!({
        "id": id.to_string(),
        "interval": iv.to_string(),
        "source": source(&id, s.market.mock),
        "delay_secs": id.yahoo().map_or(0, |y| y.delay_secs),
        "bars": page.bars,
        "more": page.more,
    })))
}

async fn export(State(s): State<AppState>, Query(q): Query<BarsQuery>) -> Result<impl IntoResponse> {
    let (id, iv, session) = (MarketId::parse(&q.id)?, interval(&q.interval)?, Session::parse(q.session.as_deref())?);
    let page = s.market.bars_of(&id, iv, session, q.end, q.limit.unwrap_or(1000)).await?;
    let mut csv = String::from("time,open,high,low,close,volume\n");
    for b in &page.bars {
        csv += &format!("{},{},{},{},{},{}\n", b.t, b.o, b.h, b.l, b.c, super::tidy_sum(b.v));
    }
    // Ids are plain ASCII; only what Windows forbids in a name is replaced.
    let of = session.on(&id, iv).name().map_or(String::new(), |s| format!("_{s}"));
    let name: String = format!("{id}_{iv}{of}").chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}.csv\"")),
        ],
        csv,
    ))
}

#[derive(Deserialize)]
struct QuotesQuery {
    #[serde(default)]
    ids: String,
}

async fn quotes(State(s): State<AppState>, Query(q): Query<QuotesQuery>) -> Result<Json<Value>> {
    let asked: Vec<&str> = q.ids.split(',').map(str::trim).filter(|i| !i.is_empty()).collect();
    if asked.is_empty() || asked.len() > 100 {
        return Err(MarketError::Bad("ids must name 1 to 100 markets".into()));
    }
    let parsed: Vec<Result<MarketId>> = asked.iter().map(|i| MarketId::parse(i)).collect();
    let known: Vec<MarketId> = parsed.iter().filter_map(|p| p.as_ref().ok().cloned()).collect();
    let mut got = s.market.quotes(&known).await.into_iter();
    let quotes: Vec<Value> = asked
        .iter()
        .zip(parsed)
        .map(|(raw, p)| {
            match p.and_then(|_| got.next().unwrap_or_else(|| Err(MarketError::Upstream("no answer".into())))) {
                Ok(q) => json!(q),
                Err(e) => json!({ "id": raw, "error": e.to_string() }),
            }
        })
        .collect();
    Ok(Json(json!({ "quotes": quotes })))
}

#[derive(serde::Serialize)]
struct DepthAnswer {
    id: String,
    #[serde(flatten)]
    depth: Depth,
}

async fn depth(State(s): State<AppState>, Query(q): Query<IdQuery>) -> Result<Json<DepthAnswer>> {
    let id = MarketId::parse(&q.id)?;
    let depth = s.market.depth(&id, q.limit.unwrap_or(100).min(1000)).await?;
    Ok(Json(DepthAnswer { id: id.to_string(), depth }))
}

async fn extended(State(s): State<AppState>, Query(q): Query<IdQuery>) -> Result<Json<Value>> {
    Ok(Json((*s.market.extended(&MarketId::parse(&q.id)?).await?).clone()))
}

async fn news(State(s): State<AppState>, Query(q): Query<IdQuery>) -> Result<Json<Value>> {
    Ok(Json(s.market.news(&MarketId::parse(&q.id)?).await?))
}

async fn perp(State(s): State<AppState>, Query(q): Query<IdQuery>) -> Result<Json<Value>> {
    Ok(Json((*s.market.perp(&MarketId::parse(&q.id)?).await?).clone()))
}

#[derive(Deserialize)]
struct OiQuery {
    id: String,
    interval: Option<String>,
    limit: Option<usize>,
}

async fn oi(State(s): State<AppState>, Query(q): Query<OiQuery>) -> Result<Json<Value>> {
    let iv = interval(q.interval.as_deref().unwrap_or("1h"))?;
    Ok(Json((*s.market.open_interest(&MarketId::parse(&q.id)?, iv, q.limit.unwrap_or(200)).await?).clone()))
}

#[derive(Deserialize)]
struct FootprintQuery {
    id: String,
    interval: Option<String>,
    bars: Option<usize>,
    tick: Option<f64>,
}

async fn footprint(State(s): State<AppState>, Query(q): Query<FootprintQuery>) -> Result<Json<Value>> {
    let iv = interval(q.interval.as_deref().unwrap_or("5m"))?;
    Ok(Json(s.market.footprint(&MarketId::parse(&q.id)?, iv, q.bars.unwrap_or(30), q.tick).await?))
}

#[derive(Deserialize)]
struct LiqmapQuery {
    id: String,
    window: Option<String>,
}

async fn liqmap(State(s): State<AppState>, Query(q): Query<LiqmapQuery>) -> Result<Json<Value>> {
    Ok(Json((*s.market.liqmap(&MarketId::parse(&q.id)?, q.window.as_deref().unwrap_or("24h")).await?).clone()))
}

#[derive(Deserialize)]
struct GexQuery {
    currency: Option<String>,
}

async fn gex(State(s): State<AppState>, Query(q): Query<GexQuery>) -> Result<Json<Value>> {
    Ok(Json((*s.market.gex(q.currency.as_deref().unwrap_or("BTC")).await?).clone()))
}

#[derive(Deserialize)]
struct BoardQuery {
    board: Option<String>,
}

async fn heatmap(State(s): State<AppState>, Query(q): Query<BoardQuery>) -> Result<Json<Value>> {
    let board = q.board.unwrap_or_else(|| "us".into()).to_lowercase();
    Ok(Json((*s.market.heatmap(&board).await?).clone()))
}
