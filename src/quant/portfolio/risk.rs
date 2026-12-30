//! What a portfolio may lose, where that comes from, and what it would have
//! lost in the bad weeks of its own history. Losses are positive numbers.

use super::super::math::{cdf, cov, dot, excess_kurtosis, inv_cdf, mean, pdf, quantile, skew, stdev, var, Mat, Rng};
use super::estimate::{correlation, covariance};
use super::{by_id, mix_returns, Data, Market, PerAsset, FLAT};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// VaR and CVaR of a sample of losses. VaR is the quantile between
/// neighbours; CVaR the mean of the worst 1 − c of the sample, where the last
/// loss may count for a part (Rockafellar and Uryasev 2002). That is the
/// number `min_cvar` makes small.
pub fn sample_tail(losses: &[f64], confidence: f64) -> (f64, f64) {
    let mut s = losses.to_vec();
    s.sort_by(|a, b| b.total_cmp(a));
    let count = (1.0 - confidence) * s.len() as f64;
    // 0.05·100 is a little over 5 in floating point.
    let whole = ((count + 1e-9).floor() as usize).min(s.len());
    let part = (count - whole as f64).max(0.0);
    let sum: f64 = s[..whole].iter().sum::<f64>() + if part > 1e-9 { part * s.get(whole).copied().unwrap_or(0.0) } else { 0.0 };
    let weight = whole as f64 + if part > 1e-9 { part } else { 0.0 };
    (quantile(losses, confidence), sum / weight)
}

/// VaR and CVaR of a normal: −µ + zσ and −µ + σφ(z)/(1 − c).
pub fn normal_tail(mean: f64, sd: f64, confidence: f64) -> (f64, f64) {
    let z = inv_cdf(confidence);
    (z * sd - mean, sd * pdf(z) / (1.0 - confidence) - mean)
}

/// The same with the quantile bent for skew s and excess kurtosis k (Cornish
/// and Fisher 1938). Its CVaR is the mean of the bent quantile over the tail,
/// in closed form from the normal's moments below z. `None` when the bend is so
/// strong that a worse chance would give a smaller loss (see Maillard 2012).
pub fn cornish_fisher_tail(mean: f64, sd: f64, s: f64, k: f64, confidence: f64) -> Option<(f64, f64)> {
    let a = 1.0 - confidence;
    let z = inv_cdf(a);
    let bent = |z1: f64, z2: f64, z3: f64| z1 + (z2 - 1.0) * s / 6.0 + (z3 - 3.0 * z1) * k / 24.0 - (2.0 * z3 - 5.0 * z1) * s * s / 36.0;
    // Its slope is c2·z² + c1·z + c0 and must stay above 0 all through the tail,
    // but for its last ten-thousandth, which weighs next to nothing.
    let (c2, c1, c0) = (k / 8.0 - s * s / 6.0, s / 3.0, 1.0 - k / 8.0 + 5.0 * s * s / 36.0);
    let slope = |z: f64| (c2 * z + c1) * z + c0;
    let end = inv_cdf(a * 1e-4);
    let turn = if c2 > 0.0 { (-c1 / (2.0 * c2)).clamp(end, z) } else { z };
    if !(slope(z).min(slope(end)).min(slope(turn)) > 0.0) {
        return None;
    }
    let f = pdf(z) / a;
    Some((-mean - sd * bent(z, z * z, z.powi(3)), -mean - sd * bent(-f, 1.0 - z * f, -(z * z + 2.0) * f)))
}

/// Mean of the worst 1 − c of the drawdowns of the running sum of returns
/// (Chekhlov, Uryasev and Zabarankin 2005), as `min_cdar` sees them.
pub fn drawdown_tail(r: &[f64], confidence: f64) -> f64 {
    let (mut sum, mut top) = (0.0, 0.0_f64);
    let falls: Vec<f64> = r.iter().map(|v| {
        sum += v;
        top = top.max(sum);
        top - sum
    }).collect();
    sample_tail(&falls, confidence).1
}

/// Losses at the horizon in `count` futures. "normal": the assets' log returns
/// are drawn together, with the means and covariances of the history, and what
/// is held is left alone until the horizon. "bootstrap": days of the history
/// are drawn as they were, and the weights are put back every day.
fn simulate(data: &Data, w: &[f64], horizon: usize, count: usize, seed: u64, how: &str) -> Vec<f64> {
    let mut rng = Rng::new(seed);
    if how == "bootstrap" {
        let r = mix_returns(&data.returns, w, 0.0);
        return (0..count).map(|_| 1.0 - (0..horizon).fold(1.0, |v, _| v * (1.0 + r[rng.below(r.len())]))).collect();
    }
    let logs: Vec<Vec<f64>> = data.returns.iter().map(|x| x.iter().map(|v| v.ln_1p()).collect()).collect();
    let (n, h) = (w.len(), horizon as f64);
    let drift: Vec<f64> = logs.iter().map(|x| mean(x) * h).collect();
    // A root by eigenvalues also serves assets that never move or that copy
    // each other, where Cholesky's would fail.
    let (values, v) = Mat::new(n, n, |i, j| cov(&logs[i], &logs[j]) * h).eigen();
    let spread = Mat::new(n, n, |i, j| v[(i, j)] * values[j].max(0.0).sqrt());
    let mut g = vec![0.0; n];
    (0..count).map(|_| {
        g.iter_mut().for_each(|x| *x = rng.normal());
        -(0..n).map(|i| w[i] * (drift[i] + dot(spread.row(i), &g)).exp_m1()).sum::<f64>()
    }).collect()
}

/// A line of an imagined crisis: what it does to one asset, to several, or to
/// the benchmark. Lines of the same name are one crisis.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Shock {
    name: String,
    asset: Option<String>,
    shock: Option<f64>,
    shocks: BTreeMap<String, f64>,
    benchmark: Option<f64>,
}

/// Lines put together by name; a line without one stands for itself.
fn crises(lines: Vec<Shock>) -> Result<Vec<Shock>, String> {
    let mut out: Vec<Shock> = vec![];
    for (k, mut s) in lines.into_iter().enumerate() {
        match (s.asset.take(), s.shock.take()) {
            (Some(id), Some(v)) => drop(s.shocks.insert(id, v)),
            (None, None) => {}
            _ => return Err(format!("Line {} of the shocks needs both the asset and how much it moves.", k + 1)),
        }
        if s.name.is_empty() {
            s.name = format!("Shock {}", k + 1);
        }
        match out.iter_mut().find(|o| o.name == s.name) {
            Some(o) => {
                o.shocks.extend(s.shocks);
                o.benchmark = s.benchmark.or(o.benchmark);
            }
            None => out.push(s),
        }
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(flatten)]
    market: Market,
    weights: Option<PerAsset>,
    value: f64,
    confidence: f64,
    horizon: usize,
    simulations: usize,
    simulation: String,
    seed: u64,
    covariance_model: String,
    half_life: f64,
    shocks: Option<Vec<Shock>>,
    windows: Option<Vec<usize>>,
    worst: usize,
}

/// The worst stretches of `len` periods that don't overlap: first period,
/// last period and return.
pub fn worst_windows(r: &[f64], len: usize, count: usize) -> Vec<(usize, usize, f64)> {
    if len == 0 || len > r.len() {
        return vec![];
    }
    let mut all: Vec<(usize, f64)> = r.windows(len).map(|w| w.iter().fold(1.0, |v, x| v * (1.0 + x)) - 1.0).enumerate().collect();
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut out: Vec<(usize, usize, f64)> = vec![];
    for (i, v) in all {
        if out.len() == count || v >= 0.0 {
            break;
        }
        if out.iter().all(|o| i + len <= o.0 || i > o.1) {
            out.push((i, i + len - 1, v));
        }
    }
    out
}

/// How many independent bets the mix amounts to: e to the entropy of its
/// variance over the principal components (Meucci 2009).
pub fn effective_bets(m: &Mat, w: &[f64]) -> f64 {
    let (values, v) = m.eigen();
    let parts: Vec<f64> = (0..m.rows).map(|k| dot(&v.col(k), w).powi(2) * values[k].max(0.0)).collect();
    let all: f64 = parts.iter().sum();
    (-parts.iter().map(|p| p / all).filter(|p| *p > 0.0).map(|p| p * p.ln()).sum::<f64>()).exp()
}

pub fn run(q: Request) -> Result<Value, String> {
    let data = q.market.read()?;
    let (n, h) = (data.ids.len(), q.horizon as f64);
    let mut notes: Vec<String> = vec![];
    let w = match &q.weights {
        Some(w) => w.read("weights", &data.ids, 0.0, 100.0)?,
        None => {
            notes.push("No weights were given, so each asset has the same.".into());
            vec![1.0 / n as f64; n]
        }
    };
    if w.iter().all(|v| *v == 0.0) {
        return Err("Every weight is 0, so there is nothing at risk.".into());
    }
    let net: f64 = w.iter().sum();
    if (net - 1.0).abs() > 1e-6 {
        notes.push(format!("The weights add up to {}. What isn't invested is taken as cash that neither earns nor loses.", super::limits::percent(net)));
    }
    let r = mix_returns(&data.returns, &w, 0.0);
    let losses: Vec<f64> = r.iter().map(|v| -v).collect();

    // Flat assets are welcome here, but an estimator would turn them away.
    let flat = data.returns.iter().any(|x| !(var(x) > FLAT));
    let m = if flat {
        notes.push("An asset never moves in this history. Plain sample covariances were used.".into());
        Mat::new(n, n, |i, j| cov(&data.returns[i], &data.returns[j]))
    } else {
        let c = covariance(&data, &q.covariance_model, q.half_life, 0.0)?;
        if c.repaired {
            notes.push("The covariance matrix was not positive definite and was repaired.".into());
        }
        Mat::new(n, n, |i, j| c.m[(i, j)] / data.ppy)
    };
    let mu: Vec<f64> = data.returns.iter().map(|x| mean(x)).collect();
    let (centre, sd) = (dot(&mu, &w), m.quad(&w).max(0.0).sqrt());

    // Over h periods means grow by h and spreads by √h; skew and kurtosis of
    // a sum of independent periods fade by √h and h.
    let root = h.sqrt();
    let rows = losses.len();
    if (rows as f64) * (1.0 - q.confidence) < 1.0 {
        notes.push(format!("{rows} periods are too few to see a loss this rare: the historical numbers are the worst loss, or close to it."));
    }
    let (hv, hc) = sample_tail(&losses, q.confidence);
    let stretch = |x: f64| (x + mean(&r)) * root - mean(&r) * h;
    let mut found: Vec<(&str, Option<(f64, f64)>)> = vec![
        ("historical", Some((stretch(hv), stretch(hc)))),
        ("normal", Some(normal_tail(centre * h, sd * root, q.confidence))),
    ];
    let bent = if stdev(&r) > 0.0 { cornish_fisher_tail(centre * h, sd * root, skew(&r) / root, excess_kurtosis(&r) / h, q.confidence) } else { None };
    if bent.is_none() {
        notes.push("Skew and kurtosis are too far from a normal's for the Cornish-Fisher formula at this confidence, so it gives no answer.".into());
    }
    found.push(("cornish_fisher", bent));
    let futures = simulate(&data, &w, q.horizon, q.simulations, q.seed, &q.simulation);
    found.push(("monte_carlo", Some(sample_tail(&futures, q.confidence))));
    let measures: Vec<Value> = found.iter().map(|(name, v)| {
        let (a, b) = v.unwrap_or((f64::NAN, f64::NAN));
        let label = match *name {
            "historical" => "As in the history",
            "normal" => "Bell curve",
            "cornish_fisher" => "Bell curve with fat tails (Cornish-Fisher)",
            _ => "Simulated futures (Monte Carlo)",
        };
        json!({ "method": name, "label": label, "var": a, "cvar": b, "var_value": a * q.value, "cvar_value": b * q.value })
    }).collect();

    // By Euler: VaR and CVaR of a normal are slopes times weights, added up.
    // With no spread at all only the means are left.
    let slope: Vec<f64> = m.apply(&w).iter().map(|s| if sd > 0.0 { s / sd } else { 0.0 }).collect();
    let (nv, nc) = normal_tail(centre * h, sd * root, q.confidence);
    let (zv, zc) = normal_tail(0.0, 1.0, q.confidence);
    let bench = data.benchmark.as_ref().filter(|b| var(b) > FLAT);
    let betas: Vec<f64> = data.returns.iter().map(|x| bench.map_or(f64::NAN, |b| cov(x, b) / var(b))).collect();
    let assets: Vec<Value> = (0..n).map(|i| {
        let marginal = |z: f64| z * root * slope[i] - mu[i] * h;
        // Sell this one, keep the money as cash: how much VaR goes with it?
        let mut without = w.clone();
        without[i] = 0.0;
        let left = normal_tail(dot(&mu, &without) * h, m.quad(&without).max(0.0).sqrt() * root, q.confidence).0;
        json!({
            "id": data.ids[i], "weight": w[i], "volatility": (m[(i, i)] * data.ppy).sqrt(), "beta": betas[i],
            "risk_share": w[i] * slope[i] / sd,
            "marginal_var": marginal(zv), "component_var": w[i] * marginal(zv), "component_var_share": w[i] * marginal(zv) / nv,
            "incremental_var": nv - left, "component_cvar": w[i] * marginal(zc), "component_cvar_share": w[i] * marginal(zc) / nc,
        })
    }).collect();

    let known: Vec<(String, f64, Vec<Value>)> = crises(q.shocks.unwrap_or_default())?.into_iter().map(|s| {
        let hit = by_id(&s.shocks, "shocks", &data.ids, 100.0)?;
        if s.benchmark.is_some() && bench.is_none() && hit.iter().any(|v| v.is_none()) {
            return Err("A shock to the benchmark needs a benchmark that moves, to know each asset's beta.".to_string());
        }
        // What isn't named moves with the benchmark, or not at all.
        let moves: Vec<f64> = hit.iter().zip(&betas).map(|(v, b)| v.unwrap_or(s.benchmark.map_or(0.0, |x| x * b)).max(-1.0)).collect();
        let parts = (0..n).map(|i| json!({ "id": data.ids[i], "shock": moves[i], "result": moves[i] * w[i] })).collect();
        Ok((s.name, dot(&moves, &w), parts))
    }).collect::<Result<_, String>>()?;
    let shocks: Vec<Value> = known.into_iter().map(|(name, v, parts)| json!({ "name": name, "result": v, "result_value": v * q.value, "assets": parts })).collect();

    let lengths = q.windows.unwrap_or_else(|| vec![1, 5, 21]);
    if lengths.len() > 10 {
        return Err("At most 10 lengths of bad times can be looked at.".into());
    }
    let windows: Vec<Value> = lengths.iter().flat_map(|&len| {
        worst_windows(&r, len, q.worst).iter().map(|&(a, b, v)| {
            let of = |x: &[f64]| x[a..=b].iter().fold(1.0, |s, x| s * (1.0 + x)) - 1.0;
            json!({
                // Rows of the price list: from the close before to the last close.
                "periods": len, "from_row": a, "to_row": b + 1, "result": v, "result_value": v * q.value,
                "benchmark": data.benchmark.as_ref().map(|x| of(x)),
                "assets": (0..n).map(|i| json!({ "id": data.ids[i], "return": of(&data.returns[i]) })).collect::<Vec<_>>(),
            })
        }).collect::<Vec<_>>()
    }).collect();

    let c = correlation(&m);
    let gross: f64 = w.iter().map(|v| v.abs()).sum();
    let alone: f64 = (0..n).map(|i| w[i].abs() * m[(i, i)].sqrt()).sum();
    Ok(json!({
        "confidence": q.confidence, "horizon": q.horizon, "periods": rows, "value": q.value,
        "volatility": sd * data.ppy.sqrt(), "expected_return": centre * data.ppy,
        "skew": skew(&r), "excess_kurtosis": excess_kurtosis(&r),
        "chance_of_loss": if sd > 0.0 { cdf(-centre * h / (sd * root)) } else { f64::NAN },
        "measures": measures, "assets": assets,
        "beta": bench.map(|b| cov(&r, b) / var(b)),
        "diversification_ratio": alone / sd,
        "effective_bets": effective_bets(&m, &w),
        "effective_assets": gross * gross / w.iter().map(|v| v * v).sum::<f64>(),
        "correlation": { "ids": data.ids, "rows": (0..n).map(|i| c.row(i).to_vec()).collect::<Vec<_>>() },
        "stress": { "shocks": shocks, "windows": windows },
        "notes": notes,
    }))
}
