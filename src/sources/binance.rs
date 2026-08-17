use std::sync::Arc;

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

/// MARKET_SOURCE / binance — combined miniTicker stream, true real-time.
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let streams = cfg
        .crypto_symbols
        .iter()
        .map(|s| format!("{s}@miniTicker"))
        .collect::<Vec<_>>()
        .join("/");
    let url = format!("wss://stream.binance.com:9443/stream?streams={streams}");

    let (ws, _) = connect_async(&url).await.context("binance connect")?;
    let (mut write, mut read) = ws.split();

    while let Some(msg) = read.next().await {
        match msg? {
            Message::Text(txt) => {
                let v: serde_json::Value = match serde_json::from_str(txt.as_str()) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let d = &v["data"];
                let (Some(sym), Some(close), Some(open)) =
                    (d["s"].as_str(), d["c"].as_str(), d["o"].as_str())
                else {
                    continue;
                };
                let close: f64 = close.parse().unwrap_or(0.0);
                let open: f64 = open.parse().unwrap_or(0.0);
                let change_pct = if open > 0.0 { (close - open) / open * 100.0 } else { 0.0 };
                hub.publish(Envelope {
                    group: "MARKET_SOURCE",
                    source: "binance",
                    kind: "ticker",
                    symbol: sym.to_string(),
                    ts: now_ms(),
                    data: json!({
                        "price": close,
                        "open": open,
                        "high": d["h"].as_str().and_then(|s| s.parse::<f64>().ok()),
                        "low": d["l"].as_str().and_then(|s| s.parse::<f64>().ok()),
                        "volume": d["v"].as_str().and_then(|s| s.parse::<f64>().ok()),
                        "change_pct": change_pct,
                    }),
                });
            }
            Message::Ping(p) => {
                // Binance requires pong replies or it drops us after ~10 min.
                write.send(Message::Pong(p)).await.ok();
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}
