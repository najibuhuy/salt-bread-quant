//! Where a perpetual's open positions would be liquidated, estimated: no
//! exchange says it.
//!
//! The model comes, through OpenBar (MIT), from
//! <https://github.com/zadescoxp/order-flow-screener> (Apache-2.0, commit
//! d65197f): rewritten in Rust and changed.
//!
//! Open interest that rises over a bar is positions opened near its typical
//! price, longs and shorts by what takers bought and sold. They are spread
//! over the usual leverages, each liquidated at a price that follows from its
//! entry. What waits at a price stays until the market trades through it, and
//! shrinks as open interest falls.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::id::{Crypto, MarketId};
use super::interval::Interval;
use super::{binance, gate, mock, Bar, Market, MarketError, Result};
use crate::model::now_ms;

const BINS: usize = 240;
/// Bins pooled each side of one, so that a band reads as one level.
const POOL: usize = 2;
/// Leverage, and the share of positions taken at it.
const TIERS: [(f64, f64); 4] = [(10.0, 0.25), (25.0, 0.30), (50.0, 0.25), (100.0, 0.20)];
/// The lowest maintenance margin of the big exchanges.
const MARGIN: f64 = 0.004;

/// The span asked for: its bars' size and how many.
const WINDOWS: [(&str, &str, usize); 4] = [("12h", "5m", 144), ("24h", "5m", 288), ("3d", "15m", 288), ("7d", "1h", 168)];

/// A bar as the model reads it.
#[derive(Clone, Copy, Debug)]
struct LevelBar {
    t: i64,
    h: f64,
    l: f64,
    c: f64,
    /// Open interest at its close, in coins; 0 when unknown.
    oi: f64,
    /// Of its volume, what takers bought: 0 to 1.
    buy: f64,
}

/// Where a position is liquidated, on isolated margin.
fn liq_price(entry: f64, leverage: f64, long: bool) -> f64 {
    if long {
        entry * (1.0 - 1.0 / leverage + MARGIN)
    } else {
        entry * (1.0 + 1.0 / leverage - MARGIN)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    lo: f64,
    hi: f64,
}

impl Range {
    /// The bars' range and 35% of it on each side, at least 4% off the last
    /// close, so that the nearer liquidations show.
    fn of(bars: &[LevelBar]) -> Option<Self> {
        let lo = bars.iter().map(|b| b.l).filter(|p| *p > 0.0).reduce(f64::min)?;
        let hi = bars.iter().map(|b| b.h).filter(|p| *p > 0.0).reduce(f64::max)?;
        let last = bars.last().map(|b| b.c).filter(|c| *c > 0.0).unwrap_or((lo + hi) / 2.0);
        let pad = ((hi - lo) * 0.35).max(last * 0.02);
        Some(Self { lo: (lo - pad).min(last * 0.96).max(0.0), hi: (hi + pad).max(last * 1.04) })
    }

    /// The bin a price falls in, outside `0..BINS` when out of range.
    fn bin(&self, price: f64) -> i64 {
        ((price - self.lo) / (self.hi - self.lo) * BINS as f64).floor() as i64
    }

    fn slot(&self, price: f64) -> Option<usize> {
        usize::try_from(self.bin(price)).ok().filter(|b| *b < BINS)
    }

    /// A bin's middle.
    fn price(&self, bin: usize) -> f64 {
        self.lo + (bin as f64 + 0.5) / BINS as f64 * (self.hi - self.lo)
    }
}

/// What waits at each price after each bar, in the quote coin: the bin `b` of
/// column `c` at `c * BINS + b`.
struct Map {
    long: Vec<f32>,
    short: Vec<f32>,
    /// The 99th percentile of the cells that hold anything.
    scale: f64,
}

fn build(bars: &[LevelBar], r: Range) -> Map {
    let mut m = Map { long: Vec::new(), short: Vec::new(), scale: 0.0 };
    let (mut long, mut short) = ([0.0f64; BINS], [0.0f64; BINS]);
    let mut before = 0.0;
    for b in bars {
        // Trading through a price liquidates what waits there: longs' below
        // their entries, shorts' above.
        if r.hi > r.lo && b.l > 0.0 && b.h > 0.0 {
            long.iter_mut().skip(r.bin(b.l).max(0) as usize).for_each(|x| *x = 0.0);
            short.iter_mut().take((r.bin(b.h) + 1).max(0) as usize).for_each(|x| *x = 0.0);
        }
        if b.oi > 0.0 && before > 0.0 {
            if b.oi > before {
                let entry = (b.h + b.l + b.c) / 3.0;
                let opened = (b.oi - before) * entry;
                let buy = b.buy.clamp(0.0, 1.0);
                for (leverage, weight) in TIERS {
                    if let Some(i) = r.slot(liq_price(entry, leverage, true)) {
                        long[i] += opened * buy * weight;
                    }
                    if let Some(i) = r.slot(liq_price(entry, leverage, false)) {
                        short[i] += opened * (1.0 - buy) * weight;
                    }
                }
            } else {
                let keep = b.oi / before;
                long.iter_mut().chain(&mut short).for_each(|x| *x *= keep);
            }
        }
        if b.oi > 0.0 {
            before = b.oi;
        }
        m.long.extend(long.iter().map(|x| *x as f32));
        m.short.extend(short.iter().map(|x| *x as f32));
    }
    let mut held: Vec<f32> = m.long.iter().zip(&m.short).map(|(l, s)| l + s).filter(|x| *x > 0.0).collect();
    held.sort_by(f32::total_cmp);
    if !held.is_empty() {
        m.scale = held[((held.len() as f64 * 0.99) as usize).min(held.len() - 1)] as f64;
    }
    m
}

impl Map {
    /// A byte a cell, 0 to 16 against the scale.
    fn levels(&self) -> Vec<u8> {
        let level = |(l, s): (&f32, &f32)| {
            if self.scale > 0.0 {
                (((l + s) as f64 / self.scale).min(1.0) * 16.0) as u8
            } else {
                0
            }
        };
        self.long.iter().zip(&self.short).map(level).collect()
    }

    /// The strongest band of shorts over `price` and of longs under it, in the
    /// last column: their middle and what waits there.
    fn bands(&self, r: Range, price: f64) -> [Option<(f64, f64)>; 2] {
        let last = self.long.len().saturating_sub(BINS);
        let pooled = |side: &[f32], b: usize| -> f64 {
            side[last + b.saturating_sub(POOL)..=last + (b + POOL).min(BINS - 1)].iter().map(|x| *x as f64).sum()
        };
        let strongest = |side: &[f32], fits: &dyn Fn(f64) -> bool| {
            let mut best: Option<(f64, f64)> = None;
            for b in (0..BINS).filter(|b| side.get(last + b).is_some_and(|x| *x > 0.0) && fits(r.price(*b))) {
                let held = pooled(side, b);
                if best.is_none_or(|(_, most)| held > most) {
                    best = Some((r.price(b), held));
                }
            }
            best
        };
        [strongest(&self.short, &|p| p > price), strongest(&self.long, &|p| p < price)]
    }
}

/// Gives each bar the open interest at its close: the sample taken then, else
/// at its open, else the bar before's.
fn attach(bars: &mut [LevelBar], samples: &HashMap<i64, f64>, period: i64) {
    let mut last = 0.0;
    for b in bars {
        last = *samples.get(&(b.t + period)).or_else(|| samples.get(&b.t)).unwrap_or(&last);
        b.oi = last;
    }
}

/// Written out rather than a dependency for one route.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = u32::from(c[0]) << 16 | u32::from(*c.get(1).unwrap_or(&0)) << 8 | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// A result holds until the next period has closed and the exchange has had a
/// little time to put out its open interest.
fn holds(now: i64, period: i64) -> Duration {
    let wait = (now.div_euclid(period) + 1) * period - now + 20_000;
    Duration::from_millis(wait.max(30_000) as u64)
}

type Bars = Vec<(Bar, f64)>;
type Samples = HashMap<i64, f64>;

impl Market {
    pub async fn liqmap(&self, id: &MarketId, window: &str) -> Result<Arc<Value>> {
        let (window, period, n) = *WINDOWS
            .iter()
            .find(|w| w.0 == window)
            .ok_or_else(|| MarketError::Bad("window must be 12h, 24h, 3d or 7d".into()))?;
        let ex = id
            .crypto()
            .filter(|_| id.perp)
            .ok_or_else(|| MarketError::Bad(format!("{id} is not a perpetual: nothing of it is liquidated")))?;
        if ex == Crypto::Bitget && !self.mock {
            return Err(MarketError::Bad("BITGET has no open interest history to estimate from".into()));
        }
        let iv = Interval::parse(period).expect("a period");
        self.values
            .get(&format!("liqmap|{id}|{window}"), holds(now_ms(), iv.ms()), || async {
                let (bars, samples) = self.positions(ex, id, iv, n + 1).await?;
                let map = answer(bars, &samples, iv.ms()).ok_or_else(|| {
                    MarketError::Upstream(format!("{id} has too little history to estimate from"))
                })?;
                let mut map = map;
                map["id"] = json!(id.to_string());
                map["window"] = json!(window);
                map["period"] = json!(iv.ms());
                Ok(Arc::new(map))
            })
            .await
    }

    /// The newest `n` bars with their taker buys' share, and open interest.
    async fn positions(&self, ex: Crypto, id: &MarketId, iv: Interval, n: usize) -> Result<(Bars, Samples)> {
        let newest = async || -> Result<Vec<Bar>> {
            let (mut bars, _) = self.base_bars(id, iv, super::session::Session::Usual, i64::MAX / 4, n).await?;
            bars.drain(..bars.len().saturating_sub(n));
            Ok(bars)
        };
        let half = |bars: Vec<Bar>| -> Bars { bars.into_iter().map(|b| (b, 0.5)).collect() };
        if self.mock {
            let points = mock::open_interest(id, iv, n).1;
            let bars = newest().await?.into_iter().map(|b| (b, mock::taker_share(id, &b))).collect();
            return Ok((bars, samples_of(points)));
        }
        match ex {
            Crypto::Binance => {
                let (bars, oi) = tokio::join!(binance::taker_bars(self, id, iv, n), binance::open_interest(self, id, iv, n));
                let share = |(b, bought): (Bar, f64)| (b, if b.v > 0.0 { bought / b.v } else { 0.5 });
                Ok((bars?.into_iter().map(share).collect(), samples_of(oi?.1)))
            }
            Crypto::Gate => {
                let (bars, stats) = tokio::join!(newest(), gate::stats(self, id, iv, n));
                let stats = stats?;
                // Each is of the period that ended then.
                let shares: HashMap<i64, f64> = stats.iter().filter_map(|(p, s)| Some((p.0 - iv.ms(), (*s)?))).collect();
                let bars = bars?.into_iter().map(|b| (b, *shares.get(&b.t).unwrap_or(&0.5))).collect();
                Ok((bars, samples_of(stats.into_iter().map(|s| s.0).collect())))
            }
            // These don't say who took.
            Crypto::Bybit => {
                let (bars, oi) = tokio::join!(newest(), super::bybit::open_interest(self, id, iv, n));
                Ok((half(bars?), samples_of(oi?.1)))
            }
            Crypto::Okx => {
                let (bars, oi) = tokio::join!(newest(), super::okx::open_interest(self, id, iv, n));
                Ok((half(bars?), samples_of(oi?.1)))
            }
            Crypto::Bitget | Crypto::Mexc => Err(MarketError::Bad(format!("{} has no open interest history", ex.prefix()))),
        }
    }
}

fn samples_of(points: Vec<super::OiPoint>) -> Samples {
    points.into_iter().filter_map(|(t, oi, _)| Some((t, oi.filter(|x| *x > 0.0)?))).collect()
}

fn answer(bars: Bars, samples: &Samples, period: i64) -> Option<Value> {
    let mut bars: Vec<LevelBar> = bars
        .into_iter()
        .filter(|(b, _)| b.h > 0.0 && b.l > 0.0 && b.c > 0.0)
        .map(|(b, buy)| LevelBar { t: b.t, h: b.h, l: b.l, c: b.c, oi: 0.0, buy })
        .collect();
    if bars.len() < 2 || samples.is_empty() {
        return None;
    }
    attach(&mut bars, samples, period);
    let range = Range::of(&bars)?;
    let map = build(&bars, range);
    let price = bars.last()?.c;
    let [above, below] = map.bands(range, price).map(|b| b.map(|(p, n)| json!({ "price": p, "notional": n.round() })));
    Some(json!({
        "times": bars.iter().map(|b| b.t).collect::<Vec<_>>(),
        "lo": range.lo, "hi": range.hi, "bins": BINS,
        "levels": base64(&map.levels()), "scale": map.scale,
        "above": above, "below": below, "ts": now_ms(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(t: i64, h: f64, l: f64, c: f64, oi: f64, buy: f64) -> LevelBar {
        LevelBar { t, h, l, c, oi, buy }
    }

    #[test]
    fn liquidation_prices() {
        assert!((liq_price(100.0, 10.0, true) - 90.4).abs() < 1e-9);
        assert!((liq_price(100.0, 10.0, false) - 109.6).abs() < 1e-9);
        assert!((liq_price(100.0, 100.0, true) - 99.4).abs() < 1e-9);
    }

    #[test]
    fn the_range_is_widened() {
        // 35% of 90..110 on both sides.
        assert_eq!(Range::of(&[bar(0, 110.0, 90.0, 100.0, 0.0, 0.5)]).unwrap(), Range { lo: 83.0, hi: 117.0 });
        // A quiet market still shows 4% each way.
        let r = Range::of(&[bar(0, 100.0, 100.0, 100.0, 0.0, 0.5)]).unwrap();
        assert!((r.lo - 96.0).abs() < 1e-9 && (r.hi - 104.0).abs() < 1e-9);
        assert!(Range::of(&[]).is_none());
        assert_eq!((r.bin(95.0) < 0, r.slot(95.0), r.slot(96.01), r.slot(104.5)), (true, None, Some(0), None));
    }

    #[test]
    fn positions_open_wait_and_go() {
        let r = Range { lo: 80.0, hi: 120.0 };
        let sum = |v: &[f32], c: usize| v[c * BINS..(c + 1) * BINS].iter().map(|x| *x as f64).sum::<f64>();
        let bars = [
            bar(0, 100.0, 100.0, 100.0, 1000.0, 0.5),
            bar(1, 100.0, 100.0, 100.0, 1100.0, 0.75), // 100 coins opened at 100: 10,000
            bar(2, 100.0, 100.0, 100.0, 550.0, 0.5),   // half of all closed
            bar(3, 100.0, 95.0, 96.0, 550.0, 0.5),         // through the longs' at 96.4, 98.4 and 99.4
            bar(4, 111.0, 96.0, 110.0, 550.0, 0.5),    // through every short's
        ];
        let m = build(&bars, r);
        assert_eq!(sum(&m.long, 0), 0.0, "the first has nothing to compare with");
        assert!((sum(&m.long, 1) - 7500.0).abs() < 1.0 && (sum(&m.short, 1) - 2500.0).abs() < 1.0);
        assert!((sum(&m.long, 2) - 3750.0).abs() < 1.0 && (sum(&m.short, 2) - 1250.0).abs() < 1.0);
        // Only the longs at ten times, liquidated at 90.4, are left.
        assert!((sum(&m.long, 3) - 3750.0 * 0.25).abs() < 1.0, "{}", sum(&m.long, 3));
        assert!((sum(&m.short, 3) - 1250.0).abs() < 1.0);
        assert_eq!(sum(&m.short, 4), 0.0);
        let at = r.slot(liq_price(100.0, 10.0, true)).unwrap();
        assert!((m.long[BINS + at] - 1875.0).abs() < 0.1);
        // The strongest there is reads 16, nothing reads 0.
        let levels = m.levels();
        assert_eq!((levels.len(), levels.iter().max(), levels[0]), (5 * BINS, Some(&16), 0));
    }

    #[test]
    fn finds_the_strongest_bands() {
        let r = Range { lo: 0.0, hi: 240.0 }; // a bin a unit
        let mut m = Map { long: vec![0.0; 2 * BINS], short: vec![0.0; 2 * BINS], scale: 1.0 };
        m.long[50] = 1e9; // an older column doesn't count
        let last = BINS;
        (m.long[last + 80], m.long[last + 82], m.long[last + 60]) = (5.0, 4.0, 8.0);
        (m.short[last + 150], m.short[last + 90]) = (3.0, 99.0);
        let [above, below] = m.bands(r, 100.0);
        assert_eq!(above, Some((150.5, 3.0)), "shorts under the price aren't over it");
        // 5 and 4, two bins apart, are one band of 9: more than the 8.
        assert_eq!(below, Some((80.5, 9.0)));
        assert_eq!(m.bands(r, 200.0)[0], None);
    }

    #[test]
    fn open_interest_is_that_at_the_close() {
        let mut bars = [0, 10, 20, 30].map(|t| bar(t, 1.0, 1.0, 1.0, 0.0, 0.5));
        attach(&mut bars, &HashMap::from([(10, 5.0), (20, 6.0), (30, 7.0)]), 10);
        assert_eq!(bars.map(|b| b.oi), [5.0, 6.0, 7.0, 7.0], "the open bar has the last known");
        attach(&mut bars, &HashMap::from([(10, 5.0)]), 10);
        assert_eq!(bars.map(|b| b.oi), [5.0, 5.0, 5.0, 5.0]);
        attach(&mut bars, &HashMap::from([(30, 5.0)]), 10);
        assert_eq!(bars.map(|b| b.oi), [0.0, 0.0, 5.0, 5.0]);
    }

    #[test]
    fn encodes_like_any_base64() {
        for (raw, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(raw.as_bytes()), want);
        }
        assert_eq!(base64(&[255, 254, 253]), "//79");
    }

    #[test]
    fn holds_until_the_next_period_is_out() {
        assert_eq!(holds(300_000 * 7 + 100_000, 300_000), Duration::from_secs(220));
        assert_eq!(holds(300_000 * 8 - 1000, 300_000), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn answers_offline() {
        let m = Market::new(true).unwrap();
        let id = |s: &str| MarketId::parse(s).unwrap();
        for (window, columns) in [("12h", 145), ("24h", 289), ("3d", 289), ("7d", 169)] {
            let v = m.liqmap(&id("BINANCE:BTCUSDT.P"), window).await.unwrap();
            assert_eq!((v["times"].as_array().unwrap().len(), v["bins"].as_u64()), (columns, Some(240)), "{window}");
            assert_eq!(v["levels"].as_str().unwrap().len(), (columns * BINS).div_ceil(3) * 4);
            assert!(v["scale"].as_f64().unwrap() > 0.0 && v["lo"].as_f64() < v["hi"].as_f64());
            assert!(v["above"].is_object() || v["below"].is_object(), "{window}");
        }
        assert!(matches!(m.liqmap(&id("BINANCE:BTCUSDT"), "24h").await, Err(MarketError::Bad(_))));
        assert!(matches!(m.liqmap(&id("US:AAPL"), "24h").await, Err(MarketError::Bad(_))));
        assert!(matches!(m.liqmap(&id("BINANCE:BTCUSDT.P"), "1d").await, Err(MarketError::Bad(_))));
    }
}
