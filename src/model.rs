use serde::Serialize;
use serde_json::Value;

/// Normalized event envelope — every message flowing through the hub and out
/// to clients has this exact shape, regardless of which upstream produced it.
#[derive(Debug, Clone, Serialize)]
pub struct Envelope {
    /// Source group: MARKET_SOURCE | FINANCIAL_SOURCE | NEWS_SOURCE
    pub group: &'static str,
    /// Concrete provider: binance | finnhub | stooq | erapi | twelvedata | rss
    pub source: &'static str,
    /// Payload kind: ticker | stock | forex | news
    pub kind: &'static str,
    /// Instrument or topic key, e.g. BTCUSDT, AAPL, USD/IDR, cnbc.com
    pub symbol: String,
    /// Milliseconds since epoch (server receive time)
    pub ts: i64,
    /// Kind-specific payload
    pub data: Value,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
