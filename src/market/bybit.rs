//! Bybit's spot and USDT perpetuals.

use serde_json::Value;

use super::book::{changes, Change, Follows};
use super::id::{split_pair, MarketId};
use super::interval::Interval;
use super::liqs::Liq;
use super::mux::Endpoint;
use super::quotes::ONE_BY_ONE;
use super::stream::Channel;
use super::*;

const HOST: &str = "api.bybit.com";
const PAGE: usize = 1000;
pub const NATIVES: &[&str] = &["1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "12h", "1d", "1w", "1M"];

fn category(perp: bool) -> &'static str {
    if perp {
        "linear"
    } else {
        "spot"
    }
}

/// It answers 200 to everything and says in the body what went wrong.
async fn call(m: &Market, perp: bool, name: &str, id: Option<&MarketId>, query: &[(&str, String)]) -> Result<Value> {
    let mut all = vec![("category", category(perp).to_string())];
    all.extend(id.map(|id| ("symbol", id.code.clone())));
    all.extend(query.iter().cloned());
    let mut r = m.ask(HOST, &format!("/v5/market/{name}"), &all).await?;
    match r.body["retCode"].as_i64() {
        Some(0) => Ok(r.body["result"].take()),
        Some(10006 | 10018) => Err(m.up.throttled(HOST, 429, None)),
        _ => {
            let why = text(&r.body["retMsg"]);
            match id {
                Some(id) if why.to_lowercase().contains("symbol") => Err(missing(id)),
                _ => Err(MarketError::Upstream(format!("Bybit: {why}"))),
            }
        }
    }
}

pub async fn listings(m: &Market, perp: bool) -> Result<Vec<Listing>> {
    let mut out = Vec::new();
    let mut cursor = String::new();
    // A thousand at a time; the spot's come at once.
    for _ in 0..10 {
        let mut query = Vec::new();
        if perp {
            query.push(("limit", "1000".to_string()));
        }
        if !cursor.is_empty() {
            query.push(("cursor", cursor));
        }
        let v = call(m, perp, "instruments-info", None, &query).await?;
        out.extend(rows(&v["list"]).iter().filter_map(|s| listing(s, perp)));
        cursor = text(&v["nextPageCursor"]).to_string();
        if cursor.is_empty() {
            break;
        }
    }
    Ok(out)
}

fn listing(s: &Value, perp: bool) -> Option<Listing> {
    // Not the futures that expire, nor what is settled in USDC (BTCPERP).
    let fits = s["status"] == "Trading" && (!perp || s["contractType"] == "LinearPerpetual" && s["quoteCoin"] == "USDT");
    fits.then(|| Listing {
        code: text(&s["symbol"]).into(),
        native: text(&s["symbol"]).into(),
        base: text(&s["baseCoin"]).into(),
        quote: text(&s["quoteCoin"]).into(),
        tick: num(&s["priceFilter"]["tickSize"]).unwrap_or(0.0),
        size: 1.0,
    })
}

/// Its name for a bar size: minutes as a number, else a letter.
fn size_name(iv: Interval) -> String {
    match iv.to_string().as_str() {
        "1d" => "D".into(),
        "1w" => "W".into(),
        "1M" => "M".into(),
        _ => (iv.ms() / 60_000).to_string(),
    }
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Page> {
    let n = n.clamp(1, PAGE);
    let query = [("interval", size_name(iv)), ("end", (end - 1).to_string()), ("limit", n.to_string())];
    let v = call(m, id.perp, "kline", Some(id), &query).await?;
    // The newest first.
    Ok(Page::counted(rows(&v["list"]).iter().rev().filter_map(|r| bar_at(r, 1, [0, 1, 2, 3, 4, 5])).collect(), n))
}

fn quote(id: &MarketId, v: &Value, ts: i64) -> Option<Quote> {
    let coin = split_pair(&id.code).map_or("", |p| p.1);
    let mut q = Quote::new(id, num(&v["lastPrice"])?, num(&v["prevPrice24h"]), coin, ts);
    (q.high, q.low, q.volume) = (num(&v["highPrice24h"]), num(&v["lowPrice24h"]), num(&v["volume24h"]));
    Some(q)
}

pub async fn tickers(m: &Market, ids: &[MarketId]) -> Result<Vec<Quote>> {
    let perp = ids[0].perp;
    let answers = if ids.len() <= ONE_BY_ONE {
        let each = ids.iter().map(async |id| call(m, perp, "tickers", Some(id), &[]).await);
        futures_util::future::join_all(each).await.into_iter().collect::<Result<Vec<_>>>()?
    } else {
        vec![call(m, perp, "tickers", None, &[]).await?]
    };
    let now = crate::model::now_ms();
    let found = answers.iter().flat_map(|v| rows(&v["list"])).filter_map(|t| {
        let id = ids.iter().find(|i| t["symbol"] == i.code.as_str())?;
        quote(id, t, now)
    });
    Ok(found.collect())
}

pub async fn depth(m: &Market, id: &MarketId, limit: usize) -> Result<Depth> {
    let most = if id.perp { 500 } else { 200 };
    let v = call(m, id.perp, "orderbook", Some(id), &[("limit", limit.min(most).to_string())]).await?;
    Ok(Depth { ts: int(&v["ts"]).unwrap_or(0), bids: levels(&v["b"], 1.0), asks: levels(&v["a"], 1.0) })
}

pub async fn perp(m: &Market, id: &MarketId) -> Result<Perp> {
    let v = call(m, true, "tickers", Some(id), &[]).await?;
    let t = rows(&v["list"]).first().ok_or_else(|| missing(id))?;
    Ok(take_perp(t))
}

fn take_perp(t: &Value) -> Perp {
    Perp {
        mark: num(&t["markPrice"]),
        index: num(&t["indexPrice"]),
        funding_rate: num(&t["fundingRate"]),
        next_funding: int(&t["nextFundingTime"]).filter(|t| *t > 0),
        open_interest: num(&t["openInterest"]),
        open_interest_value: num(&t["openInterestValue"]),
        ..Default::default()
    }
}

pub async fn open_interest(m: &Market, id: &MarketId, iv: Interval, limit: usize) -> Result<(String, Vec<OiPoint>)> {
    let periods = [("5m", "5min"), ("15m", "15min"), ("30m", "30min"), ("1h", "1h"), ("4h", "4h"), ("1d", "1d")];
    let (period, theirs) = oi_period(iv, &periods);
    let mut out: Vec<OiPoint> = Vec::new();
    let mut cursor = String::new();
    // Two hundred at a time.
    while out.len() < limit {
        let mut query = vec![("intervalTime", theirs.to_string()), ("limit", (limit - out.len()).min(200).to_string())];
        if !cursor.is_empty() {
            query.push(("cursor", cursor));
        }
        let v = call(m, true, "open-interest", Some(id), &query).await?;
        let page = rows(&v["list"]);
        // Its worth in dollars is not told, only the coins.
        out.extend(page.iter().filter_map(|r| Some((int(&r["timestamp"])?, num(&r["openInterest"]), None))));
        cursor = text(&v["nextPageCursor"]).to_string();
        if cursor.is_empty() || page.is_empty() {
            break;
        }
    }
    Ok((period.into(), out))
}

/// The newest trades: it has no older ones to ask for.
pub async fn trades(m: &Market, id: &MarketId) -> Result<Vec<Trade>> {
    let v = call(m, id.perp, "recent-trade", Some(id), &[("limit", if id.perp { "1000" } else { "60" }.into())]).await?;
    let one = |r: &Value| {
        let t = int(&r["time"])?;
        // Its numbers are of no use as an order: spot has them as text.
        Some(Trade { t, price: num(&r["price"])?, qty: num(&r["size"])?, buy: r["side"] == "Buy", key: t })
    };
    Ok(rows(&v["list"]).iter().filter_map(one).collect())
}

pub fn channel(perp: bool, native: &str, what: &Channel) -> (Endpoint, String) {
    let at = if perp { Endpoint::BybitLinear } else { Endpoint::BybitSpot };
    let topic = match what {
        Channel::Bars(iv) => format!("kline.{}.{native}", size_name(*iv)),
        Channel::Depth => format!("orderbook.200.{native}"),
        Channel::Trades => format!("publicTrade.{native}"),
        Channel::Quote => format!("tickers.{native}"),
        Channel::Liqs => format!("allLiquidation.{native}"),
    };
    (at, topic)
}

pub fn take_bars(v: &Value) -> Vec<(Bar, bool)> {
    rows(&v["data"])
        .iter()
        .filter_map(|k| {
            let bar = Bar {
                t: int(&k["start"])?,
                o: num(&k["open"])?,
                h: num(&k["high"])?,
                l: num(&k["low"])?,
                c: num(&k["close"])?,
                v: num(&k["volume"])?,
            };
            Some((bar, k["confirm"] == true))
        })
        .collect()
}

pub fn take_book(v: &Value) -> Option<Change> {
    let d = &v["data"];
    let last = int(&d["u"])?;
    // Told in order; 1 is its service begun again, with a whole book.
    let whole = v["type"] == "snapshot" || last == 1;
    let follows = if whole { Follows::Snapshot } else { Follows::Any };
    Some(Change { follows, last, ts: int(&v["ts"])?, bids: changes(&d["b"], 1.0), asks: changes(&d["a"], 1.0) })
}

pub fn take_trades(v: &Value) -> Vec<Trade> {
    let one = |r: &Value| {
        let t = int(&r["T"])?;
        Some(Trade { t, price: num(&r["p"])?, qty: num(&r["v"])?, buy: r["S"] == "Buy", key: t })
    };
    rows(&v["data"]).iter().filter_map(one).collect()
}

/// A perpetual's messages after the first hold only what changed.
pub fn take_quote(v: &Value, id: &MarketId, last: Option<&Quote>) -> Option<Quote> {
    let (d, ts) = (&v["data"], int(&v["ts"])?);
    let Some(last) = last else { return quote(id, d, ts) };
    let mut q = last.clone();
    q.ts = ts;
    q.price = num(&d["lastPrice"]).unwrap_or(q.price);
    q.prev_close = num(&d["prevPrice24h"]).or(q.prev_close);
    q.high = num(&d["highPrice24h"]).or(q.high);
    q.low = num(&d["lowPrice24h"]).or(q.low);
    q.volume = num(&d["volume24h"]).or(q.volume);
    q.compare();
    Some(q)
}

/// Its `S` is the side of the position, not of the order that closed it: Buy
/// is a long liquidated.
pub fn take_liqs(v: &Value) -> Vec<Liq> {
    let one = |r: &Value| Some(Liq { t: int(&r["T"])?, price: num(&r["p"])?, qty: num(&r["v"])?, long: r["S"] == "Buy" });
    rows(&v["data"]).iter().filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn names_sizes_and_channels() {
        let iv = |k: &str| Interval::parse(k).unwrap();
        assert_eq!(["1m", "12h", "1d", "1w", "1M"].map(|k| size_name(iv(k))), ["1", "720", "D", "W", "M"]);
        assert_eq!(channel(true, "BTCUSDT", &Channel::Bars(iv("1h"))), (Endpoint::BybitLinear, "kline.60.BTCUSDT".into()));
        assert_eq!(channel(true, "BTCUSDT", &Channel::Liqs).1, "allLiquidation.BTCUSDT");
    }

    #[test]
    fn reads_the_day_of_a_perpetual() {
        let t = v(r#"{"symbol":"BTCUSDT","lastPrice":"48226.10","indexPrice":"48249.70","markPrice":"48233.29","prevPrice24h":"49796.40",
            "highPrice24h":"50427.60","lowPrice24h":"47646.50","openInterest":"66746.506","openInterestValue":"3219403580.38",
            "volume24h":"97826.8350","fundingRate":"-0.00001821","nextFundingTime":"1798473600000"}"#);
        let id = MarketId::parse("BYBIT:BTCUSDT.P").unwrap();
        let q = quote(&id, &t, 5).unwrap();
        assert!((q.change_pct.unwrap() + 3.1534).abs() < 1e-3, "{q:?}");
        let p = take_perp(&t);
        assert_eq!((p.funding_rate, p.next_funding, p.open_interest), (Some(-0.00001821), Some(1798473600000), Some(66746.506)));
        // A change of the price alone keeps the rest.
        let q = take_quote(&json!({"ts": 9, "data": {"lastPrice": "49796.40"}}), &id, Some(&q)).unwrap();
        assert_eq!((q.ts, q.change, q.high), (9, Some(0.0), Some(50427.6)));
    }

    #[test]
    fn reads_its_stream() {
        let b = take_book(&json!({"type":"delta","ts":7,"data":{"s":"BTCUSDT","b":[["1","0"]],"a":[],"u":12,"seq":3}})).unwrap();
        assert_eq!((b.follows, b.last, b.ts, b.bids), (Follows::Any, 12, 7, vec![[1.0, 0.0]]));
        assert_eq!(take_book(&json!({"type":"snapshot","ts":7,"data":{"u":9}})).unwrap().follows, Follows::Snapshot);
        let k = take_bars(&json!({"data":[{"start":60000,"open":"1","close":"2","high":"3","low":"0.5","volume":"9","confirm":true}]}));
        assert_eq!(k, [(Bar { t: 60000, o: 1.0, h: 3.0, l: 0.5, c: 2.0, v: 9.0 }, true)]);
        let t = take_trades(&json!({"data":[{"T":5,"s":"BTCUSDT","S":"Sell","v":"0.5","p":"9","i":"x"}]}));
        assert_eq!(t, [Trade { t: 5, price: 9.0, qty: 0.5, buy: false, key: 5 }]);
    }

    #[test]
    fn a_long_liquidated_is_a_buy_there() {
        let got = take_liqs(&json!({"topic":"allLiquidation.ROSEUSDT","type":"snapshot","ts":1739502303204i64,
            "data":[{"T":1739502302929i64,"s":"ROSEUSDT","S":"Sell","v":"20000","p":"0.04499"}]}));
        assert_eq!(got, [Liq { t: 1739502302929, price: 0.04499, qty: 20000.0, long: false }]);
    }

    #[test]
    fn lists_usdt_perpetuals_only() {
        let s = |contract: &str, quote: &str| json!({"symbol":"X","status":"Trading","contractType":contract,"baseCoin":"X","quoteCoin":quote,"priceFilter":{"tickSize":"0.10"}});
        assert_eq!(listing(&s("LinearPerpetual", "USDT"), true).unwrap().tick, 0.1);
        assert!(listing(&s("LinearFutures", "USDT"), true).is_none());
        assert!(listing(&s("LinearPerpetual", "USDC"), true).is_none());
    }
}
