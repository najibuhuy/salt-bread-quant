//! Binance spot and its USDT perpetuals. Spot is read from the hosts Binance
//! keeps for market data alone, which are not geo-blocked; the perpetuals'
//! have no such twin.

use std::time::Duration;

use futures_util::future::join_all;
use serde_json::Value;

use super::book::{changes, Change, Follows};
use super::id::{split_pair, MarketId};
use super::interval::Interval;
use super::liqs::Liq;
use super::mux::Endpoint;
use super::quotes::ONE_BY_ONE;
use super::stream::Channel;
use super::*;

const SPOT: &str = "data-api.binance.vision";
const PERP: &str = "fapi.binance.com";
const PAGE: usize = 1000;

pub fn natives(perp: bool) -> &'static [&'static str] {
    const ALL: &[&str] =
        &["1s", "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1d", "1w", "1M"];
    if perp {
        &ALL[1..] // seconds are the spot's only
    } else {
        ALL
    }
}

/// Asks the spot or the futures API, which name most things alike.
async fn call(m: &Market, perp: bool, name: &str, id: Option<&MarketId>, query: &[(&str, String)]) -> Result<Value> {
    let (host, path) = match perp {
        true if name.starts_with('/') => (PERP, name.to_string()),
        true => (PERP, format!("/fapi/v1/{name}")),
        false => (SPOT, format!("/api/v3/{name}")),
    };
    let r = m.ask(host, &path, query).await?;
    if r.ok() {
        return Ok(r.body);
    }
    match (r.body["code"].as_i64(), id) {
        (Some(-1121 | -1122), Some(id)) => Err(missing(id)),
        (_, _) => Err(MarketError::Upstream(format!("Binance: HTTP {}: {}", r.status, text(&r.body["msg"])))),
    }
}

pub async fn listings(m: &Market, perp: bool) -> Result<Vec<Listing>> {
    let query: &[(&str, String)] =
        if perp { &[] } else { &[("showPermissionSets", "false".into()), ("symbolStatus", "TRADING".into())] };
    Ok(take_listings(&call(m, perp, "exchangeInfo", None, query).await?, perp))
}

fn take_listings(v: &Value, perp: bool) -> Vec<Listing> {
    rows(&v["symbols"])
        .iter()
        // The futures' list has contracts that expire as well.
        .filter(|s| s["status"] == "TRADING" && (!perp || text(&s["contractType"]).contains("PERPETUAL")))
        .map(|s| {
            let tick = rows(&s["filters"]).iter().find(|f| f["filterType"] == "PRICE_FILTER");
            Listing {
                code: text(&s["symbol"]).into(),
                native: text(&s["symbol"]).into(),
                base: text(&s["baseAsset"]).into(),
                quote: text(&s["quoteAsset"]).into(),
                tick: tick.and_then(|f| num(&f["tickSize"])).unwrap_or(0.0),
                size: 1.0,
            }
        })
        .collect()
}

async fn klines(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Value> {
    let query = [
        ("symbol", id.code.clone()),
        ("interval", iv.to_string()),
        ("endTime", (end - 1).to_string()), // the API's own end is inclusive
        ("limit", n.to_string()),
    ];
    call(m, id.perp, "klines", Some(id), &query).await
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Page> {
    let n = n.clamp(1, PAGE);
    let v = klines(m, id, iv, end, n).await?;
    Ok(Page::counted(rows(&v).iter().filter_map(|r| bar_at(r, 1, [0, 1, 2, 3, 4, 5])).collect(), n))
}

/// The newest `n` bars, each with what takers bought of its volume.
pub async fn taker_bars(m: &Market, id: &MarketId, iv: Interval, n: usize) -> Result<Vec<(Bar, f64)>> {
    let v = klines(m, id, iv, crate::model::now_ms() + 86_400_000, n.clamp(1, PAGE)).await?;
    Ok(rows(&v).iter().filter_map(|r| Some((bar_at(r, 1, [0, 1, 2, 3, 4, 5])?, num(&r[9])?))).collect())
}

fn quote(id: &MarketId, v: &Value, [last, open, high, low, volume, ts]: [&str; 6]) -> Option<Quote> {
    let coin = split_pair(&id.code).map_or("", |p| p.1);
    let mut q = Quote::new(id, num(&v[last])?, num(&v[open]), coin, int(&v[ts])?);
    (q.high, q.low, q.volume) = (num(&v[high]), num(&v[low]), num(&v[volume]));
    Some(q)
}

pub async fn tickers(m: &Market, ids: &[MarketId]) -> Result<Vec<Quote>> {
    let perp = ids[0].perp;
    let answers: Vec<Value> = if !perp {
        let names: Vec<&str> = ids.iter().map(|i| i.code.as_str()).collect();
        let query = [("symbols", json!(names).to_string()), ("type", "MINI".into())];
        vec![call(m, false, "ticker/24hr", None, &query).await?]
    } else if ids.len() <= ONE_BY_ONE {
        let each = ids.iter().map(async |id| call(m, true, "ticker/24hr", Some(id), &[("symbol", id.code.clone())]).await);
        join_all(each).await.into_iter().collect::<Result<_>>()?
    } else {
        vec![call(m, true, "ticker/24hr", None, &[]).await?]
    };
    let mut out = Vec::new();
    for v in &answers {
        for t in v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice) {
            let id = ids.iter().find(|i| t["symbol"] == i.code.as_str());
            let fields = ["lastPrice", "openPrice", "highPrice", "lowPrice", "volume", "closeTime"];
            out.extend(id.and_then(|id| quote(id, t, fields)));
        }
    }
    Ok(out)
}

async fn book(m: &Market, id: &MarketId, limit: usize) -> Result<(Depth, i64)> {
    let limit = if id.perp {
        // The futures take these only.
        [5, 10, 20, 50, 100, 500, 1000].into_iter().find(|n| *n >= limit).unwrap_or(1000)
    } else {
        limit.min(5000)
    };
    let v = call(m, id.perp, "depth", Some(id), &[("symbol", id.code.clone()), ("limit", limit.to_string())]).await?;
    let ts = int(&v["E"]).unwrap_or_else(crate::model::now_ms); // the spot's has no time
    let d = Depth { ts, bids: levels(&v["bids"], 1.0), asks: levels(&v["asks"], 1.0) };
    Ok((d, int(&v["lastUpdateId"]).unwrap_or(0)))
}

pub async fn depth(m: &Market, id: &MarketId, limit: usize) -> Result<Depth> {
    Ok(book(m, id, limit).await?.0)
}

/// The book to put the stream's changes on, and the last change in it. All
/// the exchange gives (5000 levels, 250 of the 6000 a minute it allows) only
/// when the whole book is watched.
pub async fn snapshot(m: &Market, id: &MarketId, deep: bool) -> Result<(Depth, i64)> {
    m.up.pace(if id.perp { PERP } else { SPOT }, "book", Duration::from_millis(400)).await;
    book(m, id, if deep { 5000 } else { 1000 }).await
}

pub async fn perp(m: &Market, id: &MarketId) -> Result<Perp> {
    let query = [("symbol", id.code.clone())];
    let (mark, oi) = tokio::join!(
        call(m, true, "premiumIndex", Some(id), &query),
        call(m, true, "openInterest", Some(id), &query)
    );
    let (mark, oi) = (mark?, oi?);
    Ok(Perp {
        mark: num(&mark["markPrice"]),
        index: num(&mark["indexPrice"]),
        funding_rate: num(&mark["lastFundingRate"]),
        next_funding: int(&mark["nextFundingTime"]).filter(|t| *t > 0),
        open_interest: num(&oi["openInterest"]),
        ..Default::default()
    })
}

/// Its history of open interest reaches back 30 days.
pub async fn open_interest(m: &Market, id: &MarketId, iv: Interval, limit: usize) -> Result<(String, Vec<OiPoint>)> {
    let periods = ["5m", "15m", "30m", "1h", "2h", "4h", "6h", "12h", "1d"].map(|p| (p, p));
    let (period, _) = oi_period(iv, &periods);
    let query = [("symbol", id.code.clone()), ("period", period.into()), ("limit", limit.min(500).to_string())];
    let v = call(m, true, "/futures/data/openInterestHist", Some(id), &query).await?;
    let points = rows(&v)
        .iter()
        .filter_map(|r| Some((int(&r["timestamp"])?, num(&r["sumOpenInterest"]), num(&r["sumOpenInterestValue"]))))
        .collect();
    Ok((period.into(), points))
}

fn trade(v: &Value) -> Option<Trade> {
    Some(Trade {
        t: int(&v["T"])?,
        price: num(&v["p"])?,
        qty: num(&v["q"])?,
        buy: !v["m"].as_bool()?, // `m`: the buyer was the maker
        key: int(&v["a"])?,
    })
}

async fn trades_from(m: &Market, id: &MarketId, from: Option<i64>) -> Result<Vec<Trade>> {
    // 4 of the spot's 6000 a minute, 20 of the futures' 2400.
    let (host, every) = if id.perp { (PERP, 600) } else { (SPOT, 60) };
    m.up.pace(host, "trades", Duration::from_millis(every)).await;
    let mut query = vec![("symbol", id.code.clone()), ("limit", PAGE.to_string())];
    query.extend(from.map(|f| ("fromId", f.to_string())));
    Ok(rows(&call(m, id.perp, "aggTrades", Some(id), &query).await?).iter().filter_map(trade).collect())
}

pub async fn trades(m: &Market, id: &MarketId) -> Result<Vec<Trade>> {
    trades_from(m, id, None).await
}

/// `pages` thousands of trades before the one numbered `before`, or the
/// newest thousand, and how many requests that took. They are numbered without
/// a gap, so the pages can be asked for at the same time.
pub async fn older_trades(m: &Market, id: &MarketId, before: Option<i64>, pages: usize) -> Result<(Vec<Trade>, usize)> {
    let Some(before) = before else { return Ok((trades(m, id).await?, 1)) };
    let first = |i: i64| (before - i * PAGE as i64).max(0);
    let pages = (1..=pages.max(1) as i64).take_while(|i| *i == 1 || first(i - 1) > 0);
    let got = join_all(pages.map(async |i| {
        let page = trades_from(m, id, Some(first(i))).await?;
        Ok(page.into_iter().filter(|t| t.key < first(i - 1)).collect::<Vec<_>>())
    }))
    .await;
    let used = got.len();
    let mut out = Vec::new();
    for (i, page) in got.into_iter().enumerate() {
        match page {
            Ok(p) => out.splice(0..0, p).for_each(drop),
            // Those after it are whole; the ones before would leave a hole.
            Err(_) if i > 0 => break,
            Err(e) => return Err(e),
        }
    }
    Ok((out, used))
}

pub fn channel(perp: bool, native: &str, what: &Channel) -> (Endpoint, String) {
    let at = match (perp, what) {
        (false, _) => Endpoint::BinanceSpot,
        (true, Channel::Depth) => Endpoint::BinancePerpBook,
        (true, _) => Endpoint::BinancePerp,
    };
    let name = match what {
        Channel::Bars(iv) => format!("kline_{iv}"),
        Channel::Depth => "depth@100ms".into(),
        Channel::Trades => "aggTrade".into(),
        Channel::Quote => "miniTicker".into(),
        Channel::Liqs => "forceOrder".into(),
    };
    (at, format!("{}@{name}", native.to_lowercase()))
}

pub fn take_bars(v: &Value) -> Vec<(Bar, bool)> {
    let k = &v["data"]["k"];
    let bar = || {
        Some(Bar { t: int(&k["t"])?, o: num(&k["o"])?, h: num(&k["h"])?, l: num(&k["l"])?, c: num(&k["c"])?, v: num(&k["v"])? })
    };
    bar().map(|b| (b, k["x"] == true)).into_iter().collect()
}

pub fn take_book(v: &Value, perp: bool) -> Option<Change> {
    let d = &v["data"];
    let first = int(&d["U"])?;
    let follows = if perp { Follows::Perp { first, prev: int(&d["pu"])? } } else { Follows::Spot { first } };
    Some(Change { follows, last: int(&d["u"])?, ts: int(&d["E"])?, bids: changes(&d["b"], 1.0), asks: changes(&d["a"], 1.0) })
}

pub fn take_trades(v: &Value) -> Vec<Trade> {
    trade(&v["data"]).into_iter().collect()
}

pub fn take_quote(v: &Value, id: &MarketId) -> Option<Quote> {
    quote(id, &v["data"], ["c", "o", "h", "l", "v", "E"])
}

/// It tells one a second for a market at most, the newest: a sample.
pub fn take_liqs(v: &Value) -> Vec<Liq> {
    let o = &v["data"]["o"];
    let some = |a: &str, b: &str| num(&o[a]).filter(|x| *x > 0.0).or_else(|| num(&o[b]));
    let liq = || Some(Liq { t: int(&o["T"])?, price: some("ap", "p")?, qty: some("z", "q")?, long: o["S"] == "SELL" });
    liq().into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> MarketId {
        MarketId::parse(s).unwrap()
    }

    #[test]
    fn lists_what_trades() {
        let v = json!({"symbols": [
            {"symbol":"BTCUSDT","status":"TRADING","contractType":"PERPETUAL","baseAsset":"BTC","quoteAsset":"USDT",
             "filters":[{"filterType":"LOT_SIZE"},{"filterType":"PRICE_FILTER","tickSize":"0.10"}]},
            {"symbol":"BTCUSDT_270326","status":"TRADING","contractType":"CURRENT_QUARTER","filters":[]},
            {"symbol":"LUNAUSDT","status":"SETTLING","contractType":"PERPETUAL","filters":[]}]});
        let got = take_listings(&v, true);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].code.as_str(), got[0].quote.as_str(), got[0].tick), ("BTCUSDT", "USDT", 0.1));
    }

    #[test]
    fn reads_its_day() {
        let v: Value = serde_json::from_str(r#"{"symbol":"BTCUSDT","openPrice":"49614.64000000","highPrice":"50419.29000000",
            "lowPrice":"47676.34000000","lastPrice":"48008.26000000","volume":"20182.33900000","closeTime":1798445890001}"#).unwrap();
        let q = quote(&id("BINANCE:BTCUSDT"), &v, ["lastPrice", "openPrice", "highPrice", "lowPrice", "volume", "closeTime"]).unwrap();
        assert_eq!((q.price, q.high, q.currency.as_str(), q.ts), (48008.26, Some(50419.29), "USDT", 1798445890001));
        assert!((q.change_pct.unwrap() + 3.2377).abs() < 1e-3);
    }

    #[test]
    fn reads_its_stream() {
        let k = json!({"stream":"btcusdt@kline_1m","data":{"e":"kline","E":5,"k":{"t":60000,"T":119999,"o":"1","c":"2","h":"3","l":"0.5","v":"9","x":true}}});
        assert_eq!(take_bars(&k), [(Bar { t: 60000, o: 1.0, h: 3.0, l: 0.5, c: 2.0, v: 9.0 }, true)]);
        let t = json!({"data":{"e":"aggTrade","E":6,"a":7,"p":"1.5","q":"2","T":5,"m":true,"M":true}});
        assert_eq!(take_trades(&t), [Trade { t: 5, price: 1.5, qty: 2.0, buy: false, key: 7 }]);
        let b = json!({"data":{"E":9,"U":10,"u":12,"pu":8,"b":[["1.0","0"]],"a":[["2.0","3"]]}});
        let c = take_book(&b, true).unwrap();
        assert_eq!((c.follows, c.last, c.ts), (Follows::Perp { first: 10, prev: 8 }, 12, 9));
        assert_eq!((c.bids, c.asks), (vec![[1.0, 0.0]], vec![[2.0, 3.0]]));
        assert_eq!(take_book(&b, false).unwrap().follows, Follows::Spot { first: 10 });
        assert_eq!(take_quote(&json!({"data":{"E":3,"c":"11","o":"10","h":"12","l":"9","v":"5"}}), &id("BINANCE:BTCUSDT")).unwrap().change, Some(1.0));
    }

    #[test]
    fn reads_a_liquidation() {
        // As Binance's own documentation writes one: `E` and `e` are apart.
        let v = json!({"stream":"btcusdt@forceOrder","data":{"e":"forceOrder","E":1568014460893i64,"o":{"s":"BTCUSDT","S":"SELL","o":"LIMIT",
            "f":"IOC","q":"0.014","p":"9910","ap":"9900","X":"FILLED","l":"0.014","z":"0.010","T":1568014460893i64}}});
        assert_eq!(take_liqs(&v), [Liq { t: 1568014460893, price: 9900.0, qty: 0.01, long: true }]);
        assert!(take_liqs(&json!({"data": {}})).is_empty());
    }

    #[test]
    fn names_its_channels() {
        let iv = Interval::parse("1M").unwrap();
        assert_eq!(channel(false, "BTCUSDT", &Channel::Bars(iv)), (Endpoint::BinanceSpot, "btcusdt@kline_1M".into()));
        assert_eq!(channel(true, "BTCUSDT", &Channel::Depth), (Endpoint::BinancePerpBook, "btcusdt@depth@100ms".into()));
        assert_eq!(channel(true, "BTCUSDT", &Channel::Liqs), (Endpoint::BinancePerp, "btcusdt@forceOrder".into()));
        assert!(!natives(true).contains(&"1s") && natives(false).contains(&"1s"));
    }
}
