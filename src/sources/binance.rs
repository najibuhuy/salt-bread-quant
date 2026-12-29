use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpStream;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

/// Binance's address for market data only: the same streams, and open on
/// networks that block the main one.
const OPEN_BASE: &str = "wss://data-stream.binance.vision";
/// A blocked address often never answers, and the system gives up on it only
/// after two minutes.
const PATIENCE: Duration = Duration::from_secs(10);

/// The first of `bases` that answers.
async fn connect(
    bases: &[&str],
    streams: &str,
    patience: Duration,
) -> anyhow::Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let mut wrong = Vec::new();
    for base in bases {
        let url = format!("{base}/stream?streams={streams}");
        match tokio::time::timeout(patience, connect_async(&url)).await {
            Ok(Ok((ws, _))) => {
                tracing::info!(base, "binance connected");
                return Ok(ws);
            }
            Ok(Err(e)) => wrong.push(format!("{base}: {e}")),
            Err(_) => wrong.push(format!("{base}: no answer in {} s", patience.as_secs())),
        }
    }
    anyhow::bail!("binance connect: {}", wrong.join("; "))
}

/// MARKET_SOURCE / binance — combined miniTicker stream, true real-time.
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let streams = cfg
        .crypto_symbols
        .iter()
        .map(|s| format!("{s}@miniTicker"))
        .collect::<Vec<_>>()
        .join("/");
    let mut bases = vec![cfg.binance_ws_base.as_str()];
    if !bases.contains(&OPEN_BASE) {
        bases.push(OPEN_BASE);
    }

    let ws = connect(&bases, &streams, PATIENCE).await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn listen() -> (TcpListener, String) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("ws://{}", l.local_addr().unwrap());
        (l, base)
    }

    #[tokio::test]
    async fn goes_on_to_the_next_address_when_one_is_blocked() {
        let (silent, never_answers) = listen().await;
        let (closed, refuses) = listen().await;
        drop(closed);
        let (open, answers) = listen().await;
        tokio::spawn(async move {
            let (tcp, _) = open.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::text("hello")).await.unwrap();
        });

        let patience = Duration::from_millis(300);
        let mut ws = connect(&[&never_answers, &refuses, &answers], "btcusdt@miniTicker", patience).await.unwrap();
        assert_eq!(ws.next().await.unwrap().unwrap(), Message::text("hello"));

        let e = connect(&[&never_answers, &refuses], "x", patience).await.unwrap_err().to_string();
        assert!(e.contains(&never_answers) && e.contains(&refuses), "{e}");
        drop(silent);
    }
}
