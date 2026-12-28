//! A board's largest stocks, or coins, by market cap, from TradingView's
//! screener: what its own heatmap draws. It is no published API, so an
//! answer is kept long after it could be asked again, for when it stops.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use reqwest::Method;
use serde_json::{json, Value};

use super::id::MarketId;
use super::{mock, num, rows, text, Market, MarketError, Result};
use crate::model::now_ms;

/// The API's board, the scanner's market, how many of it to ask for.
const BOARDS: [(&str, &str, usize); 9] = [
    ("us", "america", 500),
    ("idx", "indonesia", 400),
    ("crypto", "coin", 150),
    ("hk", "hongkong", 300),
    ("cn", "china", 500),
    ("jp", "japan", 300),
    ("in", "india", 300),
    ("uk", "uk", 250),
    ("de", "germany", 250),
];

const STOCK_COLUMNS: [&str; 11] = [
    "name", "description", "sector", "close", "change", "market_cap_basic", "Value.Traded", "volume",
    "price_earnings_ttm", "price_book_ratio", "Perf.YTD",
];
const COIN_COLUMNS: [&str; 6] =
    ["base_currency", "base_currency_desc", "close", "24h_close_change|5", "market_cap_calc", "24h_vol_cmc"];

/// Our prefix for TradingView's exchange, where a board has more than one.
fn stock_id(board: &str, symbol: &str) -> Option<String> {
    let (exchange, code) = symbol.split_once(':')?;
    let prefix = match (board, exchange) {
        ("us", _) => "US",
        ("idx", _) => "IDX",
        ("hk", _) => "HKEX",
        ("jp", _) => "TSE",
        ("uk", _) => "LSE",
        ("de", "FWB") => "FWB",
        ("de", _) => "XETR",
        ("in", "BSE") => "BSE",
        ("in", _) => "NSE",
        ("cn", "SZSE") => "SZSE",
        ("cn", "SSE") => "SSE",
        _ => return None,
    };
    // Tickers of India are written M_M for M&M.
    let code = if prefix == "NSE" || prefix == "BSE" { code.replace('_', "&") } else { code.to_string() };
    MarketId::parse(&format!("{prefix}:{code}")).ok().map(|id| id.to_string())
}

/// Another thing's price: a stablecoin's, a wrapped or staked coin's, a
/// tokenized stock's or gold's. TradingView files none of them apart.
fn not_a_coin(base: &str, name: &str) -> bool {
    base.contains("USD")
        || matches!(base, "DAI" | "EURC")
        || ["Wrapped", "Staked", "wst", "Dollar", "Gold", "tokenized", "Restaked"].iter().any(|w| name.contains(w))
}

fn query(board: &str, most: usize) -> Value {
    if board == "crypto" {
        return json!({
            "columns": COIN_COLUMNS,
            "sort": { "sortBy": "market_cap_calc", "sortOrder": "desc" },
            "filter": [{ "left": "market_cap_calc", "operation": "nempty" }],
            "range": [0, most], "options": { "lang": "en" },
        });
    }
    json!({
        "columns": STOCK_COLUMNS,
        "sort": { "sortBy": "market_cap_basic", "sortOrder": "desc" },
        "filter": [
            { "left": "is_primary", "operation": "equal", "right": true },
            { "left": "market_cap_basic", "operation": "nempty" },
        ],
        "symbols": { "query": { "types": ["stock", "dr"] } },
        "range": [0, most], "options": { "lang": "en" },
    })
}

fn parse(board: &str, body: &Value) -> Vec<Value> {
    rows(&body["data"])
        .iter()
        .filter_map(|row| {
            let d = &row["d"];
            if board == "crypto" {
                let (code, name) = (text(&d[0]), text(&d[1]));
                if not_a_coin(code, name) {
                    return None;
                }
                let id = MarketId::parse(&format!("BINANCE:{code}USDT")).ok()?;
                return Some(json!({
                    "id": id.to_string(), "code": code, "name": if name.is_empty() { code } else { name },
                    "sector": null, "price": num(&d[2]), "change_pct": num(&d[3]),
                    "cap": num(&d[4]).filter(|c| *c > 0.0)?, "value_traded": num(&d[5]),
                    "volume": null, "pe": null, "pb": null, "ytd_pct": null,
                }));
            }
            let sector = Some(text(&d[2])).filter(|s| !s.is_empty() && *s != "Miscellaneous");
            Some(json!({
                "id": stock_id(board, text(&row["s"]))?, "code": text(&d[0]), "name": text(&d[1]),
                "sector": sector, "price": num(&d[3]), "change_pct": num(&d[4]),
                "cap": num(&d[5]).filter(|c| *c > 0.0)?, "value_traded": num(&d[6]),
                "volume": num(&d[7]), "pe": num(&d[8]), "pb": num(&d[9]), "ytd_pct": num(&d[10]),
            }))
        })
        .collect()
}

/// The last good answer of each board.
fn last_good() -> &'static Mutex<HashMap<&'static str, Arc<Value>>> {
    static LAST: OnceLock<Mutex<HashMap<&'static str, Arc<Value>>>> = OnceLock::new();
    LAST.get_or_init(Mutex::default)
}

impl Market {
    pub async fn heatmap(&self, board: &str) -> Result<Arc<Value>> {
        let (board, market, most) =
            BOARDS.iter().copied().find(|(b, ..)| *b == board).ok_or_else(|| {
                let all: Vec<&str> = BOARDS.iter().map(|b| b.0).collect();
                MarketError::Bad(format!("unknown board; use one of {}", all.join(", ")))
            })?;
        if self.mock {
            return Ok(Arc::new(mock::heatmap(board)));
        }
        let got = self
            .values
            .get(&format!("heat|{board}"), Duration::from_secs(60), || async {
                let r = self
                    .up
                    .send(
                        Method::POST,
                        "scanner.tradingview.com",
                        &format!("/{market}/scan"),
                        &[("label-product", "heatmap-stock".into())],
                        Some(&query(board, most)),
                    )
                    .await?;
                let items = parse(board, &r.body);
                if !r.ok() || items.is_empty() {
                    return Err(MarketError::Upstream(format!("TradingView sent no {board} board (HTTP {})", r.status)));
                }
                Ok(Arc::new(json!({ "board": board, "ts": now_ms(), "source": "tradingview", "items": items })))
            })
            .await;
        let mut last = last_good().lock().expect("heatmap lock");
        match got {
            Ok(v) => {
                last.insert(board, v.clone());
                Ok(v)
            }
            // Its `ts` says how old it is.
            Err(e) => last.get(board).cloned().ok_or(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_boards_as_the_chart_opens_them() {
        let us = parse("us", &json!({"data": [
            {"s": "NASDAQ:AAPL", "d": ["AAPL", "Apple Inc.", "Electronic Technology", 326.57, -0.34, 4.7e12, 1.8e10, 55e6, 36.4, 42.3, 19.9]},
            {"s": "NYSE:BRK.B", "d": ["BRK.B", "Berkshire Hathaway", "Finance", 480, 0.49, 1e12, 2e9, null, null, 1.6, 3]},
            {"s": "NYSE:X", "d": ["X", "Misc", "Miscellaneous", 1, 0, 0, 0, 0, 0, 0, 0]},
        ]}));
        assert_eq!(us.len(), 2);
        assert_eq!((us[0]["id"].as_str(), us[0]["ytd_pct"].as_f64()), (Some("US:AAPL"), Some(19.9)));
        assert_eq!((us[1]["id"].as_str(), us[1]["pe"].is_null()), (Some("US:BRK-B"), true));
        for (board, symbol, want) in [
            ("hk", "HKEX:700", "HKEX:0700"),
            ("idx", "IDX:BBCA", "IDX:BBCA"),
            ("cn", "SZSE:300750", "SZSE:300750"),
            ("in", "NSE:M_M", "NSE:M&M"),
            ("jp", "TSE:7203", "TSE:7203"),
            ("uk", "LSE:BT.A", "LSE:BT-A"),
            ("de", "XETR:SAP", "XETR:SAP"),
        ] {
            assert_eq!(stock_id(board, symbol).as_deref(), Some(want));
        }
    }

    #[test]
    fn leaves_out_what_is_no_coin() {
        let got = parse("crypto", &json!({"data": [
            {"s": "CRYPTO:BTCUSD", "d": ["BTC", "Bitcoin", 90000, 0.24, 9e11, 3e10]},
            {"s": "CRYPTO:USDTUSD", "d": ["USDT", "Tether USDt", 1, 0, 1.7e11, 5e10]},
            {"s": "CRYPTO:WBTCUSD", "d": ["WBTC", "Wrapped Bitcoin", 90000, 0.18, 5e9, 1e8]},
        ]}));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["id"], "BINANCE:BTCUSDT");
    }
}
