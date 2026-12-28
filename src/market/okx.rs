//! OKX's spot and USDT perpetuals ("swaps"), whose sizes are in contracts.

use serde_json::Value;

use super::book::{changes, Change, Follows};
use super::id::{split_pair, MarketId};
use super::interval::Interval;
use super::liqs::Liq;
use super::mux::Endpoint;
use super::quotes::ONE_BY_ONE;
use super::stream::Channel;
use super::*;

const HOST: &str = "www.okx.com";
pub const NATIVES: &[&str] = &["1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "12h", "1d", "1w", "1M"];

async fn call(m: &Market, path: &str, id: Option<&MarketId>, query: &[(&str, String)]) -> Result<Value> {
    let mut r = m.ask(HOST, &format!("/api/v5/{path}"), query).await?;
    match (text(&r.body["code"]), id) {
        ("0", _) => Ok(r.body["data"].take()),
        ("50011" | "50013", _) => Err(m.up.throttled(HOST, 429, None)),
        ("51001", Some(id)) => Err(missing(id)),
        (code, _) => Err(MarketError::Upstream(format!("OKX: {code} {}", text(&r.body["msg"])))),
    }
}

pub async fn listings(m: &Market, perp: bool) -> Result<Vec<Listing>> {
    let kind = if perp { "SWAP" } else { "SPOT" };
    let v = call(m, "public/instruments", None, &[("instType", kind.into())]).await?;
    Ok(rows(&v).iter().filter_map(|i| listing(i, perp)).collect())
}

fn listing(v: &Value, perp: bool) -> Option<Listing> {
    let native = text(&v["instId"]);
    let mut parts = native.split('-');
    let (base, quote) = (parts.next()?, parts.next()?);
    // The swaps settled in coins, or in USDC, are other markets.
    if v["state"] != "live" || perp && (v["ctType"] != "linear" || quote != "USDT") {
        return None;
    }
    let size = if perp { num(&v["ctVal"])? * num(&v["ctMult"]).unwrap_or(1.0) } else { 1.0 };
    Some(Listing {
        code: format!("{base}{quote}"),
        native: native.into(),
        base: base.into(),
        quote: quote.into(),
        tick: num(&v["tickSz"]).unwrap_or(0.0),
        size,
    })
}

/// Its name for a bar size: those of 6 hours and more open at midnight in
/// Hong Kong unless told `utc`.
fn size_name(iv: Interval) -> String {
    let key = iv.to_string();
    match key.as_str() {
        "6h" | "12h" | "1d" | "1w" | "1M" => format!("{}utc", key.replace('h', "H").replace('d', "D").replace('w', "W")),
        _ => key.replace('h', "H"),
    }
}

/// `[t, o, h, l, c, volume, volume in coins, in the quote coin, confirmed]`,
/// a swap's volume in contracts.
fn bar(v: &Value, perp: bool) -> Option<Bar> {
    bar_at(v, 1, [0, 1, 2, 3, 4, if perp { 6 } else { 5 }])
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, end: i64, n: usize) -> Result<Page> {
    let l = m.listing(id).await?;
    let ask = async |path: &str, most: usize| {
        let n = n.clamp(1, most);
        // `after` is older than, not the one at it.
        let query = [("instId", l.native.clone()), ("bar", size_name(iv)), ("after", end.to_string()), ("limit", n.to_string())];
        let v = call(m, path, Some(id), &query).await?;
        Ok::<_, MarketError>((rows(&v).iter().rev().filter_map(|r| bar(r, id.perp)).collect::<Vec<_>>(), n))
    };
    // The newest 1440 bars; further back, or at their end, the archive.
    if end > crate::model::now_ms() - 1400 * iv.ms() {
        let (bars, asked) = ask("market/candles", 300).await?;
        if bars.len() >= asked {
            return Ok(Page::counted(bars, asked));
        }
        if let Some(first) = bars.first() {
            return Ok(Page { next: Some(first.t), bars });
        }
    }
    let (bars, asked) = ask("market/history-candles", 100).await?;
    Ok(Page::counted(bars, asked))
}

fn quote(id: &MarketId, v: &Value) -> Option<Quote> {
    let coin = split_pair(&id.code).map_or("", |p| p.1);
    let mut q = Quote::new(id, num(&v["last"])?, num(&v["open24h"]), coin, int(&v["ts"])?);
    (q.high, q.low) = (num(&v["high24h"]), num(&v["low24h"]));
    // In coins: for spot that is `vol24h`, `volCcy24h` being its worth.
    q.volume = num(&v[if id.perp { "volCcy24h" } else { "vol24h" }]);
    Some(q)
}

pub async fn tickers(m: &Market, ids: &[MarketId]) -> Result<Vec<Quote>> {
    let perp = ids[0].perp;
    let mut natives = Vec::new();
    for id in ids {
        natives.push(m.listing(id).await?.native);
    }
    let answers = if ids.len() <= ONE_BY_ONE {
        let each = ids.iter().zip(&natives).map(async |(id, n)| call(m, "market/ticker", Some(id), &[("instId", n.clone())]).await);
        futures_util::future::join_all(each).await.into_iter().collect::<Result<Vec<_>>>()?
    } else {
        vec![call(m, "market/tickers", None, &[("instType", if perp { "SWAP" } else { "SPOT" }.into())]).await?]
    };
    let found = answers.iter().flat_map(rows).filter_map(|t| {
        let i = natives.iter().position(|n| t["instId"] == n.as_str())?;
        quote(&ids[i], t)
    });
    Ok(found.collect())
}

pub async fn depth(m: &Market, id: &MarketId, limit: usize) -> Result<Depth> {
    let l = m.listing(id).await?;
    let v = call(m, "market/books", Some(id), &[("instId", l.native), ("sz", limit.min(400).to_string())]).await?;
    let d = &v[0];
    Ok(Depth { ts: int(&d["ts"]).unwrap_or(0), bids: levels(&d["bids"], l.size), asks: levels(&d["asks"], l.size) })
}

pub async fn perp(m: &Market, id: &MarketId) -> Result<Perp> {
    let l = m.listing(id).await?;
    let inst = || ("instId", l.native.clone());
    let index = l.native.trim_end_matches("-SWAP").to_string();
    let index = [("instId", index)];
    let (query, swap) = ([inst()], [("instType", "SWAP".to_string()), inst()]);
    let (rate, mark, index, oi) = tokio::join!(
        call(m, "public/funding-rate", Some(id), &query),
        call(m, "public/mark-price", Some(id), &swap),
        call(m, "market/index-tickers", None, &index),
        call(m, "public/open-interest", Some(id), &swap)
    );
    let (rate, mark, oi) = (rate?, mark?, oi?);
    Ok(Perp {
        mark: num(&mark[0]["markPx"]),
        index: index.ok().and_then(|i| num(&i[0]["idxPx"])),
        funding_rate: num(&rate[0]["fundingRate"]),
        next_funding: int(&rate[0]["fundingTime"]),
        open_interest: num(&oi[0]["oiCcy"]),
        open_interest_value: num(&oi[0]["oiUsd"]),
        ..Default::default()
    })
}

pub async fn open_interest(m: &Market, id: &MarketId, iv: Interval, limit: usize) -> Result<(String, Vec<OiPoint>)> {
    let l = m.listing(id).await?;
    let periods = [
        ("5m", "5m"), ("15m", "15m"), ("30m", "30m"), ("1h", "1H"), ("2h", "2H"),
        ("4h", "4H"), ("6h", "6Hutc"), ("12h", "12Hutc"), ("1d", "1Dutc"),
    ];
    let (period, theirs) = oi_period(iv, &periods);
    let mut out: Vec<OiPoint> = Vec::new();
    // A hundred at a time, back from the newest.
    while out.len() < limit {
        let mut query = vec![("instId", l.native.clone()), ("period", theirs.into()), ("limit", (limit - out.len()).min(100).to_string())];
        if let Some(oldest) = out.last() {
            query.push(("end", oldest.0.to_string()));
        }
        let v = call(m, "rubik/stat/contracts/open-interest-history", Some(id), &query).await?;
        let page: Vec<OiPoint> = rows(&v)
            .iter()
            .filter_map(|r| Some((int(&r[0])?, num(&r[2]), num(&r[3]))))
            .filter(|p: &OiPoint| out.last().is_none_or(|l| p.0 < l.0))
            .collect();
        if page.is_empty() {
            break;
        }
        out.extend(page);
    }
    Ok((period.into(), out))
}

fn trade(v: &Value, size: f64) -> Option<Trade> {
    Some(Trade {
        t: int(&v["ts"])?,
        price: num(&v["px"])?,
        qty: tidy_sum(num(&v["sz"])? * size),
        buy: v["side"] == "buy",
        key: int(&v["tradeId"])?,
    })
}

/// The newest trades, or the hundred before the one numbered `before`.
pub async fn trades(m: &Market, id: &MarketId, before: Option<i64>) -> Result<Vec<Trade>> {
    let l = m.listing(id).await?;
    let v = match before {
        None => call(m, "market/trades", Some(id), &[("instId", l.native), ("limit", "500".into())]).await?,
        Some(b) => {
            // Twenty in two seconds.
            m.up.pace(HOST, "trades", std::time::Duration::from_millis(110)).await;
            let query = [("instId", l.native), ("type", "1".into()), ("after", b.to_string()), ("limit", "100".into())];
            call(m, "market/history-trades", Some(id), &query).await?
        }
    };
    Ok(rows(&v).iter().filter_map(|t| trade(t, l.size)).collect())
}

/// The liquidations of the last minutes. Its stream has those of every swap
/// at once, so one market's are asked for.
pub async fn liqs(m: &Market, id: &MarketId) -> Result<Vec<Liq>> {
    let l = m.listing(id).await?;
    let family = l.native.trim_end_matches("-SWAP").to_string();
    let query = [("instType", "SWAP".to_string()), ("uly", family), ("state", "filled".into()), ("limit", "100".into())];
    Ok(take_liqs(&call(m, "public/liquidation-orders", Some(id), &query).await?, &l.native, l.size))
}

fn take_liqs(v: &Value, native: &str, size: f64) -> Vec<Liq> {
    let one = |d: &Value| {
        // Accounts of one-way positions say `net`: then the order's side.
        let long = match text(&d["posSide"]) {
            "long" => true,
            "short" => false,
            _ => d["side"] == "sell",
        };
        Some(Liq { t: int(&d["ts"])?, price: num(&d["bkPx"])?, qty: tidy_sum(num(&d["sz"])? * size), long })
    };
    rows(v).iter().filter(|r| r["instId"] == native).flat_map(|r| rows(&r["details"])).filter_map(one).collect()
}

pub fn channel(native: &str, what: &Channel) -> Option<(Endpoint, String)> {
    let (at, name) = match what {
        Channel::Bars(iv) => (Endpoint::OkxBusiness, format!("candle{}", size_name(*iv))),
        Channel::Depth => (Endpoint::OkxPublic, "books".into()),
        Channel::Trades => (Endpoint::OkxPublic, "trades".into()),
        Channel::Quote => (Endpoint::OkxPublic, "tickers".into()),
        Channel::Liqs => return None,
    };
    Some((at, format!("{name}|{native}")))
}

pub fn take_bars(v: &Value, perp: bool) -> Vec<(Bar, bool)> {
    rows(&v["data"]).iter().filter_map(|r| Some((bar(r, perp)?, r[8] == "1"))).collect()
}

pub fn take_book(v: &Value, size: f64) -> Option<Change> {
    let d = &v["data"][0];
    let follows = if v["action"] == "snapshot" { Follows::Snapshot } else { Follows::Prev(int(&d["prevSeqId"])?) };
    Some(Change { follows, last: int(&d["seqId"])?, ts: int(&d["ts"])?, bids: changes(&d["bids"], size), asks: changes(&d["asks"], size) })
}

pub fn take_trades(v: &Value, size: f64) -> Vec<Trade> {
    rows(&v["data"]).iter().filter_map(|t| trade(t, size)).collect()
}

pub fn take_quote(v: &Value, id: &MarketId) -> Option<Quote> {
    quote(id, &v["data"][0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn names_sizes_on_utc_days() {
        let of = |k: &str| size_name(Interval::parse(k).unwrap());
        assert_eq!(["1m", "4h", "12h", "1d", "1w", "1M"].map(of), ["1m", "4H", "12Hutc", "1Dutc", "1Wutc", "1Mutc"]);
        assert_eq!(channel("BTC-USDT", &Channel::Depth).unwrap(), (Endpoint::OkxPublic, "books|BTC-USDT".into()));
    }

    #[test]
    fn lists_usdt_swaps_with_their_contract() {
        let l = listing(&v(r#"{"instId":"BTC-USDT-SWAP","ctVal":"0.01","ctMult":"1","ctType":"linear","state":"live","tickSz":"0.1","baseCcy":""}"#), true).unwrap();
        assert_eq!((l.code.as_str(), l.base.as_str(), l.size, l.tick), ("BTCUSDT", "BTC", 0.01, 0.1));
        assert!(listing(&v(r#"{"instId":"BTC-USD-SWAP","ctVal":"100","ctType":"inverse","state":"live"}"#), true).is_none());
        assert_eq!(listing(&v(r#"{"instId":"ETH-BTC","state":"live","tickSz":"0.00001"}"#), false).unwrap().quote, "BTC");
    }

    #[test]
    fn volumes_are_in_coins() {
        let swap = v(r#"["1789948800000","81144.3","87374.3","80822.4","86589.1","14727400.09","147274.0009","12420217038.05557","1"]"#);
        assert_eq!(bar(&swap, true).unwrap().v, 147274.0009);
        let spot = v(r#"["1798444800000","48008.2","48025.9","47920.1","47999.6","111.71016927","5359049.604995386","5359049.6","0"]"#);
        assert_eq!(bar(&spot, false).unwrap().v, 111.71016927);
        let id = MarketId::parse("OKX:BTCUSDT.P").unwrap();
        let q = quote(&id, &v(r#"{"last":"47981.9","open24h":"49653.4","high24h":"50440","low24h":"47650","volCcy24h":"135505.343","vol24h":"13550534.3","ts":"1798445883366"}"#)).unwrap();
        assert_eq!((q.volume, q.ts), (Some(135505.343), 1798445883366));
        let t = trade(&v(r#"{"tradeId":"3362036968","px":"47982","sz":"5","side":"sell","ts":"1798445883947"}"#), 0.01).unwrap();
        assert_eq!(t, Trade { t: 1798445883947, price: 47982.0, qty: 0.05, buy: false, key: 3362036968 });
    }

    #[test]
    fn reads_its_stream() {
        let c = take_book(&json!({"arg":{"channel":"books","instId":"X"},"action":"update","data":[{"asks":[["2","100","0","1"]],"bids":[["1","0","0","0"]],"ts":"5","prevSeqId":7,"seqId":9}]}), 0.01).unwrap();
        assert_eq!((c.follows, c.last, c.asks, c.bids), (Follows::Prev(7), 9, vec![[2.0, 1.0]], vec![[1.0, 0.0]]));
        assert_eq!(take_book(&json!({"action":"snapshot","data":[{"ts":"5","prevSeqId":-1,"seqId":9}]}), 1.0).unwrap().follows, Follows::Snapshot);
        let k = take_bars(&json!({"data":[["60000","1","3","0.5","2","9","90","180","1"]]}), false);
        assert_eq!(k, [(Bar { t: 60000, o: 1.0, h: 3.0, l: 0.5, c: 2.0, v: 9.0 }, true)]);
    }

    #[test]
    fn reads_liquidations_of_the_market_asked() {
        let got = take_liqs(&json!([
            {"instId":"BTC-USDT-SWAP","details":[{"side":"sell","posSide":"long","bkPx":"48000","sz":"13","ts":"1798448000000"},
                                                 {"side":"buy","posSide":"net","bkPx":"48100","sz":"2","ts":"1798448000001"}]},
            {"instId":"BTC-USDT-270326","details":[{"side":"sell","posSide":"long","bkPx":"1","sz":"1","ts":"1"}]}]), "BTC-USDT-SWAP", 0.01);
        assert_eq!(got, [
            Liq { t: 1798448000000, price: 48000.0, qty: 0.13, long: true },
            Liq { t: 1798448000001, price: 48100.0, qty: 0.02, long: false },
        ]);
    }
}
