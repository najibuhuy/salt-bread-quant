//! Finds markets by code or name over every exchange at once.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use serde::Serialize;
use serde_json::{json, Value};

use super::id::{catalog, from_yahoo, quote_rank, venue_of, Crypto, Kind, MarketId, CRYPTO};
use super::{mock, rows, text, Market, MarketError, Result};

/// A source that hasn't answered by now is left out this time; its answer is
/// kept for the next.
const PATIENCE: Duration = Duration::from_millis(3500);
/// Coins first where nothing else tells two pairs apart.
const MAJORS: [&str; 12] = ["BTC", "ETH", "SOL", "BNB", "XRP", "DOGE", "ADA", "TRX", "AVAX", "LINK", "TON", "SUI"];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hit {
    pub id: String,
    pub code: String,
    pub name: String,
    pub exchange: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub delayed: bool,
}

impl Hit {
    fn new(id: &MarketId, name: String, kind: Kind) -> Self {
        let delayed = id.yahoo().is_some_and(|s| s.delay_secs > 0);
        Self { id: id.to_string(), code: id.label(), name, exchange: id.ex.to_string(), kind, delayed }
    }
}

/// How well a market answers the question; lower is better, none is no match.
fn rank(q: &str, code: &str, base: Option<&str>, name: &str) -> Option<usize> {
    let plain = |s: &str| s.to_ascii_uppercase().replace(['/', '-', '_', ' ', '.'], "");
    let (want, code_) = (plain(q), plain(code));
    if want.is_empty() {
        return Some(3);
    }
    let name = name.to_uppercase();
    let q = q.trim().to_uppercase();
    if code_ == want || base == Some(want.as_str()) {
        Some(0)
    } else if code_.starts_with(&want) {
        Some(2)
    } else if name.starts_with(&q) || name.split([' ', '/', '(']).any(|w| w.starts_with(&q)) {
        Some(3)
    } else if code_.contains(&want) || (q.len() > 2 && name.contains(&q)) {
        Some(4)
    } else {
        None
    }
}

impl Market {
    /// Markets matching `q`, best first, of one exchange when `ex` names it.
    pub async fn search(self: &Arc<Self>, q: &str, ex: Option<&str>, limit: usize) -> Result<Vec<Hit>> {
        let q: String = q.trim().chars().filter(|c| !c.is_control()).take(48).collect();
        // `BINANCE:BTC` names the exchange itself.
        let (q, ex) = match (q.split_once(':'), ex) {
            (Some((e, rest)), None) => (rest.to_string(), Some(e.to_string())),
            _ => (q.clone(), ex.map(str::to_string)),
        };
        let ex = match ex.map(|e| e.trim().to_uppercase()).filter(|e| !e.is_empty() && e != "ALL") {
            None => None,
            // Aliases as ids have them (NASDAQ is US).
            Some(e) => Some(canonical(&e).ok_or_else(|| MarketError::Bad(format!("unknown exchange {e:?}")))?),
        };
        let limit = limit.clamp(1, 200);
        let mut found: Vec<([usize; 5], Hit)> = Vec::new();

        let exchanges: Vec<Crypto> = CRYPTO.into_iter().filter(|c| ex.is_none_or(|e| e == c.prefix())).collect();
        let lists = join_all(exchanges.iter().flat_map(|c| {
            [false, true].into_iter().filter(|p| !p || c.has_perps()).map(|perp| {
                let (m, c) = (self.clone(), *c);
                // On its own, so that running out of patience doesn't stop it.
                let task = tokio::spawn(async move { m.listings(c, perp).await });
                async move { (c, perp, tokio::time::timeout(PATIENCE, task).await) }
            })
        }));
        let wants_yahoo = ex.is_none_or(|e| MarketId::parse(&format!("{e}:X")).map_or(true, |id| id.crypto().is_none()));
        let yahoo = async {
            if self.mock || q.is_empty() || !wants_yahoo {
                return Vec::new();
            }
            let (m, q) = (self.clone(), q.clone());
            let task = tokio::spawn(async move { m.search_yahoo(&q, ex).await });
            match tokio::time::timeout(PATIENCE, task).await {
                Ok(Ok(Ok(hits))) => hits,
                Ok(Ok(Err(e))) => {
                    tracing::debug!("market: search: {e}");
                    Vec::new()
                }
                _ => Vec::new(),
            }
        };
        let (lists, yahoo) = tokio::join!(lists, yahoo);

        for (c, perp, list) in &lists {
            let Ok(Ok(Ok(list))) = list else { continue };
            let place = CRYPTO.iter().position(|x| x == c).unwrap_or(9);
            for l in list.values() {
                let id = MarketId { ex: c.prefix(), code: l.code.clone(), perp: *perp };
                let coin = coin_name(&l.base);
                let name = format!("{} / {}{}", coin.unwrap_or(&l.base), l.quote, if *perp { " Perpetual" } else { "" });
                let Some(r) = rank(&q, &l.code, Some(&l.base), &name) else { continue };
                let major = MAJORS.iter().position(|m| *m == l.base).unwrap_or(MAJORS.len());
                let kind = if *perp { Kind::Perp } else { Kind::Crypto };
                // `SOL` is the coin before the share, `T` the share before the coin.
                let class = if major < MAJORS.len() { 0 } else { 2 };
                found.push(([r, class, quote_rank(&l.quote), major, place * 2 + usize::from(*perp)], Hit::new(&id, name, kind)));
            }
        }
        for (i, h) in yahoo.into_iter().enumerate() {
            let r = rank(&q, &h.code, None, &h.name).unwrap_or(4);
            found.push(([r, 1, 0, 0, i], h));
        }
        let fixed: Vec<(MarketId, String, Kind)> = if self.mock { mock::stocks().collect() } else { catalog().collect() };
        for (i, (id, name, kind)) in fixed.into_iter().enumerate() {
            if ex.is_some_and(|e| e != id.ex) || (ex.is_none() && id.ex == "TVC" && i > 0 && q.is_empty()) {
                continue;
            }
            if let Some(r) = rank(&q, &id.code, None, &name) {
                found.push(([r, 1, 1, 0, i], Hit::new(&id, name, kind)));
            }
        }
        // A pair of currencies Yahoo has whether or not its search knows it.
        let pair = q.to_uppercase().replace('/', "");
        if pair.len() == 6 && ex.is_none_or(|e| e == "FX") && CURRENCIES.contains(&&pair[..3]) && CURRENCIES.contains(&&pair[3..]) {
            let id = MarketId { ex: "FX", code: pair.clone(), perp: false };
            found.push(([0; 5], Hit::new(&id, format!("{}/{}", &pair[..3], &pair[3..]), Kind::Forex)));
        }

        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
        let mut seen = HashSet::new();
        Ok(found.into_iter().map(|f| f.1).filter(|h| seen.insert(h.id.clone())).take(limit).collect())
    }

    async fn search_yahoo(&self, q: &str, ex: Option<&'static str>) -> Result<Vec<Hit>> {
        let key = q.to_uppercase();
        let ask = |q: String| async move {
            self.values
                .get(&format!("search|{}", q.to_uppercase()), Duration::from_secs(1800), || async {
                    let query = [("q", q.clone()), ("quotesCount", "20".into()), ("newsCount", "0".into()), ("listsCount", "0".into())];
                    let r = self.ask("query2.finance.yahoo.com", "/v1/finance/search", &query).await?;
                    if !r.ok() {
                        return Err(MarketError::Upstream(format!("Yahoo's search failed (HTTP {})", r.status)));
                    }
                    Ok(Arc::new(r.body))
                })
                .await
        };
        let mut hits = parse_search(&*ask(key.clone()).await?);
        // `BBCA` finds a dozen others first: the exchange asked for by suffix.
        let suffix = ex.and_then(venue_of).map(|v| v.suffix).filter(|s| !s.is_empty() && !key.contains(' ') && !key.ends_with(s));
        if let Some(s) = suffix {
            if let Ok(more) = ask(format!("{key}{s}")).await {
                hits.splice(0..0, parse_search(&more));
            }
        }
        hits.retain(|h| ex.is_none_or(|e| e == h.exchange));
        Ok(hits)
    }
}

/// An exchange's prefix as ids write it.
fn canonical(ex: &str) -> Option<&'static str> {
    ["BTCUSDT", "EURUSD", "XAUUSD", "ES", "SPX", "VIX", "DXY"]
        .iter()
        .find_map(|code| MarketId::parse(&format!("{ex}:{code}")).ok())
        .map(|id| id.ex)
}

fn coin_name(base: &str) -> Option<&'static str> {
    static NAMES: std::sync::OnceLock<HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| mock::coin_names().collect()).get(base).copied()
}

const CURRENCIES: [&str; 34] = [
    "USD", "EUR", "GBP", "JPY", "IDR", "AUD", "NZD", "CAD", "CHF", "CNY", "CNH", "HKD", "SGD", "MYR", "THB", "PHP",
    "VND", "KRW", "TWD", "INR", "SAR", "AED", "TRY", "ZAR", "BRL", "MXN", "SEK", "NOK", "DKK", "PLN", "CZK", "HUF",
    "ILS", "RUB",
];

fn parse_search(body: &Value) -> Vec<Hit> {
    rows(&body["quotes"])
        .iter()
        .filter(|r| r["isYahooFinance"].as_bool() != Some(false))
        .filter_map(|r| {
            let quote_type = text(&r["quoteType"]);
            let kind = match quote_type {
                "EQUITY" => Kind::Stock,
                "ETF" => Kind::Etf,
                "MUTUALFUND" => Kind::Fund,
                "INDEX" => Kind::Index,
                "CURRENCY" => Kind::Forex,
                "FUTURE" => Kind::Future,
                // Yahoo's coins are averages; the exchanges' own are listed.
                _ => return None,
            };
            let id = from_yahoo(text(&r["symbol"]), text(&r["exchange"]), quote_type);
            // One the id rules refuse can't be opened either.
            let id = MarketId::parse(&id.to_string()).ok()?;
            let name = [&r["longname"], &r["shortname"]].into_iter().map(text).find(|n| !n.is_empty()).unwrap_or(&id.code);
            let kind = if id.ex == "CMD" { Kind::Commodity } else { kind };
            Some(Hit::new(&id, name.to_string(), kind))
        })
        .collect()
}

pub fn answer(hits: Vec<Hit>) -> Value {
    json!({ "results": hits })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_code_before_name() {
        assert_eq!(rank("BTCUSDT", "BTCUSDT", Some("BTC"), "Bitcoin / USDT"), Some(0));
        assert_eq!(rank("btc/usdt", "BTCUSDT", Some("BTC"), "Bitcoin / USDT"), Some(0));
        assert_eq!(rank("btc", "BTCUSDT", Some("BTC"), "Bitcoin / USDT"), Some(0));
        assert_eq!(rank("bitc", "BTCUSDT", Some("BTC"), "Bitcoin / USDT"), Some(3));
        assert_eq!(rank("central asia", "BBCA", None, "Bank Central Asia Tbk"), Some(4));
        assert_eq!(rank("zzz", "BTCUSDT", Some("BTC"), "Bitcoin / USDT"), None);
    }

    #[test]
    fn reads_yahoo() {
        let hits = parse_search(&json!({ "quotes": [
            {"symbol": "BBCA.JK", "exchange": "JKT", "quoteType": "EQUITY", "longname": "PT Bank Central Asia Tbk", "isYahooFinance": true},
            {"symbol": "BTC-USD", "exchange": "CCC", "quoteType": "CRYPTOCURRENCY", "shortname": "Bitcoin USD"},
            {"symbol": "SPY", "exchange": "PCX", "quoteType": "ETF", "shortname": "SPDR S&P 500"},
            {"symbol": "GC=F", "exchange": "CMX", "quoteType": "FUTURE", "shortname": "Gold"},
            {"index": "x", "isYahooFinance": false, "name": "a private company"},
        ]}));
        let got: Vec<(&str, Kind, bool)> = hits.iter().map(|h| (h.id.as_str(), h.kind, h.delayed)).collect();
        assert_eq!(got, [("IDX:BBCA", Kind::Stock, true), ("US:SPY", Kind::Etf, false), ("CMD:XAUUSD", Kind::Commodity, true)]);
    }

    #[tokio::test]
    async fn finds_offline() {
        let m = Market::new(true).unwrap();
        let first = |q: &'static str, ex: Option<&'static str>| {
            let m = m.clone();
            async move { m.search(q, ex, 10).await.unwrap().first().map(|h| h.id.clone()) }
        };
        assert_eq!(first("btc", None).await.as_deref(), Some("BINANCE:BTCUSDT"));
        assert_eq!(first("btcusdt", Some("okx")).await.as_deref(), Some("OKX:BTCUSDT"));
        assert_eq!(first("BYBIT:eth", None).await.as_deref(), Some("BYBIT:ETHUSDT"));
        assert_eq!(first("bbca", None).await.as_deref(), Some("IDX:BBCA"));
        assert_eq!(first("eur/usd", None).await.as_deref(), Some("FX:EURUSD"));
        assert_eq!(first("gold", None).await.as_deref(), Some("CMD:XAUUSD"));
        assert_eq!(first("apple", Some("NASDAQ")).await.as_deref(), Some("US:AAPL"));
        assert!(m.search("btc", Some("nowhere"), 10).await.is_err());
        assert_eq!(m.search("", None, 25).await.unwrap().len(), 25);
    }
}
