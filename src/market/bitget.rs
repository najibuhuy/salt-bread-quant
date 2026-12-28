//! Bitget's spot and USDT perpetuals, asked every few seconds.

use serde_json::Value;

use super::id::{split_pair, MarketId};
use super::interval::Interval;
use super::quotes::ONE_BY_ONE;
use super::*;

const HOST: &str = "api.bitget.com";
pub const NATIVES: &[&str] = &["1m", "3m", "5m", "15m", "30m", "1h", "4h", "6h", "12h", "1d", "1w", "1M"];
const DAY: i64 = 86_400_000;
/// Its recent bars reach back a month; the rest are in an archive, 200 a page
/// and not more than some 90 days at once.
const RECENT: i64 = 30 * DAY;
const ARCHIVE_PAGE: usize = 200;
const ARCHIVE_SPAN: i64 = 89 * DAY;

async fn call(m: &Market, name: &str, id: &MarketId, one: bool, query: &[(&str, String)]) -> Result<Value> {
    let mut all = query.to_vec();
    if id.perp {
        all.push(("productType", "USDT-FUTURES".into()));
    }
    if one {
        all.push(("symbol", id.code.clone()));
    }
    let side = if id.perp { "mix" } else { "spot" };
    let mut r = m.ask(HOST, &format!("/api/v2/{side}/{name}"), &all).await?;
    match text(&r.body["code"]) {
        "00000" => Ok(r.body["data"].take()),
        "429" => Err(m.up.throttled(HOST, 429, None)),
        "40034" | "40309" if one => Err(missing(id)),
        code => Err(MarketError::Upstream(format!("Bitget: {code} {}", text(&r.body["msg"])))),
    }
}

pub async fn listings(m: &Market, perp: bool) -> Result<Vec<Listing>> {
    let any = MarketId { ex: "BITGET", code: String::new(), perp };
    let v = call(m, if perp { "market/contracts" } else { "public/symbols" }, &any, false, &[]).await?;
    Ok(rows(&v).iter().filter_map(|s| listing(s, perp)).collect())
}

fn listing(s: &Value, perp: bool) -> Option<Listing> {
    let tick = if perp {
        if s["symbolStatus"] != "normal" || s["symbolType"] != "perpetual" || s["quoteCoin"] != "USDT" {
            return None;
        }
        // The step in units of the last decimal.
        tidy_sum(num(&s["priceEndStep"]).unwrap_or(1.0) * tick_of_decimals(int(&s["pricePlace"])?) * 1e8) / 1e8
    } else {
        if s["status"] != "online" {
            return None;
        }
        tick_of_decimals(int(&s["pricePrecision"])?)
    };
    Some(Listing {
        code: text(&s["symbol"]).into(),
        native: text(&s["symbol"]).into(),
        base: text(&s["baseCoin"]).into(),
        quote: text(&s["quoteCoin"]).into(),
        tick,
        size: 1.0,
    })
}

/// Its name for a bar size, not the same on both sides. The sizes of 6 hours
/// and more open at midnight in Hong Kong unless told `utc`.
fn size_name(iv: Interval, perp: bool) -> String {
    let key = iv.to_string();
    match key.as_str() {
        "6h" => "6Hutc".into(),
        "12h" => "12Hutc".into(),
        "1d" => "1Dutc".into(),
        "1w" => "1Wutc".into(),
        "1M" => "1Mutc".into(),
        _ if perp => key.replace('h', "H"),
        _ => key.replace('m', "min"),
    }
}

fn bars_of(v: &Value, end: i64) -> Vec<Bar> {
    rows(v).iter().filter_map(|r| bar_at(r, 1, [0, 1, 2, 3, 4, 5])).filter(|b| b.t < end).collect()
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Page> {
    let now = crate::model::now_ms();
    let size = ("granularity", size_name(iv, id.perp));
    if end > now - RECENT {
        let mut query = vec![size.clone(), ("limit", n.clamp(1, 1000).to_string())];
        if end <= now {
            query.push(("endTime", end.to_string()));
        }
        let bars = bars_of(&call(m, "market/candles", id, true, &query).await?, end);
        // However few it keeps, the archive has those before.
        if let Some(first) = bars.iter().map(|b| b.t).min() {
            return Ok(Page { bars, next: Some(first) });
        }
    }
    let n = n.clamp(1, ARCHIVE_PAGE);
    // Only bars closed by its `endTime` come: a bar's length past the end.
    let stop = end.min(now) - 1 + iv.longest_ms();
    let start = (stop - ((n as i64 + 2) * iv.longest_ms()).min(ARCHIVE_SPAN)).max(0);
    let query = [size, ("limit", n.to_string()), ("startTime", start.to_string()), ("endTime", stop.to_string())];
    let bars = bars_of(&call(m, "market/history-candles", id, true, &query).await?, end);
    let next = bars.iter().map(|b| b.t).min().unwrap_or(start);
    Ok(Page { bars, next: (next > 0).then_some(next) })
}

fn quote(id: &MarketId, v: &Value) -> Option<Quote> {
    let coin = split_pair(&id.code).map_or("", |p| p.1);
    // The spot's `open` is the price a day ago, as the futures' `open24h`.
    let open = num(&v["open24h"]).or_else(|| num(&v["open"]));
    let mut q = Quote::new(id, num(&v["lastPr"])?, open, coin, int(&v["ts"])?);
    (q.high, q.low, q.volume) = (num(&v["high24h"]), num(&v["low24h"]), num(&v["baseVolume"]));
    Some(q)
}

pub async fn tickers(m: &Market, ids: &[MarketId]) -> Result<Vec<Quote>> {
    let answers = if ids.len() <= ONE_BY_ONE {
        let one = if ids[0].perp { "market/ticker" } else { "market/tickers" };
        let each = ids.iter().map(async |id| call(m, one, id, true, &[]).await);
        futures_util::future::join_all(each).await.into_iter().collect::<Result<Vec<_>>>()?
    } else {
        vec![call(m, "market/tickers", &ids[0], false, &[]).await?]
    };
    let all = answers.iter().flat_map(rows);
    Ok(all.filter_map(|t| quote(ids.iter().find(|i| t["symbol"] == i.code.as_str())?, t)).collect())
}

pub async fn depth(m: &Market, id: &MarketId, limit: usize) -> Result<Depth> {
    // The futures' takes few sizes; its largest is a thousand a side.
    let (name, most) = if id.perp {
        ("market/merge-depth", if limit <= 50 { "50".into() } else { "max".to_string() })
    } else {
        ("market/orderbook", limit.min(150).to_string())
    };
    let v = call(m, name, id, true, &[("limit", most)]).await?;
    let ts = int(&v["ts"]).unwrap_or_else(crate::model::now_ms);
    Ok(Depth { ts, bids: levels(&v["bids"], 1.0), asks: levels(&v["asks"], 1.0) })
}

pub async fn perp(m: &Market, id: &MarketId) -> Result<Perp> {
    let (tick, rate) = tokio::join!(
        call(m, "market/ticker", id, true, &[]),
        call(m, "market/current-fund-rate", id, true, &[])
    );
    let (tick, rate) = (tick?, rate?);
    let t = &tick[0];
    Ok(Perp {
        mark: num(&t["markPrice"]),
        index: num(&t["indexPrice"]),
        funding_rate: num(&rate[0]["fundingRate"]).or_else(|| num(&t["fundingRate"])),
        next_funding: int(&rate[0]["nextUpdate"]),
        open_interest: num(&t["holdingAmount"]),
        ..Default::default()
    })
}

/// The newest trades, or those before the one numbered `before`.
pub async fn trades(m: &Market, id: &MarketId, before: Option<i64>) -> Result<Vec<Trade>> {
    let v = match before {
        None => {
            let most = if id.perp { "100" } else { "500" };
            call(m, "market/fills", id, true, &[("limit", most.into())]).await?
        }
        Some(b) => {
            m.up.pace(HOST, "trades", std::time::Duration::from_millis(120)).await;
            call(m, "market/fills-history", id, true, &[("limit", "1000".into()), ("idLessThan", b.to_string())]).await?
        }
    };
    Ok(rows(&v).iter().filter_map(trade).filter(|t| before.is_none_or(|b| t.key < b)).collect())
}

fn trade(r: &Value) -> Option<Trade> {
    let buy = text(&r["side"]).eq_ignore_ascii_case("buy");
    Some(Trade { t: int(&r["ts"])?, price: num(&r["price"])?, qty: num(&r["size"])?, buy, key: int(&r["tradeId"])? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sizes_each_sides_way() {
        let of = |k: &str, perp| size_name(Interval::parse(k).unwrap(), perp);
        assert_eq!([of("1m", false), of("1h", false), of("1M", false)], ["1min", "1h", "1Mutc"]);
        assert_eq!([of("1m", true), of("4h", true), of("1d", true)], ["1m", "4H", "1Dutc"]);
    }

    #[test]
    fn reads_what_it_sends() {
        let l = listing(&json!({"symbol":"BTCUSDT","baseCoin":"BTC","quoteCoin":"USDT","priceEndStep":"5","pricePlace":"1","symbolType":"perpetual","symbolStatus":"normal"}), true).unwrap();
        assert_eq!(l.tick, 0.5);
        assert_eq!(listing(&json!({"symbol":"BTCUSDT","pricePrecision":"2","status":"online"}), false).unwrap().tick, 0.01);
        let id = MarketId::parse("BITGET:BTCUSDT").unwrap();
        let q = quote(&id, &json!({"open":"49737.19","symbol":"BTCUSDT","high24h":"50423.04","low24h":"47688","lastPr":"48264.89","baseVolume":"5707.7","ts":"1798448533947"})).unwrap();
        assert!((q.change_pct.unwrap() + 2.96).abs() < 0.01, "{q:?}");
        let t = trade(&json!({"symbol":"BTCUSDT","tradeId":"1521368909296156684","side":"Buy","price":"48268.35","size":"0.000099","ts":"1798448534320"})).unwrap();
        assert_eq!((t.buy, t.key), (true, 1521368909296156684));
        // Its futures' book comes as numbers.
        assert_eq!(levels(&json!([[48242.0, 6.187], [48242.1, 0.0]]), 1.0), [[48242.0, 6.187]]);
        assert_eq!(bars_of(&json!([["5", "1", "2", "0.5", "1.5", "9", "1", "1"], ["9", "1", "2", "0.5", "1.5", "9"]]), 9).len(), 1);
    }
}
