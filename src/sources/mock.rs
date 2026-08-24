use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

/// Deterministic-ish pseudo random walk (xorshift) — no external crates needed.
struct Rng(u64);
impl Rng {
    fn next_f64(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % 10_000) as f64 / 10_000.0
    }
}

/// MOCK_SOURCES=1 — simulates all source groups through the exact same hub
/// pipeline. Useful for offline development, UI work without API keys, and
/// (later) replaying scenarios in the Learning milestone.
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let mut rng = Rng(now_ms() as u64 | 1);

    let mut cryptos: Vec<(String, f64)> = cfg
        .crypto_symbols
        .iter()
        .map(|s| (s.to_uppercase(), seed_price(s)))
        .collect();
    // (symbol, price, market, display name)
    let mut stocks: Vec<(String, f64, &'static str, Option<&'static str>)> = cfg
        .stock_symbols
        .iter()
        .chain(cfg.idx_symbols.iter())
        .map(|s| {
            (s.clone(), seed_price(s), crate::sources::yahoo::market_of(s), None::<&'static str>)
        })
        .chain(cfg.commodity_symbols.iter().map(|s| {
            let name = crate::sources::yahoo::commodity_meta(s).map(|(_, n)| n);
            (s.clone(), seed_price(s), "COMMODITY", name)
        }))
        .collect();
    let mut fx: Vec<((String, String), f64)> = cfg
        .forex_pairs
        .iter()
        .map(|(b, q)| ((b.clone(), q.clone()), if q == "IDR" { 16250.0 } else { 1.08 }))
        .collect();
    let opens: Vec<f64> = cryptos.iter().map(|(_, p)| *p).collect();

    let headlines = [
        "Markets rally as inflation cools more than expected",
        "Central bank signals rates to hold steady through Q3",
        "Tech stocks lead gains on strong earnings reports",
        "Oil slips as supply concerns ease",
        "Rupiah strengthens against dollar on trade surplus data",
        "Bitcoin volatility drops to six-month low",
    ];
    let mut tick: u64 = 0;

    loop {
        for (i, (sym, price)) in cryptos.iter_mut().enumerate() {
            *price *= 1.0 + (rng.next_f64() - 0.5) * 0.002;
            let change = (*price - opens[i]) / opens[i] * 100.0;
            hub.publish(Envelope {
                group: "MARKET_SOURCE",
                source: "mock",
                kind: "ticker",
                symbol: sym.clone(),
                ts: now_ms(),
                data: json!({ "price": *price, "open": opens[i], "high": *price * 1.01,
                              "low": *price * 0.99, "volume": 1000.0 + rng.next_f64() * 5000.0,
                              "change_pct": change }),
            });
        }

        if tick % 5 == 0 {
            for (sym, price, market, name) in stocks.iter_mut() {
                *price *= 1.0 + (rng.next_f64() - 0.5) * 0.001;
                hub.publish(Envelope {
                    group: "FINANCIAL_SOURCE",
                    source: "mock",
                    kind: "stock",
                    symbol: sym.clone(),
                    ts: now_ms(),
                    data: json!({ "price": *price, "open": *price * 0.995,
                                  "change_pct": (rng.next_f64() - 0.5) * 3.0,
                                  "market": *market,
                                  "name": *name,
                                  "delayed": false }),
                });
            }
        }

        if tick % 10 == 0 {
            for ((b, q), rate) in fx.iter_mut() {
                *rate *= 1.0 + (rng.next_f64() - 0.5) * 0.0005;
                hub.publish(Envelope {
                    group: "FINANCIAL_SOURCE",
                    source: "mock",
                    kind: "forex",
                    symbol: format!("{b}/{q}"),
                    ts: now_ms(),
                    data: json!({ "base": b, "quote": q, "rate": *rate, "delayed": false }),
                });
            }
        }

        if tick % 30 == 0 {
            let h = headlines[(tick as usize / 30) % headlines.len()];
            hub.publish(Envelope {
                group: "NEWS_SOURCE",
                source: "mock",
                kind: "news",
                symbol: "mock-wire".into(),
                ts: now_ms(),
                data: json!({ "title": h, "link": "https://example.com",
                              "source": "mock-wire", "published": now_ms() }),
            });
        }

        tick += 1;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn seed_price(sym: &str) -> f64 {
    match sym.to_lowercase().as_str() {
        s if s.starts_with("btc") => 100_000.0,
        s if s.starts_with("eth") => 3_500.0,
        s if s.starts_with("sol") => 180.0,
        "aapl" => 230.0,
        "msft" => 450.0,
        "nvda" => 140.0,
        "tsla" => 250.0,
        "^jkse" => 7900.0,
        "bbca.jk" => 10150.0,
        "bbri.jk" => 4620.0,
        "tlkm.jk" => 2870.0,
        "asii.jk" => 5150.0,
        "xauusd" | "gold" => 4450.0,
        "xagusd" | "silver" => 55.0,
        "wtiusd" | "oil" => 75.0,
        "brentusd" | "brent" => 79.0,
        _ => 100.0,
    }
}
