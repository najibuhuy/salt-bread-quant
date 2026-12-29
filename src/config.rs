use std::env;

use crate::market::proxy::Proxy;

fn list(key: &str, default: &str) -> Vec<String> {
    env::var(key)
        .unwrap_or_else(|_| default.to_string())
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn opt(key: &str) -> Option<String> {
    env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn num(key: &str, default: u64) -> u64 {
    env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub const DEFAULT_NEWS_FEEDS: &[&str] = &[
    "https://feeds.content.dowjones.io/public/rss/mw_topstories",
    "https://feeds.content.dowjones.io/public/rss/mw_marketpulse",
    "https://www.cnbc.com/id/10001147/device/rss/rss.html",
    "https://www.cnbc.com/id/100727362/device/rss/rss.html",
    "https://www.coindesk.com/arc/outboundfeeds/rss/",
    "https://www.antaranews.com/rss/ekonomi.xml",
];

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    // FINANCIAL_SOURCE
    pub finnhub_key: Option<String>,
    pub twelvedata_key: Option<String>,
    pub stock_symbols: Vec<String>,
    /// IDX / other Yahoo-served symbols (IHSG index + .JK tickers)
    pub idx_symbols: Vec<String>,
    /// Commodities / metals served keyless by Yahoo (gold, silver, oil…).
    /// Logical tickers (XAUUSD) are mapped to Yahoo symbols (GC=F) in the adapter.
    pub commodity_symbols: Vec<String>,
    /// Shared Yahoo poll cadence (covers both idx_symbols and commodity_symbols).
    pub idx_poll_secs: u64,
    pub forex_pairs: Vec<(String, String)>,
    pub forex_poll_secs: u64,
    // MARKET_SOURCE
    pub crypto_symbols: Vec<String>,
    /// Binance market-data WebSocket base URL. Defaults to the global endpoint;
    /// where that is blocked, `wss://data-stream.binance.vision` is used instead.
    pub binance_ws_base: String,
    // NEWS_SOURCE
    pub news_feeds: Vec<String>,
    pub news_poll_secs: u64,
    /// MOCK_SOURCES=1 — simulated data for offline dev
    pub mock: bool,
    /// Optional Postgres connection string (M3 prediction journal). When unset,
    /// the app runs fully; persistence just no-ops.
    pub database_url: Option<String>,
    /// Where the chart workspace and its alerts are kept without a database.
    pub workspace_file: String,
    /// The way out of the chart's markets where a network blocks an exchange.
    /// Its login isn't shown when this is logged.
    pub market_proxy: Option<Proxy>,
}

impl Config {
    /// Fails on a proxy that can't be used: going out without it may be just
    /// what it was set to prevent.
    pub fn from_env() -> anyhow::Result<Self> {
        let feeds_raw = env::var("NEWS_FEEDS").unwrap_or_else(|_| "default".into());
        let news_feeds = if feeds_raw.trim() == "default" {
            DEFAULT_NEWS_FEEDS.iter().map(|s| s.to_string()).collect()
        } else {
            feeds_raw.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
        };

        let forex_pairs = list("FOREX_PAIRS", "USD/IDR,EUR/USD,USD/JPY")
            .into_iter()
            .filter_map(|p| {
                let mut it = p.split('/');
                match (it.next(), it.next()) {
                    (Some(b), Some(q)) => {
                        Some((b.trim().to_uppercase(), q.trim().to_uppercase()))
                    }
                    _ => None,
                }
            })
            .collect();

        Ok(Self {
            port: num("PORT", 8080) as u16,
            finnhub_key: opt("FINNHUB_API_KEY"),
            twelvedata_key: opt("TWELVEDATA_API_KEY"),
            stock_symbols: list("STOCK_SYMBOLS", "AAPL,MSFT,NVDA,TSLA")
                .into_iter()
                .map(|s| s.to_uppercase())
                .collect(),
            idx_symbols: list("IDX_SYMBOLS", "^JKSE,BBCA.JK,BBRI.JK,TLKM.JK,ASII.JK")
                .into_iter()
                .map(|s| s.to_uppercase())
                .collect(),
            commodity_symbols: list(
                "COMMODITY_SYMBOLS",
                "XAUUSD,XAGUSD,XPTUSD,WTIUSD,BRENTUSD,NATGAS,COPPER",
            )
            .into_iter()
            .map(|s| s.to_uppercase())
            .collect(),
            idx_poll_secs: num("IDX_POLL_SECS", 10).max(5),
            forex_pairs,
            forex_poll_secs: num("FOREX_POLL_SECS", 60).max(15),
            crypto_symbols: list("CRYPTO_SYMBOLS", "btcusdt,ethusdt,solusdt")
                .into_iter()
                .map(|s| s.to_lowercase())
                .collect(),
            binance_ws_base: opt("BINANCE_WS_URL")
                .unwrap_or_else(|| "wss://stream.binance.com:9443".into())
                .trim_end_matches('/')
                .to_string(),
            news_feeds,
            news_poll_secs: num("NEWS_POLL_SECS", 60).max(30),
            mock: env::var("MOCK_SOURCES").map(|v| v == "1" || v == "true").unwrap_or(false),
            database_url: opt("DATABASE_URL"),
            workspace_file: opt("WORKSPACE_FILE").unwrap_or_else(|| "./workspace.json".into()),
            market_proxy: Proxy::from_env().map_err(anyhow::Error::msg)?,
        })
    }
}
