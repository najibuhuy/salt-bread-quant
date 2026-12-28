use serde::Serialize;

use crate::sources::yahoo::commodity_meta;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

/// One OHLC bar.
#[derive(Debug, Serialize)]
pub struct Candle {
    /// bar open time, ms since epoch
    pub ts: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: Option<f64>,
}

/// Map a logical (symbol, group) to its Yahoo chart symbol. Yahoo is the one
/// upstream reachable from every network here (crypto exchanges are often
/// blocked), so it backs history for all instrument classes.
pub fn yahoo_symbol(symbol: &str, group: &str) -> String {
    match group {
        "crypto" => {
            let s = symbol.to_uppercase();
            let base = s
                .strip_suffix("USDT")
                .or_else(|| s.strip_suffix("USD"))
                .unwrap_or(s.as_str());
            format!("{base}-USD")
        }
        "commodity" => commodity_meta(symbol)
            .map(|(f, _)| f.to_string())
            .unwrap_or_else(|| symbol.to_string()),
        "forex" => format!("{}=X", symbol.replace('/', "").to_uppercase()),
        // stocks / idx / index — the Yahoo symbol is the ticker itself
        _ => symbol.to_string(),
    }
}

/// Anything but letters, digits and `-._~`: a symbol comes from the caller and
/// must stay one part of the path.
fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ if b.is_ascii_alphanumeric() => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Latest quote (price/change/day range) for any instrument, from Yahoo chart
/// meta: what `orders::quote_of` falls back to when a market has no quote.
pub async fn fetch_quote(
    http: &reqwest::Client,
    symbol: &str,
    group: &str,
) -> anyhow::Result<serde_json::Value> {
    let ysym = yahoo_symbol(symbol, group);
    let url = format!(
        "https://query1.finance.yahoo.com/v8/finance/chart/{}?interval=1d&range=5d",
        urlencode(&ysym),
    );
    let v: serde_json::Value = http
        .get(&url)
        .header("User-Agent", UA)
        .send()
        .await?
        .json()
        .await?;
    let meta = &v["chart"]["result"][0]["meta"];
    let price = meta["regularMarketPrice"]
        .as_f64()
        .ok_or_else(|| anyhow::anyhow!("no price for {symbol}"))?;
    let prev = meta["chartPreviousClose"]
        .as_f64()
        .or_else(|| meta["previousClose"].as_f64());
    let change_pct = prev
        .filter(|p| *p > 0.0)
        .map(|p| (price - p) / p * 100.0)
        .unwrap_or(0.0);
    Ok(serde_json::json!({
        "symbol": symbol,
        "price": price,
        "prev_close": prev,
        "change_pct": change_pct,
        "high": meta["regularMarketDayHigh"].as_f64(),
        "low": meta["regularMarketDayLow"].as_f64(),
        "currency": meta["currency"].as_str(),
        "delayed": true,
    }))
}

/// Fetch OHLC candles from Yahoo for the given instrument.
pub async fn fetch_candles(
    http: &reqwest::Client,
    symbol: &str,
    group: &str,
    range: &str,
    interval: &str,
) -> anyhow::Result<Vec<Candle>> {
    let ysym = yahoo_symbol(symbol, group);
    let url = format!(
        "https://query1.finance.yahoo.com/v8/finance/chart/{}?range={}&interval={}",
        urlencode(&ysym),
        urlencode(range),
        urlencode(interval),
    );
    let v: serde_json::Value = http
        .get(&url)
        .header("User-Agent", UA)
        .send()
        .await?
        .json()
        .await?;

    let result = &v["chart"]["result"][0];
    let ts = result["timestamp"].as_array().cloned().unwrap_or_default();
    let quote = &result["indicators"]["quote"][0];
    let opens = quote["open"].as_array().cloned().unwrap_or_default();
    let highs = quote["high"].as_array().cloned().unwrap_or_default();
    let lows = quote["low"].as_array().cloned().unwrap_or_default();
    let closes = quote["close"].as_array().cloned().unwrap_or_default();
    let vols = quote["volume"].as_array().cloned().unwrap_or_default();

    let mut candles = Vec::with_capacity(ts.len());
    for i in 0..ts.len() {
        // Yahoo emits nulls for gaps (holidays, halts) — skip those bars.
        let (Some(t), Some(o), Some(h), Some(l), Some(c)) = (
            ts[i].as_i64(),
            opens.get(i).and_then(|x| x.as_f64()),
            highs.get(i).and_then(|x| x.as_f64()),
            lows.get(i).and_then(|x| x.as_f64()),
            closes.get(i).and_then(|x| x.as_f64()),
        ) else {
            continue;
        };
        candles.push(Candle {
            ts: t * 1000,
            open: o,
            high: h,
            low: l,
            close: c,
            volume: vols.get(i).and_then(|x| x.as_f64()),
        });
    }
    Ok(candles)
}
