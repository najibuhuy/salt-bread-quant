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

fn urlencode(s: &str) -> String {
    s.replace('^', "%5E").replace('=', "%3D")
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
