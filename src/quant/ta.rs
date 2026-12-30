//! Technical indicators for the backtests. Each gives a value per bar, NaN
//! until there are enough, and uses that bar and older ones only. Their time
//! doesn't grow with the period, as an optimisation runs them by the thousand.

use std::collections::VecDeque;

pub use crate::indicators::{closes, ema, rsi, smooth};
use crate::market::Bar;

const NAN: f64 = f64::NAN;

/// Wilder's average.
pub fn rma(x: &[f64], n: usize) -> Vec<f64> {
    smooth(x, n, 1.0 / n as f64)
}

/// Combines two series bar by bar.
pub fn zip(a: &[f64], b: &[f64], f: impl Fn(f64, f64) -> f64) -> Vec<f64> {
    a.iter().zip(b).map(|(x, y)| f(*x, *y)).collect()
}

/// The series `n` bars later.
pub fn shift(x: &[f64], n: usize) -> Vec<f64> {
    std::iter::repeat_n(NAN, n.min(x.len())).chain(x.iter().copied()).take(x.len()).collect()
}

/// Works on what follows the leading NaNs of a series and puts them back.
fn settled(x: &[f64], f: impl Fn(&[f64]) -> Vec<f64>) -> Vec<f64> {
    let first = x.iter().position(|v| !v.is_nan()).unwrap_or(x.len());
    let mut out = vec![NAN; first];
    out.extend(f(&x[first..]));
    out
}

/// Sums over the last `n`.
pub fn sum(x: &[f64], n: usize) -> Vec<f64> {
    settled(x, |x| {
        let mut run = vec![0.0; x.len() + 1];
        for (i, v) in x.iter().enumerate() {
            run[i + 1] = run[i] + v;
        }
        (0..x.len()).map(|i| if n == 0 || i + 1 < n { NAN } else { run[i + 1] - run[i + 1 - n] }).collect()
    })
}

pub fn sma(x: &[f64], n: usize) -> Vec<f64> {
    sum(x, n).into_iter().map(|s| s / n as f64).collect()
}

/// Deviation over the last `n`, of the whole window as Bollinger has it.
pub fn dev(x: &[f64], n: usize) -> Vec<f64> {
    settled(x, |x| {
        // From the first, as squares of large prices would lose digits. Not
        // from the mean of all, which the future has a part in.
        let mid = x.first().copied().unwrap_or(0.0);
        let near: Vec<f64> = x.iter().map(|v| v - mid).collect();
        let squares: Vec<f64> = near.iter().map(|v| v * v).collect();
        // Not `max`, which would make a 0 of a NaN.
        zip(&sma(&squares, n), &sma(&near, n), |s, m| if s < m * m { 0.0 } else { (s - m * m).sqrt() })
    })
}

fn extreme(x: &[f64], n: usize, beats: impl Fn(f64, f64) -> bool) -> Vec<f64> {
    settled(x, |x| {
        let mut line: VecDeque<usize> = VecDeque::new();
        (0..x.len())
            .map(|i| {
                while line.back().is_some_and(|&j| !beats(x[j], x[i])) {
                    line.pop_back();
                }
                line.push_back(i);
                if line[0] + n <= i {
                    line.pop_front();
                }
                if i + 1 < n { NAN } else { x[line[0]] }
            })
            .collect()
    })
}

pub fn highest(x: &[f64], n: usize) -> Vec<f64> {
    extreme(x, n, |old, new| old > new)
}

pub fn lowest(x: &[f64], n: usize) -> Vec<f64> {
    extreme(x, n, |old, new| old < new)
}

/// Weights 1, 2 … n, the newest the most.
pub fn wma(x: &[f64], n: usize) -> Vec<f64> {
    settled(x, |x| {
        let whole = (n * (n + 1)) as f64 / 2.0;
        (0..x.len())
            .map(|i| {
                if n == 0 || i + 1 < n {
                    return NAN;
                }
                x[i + 1 - n..=i].iter().enumerate().map(|(k, v)| (k + 1) as f64 * v).sum::<f64>() / whole
            })
            .collect()
    })
}

/// Hull's average.
pub fn hull(x: &[f64], n: usize) -> Vec<f64> {
    let raw = zip(&wma(x, (n / 2).max(1)), &wma(x, n), |a, b| 2.0 * a - b);
    wma(&raw, ((n as f64).sqrt().round() as usize).max(1))
}

pub fn dema(x: &[f64], n: usize) -> Vec<f64> {
    let e = ema(x, n);
    zip(&e, &ema(&e, n), |a, b| 2.0 * a - b)
}

pub fn tema(x: &[f64], n: usize) -> Vec<f64> {
    let e = ema(x, n);
    let ee = ema(&e, n);
    let eee = ema(&ee, n);
    (0..x.len()).map(|i| 3.0 * e[i] - 3.0 * ee[i] + eee[i]).collect()
}

/// Kaufman's adaptive average: quick in a clean move, slow in noise.
pub fn kama(x: &[f64], n: usize) -> Vec<f64> {
    let steps: Vec<f64> = std::iter::once(0.0).chain(x.windows(2).map(|w| (w[1] - w[0]).abs())).take(x.len()).collect();
    let noise = sum(&steps, n);
    let mut out = vec![NAN; x.len()];
    for i in n..x.len() {
        let clean = if noise[i] > 0.0 { (x[i] - x[i - n]).abs() / noise[i] } else { 0.0 };
        let k = (clean * (2.0 / 3.0 - 2.0 / 31.0) + 2.0 / 31.0).powi(2);
        let before = if out[i - 1].is_nan() { x[i - 1] } else { out[i - 1] };
        out[i] = before + k * (x[i] - before);
    }
    out
}

/// Change over `n` bars in percent.
pub fn roc(x: &[f64], n: usize) -> Vec<f64> {
    zip(x, &shift(x, n), |now, then| (now / then - 1.0) * 100.0)
}

/// Deviations from the average of the last `n`.
pub fn zscore(x: &[f64], n: usize) -> Vec<f64> {
    let (m, d) = (sma(x, n), dev(x, n));
    (0..x.len()).map(|i| if d[i] > 0.0 { (x[i] - m[i]) / d[i] } else { NAN }).collect()
}

/// Line, signal and histogram.
pub fn macd(x: &[f64], fast: usize, slow: usize, signal: usize) -> [Vec<f64>; 3] {
    let line = zip(&ema(x, fast), &ema(x, slow), |a, b| a - b);
    let sig = ema(&line, signal);
    let hist = zip(&line, &sig, |a, b| a - b);
    [line, sig, hist]
}

/// The end of the least-squares line through the last `n`, and its slope.
pub fn regression(x: &[f64], n: usize) -> [Vec<f64>; 2] {
    let (mut end, mut slope) = (vec![NAN; x.len()], vec![NAN; x.len()]);
    if n < 2 {
        return [end, slope];
    }
    let mid = (n - 1) as f64 / 2.0;
    let spread = (n * (n * n - 1)) as f64 / 12.0;
    for i in n - 1..x.len() {
        let w = &x[i + 1 - n..=i];
        let m = w.iter().sum::<f64>() / n as f64;
        let s = w.iter().enumerate().map(|(k, v)| (k as f64 - mid) * v).sum::<f64>() / spread;
        (end[i], slope[i]) = (m + s * mid, s);
    }
    [end, slope]
}

// ---- from whole bars -------------------------------------------------------

pub fn highs(b: &[Bar]) -> Vec<f64> {
    b.iter().map(|b| b.h).collect()
}

pub fn lows(b: &[Bar]) -> Vec<f64> {
    b.iter().map(|b| b.l).collect()
}

fn typical(b: &[Bar]) -> Vec<f64> {
    b.iter().map(|b| (b.h + b.l + b.c) / 3.0).collect()
}

/// A value for each bar from it and the one before; NaN for the first.
fn pairs(b: &[Bar], f: impl Fn(&Bar, &Bar) -> f64) -> Vec<f64> {
    std::iter::once(NAN).chain(b.windows(2).map(|w| f(&w[0], &w[1]))).take(b.len()).collect()
}

pub fn true_range(b: &[Bar]) -> Vec<f64> {
    let mut out = pairs(b, |p, b| b.h.max(p.c) - b.l.min(p.c));
    if let Some(first) = b.first() {
        out[0] = first.h - first.l;
    }
    out
}

pub fn atr(b: &[Bar], n: usize) -> Vec<f64> {
    rma(&true_range(b), n)
}

/// Where the close is in the range of `n` bars, 0 to 100; 50 when it has none.
fn place(b: &[Bar], n: usize) -> Vec<f64> {
    let (top, low) = (highest(&highs(b), n), lowest(&lows(b), n));
    (0..b.len())
        .map(|i| match top[i] - low[i] {
            r if r > 0.0 => (b[i].c - low[i]) / r * 100.0,
            r if r == 0.0 => 50.0,
            _ => NAN,
        })
        .collect()
}

/// Stochastic %K and %D.
pub fn stochastic(b: &[Bar], n: usize, smooth: usize, d: usize) -> [Vec<f64>; 2] {
    let k = sma(&place(b, n), smooth);
    let d = sma(&k, d);
    [k, d]
}

pub fn williams_r(b: &[Bar], n: usize) -> Vec<f64> {
    place(b, n).into_iter().map(|p| p - 100.0).collect()
}

/// Lambert's commodity channel index.
pub fn cci(b: &[Bar], n: usize) -> Vec<f64> {
    let tp = typical(b);
    let m = sma(&tp, n);
    (0..b.len())
        .map(|i| {
            if m[i].is_nan() {
                return NAN;
            }
            let off = tp[i + 1 - n..=i].iter().map(|v| (v - m[i]).abs()).sum::<f64>() / n as f64;
            if off > 0.0 { (tp[i] - m[i]) / (0.015 * off) } else { 0.0 }
        })
        .collect()
}

/// Wilder's ADX with +DI and −DI.
pub fn adx(b: &[Bar], n: usize) -> [Vec<f64>; 3] {
    let moves = |up: bool| {
        pairs(b, |p, b| {
            let (u, d) = (b.h - p.h, p.l - b.l);
            let (this, other) = if up { (u, d) } else { (d, u) };
            if this > other && this > 0.0 { this } else { 0.0 }
        })
    };
    let range = rma(&pairs(b, |p, b| b.h.max(p.c) - b.l.min(p.c)), n);
    let share = |m: Vec<f64>| zip(&rma(&m, n), &range, |m, r| if r > 0.0 { 100.0 * m / r } else if r == 0.0 { 0.0 } else { NAN });
    let (plus, minus) = (share(moves(true)), share(moves(false)));
    let dx = zip(&plus, &minus, |p, m| if p + m == 0.0 { 0.0 } else { 100.0 * (p - m).abs() / (p + m) });
    [rma(&dx, n), plus, minus]
}

/// Aroon up and down: how lately the highest and lowest of `n` bars came.
pub fn aroon(b: &[Bar], n: usize) -> [Vec<f64>; 2] {
    let since = |better: fn(&Bar, &Bar) -> bool| -> Vec<f64> {
        (0..b.len())
            .map(|i| {
                if n == 0 || i < n {
                    return NAN;
                }
                let mut best = i - n;
                for j in i - n + 1..=i {
                    if better(&b[j], &b[best]) {
                        best = j;
                    }
                }
                100.0 * (n - (i - best)) as f64 / n as f64
            })
            .collect()
    };
    [since(|a, b| a.h >= b.h), since(|a, b| a.l <= b.l)]
}

pub fn obv(b: &[Bar]) -> Vec<f64> {
    let mut total = 0.0;
    (0..b.len())
        .map(|i| {
            if i > 0 {
                total += b[i].v * f64::from(i8::from(b[i].c > b[i - 1].c) - i8::from(b[i].c < b[i - 1].c));
            }
            total
        })
        .collect()
}

/// Chaikin's money flow.
pub fn cmf(b: &[Bar], n: usize) -> Vec<f64> {
    let flow: Vec<f64> =
        b.iter().map(|b| if b.h > b.l { (2.0 * b.c - b.l - b.h) / (b.h - b.l) * b.v } else { 0.0 }).collect();
    let volume: Vec<f64> = b.iter().map(|b| b.v).collect();
    zip(&sum(&flow, n), &sum(&volume, n), |f, v| if v > 0.0 { f / v } else if v.is_nan() { NAN } else { 0.0 })
}

/// Money flow index.
pub fn mfi(b: &[Bar], n: usize) -> Vec<f64> {
    let tp = typical(b);
    let flow = |up: bool| -> Vec<f64> {
        (0..b.len())
            .map(|i| match i {
                0 => NAN,
                _ if (tp[i] > tp[i - 1]) == up && tp[i] != tp[i - 1] => tp[i] * b[i].v,
                _ => 0.0,
            })
            .collect()
    };
    zip(&sum(&flow(true), n), &sum(&flow(false), n), |u, d| {
        // What is left of a running sum may be a hair off 0.
        let whole = u + d;
        if whole.is_nan() { NAN } else if whole <= 0.0 { 50.0 } else { (100.0 * u / whole).clamp(0.0, 100.0) }
    })
}

/// Average price of the last `n` bars by their volume.
pub fn vwap(b: &[Bar], n: usize) -> Vec<f64> {
    let tp = typical(b);
    let paid: Vec<f64> = tp.iter().zip(b).map(|(p, b)| p * b.v).collect();
    let volume: Vec<f64> = b.iter().map(|b| b.v).collect();
    let plain = sma(&tp, n);
    let v = zip(&sum(&paid, n), &sum(&volume, n), |p, v| if v > 0.0 { p / v } else { NAN });
    // Markets without volume, such as forex, have the plain average.
    zip(&v, &plain, |v, p| if v.is_nan() { p } else { v })
}

pub fn awesome(b: &[Bar], fast: usize, slow: usize) -> Vec<f64> {
    let mid: Vec<f64> = b.iter().map(|b| (b.h + b.l) / 2.0).collect();
    zip(&sma(&mid, fast), &sma(&mid, slow), |a, b| a - b)
}

/// Blau's true strength index.
pub fn tsi(x: &[f64], long: usize, short: usize) -> Vec<f64> {
    let step: Vec<f64> = std::iter::once(NAN).chain(x.windows(2).map(|w| w[1] - w[0])).take(x.len()).collect();
    let size: Vec<f64> = step.iter().map(|s| s.abs()).collect();
    let twice = |s: &[f64]| ema(&ema(s, long), short);
    zip(&twice(&step), &twice(&size), |a, b| if b > 0.0 { 100.0 * a / b } else if b == 0.0 { 0.0 } else { NAN })
}

/// Williams' ultimate oscillator.
pub fn ultimate(b: &[Bar], a: usize, m: usize, z: usize) -> Vec<f64> {
    let gain = pairs(b, |p, b| b.c - b.l.min(p.c));
    let range = pairs(b, |p, b| b.h.max(p.c) - b.l.min(p.c));
    let part = |n| zip(&sum(&gain, n), &sum(&range, n), |g, r| if r > 0.0 { g / r } else if r.is_nan() { NAN } else { 0.5 });
    let (x, y, w) = (part(a), part(m), part(z));
    (0..b.len()).map(|i| 100.0 * (4.0 * x[i] + 2.0 * y[i] + w[i]) / 7.0).collect()
}

/// The Supertrend's line and side: 1 below the price, −1 above it.
pub fn supertrend(b: &[Bar], n: usize, width: f64) -> [Vec<f64>; 2] {
    let range = atr(b, n);
    let (mut line, mut side) = (vec![NAN; b.len()], vec![NAN; b.len()]);
    let mut last: Option<(f64, f64, f64)> = None;
    for i in 0..b.len() {
        if range[i].is_nan() {
            continue;
        }
        let mid = (b[i].h + b[i].l) / 2.0;
        let (mut up, mut low) = (mid + width * range[i], mid - width * range[i]);
        let mut s = -1.0;
        if let Some((u, l, was)) = last {
            // A band only moves towards the price until the price breaks it.
            if up > u && b[i - 1].c <= u {
                up = u;
            }
            if low < l && b[i - 1].c >= l {
                low = l;
            }
            s = if was < 0.0 && b[i].c > up {
                1.0
            } else if was > 0.0 && b[i].c < low {
                -1.0
            } else {
                was
            };
        }
        last = Some((up, low, s));
        side[i] = s;
        line[i] = if s > 0.0 { low } else { up };
    }
    [line, side]
}

/// Wilder's parabolic stop and its side: 1 below the price, −1 above it.
pub fn parabolic(b: &[Bar], step: f64, most: f64) -> [Vec<f64>; 2] {
    let (mut line, mut side) = (vec![NAN; b.len()], vec![NAN; b.len()]);
    if b.len() < 2 {
        return [line, side];
    }
    let mut up = b[1].c >= b[0].c;
    let (mut stop, mut far) = if up { (b[0].l, b[1].h) } else { (b[0].h, b[1].l) };
    let mut pace = step;
    (line[1], side[1]) = (stop, if up { 1.0 } else { -1.0 });
    for i in 2..b.len() {
        stop += pace * (far - stop);
        // Never inside the two bars before.
        stop = if up { stop.min(b[i - 1].l).min(b[i - 2].l) } else { stop.max(b[i - 1].h).max(b[i - 2].h) };
        if (up && b[i].l < stop) || (!up && b[i].h > stop) {
            up = !up;
            stop = if up { far.min(b[i].l) } else { far.max(b[i].h) };
            far = if up { b[i].h } else { b[i].l };
            pace = step;
        } else if (up && b[i].h > far) || (!up && b[i].l < far) {
            far = if up { b[i].h } else { b[i].l };
            pace = (pace + step).min(most);
        }
        (line[i], side[i]) = (stop, if up { 1.0 } else { -1.0 });
    }
    [line, side]
}

/// Ichimoku's conversion and base lines, and the cloud's two edges as they
/// stand at each bar: worked out `slow` bars earlier.
pub fn ichimoku(b: &[Bar], fast: usize, slow: usize, wide: usize) -> [Vec<f64>; 4] {
    let (h, l) = (highs(b), lows(b));
    let middle = |n| zip(&highest(&h, n), &lowest(&l, n), |a, b| (a + b) / 2.0);
    let (conversion, base) = (middle(fast), middle(slow));
    let a = shift(&zip(&conversion, &base, |a, b| (a + b) / 2.0), slow);
    let z = shift(&middle(wide), slow);
    [conversion, base, a, z]
}

/// Where the close is in its own bar: 0 the low, 1 the high.
pub fn bar_strength(b: &[Bar]) -> Vec<f64> {
    b.iter().map(|b| if b.h > b.l { (b.c - b.l) / (b.h - b.l) } else { 0.5 }).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::quant::math::Rng;

    fn same(a: &[f64], b: &[f64]) {
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert!((x.is_nan() && y.is_nan()) || (x - y).abs() < 1e-9, "at {i}: {x} is not {y}");
        }
    }

    pub fn walk(n: usize, seed: u64) -> Vec<Bar> {
        let mut r = Rng::new(seed);
        let mut p = 100.0;
        (0..n)
            .map(|i| {
                let o = p * (1.0 + 0.006 * r.normal());
                p = o * (1.0 + 0.012 * r.normal());
                let (h, l) = (o.max(p) * (1.0 + 0.006 * r.unit()), o.min(p) * (1.0 - 0.006 * r.unit()));
                Bar { t: i as i64 * 86_400_000, o, h, l, c: p, v: 1000.0 * (0.5 + r.unit()) }
            })
            .collect()
    }

    /// Straight from the definition, window by window.
    fn slow(x: &[f64], n: usize, f: impl Fn(&[f64]) -> f64) -> Vec<f64> {
        (0..x.len()).map(|i| if i + 1 < n { NAN } else { f(&x[i + 1 - n..=i]) }).collect()
    }

    #[test]
    fn quick_windows_match_the_definition() {
        let x = closes(&walk(400, 3));
        let mean = |w: &[f64]| w.iter().sum::<f64>() / w.len() as f64;
        for n in [1, 2, 7, 50] {
            same(&sma(&x, n), &slow(&x, n, mean));
            same(&highest(&x, n), &slow(&x, n, |w| w.iter().copied().fold(f64::MIN, f64::max)));
            same(&lowest(&x, n), &slow(&x, n, |w| w.iter().copied().fold(f64::MAX, f64::min)));
        }
        same(&dev(&x, 20), &slow(&x, 20, |w| (w.iter().map(|v| (v - mean(w)).powi(2)).sum::<f64>() / 20.0).sqrt()));
        // A series that begins late.
        let late = shift(&x, 5);
        same(&sma(&late, 7), &shift(&sma(&x, 7), 5));
        same(&highest(&late, 7), &shift(&highest(&x, 7), 5));
        assert!(sma(&[], 3).is_empty() && sma(&x[..2], 3).iter().all(|v| v.is_nan()));
    }

    #[test]
    fn averages_of_a_straight_line() {
        // Without lag these four stand on the line itself; a plain one trails
        // it by (n − 1) / 2.
        let x: Vec<f64> = (0..300).map(f64::from).collect();
        for y in [dema(&x, 10), tema(&x, 10), regression(&x, 10)[0].clone()] {
            assert!((y[299] - 299.0).abs() < 1e-6, "{}", y[299]);
        }
        assert!((sma(&x, 10)[299] - 294.5).abs() < 1e-9);
        assert!((wma(&x, 10)[299] - 296.0).abs() < 1e-9);
        assert!((regression(&x, 10)[1][299] - 1.0).abs() < 1e-12);
        // No noise at all: the quickest smoothing, 4/9, which trails by 5/4.
        assert!((kama(&x, 10)[299] - 297.75).abs() < 1e-9);
    }

    #[test]
    fn oscillators_at_their_ends() {
        let line = |up: bool| -> Vec<Bar> {
            (0..120)
                .map(|i| {
                    let c = if up { 100.0 + i as f64 } else { 300.0 - i as f64 };
                    Bar { t: i, o: c, h: c + 0.5, l: c - 0.5, c, v: 10.0 }
                })
                .collect()
        };
        let (up, down) = (line(true), line(false));
        let end = |x: Vec<f64>| x[119];
        assert!((end(mfi(&up, 14)) - 100.0).abs() < 1e-9 && end(mfi(&down, 14)).abs() < 1e-9);
        assert_eq!((end(aroon(&up, 25)[0].clone()), end(aroon(&up, 25)[1].clone())), (100.0, 0.0));
        assert!((end(tsi(&closes(&up), 25, 13)) - 100.0).abs() < 1e-9);
        // Each bar goes up by 1 with a range from the close before of 1.5.
        let [strength, plus, minus] = adx(&up, 14);
        assert!((strength[119] - 100.0).abs() < 1e-6 && (plus[119] - 100.0 / 1.5).abs() < 1e-6 && minus[119] == 0.0);
        // Of 14 bars the range is 14 and the close half a point below its top.
        assert!((end(stochastic(&up, 14, 1, 3)[0].clone()) - 13.5 / 14.0 * 100.0).abs() < 1e-9);
        assert!((end(williams_r(&up, 14)) + 0.5 / 14.0 * 100.0).abs() < 1e-9);
        assert_eq!((end(supertrend(&up, 10, 3.0)[1].clone()), end(supertrend(&down, 10, 3.0)[1].clone())), (1.0, -1.0));
        assert_eq!((end(parabolic(&up, 0.02, 0.2)[1].clone()), end(parabolic(&down, 0.02, 0.2)[1].clone())), (1.0, -1.0));
        assert_eq!(obv(&up)[119], 1190.0);
        assert_eq!(end(cmf(&up, 20)), 0.0);
    }

    #[test]
    fn stops_keep_to_their_side() {
        let b = walk(600, 11);
        let [line, side] = parabolic(&b, 0.02, 0.2);
        for i in 2..b.len() {
            assert!(if side[i] > 0.0 { line[i] <= b[i].l } else { line[i] >= b[i].h }, "at {i}");
        }
        let [line, side] = supertrend(&b, 10, 3.0);
        for i in 10..b.len() {
            assert!(if side[i] > 0.0 { line[i] <= b[i].c } else { line[i] >= b[i].c }, "at {i}");
            if side[i] == side[i - 1] {
                assert!((line[i] - line[i - 1]) * side[i] >= 0.0, "at {i}");
            }
        }
        assert!(side.contains(&1.0) && side.contains(&-1.0));
    }

    #[test]
    fn markets_without_a_move_or_volume() {
        let flat: Vec<Bar> = (0..80).map(|i| Bar { t: i, o: 5.0, h: 5.0, l: 5.0, c: 5.0, v: 0.0 }).collect();
        let c = closes(&flat);
        assert!(zscore(&c, 20).iter().all(|v| v.is_nan()));
        assert_eq!((vwap(&flat, 20)[79], mfi(&flat, 14)[79], cmf(&flat, 20)[79]), (5.0, 50.0, 0.0));
        assert_eq!((cci(&flat, 20)[79], ultimate(&flat, 7, 14, 28)[79], adx(&flat, 14)[0][79]), (0.0, 50.0, 0.0));
        assert_eq!((kama(&c, 10)[79], williams_r(&flat, 14)[79]), (5.0, -50.0));
    }
}
