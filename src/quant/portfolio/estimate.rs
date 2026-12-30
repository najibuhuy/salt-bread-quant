//! What returns and risks to expect, from the history: means, CAPM and four
//! kinds of covariance. All per year.

use super::super::math::{cov, mean, var, Mat};
use super::{Data, FLAT};

/// Weights that halve every `half_life` periods into the past; they add up to 1.
fn fading(n: usize, half_life: f64) -> Vec<f64> {
    let raw: Vec<f64> = (0..n).map(|t| 0.5_f64.powf((n - 1 - t) as f64 / half_life)).collect();
    let sum: f64 = raw.iter().sum();
    raw.iter().map(|w| w / sum).collect()
}

/// Yearly returns to expect, and what to tell the reader about them.
pub fn expected(data: &Data, model: &str, half_life: f64, risk_free: f64, market: Option<f64>) -> Result<(Vec<f64>, Vec<String>), String> {
    let r = &data.returns;
    let mut notes = vec![];
    let per_year = match model {
        "mean" => r.iter().map(|x| mean(x) * data.ppy).collect(),
        "exponential" => {
            let w = fading(r[0].len(), half_life);
            r.iter().map(|x| x.iter().zip(&w).map(|(a, b)| a * b).sum::<f64>() * data.ppy).collect()
        }
        // Sharpe 1964: risk-free + beta · (market − risk-free).
        "capm" => {
            let own;
            let m = match &data.benchmark {
                Some(b) => b,
                None => {
                    notes.push("No benchmark was given, so the equally weighted mix of these assets stands in for the market.".into());
                    own = (0..r[0].len()).map(|t| r.iter().map(|x| x[t]).sum::<f64>() / r.len() as f64).collect::<Vec<_>>();
                    &own
                }
            };
            if var(m) <= FLAT {
                return Err("The benchmark never moves in this history, so there is no beta to it.".into());
            }
            let premium = market.unwrap_or(mean(m) * data.ppy) - risk_free;
            r.iter().map(|x| risk_free + cov(x, m) / var(m) * premium).collect()
        }
        other => return Err(format!("There is no expected-return model “{other}”.")),
    };
    Ok((per_year, notes))
}

#[derive(Debug, Clone)]
pub struct Covariance {
    pub m: Mat,
    /// How far Ledoit and Wolf moved it towards their target, 0 to 1.
    pub shrinkage: Option<f64>,
    pub repaired: bool,
}

/// The covariance matrix per year, made positive definite when it isn't.
pub fn covariance(data: &Data, model: &str, half_life: f64, floor: f64) -> Result<Covariance, String> {
    let r = &data.returns;
    let (n, rows) = (r.len(), r[0].len());
    if let Some(i) = (0..n).find(|&i| !(var(&r[i]) > FLAT)) {
        return Err(format!("{} never moves in this history, so its risk can't be measured. Leave it out.", data.ids[i]));
    }
    let mut shrinkage = None;
    let m = match model {
        "sample" => Mat::new(n, n, |i, j| cov(&r[i], &r[j])),
        "exponential" => {
            let w = fading(rows, half_life);
            let sum = |f: &dyn Fn(usize) -> f64| (0..rows).map(|t| w[t] * f(t)).sum::<f64>();
            let centre: Vec<f64> = r.iter().map(|x| sum(&|t| x[t])).collect();
            Mat::new(n, n, |i, j| sum(&|t| (r[i][t] - centre[i]) * (r[j][t] - centre[j])))
        }
        // Estrada 2008: only the parts below the floor count.
        "semi" => {
            let low: Vec<Vec<f64>> = r.iter().map(|x| x.iter().map(|v| (v - floor / data.ppy).min(0.0)).collect()).collect();
            Mat::new(n, n, |i, j| low[i].iter().zip(&low[j]).map(|(a, b)| a * b).sum::<f64>() / rows as f64)
        }
        "ledoit_wolf" => {
            let (m, by) = ledoit_wolf(r);
            shrinkage = Some(by);
            m
        }
        other => return Err(format!("There is no covariance model “{other}”.")),
    };
    if let Some(i) = (0..n).find(|&i| !(m[(i, i)] > FLAT)) {
        return Err(format!("{} has no risk by this measure in this history, so it can't be weighed. Leave it out or use another covariance model.", data.ids[i]));
    }
    let (m, repaired) = repair(&m);
    Ok(Covariance { m: Mat::new(n, n, |i, j| m[(i, j)] * data.ppy), shrinkage, repaired })
}

/// Ledoit and Wolf, "Honey, I shrunk the sample covariance matrix" (2004,
/// appendices A and B): the sample moved towards one common correlation, by
/// the amount that is expected to leave the smallest error. As in the paper,
/// moments are over T and not T − 1.
pub fn ledoit_wolf(r: &[Vec<f64>]) -> (Mat, f64) {
    let (n, t) = (r.len(), r[0].len() as f64);
    let y: Vec<Vec<f64>> = r.iter().map(|x| {
        let m = mean(x);
        x.iter().map(|v| v - m).collect()
    }).collect();
    let s = Mat::new(n, n, |i, j| y[i].iter().zip(&y[j]).map(|(a, b)| a * b).sum::<f64>() / t);
    if n < 2 {
        return (s, 0.0);
    }
    let sd: Vec<f64> = (0..n).map(|i| s[(i, i)].sqrt()).collect();
    let above = |f: &dyn Fn(usize, usize) -> f64| (0..n).flat_map(|i| (0..i).map(move |j| (i, j))).map(|(i, j)| f(i, j)).sum::<f64>();
    let common = above(&|i, j| s[(i, j)] / (sd[i] * sd[j])) * 2.0 / (n * (n - 1)) as f64;
    let target = Mat::new(n, n, |i, j| if i == j { s[(i, i)] } else { common * sd[i] * sd[j] });
    // π: how uncertain each entry of the sample is. ρ: how much of that the
    // target shares. γ: how far the target is from the truth.
    let (mut pi, mut rho, mut gamma) = (0.0, 0.0, 0.0);
    for i in 0..n {
        for j in 0..n {
            let (mut p, mut a, mut b) = (0.0, 0.0, 0.0);
            for (u, v) in y[i].iter().zip(&y[j]) {
                let d = u * v - s[(i, j)];
                p += d * d;
                a += (u * u - s[(i, i)]) * d;
                b += (v * v - s[(j, j)]) * d;
            }
            pi += p / t;
            rho += if i == j { p / t } else { common / 2.0 * (sd[j] / sd[i] * a + sd[i] / sd[j] * b) / t };
            gamma += (target[(i, j)] - s[(i, j)]).powi(2);
        }
    }
    // With two assets the target is the sample itself: nothing to move.
    let by = if gamma > 1e-14 * s[(0, 0)].powi(2) { ((pi - rho) / gamma / t).clamp(0.0, 1.0) } else { 0.0 };
    (Mat::new(n, n, |i, j| by * target[(i, j)] + (1.0 - by) * s[(i, j)]), by)
}

/// Lifts the correlations' eigenvalues to at least 1e-8 and gives the diagonal
/// its 1s back (Rebonato and Jäckel 1999, the spectral method), so every
/// variance stays as it was. Untouched when they already are.
pub fn repair(m: &Mat) -> (Mat, bool) {
    const LEAST: f64 = 1e-8;
    let n = m.rows;
    let sd: Vec<f64> = (0..n).map(|i| m[(i, i)].sqrt()).collect();
    let c = Mat::new(n, n, |i, j| if i == j { 1.0 } else { 0.5 * (m[(i, j)] + m[(j, i)]) / (sd[i] * sd[j]) });
    if Mat::new(n, n, |i, j| c[(i, j)] - if i == j { LEAST } else { 0.0 }).cholesky().is_some() {
        return (m.clone(), false);
    }
    let (values, v) = c.eigen();
    let lifted = Mat::new(n, n, |i, j| (0..n).map(|k| v[(i, k)] * values[k].max(LEAST) * v[(j, k)]).sum());
    let fixed = Mat::new(n, n, |i, j| {
        if i == j { m[(i, i)] } else { sd[i] * sd[j] * lifted[(i, j)] / (lifted[(i, i)] * lifted[(j, j)]).sqrt() }
    });
    (fixed, true)
}

/// Correlations of a covariance matrix; NaN where one of the two is flat.
pub fn correlation(m: &Mat) -> Mat {
    Mat::new(m.rows, m.cols, |i, j| if i == j && m[(i, i)] > 0.0 { 1.0 } else { m[(i, j)] / (m[(i, i)] * m[(j, j)]).sqrt() })
}
