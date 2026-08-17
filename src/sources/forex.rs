use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

/// FINANCIAL_SOURCE / forex — poll configured pairs.
/// With a TwelveData key: per-pair real-time rate. Without: open.er-api.com
/// (keyless, refreshed roughly hourly upstream, still polled so UI stays warm).
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let http = reqwest::Client::new();
    loop {
        if let Some(key) = cfg.twelvedata_key.as_deref() {
            for (base, quote) in &cfg.forex_pairs {
                let url = format!(
                    "https://api.twelvedata.com/exchange_rate?symbol={base}/{quote}&apikey={key}"
                );
                match http.get(&url).send().await {
                    Ok(resp) => {
                        if let Ok(v) = resp.json::<serde_json::Value>().await {
                            if let Some(rate) = v["rate"].as_f64() {
                                publish(&hub, "twelvedata", base, quote, rate, false);
                            } else {
                                tracing::warn!("twelvedata {base}/{quote}: {v}");
                            }
                        }
                    }
                    Err(e) => tracing::warn!("twelvedata {base}/{quote}: {e}"),
                }
                // Free tier: 8 credits/min.
                tokio::time::sleep(Duration::from_secs(8)).await;
            }
        } else {
            // One request per distinct base currency covers all its pairs.
            let bases: BTreeSet<&String> =
                cfg.forex_pairs.iter().map(|(b, _)| b).collect();
            for base in bases {
                let url = format!("https://open.er-api.com/v6/latest/{base}");
                match http.get(&url).send().await {
                    Ok(resp) => {
                        if let Ok(v) = resp.json::<serde_json::Value>().await {
                            for (b, q) in
                                cfg.forex_pairs.iter().filter(|(b, _)| b == base)
                            {
                                if let Some(rate) = v["rates"][q].as_f64() {
                                    publish(&hub, "erapi", b, q, rate, true);
                                }
                            }
                        }
                    }
                    Err(e) => tracing::warn!("erapi {base}: {e}"),
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(cfg.forex_poll_secs)).await;
    }
}

fn publish(hub: &Hub, source: &'static str, base: &str, quote: &str, rate: f64, delayed: bool) {
    hub.publish(Envelope {
        group: "FINANCIAL_SOURCE",
        source,
        kind: "forex",
        symbol: format!("{base}/{quote}"),
        ts: now_ms(),
        data: json!({ "base": base, "quote": quote, "rate": rate, "delayed": delayed }),
    });
}
