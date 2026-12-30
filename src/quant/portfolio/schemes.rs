//! Weights that come from a recipe and not from an optimiser: equal risk,
//! hierarchical risk parity, and Black and Litterman's returns.

use super::super::math::{dot, Mat};
use super::estimate::correlation;

/// Each asset's share of the variance of the mix; they add up to 1.
pub fn risk_shares(m: &Mat, w: &[f64]) -> Vec<f64> {
    let slope = m.apply(w);
    let all = dot(w, &slope);
    w.iter().zip(&slope).map(|(a, b)| a * b / all).collect()
}

/// Long-only weights whose shares of the risk are `budgets` (above 0, sum 1):
/// the lowest ½xᵀCx − Σ bᵢ·ln xᵢ, which has one answer (Maillard, Roncalli and
/// Teïletche 2010; Spinu 2013), by Newton's steps on the correlations.
pub fn risk_parity(m: &Mat, budgets: &[f64]) -> Result<Vec<f64>, String> {
    let n = m.rows;
    let c = correlation(m);
    let value = |x: &[f64]| 0.5 * c.quad(x) - x.iter().zip(budgets).map(|(v, b)| b * v.ln()).sum::<f64>();
    let mut x: Vec<f64> = budgets.iter().map(|b| b.sqrt()).collect();
    for _ in 0..500 {
        let slope: Vec<f64> = c.apply(&x).iter().zip(&x).zip(budgets).map(|((s, v), b)| s - b / v).collect();
        let bend = Mat::new(n, n, |i, j| c[(i, j)] + if i == j { budgets[i] / (x[i] * x[i]) } else { 0.0 });
        let step = bend.solve(&slope).ok_or("The covariances are too close to each other for equal risk.")?;
        let drop = dot(&slope, &step);
        if !(drop > 1e-28) {
            break;
        }
        // Stay above 0, and shorten the step until it pays. Near the end the
        // gain drowns in rounding, and there the whole step is right.
        let mut a = x.iter().zip(&step).filter(|p| *p.1 > 0.0).map(|(v, s)| 0.95 * v / s).fold(1.0, f64::min);
        let now = value(&x);
        let at = |a: f64| x.iter().zip(&step).map(|(v, s)| v - a * s).collect::<Vec<_>>();
        while drop > 1e-12 && a > 1e-12 && value(&at(a)) > now - 1e-4 * a * drop {
            a *= 0.5;
        }
        x = at(a);
    }
    let w: Vec<f64> = (0..n).map(|i| x[i] / m[(i, i)].sqrt()).collect();
    let sum: f64 = w.iter().sum();
    let w: Vec<f64> = w.iter().map(|v| v / sum).collect();
    if risk_shares(m, &w).iter().zip(budgets).all(|(s, b)| (s - b).abs() < 1e-7) {
        Ok(w)
    } else {
        Err("The search for equal risk did not settle on an answer.".into())
    }
}

/// The order of the leaves after joining the nearest clusters step by step.
/// The distance between clusters is that of their nearest members ("single"),
/// furthest ("complete") or the mean ("average").
fn leaf_order(d: &Mat, linkage: &str) -> Vec<usize> {
    let mut clusters: Vec<Vec<usize>> = (0..d.rows).map(|i| vec![i]).collect();
    let far = |a: &[usize], b: &[usize]| {
        let all = a.iter().flat_map(|&i| b.iter().map(move |&j| d[(i, j)]));
        match linkage {
            "complete" => all.fold(0.0, f64::max),
            "average" => all.sum::<f64>() / (a.len() * b.len()) as f64,
            _ => all.fold(f64::INFINITY, f64::min),
        }
    };
    let mut dist: Vec<Vec<f64>> = clusters.iter().map(|a| clusters.iter().map(|b| far(a, b)).collect()).collect();
    while clusters.len() > 1 {
        let (mut p, mut q) = (0, 1);
        for i in 0..clusters.len() {
            for j in i + 1..clusters.len() {
                if dist[i][j] < dist[p][q] {
                    (p, q) = (i, j);
                }
            }
        }
        // The new cluster goes last, its older half first.
        let b = clusters.remove(q);
        let mut joined = clusters.remove(p);
        joined.extend(b);
        dist.remove(q);
        dist.remove(p);
        dist.iter_mut().for_each(|r| {
            r.remove(q);
            r.remove(p);
        });
        let line: Vec<f64> = clusters.iter().map(|c| far(c, &joined)).collect();
        dist.iter_mut().zip(&line).for_each(|(r, v)| r.push(*v));
        dist.push(line.into_iter().chain([0.0]).collect());
        clusters.push(joined);
    }
    clusters.pop().unwrap_or_default()
}

/// Hierarchical risk parity (López de Prado 2016, "Building Diversified
/// Portfolios that Outperform Out of Sample"): order the assets so that like
/// stands by like, then share the money out half by half, to each half in
/// inverse proportion to its variance. Gives the weights and the order.
pub fn hierarchical(m: &Mat, linkage: &str) -> (Vec<f64>, Vec<usize>) {
    let n = m.rows;
    let c = correlation(m);
    let d = Mat::new(n, n, |i, j| (0.5 * (1.0 - c[(i, j)])).max(0.0).sqrt());
    // The distance between two assets' distances to all the others.
    let dd = Mat::new(n, n, |i, j| d.row(i).iter().zip(d.row(j)).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt());
    let order = leaf_order(&dd, linkage);
    // The variance of a half when its own money goes by inverse variance.
    let variance = |items: &[usize]| {
        let sum: f64 = items.iter().map(|&i| 1.0 / m[(i, i)]).sum();
        let w = |i: usize| 1.0 / m[(i, i)] / sum;
        items.iter().flat_map(|&i| items.iter().map(move |&j| (i, j))).map(|(i, j)| w(i) * w(j) * m[(i, j)]).sum::<f64>()
    };
    let mut w = vec![1.0; n];
    let mut todo = vec![order.as_slice()];
    while let Some(items) = todo.pop() {
        if items.len() < 2 {
            continue;
        }
        let (left, right) = items.split_at(items.len() / 2);
        let (a, b) = (variance(left), variance(right));
        left.iter().for_each(|&i| w[i] *= b / (a + b));
        right.iter().for_each(|&i| w[i] *= a / (a + b));
        todo.extend([left, right]);
    }
    (w, order)
}

/// One view: the mix `p` returns `value` a year.
#[derive(Debug, Clone)]
pub struct Outlook {
    pub p: Vec<f64>,
    pub value: f64,
    /// 0 to 1, after Idzorek; not read when `variance` is given.
    pub confidence: f64,
    pub variance: Option<f64>,
}

/// Black and Litterman (1992): returns that would make the market's weights
/// the best ones, moved towards the views. Gives the prior and the
/// posterior returns, risk-free rate included, and the posterior covariance (Σ
/// plus the doubt that is left about the means, as in He and Litterman 1999).
///
/// Idzorek's confidence c (2005) is the share of the way the return of the
/// view's own mix goes from the prior to the view when it is the only one. In
/// closed form that is a variance of (1 − c)/c · p(τΣ)pᵀ (Walters 2014).
pub fn black_litterman(m: &Mat, market: &[f64], aversion: f64, tau: f64, risk_free: f64, views: &[Outlook]) -> Result<(Vec<f64>, Vec<f64>, Mat), String> {
    let n = m.rows;
    let prior: Vec<f64> = m.apply(market).iter().map(|s| risk_free + aversion * s).collect();
    let views: Vec<&Outlook> = views.iter().filter(|v| v.variance.is_some() || v.confidence > 0.0).collect();
    let k = views.len();
    let ts = Mat::new(n, n, |i, j| tau * m[(i, j)]);
    if k == 0 {
        return Ok((prior.clone(), prior, Mat::new(n, n, |i, j| m[(i, j)] + ts[(i, j)])));
    }
    let p = Mat::new(k, n, |i, j| views[i].p[j]);
    let tsp = ts.mul(&p.t());
    let mut mid = p.mul(&tsp);
    for (i, v) in views.iter().enumerate() {
        mid[(i, i)] += v.variance.unwrap_or(mid[(i, i)] * (1.0 - v.confidence) / v.confidence);
    }
    let surprise: Vec<f64> = views.iter().map(|v| v.value - dot(&v.p, &prior)).collect();
    let clash = "Two views that are held for certain say the same or contradict each other. Lower a confidence or leave one out.";
    let moved = tsp.apply(&mid.solve(&surprise).ok_or(clash)?);
    let less = tsp.mul(&mid.solve_mat(&tsp.t()).ok_or(clash)?);
    let posterior = prior.iter().zip(&moved).map(|(a, b)| a + b).collect();
    // Rounding leaves the two halves a little apart.
    let wide = |i: usize, j: usize| m[(i, j)] + ts[(i, j)] - 0.5 * (less[(i, j)] + less[(j, i)]);
    Ok((prior, posterior, Mat::new(n, n, wide)))
}
