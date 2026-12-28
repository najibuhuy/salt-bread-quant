//! Pending orders of the paper account: limits and stops that wait for their
//! price, and the pairs that close a position. Simulated money only: nothing
//! here knows how to reach a broker.

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::api::AppState;
use crate::market::id::MarketId;
use crate::market::routes::Body;
use crate::market::{Market, MarketError, Quote};
use crate::model::now_ms;
use crate::workspace::{fault, Fault};

const MOST_PENDING: i64 = 200;
const EVERY: Duration = Duration::from_secs(4);
/// The lock every change of the ledger takes, for as long as it lasts: what
/// it checked of the cash and the position is still so when it writes.
const LEDGER_LOCK: i64 = 0x5a17_b4ead;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Order {
    id: i64,
    symbol: String,
    group: String,
    side: String,
    #[serde(rename = "type")]
    kind: String,
    qty: f64,
    price: f64,
    take_profit: Option<f64>,
    stop_loss: Option<f64>,
    /// `pending`, `filled`, `cancelled` or `rejected`.
    status: String,
    created_at: i64,
    filled_at: Option<i64>,
    fill_price: Option<f64>,
    reason: Option<String>,
    /// The order this one cancels by filling.
    oco: Option<i64>,
}

#[derive(Debug)]
pub enum OrderError {
    /// The account can't: too little cash or too small a position.
    Short(String),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for OrderError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e)
    }
}

impl From<OrderError> for Fault {
    fn from(e: OrderError) -> Self {
        match e {
            OrderError::Short(m) => fault(StatusCode::BAD_REQUEST, m),
            OrderError::Db(e) => fault(StatusCode::INTERNAL_SERVER_ERROR, format!("db: {e}")),
        }
    }
}

pub async fn ensure_schema(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS paper_orders (
            id          BIGSERIAL PRIMARY KEY,
            symbol      TEXT NOT NULL,
            grp         TEXT NOT NULL,
            side        TEXT NOT NULL,
            type        TEXT NOT NULL,
            qty         DOUBLE PRECISION NOT NULL,
            price       DOUBLE PRECISION NOT NULL,
            take_profit DOUBLE PRECISION,
            stop_loss   DOUBLE PRECISION,
            status      TEXT NOT NULL DEFAULT 'pending',
            created_at  BIGINT NOT NULL,
            filled_at   BIGINT,
            fill_price  DOUBLE PRECISION,
            reason      TEXT,
            oco         BIGINT
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_paper_orders_status ON paper_orders (status)").execute(pool).await?;
    Ok(())
}

fn order_of(r: &PgRow) -> Result<Order, sqlx::Error> {
    Ok(Order {
        id: r.try_get("id")?,
        symbol: r.try_get("symbol")?,
        group: r.try_get("grp")?,
        side: r.try_get("side")?,
        kind: r.try_get("type")?,
        qty: r.try_get("qty")?,
        price: r.try_get("price")?,
        take_profit: r.try_get("take_profit")?,
        stop_loss: r.try_get("stop_loss")?,
        status: r.try_get("status")?,
        created_at: r.try_get("created_at")?,
        filled_at: r.try_get("filled_at")?,
        fill_price: r.try_get("fill_price")?,
        reason: r.try_get("reason")?,
        oco: r.try_get("oco")?,
    })
}

type Tx = Transaction<'static, Postgres>;

/// Begins a change of the ledger, alone until it ends.
async fn begin(pool: &PgPool) -> Result<Tx, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(LEDGER_LOCK).execute(&mut *tx).await?;
    Ok(tx)
}

async fn cash(tx: &mut Tx) -> Result<f64, sqlx::Error> {
    sqlx::query("SELECT COALESCE(SUM(amount), 0)::DOUBLE PRECISION AS cash FROM trade_ledger")
        .fetch_one(&mut **tx)
        .await?
        .try_get("cash")
}

/// What is held of `symbol`, and under which group it was bought: a sell
/// sent under another still closes it.
async fn held(tx: &mut Tx, symbol: &str, group: &str) -> Result<(f64, String), sqlx::Error> {
    let rows = sqlx::query(
        "SELECT COALESCE(grp, '') AS grp,
                SUM(CASE WHEN kind='buy' THEN qty WHEN kind='sell' THEN -qty ELSE 0 END)::DOUBLE PRECISION AS qty
         FROM trade_ledger WHERE symbol = $1 GROUP BY grp ORDER BY qty DESC",
    )
    .bind(symbol)
    .fetch_all(&mut **tx)
    .await?;
    let mut all: Vec<(f64, String)> = Vec::new();
    for r in &rows {
        all.push((r.try_get("qty")?, r.try_get("grp")?));
    }
    let same = all.iter().find(|(q, g)| g == group && *q > 1e-9).cloned();
    Ok(same.or_else(|| all.into_iter().find(|(q, _)| *q > 1e-9)).unwrap_or((0.0, group.to_string())))
}

/// Checks that the account can and writes the fill, all in `tx`.
async fn fill(tx: &mut Tx, symbol: &str, group: &str, side: &str, qty: f64, price: f64) -> Result<i64, OrderError> {
    let total = qty * price;
    let mut group = group.to_string();
    if side == "buy" {
        let cash = cash(tx).await?;
        if cash + 1e-9 < total {
            return Err(OrderError::Short(format!("insufficient cash: have {cash:.2}, need {total:.2}")));
        }
    } else {
        let (have, under) = held(tx, symbol, &group).await?;
        if have + 1e-9 < qty {
            return Err(OrderError::Short(format!("insufficient position: hold {have}, selling {qty}")));
        }
        group = under;
    }
    let r = sqlx::query(
        "INSERT INTO trade_ledger (kind, amount, symbol, grp, qty, price, ts)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(side)
    .bind(if side == "buy" { -total } else { total })
    .bind(symbol)
    .bind(group)
    .bind(qty)
    .bind(price)
    .bind(now_ms())
    .fetch_one(&mut **tx)
    .await?;
    Ok(r.try_get("id")?)
}

struct New<'a> {
    symbol: &'a str,
    group: &'a str,
    side: &'a str,
    kind: &'a str,
    qty: f64,
    price: f64,
    take_profit: Option<f64>,
    stop_loss: Option<f64>,
    reason: Option<String>,
}

async fn insert(tx: &mut Tx, o: New<'_>) -> Result<Order, sqlx::Error> {
    let r = sqlx::query(
        "INSERT INTO paper_orders (symbol, grp, side, type, qty, price, take_profit, stop_loss, created_at, reason)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING *",
    )
    .bind(o.symbol)
    .bind(o.group)
    .bind(o.side)
    .bind(o.kind)
    .bind(o.qty)
    .bind(o.price)
    .bind(o.take_profit)
    .bind(o.stop_loss)
    .bind(now_ms())
    .bind(o.reason)
    .fetch_one(&mut **tx)
    .await?;
    order_of(&r)
}

/// The sells that close what a buy opened: at a gain, at a loss, and with
/// both, whichever comes first cancelling the other.
async fn closing(
    tx: &mut Tx,
    symbol: &str,
    group: &str,
    qty: f64,
    take_profit: Option<f64>,
    stop_loss: Option<f64>,
) -> Result<Vec<i64>, sqlx::Error> {
    let mut made = Vec::new();
    for (kind, price, reason) in [("limit", take_profit, "take profit"), ("stop", stop_loss, "stop loss")] {
        let Some(price) = price else { continue };
        let o = New { symbol, group, side: "sell", kind, qty, price, take_profit: None, stop_loss: None, reason: Some(reason.into()) };
        made.push(insert(tx, o).await?.id);
    }
    if let [a, b] = made[..] {
        for (id, other) in [(a, b), (b, a)] {
            sqlx::query("UPDATE paper_orders SET oco = $2 WHERE id = $1").bind(id).bind(other).execute(&mut **tx).await?;
        }
    }
    Ok(made)
}

/// A market order at `price`, with the orders that close it.
pub async fn market_order(
    pool: &PgPool,
    symbol: &str,
    group: &str,
    side: &str,
    qty: f64,
    price: f64,
    exits: (Option<f64>, Option<f64>),
) -> Result<(i64, Vec<i64>), OrderError> {
    let mut tx = begin(pool).await?;
    let id = fill(&mut tx, symbol, group, side, qty, price).await?;
    let made = closing(&mut tx, symbol, group, qty, exits.0, exits.1).await?;
    tx.commit().await?;
    Ok((id, made))
}

/// Whether the market's price is where an order waits for it: a limit's or
/// better, a stop's or past it.
fn reached(side: &str, kind: &str, wanted: f64, price: f64) -> bool {
    match (side, kind) {
        ("buy", "limit") | ("sell", "stop") => price <= wanted,
        ("sell", "limit") | ("buy", "stop") => price >= wanted,
        _ => false,
    }
}

/// Fills a pending order at `price`, or rejects it when the account can't.
/// None when it isn't pending any more.
async fn fill_pending(pool: &PgPool, id: i64, price: f64) -> Result<Option<Order>, OrderError> {
    let mut tx = begin(pool).await?;
    let row = sqlx::query("SELECT * FROM paper_orders WHERE id = $1 AND status = 'pending' FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(o) = row.map(|r| order_of(&r)).transpose()? else { return Ok(None) };
    let (status, reason) = match fill(&mut tx, &o.symbol, &o.group, &o.side, o.qty, price).await {
        Ok(_) => ("filled", o.reason.clone()),
        Err(OrderError::Short(m)) => ("rejected", Some(m)),
        Err(e) => return Err(e),
    };
    let filled = status == "filled";
    let row = sqlx::query(
        "UPDATE paper_orders SET status = $2, reason = $3, filled_at = $4, fill_price = $5 WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(status)
    .bind(reason)
    .bind(filled.then(now_ms))
    .bind(filled.then_some(price))
    .fetch_one(&mut *tx)
    .await?;
    if filled {
        if let Some(other) = o.oco {
            sqlx::query("UPDATE paper_orders SET status = 'cancelled', reason = $2 WHERE id = $1 AND status = 'pending'")
                .bind(other)
                .bind(format!("order {id} filled first"))
                .execute(&mut *tx)
                .await?;
        }
        if o.side == "buy" {
            // A gap can fill past an exit: that one would fill at once, which
            // is what it asked for.
            closing(&mut tx, &o.symbol, &o.group, o.qty, o.take_profit, o.stop_loss).await?;
        }
    }
    tx.commit().await?;
    Ok(Some(order_of(&row)?))
}

/// Cancels a pending order; its pair, if any, goes on alone.
async fn cancel(pool: &PgPool, id: i64) -> Result<Option<Order>, sqlx::Error> {
    let mut tx = begin(pool).await?;
    let row = sqlx::query("UPDATE paper_orders SET status = 'cancelled', oco = NULL WHERE id = $1 AND status = 'pending' RETURNING *")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    sqlx::query("UPDATE paper_orders SET oco = NULL WHERE oco = $1 AND status = 'pending'").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    row.map(|r| order_of(&r)).transpose()
}

async fn pending(pool: &PgPool) -> Result<Vec<Order>, sqlx::Error> {
    sqlx::query("SELECT * FROM paper_orders WHERE status = 'pending' ORDER BY id").fetch_all(pool).await?.iter().map(order_of).collect()
}

/// The quote of a symbol of the paper account and the pinned rows, in the
/// fields `/api/quote` always had: of the market the chart shows, so both have
/// one price. Yahoo stands in where there is no such market or its exchange
/// doesn't answer, but never while the prices are simulated.
pub async fn quote_of(market: &Market, http: &reqwest::Client, symbol: &str, group: &str) -> anyhow::Result<Value> {
    let quote = match MarketId::of_account(symbol, group) {
        Ok(id) => market.quote(&id).await,
        Err(e) => Err(e),
    };
    match quote {
        Ok(q) => Ok(old_quote(symbol, &q)),
        // An id of a market is no name of Yahoo's.
        Err(e) if market.mock || symbol.contains(':') => Err(e.into()),
        Err(e) => {
            tracing::debug!("quote: {symbol} in {group:?}: {e}; asking Yahoo");
            crate::history::fetch_quote(http, symbol, group).await
        }
    }
}

fn old_quote(symbol: &str, q: &Quote) -> Value {
    json!({
        "symbol": symbol,
        "price": q.price,
        "prev_close": q.prev_close,
        "change_pct": q.change_pct.unwrap_or(0.0),
        "high": q.high,
        "low": q.low,
        "currency": Some(&q.currency).filter(|c| !c.is_empty()),
        "delayed": q.delay_secs > 0,
    })
}

/// The price of a symbol of the paper account.
pub async fn price_of(state: &AppState, symbol: &str, group: &str) -> anyhow::Result<f64> {
    let price = quote_of(&state.market, &state.http, symbol, group).await?["price"].as_f64().unwrap_or(0.0);
    anyhow::ensure!(price > 0.0, "no live price for symbol");
    Ok(price)
}

/// Fills the orders whose price has come, for as long as the server runs.
pub async fn fill_loop(state: AppState) {
    let Some(pool) = state.db.pool() else { return };
    loop {
        tokio::time::sleep(EVERY).await;
        let waiting = match pending(pool).await {
            Ok(w) if !w.is_empty() => w,
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!("orders: {e}");
                continue;
            }
        };
        let mut wanted: Vec<(String, String)> = waiting.iter().map(|o| (o.symbol.clone(), o.group.clone())).collect();
        wanted.sort();
        wanted.dedup();
        let prices: HashMap<(String, String), f64> = stream::iter(wanted)
            .map(|(symbol, group)| {
                let state = &state;
                async move {
                    match price_of(state, &symbol, &group).await {
                        Ok(p) => Some(((symbol, group), p)),
                        Err(e) => {
                            tracing::debug!("orders: {symbol}: {e:#}");
                            None
                        }
                    }
                }
            })
            .buffer_unordered(4)
            .filter_map(|x| async { x })
            .collect()
            .await;
        for o in waiting {
            let Some(price) = prices.get(&(o.symbol.clone(), o.group.clone())) else { continue };
            if !reached(&o.side, &o.kind, o.price, *price) {
                continue;
            }
            match fill_pending(pool, o.id, *price).await {
                Ok(Some(o)) => tracing::info!("order {} {}: {} {} {} at {price}", o.id, o.status, o.side, o.qty, o.symbol),
                Ok(None) => {} // cancelled, or its pair filled, a moment ago
                Err(e) => tracing::warn!("order {}: {e:?}", o.id),
            }
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new().route("/api/trade/orders", get(list).post(place)).route("/api/trade/orders/{id}", delete(remove))
}

fn pool(s: &AppState) -> Result<&PgPool, Fault> {
    s.db.pool().ok_or_else(|| {
        fault(StatusCode::SERVICE_UNAVAILABLE, "persistence disabled — set DATABASE_URL to enable trading")
    })
}

/// Checks the exits of a buy at `price`.
pub fn check_exits(side: &str, price: f64, take_profit: Option<f64>, stop_loss: Option<f64>) -> Result<(), String> {
    if take_profit.is_none() && stop_loss.is_none() {
        return Ok(());
    }
    if side != "buy" {
        return Err("take_profit and stop_loss go with a buy".into());
    }
    if take_profit.is_some_and(|t| !t.is_finite() || t <= price) {
        return Err(format!("take_profit must be above {price}"));
    }
    if stop_loss.is_some_and(|s| !s.is_finite() || s <= 0.0 || s >= price) {
        return Err(format!("stop_loss must be below {price}"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct NewOrder {
    symbol: String,
    #[serde(default)]
    group: String,
    side: String,
    #[serde(rename = "type")]
    kind: String,
    qty: f64,
    price: f64,
    take_profit: Option<f64>,
    stop_loss: Option<f64>,
}

async fn place(State(s): State<AppState>, body: Result<Body<NewOrder>, MarketError>) -> Result<Json<Order>, Fault> {
    let bad = |m: &str| fault(StatusCode::BAD_REQUEST, m);
    let Body(b) = body.map_err(|e| fault(StatusCode::BAD_REQUEST, e))?;
    let pool = pool(&s)?;
    let (side, kind) = (b.side.to_lowercase(), b.kind.to_lowercase());
    if side != "buy" && side != "sell" {
        return Err(bad("side must be buy or sell"));
    }
    if kind != "limit" && kind != "stop" {
        return Err(bad("type must be limit or stop"));
    }
    if !b.qty.is_finite() || b.qty <= 0.0 {
        return Err(bad("qty must be > 0"));
    }
    if !b.price.is_finite() || b.price <= 0.0 {
        return Err(bad("price must be > 0"));
    }
    check_exits(&side, b.price, b.take_profit, b.stop_loss).map_err(|m| bad(&m))?;
    let symbol = b.symbol.trim().to_uppercase();
    if symbol.is_empty() || symbol.len() > 64 || b.group.len() > 32 {
        return Err(bad("symbol is missing or too long"));
    }
    // Kept as sent: the position it sells is under the name it was bought by.
    if symbol.contains(':') {
        MarketId::parse(&symbol).map_err(|e| bad(&e.to_string()))?;
    }
    // An order for what has no price would wait for ever.
    price_of(&s, &symbol, &b.group).await.map_err(|e| fault(StatusCode::BAD_GATEWAY, format!("quote: {e}")))?;

    let db = |e: sqlx::Error| Fault::from(OrderError::Db(e));
    let mut tx = begin(pool).await.map_err(db)?;
    // Told now rather than when it can't fill. It is checked again then: the
    // cash is not set aside.
    if side == "buy" {
        let (have, need) = (cash(&mut tx).await.map_err(db)?, b.qty * b.price);
        if have + 1e-9 < need {
            return Err(bad(&format!("insufficient cash: have {have:.2}, need {need:.2}")));
        }
    } else {
        let have = held(&mut tx, &symbol, &b.group).await.map_err(db)?.0;
        if have + 1e-9 < b.qty {
            return Err(bad(&format!("insufficient position: hold {have}, selling {}", b.qty)));
        }
    }
    let n: i64 = sqlx::query("SELECT COUNT(*) AS n FROM paper_orders WHERE status = 'pending'")
        .fetch_one(&mut *tx)
        .await
        .and_then(|r| r.try_get("n"))
        .map_err(db)?;
    if n >= MOST_PENDING {
        return Err(bad(&format!("there can be {MOST_PENDING} pending orders at most")));
    }
    let new = New {
        symbol: &symbol,
        group: &b.group,
        side: &side,
        kind: &kind,
        qty: b.qty,
        price: b.price,
        take_profit: b.take_profit,
        stop_loss: b.stop_loss,
        reason: None,
    };
    let order = insert(&mut tx, new).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(Json(order))
}

/// Pending orders first, then the last ones that ended.
async fn list(State(s): State<AppState>) -> Result<Json<Value>, Fault> {
    let Some(pool) = s.db.pool() else { return Ok(Json(json!({ "enabled": false, "items": [] }))) };
    let rows = sqlx::query("SELECT * FROM paper_orders ORDER BY (status = 'pending') DESC, id DESC LIMIT 300")
        .fetch_all(pool)
        .await
        .map_err(OrderError::Db)?;
    let items = rows.iter().map(order_of).collect::<Result<Vec<_>, _>>().map_err(OrderError::Db)?;
    Ok(Json(json!({ "enabled": true, "items": items })))
}

async fn remove(State(s): State<AppState>, Path(id): Path<i64>) -> Result<Json<Value>, Fault> {
    let pool = pool(&s)?;
    if cancel(pool, id).await.map_err(OrderError::Db)?.is_some() {
        return Ok(Json(json!({ "id": id, "status": "cancelled" })));
    }
    let was: Option<String> = sqlx::query("SELECT status FROM paper_orders WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .and_then(|r| r.map(|r| r.try_get("status")).transpose())
        .map_err(OrderError::Db)?;
    Err(match was {
        Some(status) => fault(StatusCode::CONFLICT, format!("order {id} is {status} already")),
        None => fault(StatusCode::NOT_FOUND, format!("no order {id}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_keeps_its_old_fields() {
        let mut q = Quote {
            id: "BINANCE:BTCUSDT".into(),
            price: 110.0,
            prev_close: Some(100.0),
            change: Some(10.0),
            change_pct: Some(10.0),
            high: Some(112.0),
            low: None,
            volume: Some(5.0),
            currency: "USDT".into(),
            ts: 1,
            delay_secs: 0,
        };
        assert_eq!(
            old_quote("BTCUSDT", &q),
            json!({
                "symbol": "BTCUSDT", "price": 110.0, "prev_close": 100.0, "change_pct": 10.0,
                "high": 112.0, "low": null, "currency": "USDT", "delayed": false,
            })
        );
        (q.delay_secs, q.prev_close, q.change_pct, q.currency) = (600, None, None, String::new());
        let old = old_quote("BBCA.JK", &q);
        assert_eq!((&old["delayed"], &old["change_pct"], &old["currency"]), (&json!(true), &json!(0.0), &Value::Null));
    }

    #[tokio::test]
    async fn offline_an_order_has_the_price_of_the_chart() {
        let market = Market::new(true).unwrap();
        // Nothing listens there: a question to Yahoo would fail as one.
        let http = reqwest::Client::builder().proxy(reqwest::Proxy::all("http://127.0.0.1:9").unwrap()).build().unwrap();
        for (symbol, group, id) in [
            ("BTCUSDT", "crypto", "BINANCE:BTCUSDT"),
            ("BBCA.JK", "idx", "IDX:BBCA"),
            ("XAUUSD", "commodity", "CMD:XAUUSD"),
            ("USD/IDR", "forex", "FX:USDIDR"),
            ("AAPL", "us", "US:AAPL"),
        ] {
            let old = quote_of(&market, &http, symbol, group).await.unwrap();
            let shown = market.quote(&MarketId::parse(id).unwrap()).await.unwrap();
            let price = old["price"].as_f64().unwrap();
            assert!((price / shown.price - 1.0).abs() < 0.01, "{symbol}: {price} for {}", shown.price);
            assert_eq!(old["symbol"], symbol);
        }
        let none = quote_of(&market, &http, "RICE", "commodity").await.unwrap_err();
        assert!(none.to_string().contains("no market"), "{none}");
    }

    #[test]
    fn orders_wait_for_their_price() {
        for (side, kind, at, over, under) in [
            ("buy", "limit", true, false, true),
            ("sell", "limit", true, true, false),
            ("buy", "stop", true, true, false),
            ("sell", "stop", true, false, true),
        ] {
            assert_eq!(reached(side, kind, 100.0, 100.0), at, "{side} {kind}");
            assert_eq!(reached(side, kind, 100.0, 101.0), over, "{side} {kind}");
            assert_eq!(reached(side, kind, 100.0, 99.0), under, "{side} {kind}");
        }
    }

    #[test]
    fn exits_are_on_their_side() {
        assert!(check_exits("buy", 100.0, Some(110.0), Some(90.0)).is_ok());
        assert!(check_exits("sell", 100.0, None, None).is_ok());
        for (side, tp, sl) in [
            ("buy", Some(100.0), None),
            ("buy", None, Some(100.0)),
            ("buy", None, Some(-1.0)),
            ("buy", Some(f64::NAN), None),
            ("sell", Some(110.0), None),
        ] {
            assert!(check_exits(side, 100.0, tp, sl).is_err(), "{side} {tp:?} {sl:?}");
        }
    }

    /// The account of a database made for it: `TEST_DATABASE_URL` names one
    /// whose tables may be emptied. Without it these tests pass untried.
    async fn account() -> Option<PgPool> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(20).connect(&url).await.expect("test database");
        crate::db::ensure_schema(&pool).await.unwrap();
        ensure_schema(&pool).await.unwrap();
        Some(pool)
    }

    async fn sum(pool: &PgPool, sql: &'static str) -> f64 {
        sqlx::query(sql).fetch_one(pool).await.unwrap().try_get::<Option<f64>, _>(0).unwrap().unwrap_or(0.0)
    }

    /// One test, as they share the account's tables.
    #[tokio::test]
    async fn the_account_with_a_database() {
        let Some(pool) = account().await else { return };
        sqlx::query("TRUNCATE trade_ledger, paper_orders RESTART IDENTITY").execute(&pool).await.unwrap();
        let cash_now = "SELECT SUM(amount)::DOUBLE PRECISION FROM trade_ledger";
        let qty_now = "SELECT SUM(CASE WHEN kind='buy' THEN qty WHEN kind='sell' THEN -qty ELSE 0 END)::DOUBLE PRECISION FROM trade_ledger";
        sqlx::query("INSERT INTO trade_ledger (kind, amount, ts) VALUES ('deposit', 1000, 1)").execute(&pool).await.unwrap();

        // Twenty buys at once of which the cash is enough for three.
        let buys = (0..20).map(|_| market_order(&pool, "X", "g", "buy", 3.0, 100.0, (None, None)));
        let done = futures_util::future::join_all(buys).await.into_iter().filter(Result::is_ok).count();
        assert_eq!((done, sum(&pool, cash_now).await), (3, 100.0));
        // Twenty sells at once of which the position is enough for four.
        let sells = (0..20).map(|_| market_order(&pool, "X", "g", "sell", 2.0, 100.0, (None, None)));
        let done = futures_util::future::join_all(sells).await.into_iter().filter(Result::is_ok).count();
        assert_eq!((done, sum(&pool, qty_now).await), (4, 1.0));

        // A buy with both exits: one fills, once, and the other is cancelled.
        let mut tx = begin(&pool).await.unwrap();
        let new = New { symbol: "Y", group: "g", side: "buy", kind: "limit", qty: 2.0, price: 100.0, take_profit: Some(120.0), stop_loss: Some(90.0), reason: None };
        let buy = insert(&mut tx, new).await.unwrap();
        tx.commit().await.unwrap();
        let filled = futures_util::future::join_all((0..8).map(|_| fill_pending(&pool, buy.id, 99.0))).await;
        assert_eq!(filled.iter().filter(|r| matches!(r, Ok(Some(o)) if o.status == "filled")).count(), 1);
        let pair = pending(&pool).await.unwrap();
        assert_eq!(pair.len(), 2);
        assert_eq!((pair[0].kind.as_str(), pair[0].price, pair[1].kind.as_str(), pair[1].price), ("limit", 120.0, "stop", 90.0));
        assert_eq!((pair[0].oco, pair[1].oco), (Some(pair[1].id), Some(pair[0].id)));
        let both = futures_util::future::join_all(pair.iter().map(|o| fill_pending(&pool, o.id, 120.0))).await;
        assert_eq!(both.iter().filter(|r| matches!(r, Ok(Some(o)) if o.status == "filled")).count(), 1);
        assert!(pending(&pool).await.unwrap().is_empty());
        assert_eq!(sum(&pool, qty_now).await, 1.0, "Y is closed, one X is left");

        // What the account can't do any more is rejected and says why; its
        // pair goes on.
        let mut tx = begin(&pool).await.unwrap();
        let ids = closing(&mut tx, "X", "other group", 5.0, Some(1.0), Some(0.5)).await.unwrap();
        tx.commit().await.unwrap();
        let o = fill_pending(&pool, ids[0], 2.0).await.unwrap().unwrap();
        assert_eq!((o.status.as_str(), o.fill_price), ("rejected", None));
        assert!(o.reason.unwrap().contains("insufficient position"));
        // Cancelling: once, and the pair is no pair any more.
        assert!(cancel(&pool, ids[1]).await.unwrap().is_some());
        assert!(cancel(&pool, ids[1]).await.unwrap().is_none());
        assert!(fill_pending(&pool, ids[1], 0.1).await.unwrap().is_none());
        // A sell under another group still closes the position.
        market_order(&pool, "X", "elsewhere", "sell", 1.0, 100.0, (None, None)).await.unwrap();
        assert_eq!(sum(&pool, qty_now).await, 0.0);
    }
}
