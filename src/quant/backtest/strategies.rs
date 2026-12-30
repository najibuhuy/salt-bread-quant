//! The strategies. One for a single market says for each bar how much to hold,
//! from 1 (all long) over 0 to −1 (all short), knowing that bar and older ones
//! only. One for several markets gives the engine's orders itself.

use chrono::{DateTime, Datelike, NaiveDate};
use serde::Serialize;

use super::engine::Orders;
use crate::market::Bar;
use crate::quant::ta::{self, closes, ema, sma};

/// A number a strategy can be set by.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

const fn p(key: &'static str, label: &'static str, default: f64, min: f64, max: f64, step: f64) -> Param {
    Param { key, label, default, min, max, step }
}

/// Periods in bars.
const fn bars(key: &'static str, label: &'static str, default: f64, max: f64) -> Param {
    p(key, label, default, 1.0, max, 1.0)
}

#[derive(Clone, Copy)]
pub enum Rule {
    /// The part to hold at each bar.
    One(fn(&[Bar], &[f64]) -> Vec<f64>),
    Many(fn(&[&[Bar]], &[f64]) -> Vec<Orders>),
}

#[derive(Clone, Copy, Serialize)]
pub struct Strategy {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub about: &'static str,
    pub params: &'static [Param],
    /// Two settings the first of which must be below the second.
    pub ordered: Option<(&'static str, &'static str)>,
    /// How few markets it takes; more than 1 for those of several.
    pub markets: usize,
    #[serde(skip)]
    pub rule: Rule,
}

pub fn find(id: &str) -> Option<&'static Strategy> {
    ALL.iter().find(|s| s.id == id)
}

// ---- how positions are kept ------------------------------------------------

/// Long above 0, short below it, nothing at 0 or without a value.
fn sides(x: &[f64]) -> Vec<f64> {
    x.iter().map(|v| if *v > 0.0 { 1.0 } else if *v < 0.0 { -1.0 } else { 0.0 }).collect()
}

fn above(a: &[f64], b: &[f64]) -> Vec<f64> {
    sides(&ta::zip(a, b, |a, b| a - b))
}

/// What a bar says to someone holding, in turn: go long, go short, leave a
/// long, leave a short. Comparisons with a NaN are false, so nothing happens
/// until the indicators have settled.
struct Say(bool, bool, bool, bool);

fn keep(n: usize, say: impl Fn(usize) -> Say) -> Vec<f64> {
    let mut now = 0.0;
    (0..n)
        .map(|i| {
            let Say(long, short, leave_long, leave_short) = say(i);
            if (now > 0.0 && leave_long) || (now < 0.0 && leave_short) {
                now = 0.0;
            }
            if long {
                now = 1.0;
            } else if short {
                now = -1.0;
            }
            now
        })
        .collect()
}

/// Buys what fell below `low`, sells short what rose above `high`, and is out
/// again at `mid`.
fn fade(x: &[f64], low: f64, mid: f64, high: f64) -> Vec<f64> {
    keep(x.len(), |i| Say(x[i] < low, x[i] > high, x[i] >= mid, x[i] <= mid))
}

/// The day a bar belongs to. Days in the exchange's time can begin the evening
/// before by UTC, so a daily bar is looked at some hours in.
pub fn date(b: &[Bar], i: usize) -> NaiveDate {
    let daily = b.len() > 1 && b.windows(2).take(10).all(|w| w[1].t - w[0].t > 20 * 3_600_000);
    let t = b[i].t + if daily { 6 * 3_600_000 } else { 0 };
    DateTime::from_timestamp_millis(t).unwrap_or_default().date_naive()
}

fn whole(x: f64) -> usize {
    x.max(0.0).round() as usize
}

// ---- several markets -------------------------------------------------------

/// Orders for all markets on every `every`th bar from `first` on; `weigh` gives
/// the parts at a bar.
fn rebalance(m: &[&[Bar]], first: usize, every: usize, weigh: impl Fn(usize) -> Vec<f64>) -> Vec<Orders> {
    let n = m.first().map_or(0, |b| b.len());
    let mut out: Vec<Orders> = vec![vec![None; n]; m.len()];
    for i in (first..n).step_by(every.max(1)) {
        for (a, w) in weigh(i).into_iter().enumerate() {
            out[a][i] = Some(if w.is_finite() { w } else { 0.0 });
        }
    }
    out
}

/// The markets with a score, best first; ties as they were given.
fn ranked(scores: &[f64]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).filter(|&a| scores[a].is_finite()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order
}

fn all_closes(m: &[&[Bar]]) -> Vec<Vec<f64>> {
    m.iter().map(|b| closes(b)).collect()
}

/// Deviation of the bar-to-bar returns over the last `n`.
fn moves(c: &[f64], n: usize) -> Vec<f64> {
    ta::dev(&ta::roc(c, 1), n)
}

/// The nearest weights that are 0 or more and sum to 1 (Duchi et al., 2008).
fn onto_simplex(x: &[f64]) -> Vec<f64> {
    let mut s = x.to_vec();
    s.sort_by(|a, b| b.total_cmp(a));
    let (mut run, mut cut) = (0.0, 0.0);
    for (k, v) in s.iter().enumerate() {
        run += v;
        let c = (run - 1.0) / (k + 1) as f64;
        if v - c > 0.0 {
            cut = c;
        }
    }
    x.iter().map(|v| (v - cut).max(0.0)).collect()
}

/// Li and Hoi's OLMAR (2012): moves weight to what is far under its average.
fn olmar(m: &[&[Bar]], q: &[f64]) -> Vec<Orders> {
    let c = all_closes(m);
    let n = c[0].len();
    let k = m.len();
    let averages: Vec<Vec<f64>> = c.iter().map(|x| sma(x, whole(q[0]))).collect();
    let mut w = vec![1.0 / k as f64; k];
    let mut out: Vec<Orders> = vec![vec![None; n]; k];
    for i in 0..n {
        let hope: Vec<f64> = (0..k).map(|a| averages[a][i] / c[a][i]).collect();
        if hope.iter().any(|h| !h.is_finite()) {
            continue;
        }
        let mean = hope.iter().sum::<f64>() / k as f64;
        let expected: f64 = w.iter().zip(&hope).map(|(a, b)| a * b).sum();
        let spread: f64 = hope.iter().map(|h| (h - mean).powi(2)).sum();
        let push = if spread > 0.0 { ((q[1] - expected) / spread).max(0.0) } else { 0.0 };
        w = onto_simplex(&w.iter().zip(&hope).map(|(a, h)| a + push * (h - mean)).collect::<Vec<_>>());
        (0..k).for_each(|a| out[a][i] = Some(w[a]));
    }
    out
}

/// The first two markets against each other: when their spread is far from its
/// average the dear one is sold and the cheap one bought.
fn pairs(m: &[&[Bar]], q: &[f64]) -> Vec<Orders> {
    let logs: Vec<Vec<f64>> = m.iter().take(2).map(|b| b.iter().map(|b| b.c.ln()).collect()).collect();
    let (x, y, n, w) = (&logs[1], &logs[0], logs[0].len(), whole(q[0]));
    // The hedge from the window's own regression, and how far its last point
    // is off in deviations of the rest.
    let look = |i: usize| -> Option<(f64, f64)> {
        let (x, y) = (&x[i + 1 - w..=i], &y[i + 1 - w..=i]);
        let (mx, my) = (x.iter().sum::<f64>() / w as f64, y.iter().sum::<f64>() / w as f64);
        let sxx: f64 = x.iter().map(|v| (v - mx).powi(2)).sum();
        let beta = x.iter().zip(y).map(|(a, b)| (a - mx) * (b - my)).sum::<f64>() / sxx;
        let off = |k: usize| y[k] - my - beta * (x[k] - mx);
        let dev = ((0..w).map(|k| off(k).powi(2)).sum::<f64>() / w as f64).sqrt();
        (dev > 1e-12 && beta > 0.0).then(|| (off(w - 1) / dev, beta))
    };
    let mut out: Vec<Orders> = vec![vec![None; n]; m.len()];
    let mut now = 0.0;
    for i in w.max(3) - 1..n {
        let next = match look(i) {
            Some((z, _)) if now == 0.0 && z.abs() >= q[1] => -z.signum(),
            Some((z, _)) if now != 0.0 && z * now >= -q[2] => 0.0,
            // Moving apart instead of together: no longer a pair.
            None if now != 0.0 => 0.0,
            _ => now,
        };
        if next != now {
            now = next;
            let beta = look(i).map_or(1.0, |l| l.1);
            out[0][i] = Some(now / (1.0 + beta));
            out[1][i] = Some(-now * beta / (1.0 + beta));
        }
    }
    out
}

/// The first market follows the second: held the way the second went over the
/// last `q[0]` bars, when it went more than `q[1]` of its usual swing.
fn follow(m: &[&[Bar]], q: &[f64]) -> Vec<Orders> {
    let (c, k) = (closes(m[1]), whole(q[0]).max(1));
    let (went, usual) = (ta::roc(&c, k), moves(&c, 60));
    let mut out: Vec<Orders> = vec![vec![None; c.len()]; m.len()];
    let mut now = 0.0;
    for i in 0..c.len() {
        let far = q[1] * usual[i] * (k as f64).sqrt();
        let next = if went[i] > far { 1.0 } else if went[i] < -far { -1.0 } else { 0.0 };
        if next != now {
            now = next;
            out[0][i] = Some(now);
        }
    }
    out
}

// ---- the list --------------------------------------------------------------

const TREND: &str = "Trend";
const BREAKOUT: &str = "Breakout";
const REVERSION: &str = "Mean reversion";
const VOLUME: &str = "Volume";
const CALENDAR: &str = "Calendar";
const SEVERAL: &str = "Several markets";

macro_rules! one {
    ($id:literal, $name:literal, $group:expr, $about:literal, [$($p:expr),*], $order:expr, $rule:expr) => {
        Strategy {
            id: $id, name: $name, group: $group, about: $about, params: &[$($p),*], ordered: $order, markets: 1,
            rule: Rule::One($rule),
        }
    };
}

macro_rules! many {
    ($id:literal, $name:literal, $least:literal, $about:literal, [$($p:expr),*], $rule:expr) => {
        Strategy {
            id: $id, name: $name, group: SEVERAL, about: $about, params: &[$($p),*], ordered: None, markets: $least,
            rule: Rule::Many($rule),
        }
    };
}

const FAST_SLOW: Option<(&str, &str)> = Some(("fast", "slow"));
const LOW_HIGH: Option<(&str, &str)> = Some(("low", "high"));

pub static ALL: &[Strategy] = &[
    one!("hold", "Buy and hold", TREND, "Buys once and keeps it: what every other strategy has to beat.", [], None,
        |b, _| vec![1.0; b.len()]),
    one!("sma_cross", "Moving average cross", TREND, "Long while the fast simple average is above the slow one, short below it.",
        [bars("fast", "Fast average", 20.0, 200.0), bars("slow", "Slow average", 50.0, 400.0)], FAST_SLOW,
        |b, q| above(&sma(&closes(b), whole(q[0])), &sma(&closes(b), whole(q[1])))),
    one!("ema_cross", "Exponential average cross", TREND, "The same with averages that weigh recent prices more.",
        [bars("fast", "Fast average", 12.0, 200.0), bars("slow", "Slow average", 26.0, 400.0)], FAST_SLOW,
        |b, q| above(&ema(&closes(b), whole(q[0])), &ema(&closes(b), whole(q[1])))),
    one!("dema_cross", "Double exponential cross", TREND, "A cross of averages with most of their delay taken out.",
        [bars("fast", "Fast average", 10.0, 200.0), bars("slow", "Slow average", 30.0, 400.0)], FAST_SLOW,
        |b, q| above(&ta::dema(&closes(b), whole(q[0])), &ta::dema(&closes(b), whole(q[1])))),
    one!("tema_cross", "Triple exponential cross", TREND, "Quicker still than the double one, and more easily fooled.",
        [bars("fast", "Fast average", 10.0, 200.0), bars("slow", "Slow average", 30.0, 400.0)], FAST_SLOW,
        |b, q| above(&ta::tema(&closes(b), whole(q[0])), &ta::tema(&closes(b), whole(q[1])))),
    one!("triple_ma", "Three averages in order", TREND, "In the market only while the short, middle and long averages are in order.",
        [bars("fast", "Short average", 5.0, 100.0), bars("mid", "Middle average", 20.0, 200.0), bars("slow", "Long average", 60.0, 400.0)],
        Some(("fast", "mid")),
        |b, q| {
            let c = closes(b);
            let [x, y, z] = [q[0], q[1], q[2]].map(|n| sma(&c, whole(n)));
            (0..b.len()).map(|i| if x[i] > y[i] && y[i] > z[i] { 1.0 } else if x[i] < y[i] && y[i] < z[i] { -1.0 } else { 0.0 }).collect()
        }),
    one!("price_ma", "Price above its average", TREND, "Long while the price is above its long average (Faber, 2007).",
        [bars("n", "Average", 200.0, 400.0)], None,
        |b, q| above(&closes(b), &sma(&closes(b), whole(q[0])))),
    one!("hull_trend", "Hull average", TREND, "Follows the direction of Hull's average, which turns quickly.",
        [bars("n", "Average", 55.0, 300.0)], None,
        |b, q| { let h = ta::hull(&closes(b), whole(q[0])); above(&h, &ta::shift(&h, 1)) }),
    one!("kama_trend", "Adaptive average", TREND, "Price against Kaufman's average, which stands still when prices are noisy.",
        [bars("n", "Period", 20.0, 200.0)], None,
        |b, q| above(&closes(b), &ta::kama(&closes(b), whole(q[0])))),
    one!("macd_cross", "MACD cross", TREND, "Long while the MACD is above its signal line.",
        [bars("fast", "Fast average", 12.0, 100.0), bars("slow", "Slow average", 26.0, 200.0), bars("signal", "Signal", 9.0, 50.0)], FAST_SLOW,
        |b, q| sides(&ta::macd(&closes(b), whole(q[0]), whole(q[1]), whole(q[2]))[2])),
    one!("adx_trend", "Directional movement", TREND, "Follows Wilder's stronger side while the ADX says there is a trend.",
        [bars("n", "Period", 14.0, 100.0), p("least", "Least ADX", 25.0, 5.0, 60.0, 1.0)], None,
        |b, q| {
            let [x, up, down] = ta::adx(b, whole(q[0]));
            (0..b.len()).map(|i| if x[i] < q[1] { 0.0 } else { sides(&[up[i] - down[i]])[0] }).collect()
        }),
    one!("aroon", "Aroon", TREND, "Long while the highest price is more recent than the lowest.",
        [bars("n", "Period", 25.0, 200.0)], None,
        |b, q| { let [up, down] = ta::aroon(b, whole(q[0])); above(&up, &down) }),
    one!("supertrend", "Supertrend", TREND, "Turns when the price breaks a band a few average ranges away.",
        [bars("n", "Range period", 10.0, 100.0), p("width", "Width in ranges", 3.0, 0.5, 10.0, 0.5)], None,
        |b, q| sides(&ta::supertrend(b, whole(q[0]), q[1])[1])),
    one!("parabolic", "Parabolic stop", TREND, "Wilder's stop that speeds up behind the price, and turns when touched.",
        [p("step", "Step", 0.02, 0.005, 0.1, 0.005), p("most", "Most", 0.2, 0.05, 0.5, 0.05)], None,
        |b, q| sides(&ta::parabolic(b, q[0], q[1])[1])),
    one!("ichimoku", "Ichimoku cloud", TREND, "Long above the cloud with the conversion line above the base line; out below the base line.",
        [bars("fast", "Conversion", 9.0, 100.0), bars("slow", "Base", 26.0, 200.0), bars("wide", "Cloud", 52.0, 400.0)], FAST_SLOW,
        |b, q| {
            let [t, k, a, z] = ta::ichimoku(b, whole(q[0]), whole(q[1]), whole(q[2]));
            keep(b.len(), |i| {
                let c = b[i].c;
                Say(c > a[i] && c > z[i] && t[i] > k[i], c < a[i] && c < z[i] && t[i] < k[i], c < k[i], c > k[i])
            })
        }),
    one!("momentum", "Momentum", TREND, "Long when the price is higher than some bars ago, short when lower.",
        [bars("n", "Bars back", 126.0, 400.0)], None,
        |b, q| sides(&ta::roc(&closes(b), whole(q[0])))),
    one!("vol_momentum", "Momentum at even risk", TREND, "Momentum held smaller when the market swings more (Moskowitz, Ooi and Pedersen, 2012).",
        [bars("n", "Bars back", 252.0, 400.0), bars("window", "Swings over", 60.0, 250.0), p("risk", "Move a bar aimed at, %", 1.0, 0.1, 5.0, 0.1)], None,
        |b, q| {
            let c = closes(b);
            let (way, size) = (sides(&ta::roc(&c, whole(q[0]))), moves(&c, whole(q[1])));
            // In steps of a tenth, or every bar would be a trade.
            (0..b.len()).map(|i| if size[i] > 0.0 { way[i] * ((q[2] / size[i]).min(2.0) * 10.0).round() / 10.0 } else { 0.0 }).collect()
        }),
    one!("regression", "Regression slope", TREND, "Follows the slope of a straight line fitted to the latest prices.",
        [p("n", "Period", 50.0, 3.0, 300.0, 1.0)], None,
        |b, q| sides(&ta::regression(&closes(b), whole(q[0]))[1])),
    one!("awesome", "Awesome oscillator", TREND, "Long while the short average of the bars' middles is above the long one.",
        [bars("fast", "Fast", 5.0, 100.0), bars("slow", "Slow", 34.0, 200.0)], FAST_SLOW,
        |b, q| sides(&ta::awesome(b, whole(q[0]), whole(q[1])))),
    one!("tsi_cross", "True strength cross", TREND, "Blau's doubly smoothed momentum against its own average.",
        [bars("long", "Long smoothing", 25.0, 100.0), bars("short", "Short smoothing", 13.0, 100.0), bars("signal", "Signal", 7.0, 50.0)], None,
        |b, q| { let x = ta::tsi(&closes(b), whole(q[0]), whole(q[1])); above(&x, &ema(&x, whole(q[2]))) }),
    one!("vote", "Majority of five", TREND, "An average cross, MACD, Supertrend, RSI and channel vote; holds when enough agree.",
        [p("need", "Votes needed", 4.0, 3.0, 5.0, 1.0)], None,
        |b, q| {
            let c = closes(b);
            let mid = ta::zip(&ta::highest(&ta::highs(b), 50), &ta::lowest(&ta::lows(b), 50), |a, b| (a + b) / 2.0);
            let votes = [
                above(&sma(&c, 20), &sma(&c, 50)),
                sides(&ta::macd(&c, 12, 26, 9)[2]),
                sides(&ta::supertrend(b, 10, 3.0)[1]),
                sides(&ta::rsi(&c, 14).iter().map(|r| r - 50.0).collect::<Vec<_>>()),
                above(&c, &mid),
            ];
            (0..b.len()).map(|i| {
                let s: f64 = votes.iter().map(|v| v[i]).sum();
                // Four for and one against add up to 3.
                if s.abs() >= 2.0 * q[0] - 5.0 { s.signum() } else { 0.0 }
            }).collect()
        }),
    one!("donchian", "Channel breakout", BREAKOUT, "The Turtles' rule: buys a new high, leaves at a shorter low, and the reverse.",
        [bars("exit", "Leave after", 10.0, 200.0), bars("n", "Enter after", 20.0, 400.0)], Some(("exit", "n")),
        |b, q| {
            let (h, l) = (ta::highs(b), ta::lows(b));
            let before = |x: Vec<f64>| ta::shift(&x, 1);
            let (top, low) = (before(ta::highest(&h, whole(q[1]))), before(ta::lowest(&l, whole(q[1]))));
            let (cover, sell) = (before(ta::highest(&h, whole(q[0]))), before(ta::lowest(&l, whole(q[0]))));
            keep(b.len(), |i| Say(b[i].c > top[i], b[i].c < low[i], b[i].c < sell[i], b[i].c > cover[i]))
        }),
    one!("keltner", "Keltner breakout", BREAKOUT, "Buys a close above the average by some average ranges; leaves at the average.",
        [bars("n", "Average", 20.0, 200.0), bars("range", "Range period", 10.0, 100.0), p("width", "Width in ranges", 2.0, 0.5, 6.0, 0.25)], None,
        |b, q| {
            let (m, r) = (ema(&closes(b), whole(q[0])), ta::atr(b, whole(q[1])));
            keep(b.len(), |i| { let c = b[i].c; Say(c > m[i] + q[2] * r[i], c < m[i] - q[2] * r[i], c < m[i], c > m[i]) })
        }),
    one!("band_breakout", "Bollinger breakout", BREAKOUT, "Buys a close above the upper band; leaves at the middle.",
        [p("n", "Period", 20.0, 2.0, 200.0, 1.0), p("width", "Width in deviations", 2.0, 0.5, 4.0, 0.25)], None,
        |b, q| { let z = ta::zscore(&closes(b), whole(q[0])); keep(b.len(), |i| Say(z[i] > q[1], z[i] < -q[1], z[i] < 0.0, z[i] > 0.0)) }),
    one!("chandelier", "Chandelier exit", BREAKOUT, "Hangs a stop from the highest high; turns when the close breaks it.",
        [bars("n", "Period", 22.0, 200.0), p("width", "Width in ranges", 3.0, 0.5, 10.0, 0.5)], None,
        |b, q| {
            let (n, r) = (whole(q[0]), ta::atr(b, whole(q[0])));
            let hang = ta::shift(&ta::zip(&ta::highest(&ta::highs(b), n), &r, |h, r| h - q[1] * r), 1);
            let stand = ta::shift(&ta::zip(&ta::lowest(&ta::lows(b), n), &r, |l, r| l + q[1] * r), 1);
            keep(b.len(), |i| Say(b[i].c > stand[i] && b[i].c >= hang[i], b[i].c < hang[i], false, false))
        }),
    one!("dual_thrust", "Dual thrust", BREAKOUT, "Buys a close above the open by a part of the recent range, sells one below it.",
        [bars("n", "Range of", 4.0, 60.0), p("up", "Part above", 0.5, 0.1, 2.0, 0.1), p("down", "Part below", 0.5, 0.1, 2.0, 0.1)], None,
        |b, q| {
            let n = whole(q[0]);
            let c = closes(b);
            let one = ta::zip(&ta::highest(&ta::highs(b), n), &ta::lowest(&c, n), |a, b| a - b);
            let two = ta::zip(&ta::highest(&c, n), &ta::lowest(&ta::lows(b), n), |a, b| a - b);
            let range = ta::shift(&ta::zip(&one, &two, f64::max), 1);
            keep(b.len(), |i| Say(b[i].c > b[i].o + q[1] * range[i], b[i].c < b[i].o - q[2] * range[i], false, false))
        }),
    one!("range_breakout", "Range expansion", BREAKOUT, "Follows a close that moved more than usual from the one before.",
        [bars("n", "Range period", 14.0, 100.0), p("width", "Move in ranges", 1.0, 0.25, 4.0, 0.25)], None,
        |b, q| {
            let r = ta::shift(&ta::atr(b, whole(q[0])), 1);
            keep(b.len(), |i| {
                let m = if i > 0 { b[i].c - b[i - 1].c } else { f64::NAN };
                Say(m > q[1] * r[i], m < -q[1] * r[i], false, false)
            })
        }),
    one!("rsi", "RSI extremes", REVERSION, "Buys when the RSI is very low, sells short when very high, out at 50.",
        [p("n", "Period", 14.0, 2.0, 100.0, 1.0), p("low", "Buy below", 30.0, 5.0, 50.0, 1.0), p("high", "Sell above", 70.0, 50.0, 95.0, 1.0)], LOW_HIGH,
        |b, q| fade(&ta::rsi(&closes(b), whole(q[0])), q[1], 50.0, q[2])),
    one!("rsi2", "Two-bar RSI", REVERSION, "Connors' rule: buys a sharp dip in an uptrend, out above the short average.",
        [bars("trend", "Trend average", 200.0, 400.0), p("low", "Buy below", 10.0, 1.0, 40.0, 1.0), bars("exit", "Exit average", 5.0, 50.0)], None,
        |b, q| {
            let c = closes(b);
            let (r, t, x) = (ta::rsi(&c, 2), sma(&c, whole(q[0])), sma(&c, whole(q[2])));
            keep(b.len(), |i| Say(c[i] > t[i] && r[i] < q[1], c[i] < t[i] && r[i] > 100.0 - q[1], c[i] > x[i], c[i] < x[i]))
        }),
    one!("band_reversion", "Bollinger reversion", REVERSION, "Buys a close below the lower band and sells at the middle, and the reverse.",
        [p("n", "Period", 20.0, 2.0, 200.0, 1.0), p("width", "Width in deviations", 2.0, 0.5, 4.0, 0.25)], None,
        |b, q| fade(&ta::zscore(&closes(b), whole(q[0])), -q[1], 0.0, q[1])),
    one!("keltner_reversion", "Keltner reversion", REVERSION, "Buys a close some average ranges below the average, out at the average.",
        [bars("n", "Average", 20.0, 200.0), p("width", "Width in ranges", 2.0, 0.5, 6.0, 0.25)], None,
        |b, q| {
            let c = closes(b);
            let far = ta::zip(&ta::zip(&c, &ema(&c, whole(q[0])), |a, b| a - b), &ta::atr(b, whole(q[0])), |d, r| if r > 0.0 { d / r } else { f64::NAN });
            fade(&far, -q[1], 0.0, q[1])
        }),
    one!("stochastic", "Stochastic extremes", REVERSION, "Buys near the bottom of the recent range, sells short near its top.",
        [bars("n", "Period", 14.0, 100.0), bars("smooth", "Smoothing", 3.0, 20.0), p("low", "Buy below", 20.0, 5.0, 50.0, 1.0), p("high", "Sell above", 80.0, 50.0, 95.0, 1.0)], LOW_HIGH,
        |b, q| fade(&ta::stochastic(b, whole(q[0]), whole(q[1]), 3)[0], q[2], 50.0, q[3])),
    one!("williams", "Williams %R", REVERSION, "The same idea on Williams' scale, from −100 to 0.",
        [bars("n", "Period", 14.0, 100.0), p("low", "Buy below", -80.0, -95.0, -50.0, 1.0), p("high", "Sell above", -20.0, -50.0, -5.0, 1.0)], LOW_HIGH,
        |b, q| fade(&ta::williams_r(b, whole(q[0])), q[1], -50.0, q[2])),
    one!("cci", "Commodity channel", REVERSION, "Buys far below the usual distance from the average, sells short far above.",
        [p("n", "Period", 20.0, 2.0, 100.0, 1.0), p("far", "Distance", 100.0, 50.0, 300.0, 10.0)], None,
        |b, q| fade(&ta::cci(b, whole(q[0])), -q[1], 0.0, q[1])),
    one!("mfi", "Money flow extremes", REVERSION, "An RSI that counts volume: buys when money has been leaving.",
        [bars("n", "Period", 14.0, 100.0), p("low", "Buy below", 20.0, 5.0, 50.0, 1.0), p("high", "Sell above", 80.0, 50.0, 95.0, 1.0)], LOW_HIGH,
        |b, q| fade(&ta::mfi(b, whole(q[0])), q[1], 50.0, q[2])),
    one!("ultimate", "Ultimate oscillator", REVERSION, "Williams' mix of three periods: buys when low, sells short when high.",
        [p("low", "Buy below", 30.0, 10.0, 50.0, 1.0), p("high", "Sell above", 70.0, 50.0, 90.0, 1.0)], LOW_HIGH,
        |b, q| fade(&ta::ultimate(b, 7, 14, 28), q[0], 50.0, q[1])),
    one!("bar_strength", "Close within the bar", REVERSION, "Buys a close near the bar's low, sells one near its high.",
        [p("low", "Buy below", 0.2, 0.05, 0.5, 0.05), p("high", "Sell above", 0.8, 0.5, 0.95, 0.05)], LOW_HIGH,
        |b, q| { let s = ta::bar_strength(b); keep(b.len(), |i| Say(s[i] < q[0], s[i] > q[1], false, false)) }),
    one!("streak", "Losing streak", REVERSION, "Buys after several lower closes in a row, out at the first higher one, and the reverse.",
        [p("n", "Closes in a row", 3.0, 2.0, 10.0, 1.0)], None,
        |b, q| {
            let mut run = 0.0_f64;
            let runs: Vec<f64> = (0..b.len()).map(|i| {
                let way = if i == 0 { 0.0 } else { sides(&[b[i].c - b[i - 1].c])[0] };
                run = if way == 0.0 { 0.0 } else if way * run > 0.0 { run + way } else { way };
                run
            }).collect();
            keep(b.len(), |i| Say(runs[i] <= -q[0], runs[i] >= q[0], runs[i] > 0.0, runs[i] < 0.0))
        }),
    one!("gap_fade", "Fade the gap", REVERSION, "After an opening gap that the bar didn't close, bets on its closing for a few bars.",
        [p("gap", "Least gap, %", 1.0, 0.1, 10.0, 0.1), bars("hold", "Hold for", 3.0, 50.0)], None,
        |b, q| {
            let (mut now, mut left) = (0.0, 0);
            (0..b.len()).map(|i| {
                left -= 1;
                if left <= 0 { now = 0.0; }
                if i > 0 {
                    let (last, gap) = (b[i - 1].c, (b[i].o / b[i - 1].c - 1.0) * 100.0);
                    if gap.abs() >= q[0] && (b[i].c - last) * gap > 0.0 {
                        now = -gap.signum();
                        left = whole(q[1]) as i64;
                    }
                }
                now
            }).collect()
        }),
    one!("obv_trend", "On-balance volume", VOLUME, "Long while volume on rising bars outruns its own average.",
        [bars("n", "Average", 20.0, 200.0)], None,
        |b, q| { let x = ta::obv(b); above(&x, &sma(&x, whole(q[0]))) }),
    one!("money_flow", "Chaikin money flow", VOLUME, "Long while bars close near their highs on volume.",
        [bars("n", "Period", 20.0, 200.0), p("least", "Least flow", 0.05, 0.0, 0.5, 0.01)], None,
        |b, q| ta::cmf(b, whole(q[0])).iter().map(|f| if f.abs() > q[1] { f.signum() } else { 0.0 }).collect()),
    one!("vwap_trend", "Volume-weighted average", VOLUME, "Long while the price is above what the last buyers paid on average.",
        [bars("n", "Period", 20.0, 200.0)], None,
        |b, q| above(&closes(b), &ta::vwap(b, whole(q[0])))),
    one!("volume_breakout", "Breakout on volume", VOLUME, "Buys a new high only when volume is well above usual; leaves below the average.",
        [bars("n", "New high of", 20.0, 200.0), p("times", "Volume times usual", 1.5, 1.0, 5.0, 0.1)], None,
        |b, q| {
            let n = whole(q[0]);
            let volume: Vec<f64> = b.iter().map(|b| b.v).collect();
            let (usual, m) = (ta::shift(&sma(&volume, n), 1), sma(&closes(b), n));
            let (top, low) = (ta::shift(&ta::highest(&ta::highs(b), n), 1), ta::shift(&ta::lowest(&ta::lows(b), n), 1));
            keep(b.len(), |i| {
                let (c, busy) = (b[i].c, volume[i] > q[1] * usual[i]);
                Say(busy && c > top[i], busy && c < low[i], c < m[i], c > m[i])
            })
        }),
    one!("month_turn", "Turn of the month", CALENDAR, "Holds only from the last days of a month into the first of the next.",
        [p("from", "From day", 26.0, 15.0, 31.0, 1.0), p("to", "To day", 3.0, 1.0, 14.0, 1.0)], None,
        |b, q| (0..b.len()).map(|i| { let d = f64::from(date(b, i).day()); f64::from(d >= q[0] || d <= q[1]) }).collect()),
    one!("winter", "Sell in May", CALENDAR, "Holds from one month to another only: November to April by default.",
        [p("from", "First month", 11.0, 1.0, 12.0, 1.0), p("to", "Last month", 4.0, 1.0, 12.0, 1.0)], None,
        |b, q| (0..b.len()).map(|i| {
            let m = f64::from(date(b, i).month());
            f64::from(if q[0] <= q[1] { m >= q[0] && m <= q[1] } else { m >= q[0] || m <= q[1] })
        }).collect()),
    one!("weekday", "Day of the week", CALENDAR, "Buys after the close of one weekday and sells after another's (1 is Monday).",
        [p("buy", "Buy after day", 5.0, 1.0, 7.0, 1.0), p("sell", "Sell after day", 1.0, 1.0, 7.0, 1.0)], None,
        |b, q| keep(b.len(), |i| { let d = f64::from(date(b, i).weekday().number_from_monday()); Say(d == q[0] && q[0] != q[1], false, d == q[1], false) })),

    many!("equal", "Equal parts", 2, "The same money in each market, evened out now and then.",
        [bars("every", "Rebalance every", 21.0, 260.0)],
        |m, q| rebalance(m, 0, whole(q[0]), |_| vec![1.0 / m.len() as f64; m.len()])),
    many!("rotation", "Momentum rotation", 2, "Holds the strongest few markets, and cash for those that fell (Antonacci's dual momentum).",
        [bars("n", "Bars back", 126.0, 400.0), p("top", "Hold how many", 2.0, 1.0, 20.0, 1.0), bars("every", "Rebalance every", 21.0, 260.0)],
        |m, q| {
            let gains: Vec<Vec<f64>> = all_closes(m).iter().map(|c| ta::roc(c, whole(q[0]))).collect();
            let top = whole(q[1]).clamp(1, m.len());
            rebalance(m, whole(q[0]), whole(q[2]), |i| {
                let now: Vec<f64> = gains.iter().map(|g| g[i]).collect();
                let mut w = vec![0.0; m.len()];
                ranked(&now).into_iter().take(top).filter(|&a| now[a] > 0.0).for_each(|a| w[a] = 1.0 / top as f64);
                w
            })
        }),
    many!("trend_basket", "Trend basket", 2, "An equal part in each market that is above its long average, cash for the rest.",
        [bars("n", "Average", 200.0, 400.0), bars("every", "Rebalance every", 21.0, 260.0)],
        |m, q| {
            let c = all_closes(m);
            let up: Vec<Vec<f64>> = c.iter().map(|c| above(c, &sma(c, whole(q[0])))).collect();
            rebalance(m, whole(q[0]) - 1, whole(q[1]), |i| up.iter().map(|u| u[i].max(0.0) / m.len() as f64).collect())
        }),
    many!("calm", "Calmest markets", 2, "Holds the few markets that swing least (the low-volatility effect).",
        [p("n", "Swings over", 60.0, 5.0, 250.0, 1.0), p("top", "Hold how many", 2.0, 1.0, 20.0, 1.0), bars("every", "Rebalance every", 21.0, 260.0)],
        |m, q| {
            let swings: Vec<Vec<f64>> = all_closes(m).iter().map(|c| moves(c, whole(q[0]))).collect();
            let top = whole(q[1]).clamp(1, m.len());
            rebalance(m, whole(q[0]), whole(q[2]), |i| {
                let mut w = vec![0.0; m.len()];
                ranked(&swings.iter().map(|s| -s[i]).collect::<Vec<_>>()).into_iter().take(top).for_each(|a| w[a] = 1.0 / top as f64);
                w
            })
        }),
    many!("even_risk", "Parts by calm", 2, "Holds every market, less of those that swing more, so each adds a like risk.",
        [p("n", "Swings over", 60.0, 5.0, 250.0, 1.0), bars("every", "Rebalance every", 21.0, 260.0)],
        |m, q| {
            let swings: Vec<Vec<f64>> = all_closes(m).iter().map(|c| moves(c, whole(q[0]))).collect();
            rebalance(m, whole(q[0]), whole(q[1]), |i| {
                let inverse: Vec<f64> = swings.iter().map(|s| if s[i] > 0.0 { 1.0 / s[i] } else { 0.0 }).collect();
                let sum: f64 = inverse.iter().sum();
                inverse.iter().map(|v| if sum > 0.0 { v / sum } else { 0.0 }).collect()
            })
        }),
    many!("losers", "Losers against winners", 2, "Buys what fell most lately and sells short what rose most (Lo and MacKinlay's reversal).",
        [bars("n", "Bars back", 5.0, 60.0), p("top", "How many a side", 1.0, 1.0, 10.0, 1.0), bars("every", "Rebalance every", 5.0, 60.0)],
        |m, q| {
            let gains: Vec<Vec<f64>> = all_closes(m).iter().map(|c| ta::roc(c, whole(q[0]))).collect();
            let k = whole(q[1]).clamp(1, m.len() / 2);
            rebalance(m, whole(q[0]), whole(q[2]), |i| {
                let order = ranked(&gains.iter().map(|g| g[i]).collect::<Vec<_>>());
                let mut w = vec![0.0; m.len()];
                if order.len() >= 2 * k {
                    order[..k].iter().for_each(|&a| w[a] = -0.5 / k as f64);
                    order[order.len() - k..].iter().for_each(|&a| w[a] = 0.5 / k as f64);
                }
                w
            })
        }),
    many!("olmar", "Reversion portfolio", 2, "Moves money each bar to markets far under their averages (Li and Hoi's OLMAR, 2012).",
        [p("n", "Average", 5.0, 2.0, 60.0, 1.0), p("hope", "Return sought", 1.1, 1.0, 20.0, 0.1)], olmar),
    many!("pairs", "Pair trading", 2, "Bets that the first two markets, when far apart, come together again.",
        [p("n", "Period", 60.0, 10.0, 250.0, 1.0), p("enter", "Enter at deviations", 2.0, 0.5, 4.0, 0.25), p("leave", "Leave at", 0.5, 0.0, 2.0, 0.25)], pairs),
    many!("follow", "Leader and follower", 2, "Trades the first market the way the second one just moved, for markets where one tends to lead the other, such as oil and an oil share.",
        [p("n", "Moves over bars", 5.0, 1.0, 100.0, 1.0), p("far", "Moved more than usual swings", 1.0, 0.0, 4.0, 0.25)], follow),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::ta::tests::walk;

    fn defaults(s: &Strategy) -> Vec<f64> {
        s.params.iter().map(|p| p.default).collect()
    }

    /// What it orders: for one market, what it holds.
    fn play(s: &Strategy, m: &[&[Bar]], q: &[f64]) -> Vec<Vec<Option<f64>>> {
        match s.rule {
            Rule::One(f) => vec![f(m[0], q).into_iter().map(Some).collect()],
            Rule::Many(f) => f(m, q),
        }
    }

    #[test]
    fn none_of_them_sees_the_future() {
        let markets: Vec<Vec<Bar>> = (0..4).map(|k| walk(700, 40 + k)).collect();
        for s in ALL {
            let q = defaults(s);
            let whole: Vec<&[Bar]> = markets.iter().map(|b| &b[..]).collect();
            let full = play(s, &whole, &q);
            for cut in [420, 511, 699] {
                let part: Vec<&[Bar]> = markets.iter().map(|b| &b[..cut]).collect();
                for (a, (x, y)) in play(s, &part, &q).iter().zip(&full).enumerate() {
                    assert_eq!(x[..], y[..cut], "{} market {a} cut at {cut}", s.id);
                }
            }
        }
    }

    #[test]
    fn each_trades_within_bounds_and_describes_itself() {
        let markets: Vec<Vec<Bar>> = (0..4).map(|k| walk(900, 70 + k)).collect();
        let m: Vec<&[Bar]> = markets.iter().map(|b| &b[..]).collect();
        let mut ids = std::collections::HashSet::new();
        for s in ALL {
            assert!(ids.insert(s.id) && s.about.ends_with('.'), "{}", s.id);
            for p in s.params {
                assert!(p.min <= p.default && p.default <= p.max && p.step > 0.0, "{} {}", s.id, p.key);
            }
            if let Some((a, b)) = s.ordered {
                let of = |k| s.params.iter().find(|p| p.key == k).unwrap().default;
                assert!(of(a) < of(b), "{}", s.id);
            }
            let orders = play(s, &m, &defaults(s));
            assert!(orders.iter().all(|o| o.len() == 900), "{}", s.id);
            let given: Vec<f64> = orders.iter().flatten().flatten().copied().collect();
            assert!(given.iter().all(|w| w.is_finite() && w.abs() <= 2.0), "{}", s.id);
            assert!(given.iter().any(|w| *w != 0.0), "{} never trades", s.id);
            if s.markets > 1 {
                for i in 0..900 {
                    let sum: f64 = orders.iter().filter_map(|o| o[i]).map(f64::abs).sum();
                    assert!(sum <= 1.0 + 1e-9, "{} holds {sum} at {i}", s.id);
                }
            }
        }
    }

    #[test]
    fn the_ends_of_their_settings_and_very_short_histories() {
        let markets: Vec<Vec<Bar>> = (0..3).map(|k| walk(300, 90 + k)).collect();
        let flat: Vec<Bar> = (0..300).map(|i| Bar { t: i * 86_400_000, o: 5.0, h: 5.0, l: 5.0, c: 5.0, v: 0.0 }).collect();
        for s in ALL {
            for q in [s.params.iter().map(|p| p.min).collect::<Vec<_>>(), s.params.iter().map(|p| p.max).collect(), defaults(s)] {
                for n in [0, 1, 2, 3, 30, 300] {
                    let m: Vec<&[Bar]> = markets.iter().map(|b| &b[..n]).collect();
                    let same: Vec<&[Bar]> = vec![&flat[..n]; 3];
                    for o in [play(s, &m, &q), play(s, &same, &q)] {
                        assert!(o.iter().all(|o| o.len() == n && o.iter().flatten().all(|w| w.is_finite())), "{} of {n}", s.id);
                    }
                }
            }
        }
    }

    #[test]
    fn some_by_hand() {
        let of = |c: &[f64]| -> Vec<Bar> {
            c.iter().enumerate().map(|(i, c)| Bar { t: i as i64 * 86_400_000, o: *c, h: c + 1.0, l: c - 1.0, c: *c, v: 1.0 }).collect()
        };
        let run = |id: &str, b: &[Bar], q: &[f64]| match find(id).unwrap().rule {
            Rule::One(f) => f(b, q),
            Rule::Many(_) => unreachable!(),
        };
        // Down twice, up, up twice, down.
        assert_eq!(run("streak", &of(&[9.0, 8.0, 7.0, 8.0, 9.0, 8.0]), &[2.0]), [0.0, 0.0, 1.0, 0.0, -1.0, 0.0]);
        assert_eq!(run("sma_cross", &of(&[1.0, 2.0, 3.0, 2.0, 1.0]), &[1.0, 3.0]), [0.0, 0.0, 1.0, -1.0, -1.0]);
        // A new high of 3 bars by the close, then a low of 1 bar.
        assert_eq!(run("donchian", &of(&[5.0, 5.0, 5.0, 7.0, 7.0, 4.5]), &[1.0, 3.0]), [0.0, 0.0, 0.0, 1.0, 1.0, 0.0]);
        // 1970 began on a Thursday: bought after Friday, sold after Monday.
        assert_eq!(run("weekday", &of(&[5.0; 7]), &[5.0, 1.0]), [0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
        // The leader rises, stands still, then falls; the follower is held so.
        let lead: Vec<f64> = (0..90).map(|i| if i < 70 { 100.0 + (i % 2) as f64 } else if i < 75 { 120.0 } else { 90.0 }).collect();
        let lead = of(&lead);
        let own = of(&vec![50.0; 90]);
        let Rule::Many(rule) = find("follow").unwrap().rule else { unreachable!() };
        let o = rule(&[&own[..], &lead[..]], &[1.0, 1.5]);
        let said: Vec<(usize, f64)> = o[0].iter().enumerate().filter_map(|(i, w)| w.map(|w| (i, w))).collect();
        assert_eq!(said, [(70, 1.0), (71, 0.0), (75, -1.0), (76, 0.0)]);
        assert!(o[1].iter().all(|w| w.is_none()));
        let w = onto_simplex(&[0.9, 0.4, -0.3]);
        assert!((w[0] - 0.75).abs() < 1e-12 && (w[1] - 0.25).abs() < 1e-12 && w[2] == 0.0);
    }
}
