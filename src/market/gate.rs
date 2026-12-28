//! Gate's spot and USDT perpetuals, asked every few seconds: its book comes
//! whole that way, with no changes to follow.

use serde_json::Value;

use super::id::{split_pair, MarketId};
use super::interval::Interval;
use super::liqs::Liq;
use super::quotes::ONE_BY_ONE;
use super::*;

const HOST: &str = "api.gateio.ws";
const PAGE: usize = 998;
/// Trades in one answer.
const PAGED: usize = 1000;
/// It has no bar further back than this many.
const REACH: i64 = 9_990;
pub const NATIVES: &[&str] = &["1m", "5m", "15m", "30m", "1h", "4h", "8h", "1d", "1w", "1M"];

async fn call(m: &Market, path: &str, id: Option<&MarketId>, query: &[(&str, String)]) -> Result<Value> {
    let r = m.ask(HOST, &format!("/api/v4{path}"), query).await?;
    if r.ok() {
        return Ok(r.body);
    }
    match (text(&r.body["label"]), id) {
        ("INVALID_CURRENCY_PAIR" | "CONTRACT_NOT_FOUND" | "INVALID_CURRENCY", Some(id)) => Err(missing(id)),
        (label, _) => Err(MarketError::Upstream(format!("Gate: {label}: {}", text(&r.body["message"])))),
    }
}

pub async fn listings(m: &Market, perp: bool) -> Result<Vec<Listing>> {
    let path = if perp { "/futures/usdt/contracts" } else { "/spot/currency_pairs" };
    Ok(rows(&call(m, path, None, &[]).await?).iter().filter_map(|v| if perp { contract(v) } else { pair(v) }).collect())
}

fn pair(v: &Value) -> Option<Listing> {
    (v["trade_status"] == "tradable").then(|| Listing {
        code: text(&v["id"]).replace('_', ""),
        native: text(&v["id"]).into(),
        base: text(&v["base"]).into(),
        quote: text(&v["quote"]).into(),
        tick: tick_of_decimals(int(&v["precision"]).unwrap_or(8)),
        size: 1.0,
    })
}

fn contract(v: &Value) -> Option<Listing> {
    let name = text(&v["name"]);
    let (base, quote) = name.split_once('_')?;
    (v["in_delisting"] != true).then(|| Listing {
        code: name.replace('_', ""),
        native: name.into(),
        base: base.into(),
        quote: quote.into(),
        tick: num(&v["order_price_round"]).unwrap_or(0.0),
        size: num(&v["quanto_multiplier"]).filter(|x| *x > 0.0).unwrap_or(1.0),
    })
}

/// A spot bar is `[t, quote volume, close, high, low, open, volume, closed]`.
fn spot_bar(v: &Value) -> Option<Bar> {
    bar_at(v, 1000, [0, 5, 3, 4, 2, 6])
}

/// A perpetual's counts contracts, but tells their worth: `sum`.
fn perp_bar(v: &Value, size: f64) -> Option<Bar> {
    Some(Bar {
        t: int(&v["t"])? * 1000,
        o: num(&v["o"])?,
        h: num(&v["h"])?,
        l: num(&v["l"])?,
        c: num(&v["c"])?,
        v: num(&v["v"]).unwrap_or(0.0) * size,
    })
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Page> {
    let l = m.listing(id).await?;
    let key = iv.to_string();
    if id.perp && key == "1M" {
        return months(m, id, &l, end, n).await;
    }
    let name = match key.as_str() {
        "1w" if !id.perp => "7d", // `1w` counts from a Thursday there
        "1M" => "30d",            // a calendar month all the same
        k => k,
    };
    fetch(m, id, &l, iv, name, end, n).await
}

async fn fetch(m: &Market, id: &MarketId, l: &Listing, iv: Interval, name: &str, end: i64, n: usize) -> Result<Page> {
    let now = crate::model::now_ms();
    // A market can go hours without a trade, and has no bar for them.
    let n = n.clamp(100, PAGE);
    let floor = (now - REACH * iv.ms()).max(0);
    if end <= floor {
        return Ok(Page::default());
    }
    let (from, to) = span(iv, end.min(now + 1), n, floor);
    let to = to.min(now).div_euclid(1000);
    let (path, key) = if id.perp { ("/futures/usdt/candlesticks", "contract") } else { ("/spot/candlesticks", "currency_pair") };
    let query = [(key, l.native.clone()), ("interval", name.into()), ("from", from.to_string()), ("to", to.to_string())];
    let v = call(m, path, Some(id), &query).await?;
    let mut bars: Vec<Bar> = rows(&v).iter().filter_map(|r| if id.perp { perp_bar(r, l.size) } else { spot_bar(r) }).collect();
    bars.retain(|b| b.t < end && b.t >= from * 1000);
    // An empty window can be a quiet time as well as one before the market
    // was listed: `base_bars` gives up after a few.
    let next = (from * 1000 > floor).then_some(from * 1000);
    Ok(Page { bars, next })
}

/// What to ask for so as to have `n` bars before `end`: its start in seconds, on
/// the beat of the bars, and its end in ms. `to` with a `limit` is refused past
/// the reach, so both are told; and the end a bar late, as it now and then
/// leaves out the last bar of what is asked, which would be missing where two
/// pages meet.
fn span(iv: Interval, end: i64, n: usize, floor: i64) -> (i64, i64) {
    let mut from = end - 1 - n as i64 * iv.longest_ms();
    if iv.intraday() {
        from = from.div_euclid(iv.ms()) * iv.ms();
    }
    (from.max(floor).div_euclid(1000), end - 1 + iv.longest_ms())
}

/// It has no months of a perpetual: they are made of its days.
async fn months(m: &Market, id: &MarketId, l: &Listing, end: i64, n: usize) -> Result<Page> {
    let day = Interval::parse("1d").expect("a day");
    let g = interval::Grouping { iv: Interval::parse("1M").expect("a month"), clock: interval::Clock::Utc, by_session: false };
    // From the first of a month, so that the oldest is whole.
    let end = end.min(crate::model::now_ms() + 1);
    let days = (n as i64 * 31).clamp(62, PAGE as i64 - 31);
    let first = g.key(end - days * day.ms());
    let page = fetch(m, id, l, day, "1d", end, ((end - first) / day.ms() + 1) as usize).await?;
    let bars: Vec<Bar> = page.bars.into_iter().filter(|b| b.t >= first).collect();
    Ok(Page { next: page.next.map(|_| first), bars: g.group(&bars) })
}

fn quote(id: &MarketId, v: &Value) -> Option<Quote> {
    let last = num(&v["last"])?;
    let open = num(&v["change_percentage"]).filter(|c| *c > -100.0).map(|c| last / (1.0 + c / 100.0));
    let coin = split_pair(&id.code).map_or("", |p| p.1);
    let mut q = Quote::new(id, last, open, coin, crate::model::now_ms());
    q.high = num(&v["high_24h"]);
    q.low = num(&v["low_24h"]);
    q.volume = num(&v[if id.perp { "volume_24h_base" } else { "base_volume" }]);
    Some(q)
}

pub async fn tickers(m: &Market, ids: &[MarketId]) -> Result<Vec<Quote>> {
    let perp = ids[0].perp;
    let (path, key) = if perp { ("/futures/usdt/tickers", "contract") } else { ("/spot/tickers", "currency_pair") };
    let mut natives = Vec::new();
    for id in ids {
        natives.push(m.listing(id).await?.native);
    }
    let answers = if ids.len() <= ONE_BY_ONE {
        let each = ids.iter().zip(&natives).map(async |(id, n)| call(m, path, Some(id), &[(key, n.clone())]).await);
        futures_util::future::join_all(each).await.into_iter().collect::<Result<Vec<_>>>()?
    } else {
        vec![call(m, path, None, &[]).await?]
    };
    let found = answers.iter().flat_map(rows).filter_map(|t| {
        let i = natives.iter().position(|n| t[key] == n.as_str())?;
        quote(&ids[i], t)
    });
    Ok(found.collect())
}

pub async fn depth(m: &Market, id: &MarketId, limit: usize) -> Result<Depth> {
    let l = m.listing(id).await?;
    let (path, key, most) =
        if id.perp { ("/futures/usdt/order_book", "contract", 300) } else { ("/spot/order_book", "currency_pair", 1000) };
    let v = call(m, path, Some(id), &[(key, l.native), ("limit", limit.min(most).to_string())]).await?;
    Ok(take_depth(&v, id.perp.then_some(l.size)))
}

fn take_depth(v: &Value, contract: Option<f64>) -> Depth {
    let side = |k: &str| match contract {
        None => levels(&v[k], 1.0),
        Some(size) => rows(&v[k])
            .iter()
            .filter_map(|l| Some([num(&l["p"])?, tidy_sum(num(&l["s"])? * size)]))
            .filter(|l| l[1] > 0.0)
            .collect(),
    };
    // Seconds with a fraction for perpetuals, else milliseconds.
    let ts = num(&v["current"]).map_or_else(crate::model::now_ms, |t| if t < 1e11 { (t * 1000.0) as i64 } else { t as i64 });
    Depth { ts, bids: side("bids"), asks: side("asks") }
}

pub async fn perp(m: &Market, id: &MarketId) -> Result<Perp> {
    let l = m.listing(id).await?;
    let (query, path) = ([("contract", l.native.clone())], format!("/futures/usdt/contracts/{}", l.native));
    let (ticks, contract) = tokio::join!(call(m, "/futures/usdt/tickers", Some(id), &query), call(m, &path, Some(id), &[]));
    let (ticks, contract) = (ticks?, contract?);
    let t = rows(&ticks).first().ok_or_else(|| missing(id))?;
    Ok(Perp {
        mark: num(&t["mark_price"]),
        index: num(&t["index_price"]),
        funding_rate: num(&t["funding_rate"]),
        next_funding: int(&contract["funding_next_apply"]).map(|s| s * 1000),
        open_interest: num(&t["total_size"]).map(|c| tidy_sum(c * l.size)),
        ..Default::default()
    })
}

/// Open interest at the end of each period, and what share of the period's
/// taken volume was bought.
pub async fn stats(m: &Market, id: &MarketId, period: Interval, limit: usize) -> Result<Vec<(OiPoint, Option<f64>)>> {
    let l = m.listing(id).await?;
    // Two more: it often answers one short, and the newest is still open.
    let query = [("contract", l.native), ("interval", period.to_string()), ("limit", (limit + 2).to_string())];
    let v = call(m, "/futures/usdt/contract_stats", Some(id), &query).await?;
    Ok(rows(&v).iter().filter_map(|r| stat(r, l.size, period.ms())).filter(|s| s.0 .0 <= crate::model::now_ms()).collect())
}

fn stat(v: &Value, size: f64, period: i64) -> Option<(OiPoint, Option<f64>)> {
    // It names a period by its open, and gives what it was at the end.
    let t = int(&v["time"])? * 1000 + period;
    let oi = num(&v["open_interest"]).filter(|x| *x > 0.0)?;
    let (buy, sell) = (num(&v["long_taker_size"]).unwrap_or(0.0), num(&v["short_taker_size"]).unwrap_or(0.0));
    let share = (buy >= 0.0 && sell >= 0.0 && buy + sell > 0.0).then(|| buy / (buy + sell));
    Some(((t, Some(tidy_sum(oi * size)), num(&v["open_interest_usd"])), share))
}

pub async fn open_interest(m: &Market, id: &MarketId, iv: Interval, limit: usize) -> Result<(String, Vec<OiPoint>)> {
    let periods = ["5m", "15m", "30m", "1h", "4h", "1d"].map(|p| (p, p));
    let (period, _) = oi_period(iv, &periods);
    let got = stats(m, id, Interval::parse(period).expect("a period"), limit.min(500)).await?;
    Ok((period.into(), got.into_iter().map(|s| s.0).collect()))
}

/// The newest thousand trades, or those before the one at `before`, its time
/// and number.
pub async fn trades(m: &Market, id: &MarketId, before: Option<(i64, i64)>) -> Result<Vec<Trade>> {
    let l = m.listing(id).await?;
    let (path, key) = if id.perp { ("/futures/usdt/trades", "contract") } else { ("/spot/trades", "currency_pair") };
    // Asked for by number, a perpetual's end some minutes back; by time they
    // go on. A second can hold more than one answer does.
    for page in 0..5 {
        let mut query = vec![(key, l.native.clone()), ("limit", PAGED.to_string())];
        if let Some((t, _)) = before {
            query.push(("to", (t.div_euclid(1000) + 1).to_string()));
            query.push(if id.perp { ("offset", (page * PAGED).to_string()) } else { ("page", (page + 1).to_string()) });
        }
        let v = call(m, path, Some(id), &query).await?;
        let mut got = take_trades(&v, id.perp.then_some(l.size));
        got.retain(|t| before.is_none_or(|b| t.key < b.1));
        if !got.is_empty() || rows(&v).len() < PAGED {
            return Ok(got);
        }
    }
    Err(MarketError::Upstream("Gate: too many trades in one second".into()))
}

fn take_trades(v: &Value, contract: Option<f64>) -> Vec<Trade> {
    let one = |r: &Value| {
        let ms = num(&r["create_time_ms"])?;
        let (qty, buy) = match contract {
            None => (num(&r["amount"])?, r["side"] == "buy"),
            Some(size) => {
                let contracts = num(&r["size"])?; // below zero when sold
                (tidy_sum(contracts.abs() * size), contracts > 0.0)
            }
        };
        // A perpetual's `create_time_ms` is in seconds, with a fraction.
        let t = if ms < 1e11 { (ms * 1000.0).round() } else { ms } as i64;
        Some(Trade { t, price: num(&r["price"])?, qty, buy, key: int(&r["id"])? })
    };
    // Those between two accounts of one owner never met the book.
    rows(v).iter().filter(|r| r["is_internal"] != true).filter_map(one).filter(|t| t.qty > 0.0).collect()
}

/// The liquidations of the last minute.
pub async fn liqs(m: &Market, id: &MarketId) -> Result<Vec<Liq>> {
    let l = m.listing(id).await?;
    let from = crate::model::now_ms() / 1000 - 60;
    let query = [("contract", l.native), ("from", from.to_string()), ("limit", "1000".into())];
    Ok(take_liqs(&call(m, "/futures/usdt/liq_orders", Some(id), &query).await?, l.size))
}

fn take_liqs(v: &Value, size: f64) -> Vec<Liq> {
    rows(v)
        .iter()
        .filter_map(|r| {
            // The order that closed it: a long is sold, below zero.
            let order = num(&r["order_size"]).filter(|s| *s != 0.0)?;
            Some(Liq { t: int(&r["time"])? * 1000, price: num(&r["fill_price"])?, qty: tidy_sum(order.abs() * size), long: order < 0.0 })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn pages_meet_and_overlap() {
        let minute = Interval::parse("1m").unwrap();
        for second in [0, 1, 17, 59] {
            let end = 1_798_450_440_000 + second * 1000;
            let (from, to) = span(minute, end, PAGE, 0);
            assert!(from % 60 == 0 && (to / 60_000 - from / 60) < 1000, "within what one answer holds");
            // The page before ends where this one starts, asked a bar further.
            let (_, before) = span(minute, from * 1000, PAGE, 0);
            assert_eq!(before / 60_000, from / 60);
        }
        assert_eq!(span(minute, 10_000_000_000, PAGE, 9_999_990_000).0, 9_999_990);
    }

    #[test]
    fn reads_both_kinds_of_bar() {
        let b = spot_bar(&v(r#"["1798416000","263172357.00550820","48009.5","49444.7","47685.5","49280.6","5432.59581300","false"]"#)).unwrap();
        assert_eq!(b, Bar { t: 1798416000000, o: 49280.6, h: 49444.7, l: 47685.5, c: 48009.5, v: 5432.595813 });
        let b = perp_bar(&v(r#"{"o":"49254.4","v":287509145,"t":1798416000,"c":"47984","l":"47650.1","h":"49425","sum":"1392773464.2"}"#), 0.0001).unwrap();
        assert_eq!((b.o, b.c, b.v.round()), (49254.4, 47984.0, 28751.0));
    }

    #[test]
    fn reads_books_in_coins() {
        let d = take_depth(&v(r#"{"current":1798445890.514,"asks":[{"s":21631,"p":"47984"}],"bids":[{"s":"5482","p":"47983.9"}]}"#), Some(0.0001));
        assert_eq!(d, Depth { ts: 1798445890514, bids: vec![[47983.9, 0.5482]], asks: vec![[47984.0, 2.1631]] });
        let d = take_depth(&v(r#"{"current":1798445888571,"asks":[["48009.5","0.010813"]],"bids":[]}"#), None);
        assert_eq!((d.ts, d.asks), (1798445888571, vec![[48009.5, 0.010813]]));
    }

    #[test]
    fn reads_trades_of_both() {
        let t = take_trades(&v(r#"[{"id":"245581424","create_time_ms":"1798445879449.881000","side":"buy","amount":"0.474124","price":"47999.3"}]"#), None);
        assert_eq!(t, [Trade { t: 1798445879449, price: 47999.3, qty: 0.474124, buy: true, key: 245581424 }]);
        let t = take_trades(&v(r#"[{"id":960403395,"create_time_ms":1798445889.667,"size":-582,"price":"47984"},{"id":1,"create_time_ms":1.5,"size":1,"price":"1","is_internal":true}]"#), Some(0.0001));
        assert_eq!(t, [Trade { t: 1798445889667, price: 47984.0, qty: 0.0582, buy: false, key: 960403395 }]);
    }

    #[test]
    fn reads_the_day_and_the_lists() {
        let id = MarketId::parse("GATE:BTCUSDT").unwrap();
        let q = quote(&id, &v(r#"{"currency_pair":"BTC_USDT","last":"48009.5","change_percentage":"-3.23","base_volume":"12987.5","high_24h":"50417.9","low_24h":"47685.5"}"#)).unwrap();
        assert!((q.prev_close.unwrap() - 49611.97).abs() < 0.01 && (q.change_pct.unwrap() + 3.23).abs() < 1e-9);
        let l = pair(&v(r#"{"id":"BTC_USDT","base":"BTC","quote":"USDT","precision":1,"trade_status":"tradable"}"#)).unwrap();
        assert_eq!((l.code.as_str(), l.native.as_str(), l.tick), ("BTCUSDT", "BTC_USDT", 0.1));
        let l = contract(&v(r#"{"name":"BTC_USDT","order_price_round":"0.1","quanto_multiplier":"0.0001","in_delisting":false}"#)).unwrap();
        assert_eq!((l.tick, l.size), (0.1, 0.0001));
        assert!(contract(&v(r#"{"name":"X_USDT","in_delisting":true}"#)).is_none());
    }

    #[test]
    fn stamps_open_interest_with_the_end_of_its_period() {
        let ((t, oi, value), share) = stat(&v(r#"{"time":1798448100,"open_interest":873377532,"open_interest_usd":4209557431.4,"long_taker_size":480889,"short_taker_size":3364562}"#), 0.0001, 300_000).unwrap();
        assert_eq!((t, oi.unwrap().round(), value), (1798448400000, 87338.0, Some(4209557431.4)));
        assert!((share.unwrap() - 0.12505).abs() < 1e-4);
    }

    #[test]
    fn reads_liquidations_in_coins() {
        let got = take_liqs(&v(r#"[{"contract":"BTC_USDT","size":"-159","order_size":"159","fill_price":"48264.8","time":1798447847},
            {"contract":"BTC_USDT","size":"29","order_size":"-29","fill_price":"48153.7","time":1798447806}]"#), 0.0001);
        assert_eq!(got, [
            Liq { t: 1798447847000, price: 48264.8, qty: 0.0159, long: false }, // bought back: it was short
            Liq { t: 1798447806000, price: 48153.7, qty: 0.0029, long: true },
        ]);
    }
}
