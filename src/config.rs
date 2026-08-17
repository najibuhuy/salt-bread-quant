use std::env;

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
    "https://www.cnbc.com/id/10001147/device/rss/rss.html",
    "https://www.coindesk.com/arc/outboundfeeds/rss/",
];

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    // FINANCIAL_SOURCE
    pub finnhub_key: Option<String>,
    pub twelvedata_key: Option<String>,
    pub stock_symbols: Vec<String>,
    pub forex_pairs: Vec<(String, String)>,
    pub forex_poll_secs: u64,
    // MARKET_SOURCE
    pub crypto_symbols: Vec<String>,
    // NEWS_SOURCE
    pub news_feeds: Vec<String>,
    pub news_poll_secs: u64,
    /// MOCK_SOURCES=1 — simulated data for offline dev
    pub mock: bool,
}

impl Config {
    pub fn from_env() -> Self {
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

        Self {
            port: num("PORT", 8080) as u16,
            finnhub_key: opt("FINNHUB_API_KEY"),
            twelvedata_key: opt("TWELVEDATA_API_KEY"),
            stock_symbols: list("STOCK_SYMBOLS", "AAPL,MSFT,NVDA,TSLA")
                .into_iter()
                .map(|s| s.to_uppercase())
                .collect(),
            forex_pairs,
            forex_poll_secs: num("FOREX_POLL_SECS", 60).max(15),
            crypto_symbols: list("CRYPTO_SYMBOLS", "btcusdt,ethusdt,solusdt")
                .into_iter()
                .map(|s| s.to_lowercase())
                .collect(),
            news_feeds,
            news_poll_secs: num("NEWS_POLL_SECS", 60).max(30),
            mock: env::var("MOCK_SOURCES").map(|v| v == "1" || v == "true").unwrap_or(false),
        }
    }
}
