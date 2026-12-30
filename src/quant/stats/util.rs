//! Small helpers shared by the statistics: limits, lags, ranks and the few
//! distributions `math` doesn't have.

use super::super::math::{dot, mean, root, t_beyond, Mat, Rng};
use serde_json::{json, Value};
use std::cell::Cell;
use std::time::{Duration, Instant};

pub type Res<T> = Result<T, String>;

/// The most rows, and markets, one request may bring.
pub const ROWS: usize = 5_000;
pub const ASSETS: usize = 50;

pub fn need(n: usize, least: usize, what: &str) -> Res<()> {
    if n < least {
        return Err(format!("{what} needs at least {least} values; there are {n}"));
    }
    Ok(())
}

/// Turns away a series that stands still: most statistics divide by its spread.
pub fn moves(x: &[f64], what: &str) -> Res<()> {
    let (lo, hi) = x.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
    if !(hi - lo > 1e-12 * hi.abs().max(lo.abs())) {
        return Err(format!("{what} never moves, so there is nothing to measure"));
    }
    Ok(())
}

/// Turns away work that would hold the server. `ns` is a rough count of
/// nanoseconds in a release build, made from the sizes before starting; the
/// factors in the callers were set by timing (see `tests::the_largest_requests`).
pub fn afford(ns: f64) -> Res<()> {
    const MOST: f64 = 4e9;
    if ns > MOST {
        return Err(format!(
            "this would take about {:.0} seconds and the limit is {:.0}: send fewer rows, or ask for less",
            (ns / 1e9).ceil(),
            MOST / 1e9
        ));
    }
    Ok(())
}

thread_local! {
    static UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
    static STOPPED: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` against the clock. `afford` only guesses, and a slow or busy
/// server may need far longer: the long loops ask `in_time` and give up.
pub fn within<T>(longest: Duration, f: impl FnOnce() -> Res<T>) -> Res<T> {
    UNTIL.set(Instant::now().checked_add(longest));
    STOPPED.set(false);
    let out = f();
    UNTIL.set(None);
    // Some callers make do without a fit that failed. Not for this reason.
    if STOPPED.get() { Err(LATE.into()) } else { out }
}

const LATE: &str = "this took too long and was stopped: choose fewer candles, or ask for less at once";

pub fn in_time() -> Res<()> {
    if UNTIL.get().is_some_and(|t| Instant::now() >= t) {
        STOPPED.set(true);
        return Err(LATE.into());
    }
    Ok(())
}

/// Numbers for a chart: eight digits are enough, and halve what is sent.
pub fn series(x: &[f64]) -> Value {
    Value::Array(x.iter().map(|v| json!(short(*v))).collect())
}

pub fn short(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    format!("{v:.7e}").parse().unwrap_or(v)
}

pub fn diff(x: &[f64]) -> Vec<f64> {
    x.windows(2).map(|w| w[1] - w[0]).collect()
}

/// Autocovariance at `lag`, over n: the biased form, which keeps the whole
/// sequence positive definite.
pub fn autocov(x: &[f64], lag: usize) -> f64 {
    if lag >= x.len() {
        return 0.0;
    }
    let m = mean(x);
    x[lag..].iter().zip(x).map(|(a, b)| (a - m) * (b - m)).sum::<f64>() / x.len() as f64
}

/// Autocorrelations at lags 1 to `lags`.
pub fn acf(x: &[f64], lags: usize) -> Vec<f64> {
    let zero = autocov(x, 0);
    (1..=lags).map(|k| autocov(x, k) / zero).collect()
}

/// Partial autocorrelations from the plain ones: Durbin (1960) and Levinson.
pub fn pacf(r: &[f64]) -> Vec<f64> {
    let (mut phi, mut out): (Vec<f64>, Vec<f64>) = (vec![], vec![]);
    let mut left = 1.0;
    for k in 0..r.len() {
        let known: f64 = phi.iter().enumerate().map(|(j, p)| p * r[k - 1 - j]).sum();
        let last = (r[k] - known) / left;
        phi = (0..k).map(|j| phi[j] - last * phi[k - 1 - j]).chain([last]).collect();
        left *= 1.0 - last * last;
        out.push(last);
    }
    out
}

/// Long-run variance with Bartlett's weights (Newey and West, 1987).
pub fn long_run_var(x: &[f64], lags: usize) -> f64 {
    let extra = (1..=lags.min(x.len().saturating_sub(1)))
        .map(|k| (1.0 - k as f64 / (lags as f64 + 1.0)) * autocov(x, k));
    autocov(x, 0) + 2.0 * extra.sum::<f64>()
}

/// The usual rule for the lags of Newey and West.
pub fn nw_lags(n: usize) -> usize {
    (4.0 * (n as f64 / 100.0).powf(2.0 / 9.0)).floor() as usize
}

/// Mean over its Newey-West error, and the two-sided chance under no mean.
pub fn mean_test(x: &[f64], lags: usize) -> (f64, f64) {
    let n = x.len() as f64;
    if n < 3.0 {
        return (f64::NAN, f64::NAN);
    }
    let t = mean(x) / (long_run_var(x, lags) / (n - 1.0)).sqrt();
    (t, t_beyond(t, n - 1.0))
}

/// Ranks from 1, equal numbers sharing the middle of theirs.
pub fn ranks(x: &[f64]) -> Vec<f64> {
    let mut order: Vec<usize> = (0..x.len()).collect();
    order.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let mut out = vec![0.0; x.len()];
    let mut i = 0;
    while i < order.len() {
        let mut j = i;
        while j + 1 < order.len() && x[order[j + 1]] == x[order[i]] {
            j += 1;
        }
        order[i..=j].iter().for_each(|&k| out[k] = (i + j) as f64 / 2.0 + 1.0);
        i = j + 1;
    }
    out
}

/// The value a Student's t of `v` degrees stays within `level` of the time.
pub fn t_within(level: f64, v: f64) -> f64 {
    root(|t| t_beyond(t, v) - (1.0 - level), 0.0, 1e6).unwrap_or(f64::NAN)
}

/// Chance that the largest gap of a Brownian bridge passes `x` (Kolmogorov).
pub fn kolmogorov_above(x: f64) -> f64 {
    if x < 0.2 {
        return 1.0;
    }
    let sum: f64 = (1..=100).map(|k| (if k % 2 == 1 { 1.0 } else { -1.0 }) * (-2.0 * (k * k) as f64 * x * x).exp()).sum();
    (2.0 * sum).clamp(0.0, 1.0)
}

pub fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

pub fn logit(p: f64) -> f64 {
    (p / (1.0 - p)).ln()
}

/// Columns of `x` made orthogonal and of length 1 (Gram and Schmidt, twice for
/// the digits); one made of those before it gives none.
pub fn basis(x: &Mat) -> Vec<Vec<f64>> {
    let mut q: Vec<Vec<f64>> = vec![];
    for j in 0..x.cols {
        let c = x.col(j);
        let before = dot(&c, &c).sqrt();
        let mut v = project_out(&q, &project_out(&q, &c));
        let size = dot(&v, &v).sqrt();
        if size > before * 1e-10 {
            v.iter_mut().for_each(|a| *a /= size);
            q.push(v);
        }
    }
    q
}

/// What of `v` no direction of the basis holds.
pub fn project_out(q: &[Vec<f64>], v: &[f64]) -> Vec<f64> {
    let mut left = v.to_vec();
    for u in q {
        let d = dot(u, &left);
        left.iter_mut().zip(u).for_each(|(a, b)| *a -= d * b);
    }
    left
}

/// What is left of y on the first 1, 2, … columns of `x`: one orthogonalisation
/// serves every nested model. A column made of those before it adds nothing.
pub fn nested_rss(x: &Mat, y: &[f64]) -> Vec<f64> {
    let mut q: Vec<Vec<f64>> = vec![];
    let mut left = y.to_vec();
    (0..x.cols)
        .map(|j| {
            let mut v = x.col(j);
            let before = dot(&v, &v).sqrt();
            for _ in 0..2 {
                for u in &q {
                    let d = dot(u, &v);
                    v.iter_mut().zip(u).for_each(|(a, b)| *a -= d * b);
                }
            }
            let size = dot(&v, &v).sqrt();
            if size > before * 1e-10 {
                v.iter_mut().for_each(|a| *a /= size);
                let d = dot(&v, &left);
                left.iter_mut().zip(&v).for_each(|(a, b)| *a -= d * b);
                q.push(v);
            }
            dot(&left, &left)
        })
        .collect()
}

/// Standard errors from the curvature of a negative log-likelihood at its
/// lowest point. NaN where it isn't curved, as at the edge of what is allowed.
pub fn curvature_errors(f: impl Fn(&[f64]) -> f64, at: &[f64], step: &[f64]) -> Vec<f64> {
    let n = at.len();
    let moved = |i: usize, a: f64, j: usize, b: f64| {
        let mut x = at.to_vec();
        x[i] += a * step[i];
        x[j] += b * step[j];
        f(&x)
    };
    let mid = f(at);
    let h = Mat::new(n, n, |i, j| {
        if i == j {
            moved(i, 1.0, i, 0.0) + moved(i, -1.0, i, 0.0) - 2.0 * mid
        } else {
            (moved(i, 1.0, j, 1.0) + moved(i, -1.0, j, -1.0) - moved(i, 1.0, j, -1.0) - moved(i, -1.0, j, 1.0)) / 4.0
        }
    });
    // In units of each parameter's own curvature, or the inverse loses digits.
    let own: Vec<f64> = (0..n).map(|i| h[(i, i)].sqrt()).collect();
    let even = Mat::new(n, n, |i, j| h[(i, j)] / (own[i] * own[j]));
    match even.cholesky().and_then(|_| even.inverse()) {
        Some(v) => (0..n).map(|i| v[(i, i)].sqrt() / own[i] * step[i]).collect(),
        None => vec![f64::NAN; n],
    }
}

/// Chance that gains as good as these come by luck: one-sided, so that a loss
/// is near 1. 1 when it can't be told.
pub fn better_chance(gain: &[f64], lags: usize) -> f64 {
    let (t, p) = mean_test(gain, lags);
    if t.is_nan() {
        1.0
    } else if t > 0.0 {
        p / 2.0
    } else {
        1.0 - p / 2.0
    }
}

pub fn shuffle<T>(x: &mut [T], rng: &mut Rng) {
    for i in (1..x.len()).rev() {
        x.swap(i, rng.below(i + 1));
    }
}

/// A chance in words fit for a sentence.
pub fn chance(p: f64) -> String {
    if p.is_nan() {
        "chance by luck unknown".into()
    } else if p < 0.001 {
        "chance by luck below 0.001".into()
    } else {
        format!("chance by luck {p:.3}")
    }
}

#[cfg(test)]
pub mod check {
    use super::*;

    pub fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b} (within {by})");
    }

    pub fn normals(seed: u64, n: usize) -> Vec<f64> {
        let mut r = Rng::new(seed);
        (0..n).map(|_| r.normal()).collect()
    }

    pub fn summed(x: &[f64]) -> Vec<f64> {
        x.iter().scan(0.0, |s, v| { *s += v; Some(*s) }).collect()
    }

    /// x(t) = phi·x(t−1) + noise
    pub fn ar1(seed: u64, n: usize, phi: f64) -> Vec<f64> {
        let e = normals(seed, n + 100);
        let x: Vec<f64> = e.iter().scan(0.0, |s, v| { *s = phi * *s + v; Some(*s) }).collect();
        x[100..].to_vec()
    }

    /// Flow of the Nile at Aswan, 1871 to 1970 (Cobb, 1978): public data with
    /// published fits.
    pub const NILE: [f64; 100] = [
        1120., 1160., 963., 1210., 1160., 1160., 813., 1230., 1370., 1140., 995., 935., 1110., 994., 1020., 960., 1180.,
        799., 958., 1140., 1100., 1210., 1150., 1250., 1260., 1220., 1030., 1100., 774., 840., 874., 694., 940., 833.,
        701., 916., 692., 1020., 1050., 969., 831., 726., 456., 824., 702., 1120., 1100., 832., 764., 821., 768., 845.,
        864., 862., 698., 845., 744., 796., 1040., 759., 781., 865., 845., 944., 984., 897., 822., 1010., 771., 676.,
        649., 846., 812., 742., 801., 1040., 860., 874., 848., 890., 744., 749., 838., 1050., 918., 986., 797., 923.,
        975., 815., 1020., 906., 901., 1170., 912., 746., 919., 718., 714., 740.,
    ];

    #[test]
    fn small_helpers() {
        assert_eq!(ranks(&[3.0, 1.0, 3.0, 2.0]), [3.5, 1.0, 3.5, 2.0]);
        // A t of 10 degrees stays within 2.228 for 95% (any t table).
        near(t_within(0.95, 10.0), 2.228_138_85, 1e-7);
        // Kolmogorov's 5% point is 1.358 (Smirnov's table, 1948).
        near(kolmogorov_above(1.358), 0.05, 1e-4);
        near(short(1234.56789123), 1234.5679, 1e-12);
        // The transcription of the Nile: mean 919.35, spread 169.23.
        near(mean(&NILE), 919.35, 1e-9);
        near(super::super::super::math::stdev(&NILE), 169.23, 0.01);
    }

    #[test]
    fn partial_autocorrelations_of_an_ar1_stop_after_one() {
        // By theory r(k) = phi^k, so every partial after the first is 0.
        let p = pacf(&[0.6, 0.36, 0.216, 0.1296]);
        near(p[0], 0.6, 1e-15);
        p[1..].iter().for_each(|v| near(*v, 0.0, 1e-14));
        // AR(2) with 0.5 and 0.3: r1 = 0.5/0.7, r2 = 0.5·r1 + 0.3; second partial 0.3.
        let r1 = 0.5 / 0.7;
        near(pacf(&[r1, 0.5 * r1 + 0.3])[1], 0.3, 1e-14);
    }

    #[test]
    fn nested_models_match_whole_fits() {
        use super::super::super::math::least_squares;
        let e = normals(3, 120);
        let x = Mat::new(30, 3, |i, j| if j == 0 { 1.0 } else { e[i * 3 + j] });
        let y = &e[90..];
        let nested = nested_rss(&x, y);
        for k in 1..=3 {
            let part = Mat::new(30, k, |i, j| x[(i, j)]);
            let (b, _) = least_squares(&part, y).unwrap();
            let rss: f64 = part.apply(&b).iter().zip(y).map(|(f, v)| (v - f).powi(2)).sum();
            near(nested[k - 1], rss, 1e-10);
        }
    }
}
