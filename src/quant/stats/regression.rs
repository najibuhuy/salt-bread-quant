//! Regressions: least squares with three kinds of errors, rolling, ridge,
//! lasso and elastic net, quantile, logistic.

use super::super::math::*;
use super::data::{usable, Data};
use super::hypothesis::{breusch_pagan, durbin_watson, jarque_bera, ljung_box, options};
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};

/// A least-squares fit. The first column of its rows must be the constant.
#[derive(Debug, Clone)]
pub struct Ols {
    pub n: usize,
    pub k: usize,
    pub b: Vec<f64>,
    pub se: Vec<f64>,
    pub inv: Mat,
    pub resid: Vec<f64>,
    pub rss: f64,
    pub r2: f64,
    pub adjusted_r2: f64,
    pub sigma: f64,
    pub f: f64,
    pub loglik: f64,
    /// Both count the coefficients, not the spread of the errors.
    pub aic: f64,
    pub bic: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Errors {
    Classic,
    /// White (1980), with n/(n−k) for small samples.
    White,
    /// Newey and West (1987), with the same correction.
    NeweyWest(usize),
}

pub fn ols(x: &Mat, y: &[f64]) -> Res<Ols> {
    let (n, k) = (x.rows, x.cols);
    if n <= k {
        return Err(format!("{n} rows are too few for {k} coefficients"));
    }
    let (b, inv) = least_squares(x, y).ok_or("one of the explaining series is constant or made of the others")?;
    let fitted = x.apply(&b);
    let resid: Vec<f64> = y.iter().zip(&fitted).map(|(a, f)| a - f).collect();
    let rss = dot(&resid, &resid);
    let tss = autocov(y, 0) * n as f64;
    let (nf, kf) = (n as f64, k as f64);
    let s2 = rss / (nf - kf);
    let loglik = -nf / 2.0 * ((2.0 * std::f64::consts::PI * rss / nf).ln() + 1.0);
    let r2 = 1.0 - rss / tss;
    Ok(Ols {
        n, k, rss, r2, loglik,
        se: (0..k).map(|i| (s2 * inv[(i, i)]).sqrt()).collect(),
        adjusted_r2: 1.0 - (1.0 - r2) * (nf - 1.0) / (nf - kf),
        sigma: s2.sqrt(),
        f: (tss - rss) / (kf - 1.0) / s2,
        aic: 2.0 * kf - 2.0 * loglik,
        bic: kf * nf.ln() - 2.0 * loglik,
        b, inv, resid,
    })
}

impl Ols {
    pub fn covariance(&self, x: &Mat, errors: Errors) -> Mat {
        let (n, k) = (self.n as f64, self.k);
        let lags = match errors {
            Errors::Classic => return Mat::new(k, k, |i, j| self.inv[(i, j)] * self.sigma.powi(2)),
            Errors::White => 0,
            Errors::NeweyWest(lags) => lags.min(self.n - 1),
        };
        let u: Vec<Vec<f64>> = (0..self.n).map(|t| x.row(t).iter().map(|v| v * self.resid[t]).collect()).collect();
        let mut meat = Mat::zeros(k, k);
        for lag in 0..=lags {
            let w = if lag == 0 { 0.5 } else { 1.0 - lag as f64 / (lags as f64 + 1.0) };
            for t in lag..self.n {
                for i in 0..k {
                    for j in 0..k {
                        meat[(i, j)] += w * (u[t][i] * u[t - lag][j] + u[t - lag][i] * u[t][j]);
                    }
                }
            }
        }
        let v = self.inv.mul(&meat).mul(&self.inv);
        Mat::new(k, k, |i, j| v[(i, j)] * n / (n - k as f64))
    }
}

/// The rows of a regression: a constant, then the series.
pub fn with_constant(x: &[Vec<f64>]) -> Mat {
    Mat::new(x.first().map_or(0, Vec::len), x.len() + 1, |i, j| if j == 0 { 1.0 } else { x[j - 1][i] })
}

// ---- shrunken --------------------------------------------------------------

/// A linear rule: a constant and a weight for each series.
#[derive(Debug, Clone, PartialEq)]
pub struct Linear {
    pub constant: f64,
    pub weights: Vec<f64>,
}

impl Linear {
    pub fn at(&self, row: impl Iterator<Item = f64>) -> f64 {
        self.constant + self.weights.iter().zip(row).map(|(w, v)| w * v).sum::<f64>()
    }
}

/// Elastic net by coordinate descent (Friedman, Hastie and Tibshirani, 2010):
/// least of RSS/2n + λ(α|b| + (1−α)b²/2) on series brought to one spread, for
/// each λ in turn, from the largest. α of 1 is the lasso, of 0 ridge.
pub fn elastic_net(x: &[Vec<f64>], y: &[f64], alpha: f64, lambdas: &[f64]) -> Vec<Linear> {
    let n = y.len() as f64;
    let my = mean(y);
    let (m, s): (Vec<f64>, Vec<f64>) = x.iter().map(|c| (mean(c), autocov(c, 0).sqrt())).unzip();
    let z: Vec<Vec<f64>> = x
        .iter()
        .enumerate()
        .map(|(j, c)| c.iter().map(|v| if s[j] > 0.0 { (v - m[j]) / s[j] } else { 0.0 }).collect())
        .collect();
    let mut b = vec![0.0; x.len()];
    let mut left: Vec<f64> = y.iter().map(|v| v - my).collect();
    let size = autocov(y, 0).sqrt();
    lambdas
        .iter()
        .map(|&lambda| {
            for _ in 0..1_000 {
                let mut moved = 0.0_f64;
                for j in 0..x.len() {
                    if s[j] == 0.0 {
                        continue;
                    }
                    let pull = dot(&z[j], &left) / n + b[j];
                    let cut = (pull.abs() - lambda * alpha).max(0.0) * pull.signum() / (1.0 + lambda * (1.0 - alpha));
                    let d = cut - b[j];
                    if d != 0.0 {
                        left.iter_mut().zip(&z[j]).for_each(|(e, v)| *e -= d * v);
                        b[j] = cut;
                        moved = moved.max(d.abs());
                    }
                }
                if moved <= 1e-9 * size {
                    break;
                }
            }
            let weights: Vec<f64> = (0..x.len()).map(|j| if s[j] > 0.0 { b[j] / s[j] } else { 0.0 }).collect();
            Linear { constant: my - dot(&weights, &m), weights }
        })
        .collect()
}

/// The smallest λ that leaves nothing, and forty steps down to a thousandth.
pub fn lambda_path(x: &[Vec<f64>], y: &[f64], alpha: f64) -> Vec<f64> {
    let top = x
        .iter()
        .map(|c| corr(c, y).abs() * autocov(y, 0).sqrt())
        .filter(|v| v.is_finite())
        .fold(1e-12, f64::max)
        / alpha.max(0.01);
    (0..40).map(|i| top * 0.001_f64.powf(i as f64 / 39.0)).collect()
}

/// λ by going forward in time: fitted on the past, judged on the five blocks
/// that follow, one by one.
pub fn choose_lambda(x: &[Vec<f64>], y: &[f64], alpha: f64, path: &[f64]) -> f64 {
    let n = y.len();
    let mut lost = vec![0.0; path.len()];
    for k in 1..=5 {
        let (from, to) = (n * k / 6, n * (k + 1) / 6);
        let past: Vec<Vec<f64>> = x.iter().map(|c| c[..from].to_vec()).collect();
        for (fit, sum) in elastic_net(&past, &y[..from], alpha, path).iter().zip(&mut lost) {
            *sum += (from..to).map(|i| (y[i] - fit.at(x.iter().map(|c| c[i]))).powi(2)).sum::<f64>();
        }
    }
    (0..path.len()).min_by(|&a, &b| lost[a].total_cmp(&lost[b])).map_or(0.0, |i| path[i])
}

// ---- quantile --------------------------------------------------------------

pub fn check_loss(e: &[f64], tau: f64) -> f64 {
    e.iter().map(|r| r * (tau - f64::from(*r < 0.0))).sum()
}

/// Quantile regression (Koenker and Bassett, 1978). The best plane passes
/// through as many points as it has coefficients, so it goes from one such
/// plane to the next while that lowers the loss: Barrodale and Roberts' walk.
pub fn quantile_fit(x: &Mat, y: &[f64], tau: f64) -> Res<Vec<f64>> {
    let (n, k) = (x.rows, x.cols);
    let start = ols(x, y)?;
    // A shift too small to see keeps two points off one plane, where the walk
    // could go in circles.
    let mut rng = Rng::new(1);
    let size = start.sigma.max(1e-9 * mean(y).abs()).max(1e-300);
    let y: Vec<f64> = y.iter().map(|v| v + 1e-9 * size * rng.normal()).collect();
    let mid = quantile(&start.resid, tau);
    let mut near: Vec<usize> = (0..n).collect();
    near.sort_by(|&a, &b| (start.resid[a] - mid).abs().total_cmp(&(start.resid[b] - mid).abs()));
    // The nearest points that span the space.
    let (mut on, mut q): (Vec<usize>, Vec<Vec<f64>>) = (vec![], vec![]);
    for i in near {
        let mut v = x.row(i).to_vec();
        let before = dot(&v, &v).sqrt();
        for _ in 0..2 {
            for u in &q {
                let d = dot(u, &v);
                v.iter_mut().zip(u).for_each(|(a, b)| *a -= d * b);
            }
        }
        let left = dot(&v, &v).sqrt();
        if left > before * 1e-6 {
            v.iter_mut().for_each(|a| *a /= left);
            q.push(v);
            on.push(i);
            if on.len() == k {
                break;
            }
        }
    }
    let stuck = || "the quantile fit found no plane through the points".to_string();
    if on.len() < k {
        return Err(stuck());
    }
    let mut b = vec![];
    for _ in 0..2_000 {
        let inv = Mat::new(k, k, |i, j| x[(on[i], j)]).inverse().ok_or_else(stuck)?;
        b = inv.apply(&on.iter().map(|&i| y[i]).collect::<Vec<_>>());
        let mut e: Vec<f64> = (0..n).map(|i| y[i] - dot(x.row(i), &b)).collect();
        on.iter().for_each(|&i| e[i] = 0.0);
        let mut pull = vec![0.0; k];
        for i in (0..n).filter(|&i| e[i] != 0.0) {
            let w = if e[i] > 0.0 { tau } else { tau - 1.0 };
            pull.iter_mut().zip(x.row(i)).for_each(|(p, v)| *p += w * v);
        }
        // Letting go of point j, one way or the other: how fast the loss falls.
        let ways = (0..k).flat_map(|j| {
            let g: f64 = (0..k).map(|i| inv[(i, j)] * pull[i]).sum();
            [(1.0 - tau - g, j, 1.0), (tau + g, j, -1.0)]
        });
        let Some((slope, j, way)) = ways.min_by(|a, b| a.0.total_cmp(&b.0)) else { break };
        if !(slope < -1e-9) {
            break;
        }
        let along: Vec<f64> = (0..k).map(|i| way * inv[(i, j)]).collect();
        let mut stops: Vec<(f64, f64, usize)> = (0..n)
            .filter(|&i| e[i] != 0.0)
            .filter_map(|i| {
                let z = dot(x.row(i), &along);
                (z * e[i] > 0.0).then(|| (e[i] / z, z.abs(), i))
            })
            .collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut slope = slope;
        let next = stops.iter().find(|s| { slope += s.1; slope >= 0.0 });
        match next {
            Some(s) => on[j] = s.2,
            None => break,
        }
    }
    Ok(b)
}

/// Errors of a quantile fit: Powell's (1991) kernel sandwich with the width of
/// Hall and Sheather (1988).
fn quantile_errors(x: &Mat, e: &[f64], tau: f64) -> Option<Mat> {
    let z = inv_cdf(tau);
    let h = (x.rows as f64).powf(-1.0 / 3.0) * inv_cdf(0.975).powf(2.0 / 3.0)
        * (1.5 * pdf(z).powi(2) / (2.0 * z * z + 1.0)).cbrt();
    let h = h.min(tau / 2.0).min((1.0 - tau) / 2.0);
    let spread = stdev(e).min((quantile(e, 0.75) - quantile(e, 0.25)) / 1.34);
    let wide = spread * (inv_cdf(tau + h) - inv_cdf(tau - h));
    let w: Vec<f64> = e.iter().map(|r| pdf(r / wide) / wide).collect();
    let sum = |w: &dyn Fn(usize) -> f64| Mat::new(x.cols, x.cols, |a, b| (0..x.rows).map(|i| w(i) * x[(i, a)] * x[(i, b)]).sum());
    let dense = sum(&|i| w[i]).inverse()?;
    Some(dense.mul(&sum(&|_| tau * (1.0 - tau))).mul(&dense))
}

// ---- logistic --------------------------------------------------------------

pub struct Logit {
    pub b: Vec<f64>,
    pub cov: Mat,
    pub loglik: f64,
    pub settled: bool,
}

/// Logistic regression by Newton's steps. `ridge` holds the weights, not the
/// constant, back: without it a perfect split sends them to infinity.
pub fn logistic(x: &Mat, y: &[f64], ridge: f64) -> Res<Logit> {
    let (n, k) = (x.rows, x.cols);
    let score = |b: &[f64]| -> f64 {
        let fit: f64 = (0..n)
            .map(|i| {
                let z = dot(x.row(i), b);
                // ln(1 + e^z) without overflow
                y[i] * z - (z.max(0.0) + (-z.abs()).exp().ln_1p())
            })
            .sum();
        fit - 0.5 * ridge * b[1..].iter().map(|v| v * v).sum::<f64>()
    };
    let mut b = vec![0.0; k];
    let mut now = score(&b);
    let mut settled = false;
    let mut cov = Mat::zeros(k, k);
    for _ in 0..50 {
        let mut g: Vec<f64> = (0..k).map(|j| if j == 0 { 0.0 } else { -ridge * b[j] }).collect();
        let mut h = Mat::new(k, k, |i, j| if i == j && i > 0 { ridge } else { 0.0 });
        for i in 0..n {
            let row = x.row(i);
            let p = sigmoid(dot(row, &b));
            for a in 0..k {
                g[a] += (y[i] - p) * row[a];
                (0..=a).for_each(|c| h[(a, c)] += p * (1.0 - p) * row[a] * row[c]);
            }
        }
        (0..k).for_each(|a| (a + 1..k).for_each(|c| h[(a, c)] = h[(c, a)]));
        cov = h.inverse().ok_or("the explaining series are made of one another, or split the outcomes perfectly")?;
        let step = cov.apply(&g);
        let mut part = 1.0;
        let (next, value) = loop {
            let next: Vec<f64> = b.iter().zip(&step).map(|(b, s)| b + part * s).collect();
            let value = score(&next);
            if value >= now || part < 1e-6 {
                break (next, value);
            }
            part /= 2.0;
        };
        let gained = value - now;
        (b, now) = (next, value.max(now));
        if gained.abs() < 1e-10 * (1.0 + now.abs()) {
            settled = true;
            break;
        }
    }
    let settled = settled && now < -1e-6;
    Ok(Logit { b, cov, loglik: now, settled })
}

// ---- request ---------------------------------------------------------------

#[derive(Deserialize)]
struct Named {
    name: String,
    values: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct Request {
    y: Option<Vec<Option<f64>>>,
    x: Option<Vec<Named>>,
    method: String,
    errors: String,
    lags: Option<usize>,
    tau: f64,
    lambda: Option<f64>,
    l1_ratio: f64,
    window: usize,
}

/// The most explaining series.
pub const WIDE: usize = 20;

/// y, its explaining series, their names, and the row each value is of; rows
/// with a gap are left out.
type Gathered = (Vec<f64>, Vec<Vec<f64>>, Vec<String>, Vec<usize>);

fn gather(data: &Data, y: Option<Vec<Option<f64>>>, x: Option<Vec<Named>>) -> Res<Gathered> {
    match (y, x) {
        (Some(y), Some(x)) => {
            if x.is_empty() || x.len() > WIDE {
                return Err(format!("give between 1 and {WIDE} explaining series"));
            }
            if let Some(bad) = x.iter().find(|s| s.values.len() != y.len()) {
                return Err(format!("what is to be explained has {} values and '{}' has {}", y.len(), bad.name, bad.values.len()));
            }
            let fine = |v: &Option<f64>| usable(*v).is_some();
            let rows: Vec<usize> = (0..y.len()).filter(|&i| fine(&y[i]) && x.iter().all(|s| fine(&s.values[i]))).collect();
            let pick = |v: &[Option<f64>]| rows.iter().filter_map(|&i| usable(v[i])).collect::<Vec<_>>();
            Ok((pick(&y), x.iter().map(|s| pick(&s.values)).collect(), x.into_iter().map(|s| s.name).collect(), rows))
        }
        (None, None) => {
            let a = data.need_assets(2).map_err(|e| format!("{e}; or give numbers of your own"))?;
            if a.len() > WIDE + 1 {
                return Err(format!("at most {} markets", WIDE + 1));
            }
            let mut r: Vec<Vec<f64>> = a.iter().map(|a| super::data::log_returns(&a.closes)).collect();
            let y = r.remove(0);
            let rows = (1..=y.len()).map(|i| data.row(i)).collect();
            Ok((y, r, a[1..].iter().map(|a| a.id.clone()).collect(), rows))
        }
        _ => Err("what is to be explained and the explaining series go together".into()),
    }
}

/// A row of the table of coefficients.
fn coefficient(name: &str, b: f64, se: f64, df: Option<f64>) -> Value {
    let t = b / se;
    let (p, wide) = match df {
        Some(df) => (t_beyond(t, df), t_within(0.95, df)),
        None => (2.0 * cdf(-t.abs()), inv_cdf(0.975)),
    };
    json!({ "name": name, "coef": b, "se": se, "t": t, "p": p, "low": b - wide * se, "high": b + wide * se })
}

fn percent(v: f64) -> String {
    format!("{:.1}%", 100.0 * v)
}

/// Which of the series count, in a sentence.
fn counting(rows: &[Value]) -> String {
    let sure: Vec<&str> = rows[1..].iter().filter(|r| r["p"].as_f64().is_some_and(|p| p < 0.05)).filter_map(|r| r["name"].as_str()).collect();
    if sure.is_empty() { "None of them has an effect that luck couldn't give.".into() } else { format!("Effects that luck would seldom give: {}.", sure.join(", ")) }
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Request = options(o)?;
    let own = o.y.is_some();
    let (y, x, names, at) = gather(data, o.y, o.x)?;
    let k = x.len() + 1;
    need(y.len(), 3 * k + 5, "this regression")?;
    moves(&y, "what is to be explained")?;
    x.iter().zip(&names).try_for_each(|(s, n)| moves(s, &format!("'{n}'")))?;
    let rows = with_constant(&x);
    let names: Vec<String> = ["Constant".to_string()].into_iter().chain(names).collect();
    let mut out = match o.method.as_str() {
        "ols" => {
            let errors = match o.errors.as_str() {
                "white" => Errors::White,
                "newey_west" => Errors::NeweyWest(o.lags.unwrap_or(nw_lags(y.len()))),
                _ => Errors::Classic,
            };
            least(&rows, &y, &names, errors)?
        }
        "quantile" => {
            let b = quantile_fit(&rows, &y, o.tau)?;
            let e: Vec<f64> = (0..y.len()).map(|i| y[i] - dot(rows.row(i), &b)).collect();
            let v = quantile_errors(&rows, &e, o.tau);
            let flat = quantile(&y, o.tau);
            let without = check_loss(&y.iter().map(|v| v - flat).collect::<Vec<_>>(), o.tau);
            let each: Vec<Value> = (0..k)
                .map(|i| coefficient(&names[i], b[i], v.as_ref().map_or(f64::NAN, |v| v[(i, i)].sqrt()), Some((y.len() - k) as f64)))
                .collect();
            // Koenker and Machado (1999): the share of the loss explained.
            let r1 = 1.0 - check_loss(&e, o.tau) / without;
            json!({
                "reading": [format!("The line below which {} of the values lie. The series explain {} of the loss around it.", percent(o.tau), percent(r1)), counting(&each)],
                "coefficients": each, "pseudo_r2": r1,
            })
        }
        "logistic" => {
            // Numbers other than 0 and 1 are read as rose or didn't.
            let hit: Vec<f64> = if y.iter().all(|v| *v == 0.0 || *v == 1.0) { y.clone() } else { y.iter().map(|v| f64::from(*v > 0.0)).collect() };
            moves(&hit, "the outcome")?;
            let fit = logistic(&rows, &hit, 0.0)?;
            let p = mean(&hit);
            let none = y.len() as f64 * (p * p.ln() + (1.0 - p) * (1.0 - p).ln());
            let each: Vec<Value> = (0..k)
                .map(|i| {
                    let mut row = coefficient(&names[i], fit.b[i], fit.cov[(i, i)].sqrt(), None);
                    row["odds_ratio"] = json!(fit.b[i].exp());
                    row
                })
                .collect();
            let ratio = 2.0 * (fit.loglik - none);
            let sure = chi2_above(ratio, k as f64 - 1.0);
            let mut reading = vec![
                if sure < 0.05 { format!("Together the series tell the outcomes apart better than luck would ({}).", chance(sure)) }
                    else { format!("The series don't tell the outcomes apart ({}).", chance(sure)) },
                counting(&each),
            ];
            if !fit.settled {
                reading.insert(0, "The series split the outcomes perfectly, so the coefficients have no finite value.".into());
            }
            json!({
                "reading": reading, "coefficients": each, "loglik": fit.loglik, "pseudo_r2": 1.0 - fit.loglik / none,
                "whole": { "stat": ratio, "p": sure }, "share_of_ones": p,
            })
        }
        kind => {
            let alpha = match kind { "ridge" => 0.0, "lasso" => 1.0, _ => o.l1_ratio };
            need(y.len(), 30, "a shrunken regression")?;
            let path = lambda_path(&x, &y, alpha);
            afford((y.len() * k) as f64 * 40.0 * 6.0 * 60.0 * 1.5)?;
            let lambda = o.lambda.unwrap_or_else(|| choose_lambda(&x, &y, alpha, &path));
            // Down the path to λ: each fit starts from the one before.
            let way: Vec<f64> = path.into_iter().filter(|l| *l > lambda).chain([lambda]).collect();
            let fit = elastic_net(&x, &y, alpha, &way).pop().ok_or("no fit")?;
            let e: Vec<f64> = (0..y.len()).map(|i| y[i] - fit.at(x.iter().map(|c| c[i]))).collect();
            let r2 = 1.0 - dot(&e, &e) / (autocov(&y, 0) * y.len() as f64);
            let b: Vec<f64> = [fit.constant].into_iter().chain(fit.weights).collect();
            let kept = b[1..].iter().filter(|v| **v != 0.0).count();
            json!({
                "reading": format!("{kept} of {} series kept, explaining {} of the movement in this sample.", k - 1, percent(r2)),
                "coefficients": names.iter().zip(&b).map(|(n, b)| json!({ "name": n, "coef": b })).collect::<Vec<_>>(),
                "lambda": lambda, "r2": r2, "kept": kept,
                "notes": [if o.lambda.is_some() { "Shrunken coefficients have no honest error of their own, so none is given." }
                    else { "The strength was chosen by fitting on the past and judging on what followed, five times. Shrunken coefficients have no honest error of their own, so none is given." }],
            })
        }
    };
    out["n"] = json!(y.len());
    if o.window > 0 {
        let r = rolling(&rows, &y, o.window)?;
        // From the row sent that the first window ends with; gaps stay gaps.
        let from = at[o.window - 1];
        let place = |x: &[f64]| {
            let mut all = vec![f64::NAN; at[at.len() - 1] + 1 - from];
            at[o.window - 1..].iter().zip(x).for_each(|(i, v)| all[i - from] = *v);
            series(&all)
        };
        let mut held = json!({ "r2": place(&r.r2) });
        (1..k.min(6)).for_each(|j| held[format!("b{j}")] = place(&r.b[j]));
        out[if own { "rolling_own" } else { "rolling" }] = held;
        out["rolling_from"] = json!(from);
    }
    Ok(out)
}

fn least(rows: &Mat, y: &[f64], names: &[String], errors: Errors) -> Res<Value> {
    let fit = ols(rows, y)?;
    let v = fit.covariance(rows, errors);
    let (a, b) = (fit.k as f64 - 1.0, (fit.n - fit.k) as f64);
    // With errors other than the classic ones F is Wald's.
    let f = if errors == Errors::Classic {
        fit.f
    } else {
        let part = Mat::new(fit.k - 1, fit.k - 1, |i, j| v[(i + 1, j + 1)]);
        part.solve(&fit.b[1..]).map_or(f64::NAN, |s| dot(&s, &fit.b[1..]) / a)
    };
    let c = Mat::new(fit.k - 1, fit.k - 1, |i, j| corr(&rows.col(i + 1), &rows.col(j + 1)));
    let vif = c.inverse();
    let each: Vec<Value> = (0..fit.k)
        .map(|i| {
            let mut row = coefficient(&names[i], fit.b[i], v[(i, i)].sqrt(), Some(b));
            if let Some(w) = vif.as_ref().filter(|_| i > 0 && fit.k > 2) {
                row["inflation"] = json!(w[(i - 1, i - 1)]);
            }
            row
        })
        .collect();
    let lags = nw_lags(fit.n).max(1);
    let (lb, bp) = (ljung_box(&fit.resid, lags, 0), breusch_pagan(rows, &fit.resid).ok());
    let mut notes = vec![format!("Errors: {}.", match errors {
        Errors::Classic => "classic, right only when what is left over is even and has no memory".to_string(),
        Errors::White => "White's, right also when the size of what is left over changes".into(),
        Errors::NeweyWest(l) => format!("Newey and West's over {l} lags, right also when what is left over remembers"),
    })];
    if errors == Errors::Classic && (lb.p < 0.05 || bp.is_some_and(|t| t.p < 0.05)) {
        notes.push("What is left over isn't even, or remembers: Newey-West errors would be safer here.".into());
    }
    let mut tests = vec![json!({ "test": "Do the errors remember? (Ljung-Box)", "stat": lb.stat, "p": lb.p })];
    tests.extend(bp.map(|t| json!({ "test": "Does their size change with the series? (Breusch-Pagan)", "stat": t.stat, "p": t.p })));
    let jb = jarque_bera(&fit.resid);
    tests.push(json!({ "test": "Are they spread like a bell curve? (Jarque-Bera)", "stat": jb.stat, "p": jb.p }));
    Ok(json!({
        "reading": [format!("The series explain {} of the movement.", percent(fit.r2)), counting(&each)],
        "coefficients": each, "r2": fit.r2, "adjusted_r2": fit.adjusted_r2, "sigma": fit.sigma,
        "whole": { "stat": f, "p": f_above(f, a, b) },
        "loglik": fit.loglik, "aic": fit.aic, "bic": fit.bic,
        "residual_tests": tests, "durbin_watson": durbin_watson(&fit.resid), "notes": notes,
    }))
}

pub struct Rolled {
    /// By coefficient, one value for each window.
    pub b: Vec<Vec<f64>>,
    pub r2: Vec<f64>,
}

/// Least squares over the last `window` rows, at every row that has them.
pub fn rolling(rows: &Mat, y: &[f64], window: usize) -> Res<Rolled> {
    let (n, k) = (rows.rows, rows.cols);
    if window < k + 2 || window > n {
        return Err(format!("the window must be between {} and the {n} rows there are", k + 2));
    }
    afford(((n - window + 1) * window * k * (k + 2)) as f64 * 5.0)?;
    let mut out = Rolled { b: vec![vec![]; k], r2: vec![] };
    for end in window..=n {
        let part = Mat::new(window, k, |i, j| rows[(end - window + i, j)]);
        // A window in which a series stood still has no answer; the rest do.
        let fit = ols(&part, &y[end - window..end]).ok();
        (0..k).for_each(|j| out.b[j].push(fit.as_ref().map_or(f64::NAN, |f| f.b[j])));
        out.r2.push(fit.map_or(f64::NAN, |f| f.r2));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    /// Longley (1967) with the results NIST certifies for it, to six digits:
    /// the usual trial of a least-squares routine, its columns nearly dependent.
    #[test]
    fn longley() {
        let y = [
            60323., 61122., 60171., 61187., 63221., 63639., 64989., 63761., 66019., 67857., 68169., 66513., 68655.,
            69564., 69331., 70551.,
        ];
        let x: [[f64; 16]; 6] = [
            [83.0, 88.5, 88.2, 89.5, 96.2, 98.1, 99.0, 100.0, 101.2, 104.6, 108.4, 110.8, 112.6, 114.2, 115.7, 116.9],
            [
                234289., 259426., 258054., 284599., 328975., 346999., 365385., 363112., 397469., 419180., 442769.,
                444546., 482704., 502601., 518173., 554894.,
            ],
            [2356., 2325., 3682., 3351., 2099., 1932., 1870., 3578., 2904., 2822., 2936., 4681., 3813., 3931., 4806., 4007.],
            [1590., 1456., 1616., 1650., 3099., 3594., 3547., 3350., 3048., 2857., 2798., 2637., 2552., 2514., 2572., 2827.],
            [
                107608., 108632., 109773., 110929., 112075., 113270., 115094., 116219., 117388., 118734., 120445.,
                121950., 123366., 125368., 127852., 130081.,
            ],
            std::array::from_fn(|i| 1947.0 + i as f64),
        ];
        let rows = with_constant(&x.iter().map(|c| c.to_vec()).collect::<Vec<_>>());
        let f = ols(&rows, &y).unwrap();
        let b = [-3482258.63459582, 15.0618722713733, -0.0358191792925910, -2.02022980381683, -1.03322686717359, -0.0511041056535807, 1829.15146461355];
        let se = [890420.383607373, 84.9149257747669, 0.0334910077722432, 0.488399681651699, 0.214274163161675, 0.226073200069370, 455.478499142212];
        for i in 0..7 {
            near(f.b[i] / b[i], 1.0, 1e-6);
            near(f.se[i] / se[i], 1.0, 1e-6);
        }
        near(f.sigma, 304.854073561965, 1e-5);
        near(f.r2, 0.995479004577296, 1e-9);
        near(f.f, 330.285339234588, 1e-4);
    }

    #[test]
    fn anscombe() {
        // Anscombe (1973), first set: y = 3.00 + 0.500x, r² 0.667, F 17.99.
        let x = vec![10., 8., 13., 9., 11., 14., 6., 4., 12., 7., 5.];
        let y = [8.04, 6.95, 7.58, 8.81, 8.33, 9.96, 7.24, 4.26, 10.84, 4.82, 5.68];
        let f = ols(&with_constant(&[x]), &y).unwrap();
        near(f.b[0], 3.0001, 5e-5);
        near(f.b[1], 0.5001, 5e-5);
        near(f.se[1], 0.1179, 5e-5);
        near(f.r2, 0.6665, 5e-5);
        near(f.f, 17.99, 5e-3);
    }

    #[test]
    fn errors_of_white_and_of_newey_and_west() {
        let e = normals(11, 200);
        let x: Vec<f64> = e[..100].to_vec();
        let y: Vec<f64> = (0..100).map(|i| 1.0 + 2.0 * x[i] + e[100 + i] * (1.0 + x[i].abs())).collect();
        let rows = with_constant(std::slice::from_ref(&x));
        let f = ols(&rows, &y).unwrap();
        // For one series White's variance of the slope is Σ(x−m)²e² / (Σ(x−m)²)².
        let m = mean(&x);
        let top: f64 = x.iter().zip(&f.resid).map(|(x, e)| (x - m).powi(2) * e * e).sum();
        let below = (var(&x) * 99.0).powi(2);
        let white = f.covariance(&rows, Errors::White);
        near(white[(1, 1)], top / below * 100.0 / 98.0, 1e-14);
        assert!(white[(1, 1)] > f.se[1].powi(2) * 1.3, "errors that grow with x must widen it");
        let none = f.covariance(&rows, Errors::NeweyWest(0));
        near(none[(1, 1)], white[(1, 1)], 1e-16);
        // Regressed on a constant alone it is the long-run variance over n.
        let z = ar1(3, 300, 0.6);
        let only = Mat::new(300, 1, |_, _| 1.0);
        let g = ols(&only, &z).unwrap();
        near(g.covariance(&only, Errors::NeweyWest(5))[(0, 0)], long_run_var(&z, 5) / 299.0, 1e-14);
    }

    #[test]
    fn shrinking_on_series_at_right_angles() {
        // Four series of ±1 at right angles, spread 1: the lasso cuts each
        // plain coefficient by λ and ridge divides it by 1 + λ.
        let n = 64;
        let x: Vec<Vec<f64>> = (0..4).map(|j| (0..n).map(|i| if i >> j & 1 == 1 { 1.0 } else { -1.0 }).collect()).collect();
        let y: Vec<f64> = (0..n).map(|i| 5.0 + 3.0 * x[0][i] - 1.0 * x[1][i] + 0.2 * x[2][i]).collect();
        let lasso = &elastic_net(&x, &y, 1.0, &[0.5])[0];
        lasso.weights.iter().zip([2.5, -0.5, 0.0, 0.0]).for_each(|(a, b)| near(*a, b, 1e-9));
        near(lasso.constant, 5.0, 1e-9);
        let ridge = &elastic_net(&x, &y, 0.0, &[0.5])[0];
        ridge.weights.iter().zip([2.0, -2.0 / 3.0, 0.2 / 1.5, 0.0]).for_each(|(a, b)| near(*a, b, 1e-9));
        let both = &elastic_net(&x, &y, 0.5, &[0.5])[0];
        near(both.weights[0], (3.0 - 0.25) / 1.25, 1e-9);
        assert!(elastic_net(&x, &y, 1.0, &[lambda_path(&x, &y, 1.0)[0] * 1.0001])[0].weights.iter().all(|w| *w == 0.0));
    }

    #[test]
    fn ridge_solves_its_equations_and_lambda_looks_only_forward() {
        let e = normals(21, 1_200);
        let x: Vec<Vec<f64>> = (0..5).map(|j| (0..200).map(|i| e[i * 6 + j] + e[i * 6]).collect()).collect();
        let y: Vec<f64> = (0..200).map(|i| x[1][i] - 0.5 * x[3][i] + e[i * 6 + 5]).collect();
        let fit = &elastic_net(&x, &y, 0.0, &[0.3])[0];
        // (Z'Z/n + λ)b = Z'y/n for series brought to one spread.
        let (m, s): (Vec<f64>, Vec<f64>) = x.iter().map(|c| (mean(c), autocov(c, 0).sqrt())).unzip();
        let z = Mat::new(200, 5, |i, j| (x[j][i] - m[j]) / s[j]);
        let a = z.t().mul(&z);
        let a = Mat::new(5, 5, |i, j| a[(i, j)] / 200.0 + if i == j { 0.3 } else { 0.0 });
        let b = a.solve(&z.t().apply(&y).iter().map(|v| v / 200.0).collect::<Vec<_>>()).unwrap();
        (0..5).for_each(|j| near(fit.weights[j], b[j] / s[j], 1e-7));
        // Pure noise is best left out; a strong rule is not.
        let noise = normals(5, 200);
        let path = lambda_path(&x, &noise, 1.0);
        let kept = elastic_net(&x, &noise, 1.0, &[choose_lambda(&x, &noise, 1.0, &path)])[0].weights.iter().filter(|w| w.abs() > 0.1).count();
        assert!(kept <= 1, "{kept}");
        assert!(choose_lambda(&x, &y, 1.0, &lambda_path(&x, &y, 1.0)) < 0.2);
    }

    #[test]
    fn quantile_fit_is_the_best_of_all_lines() {
        // The least loss lies on a line through two of the points, so every
        // pair can be tried.
        let e = normals(31, 60);
        let x: Vec<f64> = (0..30).map(|i| i as f64 / 3.0).collect();
        let y: Vec<f64> = (0..30).map(|i| 1.0 + 0.5 * x[i] + e[i] * (0.3 + 0.2 * x[i])).collect();
        let rows = with_constant(std::slice::from_ref(&x));
        for tau in [0.1, 0.5, 0.8] {
            let mut best = f64::INFINITY;
            for i in 0..30 {
                for j in 0..i {
                    let b = (y[i] - y[j]) / (x[i] - x[j]);
                    let left: Vec<f64> = (0..30).map(|k| y[k] - y[i] - b * (x[k] - x[i])).collect();
                    best = best.min(check_loss(&left, tau));
                }
            }
            let b = quantile_fit(&rows, &y, tau).unwrap();
            let left: Vec<f64> = (0..30).map(|k| y[k] - b[0] - b[1] * x[k]).collect();
            near(check_loss(&left, tau), best, 1e-6);
        }
        // Without a series it is the quantile itself.
        let only = Mat::new(30, 1, |_, _| 1.0);
        let b = quantile_fit(&only, &y, 0.5).unwrap()[0];
        let below = y.iter().filter(|v| **v < b - 1e-6).count();
        assert!((14..=15).contains(&below), "{below}");
    }

    #[test]
    fn hours_of_study() {
        // The worked example of Wikipedia's page on logistic regression:
        // constant -4.0777 (1.7610), hours 1.5046 (0.6287).
        let x = vec![
            0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 3.5, 4.0, 4.25, 4.5, 4.75, 5.0, 5.5,
        ];
        let y = [0., 0., 0., 0., 0., 0., 1., 0., 1., 0., 1., 0., 1., 0., 1., 1., 1., 1., 1., 1.];
        let f = logistic(&with_constant(&[x]), &y, 0.0).unwrap();
        near(f.b[0], -4.0777, 5e-5);
        near(f.b[1], 1.5046, 5e-5);
        near(f.cov[(0, 0)].sqrt(), 1.7610, 5e-5);
        near(f.cov[(1, 1)].sqrt(), 0.6287, 5e-5);
        assert!(f.settled);
        let split = logistic(&with_constant(&[(0..20).map(f64::from).collect()]), &std::array::from_fn::<f64, 20, _>(|i| f64::from(i > 9)), 0.0);
        assert!(split.map_or(true, |f| !f.settled), "a perfect split has no finite answer");
    }

    #[test]
    fn a_rolling_fit_sees_only_its_window() {
        let e = normals(41, 400);
        let x = vec![e[..200].to_vec()];
        let y: Vec<f64> = (0..200).map(|i| x[0][i] * if i < 100 { 1.0 } else { 3.0 } + 0.1 * e[200 + i]).collect();
        let get = |y: &[f64]| rolling(&with_constant(&x), y, 40).unwrap().b[1].clone();
        let b = get(&y);
        near(b[60], 1.0, 0.1);
        near(b[160], 3.0, 0.1);
        // Changing the last fifty values leaves every earlier window as it was.
        let changed: Vec<f64> = y.iter().enumerate().map(|(i, v)| if i < 150 { *v } else { 99.0 - v }).collect();
        let c = get(&changed);
        assert!(b[..111] == c[..111] && b[111] != c[111]);
    }
}
