use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

/// FINANCIAL_SOURCE / finnhub — real-time trade stream (needs free API key).
pub async fn run_ws(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let key = cfg.finnhub_key.as_deref().context("no finnhub key")?;
    // NB: the leading "/" before "?" is required — without it the request
    // target is malformed and finnhub's nginx returns 400 Bad Request.
    let url = format!("wss://ws.finnhub.io/?token={key}");
    let (ws, _) = connect_async(&url).await.context("finnhub connect")?;
    let (mut write, mut read) = ws.split();

    for sym in &cfg.stock_symbols {
        let sub = json!({"type": "subscribe", "symbol": sym}).to_string();
        write.send(Message::Text(sub.into())).await?;
    }

    while let Some(msg) = read.next().await {
        match msg? {
            Message::Text(txt) => {
                let v: serde_json::Value = match serde_json::from_str(txt.as_str()) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if v["type"] != "trade" {
                    continue;
                }
                if let Some(trades) = v["data"].as_array() {
                    // Only publish the last trade per symbol in this batch.
                    for t in trades.iter().rev().take(8) {
                        let (Some(sym), Some(price)) = (t["s"].as_str(), t["p"].as_f64())
                        else {
                            continue;
                        };
                        hub.publish(Envelope {
                            group: "FINANCIAL_SOURCE",
                            source: "finnhub",
                            kind: "stock_trade",
                            symbol: sym.to_string(),
                            ts: t["t"].as_i64().unwrap_or_else(now_ms),
                            data: json!({ "price": price, "volume": t["v"].as_f64(), "market": "US" }),
                        });
                    }
                }
            }
            Message::Ping(p) => {
                write.send(Message::Pong(p)).await.ok();
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

/// FINANCIAL_SOURCE / finnhub — REST quote poller (OHLC, prev close, change %).
pub async fn run_quotes(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let key = cfg.finnhub_key.as_deref().context("no finnhub key")?;
    let http = reqwest::Client::new();
    loop {
        for sym in &cfg.stock_symbols {
            let url =
                format!("https://finnhub.io/api/v1/quote?symbol={sym}&token={key}");
            match http.get(&url).send().await {
                Ok(resp) => {
                    if let Ok(q) = resp.json::<serde_json::Value>().await {
                        if q["c"].as_f64().unwrap_or(0.0) > 0.0 {
                            hub.publish(Envelope {
                                group: "FINANCIAL_SOURCE",
                                source: "finnhub",
                                kind: "stock",
                                symbol: sym.clone(),
                                ts: now_ms(),
                                data: json!({
                                    "price": q["c"],
                                    "open": q["o"],
                                    "high": q["h"],
                                    "low": q["l"],
                                    "prev_close": q["pc"],
                                    "change_pct": q["dp"],
                                    "market": "US",
                                    "delayed": false,
                                }),
                            });
                        }
                    }
                }
                Err(e) => tracing::warn!("finnhub quote {sym}: {e}"),
            }
            // Free tier: 60 calls/min — pace ourselves.
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// FINANCIAL_SOURCE / stooq — keyless delayed quotes, fallback when no Finnhub key.
pub async fn run_stooq(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let http = reqwest::Client::new();
    let symbols = cfg
        .stock_symbols
        .iter()
        .map(|s| format!("{}.us", s.to_lowercase()))
        .collect::<Vec<_>>()
        .join(",");
    let url = format!("https://stooq.com/q/l/?s={symbols}&f=sd2t2ohlcv&h&e=csv");

    loop {
        match http.get(&url).send().await {
            Ok(resp) => {
                let body = resp.text().await.unwrap_or_default();
                for line in body.lines().skip(1) {
                    let cols: Vec<&str> = line.split(',').collect();
                    if cols.len() < 8 {
                        continue;
                    }
                    let sym = cols[0].trim_end_matches(".US").to_uppercase();
                    let open: f64 = cols[3].parse().unwrap_or(0.0);
                    let close: f64 = cols[6].parse().unwrap_or(0.0);
                    if close <= 0.0 {
                        continue;
                    }
                    let change_pct =
                        if open > 0.0 { (close - open) / open * 100.0 } else { 0.0 };
                    hub.publish(Envelope {
                        group: "FINANCIAL_SOURCE",
                        source: "stooq",
                        kind: "stock",
                        symbol: sym,
                        ts: now_ms(),
                        data: json!({
                            "price": close,
                            "open": open,
                            "high": cols[4].parse::<f64>().ok(),
                            "low": cols[5].parse::<f64>().ok(),
                            "volume": cols[7].parse::<f64>().ok(),
                            "change_pct": change_pct,
                            "market": "US",
                            "delayed": true,
                        }),
                    });
                }
            }
            Err(e) => tracing::warn!("stooq: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}
