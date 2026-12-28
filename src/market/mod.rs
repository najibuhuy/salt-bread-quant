//! The chart workspace's market data: one id (`EXCHANGE:CODE`) and one shape
//! for bars, quotes, depth and trades, whoever serves them. See
//! `docs/market-api.md` for the API.

pub mod bars;
mod binance;
mod bitget;
mod book;
mod bybit;
mod cache;
pub mod footprint;
mod gate;
pub mod gex;
pub mod heatmap;
pub mod id;
pub mod info;
pub mod interval;
mod liqmap;
mod liqs;
#[cfg(test)]
mod live;
mod mexc;
mod mock;
mod mux;
mod news;
mod okx;
pub mod proxy;
pub mod quotes;
pub mod routes;
pub mod search;
pub mod session;
pub mod stream;
mod upstream;
pub mod ws;
mod yahoo;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::ser::SerializeTuple;
use serde::{Serialize, Serializer};
use serde_json::{json, Value};

use cache::Cache;
use id::{Crypto, MarketId};
use interval::Interval;
use session::Session;
use upstream::{Reply, Upstream};

/// One bar; as JSON the array `[t, o, h, l, c, v]`, `t` its open in Unix ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub t: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
    pub v: f64,
}

impl Bar {
    /// Takes in a later bar of the same group.
    pub fn absorb(&mut self, b: &Bar) {
        self.h = self.h.max(b.h);
        self.l = self.l.min(b.l);
        self.c = b.c;
        self.v += b.v;
    }

    fn sound(&self) -> bool {
        self.t > 0
            && [self.o, self.h, self.l, self.c].iter().all(|p| p.is_finite() && *p != 0.0)
            && self.v.is_finite()
    }
}

impl Serialize for Bar {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut a = s.serialize_tuple(6)?;
        a.serialize_element(&self.t)?;
        for p in [self.o, self.h, self.l, self.c] {
            a.serialize_element(&p)?;
        }
        a.serialize_element(&tidy_sum(self.v))?;
        a.end()
    }
}

/// Drops the dust a sum of decimals leaves (`0.30000000000000004`).
pub fn tidy_sum(x: f64) -> f64 {
    if x.abs() < 1e7 {
        (x * 1e8).round() / 1e8
    } else {
        x
    }
}

/// Why a market question has no answer, and with which status to say so.
#[derive(Clone, Debug)]
pub enum MarketError {
    /// The question is malformed.
    Bad(String),
    /// No such market.
    Missing(String),
    /// The market exists, its exchange doesn't offer this.
    Unsupported(String),
    /// The exchange told us to slow down.
    Resting { message: String, until: Instant },
    Upstream(String),
    Timeout(String),
}

impl MarketError {
    /// Asking again won't help.
    pub fn permanent(&self) -> bool {
        matches!(self, Self::Bad(_) | Self::Missing(_) | Self::Unsupported(_))
    }
}

impl std::fmt::Display for MarketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Bad(m) | Self::Missing(m) | Self::Unsupported(m) | Self::Upstream(m) | Self::Timeout(m) => m,
            Self::Resting { message, .. } => message,
        })
    }
}

impl std::error::Error for MarketError {}

impl IntoResponse for MarketError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Bad(_) => StatusCode::BAD_REQUEST,
            Self::Missing(_) => StatusCode::NOT_FOUND,
            Self::Unsupported(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Resting { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
            Self::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        };
        let mut res = (status, Json(json!({ "error": self.to_string() }))).into_response();
        if let Self::Resting { until, .. } = &self {
            let secs = until.saturating_duration_since(Instant::now()).as_secs() + 1;
            res.headers_mut().insert(header::RETRY_AFTER, secs.into());
        }
        res
    }
}

pub type Result<T, E = MarketError> = std::result::Result<T, E>;

/// Base bars before some moment.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub bars: Vec<Bar>,
    /// Where the page before this one ends; none once history has.
    pub next: Option<i64>,
}

impl Page {
    /// A page of the newest `asked` bars: a short one is the first of all.
    fn counted(bars: Vec<Bar>, asked: usize) -> Self {
        let next = bars.first().filter(|_| bars.len() >= asked).map(|b| b.t);
        Self { bars, next }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Quote {
    pub id: String,
    pub price: f64,
    /// The close before the day; for crypto the price 24 hours ago.
    pub prev_close: Option<f64>,
    pub change: Option<f64>,
    pub change_pct: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub volume: Option<f64>,
    pub currency: String,
    pub ts: i64,
    pub delay_secs: u32,
}

impl Quote {
    fn new(id: &MarketId, price: f64, prev_close: Option<f64>, currency: &str, ts: i64) -> Self {
        let mut q = Self {
            id: id.to_string(),
            price,
            prev_close,
            change: None,
            change_pct: None,
            high: None,
            low: None,
            volume: None,
            currency: currency.to_string(),
            ts,
            delay_secs: 0,
        };
        q.compare();
        q
    }

    /// Works the change out from the price and the close before.
    fn compare(&mut self) {
        self.prev_close = self.prev_close.filter(|p| *p > 0.0);
        self.change = self.prev_close.map(|p| tidy_sum(self.price - p));
        self.change_pct = self.prev_close.map(|p| (self.price / p - 1.0) * 100.0);
    }
}

/// Price and quantity.
pub type Level = [f64; 2];

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Depth {
    pub ts: i64,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trade {
    pub t: i64,
    pub price: f64,
    pub qty: f64,
    /// The buyer took.
    pub buy: bool,
    /// Rises with every trade: the exchange's number, else the time.
    pub key: i64,
}

impl Serialize for Trade {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut a = s.serialize_tuple(4)?;
        a.serialize_element(&self.t)?;
        a.serialize_element(&self.price)?;
        a.serialize_element(&self.qty)?;
        a.serialize_element(&if self.buy { 1 } else { -1 })?;
        a.end()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Perp {
    pub id: String,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub funding_rate: Option<f64>,
    pub next_funding: Option<i64>,
    /// In the base coin.
    pub open_interest: Option<f64>,
    /// In the quote coin.
    pub open_interest_value: Option<f64>,
}

/// Open interest over time: `[t, in coins, in the quote coin]`.
pub type OiPoint = (i64, Option<f64>, Option<f64>);

/// A crypto market as its exchange lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub code: String,
    /// What the exchange calls it (`BTC-USDT-SWAP`).
    pub native: String,
    pub base: String,
    pub quote: String,
    pub tick: f64,
    /// Coins in one contract; 1 where sizes are in coins already.
    pub size: f64,
}

/// An exchange's list, by code.
pub type Listings = Arc<HashMap<String, Listing>>;

/// Everything the market routes, streams, alerts and paper orders ask.
pub struct Market {
    up: Upstream,
    pub mock: bool,
    lists: Cache<Listings>,
    pages: Cache<Arc<Page>>,
    bars: Cache<Arc<bars::BarsPage>>,
    values: Cache<Arc<Value>>,
    quotes: Cache<Arc<HashMap<MarketId, Result<Quote>>>>,
    tapes: footprint::Tapes,
    /// Why an exchange's WebSocket isn't up, where a proxy is on the way.
    stuck: dashmap::DashMap<&'static str, String>,
}

impl Market {
    #[cfg(test)]
    pub fn new(mock: bool) -> anyhow::Result<Arc<Self>> {
        Self::through(None, mock)
    }

    /// Reaches every upstream through `proxy`, where there is one.
    pub fn through(proxy: Option<proxy::Proxy>, mock: bool) -> anyhow::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            up: Upstream::new(proxy)?,
            mock,
            lists: Cache::new(32),
            pages: Cache::new(400),
            bars: Cache::new(200),
            values: Cache::new(400),
            quotes: Cache::new(400),
            tapes: footprint::Tapes::default(),
            stuck: Default::default(),
        }))
    }

    /// Asks an exchange, cooling down when its answer says to.
    async fn ask(&self, host: &'static str, path: &str, query: &[(&str, String)]) -> Result<Reply> {
        self.up.get(host, path, query).await
    }

    /// Every market a crypto exchange lists, asked for once an hour.
    pub async fn listings(&self, ex: Crypto, perp: bool) -> Result<Listings> {
        let key = format!("{}|{perp}", ex.prefix());
        self.lists
            .get(&key, Duration::from_secs(3600), || async {
                let all = match ex {
                    _ if self.mock => mock::listings(perp),
                    Crypto::Binance => binance::listings(self, perp).await?,
                    Crypto::Bybit => bybit::listings(self, perp).await?,
                    Crypto::Okx => okx::listings(self, perp).await?,
                    Crypto::Gate => gate::listings(self, perp).await?,
                    Crypto::Mexc => mexc::listings(self).await?,
                    Crypto::Bitget => bitget::listings(self, perp).await?,
                };
                // Some have names no id can hold, as Binance's in Chinese.
                let all: Vec<Listing> = all.into_iter().filter(|l| l.code.bytes().all(|b| b.is_ascii_alphanumeric())).collect();
                if all.is_empty() {
                    return Err(MarketError::Upstream(format!("{} sent no markets", ex.prefix())));
                }
                Ok(Arc::new(all.into_iter().map(|l| (l.code.clone(), l)).collect::<HashMap<_, _>>()))
            })
            .await
    }

    /// The listing of one crypto market.
    async fn listing(&self, id: &MarketId) -> Result<Listing> {
        let ex = id.crypto().ok_or_else(|| MarketError::Unsupported(format!("{id} is not a crypto market")))?;
        if self.mock {
            return Ok(mock::listing(id));
        }
        let list = self.listings(ex, id.perp).await?;
        list.get(&id.code).cloned().ok_or_else(|| missing(id))
    }

    /// The bars of `id` before `end`, in a size its source has.
    async fn page(&self, id: &MarketId, base: Interval, session: Session, end: i64, n: usize) -> Result<Page> {
        let mut page = match id.crypto() {
            _ if self.mock => return Ok(mock::page(id, base, session, end, n)),
            Some(Crypto::Binance) => binance::page(self, id, base, end, n).await?,
            Some(Crypto::Bybit) => bybit::page(self, id, base, end, n).await?,
            Some(Crypto::Okx) => okx::page(self, id, base, end, n).await?,
            Some(Crypto::Gate) => gate::page(self, id, base, end, n).await?,
            Some(Crypto::Mexc) => mexc::page(self, id, base, end, n).await?,
            Some(Crypto::Bitget) => bitget::page(self, id, base, end, n).await?,
            None => yahoo::page(self, id, base, session, end, n).await?,
        };
        page.bars.retain(Bar::sound);
        Ok(page)
    }

    /// The order book, best first.
    pub async fn depth(&self, id: &MarketId, limit: usize) -> Result<Depth> {
        let limit = limit.clamp(1, 5000);
        let mut d = match id.crypto() {
            None => return Err(MarketError::Unsupported(format!("there is no order book for {id}"))),
            _ if self.mock => mock::depth(id, limit),
            Some(Crypto::Binance) => binance::depth(self, id, limit).await?,
            Some(Crypto::Bybit) => bybit::depth(self, id, limit).await?,
            Some(Crypto::Okx) => okx::depth(self, id, limit).await?,
            Some(Crypto::Gate) => gate::depth(self, id, limit).await?,
            Some(Crypto::Mexc) => mexc::depth(self, id, limit).await?,
            Some(Crypto::Bitget) => bitget::depth(self, id, limit).await?,
        };
        d.bids.truncate(limit);
        d.asks.truncate(limit);
        Ok(d)
    }

    /// The newest trades, oldest first.
    async fn trades(&self, id: &MarketId) -> Result<Vec<Trade>> {
        let mut trades = match id.crypto() {
            None => return Err(MarketError::Unsupported(format!("there are no single trades for {id}"))),
            _ if self.mock => mock::trades(id, crate::model::now_ms()),
            Some(Crypto::Binance) => binance::trades(self, id).await?,
            Some(Crypto::Bybit) => bybit::trades(self, id).await?,
            Some(Crypto::Okx) => okx::trades(self, id, None).await?,
            Some(Crypto::Gate) => gate::trades(self, id, None).await?,
            Some(Crypto::Mexc) => mexc::trades(self, id).await?,
            Some(Crypto::Bitget) => bitget::trades(self, id, None).await?,
        };
        trades.sort_by_key(|t| (t.t, t.key));
        Ok(trades)
    }

    /// A stock's price before the open or after the close.
    pub async fn extended(&self, id: &MarketId) -> Result<Arc<Value>> {
        let answer = |e: Option<(&str, f64, f64, i64)>| match e {
            Some((session, price, close, ts)) => json!({
                "id": id.to_string(), "session": session, "price": price, "change": tidy_sum(price - close),
                "change_pct": (price / close - 1.0) * 100.0, "ts": ts,
            }),
            None => json!({ "id": id.to_string(), "session": null, "price": null, "change": null, "change_pct": null, "ts": null }),
        };
        if !id.has_extended_hours() {
            return Ok(Arc::new(answer(None)));
        }
        self.values
            .get(&format!("extended|{id}"), Duration::from_secs(if self.mock { 1 } else { 30 }), || async {
                Ok(Arc::new(answer(match self.mock {
                    true => mock::extended(id, crate::model::now_ms()),
                    false => yahoo::extended(self, id).await?,
                })))
            })
            .await
    }

    fn perp_of(&self, id: &MarketId) -> Result<Crypto> {
        id.crypto()
            .filter(|_| id.perp)
            .ok_or_else(|| MarketError::Unsupported(format!("{id} is not a perpetual")))
    }

    /// Mark, index, funding and open interest of a perpetual.
    pub async fn perp(&self, id: &MarketId) -> Result<Arc<Value>> {
        let ex = self.perp_of(id)?;
        self.values
            .get(&format!("perp|{id}"), Duration::from_secs(3), || async {
                let mut p = match ex {
                    _ if self.mock => mock::perp(id),
                    Crypto::Binance => binance::perp(self, id).await?,
                    Crypto::Bybit => bybit::perp(self, id).await?,
                    Crypto::Okx => okx::perp(self, id).await?,
                    Crypto::Gate => gate::perp(self, id).await?,
                    Crypto::Bitget => bitget::perp(self, id).await?,
                    Crypto::Mexc => return Err(MarketError::Unsupported("MEXC perpetuals are not served".into())),
                };
                p.id = id.to_string();
                if p.open_interest_value.is_none() {
                    p.open_interest_value = p.open_interest.zip(p.mark).map(|(oi, m)| oi * m);
                }
                Ok(Arc::new(json!(p)))
            })
            .await
    }

    /// Open interest over time, in the period closest to `iv` its exchange has.
    pub async fn open_interest(&self, id: &MarketId, iv: Interval, limit: usize) -> Result<Arc<Value>> {
        let ex = self.perp_of(id)?;
        let limit = limit.clamp(1, 500);
        self.values
            .get(&format!("oi|{id}|{iv}|{limit}"), Duration::from_secs(30), || async {
                let (period, mut points) = match ex {
                    _ if self.mock => mock::open_interest(id, iv, limit),
                    Crypto::Binance => binance::open_interest(self, id, iv, limit).await?,
                    Crypto::Bybit => bybit::open_interest(self, id, iv, limit).await?,
                    Crypto::Okx => okx::open_interest(self, id, iv, limit).await?,
                    Crypto::Gate => gate::open_interest(self, id, iv, limit).await?,
                    Crypto::Bitget | Crypto::Mexc => {
                        return Err(MarketError::Unsupported(format!(
                            "{} has no open interest history",
                            ex.prefix()
                        )))
                    }
                };
                points.sort_by_key(|p| p.0);
                points.dedup_by_key(|p| p.0);
                let skip = points.len().saturating_sub(limit);
                Ok(Arc::new(json!({ "id": id.to_string(), "interval": period, "points": &points[skip..] })))
            })
            .await
    }
}

fn missing(id: &MarketId) -> MarketError {
    MarketError::Missing(format!("{} has no market {}", id.ex, id.label()))
}

/// The longest of an exchange's open interest periods not above `iv`, else
/// its shortest. Pairs of our name and theirs, shortest first.
fn oi_period<'a>(iv: Interval, periods: &[(&'a str, &'a str)]) -> (&'a str, &'a str) {
    let ms = |k: &str| Interval::parse(k).map_or(i64::MAX, |i| i.ms());
    periods.iter().rev().find(|(k, _)| ms(k) <= iv.ms()).copied().unwrap_or(periods[0])
}

/// A number, which exchanges send as a string or as itself.
fn num(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => s.trim().parse().ok(),
        v => v.as_f64(),
    }
    .filter(|x: &f64| x.is_finite())
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => s.trim().parse().ok(),
        v => v.as_i64().or_else(|| v.as_f64().map(|x| x as i64)),
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn rows(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// Book levels sent as `[price, qty, …]`, sizes times `size`.
fn levels(v: &Value, size: f64) -> Vec<Level> {
    rows(v)
        .iter()
        .filter_map(|l| Some([num(&l[0])?, tidy_sum(num(&l[1])? * size)]))
        .filter(|l| l[1] > 0.0)
        .collect()
}

/// A bar sent as an array, its parts at the places given.
fn bar_at(row: &Value, t_scale: i64, at: [usize; 6]) -> Option<Bar> {
    Some(Bar {
        t: int(&row[at[0]])? * t_scale,
        o: num(&row[at[1]])?,
        h: num(&row[at[2]])?,
        l: num(&row[at[3]])?,
        c: num(&row[at[4]])?,
        v: num(&row[at[5]]).unwrap_or(0.0),
    })
}

/// A tick written as decimals (`4` is 0.0001).
fn tick_of_decimals(d: i64) -> f64 {
    format!("1e-{}", d.clamp(0, 18)).parse().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_are_arrays() {
        let b = Bar { t: 60_000, o: 1.0, h: 2.5, l: 0.5, c: 2.0, v: 0.1 + 0.2 };
        assert_eq!(serde_json::to_string(&b).unwrap(), "[60000,1.0,2.5,0.5,2.0,0.3]");
        let t = Trade { t: 5, price: 1.5, qty: 2.0, buy: false, key: 9 };
        assert_eq!(serde_json::to_string(&t).unwrap(), "[5,1.5,2.0,-1]");
    }

    #[test]
    fn quotes_compare_with_the_close_before() {
        let id = MarketId::parse("US:AAPL").unwrap();
        let q = Quote::new(&id, 110.0, Some(100.0), "USD", 1);
        assert_eq!(q.change, Some(10.0));
        assert!((q.change_pct.unwrap() - 10.0).abs() < 1e-9);
        assert_eq!(Quote::new(&id, 110.0, Some(0.0), "USD", 1).change_pct, None);
    }

    #[test]
    fn picks_an_open_interest_period() {
        let p = [("5m", "5min"), ("1h", "1h"), ("1d", "1d")];
        let pick = |k: &str| oi_period(Interval::parse(k).unwrap(), &p).0;
        assert_eq!((pick("1m"), pick("5m"), pick("45m"), pick("4h"), pick("1w")), ("5m", "5m", "5m", "1h", "1d"));
    }

    #[test]
    fn numbers_come_either_way() {
        assert_eq!(num(&json!("1.5")), Some(1.5));
        assert_eq!(num(&json!(2)), Some(2.0));
        assert_eq!(num(&json!("")), None);
        assert_eq!(num(&json!("NaN")), None);
        assert_eq!(int(&json!("17")), Some(17));
        assert_eq!(tick_of_decimals(4), 0.0001);
    }
}
