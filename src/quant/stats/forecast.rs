//! Forecasts, and the trial that says whether they are worth anything: each is
//! made again and again from the past only and held against "no change".
//!
//! Formulas from Hyndman and Athanasopoulos, "Forecasting: principles and
//! practice" (3rd ed.), and the papers named below.

use super::super::math::*;
use super::data::Data;
use super::hypothesis::{corrected, kpss, options};
use super::regression::{ols, with_constant};
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Model {
    Naive,
    SeasonalNaive,
    Drift,
    Simple,
    Holt,
    Damped,
    WintersAdd,
    WintersMul,
    Ar,
    Arima,
    Theta,
}

pub const MODELS: [(&str, &str, Model); 11] = [
    ("naive", "No change", Model::Naive),
    ("seasonal_naive", "As last season", Model::SeasonalNaive),
    ("drift", "Drift", Model::Drift),
    ("simple_smoothing", "Simple smoothing", Model::Simple),
    ("holt", "Holt's trend", Model::Holt),
    ("damped_trend", "Damped trend", Model::Damped),
    ("holt_winters_additive", "Holt-Winters, seasons added", Model::WintersAdd),
    ("holt_winters_multiplicative", "Holt-Winters, seasons multiplied", Model::WintersMul),
    ("ar", "Autoregression", Model::Ar),
    ("arima", "ARIMA", Model::Arima),
    ("theta", "Theta", Model::Theta),
];

/// What a model expects at each step ahead, and how far off it may be.
#[derive(Debug, Clone)]
pub struct Ahead {
    pub mean: Vec<f64>,
    pub sd: Vec<f64>,
    pub about: Value,
}

/// Spread of the errors at each step from how much of a surprise is still felt
/// `j` steps on.
fn widen(s: f64, ahead: usize, felt: impl Fn(usize) -> f64) -> Vec<f64> {
    let mut sum = 1.0;
    (1..=ahead)
        .map(|h| {
            if h > 1 {
                sum += felt(h - 1).powi(2);
            }
            s * sum.sqrt()
        })
        .collect()
}

/// Root mean square, the free numbers taken off the count.
fn rms(e: &[f64], free: usize) -> f64 {
    (dot(e, e) / (e.len().saturating_sub(free)).max(1) as f64).sqrt()
}

// ---- smoothing -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Season {
    None,
    Add,
    Mul,
}

/// Exponential smoothing written with its errors (Hyndman, Koehler, Ord and
/// Snyder, 2008): simple, Holt's, damped, and Holt and Winters' two.
#[derive(Debug, Clone, Copy)]
struct Smooth {
    trend: bool,
    damped: bool,
    season: Season,
    m: usize,
}

struct Weights {
    alpha: f64,
    beta: f64,
    gamma: f64,
    phi: f64,
    level: f64,
    slope: f64,
}

impl Smooth {
    /// Runs over x and answers the errors, relative ones when the season
    /// multiplies, their loss, and the state at the end.
    fn run(&self, w: &Weights, seasons: &[f64], x: &[f64], keep: bool) -> (Vec<f64>, f64, f64, f64, Vec<f64>) {
        let (mut l, mut b, mut s) = (w.level, w.slope, seasons.to_vec());
        let mut e = Vec::with_capacity(if keep { x.len() } else { 0 });
        let (mut sum, mut logs) = (0.0, 0.0);
        for (t, v) in x.iter().enumerate() {
            let base = l + w.phi * b;
            let k = t % self.m;
            let err = if self.season == Season::Mul {
                let expected = base * s[k];
                logs += expected.ln();
                let r = (v - expected) / expected;
                l = base * (1.0 + w.alpha * r);
                b = w.phi * b + w.beta * base * r;
                s[k] *= 1.0 + w.gamma * r;
                r
            } else {
                let r = v - base - s[k];
                l = base + w.alpha * r;
                b = w.phi * b + w.beta * r;
                s[k] += w.gamma * r;
                r
            };
            sum += err * err;
            if keep {
                e.push(err);
            }
        }
        let loss = if self.season == Season::Mul { x.len() as f64 * sum.ln() + 2.0 * logs } else { sum };
        (e, loss, l, b, s)
    }

    /// Level, slope and seasons before the first value, from the first cycles.
    fn start(&self, x: &[f64]) -> (f64, f64, Vec<f64>) {
        let m = self.m;
        if self.season == Season::None {
            let few = x.len().min(10);
            let b = if self.trend { (x[few - 1] - x[0]) / (few - 1) as f64 } else { 0.0 };
            return (x[0] - b, b, vec![0.0]);
        }
        let (one, two) = (mean(&x[..m]), mean(&x[m..2 * m]));
        let b = (two - one) / m as f64;
        let l = one - b * (m as f64 + 1.0) / 2.0;
        let line = |t: usize| l + b * (t + 1) as f64;
        let s = (0..m)
            .map(|i| match self.season {
                Season::Mul => 0.5 * (x[i] / line(i) + x[i + m] / line(i + m)),
                _ => 0.5 * (x[i] - line(i) + x[i + m] - line(i + m)),
            })
            .collect();
        (l, b, s)
    }

    fn fit(&self, x: &[f64], ahead: usize) -> Res<Ahead> {
        need(x.len(), (2 * self.m + 3).max(8), "smoothing")?;
        let (l0, b0, s0) = self.start(x);
        let steps = diff(x);
        let unit = stdev(&steps).max(1e-12 * l0.abs()).max(1e-300);
        let seasonal = self.season != Season::None;
        let build = |u: &[f64]| {
            let alpha = sigmoid(u[0]);
            let mut i = 1;
            let mut take = || { i += 1; u[i - 1] };
            let beta = if self.trend { alpha * sigmoid(take()) } else { 0.0 };
            let phi = if self.damped { 0.8 + 0.18 * sigmoid(take()) } else { 1.0 };
            let gamma = if seasonal { (1.0 - alpha) * sigmoid(take()) } else { 0.0 };
            // With seasons the start is well known; without, it is fitted too.
            let level = if seasonal { l0 } else { l0 + unit * take() };
            let slope = if self.trend && !seasonal { b0 + unit * 0.1 * take() } else { b0 };
            Weights { alpha, beta, gamma, phi, level, slope }
        };
        let mut u = vec![0.0];
        u.extend([self.trend.then_some(-2.0), self.damped.then_some(0.0), seasonal.then_some(-2.0)].into_iter().flatten());
        if !seasonal {
            u.push(0.0);
            u.extend(self.trend.then_some(0.0));
        }
        let (u, low) = minimise(|u| self.run(&build(u), &s0, x, false).1, &u, 0.5, 60 * u.len());
        if !low.is_finite() {
            return Err("this smoothing can't follow the series: it must stay above 0".into());
        }
        let w = build(&u);
        let (e, _, l, b, s) = self.run(&w, &s0, x, true);
        let sigma = rms(&e, u.len());
        let n = x.len();
        let steps = |h: usize| if self.damped { (1..=h).map(|i| w.phi.powi(i as i32)).sum() } else { h as f64 };
        let mean: Vec<f64> = (1..=ahead)
            .map(|h| {
                let base = l + steps(h) * b;
                let k = s[(n + h - 1) % self.m];
                if self.season == Season::Mul { base * k } else { base + k }
            })
            .collect();
        let sd = if self.season == Season::Mul {
            self.drawn(&w, sigma, (l, b, &s), n, ahead)
        } else {
            widen(sigma, ahead, |j| w.alpha + w.beta * steps(j) + if seasonal && j % self.m == 0 { w.gamma } else { 0.0 })
        };
        let about = json!({
            "alpha": w.alpha, "beta": self.trend.then_some(w.beta), "gamma": seasonal.then_some(w.gamma),
            "phi": self.damped.then_some(w.phi), "level": l, "slope": self.trend.then_some(b),
        });
        Ok(Ahead { mean, sd, about })
    }

    /// Spread ahead when the season multiplies: no closed form, so drawn.
    fn drawn(&self, w: &Weights, sigma: f64, (l, b, s): (f64, f64, &[f64]), n: usize, ahead: usize) -> Vec<f64> {
        const PATHS: usize = 400;
        let mut rng = Rng::new(1);
        let mut all = vec![Vec::with_capacity(PATHS); ahead];
        for _ in 0..PATHS {
            let (mut l, mut b, mut s) = (l, b, s.to_vec());
            for (h, out) in all.iter_mut().enumerate() {
                let (base, k, r) = (l + w.phi * b, (n + h) % self.m, sigma * rng.normal());
                out.push(base * s[k] * (1.0 + r));
                l = base * (1.0 + w.alpha * r);
                b = w.phi * b + w.beta * base * r;
                s[k] *= 1.0 + w.gamma * r;
            }
        }
        all.iter().map(|v| stdev(v)).collect()
    }
}

// ---- ARIMA -----------------------------------------------------------------

/// Largest p or q.
pub const ORDER: usize = 5;
const WIDE: usize = ORDER + 1;

/// Coefficients of a process that always settles, from partial
/// autocorrelations within ±1 (Barndorff-Nielsen and Schou, 1973).
fn settled(part: &[f64]) -> Vec<f64> {
    let mut phi: Vec<f64> = vec![];
    for (k, r) in part.iter().enumerate() {
        phi = (0..k).map(|j| phi[j] - r * phi[k - 1 - j]).chain([*r]).collect();
    }
    phi
}

pub struct Filtered {
    /// Σv²/F and ΣlnF: with them the exact likelihood is at hand.
    squares: f64,
    logs: f64,
    errors: Vec<f64>,
    state: [f64; WIDE],
}

/// Exact likelihood of an ARMA by Kalman's filter over Harvey's state (1989),
/// its first spread the one the process settles to.
pub fn arma_filter(x: &[f64], phi: &[f64], theta: &[f64], keep: bool) -> Filtered {
    let r = phi.len().max(theta.len() + 1);
    let at = |v: &[f64], i: usize| v.get(i).copied().unwrap_or(0.0);
    let f: [f64; WIDE] = std::array::from_fn(|i| at(phi, i));
    let g: [f64; WIDE] = std::array::from_fn(|i| if i == 0 { 1.0 } else { at(theta, i - 1) });
    type Square = [[f64; WIDE]; WIDE];
    let mul = |a: &Square, b: &Square| -> Square {
        std::array::from_fn(|i| std::array::from_fn(|j| (0..r).map(|k| a[i][k] * b[k][j]).sum()))
    };
    let turn = |a: &Square| -> Square { std::array::from_fn(|i| std::array::from_fn(|j| a[j][i])) };
    // P = ΣTᵏ·g·gᵀ·Tᵏᵀ, twice as many terms at each go.
    let mut p: Square = std::array::from_fn(|i| std::array::from_fn(|j| g[i] * g[j]));
    let mut step: Square = std::array::from_fn(|i| std::array::from_fn(|j| if i >= r || j >= r { 0.0 } else if j == 0 { f[i] } else { f64::from(j == i + 1) }));
    for _ in 0..40 {
        let more = mul(&mul(&step, &p), &turn(&step));
        let size = (0..r).map(|i| more[i][i].abs()).fold(0.0, f64::max);
        (0..r).for_each(|i| (0..r).for_each(|j| p[i][j] += more[i][j]));
        if !(size > 1e-14 * p[0][0]) {
            break;
        }
        step = mul(&step, &step);
    }
    let mut a = [0.0; WIDE];
    let mut out = Filtered { squares: 0.0, logs: 0.0, errors: Vec::with_capacity(if keep { x.len() } else { 0 }), state: a };
    let mut gain = [0.0; WIDE];
    let mut t = 0;
    while t < x.len() {
        let size = p[0][0];
        let next = |i: usize, j: usize| if j + 1 < r { p[i][j + 1] } else { 0.0 };
        let low = |i: usize| if i + 1 < r { p[i + 1][0] } else { 0.0 };
        (0..r).for_each(|i| gain[i] = (f[i] * size + low(i)) / size);
        let q: Square = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                if i >= r || j >= r {
                    return 0.0;
                }
                let corner = if i + 1 < r && j + 1 < r { p[i + 1][j + 1] } else { 0.0 };
                f[i] * f[j] * size + f[i] * next(0, j) + f[j] * low(i) + corner + g[i] * g[j] - gain[i] * gain[j] * size
            })
        });
        let steady = (0..r).all(|i| (0..r).all(|j| (q[i][j] - p[i][j]).abs() < 1e-11));
        p = q;
        // Nothing more to learn of the spread: from here on it is fixed. Most
        // rows go through this loop, and all of a fit's time.
        let upto = if steady { x.len() } else { t + 1 };
        let (rows, mut squares) = ((upto - t) as f64, 0.0);
        while t < upto {
            let first = a[0];
            let e = x[t] - first;
            squares += e * e;
            if keep {
                out.errors.push(e);
            }
            let mut i = 0;
            while i + 1 < r {
                a[i] = f[i] * first + a[i + 1] + gain[i] * e;
                i += 1;
            }
            a[i] = f[i] * first + gain[i] * e;
            t += 1;
        }
        out.squares += squares / size;
        out.logs += rows * size.ln();
    }
    out.state = a;
    out
}

#[derive(Debug, Clone)]
pub struct Arima {
    pub order: [usize; 3],
    pub constant: bool,
    pub phi: Vec<f64>,
    pub theta: Vec<f64>,
    pub mean: f64,
    pub sigma2: f64,
    /// Only the tests compare it with a published one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub loglik: f64,
    pub aicc: f64,
}

fn differenced(x: &[f64], d: usize) -> Vec<f64> {
    (0..d).fold(x.to_vec(), |x, _| diff(&x))
}

/// Akaike's criterion for short series (Hurvich and Tsai, 1989).
fn aicc(loglik: f64, k: usize, n: usize) -> f64 {
    let (k, n) = (k as f64, n as f64);
    if n - k - 1.0 <= 0.0 { f64::INFINITY } else { -2.0 * loglik + 2.0 * k * n / (n - k - 1.0) }
}

impl Arima {
    pub fn fit(x: &[f64], order: [usize; 3], constant: bool) -> Res<Arima> {
        let [p, d, q] = order;
        if p > ORDER || q > ORDER || d > 2 {
            return Err(format!("p and q go up to {ORDER} and d up to 2"));
        }
        let w = differenced(x, d);
        need(w.len(), (p + q) * 3 + 10, "an ARIMA fit")?;
        in_time()?;
        moves(&w, "the differenced series")?;
        let (n, m, s) = (w.len() as f64, mean(&w), autocov(&w, 0).sqrt());
        let build = |u: &[f64]| {
            let part = |u: &[f64]| settled(&u.iter().map(|v| 0.9999 * v.tanh()).collect::<Vec<_>>());
            let theta: Vec<f64> = part(&u[p..p + q]).iter().map(|v| -v).collect();
            (part(&u[..p]), theta, if constant { m + s * u[p + q] } else { 0.0 })
        };
        let less = |mean: f64| w.iter().map(|v| v - mean).collect::<Vec<_>>();
        let level = |f: &Filtered| 0.5 * (n * ((2.0 * PI * f.squares / n).ln() + 1.0) + f.logs);
        let start: Vec<f64> = pacf(&acf(&w, p.max(1)))[..p].iter().map(|r| r.clamp(-0.95, 0.95).atanh()).collect();
        let free = p + q + usize::from(constant);
        // The likelihood of a mixed model may have two tops.
        let mut starts = vec![[start.clone(), vec![0.0; q + usize::from(constant)]].concat()];
        if p > 0 && q > 0 {
            starts.push(vec![0.0; free]);
        }
        let mut best = (vec![], f64::INFINITY);
        if free == 0 {
            best = (vec![], level(&arma_filter(&w, &[], &[], false)));
        }
        let plain = if constant { vec![] } else { less(0.0) };
        for u in starts.iter().filter(|u| !u.is_empty()) {
            let found = minimise(
                |u| {
                    let (phi, theta, mean) = build(u);
                    let held;
                    let w = if constant { held = less(mean); &held } else { &plain };
                    level(&arma_filter(w, &phi, &theta, false))
                },
                u, 0.2, 70 * free,
            );
            if found.1 < best.1 {
                best = found;
            }
        }
        if !best.1.is_finite() {
            return Err("no ARIMA of this order fits".into());
        }
        let (phi, theta, mean) = build(&if free == 0 { vec![] } else { best.0 });
        let f = arma_filter(&less(mean), &phi, &theta, false);
        Ok(Arima { order, constant, phi, theta, mean, sigma2: f.squares / n, loglik: -best.1, aicc: aicc(-best.1, free + 1, w.len()) })
    }

    /// The order with the least AICc; how often to difference is settled first
    /// by KPSS (Hyndman and Khandakar, 2008), as AICc can't compare across it.
    pub fn choose(x: &[f64], most: usize) -> Res<Arima> {
        let mut d = 0;
        while d < 2 {
            let w = differenced(x, d);
            if moves(&w, "").is_err() || kpss(&w, false)?.0.p >= 0.05 {
                break;
            }
            d += 1;
        }
        let mut best: Option<Arima> = None;
        for p in 0..=most.min(ORDER) {
            for q in 0..=most.min(ORDER) {
                // A mean always, a drift only if it earns its place, never a curve.
                for constant in if d == 0 { vec![true] } else if d == 1 { vec![false, true] } else { vec![false] } {
                    if let Ok(f) = Arima::fit(x, [p, d, q], constant) {
                        if best.as_ref().is_none_or(|b| f.aicc < b.aicc) {
                            best = Some(f);
                        }
                    }
                }
            }
        }
        best.ok_or_else(|| "no ARIMA fits this series".into())
    }

    pub fn ahead(&self, x: &[f64], ahead: usize) -> Ahead {
        let [_, d, _] = self.order;
        let w: Vec<f64> = differenced(x, d).iter().map(|v| v - self.mean).collect();
        let mut a = arma_filter(&w, &self.phi, &self.theta, false).state;
        let r = self.phi.len().max(self.theta.len() + 1);
        let mut mean: Vec<f64> = (0..ahead)
            .map(|_| {
                let first = a[0];
                for i in 0..r {
                    a[i] = self.phi.get(i).unwrap_or(&0.0) * first + if i + 1 < r { a[i + 1] } else { 0.0 };
                }
                first + self.mean
            })
            .collect();
        // Added up again, once for each differencing.
        for k in (0..d).rev() {
            let mut last = *differenced(x, k).last().unwrap_or(&0.0);
            mean.iter_mut().for_each(|v| { last += *v; *v = last });
        }
        let felt = self.felt(ahead);
        Ahead {
            mean,
            sd: widen(self.sigma2.sqrt(), ahead, |j| felt[j]),
            about: json!({
                "order": self.order, "phi": self.phi, "theta": self.theta, "aicc": self.aicc, "sigma": self.sigma2.sqrt(),
                "mean": (self.constant && d == 0).then_some(self.mean), "drift": (self.constant && d > 0).then_some(self.mean),
            }),
        }
    }

    /// How much of a surprise is left after j steps, differencing included.
    fn felt(&self, ahead: usize) -> Vec<f64> {
        let mut out = psi(&self.phi, &self.theta, ahead);
        for _ in 0..self.order[1] {
            let mut sum = 0.0;
            out.iter_mut().for_each(|v| { sum += *v; *v = sum });
        }
        out
    }
}

fn psi(phi: &[f64], theta: &[f64], ahead: usize) -> Vec<f64> {
    let mut out = vec![1.0];
    for j in 1..ahead.max(1) {
        let past: f64 = phi.iter().take(j).enumerate().map(|(i, p)| p * out[j - 1 - i]).sum();
        out.push(past + theta.get(j - 1).unwrap_or(&0.0));
    }
    out
}

/// AR by least squares on its own past, the order by AICc over one sample.
fn autoregression(x: &[f64], ahead: usize) -> Res<Ahead> {
    need(x.len(), 25, "an autoregression")?;
    moves(x, "the series")?;
    let most = (x.len() / 8).clamp(1, 10);
    let rows = |p: usize, skip: usize| Mat::new(x.len() - skip, p + 1, |i, j| if j == 0 { 1.0 } else { x[i + skip - j] });
    let n = x.len() - most;
    let rss = nested_rss(&rows(most, most), &x[most..]);
    let score = |p: usize| aicc(-(n as f64) / 2.0 * (rss[p] / n as f64).ln(), p + 2, n);
    let p = (1..=most).min_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap_or(1);
    let f = ols(&rows(p, p), &x[p..])?;
    let mut past = x.to_vec();
    for _ in 0..ahead {
        let n = past.len();
        past.push(f.b[0] + (1..=p).map(|j| f.b[j] * past[n - j]).sum::<f64>());
    }
    let felt = psi(&f.b[1..], &[], ahead);
    Ok(Ahead {
        mean: past[x.len()..].to_vec(),
        sd: widen(f.sigma, ahead, |j| felt[j]),
        about: json!({ "order": p, "constant": f.b[0], "phi": f.b[1..] }),
    })
}

// ---- seasons and theta -----------------------------------------------------

pub struct Parts {
    /// NaN for the half cycle at each end.
    pub trend: Vec<f64>,
    /// One value for each place in the cycle, from the first row's.
    pub season: Vec<f64>,
    pub rest: Vec<f64>,
}

/// Classical decomposition by a centred moving average. It looks half a cycle
/// ahead, so it describes the past and mustn't be traded on.
pub fn decompose(x: &[f64], m: usize, multiply: bool) -> Res<Parts> {
    if m < 2 {
        return Err("a season needs a length of 2 or more".into());
    }
    need(x.len(), 2 * m, "a decomposition")?;
    if multiply && x.iter().any(|v| *v <= 0.0) {
        return Err("a season that multiplies needs values above 0".into());
    }
    let half = m / 2;
    let trend: Vec<f64> = (0..x.len())
        .map(|i| {
            if i < half || i + half >= x.len() {
                return f64::NAN;
            }
            if m % 2 == 1 {
                mean(&x[i - half..=i + half])
            } else {
                (x[i - half + 1..i + half].iter().sum::<f64>() + 0.5 * (x[i - half] + x[i + half])) / m as f64
            }
        })
        .collect();
    let off = |i: usize, t: f64| if multiply { x[i] / t } else { x[i] - t };
    let mut season: Vec<f64> = (0..m)
        .map(|k| mean(&(k..x.len()).step_by(m).filter(|i| !trend[*i].is_nan()).map(|i| off(i, trend[i])).collect::<Vec<_>>()))
        .collect();
    let all = mean(&season);
    season.iter_mut().for_each(|s| if multiply { *s /= all } else { *s -= all });
    let rest = (0..x.len()).map(|i| if multiply { off(i, trend[i]) / season[i % m] } else { off(i, trend[i]) - season[i % m] }).collect();
    Ok(Parts { trend, season, rest })
}

/// Theta method (Assimakopoulos and Nikolopoulos, 2000) as Hyndman and Billah
/// (2003) showed it to be: simple smoothing plus half the slope of the line.
fn theta(x: &[f64], m: usize, ahead: usize) -> Res<Ahead> {
    let n = x.len();
    // Seasons are taken out only when their own correlation stands out.
    let seasonal = m > 1 && n >= 3 * m && {
        let r = acf(x, m);
        let wide = 1.645 * ((1.0 + 2.0 * r[..m - 1].iter().map(|v| v * v).sum::<f64>()) / n as f64).sqrt();
        r[m - 1].abs() > wide
    };
    let season = if seasonal { decompose(x, m, false)?.season } else { vec![0.0] };
    let flat: Vec<f64> = x.iter().enumerate().map(|(i, v)| v - season[i % season.len()]).collect();
    let smooth = Smooth { trend: false, damped: false, season: Season::None, m: 1 }.fit(&flat, 1)?;
    let alpha = smooth.about["alpha"].as_f64().unwrap_or(1.0).max(1e-6);
    let time: Vec<f64> = (0..n).map(|i| i as f64).collect();
    let half = ols(&with_constant(&[time]), &flat)?.b[1] / 2.0;
    // How much of the half slope the smoothing has yet to catch up with.
    let behind = half * (1.0 - (1.0 - alpha).powi(n.min(1 << 30) as i32)) / alpha;
    let mean = (1..=ahead).map(|h| smooth.mean[0] + half * (h as f64 - 1.0) + behind + season[(n + h - 1) % season.len()]).collect();
    Ok(Ahead { mean, sd: widen(smooth.sd[0], ahead, |_| alpha), about: json!({ "alpha": alpha, "slope": half, "seasonal": seasonal }) })
}

// ---- all of them -----------------------------------------------------------

/// Fits a model to x and looks ahead. `fixed` is an ARIMA order settled before.
pub fn ahead(model: Model, x: &[f64], m: usize, steps: usize, fixed: Option<([usize; 3], bool)>, most: usize) -> Res<Ahead> {
    let n = x.len();
    need(n, 8, "a forecast")?;
    in_time()?;
    let last = x[n - 1];
    let smooth = |trend, damped, season| {
        let seasonal = season != Season::None;
        if seasonal && m < 2 {
            return Err("this needs a season of 2 or more".into());
        }
        Smooth { trend, damped, season, m: if seasonal { m } else { 1 } }.fit(x, steps)
    };
    match model {
        Model::Naive => {
            let s = rms(&diff(x), 0);
            Ok(Ahead { mean: vec![last; steps], sd: widen(s, steps, |_| 1.0), about: json!({ "last": last }) })
        }
        Model::SeasonalNaive => {
            if m < 2 {
                return Err("this needs a season of 2 or more".into());
            }
            need(n, m + 5, "the seasonal naive forecast")?;
            let s = rms(&(m..n).map(|i| x[i] - x[i - m]).collect::<Vec<_>>(), 0);
            Ok(Ahead {
                mean: (0..steps).map(|h| x[n - m + h % m]).collect(),
                sd: (0..steps).map(|h| s * ((h / m + 1) as f64).sqrt()).collect(),
                about: json!({ "season": m }),
            })
        }
        Model::Drift => {
            let b = (last - x[0]) / (n - 1) as f64;
            let s = rms(&diff(x).iter().map(|v| v - b).collect::<Vec<_>>(), 1);
            Ok(Ahead {
                mean: (1..=steps).map(|h| last + b * h as f64).collect(),
                sd: (1..=steps).map(|h| s * (h as f64 * (1.0 + h as f64 / (n - 1) as f64)).sqrt()).collect(),
                about: json!({ "drift": b }),
            })
        }
        Model::Simple => smooth(false, false, Season::None),
        Model::Holt => smooth(true, false, Season::None),
        Model::Damped => smooth(true, true, Season::None),
        Model::WintersAdd => smooth(true, false, Season::Add),
        Model::WintersMul => smooth(true, false, Season::Mul),
        Model::Ar => autoregression(x, steps),
        Model::Arima => {
            let f = match fixed {
                Some((order, constant)) => Arima::fit(x, order, constant)?,
                None => Arima::choose(x, most)?,
            };
            Ok(f.ahead(x, steps))
        }
        Model::Theta => theta(x, m, steps),
    }
}

/// A forecast in the units of the series: middle, low and high.
#[derive(Debug, Clone)]
pub struct Band {
    pub mid: Vec<f64>,
    pub low: Vec<f64>,
    pub high: Vec<f64>,
    pub about: Value,
}

pub struct Setting {
    pub season: usize,
    pub steps: usize,
    pub log: bool,
    pub level: f64,
    pub most: usize,
}

pub fn band(model: Model, x: &[f64], s: &Setting, fixed: Option<([usize; 3], bool)>) -> Res<Band> {
    // A season that multiplies is one already; in logs it would do so twice.
    let log = s.log && model != Model::WintersMul;
    let y: Vec<f64> = if log { x.iter().map(|v| v.ln()).collect() } else { x.to_vec() };
    let a = ahead(model, &y, s.season, s.steps, fixed, s.most)?;
    let z = inv_cdf(0.5 + s.level / 2.0);
    let back = |v: f64| if log { v.exp() } else { v };
    let at = |k: f64| a.mean.iter().zip(&a.sd).map(|(m, d)| back(m + k * d)).collect::<Vec<_>>();
    let out = Band { mid: at(0.0), low: at(-z), high: at(z), about: a.about };
    if out.mid.iter().chain(&out.low).chain(&out.high).any(|v| !v.is_finite()) {
        return Err("the forecast ran out of range".into());
    }
    Ok(out)
}

#[derive(Debug, Default, Clone)]
pub struct Score {
    pub mae: f64,
    pub rmse: f64,
    /// Hyndman and Koehler (2006): over the error of "no change" on the past.
    pub mase: f64,
    pub covered: f64,
    /// Scaled error at each origin.
    pub each: Vec<f64>,
}

/// Where the trials start: the last can still be checked to its end, and the
/// others go back from it, apart by the steps ahead where there is room.
pub fn origins(n: usize, steps: usize, count: usize, least: usize) -> Vec<usize> {
    if n < least + steps || count == 0 {
        return vec![];
    }
    let room = n - steps - least;
    let gap = if count > 1 { (room / (count - 1)).min(steps).max(1) } else { 1 };
    let mut out: Vec<usize> = (0..count).map_while(|i| (n - steps).checked_sub(i * gap).filter(|o| *o >= least)).collect();
    out.reverse();
    out
}

/// Fits on what came before each origin and scores what came after. `None` if
/// the model fails at any of them, so that all are judged on the same trials.
pub fn trial(model: Model, x: &[f64], s: &Setting, from: &[usize], fixed: Option<([usize; 3], bool)>) -> Option<Score> {
    let lag = if s.season > 1 { s.season } else { 1 };
    let (mut errors, mut inside) = (vec![], 0);
    let mut out = Score::default();
    for &o in from {
        let past = &x[..o];
        let scale = mean(&(lag..o).map(|i| (past[i] - past[i - lag]).abs()).collect::<Vec<_>>());
        let f = band(model, past, s, fixed).ok()?;
        let e: Vec<f64> = (0..s.steps).map(|h| x[o + h] - f.mid[h]).collect();
        inside += (0..s.steps).filter(|&h| (f.low[h]..=f.high[h]).contains(&x[o + h])).count();
        out.each.push(mean(&e.iter().map(|v| v.abs()).collect::<Vec<_>>()) / scale);
        errors.extend(e);
    }
    out.mae = mean(&errors.iter().map(|e| e.abs()).collect::<Vec<_>>());
    out.rmse = rms(&errors, 0);
    out.mase = mean(&out.each);
    out.covered = inside as f64 / errors.len() as f64;
    Some(out)
}

#[derive(Deserialize)]
struct Request {
    model: String,
    ahead: usize,
    season: usize,
    scale: String,
    level: f64,
    origins: usize,
    order: Option<Vec<usize>>,
    most_order: usize,
}

/// The numbers of a fit in a line of text.
fn words(about: &Value) -> String {
    let show = |v: &Value| match v {
        Value::Array(a) => a.iter().filter_map(Value::as_f64).map(|v| format!("{}", (v * 1e4).round() / 1e4)).collect::<Vec<_>>().join(" "),
        Value::Number(n) => n.as_f64().map_or(String::new(), |v| if v.abs() >= 1e-3 || v == 0.0 { format!("{}", (v * 1e4).round() / 1e4) } else { format!("{v:.2e}") }),
        other => other.to_string(),
    };
    let Value::Object(m) = about else { return String::new() };
    m.iter().filter(|(_, v)| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty())).map(|(k, v)| format!("{k} {}", show(v))).collect::<Vec<_>>().join(", ")
}

struct Tried {
    key: &'static str,
    name: &'static str,
    model: Model,
    band: Res<Band>,
    score: Option<Score>,
    /// Chance that its gain on "no change" is luck, for the number of models tried.
    sure: f64,
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Request = options(o)?;
    let x = data.levels()?;
    let n = x.len();
    need(n, 40, "a forecast with a trial")?;
    moves(&x, "the series")?;
    let up = x.iter().all(|v| *v > 0.0);
    if o.scale == "log" && !up {
        return Err("logarithms need values above 0".into());
    }
    let s = Setting { season: o.season, steps: o.ahead, log: o.scale == "log" || (o.scale == "auto" && data.priced() && up), level: o.level, most: o.most_order };
    let given = match o.order.as_deref() {
        None => None,
        Some(&[p, d, q]) if p <= ORDER && q <= ORDER && d <= 2 => Some(([p, d, q], d < 2)),
        Some(_) => return Err(format!("the order is three whole numbers p, d, q: p and q up to {ORDER} and d up to 2")),
    };
    let seasonal = |m: Model| matches!(m, Model::SeasonalNaive | Model::WintersAdd | Model::WintersMul);
    // "No change" is always there to be beaten.
    let asked: Vec<(&str, &str, Model)> = MODELS.iter().filter(|m| o.model == "all" || o.model == m.0 || m.2 == Model::Naive).copied().collect();
    let mut notes: Vec<String> = vec![];
    if s.season < 2 && asked.iter().any(|m| seasonal(m.2)) {
        if o.model != "all" {
            return Err("this model needs a season: say after how many bars the pattern repeats".into());
        }
        notes.push("The seasonal models were left out, as no season was given.".into());
    }
    let asked: Vec<(&str, &str, Model)> = asked.into_iter().filter(|m| s.season > 1 || !seasonal(m.2)).collect();
    let least = (n / 2).max(30).max(2 * s.season + 5).min(n);
    let from = origins(n, s.steps, o.origins, least);
    let fits = (from.len() + 1) as f64 * n as f64;
    afford(
        asked
            .iter()
            .map(|m| match m.2 {
                Model::Naive | Model::SeasonalNaive | Model::Drift => fits * 20.0,
                Model::Arima => {
                    // Tries of the likelihood, by the free numbers of a fit,
                    // and what one takes, by the length of the state.
                    let trials = (from.len() + 1) as f64;
                    let (tries, long) = match given {
                        Some(([p, _, q], _)) => (trials * 140.0 * (p + q + 1) as f64, p.max(q + 1) as f64),
                        None => (trials * 105.0 * (s.most + 1) as f64 + 420.0 * ((s.most + 1) as f64).powi(3), s.most as f64 / 2.0 + 1.5),
                    };
                    tries * (17_000.0 + (1.0 + 4.5 * long) * n as f64)
                }
                Model::Ar => fits * 1_000.0,
                Model::WintersMul => fits * 6_000.0,
                _ => fits * 3_500.0,
            })
            .sum(),
    )?;

    // The order for the trial is settled before the first origin, and only the
    // coefficients are fitted anew at each.
    let y: Vec<f64> = if s.log { x.iter().map(|v| v.ln()).collect() } else { x.clone() };
    let settle = |x: &[f64]| given.or_else(|| Arima::choose(x, s.most).ok().map(|f| (f.order, f.constant)));
    let wants = asked.iter().any(|m| m.2 == Model::Arima);
    let early = if wants { from.first().and_then(|o| settle(&y[..*o])) } else { None };
    let whole = if wants { settle(&y) } else { None };

    let naive = if from.len() >= 5 { trial(Model::Naive, &x, &s, &from, None) } else { None };
    // Origins closer together than the steps ahead share some of their errors.
    let gap = from.windows(2).map(|w| w[1] - w[0]).next().unwrap_or(1);
    let shared = s.steps.div_ceil(gap) - 1;
    let mut found: Vec<Tried> = asked
        .into_iter()
        .map(|(key, name, model)| {
            let score = naive.as_ref().filter(|_| model != Model::Arima || early.is_some()).and_then(|_| trial(model, &x, &s, &from, early));
            // Diebold and Mariano (1995): is the gain more than luck?
            let sure = match (&score, &naive) {
                (Some(a), Some(b)) if model != Model::Naive => better_chance(&b.each.iter().zip(&a.each).map(|(b, a)| b - a).collect::<Vec<_>>(), shared),
                _ => 1.0,
            };
            Tried { key, name, model, band: band(model, &x, &s, whole), score, sure }
        })
        .collect();
    // The more models tried, the likelier that one shines by luck.
    let rivals: Vec<usize> = (0..found.len()).filter(|&i| found[i].model != Model::Naive).collect();
    let holm = corrected(&rivals.iter().map(|&i| found[i].sure).collect::<Vec<_>>())[1].clone();
    rivals.iter().zip(holm).for_each(|(&i, p)| found[i].sure = p);

    let error = |t: &Tried| t.score.as_ref().map_or(f64::INFINITY, |s| s.mase);
    let winner = found.iter().filter(|t| t.sure < 0.05 && t.band.is_ok()).min_by(|a, b| error(a).total_cmp(&error(b)));
    // One model asked for is shown, whatever came of it; of many, the winner.
    let shown = winner.or_else(|| found.iter().find(|t| t.key == o.model && t.band.is_ok())).or_else(|| found.iter().find(|t| t.model == Model::Naive));
    let Some((shown, best)) = shown.and_then(|t| t.band.as_ref().ok().map(|b| (t, b))) else { return Err("no forecast could be made of this series".into()) };
    let mut reading = vec![match (&naive, winner) {
        (None, _) => "There are too few rows for a trial, so nothing says whether these forecasts are any good.".to_string(),
        (Some(b), Some(t)) => format!("{} was {:.0}% nearer the truth than \"no change\" over {} trials on the past, more than luck allows.", t.name, 100.0 * (1.0 - error(t) / b.mase), from.len()),
        (Some(_), None) => format!("Nothing clearly beat \"no change\" over {} trials on the past: the best forecast is the last value, and the band matters more than the line.", from.len()),
    }];
    if let Some(s) = shown.score.as_ref().filter(|s| (s.covered - o.level).abs() > 0.1) {
        reading.push(format!("The band of {} held the truth {:.0}% of the time, where it promised {:.0}%.", shown.name, 100.0 * s.covered, 100.0 * o.level));
    }
    if s.log {
        notes.push("Fitted on logarithms: the line is the middle of what is expected, and the band can't fall below 0.".into());
    }
    if let (true, Some((order, _))) = (wants && given.is_none(), early) {
        notes.push(format!("ARIMA was tried on the past with the order {order:?}, chosen from what came before the first trial."));
    }
    let models: Vec<Value> = found
        .iter()
        .map(|t| {
            let mut row = json!({ "model": t.name });
            if let (Some(a), Some(b)) = (&t.score, &naive) {
                (row["mase"], row["mae"], row["rmse"], row["covered"]) = (json!(a.mase), json!(a.mae), json!(a.rmse), json!(a.covered));
                if t.model != Model::Naive {
                    (row["gain"], row["p_corrected"], row["beats_naive"], row["clearly"]) =
                        (json!(1.0 - a.mase / b.mase), json!(t.sure), json!(a.mase < b.mase), json!(t.sure < 0.05));
                }
            }
            match &t.band {
                Ok(b) => (row["at_end"], row["fitted"]) = (json!(b.mid[s.steps - 1]), json!(words(&b.about))),
                Err(e) => row["fitted"] = json!(format!("failed: {e}")),
            }
            row
        })
        .collect();
    // The last stretch as it was, then the forecast.
    let back = (3 * s.steps).clamp(20, n);
    let after = |v: &[f64]| [vec![f64::NAN; back], v.to_vec()].concat();
    let mut out = json!({
        "reading": reading, "recommended": winner.map_or("No change", |t| t.name), "shown": shown.name, "last": x[n - 1],
        "end": { "mid": best.mid[s.steps - 1], "low": best.low[s.steps - 1], "high": best.high[s.steps - 1] },
        "models": models, "trials": from.len(), "notes": notes,
    });
    let (mid, low, high) = (after(&best.mid), after(&best.low), after(&best.high));
    data.chart(&mut out, "outlook", n - back, &[("actual", &[x[n - back..].to_vec(), vec![f64::NAN; s.steps]].concat()), ("forecast", &mid), ("low", &low), ("high", &high)]);
    let paths: Vec<(&str, &[f64])> = found.iter().filter_map(|t| t.band.as_ref().ok().map(|b| (t.key, b.mid.as_slice()))).collect();
    data.chart(&mut out, "paths", n, &paths);
    Ok(out)
}

#[derive(Deserialize)]
struct Decompose {
    season: usize,
    multiply: bool,
}

pub fn decompose_request(data: &Data, o: Value) -> Res<Value> {
    let o: Decompose = options(o)?;
    let x = data.levels()?;
    moves(&x, "the series")?;
    let d = decompose(&x, o.season, o.multiply)?;
    let known: Vec<usize> = (0..x.len()).filter(|i| !d.trend[*i].is_nan()).collect();
    need(known.len(), 5, "a decomposition")?;
    let at = |i: usize| d.season[i % o.season];
    let line = |v: f64| if o.multiply { v.ln() } else { v };
    let rest: Vec<f64> = known.iter().map(|&i| line(d.rest[i])).collect();
    // Wang, Smith and Hyndman (2006): 0 for none, 1 for nothing else.
    let strength = |other: &dyn Fn(usize) -> f64| {
        let both: Vec<f64> = known.iter().zip(&rest).map(|(&i, r)| r + line(other(i))).collect();
        (1.0 - var(&rest) / var(&both)).max(0.0)
    };
    let seasonal = strength(&at);
    // Does the average differ from place to place, more than what is left would
    // make it? What is left has the seasons taken out, so they are put back.
    let mut places: Vec<Vec<f64>> = vec![vec![]; o.season];
    known.iter().zip(&rest).for_each(|(&i, r)| places[i % o.season].push(r + line(at(i))));
    let places: Vec<&[f64]> = places.iter().map(Vec::as_slice).filter(|p| p.len() > 1).collect();
    let p = if places.len() > 1 { super::hypothesis::anova(&places).0.p } else { f64::NAN };
    let mut out = json!({
        "reading": if p < 0.05 { format!("A pattern repeats every {} bars, more than luck allows ({}).", o.season, chance(p)) }
            else { format!("No pattern repeats every {} bars ({}).", o.season, chance(p)) },
        "seasonal": d.season.iter().enumerate().map(|(i, v)| json!({ "place": format!("{}", i + 1), "effect": v })).collect::<Vec<_>>(),
        "seasonal_strength": seasonal, "trend_strength": strength(&|i| d.trend[i]), "seasonal_p": p,
        "notes": ["The trend at a row uses half a season after it: this describes the past and can't be traded on.",
            "The strength of a season is above 0 in pure noise too, the more so with few cycles. The chance takes the rows as independent, so a wandering series can fool it."],
    });
    data.chart(&mut out, "history", 0, &[("actual", &x), ("trend", &d.trend)]);
    data.chart(&mut out, "rest", 0, &[("rest", &d.rest)]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    const AT: Setting = Setting { season: 1, steps: 5, log: false, level: 0.95, most: 2 };

    #[test]
    fn simple_ones_by_hand() {
        let x = [1.0, 3.0, 2.0, 5.0, 4.0, 6.0, 5.0, 8.0, 9.0, 10.0];
        let a = |m, s| ahead(m, &x, s, 4, None, 2).unwrap();
        assert_eq!(a(Model::Naive, 1).mean, [10.0; 4]);
        near(a(Model::Drift, 1).mean[2], 13.0, 1e-12);
        assert_eq!(a(Model::SeasonalNaive, 3).mean, [8.0, 9.0, 10.0, 8.0]);
        // The spread of a walk grows with the root of time.
        let s = a(Model::Naive, 1).sd;
        near(s[3] / s[0], 2.0, 1e-12);
        assert_eq!(a(Model::SeasonalNaive, 3).sd[0], a(Model::SeasonalNaive, 3).sd[2]);
    }

    #[test]
    fn a_line_and_a_season_are_carried_on() {
        let bump = [3.0, -1.0, -4.0, 2.0];
        let add: Vec<f64> = (0..60).map(|i| 20.0 + 0.5 * i as f64 + bump[i % 4]).collect();
        let next: Vec<f64> = (60..66).map(|i| 20.0 + 0.5 * i as f64 + bump[i % 4]).collect();
        let f = ahead(Model::WintersAdd, &add, 4, 6, None, 2).unwrap();
        f.mean.iter().zip(&next).for_each(|(a, b)| near(*a, *b, 1e-6));
        let up = [1.2, 0.9, 0.7, 1.2];
        let mul: Vec<f64> = (0..60).map(|i| (20.0 + 0.5 * i as f64) * up[i % 4]).collect();
        let f = ahead(Model::WintersMul, &mul, 4, 6, None, 2).unwrap();
        (0..6).for_each(|h| near(f.mean[h], (20.0 + 0.5 * (60 + h) as f64) * up[(60 + h) % 4], 0.05));
        let line: Vec<f64> = (0..40).map(|i| 7.0 - 0.3 * i as f64).collect();
        near(ahead(Model::Holt, &line, 1, 3, None, 2).unwrap().mean[2], 7.0 - 0.3 * 42.0, 1e-6);
        let d = decompose(&add, 4, false).unwrap();
        d.season.iter().zip(bump).for_each(|(a, b)| near(*a, b, 1e-9));
        near(d.trend[30], 35.0, 1e-9);
        let d = decompose(&mul, 4, true).unwrap();
        d.season.iter().zip(up).for_each(|(a, b)| near(*a, b, 0.01));
    }

    /// The Nile as a level that wanders: Durbin and Koopman ("Time series
    /// analysis by state space methods", 2001) find variances of 15099 and
    /// 1469.1 and a log-likelihood of -632.54. That model is an ARIMA(0,1,1)
    /// with θ = (√(q² + 4q) − 2 − q)/2 for q = 1469.1/15099.
    #[test]
    fn the_nile() {
        let f = Arima::fit(&NILE, [0, 1, 1], false).unwrap();
        let q: f64 = 1469.1 / 15099.0;
        near(f.theta[0], ((q * q + 4.0 * q).sqrt() - 2.0 - q) / 2.0, 2e-4);
        near(f.loglik, -632.54, 0.01);
    }

    #[test]
    fn likelihood_against_its_definition() {
        // The density of a normal vector with the covariances of the process.
        let x = normals(1, 12);
        let (phi, theta) = ([0.5, -0.3], [0.4]);
        let felt = psi(&phi, &theta, 400);
        let r = |k: usize| (0..400 - k).map(|j| felt[j] * felt[j + k]).sum::<f64>();
        let v = Mat::new(12, 12, |i, j| r(i.abs_diff(j)));
        let l = v.cholesky().unwrap();
        let half = l.solve(&x).unwrap();
        let logs: f64 = (0..12).map(|i| 2.0 * l[(i, i)].ln()).sum();
        let f = arma_filter(&x, &phi, &theta, true);
        near(f.squares, dot(&half, &half), 1e-9);
        near(f.logs, logs, 1e-9);
    }

    #[test]
    fn an_arma_is_recovered() {
        let e = normals(2, 3_101);
        let mut x = vec![0.0; 3_101];
        (1..3_101).for_each(|t| x[t] = 0.7 * x[t - 1] + e[t] + 0.4 * e[t - 1]);
        let x: Vec<f64> = x[101..].iter().map(|v| v + 5.0).collect();
        let f = Arima::fit(&x, [1, 0, 1], true).unwrap();
        near(f.phi[0], 0.7, 0.05);
        near(f.theta[0], 0.4, 0.05);
        near(f.mean, 5.0, 0.3);
        near(f.sigma2, 1.0, 0.06);
        // Far ahead lies the mean, and the spread of the process itself.
        let a = f.ahead(&x, 80);
        near(a.mean[79], f.mean, 1e-6);
        let whole = (1.0 + (f.phi[0] + f.theta[0]).powi(2) / (1.0 - f.phi[0] * f.phi[0])) * f.sigma2;
        near(a.sd[79], whole.sqrt(), 1e-6);
        // An AR by least squares and by likelihood nearly agree.
        let y = ar1(3, 600, 0.6);
        let (a, b) = (autoregression(&y, 1).unwrap(), Arima::fit(&y, [1, 0, 0], true).unwrap());
        near(a.about["phi"][0].as_f64().unwrap(), b.phi[0], 0.05);
    }

    #[test]
    fn the_order_is_found() {
        let walk = Arima::choose(&summed(&normals(4, 300)), 1).unwrap();
        assert_eq!(walk.order[1], 1);
        let ar = Arima::choose(&ar1(5, 400, 0.7), 2).unwrap();
        assert!(ar.order[1] == 0 && ar.order[0] >= 1, "{:?}", ar.order);
    }

    #[test]
    fn theta_is_smoothing_with_half_the_slope() {
        // On a straight line the smoothing learns to follow at once, and half
        // the slope is added each step after the first.
        let x: Vec<f64> = (0..50).map(|i| 3.0 + 2.0 * i as f64).collect();
        let f = theta(&x, 1, 3).unwrap();
        near(f.mean[2] - f.mean[1], 1.0, 1e-9);
        near(f.mean[0], 102.0, 0.1);
    }

    #[test]
    fn bands_hold_what_they_promise() {
        // Walks: 95% bands of the naive forecast should hold about 95%.
        let x = summed(&normals(6, 1_500));
        let from = origins(x.len(), 5, 150, 700);
        let s = trial(Model::Naive, &x, &AT, &from, None).unwrap();
        near(s.covered, 0.95, 0.04);
        near(s.mase, mean(&[1.0, 2f64.sqrt(), 3f64.sqrt(), 2.0, 5f64.sqrt()]), 0.2);
    }

    #[test]
    fn trials_start_in_the_past_and_end_at_the_last_row() {
        assert_eq!(origins(100, 10, 4, 50), [60, 70, 80, 90]);
        assert_eq!(origins(100, 10, 6, 50), [50, 58, 66, 74, 82, 90]);
        assert_eq!(origins(62, 10, 9, 50), [50, 51, 52]);
        assert!(origins(55, 10, 9, 50).is_empty());
    }

    #[test]
    fn forecasts_know_only_the_past() {
        // Every trial forecast is made from a slice that ends at its origin;
        // here the rest is changed and each score up to there must stay.
        let x: Vec<f64> = summed(&normals(7, 160)).iter().map(|v| 100.0 + v).collect();
        let mut other = x.clone();
        other[130..].iter_mut().for_each(|v| *v = 500.0 - *v);
        let s = Setting { season: 5, steps: 4, log: true, level: 0.9, most: 1 };
        for (name, _, model) in MODELS {
            let fixed = (model == Model::Arima).then_some(([1, 1, 1], false));
            let a = trial(model, &x, &s, &[110, 120, 126], fixed).unwrap();
            let b = trial(model, &other, &s, &[110, 120, 126], fixed).unwrap();
            assert_eq!(a.each, b.each, "{name}");
            let c = trial(model, &other, &s, &[110, 120, 128], fixed).unwrap();
            assert_ne!(a.each, c.each, "{name}");
        }
    }

    #[test]
    fn a_walk_is_not_beaten_and_a_season_is() {
        let ask = |x: Vec<f64>, season: usize, model: &str| {
            let data = Data { values: x, ..Data::default() };
            request(&data, json!({ "model": model, "ahead": 4, "season": season, "scale": "auto", "level": 0.95, "origins": 15, "order": null, "most_order": 1 })).unwrap()
        };
        let walk = ask(summed(&normals(8, 200)), 1, "all");
        assert_eq!(walk["recommended"], "No change", "{}", walk["reading"]);
        assert_eq!(walk["models"].as_array().unwrap().len(), 8);
        let e = normals(9, 200);
        let waves = ask((0..200).map(|i| 10.0 * (i as f64 * PI / 4.0).sin() + e[i]).collect(), 8, "holt_winters_additive");
        assert_eq!(waves["recommended"], "Holt-Winters, seasons added");
        assert!(waves["models"][1]["gain"].as_f64().unwrap() > 0.5);
        // The chart: what was, then what is expected, from one row after the last.
        assert_eq!((waves["paths_from"].clone(), waves["outlook_from"].clone()), (json!(200), json!(180)));
        assert!(waves["outlook"]["actual"][19].is_number() && waves["outlook"]["actual"][20].is_null());
        assert!(waves["outlook"]["forecast"][19].is_null() && waves["outlook"]["forecast"][20].is_number());
    }
}
