use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// One Yahoo poll job: the ticker exposed to clients, the symbol actually
/// queried against Yahoo, its market bucket, and an optional display name.
struct Job {
    /// symbol shown to clients (e.g. XAUUSD, BBCA.JK, ^JKSE)
    symbol: String,
    /// symbol Yahoo's chart API understands (e.g. GC=F for gold)
    fetch: String,
    market: &'static str,
    name: Option<&'static str>,
}

/// FINANCIAL_SOURCE / yahoo — keyless quotes for instruments Finnhub's free
/// tier doesn't cover: IDX stocks (BBCA.JK…), the IHSG index (^JKSE), and
/// commodities/metals (gold, silver, oil…). Yahoo serves these slightly delayed;
/// true real-time is a paid feed.
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let http = reqwest::Client::builder()
        .user_agent(UA)
        .timeout(Duration::from_secs(15))
        .build()?;

    let jobs: Vec<Job> = cfg
        .idx_symbols
        .iter()
        .map(|s| Job {
            symbol: s.clone(),
            fetch: s.clone(),
            market: market_of(s),
            name: None,
        })
        .chain(cfg.commodity_symbols.iter().map(|s| match commodity_meta(s) {
            // Known commodity: expose the logical ticker, query the futures proxy.
            Some((fetch, name)) => Job {
                symbol: s.clone(),
                fetch: fetch.to_string(),
                market: "COMMODITY",
                name: Some(name),
            },
            // Unknown ticker: treat it as a raw Yahoo symbol (e.g. GC=F directly).
            None => Job {
                symbol: s.clone(),
                fetch: s.clone(),
                market: "COMMODITY",
                name: None,
            },
        }))
        .collect();

    loop {
        for job in &jobs {
            let url = format!(
                "https://query1.finance.yahoo.com/v8/finance/chart/{}?interval=1d&range=1d",
                urlencode(&job.fetch)
            );
            match http.get(&url).send().await {
                Ok(resp) => match resp.json::<serde_json::Value>().await {
                    Ok(v) => {
                        let meta = &v["chart"]["result"][0]["meta"];
                        let Some(price) = meta["regularMarketPrice"].as_f64() else {
                            tracing::warn!("yahoo {}: no price in response", job.symbol);
                            continue;
                        };
                        let prev = meta["chartPreviousClose"]
                            .as_f64()
                            .or_else(|| meta["previousClose"].as_f64());
                        let change_pct = prev
                            .filter(|p| *p > 0.0)
                            .map(|p| (price - p) / p * 100.0)
                            .unwrap_or(0.0);
                        hub.publish(Envelope {
                            group: "FINANCIAL_SOURCE",
                            source: "yahoo",
                            kind: "stock",
                            symbol: job.symbol.clone(),
                            ts: now_ms(),
                            data: json!({
                                "price": price,
                                "prev_close": prev,
                                "high": meta["regularMarketDayHigh"].as_f64(),
                                "low": meta["regularMarketDayLow"].as_f64(),
                                "volume": meta["regularMarketVolume"].as_f64(),
                                "change_pct": change_pct,
                                "currency": meta["currency"].as_str(),
                                "market": job.market,
                                "name": job.name,
                                "delayed": true,
                            }),
                        });
                    }
                    Err(e) => tracing::warn!("yahoo {} parse: {e}", job.symbol),
                },
                Err(e) => tracing::warn!("yahoo {}: {e}", job.symbol),
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        tokio::time::sleep(Duration::from_secs(cfg.idx_poll_secs)).await;
    }
}

/// Which market a Yahoo symbol belongs to (drives frontend grouping).
pub fn market_of(sym: &str) -> &'static str {
    if sym.ends_with(".JK") || sym == "^JKSE" {
        "IDX"
    } else if sym.starts_with('^') {
        "INDEX"
    } else {
        "US"
    }
}

/// Map a logical commodity ticker to its Yahoo chart symbol + display name.
/// Yahoo delisted spot `XAUUSD=X`; the front-month futures (`GC=F`, `SI=F`, …)
/// are the keyless proxies, tracking spot within a small basis. Returns `None`
/// for unrecognized tickers so the caller can pass them through as raw symbols.
pub fn commodity_meta(sym: &str) -> Option<(&'static str, &'static str)> {
    Some(match sym.to_uppercase().as_str() {
        "XAUUSD" | "XAU/USD" | "GOLD" => ("GC=F", "Gold"),
        "XAGUSD" | "XAG/USD" | "SILVER" => ("SI=F", "Silver"),
        "XPTUSD" | "PLATINUM" => ("PL=F", "Platinum"),
        "XPDUSD" | "PALLADIUM" => ("PD=F", "Palladium"),
        "WTIUSD" | "WTI" | "OIL" | "CL" => ("CL=F", "Crude Oil (WTI)"),
        "BRENTUSD" | "BRENT" => ("BZ=F", "Brent Crude"),
        "NATGAS" | "NG" => ("NG=F", "Natural Gas"),
        "COPPER" | "HG" => ("HG=F", "Copper"),
        _ => return None,
    })
}

fn urlencode(s: &str) -> String {
    s.replace('^', "%5E").replace('=', "%3D")
}
