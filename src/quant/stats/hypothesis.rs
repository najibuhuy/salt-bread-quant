//! Descriptions and hypothesis tests.

use super::super::math::*;
use super::data::Data;
use super::regression::ols;
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};

/// A statistic and the chance of one as large when nothing is there.
#[derive(Debug, Clone, Copy)]
pub struct Test {
    pub stat: f64,
    pub p: f64,
}

pub fn summary(x: &[f64]) -> Value {
    let n = x.len() as f64;
    let error = stdev(x) / n.sqrt();
    json!({
        "n": x.len(), "mean": mean(x), "stdev": stdev(x), "median": quantile(x, 0.5),
        "min": quantile(x, 0.0), "max": quantile(x, 1.0),
        "q05": quantile(x, 0.05), "q25": quantile(x, 0.25), "q75": quantile(x, 0.75), "q95": quantile(x, 0.95),
        "skew": skew(x), "excess_kurtosis": excess_kurtosis(x),
        "standard_error": error, "mean_over_error": mean(x) / error,
    })
}

/// Jarque and Bera (1980).
pub fn jarque_bera(x: &[f64]) -> Test {
    let stat = x.len() as f64 / 6.0 * (skew(x).powi(2) + excess_kurtosis(x).powi(2) / 4.0);
    Test { stat, p: chi2_above(stat, 2.0) }
}

/// Ljung and Box (1978); `fitted` is the number of ARMA terms the series is
/// what remains of.
pub fn ljung_box(x: &[f64], lags: usize, fitted: usize) -> Test {
    let n = x.len() as f64;
    let stat = n * (n + 2.0) * acf(x, lags).iter().enumerate().map(|(k, r)| r * r / (n - k as f64 - 1.0)).sum::<f64>();
    Test { stat, p: chi2_above(stat, lags.saturating_sub(fitted).max(1) as f64) }
}

/// Engle (1982): does the size of a surprise tell the size of the next?
pub fn arch_lm(x: &[f64], lags: usize) -> Res<Test> {
    need(x.len(), 3 * lags + 10, "the ARCH test")?;
    let m = mean(x);
    let sq: Vec<f64> = x.iter().map(|v| (v - m).powi(2)).collect();
    let rows = Mat::new(sq.len() - lags, lags + 1, |i, j| if j == 0 { 1.0 } else { sq[i + lags - j] });
    let fit = ols(&rows, &sq[lags..])?;
    let stat = rows.rows as f64 * fit.r2;
    Ok(Test { stat, p: chi2_above(stat, lags as f64) })
}

/// Durbin and Watson (1950): 2 without first-order correlation.
pub fn durbin_watson(e: &[f64]) -> f64 {
    e.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>() / dot(e, e)
}

/// Breusch and Pagan (1979) in Koenker's (1981) form, which doesn't need
/// normal errors. The first column of `x` is the constant.
pub fn breusch_pagan(x: &Mat, resid: &[f64]) -> Res<Test> {
    let sq: Vec<f64> = resid.iter().map(|e| e * e).collect();
    let stat = x.rows as f64 * ols(x, &sq)?.r2;
    Ok(Test { stat, p: chi2_above(stat, x.cols as f64 - 1.0) })
}

#[derive(Debug)]
pub struct TTest {
    pub difference: f64,
    pub stat: f64,
    pub df: f64,
    pub p: f64,
    pub low: f64,
    pub high: f64,
}

fn t_test(difference: f64, error: f64, df: f64) -> TTest {
    let stat = difference / error;
    let wide = t_within(0.95, df) * error;
    TTest { difference, stat, df, p: t_beyond(stat, df), low: difference - wide, high: difference + wide }
}

pub fn t_one(x: &[f64], mean0: f64) -> TTest {
    let n = x.len() as f64;
    t_test(mean(x) - mean0, stdev(x) / n.sqrt(), n - 1.0)
}

/// Welch (1947): the two spreads may differ.
pub fn t_welch(x: &[f64], y: &[f64]) -> TTest {
    let (n, m) = (x.len() as f64, y.len() as f64);
    let (a, b) = (var(x) / n, var(y) / m);
    t_test(mean(x) - mean(y), (a + b).sqrt(), (a + b).powi(2) / (a * a / (n - 1.0) + b * b / (m - 1.0)))
}

/// Student: one spread for both.
pub fn t_pooled(x: &[f64], y: &[f64]) -> TTest {
    let (n, m) = (x.len() as f64, y.len() as f64);
    let one = ((n - 1.0) * var(x) + (m - 1.0) * var(y)) / (n + m - 2.0);
    t_test(mean(x) - mean(y), (one * (1.0 / n + 1.0 / m)).sqrt(), n + m - 2.0)
}

/// One-way analysis of variance (Fisher).
pub fn anova(groups: &[&[f64]]) -> (Test, f64, f64) {
    let all: Vec<f64> = groups.iter().flat_map(|g| g.iter().copied()).collect();
    let whole = mean(&all);
    let between: f64 = groups.iter().map(|g| g.len() as f64 * (mean(g) - whole).powi(2)).sum();
    let within: f64 = groups.iter().map(|g| var(g) * (g.len() as f64 - 1.0)).sum();
    let (a, b) = (groups.len() as f64 - 1.0, (all.len() - groups.len()) as f64);
    let stat = (between / a) / (within / b);
    (Test { stat, p: f_above(stat, a, b) }, a, b)
}

/// Pearson's chi-square of counts against what was expected.
pub fn chi_square(seen: &[f64], expected: &[f64], df: f64) -> Test {
    let stat = seen.iter().zip(expected).map(|(o, e)| (o - e).powi(2) / e).sum();
    Test { stat, p: chi2_above(stat, df) }
}

/// p-values corrected for having looked many times, in the order given:
/// Bonferroni, Holm (1979), and Benjamini and Hochberg (1995).
pub fn corrected(p: &[f64]) -> [Vec<f64>; 3] {
    let n = p.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| p[a].total_cmp(&p[b]));
    let (mut holm, mut bh) = (vec![0.0; n], vec![0.0; n]);
    let mut worst = 0.0_f64;
    for (i, &k) in order.iter().enumerate() {
        worst = worst.max((p[k] * (n - i) as f64).min(1.0));
        holm[k] = worst;
    }
    let mut best = 1.0_f64;
    for (i, &k) in order.iter().enumerate().rev() {
        best = best.min(p[k] * n as f64 / (i + 1) as f64);
        bh[k] = best;
    }
    [p.iter().map(|v| (v * n as f64).min(1.0)).collect(), holm, bh]
}

// ---- unit roots ------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trend {
    None,
    Constant,
    Linear,
}

/// Critical values at 1, 5 and 10% for `n` observations: MacKinnon (2010),
/// "Critical values for cointegration tests", tables 2 and 3. `series` is 1 for
/// a unit root, or how many series a cointegrating fit has.
pub fn mackinnon_crit(trend: Trend, series: usize, n: usize) -> [f64; 3] {
    const NONE: [[f64; 4]; 3] =
        [[-2.56574, -2.2358, -3.627, 0.0], [-1.94100, -0.2686, -3.365, 31.223], [-1.61682, 0.2656, -2.714, 25.364]];
    const CONSTANT: [[[f64; 4]; 3]; 6] = [
        [[-3.43035, -6.5393, -16.786, -79.433], [-2.86154, -2.8903, -4.234, -40.040], [-2.56677, -1.5384, -2.809, 0.0]],
        [[-3.89644, -10.9519, -22.527, 0.0], [-3.33613, -6.1101, -6.823, 0.0], [-3.04445, -4.2412, -2.720, 0.0]],
        [[-4.29374, -14.4354, -33.195, 47.433], [-3.74066, -8.5631, -10.852, 27.982], [-3.45218, -6.2143, -3.718, 0.0]],
        [[-4.64332, -18.1031, -37.972, 0.0], [-4.09600, -11.2349, -11.175, 0.0], [-3.81020, -8.3931, -4.137, 0.0]],
        [[-4.95756, -21.8883, -45.142, 0.0], [-4.41519, -14.0406, -12.575, 0.0], [-4.13157, -10.7417, -3.784, 0.0]],
        [[-5.24568, -25.6688, -57.737, 88.639], [-4.70693, -16.9178, -17.492, 60.007], [-4.42501, -13.1875, -5.104, 27.877]],
    ];
    const LINEAR: [[f64; 4]; 3] =
        [[-3.95877, -9.0531, -28.428, -134.155], [-3.41049, -4.3904, -9.036, -45.374], [-3.12705, -2.5856, -3.925, -22.380]];
    let table = match trend {
        Trend::None => &NONE,
        Trend::Constant => &CONSTANT[series.clamp(1, 6) - 1],
        Trend::Linear => &LINEAR,
    };
    let t = n as f64;
    std::array::from_fn(|i| table[i].iter().rev().fold(0.0, |s, b| s / t + b))
}

/// Chance of a lower Dickey-Fuller statistic under a unit root: MacKinnon
/// (1994), "Approximate asymptotic distribution functions", tables 3 and 4.
pub fn mackinnon_p(stat: f64, trend: Trend, series: usize) -> f64 {
    // Where the tail's polynomial takes over, where the chance is 0 and 1,
    // the tail's polynomial, the middle's.
    type Row = (f64, f64, f64, [f64; 3], [f64; 4]);
    const NONE: Row = (-1.04, -19.04, f64::INFINITY, [0.6344, 1.2378, 0.032496], [0.4797, 0.93557, -0.06999, 0.033066]);
    const CONSTANT: [Row; 6] = [
        (-1.61, -18.83, 2.74, [2.1659, 1.4412, 0.038269], [1.7339, 0.93202, -0.12745, -0.010368]),
        (-2.62, -18.86, 0.92, [2.92, 1.5012, 0.039796], [2.1945, 0.64695, -0.29198, -0.042377]),
        (-3.13, -23.48, 0.55, [3.4699, 1.4856, 0.03164], [2.5893, 0.45168, -0.36529, -0.050074]),
        (-3.47, -28.07, 0.61, [3.9673, 1.4777, 0.026315], [3.0387, 0.45452, -0.33666, -0.041921]),
        (-3.78, -25.96, 0.79, [4.5509, 1.5338, 0.029545], [3.5049, 0.52098, -0.29158, -0.033468]),
        (-3.93, -23.27, 1.0, [5.1399, 1.6036, 0.034445], [3.9489, 0.58933, -0.25359, -0.02721]),
    ];
    const LINEAR: Row = (-2.89, -16.18, 0.7, [3.2512, 1.6047, 0.049588], [2.5261, 0.61654, -0.37956, -0.060285]);
    let (star, low, high, tail, middle) = match trend {
        Trend::None => NONE,
        Trend::Constant => CONSTANT[series.clamp(1, 6) - 1],
        Trend::Linear => LINEAR,
    };
    if stat.is_nan() {
        return f64::NAN;
    }
    if stat > high || stat < low {
        return f64::from(stat > high);
    }
    let poly = |c: &[f64]| c.iter().rev().fold(0.0, |s, b| s * stat + b);
    cdf(if stat <= star { poly(&tail) } else { poly(&middle) })
}

/// More than the page shows, for whoever reads a test closely.
#[allow(dead_code)]
#[derive(Debug)]
pub struct Adf {
    pub stat: f64,
    pub p: f64,
    pub lags: usize,
    pub n: usize,
    pub crit_1: f64,
    pub crit_5: f64,
    pub crit_10: f64,
}

/// The most lags to try, by Schwert (1989).
pub fn schwert(n: usize) -> usize {
    ((12.0 * (n as f64 / 100.0).powf(0.25)).floor() as usize).min((n / 4).saturating_sub(2))
}

/// The augmented Dickey-Fuller statistic (Said and Dickey, 1984), its lags
/// chosen by AIC over one common sample. Answers it, the lags and the rows.
pub fn dickey_fuller(y: &[f64], trend: Trend, most: usize) -> Res<(f64, usize, usize)> {
    need(y.len(), 15, "a unit-root test")?;
    let d = diff(y);
    moves(&d, "the change of the series")?;
    let fixed = trend as usize;
    let rows = |lags: usize, skip: usize| {
        Mat::new(d.len() - skip, fixed + 1 + lags, |i, j| {
            let t = i + skip;
            match j {
                _ if j == fixed => y[t],
                0 => 1.0,
                // Between 0 and 1, so its square doesn't swamp the rest.
                1 if fixed == 2 => t as f64 / d.len() as f64,
                _ => d[t + fixed - j],
            }
        })
    };
    let most = most.min((y.len() / 3).saturating_sub(fixed + 2));
    let wide = nested_rss(&rows(most, most), &d[most..]);
    let n = (d.len() - most) as f64;
    let aic = |k: usize| n * (wide[fixed + k] / n).ln() + 2.0 * (fixed + 1 + k) as f64;
    let lags = (0..=most).min_by(|&a, &b| aic(a).total_cmp(&aic(b))).unwrap_or(0);
    let fit = ols(&rows(lags, lags), &d[lags..])?;
    Ok((fit.b[fixed] / fit.se[fixed], lags, fit.n))
}

pub fn adf(y: &[f64], trend: Trend) -> Res<Adf> {
    let (stat, lags, n) = dickey_fuller(y, trend, schwert(y.len()))?;
    let [crit_1, crit_5, crit_10] = mackinnon_crit(trend, 1, n);
    Ok(Adf { stat, p: mackinnon_p(stat, trend, 1), lags, n, crit_1, crit_5, crit_10 })
}

/// Kwiatkowski, Phillips, Schmidt and Shin (1992): here "stationary" is what
/// is assumed. Lags by Newey and West (1994). The chance is read off their
/// table 1, so it stays within 0.01 and 0.10.
pub fn kpss(y: &[f64], trend: bool) -> Res<(Test, usize)> {
    need(y.len(), 15, "the KPSS test")?;
    moves(y, "the series")?;
    let n = y.len();
    let x = Mat::new(n, 1 + usize::from(trend), |i, j| if j == 0 { 1.0 } else { i as f64 / n as f64 });
    let e = ols(&x, y)?.resid;
    let first = (n as f64).powf(2.0 / 9.0) as usize;
    let (mut s0, mut s1) = (autocov(&e, 0), 0.0);
    for k in 1..=first {
        s0 += 2.0 * autocov(&e, k);
        s1 += 2.0 * k as f64 * autocov(&e, k);
    }
    let rate = 1.1447 * ((s1 / s0).powi(2) * n as f64).cbrt();
    // Past n/4 the long-run variance would eat the very drift it is to judge.
    let lags = if rate.is_finite() { (rate as usize).min(n / 4) } else { 0 };
    let mut sum = 0.0;
    let up: f64 = e.iter().map(|v| { sum += v; sum * sum }).sum();
    let stat = up / (n * n) as f64 / long_run_var(&e, lags);
    let table = if trend { [0.119, 0.146, 0.176, 0.216] } else { [0.347, 0.463, 0.574, 0.739] };
    let level = [0.10, 0.05, 0.025, 0.01];
    let p = match table.iter().position(|c| stat < *c) {
        Some(0) => 0.10,
        Some(i) => level[i - 1] + (level[i] - level[i - 1]) * (stat - table[i - 1]) / (table[i] - table[i - 1]),
        None if stat.is_nan() => f64::NAN,
        None => 0.01,
    };
    Ok((Test { stat, p }, lags))
}

/// Lo and MacKinlay (1988): the variance over `q` steps against q times that of
/// one, 1 for a random walk. The test holds when volatility changes.
pub fn variance_ratio(r: &[f64], q: usize) -> (f64, Test) {
    let (n, qf, m) = (r.len() as f64, q as f64, mean(r));
    let e: Vec<f64> = r.iter().map(|v| v - m).collect();
    let all = dot(&e, &e);
    let mut sums = vec![0.0; r.len() + 1];
    (0..r.len()).for_each(|i| sums[i + 1] = sums[i] + e[i]);
    let long: f64 = (q..=r.len()).map(|i| (sums[i] - sums[i - q]).powi(2)).sum();
    let ratio = long / (qf * (n - qf + 1.0) * (1.0 - qf / n)) / (all / (n - 1.0));
    let spread: f64 = (1..q)
        .map(|j| {
            let d: f64 = e[j..].iter().zip(&e).map(|(a, b)| (a * b).powi(2)).sum::<f64>() / (all * all);
            (2.0 * (qf - j as f64) / qf).powi(2) * d
        })
        .sum();
    let stat = (ratio - 1.0) / spread.sqrt();
    (ratio, Test { stat, p: 2.0 * cdf(-stat.abs()) })
}

/// Straight-line slope.
fn slope(x: &[f64], y: &[f64]) -> f64 {
    cov(x, y) / var(x)
}

/// Window sizes spread evenly over the logarithm.
fn sizes(from: usize, to: usize) -> Vec<usize> {
    let step = (to as f64 / from as f64).ln() / 15.0;
    let mut out: Vec<usize> = (0..=15).map(|i| (from as f64 * (step * i as f64).exp()).round() as usize).collect();
    out.dedup();
    out
}

/// Hurst's exponent by the rescaled range, less what the range of pure noise
/// would show in windows so small (Anis and Lloyd, 1976).
pub fn hurst_rs(r: &[f64]) -> Res<f64> {
    need(r.len(), 100, "the Hurst exponent")?;
    let (mut lx, mut ly) = (vec![], vec![]);
    for n in sizes(10, r.len() / 4) {
        let found: Vec<f64> = r
            .chunks_exact(n)
            .filter_map(|w| {
                let (m, s) = (mean(w), (autocov(w, 0)).sqrt());
                let (mut sum, mut lo, mut hi) = (0.0_f64, 0.0_f64, 0.0_f64);
                for v in w {
                    sum += v - m;
                    (lo, hi) = (lo.min(sum), hi.max(sum));
                }
                (s > 0.0).then(|| (hi - lo) / s)
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let nf = n as f64;
        let gone: f64 = (1..n).map(|i| ((nf - i as f64) / i as f64).sqrt()).sum();
        let expected = (ln_gamma((nf - 1.0) / 2.0) - ln_gamma(nf / 2.0)).exp() / std::f64::consts::PI.sqrt() * gone;
        lx.push(nf.ln());
        ly.push(mean(&found).ln() - expected.ln());
    }
    Ok(0.5 + slope(&lx, &ly))
}

/// The same exponent by detrended fluctuation analysis (Peng et al., 1994):
/// how the wobble around a line grows with the window.
pub fn hurst_dfa(r: &[f64]) -> Res<f64> {
    need(r.len(), 100, "the Hurst exponent")?;
    let m = mean(r);
    let mut sum = 0.0;
    let path: Vec<f64> = r.iter().map(|v| { sum += v - m; sum }).collect();
    let (mut lx, mut ly) = (vec![], vec![]);
    for n in sizes(10, r.len() / 4) {
        let x: Vec<f64> = (0..n).map(|i| i as f64 - (n as f64 - 1.0) / 2.0).collect();
        let xx = dot(&x, &x);
        let (mut left, mut count) = (0.0, 0.0);
        for w in path.chunks_exact(n) {
            let (m, b) = (mean(w), dot(&x, w) / xx);
            left += w.iter().zip(&x).map(|(v, x)| (v - m - b * x).powi(2)).sum::<f64>();
            count += n as f64;
        }
        lx.push((n as f64).ln());
        ly.push(0.5 * (left / count).ln());
    }
    Ok(slope(&lx, &ly))
}

// ---- requests --------------------------------------------------------------

#[derive(Deserialize)]
struct Describe {
    series: String,
    lags: usize,
}

pub fn describe(data: &Data, o: Value) -> Res<Value> {
    let o: Describe = options(o)?;
    let prices = o.series == "prices" && data.priced();
    let x = if prices { data.levels()? } else { data.returns()? };
    need(x.len(), 8, "a description")?;
    moves(&x, "the series")?;
    let lags = o.lags.min(x.len() / 4).max(1);
    let r = acf(&x, lags);
    let (jb, lb) = (jarque_bera(&x), ljung_box(&x, lags, 0));
    let m = mean(&x);
    let less: Vec<f64> = x.iter().map(|v| v - m).collect();
    let squares = ljung_box(&less.iter().map(|v| v * v).collect::<Vec<_>>(), lags, 0);
    let arch = arch_lm(&x, lags.min(12)).ok();
    let mut reading = vec![
        if jb.p < 0.05 { "The values are not spread like a bell curve: extremes come more often, or lean to one side." } else { "Nothing speaks against a bell curve." },
        if lb.p < 0.05 { "Past values say something about the next." } else { "Past values say nothing about the next." },
    ];
    if let Some(a) = &arch {
        reading.push(if a.p < 0.05 { "Large moves come in clusters." } else { "Large moves don't come in clusters." });
    }
    if prices {
        reading.push("These are prices, which nearly always remember: most of these tests are meant for returns.");
    }
    let band = 1.96 / (x.len() as f64).sqrt();
    let test = |name: &str, t: Test| json!({ "test": name, "stat": t.stat, "p": t.p });
    let mut tests = vec![test("Bell curve (Jarque-Bera)", jb), test("Memory of values (Ljung-Box)", lb), test("Memory of the size of moves (Ljung-Box on squares)", squares)];
    tests.extend(arch.map(|a| test("Clusters of large moves (ARCH-LM)", a)));
    let mut out = json!({
        "reading": reading, "n": x.len(), "tests": tests, "durbin_watson": durbin_watson(&less),
        "memory": { "lag": (1..=lags).collect::<Vec<_>>(), "acf": r, "pacf": pacf(&r), "high": vec![band; lags], "low": vec![-band; lags] },
    });
    out[if prices { "prices" } else { "returns" }] = summary(&x);
    Ok(out)
}

#[derive(Deserialize)]
struct Stationarity {
    trend: bool,
}

pub fn stationarity(data: &Data, o: Value) -> Res<Value> {
    let o: Stationarity = options(o)?;
    let x: Vec<f64> = if data.priced() { data.levels()?.iter().map(|v| v.ln()).collect() } else { data.levels()? };
    need(x.len(), 30, "a test for a random walk")?;
    moves(&x, "the series")?;
    let d = diff(&x);
    moves(&d, "the change of the series")?;
    let mut tests = vec![];
    let mut both = |what: &str, x: &[f64]| -> Res<String> {
        let a = adf(x, if o.trend { Trend::Linear } else { Trend::Constant })?;
        let (k, lags) = kpss(x, o.trend)?;
        tests.push(json!({ "series": what, "test": "ADF: is it a random walk?", "stat": a.stat, "p": a.p, "crit_5": a.crit_5, "lags": a.lags }));
        tests.push(json!({ "series": what, "test": "KPSS: does it keep to a level?", "stat": k.stat, "p": k.p, "crit_5": if o.trend { 0.146 } else { 0.463 }, "lags": lags }));
        Ok(format!("{what}: {}", match (a.p < 0.05, k.p < 0.05) {
            (true, false) => "keeps coming back to its level (both tests agree).",
            (false, true) => "wanders like a random walk (both tests agree).",
            (true, true) => "unclear. The two tests disagree, as after a change of level or with long memory.",
            (false, false) => "unclear. There is too little data to tell.",
        }))
    };
    let mut reading = vec![both("Level", &x)?];
    reading.extend(both("Change", &d));
    let ratios: Vec<Value> = [2, 4, 8, 16]
        .into_iter()
        .filter(|q| d.len() >= 4 * q)
        .map(|q| {
            let (ratio, t) = variance_ratio(&d, q);
            json!({ "steps": q, "ratio": ratio, "stat": t.stat, "p": t.p })
        })
        .collect();
    Ok(json!({
        "reading": reading, "n": x.len(), "tests": tests, "variance_ratios": ratios,
        "hurst": { "rescaled_range": hurst_rs(&d).ok(), "dfa": hurst_dfa(&d).ok() },
        "half_life": super::pairs::reversion(&x).ok().map(|l| l.half_life),
        "notes": ["The chances of the KPSS test come from a table that stops at 0.01 and 0.10."],
    }))
}

#[derive(Deserialize)]
struct Group {
    name: String,
    values: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct Compare {
    groups: Option<Vec<Group>>,
    mean0: f64,
}

pub fn compare(data: &Data, o: Value) -> Res<Value> {
    let o: Compare = options(o)?;
    let own = o.groups.is_some();
    let groups: Vec<(String, Vec<f64>)> = match o.groups {
        Some(g) => g.into_iter().map(|g| (g.name, g.values.into_iter().filter_map(super::data::usable).collect())).collect(),
        None => data.need_assets(1).map_err(|e| format!("{e}; or give groups of your own"))?.iter().map(|a| (a.id.clone(), super::data::log_returns(&a.closes))).collect(),
    };
    if groups.is_empty() || groups.len() > ASSETS {
        return Err(format!("give between 1 and {ASSETS} groups"));
    }
    for (name, g) in &groups {
        need(g.len(), 3, &format!("group '{name}'"))?;
        moves(g, &format!("group '{name}'"))?;
    }
    let row = |name: &str, t: TTest| json!({ "test": name, "difference": t.difference, "stat": t.stat, "df": t.df, "p": t.p, "low": t.low, "high": t.high });
    let each: Vec<(f64, Value)> = groups
        .iter()
        .map(|(name, g)| {
            let t = t_one(g, o.mean0);
            (t.p, json!({ "name": name, "n": g.len(), "mean": mean(g), "stdev": stdev(g), "low": t.low + o.mean0, "high": t.high + o.mean0, "t": t.stat, "p": t.p }))
        })
        .collect();
    let mut tests = vec![];
    if let [(_, a), (_, b)] = &groups[..] {
        tests.push(row("Two means, each with its own spread (Welch)", t_welch(a, b)));
        tests.push(row("Two means, one spread for both (Student)", t_pooled(a, b)));
        let d: Vec<f64> = a.iter().zip(b).map(|(x, y)| x - y).collect();
        if a.len() == b.len() && moves(&d, "the difference").is_ok() {
            tests.push(row("Two means, row against row (paired)", t_one(&d, 0.0)));
        }
    }
    let mut p = each[0].0;
    if groups.len() > 1 {
        let (f, _, within) = anova(&groups.iter().map(|(_, g)| g.as_slice()).collect::<Vec<_>>());
        tests.push(json!({ "test": "All means at once (ANOVA)", "stat": f.stat, "df": within, "p": f.p }));
        p = f.p;
    }
    let mut out = json!({
        "reading": match (groups.len(), p < 0.05) {
            (1, true) => format!("The average differs from {} by more than luck allows ({}).", o.mean0, chance(p)),
            (1, false) => format!("The average can't be told from {} ({}).", o.mean0, chance(p)),
            (_, true) => format!("At least one average differs from the others by more than luck allows ({}).", chance(p)),
            (_, false) => format!("The averages can't be told apart ({}).", chance(p)),
        },
        "tests": tests,
    });
    out[if own { "groups" } else { "markets" }] = json!(each.into_iter().map(|e| e.1).collect::<Vec<_>>());
    Ok(out)
}

#[derive(Deserialize)]
struct ChiSquare {
    counts: Option<Vec<f64>>,
    columns: usize,
    expected: Option<Vec<f64>>,
}

pub fn chi_square_request(data: &Data, o: Value) -> Res<Value> {
    let o: ChiSquare = options(o)?;
    let good = |v: &[f64]| v.iter().all(|x| (0.0..=1e12).contains(x));
    let own = o.counts.is_some();
    let counts = match o.counts {
        Some(c) => c,
        None => {
            // Does an up day follow an up day more often than a down day?
            let up: Vec<usize> = data.returns()?.iter().filter(|r| **r != 0.0).map(|r| usize::from(*r > 0.0)).collect();
            let mut t = vec![0.0; 4];
            up.windows(2).for_each(|w| t[2 * w[0] + w[1]] += 1.0);
            t
        }
    };
    let cols = if own { o.columns } else { 2 };
    if counts.len() < 2 || counts.len() > 2_500 || !good(&counts) || counts.iter().sum::<f64>() <= 0.0 {
        return Err("give between 2 and 2500 counts, none below 0 and not all 0".into());
    }
    if cols < 2 {
        // One line of counts against the shares expected; all alike without any.
        let share = o.expected.unwrap_or_else(|| vec![1.0; counts.len()]);
        if share.len() != counts.len() || !good(&share) || share.contains(&0.0) {
            return Err("give an expected share above 0 for each count".into());
        }
        let (all, whole) = (counts.iter().sum::<f64>(), share.iter().sum::<f64>());
        let expected: Vec<f64> = share.iter().map(|s| s / whole * all).collect();
        let df = counts.len() as f64 - 1.0;
        let t = chi_square(&counts, &expected, df);
        return Ok(json!({
            "reading": if t.p < 0.05 { format!("The counts differ from what was expected by more than luck allows ({}).", chance(t.p)) }
                else { format!("The counts fit what was expected ({}).", chance(t.p)) },
            "stat": t.stat, "p": t.p, "df": df, "notes": thin(&expected),
            "fit": counts.iter().zip(&expected).enumerate().map(|(i, (c, e))| json!({ "kind": format!("Kind {}", i + 1), "count": c, "expected": e })).collect::<Vec<_>>(),
        }));
    }
    if counts.len() % cols != 0 || counts.len() < 2 * cols {
        return Err(format!("{} counts don't make two or more full rows of {cols}", counts.len()));
    }
    let table: Vec<&[f64]> = counts.chunks(cols).collect();
    let rows: Vec<f64> = table.iter().map(|r| r.iter().sum()).collect();
    let tops: Vec<f64> = (0..cols).map(|j| table.iter().map(|r| r[j]).sum()).collect();
    if rows.contains(&0.0) || tops.contains(&0.0) {
        return Err("a row or a column has nothing in it".into());
    }
    let all: f64 = rows.iter().sum();
    let expected: Vec<f64> = rows.iter().flat_map(|r| tops.iter().map(move |c| r * c / all)).collect();
    let df = ((table.len() - 1) * (cols - 1)) as f64;
    let t = chi_square(&counts, &expected, df);
    let names = |n: usize, what: &str, made: [&str; 2]| -> Vec<String> {
        if own { (1..=n).map(|i| format!("{what} {i}")).collect() } else { made.map(String::from).to_vec() }
    };
    Ok(json!({
        "reading": match (own, t.p < 0.05) {
            (true, true) => format!("Rows and columns are linked by more than luck ({}).", chance(t.p)),
            (true, false) => format!("No link between rows and columns shows ({}).", chance(t.p)),
            (false, true) => format!("Whether a bar rises depends on whether the last one did, by more than luck ({}).", chance(t.p)),
            (false, false) => format!("Whether the last bar rose says nothing about the next ({}).", chance(t.p)),
        },
        "stat": t.stat, "p": t.p, "df": df, "cramers_v": (t.stat / all / (table.len().min(cols) - 1) as f64).sqrt(),
        "row_names": names(table.len(), "Row", ["After a fall", "After a rise"]), "column_names": names(cols, "Column", ["Fell", "Rose"]),
        "table": table, "expected": expected.chunks(cols).collect::<Vec<_>>(), "notes": thin(&expected),
    }))
}

/// The chi-square is an approximation that wants five in each place.
fn thin(expected: &[f64]) -> Vec<&'static str> {
    if expected.iter().any(|e| *e < 5.0) { vec!["Fewer than 5 are expected in some places, so the chance is only rough."] } else { vec![] }
}

#[derive(Deserialize)]
struct Many {
    p_values: Vec<f64>,
    alpha: f64,
}

pub fn multiple_testing(_: &Data, o: Value) -> Res<Value> {
    let o: Many = options(o)?;
    if o.p_values.is_empty() || o.p_values.iter().any(|p| !(0.0..=1.0).contains(p)) {
        return Err("give p-values, each between 0 and 1".into());
    }
    let [bonferroni, holm, bh] = corrected(&o.p_values);
    let kept = |v: &[f64]| v.iter().filter(|p| **p <= o.alpha).count();
    let luck = o.p_values.len() as f64 * o.alpha;
    Ok(json!({
        "reading": format!("Of {} tests, {} look significant alone, where luck gives about {luck:.1}; {} stay so after Holm's correction.", o.p_values.len(), kept(&o.p_values), kept(&holm)),
        "significant": { "Uncorrected": kept(&o.p_values), "Bonferroni": kept(&bonferroni), "Holm": kept(&holm), "Benjamini-Hochberg": kept(&bh) },
        "tests": (0..o.p_values.len()).map(|i| json!({ "test": i + 1, "p": o.p_values[i], "bonferroni": bonferroni[i], "holm": holm[i], "benjamini_hochberg": bh[i] })).collect::<Vec<_>>(),
    }))
}

pub fn options<T: for<'a> Deserialize<'a>>(o: Value) -> Res<T> {
    serde_json::from_value(o).map_err(|e| format!("the request can't be read: {e}"))
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    /// Student (1908): hours of extra sleep on two drugs, the ten patients the
    /// same. The results are those printed for it in R's manual page of t.test.
    #[test]
    fn students_sleep() {
        let a = [0.7, -1.6, -0.2, -1.2, -0.1, 3.4, 3.7, 0.8, 0.0, 2.0];
        let b = [1.9, 0.8, 1.1, 0.1, -0.1, 4.4, 5.5, 1.6, 4.6, 3.4];
        let w = t_welch(&a, &b);
        near(w.stat, -1.8608, 5e-5);
        near(w.df, 17.776, 5e-4);
        near(w.p, 0.07939, 5e-6);
        near(w.low, -3.3654832, 1e-6);
        near(w.high, 0.2054832, 1e-6);
        let d: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x - y).collect();
        let p = t_one(&d, 0.0);
        near(p.stat, -4.0621, 5e-5);
        near(p.p, 0.002833, 5e-7);
        // With two groups the F of an ANOVA is the square of the pooled t.
        let (f, _, _) = anova(&[&a, &b]);
        let t = t_pooled(&a, &b);
        near(f.stat, t.stat * t.stat, 1e-12);
        near(f.p, t.p, 1e-12);
    }

    #[test]
    fn anova_by_hand() {
        // Means 5, 9, 10 around 8: 84 between over 2, 68 within over 15.
        let (f, a, b) = anova(&[&[6., 8., 4., 5., 3., 4.], &[8., 12., 9., 11., 6., 8.], &[13., 9., 11., 8., 7., 12.]]);
        assert_eq!((a, b), (2.0, 15.0));
        near(f.stat, 42.0 / (68.0 / 15.0), 1e-12);
        assert!(f.p < 0.01);
    }

    #[test]
    fn mendels_peas() {
        // Mendel's 556 seeds against 9:3:3:1; chi-square 0.470 in every textbook.
        let o = json!({ "counts": [315, 108, 101, 32], "columns": 1, "expected": [9, 3, 3, 1] });
        let r = chi_square_request(&Data::default(), o).unwrap();
        near(r["stat"].as_f64().unwrap(), 0.470, 5e-4);
        near(r["p"].as_f64().unwrap(), 0.925, 5e-4);
    }

    #[test]
    fn benjamini_and_hochbergs_own_example() {
        // Section 4.1 of the 1995 paper: at 5% Bonferroni keeps 3 of the 15
        // and their procedure keeps 4.
        let p = [
            0.0001, 0.0004, 0.0019, 0.0095, 0.0201, 0.0278, 0.0298, 0.0344, 0.0459, 0.3240, 0.4262, 0.5719, 0.6528,
            0.7590, 1.0,
        ];
        let [bonferroni, holm, bh] = corrected(&p);
        let kept = |v: &[f64]| v.iter().filter(|p| **p <= 0.05).count();
        assert_eq!((kept(&bonferroni), kept(&holm), kept(&bh)), (3, 3, 4));
        // The order in which they come doesn't matter.
        let mut back = p;
        back.reverse();
        let mut turned = corrected(&back)[2].clone();
        turned.reverse();
        assert_eq!(turned, bh);
    }

    #[test]
    fn false_alarms_come_as_often_as_promised() {
        // On pure noise each test should cry wolf about 5% of the time.
        let mut hits = [0; 5];
        let rounds = 400;
        for s in 0..rounds {
            let x = normals(1_000 + s, 200);
            hits[0] += usize::from(jarque_bera(&x).p < 0.05);
            hits[1] += usize::from(ljung_box(&x, 10, 0).p < 0.05);
            hits[2] += usize::from(arch_lm(&x, 4).unwrap().p < 0.05);
            hits[3] += usize::from(variance_ratio(&x, 4).1.p < 0.05);
            hits[4] += usize::from(kpss(&x, false).unwrap().0.p < 0.05);
        }
        for (i, h) in hits.iter().enumerate() {
            let share = *h as f64 / rounds as f64;
            assert!((0.015..0.095).contains(&share), "test {i}: {share}");
        }
    }

    #[test]
    fn what_is_there_is_found() {
        assert!(ljung_box(&ar1(1, 400, 0.4), 10, 0).p < 1e-6);
        // Volatility that changes in blocks.
        let x: Vec<f64> = normals(2, 600).iter().enumerate().map(|(i, v)| v * if i / 50 % 2 == 0 { 1.0 } else { 3.0 }).collect();
        assert!(arch_lm(&x, 5).unwrap().p < 1e-6 && jarque_bera(&x).p < 1e-6);
        // Alternating signs: neighbours differ by 2, so the sum is 4 a step.
        near(durbin_watson(&(0..1_000).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect::<Vec<_>>()), 4.0, 0.005);
        near(durbin_watson(&normals(3, 5_000)), 2.0, 0.1);
        // Errors that grow with x.
        let e = normals(4, 300);
        let rows = Mat::new(300, 2, |i, j| if j == 0 { 1.0 } else { i as f64 });
        let grown: Vec<f64> = e.iter().enumerate().map(|(i, v)| v * (1.0 + i as f64 / 50.0)).collect();
        assert!(breusch_pagan(&rows, &grown).unwrap().p < 1e-4);
        assert!(breusch_pagan(&rows, &e).unwrap().p > 0.05);
    }

    #[test]
    fn unit_roots() {
        // MacKinnon (2010) prints -3.4304, -2.8615, -2.5668 without end, and the
        // chance there must be the level itself.
        for trend in [Trend::None, Trend::Constant, Trend::Linear] {
            let c = mackinnon_crit(trend, 1, usize::MAX);
            c.iter().zip([0.01, 0.05, 0.10]).for_each(|(c, p)| near(mackinnon_p(*c, trend, 1), p, 0.0012));
        }
        for series in 2..=6 {
            let c = mackinnon_crit(Trend::Constant, series, usize::MAX);
            c.iter().zip([0.01, 0.05, 0.10]).for_each(|(c, p)| near(mackinnon_p(*c, Trend::Constant, series), p, 0.0025));
        }
        // Dickey and Fuller's own table (1976): 5% at 100 rows is -2.89.
        near(mackinnon_crit(Trend::Constant, 1, 100)[1], -2.89, 0.005);
        // Random walks are kept, all but one time in twenty.
        let walks = (0..200).filter(|s| adf(&summed(&normals(5_000 + s, 150)), Trend::Constant).unwrap().p < 0.05).count();
        assert!((3..=22).contains(&walks), "{walks} of 200");
        assert!((0..20).all(|s| adf(&ar1(s, 300, 0.5), Trend::Constant).unwrap().p < 0.01));
        // A walk with a trend, and noise around a trend.
        let around: Vec<f64> = normals(9, 300).iter().enumerate().map(|(i, v)| v + 0.05 * i as f64).collect();
        assert!(adf(&around, Trend::Linear).unwrap().p < 0.01);
        assert!(kpss(&around, true).unwrap().0.p > 0.05 && kpss(&around, false).unwrap().0.p < 0.05);
        assert!((0..10).filter(|s| kpss(&summed(&normals(60 + s, 400)), false).unwrap().0.p < 0.05).count() >= 8);
    }

    #[test]
    fn variance_ratio_against_theory() {
        // For an AR(1) of 0.3 the ratio over two steps is 1 + 0.3.
        let (ratio, t) = variance_ratio(&ar1(5, 5_000, 0.3), 2);
        near(ratio, 1.3, 0.05);
        assert!(t.p < 1e-6);
        // Over 2 steps the ratio is 1 + r(1), near enough, whatever the data.
        let x = normals(6, 3_000);
        near(variance_ratio(&x, 2).0, 1.0 + acf(&x, 1)[0], 2e-3);
    }

    #[test]
    fn hurst_of_known_noise() {
        let mid = |f: fn(&[f64]) -> Res<f64>, make: &dyn Fn(u64) -> Vec<f64>| mean(&(0..8).map(|s| f(&make(s)).unwrap()).collect::<Vec<_>>());
        near(mid(hurst_rs, &|s| normals(s, 2_000)), 0.5, 0.05);
        near(mid(hurst_dfa, &|s| normals(s, 2_000)), 0.5, 0.05);
        // Sums of noise: DFA's exponent goes up by exactly 1 (Peng et al.).
        near(mid(hurst_dfa, &|s| summed(&normals(s, 2_000))), 1.5, 0.08);
        // Each value opposed to the last: below a half.
        assert!(mid(hurst_dfa, &|s| diff(&normals(s, 2_000))) < 0.25);
    }
}
