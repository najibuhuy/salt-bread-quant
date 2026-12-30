//! Volatility: from ranges, by decay, by GARCH and its two crooked sisters.

use super::super::math::*;
use super::data::{Bar, Data};
use super::hypothesis::{ljung_box, options};
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::f64::consts::{LN_2, PI};

/// Variance of one bar by each way of measuring, over the bars given; the
/// first bar only lends its close.
pub fn variances(b: &[Bar]) -> [f64; 5] {
    let n = b.len() as f64 - 1.0;
    let sum = |f: &dyn Fn(&Bar) -> f64| b[1..].iter().map(f).sum::<f64>() / n;
    let close: Vec<f64> = b.windows(2).map(|w| (w[1].c / w[0].c).ln()).collect();
    // Parkinson (1980)
    let parkinson = sum(&|b| (b.h / b.l).ln().powi(2)) / (4.0 * LN_2);
    // Garman and Klass (1980), their practical form
    let garman = sum(&|b| 0.5 * (b.h / b.l).ln().powi(2) - (2.0 * LN_2 - 1.0) * (b.c / b.o).ln().powi(2));
    // Rogers and Satchell (1991): right even when the price drifts
    let rogers = sum(&|b| (b.h / b.c).ln() * (b.h / b.o).ln() + (b.l / b.c).ln() * (b.l / b.o).ln());
    // Yang and Zhang (2000): the only one here of the ranges to count the gaps
    let night: Vec<f64> = b.windows(2).map(|w| (w[1].o / w[0].c).ln()).collect();
    let day: Vec<f64> = b[1..].iter().map(|b| (b.c / b.o).ln()).collect();
    let k = 0.34 / (1.34 + (n + 1.0) / (n - 1.0));
    let yang = var(&night) + k * var(&day) + (1.0 - k) * rogers;
    [var(&close), parkinson, garman, rogers, yang]
}

pub const WAYS: [(&str, &str); 5] = [
    ("close_to_close", "Close to close"), ("parkinson", "Parkinson"), ("garman_klass", "Garman-Klass"),
    ("rogers_satchell", "Rogers-Satchell"), ("yang_zhang", "Yang-Zhang"),
];

/// Tomorrow's variance by RiskMetrics' decay (1996), at each row from what came
/// before it. The first `WARM` squares start it off.
pub fn ewma(r: &[f64], decay: f64) -> Vec<f64> {
    const WARM: usize = 20;
    let start = WARM.min(r.len());
    let mut h = dot(&r[..start], &r[..start]) / start as f64;
    let mut out = vec![f64::NAN; start];
    out.push(h);
    for v in &r[start..] {
        h = decay * h + (1.0 - decay) * v * v;
        out.push(h);
    }
    out
}

#[derive(Deserialize)]
struct Request {
    window: usize,
    per_year: f64,
    decay: f64,
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Request = options(o)?;
    let b = data.need_bars()?;
    need(b.len(), 30, "volatility")?;
    let w = o.window;
    if w + 1 > b.len() {
        return Err(format!("a window of {w} needs {} bars; there are {}", w + 1, b.len()));
    }
    let r = data.returns()?;
    moves(&r, "the return")?;
    afford((b.len() * w) as f64 * 150.0)?;
    let year = |v: f64| (v.max(0.0) * o.per_year).sqrt();
    let rolled: Vec<[f64; 5]> = (w..b.len()).map(|i| variances(&b[i - w..=i]).map(year)).collect();
    let whole = variances(b).map(year);
    let decayed: Vec<f64> = ewma(&r, o.decay).iter().map(|v| year(*v)).collect();
    let gaps = b.windows(2).map(|w| (w[1].o / w[0].c).ln().powi(2)).sum::<f64>() / dot(&r, &r);
    let flat = b.iter().filter(|b| b.h == b.l).count();
    let latest = rolled[rolled.len() - 1];
    let cone = cone(&r, o.per_year);
    // Judged by the length nearest to the window asked for.
    let place = cone.iter().min_by_key(|c| c["bars"].as_u64().unwrap_or(0).abs_diff(w as u64));
    let mut notes = vec!["The cone's windows overlap, so its edges are less sure than they look.".to_string()];
    if gaps > 0.1 {
        notes.push(format!("{:.0}% of the movement comes in gaps between a close and the next open. Parkinson, Garman-Klass and Rogers-Satchell don't see it: trust Yang-Zhang here.", 100.0 * gaps));
    }
    if flat * 5 > b.len() {
        notes.push(format!("{flat} of {} bars have no range at all, so the ways that use the range come out too low.", b.len()));
    }
    let mut out = json!({
        "reading": match place {
            Some(c) => format!("Volatility over the last {} bars is higher than {:.0}% of the time in this history.", c["bars"], 100.0 * c["now_above"].as_f64().unwrap_or(0.0)),
            None => "The history is too short to say whether this is much.".into(),
        },
        "next": decayed[r.len()], "cone": cone, "share_of_gaps": gaps, "notes": notes,
        "estimators": (0..5).map(|k| json!({ "name": WAYS[k].1, "latest": latest[k], "whole": whole[k] })).collect::<Vec<_>>(),
    });
    let mut lines: Vec<(&str, Vec<f64>)> = (0..5).map(|k| (WAYS[k].0, rolled.iter().map(|v| v[k]).collect())).collect();
    // What was expected of row i is made of the returns before it.
    lines.push(("ewma", decayed[w - 1..r.len()].to_vec()));
    data.chart(&mut out, "history", w, &lines.iter().map(|l| (l.0, l.1.as_slice())).collect::<Vec<_>>());
    Ok(out)
}

/// How high volatility has been over each length of time, and where it is now
/// (Burghardt and Lane, 1990).
pub fn cone(r: &[f64], per_year: f64) -> Vec<Value> {
    [5, 10, 21, 42, 63, 126, 252]
        .into_iter()
        .filter(|w| r.len() >= 2 * w)
        .map(|w| {
            let v: Vec<f64> = r.windows(w).map(|x| (var(x) * per_year).sqrt()).collect();
            let now = v[v.len() - 1];
            json!({
                "bars": w, "min": quantile(&v, 0.0), "q10": quantile(&v, 0.1), "q25": quantile(&v, 0.25), "median": quantile(&v, 0.5),
                "q75": quantile(&v, 0.75), "q90": quantile(&v, 0.9), "max": quantile(&v, 1.0), "now": now,
                "now_above": v.iter().filter(|x| **x < now).count() as f64 / v.len() as f64,
            })
        })
        .collect()
}

// ---- GARCH -----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Bollerslev (1986): h' = ω + α·e² + β·h
    Garch,
    /// Glosten, Jagannathan and Runkle (1993): γ more after a fall
    Gjr,
    /// Nelson (1991): ln h' = ω + β·ln h + α(|z| − E|z|) + γ·z
    Egarch,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub mu: f64,
    pub omega: f64,
    pub alpha: f64,
    pub gamma: f64,
    pub beta: f64,
    /// Degrees of the Student's t; infinite for the normal.
    pub nu: f64,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Garch => "garch",
            Kind::Gjr => "gjr_garch",
            Kind::Egarch => "egarch",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Garch => "GARCH",
            Kind::Gjr => "GJR-GARCH",
            Kind::Egarch => "EGARCH",
        }
    }

    pub fn persistence(self, p: &Params) -> f64 {
        match self {
            Kind::Garch => p.alpha + p.beta,
            Kind::Gjr => p.alpha + p.gamma / 2.0 + p.beta,
            Kind::Egarch => p.beta,
        }
    }

    /// The next variance, after a surprise `e` where `h` was expected. `size`
    /// is E|z|, which EGARCH takes off.
    pub fn next(self, p: &Params, h: f64, e: f64, size: f64) -> f64 {
        match self {
            Kind::Garch => p.omega + p.alpha * e * e + p.beta * h,
            Kind::Gjr => p.omega + (p.alpha + if e < 0.0 { p.gamma } else { 0.0 }) * e * e + p.beta * h,
            Kind::Egarch => {
                let z = e / h.sqrt();
                (p.omega + p.beta * h.ln() + p.alpha * (z.abs() - size) + p.gamma * z).exp()
            }
        }
    }

    /// What it settles to; for EGARCH the middle, not the mean, of the variance.
    fn settled(self, p: &Params) -> f64 {
        match self {
            Kind::Egarch => (p.omega / (1.0 - p.beta)).exp(),
            _ => p.omega / (1.0 - self.persistence(p)),
        }
    }
}

/// E|z| of a Student's t of variance 1, or of the normal.
fn mean_size(nu: f64) -> f64 {
    if nu.is_infinite() {
        return (2.0 / PI).sqrt();
    }
    2.0 * (nu - 2.0).sqrt() * (ln_gamma((nu + 1.0) / 2.0) - ln_gamma(nu / 2.0)).exp() / ((nu - 1.0) * PI.sqrt())
}

/// Variance expected at each row, and one more for the row to come.
pub fn filter(kind: Kind, p: &Params, x: &[f64], start: f64) -> Vec<f64> {
    let size = mean_size(p.nu);
    let mut h = start;
    let mut out = vec![h];
    for v in x {
        h = kind.next(p, h, v - p.mu, size);
        out.push(h);
    }
    out
}

/// Negative log-likelihood; NaN outside what is allowed.
pub fn unlikely(kind: Kind, p: &Params, x: &[f64], start: f64) -> f64 {
    let bad = match kind {
        Kind::Egarch => p.beta.abs() >= 1.0,
        _ => p.omega <= 0.0 || p.alpha < 0.0 || p.alpha + p.gamma < 0.0 || p.beta < 0.0 || kind.persistence(p) >= 1.0,
    };
    if bad || p.nu <= 2.0 {
        return f64::NAN;
    }
    let size = mean_size(p.nu);
    let normal = p.nu.is_infinite();
    let (mut h, mut sum) = (start, 0.0);
    for v in x {
        let e = v - p.mu;
        sum += h.ln() + if normal { e * e / h } else { (p.nu + 1.0) * (e * e / (h * (p.nu - 2.0))).ln_1p() };
        h = kind.next(p, h, e, size);
    }
    let each = if normal {
        0.5 * (2.0 * PI).ln()
    } else {
        ln_gamma(p.nu / 2.0) - ln_gamma((p.nu + 1.0) / 2.0) + 0.5 * (PI * (p.nu - 2.0)).ln()
    };
    0.5 * sum + each * x.len() as f64
}

pub struct Fit {
    pub kind: Kind,
    pub p: Params,
    pub loglik: f64,
    /// Free numbers in it.
    pub k: usize,
    pub start: f64,
}

/// Greatest likelihood by Nelder and Mead, over numbers that can't leave what
/// is allowed: the long-run variance, the persistence, and how it is shared.
pub fn fit(kind: Kind, x: &[f64], students: bool) -> Res<Fit> {
    need(x.len(), 100, "a GARCH fit")?;
    moves(x, "the return")?;
    in_time()?;
    let (m, start) = (mean(x), autocov(x, 0));
    let s = start.sqrt();
    let build = |u: &[f64]| -> Params {
        let nu = if students { 2.05 + u[u.len() - 1].exp() } else { f64::INFINITY };
        let (mu, long) = (m + u[0] * s, start * u[1].exp());
        if kind == Kind::Egarch {
            let beta = u[2].tanh();
            return Params { mu, omega: (1.0 - beta) * long.ln(), alpha: u[3], gamma: u[4], beta, nu };
        }
        let all = 0.9999 * sigmoid(u[2]);
        let news = all * sigmoid(u[3]);
        let up = if kind == Kind::Gjr { 2.0 * news * sigmoid(u[4]) } else { news };
        Params { mu, omega: long * (1.0 - all), alpha: up, gamma: 2.0 * (news - up), beta: all - news, nu }
    };
    let mut best: Option<(Vec<f64>, f64)> = None;
    for (all, news) in [(0.97, 0.08), (0.85, 0.2)] {
        let mut u = match kind {
            Kind::Garch => vec![0.0, 0.0, logit(all), logit(news)],
            Kind::Gjr => vec![0.0, 0.0, logit(all), logit(news), -0.3],
            Kind::Egarch => vec![0.0, 0.0, f64::atanh(all), 2.0 * news, -0.02],
        };
        if students {
            u.push(6.0_f64.ln());
        }
        let found = minimise(|u| unlikely(kind, &build(u), x, start), &u, 0.2, 500);
        if best.as_ref().is_none_or(|b| found.1 < b.1) {
            best = Some(found);
        }
    }
    let (u, low) = best.filter(|b| b.1.is_finite()).ok_or("no GARCH model fits these returns")?;
    Ok(Fit { kind, p: build(&u), loglik: -low, k: u.len(), start })
}

impl Fit {
    /// Errors of the numbers as published, by the curvature at the top.
    fn errors(&self, x: &[f64]) -> Vec<(&'static str, f64, f64)> {
        let p = self.p;
        let mut names = vec!["mu", "omega", "alpha"];
        let mut at = vec![p.mu, p.omega, p.alpha];
        if self.kind != Kind::Garch {
            names.push("gamma");
            at.push(p.gamma);
        }
        names.push("beta");
        at.push(p.beta);
        if p.nu.is_finite() {
            names.push("nu");
            at.push(p.nu);
        }
        let step: Vec<f64> = names
            .iter()
            .zip(&at)
            .map(|(n, v)| if *n == "mu" { 1e-3 * self.start.sqrt() } else { 1e-3 * v.abs().max(1e-3 * f64::from(*n != "omega")) })
            .collect();
        let kind = self.kind;
        let read = |v: &[f64]| {
            let get = |name| names.iter().position(|n| *n == name).map(|i| v[i]);
            Params { mu: v[0], omega: v[1], alpha: v[2], gamma: get("gamma").unwrap_or(0.0), beta: get("beta").unwrap_or(0.0), nu: get("nu").unwrap_or(f64::INFINITY) }
        };
        let se = curvature_errors(|v| unlikely(kind, &read(v), x, self.start), &at, &step);
        names.iter().zip(at).zip(se).map(|((n, v), e)| (*n, v, e)).collect()
    }

    /// Variance expected of each of the next `ahead` rows. EGARCH has no closed
    /// form past the first, so its paths are drawn.
    pub fn ahead(&self, x: &[f64], ahead: usize, seed: u64) -> Vec<f64> {
        let h = *filter(self.kind, &self.p, x, self.start).last().unwrap_or(&self.start);
        if self.kind != Kind::Egarch {
            let (long, all) = (self.kind.settled(&self.p), self.kind.persistence(&self.p));
            return (0..ahead).map(|k| long + all.powi(k as i32) * (h - long)).collect();
        }
        const PATHS: usize = 2_000;
        let size = mean_size(self.p.nu);
        let mut rng = Rng::new(seed);
        let mut sum = vec![0.0; ahead];
        for _ in 0..PATHS {
            let mut h = h;
            for s in &mut sum {
                *s += h / PATHS as f64;
                h = self.kind.next(&self.p, h, h.sqrt() * draw(&mut rng, self.p.nu), size);
            }
        }
        sum
    }
}

/// A normal, or a Student's t brought to variance 1: Bailey's polar way (1994).
fn draw(rng: &mut Rng, nu: f64) -> f64 {
    if nu.is_infinite() {
        return rng.normal();
    }
    loop {
        let (u, v) = (2.0 * rng.unit() - 1.0, 2.0 * rng.unit() - 1.0);
        let w = u * u + v * v;
        if w > 0.0 && w < 1.0 {
            return u * ((nu - 2.0) * (w.powf(-2.0 / nu) - 1.0) / w).sqrt();
        }
    }
}

#[derive(Deserialize)]
struct GarchRequest {
    model: String,
    distribution: String,
    ahead: usize,
    per_year: f64,
    seed: u64,
}

pub fn garch_request(data: &Data, o: Value) -> Res<Value> {
    let o: GarchRequest = options(o)?;
    let x = data.returns()?;
    need(x.len(), 100, "a GARCH fit")?;
    moves(&x, "the return")?;
    let students = o.distribution == "student";
    let kinds: Vec<Kind> = [Kind::Garch, Kind::Gjr, Kind::Egarch].into_iter().filter(|k| o.model == "all" || o.model == k.name()).collect();
    afford((kinds.len() * x.len()) as f64 * if students { 180_000.0 } else { 110_000.0 })?;
    let n = x.len() as f64;
    let year = |v: f64| (v * o.per_year).sqrt();
    // The last third is kept back to see whether the model foretells anything.
    let cut = x.len() * 7 / 10;
    let (mut rows, mut parameters, mut lines, mut foretell) = (vec![], vec![], vec![], vec![]);
    let mut ahead = json!({ "step": (1..=o.ahead).collect::<Vec<_>>() });
    let mut best = (f64::INFINITY, 0);
    for (i, kind) in kinds.iter().enumerate() {
        let f = fit(*kind, &x, students)?;
        let h = filter(*kind, &f.p, &x, f.start);
        let z: Vec<f64> = x.iter().zip(&h).map(|(v, h)| ((v - f.p.mu) / h.sqrt()).powi(2)).collect();
        let next = f.ahead(&x, o.ahead, o.seed);
        let all = kind.persistence(&f.p);
        let bic = f.k as f64 * n.ln() - 2.0 * f.loglik;
        if bic < best.0 {
            best = (bic, i);
        }
        let mut row = json!({
            "model": kind.label(), "next": year(next[0]), "long_run": year(kind.settled(&f.p)), "over_horizon": next.iter().sum::<f64>().sqrt(),
            "persistence": all, "half_life": 0.5_f64.ln() / all.abs().ln(), "bic": bic, "aic": 2.0 * f.k as f64 - 2.0 * f.loglik, "loglik": f.loglik,
            "clustering_left_p": ljung_box(&z, 10, 0).p,
        });
        if x.len() >= 400 {
            if let Ok(j) = judge(*kind, &x, cut, students) {
                (row["gain_on_ewma"], row["gain_on_ewma_p"]) = (json!(j.0 .0), json!(j.0 .1));
                (row["gain_on_constant"], row["gain_on_constant_p"]) = (json!(j.1 .0), json!(j.1 .1));
                if j.1 .1 < 0.05 {
                    foretell.push(kind.label());
                }
            }
        }
        rows.push(row);
        parameters.extend(f.errors(&x).into_iter().map(|(name, v, e)| json!({ "model": kind.label(), "name": name, "value": v, "se": e, "t": v / e })));
        ahead[kind.name()] = series(&next.iter().map(|v| year(*v)).collect::<Vec<_>>());
        lines.push((kind.name(), h.iter().map(|v| year(*v)).collect::<Vec<f64>>()));
    }
    let flat = -n / 2.0 * ((2.0 * PI * autocov(&x, 0)).ln() + 1.0);
    let flat_bic = 2.0 * n.ln() - 2.0 * flat;
    let mut reading = vec![if flat_bic <= best.0 {
        "Constant volatility fits as well as any of these: there is no sign that it changes.".to_string()
    } else {
        format!("Volatility changes over time; {} fits best for its size.", kinds[best.1].label())
    }];
    if x.len() < 400 {
        reading.push("With fewer than 400 returns nothing was kept back, so the forecasts are untested.".into());
    } else if foretell.is_empty() {
        reading.push("On returns kept back, no model foretold the size of moves better than a constant.".into());
    } else {
        reading.push(format!("On returns kept back, {} foretold the size of moves better than a constant.", foretell.join(", ")));
    }
    let mut out = json!({
        "reading": reading, "n": x.len(), "models": rows, "parameters": parameters, "ahead": ahead,
        "constant": { "volatility": year(autocov(&x, 0)), "bic": flat_bic },
        "notes": ["The line of past volatility uses parameters fitted on the whole history. Only the gains on returns kept back are an honest trial: those fits saw the first 70% alone."],
    });
    // One value more than there are returns: what is expected of the next.
    data.chart(&mut out, "history", usize::from(data.priced()), &lines.iter().map(|l| (l.0, l.1.as_slice())).collect::<Vec<_>>());
    Ok(out)
}

/// Average gain, and the chance of one so good by luck.
type Gain = (f64, f64);

/// Fitted on the first part, does the model foretell the squares of the rest
/// better than the decay, and than no change at all? By QLIKE, which Patton
/// (2011) shows isn't misled by how noisy a square is.
fn judge(kind: Kind, x: &[f64], cut: usize, students: bool) -> Res<(Gain, Gain)> {
    let f = fit(kind, &x[..cut], students)?;
    let h = filter(kind, &f.p, x, f.start);
    let d = ewma(x, 0.94);
    let loss = |h: &dyn Fn(usize) -> f64| -> Vec<f64> { (cut..x.len()).map(|t| h(t).ln() + (x[t] - f.p.mu).powi(2) / h(t)).collect() };
    let own = loss(&|t| h[t]);
    let against = |other: Vec<f64>| {
        let gain: Vec<f64> = other.iter().zip(&own).map(|(a, b)| a - b).collect();
        (mean(&gain), better_chance(&gain, nw_lags(gain.len())))
    };
    Ok((against(loss(&|t| d[t])), against(loss(&|_| f.start))))
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    /// Bars of a price that moves in `steps` small steps a day, with no gaps.
    fn walk(seed: u64, days: usize, steps: usize, s: f64) -> Vec<Bar> {
        let mut r = Rng::new(seed);
        let mut p = 100.0_f64;
        (0..days)
            .map(|_| {
                let o = p;
                let (mut h, mut l) = (p, p);
                for _ in 0..steps {
                    p *= (s / (steps as f64).sqrt() * r.normal()).exp();
                    (h, l) = (h.max(p), l.min(p));
                }
                Bar { t: f64::NAN, o, h, l, c: p, v: 1.0 }
            })
            .collect()
    }

    #[test]
    fn every_estimator_finds_the_volatility_put_in() {
        let v = variances(&walk(1, 1_500, 200, 0.02)).map(f64::sqrt);
        near(v[0], 0.02, 0.001);
        // Seen only at 200 moments a day, the range misses a little of the true one.
        v[1..].iter().for_each(|x| near(*x, 0.0193, 0.0009));
        // By hand: open 100, high 110, low 95, close 105, after a close of 100.
        let b = |o, h, l, c| Bar { t: 0.0, o, h, l, c, v: 0.0 };
        let v = variances(&[b(100., 100., 100., 100.), b(100., 110., 95., 105.), b(105., 105., 105., 105.)]);
        let hl = (110f64 / 95.0).ln();
        near(v[1], hl * hl / (4.0 * LN_2) / 2.0, 1e-15);
        near(v[2], (0.5 * hl * hl - (2.0 * LN_2 - 1.0) * 1.05f64.ln().powi(2)) / 2.0, 1e-15);
        near(v[3], ((110f64 / 105.0).ln() * 1.1f64.ln() + (95f64 / 105.0).ln() * 0.95f64.ln()) / 2.0, 1e-15);
    }

    #[test]
    fn decay_by_hand_and_blind_to_the_future() {
        let r = normals(2, 60);
        let h = ewma(&r, 0.9);
        near(h[21], 0.9 * h[20] + 0.1 * r[20] * r[20], 1e-15);
        let mut other = r.clone();
        other[40..].iter_mut().for_each(|v| *v *= 9.0);
        let g = ewma(&other, 0.9);
        assert!(g[20..=40] == h[20..=40] && g[41] != h[41]);
    }

    fn made(kind: Kind, p: &Params, seed: u64, n: usize) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        let size = mean_size(p.nu);
        let mut h = kind.settled(p);
        (0..n + 200)
            .map(|_| {
                let e = h.sqrt() * draw(&mut rng, p.nu);
                h = kind.next(p, h, e, size);
                p.mu + e
            })
            .skip(200)
            .collect()
    }

    const TRUE: Params = Params { mu: 0.0005, omega: 2e-6, alpha: 0.08, gamma: 0.0, beta: 0.9, nu: f64::INFINITY };

    #[test]
    fn garch_is_recovered() {
        let x = made(Kind::Garch, &TRUE, 3, 4_000);
        let f = fit(Kind::Garch, &x, false).unwrap();
        near(f.p.alpha, 0.08, 0.02);
        near(f.p.beta, 0.90, 0.03);
        near(Kind::Garch.settled(&f.p).sqrt(), 0.01, 0.001);
        // Nothing nearby is likelier, and the truth isn't either.
        let best = unlikely(Kind::Garch, &f.p, &x, f.start);
        assert!(best <= unlikely(Kind::Garch, &TRUE, &x, f.start));
        for (a, b) in [(0.003, 0.0), (-0.003, 0.0), (0.0, 0.004), (0.0, -0.004)] {
            let p = Params { alpha: f.p.alpha + a, beta: f.p.beta + b, ..f.p };
            assert!(!(unlikely(Kind::Garch, &p, &x, f.start) < best));
        }
        // The truth lies within three errors of what was found.
        for (name, v, se) in f.errors(&x) {
            let truth = match name { "mu" => 0.0005, "omega" => 2e-6, "alpha" => 0.08, _ => 0.9 };
            assert!(se > 0.0 && (v - truth).abs() < 3.0 * se, "{name}: {v} ± {se}");
        }
        // Forecasts go to the long run by the persistence.
        let a = f.ahead(&x, 400, 1);
        let long = Kind::Garch.settled(&f.p);
        near((a[1] - long) / (a[0] - long), f.p.alpha + f.p.beta, 1e-9);
        assert!((a[399] - long).abs() < (a[0] - long).abs());
    }

    #[test]
    fn falls_that_weigh_more_are_recovered() {
        let p = Params { alpha: 0.03, gamma: 0.1, beta: 0.88, omega: 3e-6, ..TRUE };
        let f = fit(Kind::Gjr, &made(Kind::Gjr, &p, 4, 4_000), false).unwrap();
        near(f.p.gamma, 0.1, 0.04);
        near(f.p.beta, 0.88, 0.04);
        let p = Params { omega: -0.02 * 9.2, alpha: 0.15, gamma: -0.08, beta: 0.98, ..TRUE };
        let x = made(Kind::Egarch, &p, 5, 4_000);
        let f = fit(Kind::Egarch, &x, false).unwrap();
        near(f.p.alpha, 0.15, 0.05);
        near(f.p.gamma, -0.08, 0.03);
        near(f.p.beta, 0.98, 0.015);
        // One step ahead needs no drawing.
        near(f.ahead(&x, 3, 1)[0] / filter(f.kind, &f.p, &x, f.start)[4_000], 1.0, 1e-9);
    }

    #[test]
    fn a_students_t_is_told_from_the_normal() {
        let p = Params { nu: 5.0, ..TRUE };
        let x = made(Kind::Garch, &p, 6, 3_000);
        near(stdev(&x), 0.01, 0.002);
        let (t, n) = (fit(Kind::Garch, &x, true).unwrap(), fit(Kind::Garch, &x, false).unwrap());
        near(t.p.nu, 5.0, 1.5);
        assert!(t.loglik > n.loglik + 20.0);
        // With many degrees the t is the normal.
        let wide = Params { nu: 1e6, ..TRUE };
        near(unlikely(Kind::Garch, &wide, &x, 1e-4) / unlikely(Kind::Garch, &TRUE, &x, 1e-4), 1.0, 1e-4);
        near(mean_size(1e6), (2.0 / PI).sqrt(), 1e-5);
    }

    #[test]
    fn expected_variances_know_only_the_past() {
        let x = made(Kind::Garch, &TRUE, 7, 500);
        let mut other = x.clone();
        other[300..].iter_mut().for_each(|v| *v *= -5.0);
        for kind in [Kind::Garch, Kind::Gjr, Kind::Egarch] {
            let p = if kind == Kind::Egarch { Params { omega: -0.2, beta: 0.98, ..TRUE } } else { TRUE };
            let (a, b) = (filter(kind, &p, &x, 1e-4), filter(kind, &p, &other, 1e-4));
            assert!(a[..=300] == b[..=300] && a[301] != b[301]);
        }
    }
}
