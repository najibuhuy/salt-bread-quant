//! MEXC's spot, shaped as Binance's. Its streams are protobuf only, so it is
//! asked every few seconds.

use serde_json::Value;

use super::id::{split_pair, MarketId};
use super::interval::{Interval, Unit};
use super::quotes::ONE_BY_ONE;
use super::*;

const HOST: &str = "api.mexc.com";
const PAGE: usize = 500;
pub const NATIVES: &[&str] = &["1m", "5m", "15m", "30m", "1h", "4h", "1d", "1w", "1M"];

async fn call(m: &Market, name: &str, id: Option<&MarketId>, query: &[(&str, String)]) -> Result<Value> {
    let r = m.ask(HOST, &format!("/api/v3/{name}"), query).await?;
    if r.ok() {
        return Ok(r.body);
    }
    match (r.body["code"].as_i64(), id) {
        (Some(-1121), Some(id)) => Err(missing(id)),
        (code, _) => Err(MarketError::Upstream(format!("MEXC: {} {}", code.unwrap_or(r.status as i64), text(&r.body["msg"])))),
    }
}

pub async fn listings(m: &Market) -> Result<Vec<Listing>> {
    Ok(rows(&call(m, "exchangeInfo", None, &[]).await?["symbols"]).iter().filter_map(listing).collect())
}

fn listing(s: &Value) -> Option<Listing> {
    // "1" is trading; it has said "ENABLED" for it, too.
    let on = matches!(text(&s["status"]), "1" | "ENABLED" | "TRADING") || s["status"] == 1;
    on.then(|| Listing {
        code: text(&s["symbol"]).into(),
        native: text(&s["symbol"]).into(),
        base: text(&s["baseAsset"]).into(),
        quote: text(&s["quoteAsset"]).into(),
        // A price's step, as a number of decimals.
        tick: tick_of_decimals(int(&s["quotePrecision"]).unwrap_or(8)),
        size: 1.0,
    })
}

fn size_name(iv: Interval) -> String {
    match iv.unit {
        Unit::Hour if iv.n == 1 => "60m".into(),
        Unit::Week => "1W".into(),
        _ => iv.to_string(),
    }
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Page> {
    // It reads a page on from its start, so one `n` bars long is asked for;
    // a month counts as its shortest, or the newest would be cut off.
    let ms = if iv.unit == Unit::Month { 28 * 86_400_000 } else { iv.ms() };
    let n = n.clamp(100, PAGE);
    let end = end.min(crate::model::now_ms() + 1);
    let start = (end - n as i64 * ms).max(0);
    let query = [
        ("symbol", id.code.clone()),
        ("interval", size_name(iv)),
        ("startTime", start.to_string()),
        ("endTime", end.to_string()),
        ("limit", n.to_string()),
    ];
    let v = call(m, "klines", Some(id), &query).await?;
    let mut bars: Vec<Bar> = rows(&v).iter().filter_map(|r| bar_at(r, 1, [0, 1, 2, 3, 4, 5])).collect();
    bars.retain(|b| b.t < end && b.t >= start);
    Ok(Page { bars, next: (start > 0).then_some(start) })
}

fn quote(id: &MarketId, v: &Value) -> Option<Quote> {
    let coin = split_pair(&id.code).map_or("", |p| p.1);
    let mut q = Quote::new(id, num(&v["lastPrice"])?, num(&v["openPrice"]), coin, int(&v["closeTime"])?);
    (q.high, q.low, q.volume) = (num(&v["highPrice"]), num(&v["lowPrice"]), num(&v["volume"]));
    Some(q)
}

pub async fn tickers(m: &Market, ids: &[MarketId]) -> Result<Vec<Quote>> {
    let answers = if ids.len() <= ONE_BY_ONE {
        let each = ids.iter().map(async |id| call(m, "ticker/24hr", Some(id), &[("symbol", id.code.clone())]).await);
        futures_util::future::join_all(each).await.into_iter().collect::<Result<Vec<_>>>()?
    } else {
        vec![call(m, "ticker/24hr", None, &[]).await?]
    };
    let all = answers.iter().flat_map(|v| v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice));
    Ok(all.filter_map(|t| quote(ids.iter().find(|i| t["symbol"] == i.code.as_str())?, t)).collect())
}

pub async fn depth(m: &Market, id: &MarketId, limit: usize) -> Result<Depth> {
    let v = call(m, "depth", Some(id), &[("symbol", id.code.clone()), ("limit", limit.min(5000).to_string())]).await?;
    let ts = int(&v["timestamp"]).unwrap_or_else(crate::model::now_ms);
    Ok(Depth { ts, bids: levels(&v["bids"], 1.0), asks: levels(&v["asks"], 1.0) })
}

/// The newest thousand trades: it has no older ones to ask for.
pub async fn trades(m: &Market, id: &MarketId) -> Result<Vec<Trade>> {
    let v = call(m, "trades", Some(id), &[("symbol", id.code.clone()), ("limit", "1000".into())]).await?;
    Ok(rows(&v).iter().filter_map(trade).collect())
}

fn trade(r: &Value) -> Option<Trade> {
    let t = int(&r["time"])?;
    // Its trades have no number.
    Some(Trade { t, price: num(&r["price"])?, qty: num(&r["qty"])?, buy: !r["isBuyerMaker"].as_bool()?, key: t })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_sends() {
        let row = json!([1798444800000i64, "48013.67", "48369.09", "47920.28", "48225.81", "199.99835365", 1798448400000i64, "9617739.57"]);
        assert_eq!(bar_at(&row, 1, [0, 1, 2, 3, 4, 5]).unwrap(), Bar { t: 1798444800000, o: 48013.67, h: 48369.09, l: 47920.28, c: 48225.81, v: 199.99835365 });
        let l = listing(&json!({"symbol":"BTCUSDT","status":"1","baseAsset":"BTC","quoteAsset":"USDT","quotePrecision":2})).unwrap();
        assert_eq!((l.code.as_str(), l.tick), ("BTCUSDT", 0.01));
        assert!(listing(&json!({"symbol":"X","status":"2"})).is_none());
        let t = trade(&json!({"id":null,"price":"5","qty":"2","quoteQty":"10","time":7,"isBuyerMaker":true,"isBestMatch":true})).unwrap();
        assert_eq!(t, Trade { t: 7, price: 5.0, qty: 2.0, buy: false, key: 7 });
    }

    #[test]
    fn names_sizes() {
        assert_eq!(["1m", "1h", "4h", "1w", "1M"].map(|k| size_name(Interval::parse(k).unwrap())), ["1m", "60m", "4h", "1W", "1M"]);
    }
}
