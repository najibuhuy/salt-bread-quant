use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// FINANCIAL_SOURCE / yahoo — keyless quotes for exchanges Finnhub's free tier
/// doesn't cover: IDX stocks (BBCA.JK, TLKM.JK, …) and the IHSG index (^JKSE).
/// Yahoo serves IDX data slightly delayed; true real-time IDX is a paid feed.
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let http = reqwest::Client::builder()
        .user_agent(UA)
        .timeout(Duration::from_secs(15))
        .build()?;

    loop {
        for sym in &cfg.idx_symbols {
            let url = format!(
                "https://query1.finance.yahoo.com/v8/finance/chart/{}?interval=1d&range=1d",
                urlencode(sym)
            );
            match http.get(&url).send().await {
                Ok(resp) => match resp.json::<serde_json::Value>().await {
                    Ok(v) => {
                        let meta = &v["chart"]["result"][0]["meta"];
                        let Some(price) = meta["regularMarketPrice"].as_f64() else {
                            tracing::warn!("yahoo {sym}: no price in response");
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
                            symbol: sym.clone(),
                            ts: now_ms(),
                            data: json!({
                                "price": price,
                                "prev_close": prev,
                                "high": meta["regularMarketDayHigh"].as_f64(),
                                "low": meta["regularMarketDayLow"].as_f64(),
                                "volume": meta["regularMarketVolume"].as_f64(),
                                "change_pct": change_pct,
                                "currency": meta["currency"].as_str(),
                                "market": market_of(sym),
                                "delayed": true,
                            }),
                        });
                    }
                    Err(e) => tracing::warn!("yahoo {sym} parse: {e}"),
                },
                Err(e) => tracing::warn!("yahoo {sym}: {e}"),
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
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

fn urlencode(s: &str) -> String {
    s.replace('^', "%5E")
}
