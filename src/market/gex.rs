//! Dealers' gamma exposure by strike, from Deribit's open options.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use serde_json::{json, Value};

use super::{mock, num, rows, text, Market, MarketError, Result};
use crate::model::now_ms;

const HOUR: i64 = 3_600_000;
/// How far from the price a strike counts as a wall: today's largest may be
/// 40% away and say nothing of where the price goes next.
const NEAR: f64 = 0.15;

/// One option's open interest and mark volatility.
#[derive(Clone, Debug, PartialEq)]
pub struct Contract {
    pub strike: f64,
    pub expiry: i64,
    pub call: bool,
    /// Coins: one contract is one.
    pub oi: f64,
    /// 0.5 for 50%.
    pub iv: f64,
    /// The price of the future it settles on.
    pub underlying: f64,
    /// The coin's index price.
    pub index: Option<f64>,
}

/// Black–Scholes gamma with no interest: φ(d1) / (S σ √T).
fn gamma(s: f64, k: f64, sigma: f64, years: f64) -> f64 {
    if s <= 0.0 || k <= 0.0 || sigma <= 0.0 || years <= 0.0 {
        return 0.0;
    }
    let v = sigma * years.sqrt();
    let d1 = ((s / k).ln() + v * v / 2.0) / v;
    (-d1 * d1 / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() / (s * v)
}

/// The dollars dealers trade per 1% move of `s` to stay hedged, taking them
/// long the calls and short the puts: calls count positive, puts negative.
fn exposure(o: &Contract, s: f64, now: i64) -> f64 {
    let years = (o.expiry - now).max(HOUR) as f64 / (365.0 * 24.0 * HOUR as f64);
    let g = gamma(s, o.strike, o.iv, years) * o.oi * s * s * 0.01;
    if o.call {
        g
    } else {
        -g
    }
}

fn total_at(options: &[Contract], s: f64, now: i64) -> f64 {
    options.iter().map(|o| exposure(o, s, now)).sum()
}

/// The price nearest to `spot`, within ±30%, where the total turns from
/// negative below to positive above.
fn zero_gamma(options: &[Contract], spot: f64, now: i64) -> Option<f64> {
    const STEPS: usize = 240;
    const REACH: f64 = 0.30;
    let mut best: Option<f64> = None;
    let mut prev: Option<(f64, f64)> = None;
    for i in 0..=STEPS {
        let p = spot * (1.0 - REACH + 2.0 * REACH * i as f64 / STEPS as f64);
        let g = total_at(options, p, now);
        if let Some((p0, g0)) = prev.filter(|(_, g0)| *g0 < 0.0 && g >= 0.0) {
            let x = p0 + (p - p0) * -g0 / (g - g0);
            if best.is_none_or(|b| (x - spot).abs() < (b - spot).abs()) {
                best = Some(x);
            }
        }
        prev = Some((p, g));
    }
    best
}

#[derive(Default)]
struct Strike {
    call_gex: f64,
    put_gex: f64,
    call_oi: f64,
    put_oi: f64,
}

/// The report the API answers with.
fn report(currency: &str, options: &[Contract], now: i64) -> Value {
    let spot = options
        .iter()
        .find_map(|o| o.index.filter(|i| *i > 0.0))
        .or_else(|| options.iter().min_by_key(|o| o.expiry).map(|o| o.underlying))
        .unwrap_or(0.0);
    // Strikes as thousandths: Deribit's smallest have four decimals at most
    // on coins not asked for here.
    let mut by: BTreeMap<i64, Strike> = BTreeMap::new();
    for o in options {
        let s = by.entry((o.strike * 1000.0).round() as i64).or_default();
        let g = exposure(o, o.underlying, now);
        if o.call {
            s.call_gex += g;
            s.call_oi += o.oi;
        } else {
            s.put_gex += g;
            s.put_oi += o.oi;
        }
    }
    let price = |k: &i64| *k as f64 / 1000.0;
    let near = |k: f64| spot > 0.0 && (k / spot - 1.0).abs() <= NEAR;
    let wall = |above: bool| {
        by.iter()
            .map(|(k, s)| (price(k), if above { s.call_gex } else { -s.put_gex }))
            .filter(|(k, g)| near(*k) && *g > 0.0 && if above { *k > spot } else { *k < spot })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k)
    };
    let strikes: Vec<Value> = by
        .iter()
        .map(|(k, s)| {
            json!({
                "strike": price(k),
                "call_gex": s.call_gex,
                "put_gex": s.put_gex,
                "net_gex": s.call_gex + s.put_gex,
                "call_oi": s.call_oi,
                "put_oi": s.put_oi,
            })
        })
        .collect();
    json!({
        "currency": currency,
        "spot": spot,
        "ts": now,
        "call_wall": wall(true),
        "put_wall": wall(false),
        "zero_gamma": if spot > 0.0 { zero_gamma(options, spot, now) } else { None },
        "total": total_at(options, spot, now),
        "strikes": strikes,
    })
}

/// Reads `BTC-10DEC26-90000-C`: the expiry, at 08:00 UTC, strike and side.
fn parse_name(name: &str) -> Option<(i64, f64, bool)> {
    let parts: Vec<&str> = name.split('-').collect();
    let [_, day, strike, side] = parts[..] else { return None };
    let expiry = NaiveDate::parse_from_str(&format!("{day:0>7}"), "%d%b%y").ok()?;
    let strike: f64 = strike.replace('d', ".").parse().ok().filter(|k| *k > 0.0)?;
    let call = match side {
        "C" => true,
        "P" => false,
        _ => return None,
    };
    Some((expiry.and_hms_opt(8, 0, 0)?.and_utc().timestamp_millis(), strike, call))
}

/// Deribit's book summary; rows whose name or numbers don't parse are left out.
fn parse_summary(body: &Value) -> Vec<Contract> {
    rows(&body["result"])
        .iter()
        .filter_map(|r| {
            let (expiry, strike, call) = parse_name(text(&r["instrument_name"]))?;
            Some(Contract {
                strike,
                expiry,
                call,
                oi: num(&r["open_interest"]).filter(|x| *x >= 0.0)?,
                iv: num(&r["mark_iv"]).filter(|x| *x > 0.0)? / 100.0,
                underlying: num(&r["underlying_price"]).filter(|x| *x > 0.0)?,
                index: num(&r["estimated_delivery_price"]),
            })
        })
        .collect()
}

impl Market {
    pub async fn gex(&self, currency: &str) -> Result<Arc<Value>> {
        let currency = currency.trim().to_ascii_uppercase();
        if !matches!(currency.as_str(), "BTC" | "ETH") {
            return Err(MarketError::Unsupported("Deribit options are served for BTC and ETH".into()));
        }
        self.values
            .get(&format!("gex|{currency}"), Duration::from_secs(60), || async {
                let options = if self.mock {
                    mock::options(&currency)
                } else {
                    let query = [("currency", currency.clone()), ("kind", "option".to_string())];
                    let r = self
                        .ask("www.deribit.com", "/api/v2/public/get_book_summary_by_currency", &query)
                        .await?;
                    if !r.ok() {
                        let why = text(&r.body["error"]["message"]);
                        return Err(MarketError::Upstream(format!("Deribit: {why} (HTTP {})", r.status)));
                    }
                    parse_summary(&r.body)
                };
                if options.is_empty() {
                    return Err(MarketError::Upstream("Deribit sent no options".into()));
                }
                Ok(Arc::new(report(&currency, &options, now_ms())))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_000_000_000;
    const DAY: i64 = 24 * HOUR;

    fn opt(strike: f64, call: bool, oi: f64, left: i64) -> Contract {
        Contract { strike, expiry: NOW + left, call, oi, iv: 0.5, underlying: 100.0, index: Some(100.0) }
    }

    #[test]
    fn gamma_is_black_scholes() {
        // φ(d1)/(Sσ√T) worked by hand: σ√T = 0.158114, d1 = 0.079057.
        assert!((gamma(100.0, 100.0, 0.5, 0.1) - 0.025_152_600_400_485_69).abs() < 1e-12);
        assert_eq!(gamma(0.0, 100.0, 0.5, 0.1), 0.0);
        assert_eq!(gamma(100.0, 100.0, 0.5, 0.0), 0.0);
    }

    #[test]
    fn sums_strikes_and_picks_walls() {
        let options = [
            opt(110.0, true, 500.0, 10 * DAY),
            opt(105.0, true, 300.0, 10 * DAY),
            opt(90.0, false, 600.0, 10 * DAY),
            opt(95.0, false, 100.0, 10 * DAY),
            opt(100.0, true, 400.0, 12 * HOUR),
            opt(100.0, false, 100.0, 40 * DAY),
            opt(120.0, true, 50.0, 200 * DAY), // past 15%: no wall
        ];
        let r = report("BTC", &options, NOW);
        assert_eq!((r["spot"].as_f64(), r["call_wall"].as_f64(), r["put_wall"].as_f64()), (Some(100.0), Some(110.0), Some(90.0)));
        let strikes = r["strikes"].as_array().unwrap();
        let ks: Vec<f64> = strikes.iter().map(|s| s["strike"].as_f64().unwrap()).collect();
        assert_eq!(ks, [90.0, 95.0, 100.0, 105.0, 110.0, 120.0]);
        let at = &strikes[2];
        let want = gamma(100.0, 100.0, 0.5, 0.5 / 365.0) * 400.0 * 100.0 * 100.0 * 0.01;
        assert!((at["call_gex"].as_f64().unwrap() - want).abs() < 1e-6);
        assert!(at["put_gex"].as_f64().unwrap() < 0.0);
        assert_eq!((at["call_oi"].as_f64(), at["put_oi"].as_f64()), (Some(400.0), Some(100.0)));
        assert!(r["total"].as_f64().unwrap() > 0.0, "the calls dominate");
    }

    #[test]
    fn finds_zero_gamma_between_the_walls() {
        let options = [opt(85.0, false, 1000.0, 20 * DAY), opt(115.0, true, 1000.0, 20 * DAY)];
        let flip = zero_gamma(&options, 100.0, NOW).unwrap();
        assert!(flip > 85.0 && flip < 115.0);
        assert!(total_at(&options, flip * 0.98, NOW) < 0.0 && total_at(&options, flip * 1.02, NOW) > 0.0);
        assert!(total_at(&options, flip, NOW).abs() < total_at(&options, flip * 1.02, NOW).abs() / 10.0);
        // Puts only: negative everywhere.
        assert_eq!(zero_gamma(&options[..1], 100.0, NOW), None);
        assert!(report("ETH", &options[..1], NOW)["zero_gamma"].is_null());
    }

    #[test]
    fn reads_deribit() {
        let row = |name: &str, iv: Value, under: f64| {
            json!({"instrument_name": name, "open_interest": 12.5, "mark_iv": iv, "underlying_price": under,
                   "estimated_delivery_price": 90050})
        };
        let got = parse_summary(&json!({ "result": [
            row("BTC-10DEC26-90000-C", json!(48.2), 90100.5),
            row("BTC-5MAR27-60000-P", json!(61), 91000.0),
            row("XRP-5MAR27-0d625-C", json!(61), 1.0),
            row("BTC-PERPETUAL", json!(50), 90000.0),
            row("BTC-10DEC26-abc-C", json!(50), 90000.0),
            row("BTC-31FOO26-90000-C", json!(50), 90000.0),
            row("BTC-10DEC26-90000-X", json!(50), 90000.0),
            row("BTC-10DEC26-95000-C", Value::Null, 90000.0),
            row("BTC-10DEC26-96000-C", json!(50), 0.0),
        ]}));
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!((got[0].expiry, got[0].call), (1_796_889_600_000, true));
        assert!((got[0].iv - 0.482).abs() < 1e-12);
        assert_eq!((got[1].strike, got[1].call), (60000.0, false));
        assert_eq!(got[2].strike, 0.625);
    }
}
