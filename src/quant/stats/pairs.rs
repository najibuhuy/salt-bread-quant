//! Two or more markets together: cointegration, mean reversion, a hedge ratio
//! that moves, who leads whom.

use super::super::math::*;
use super::data::{log_returns, Data};
use super::hypothesis::{corrected, dickey_fuller, mackinnon_crit, mackinnon_p, options, schwert, Trend};
use super::regression::{ols, with_constant, Ols};
use super::util::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// An Ornstein-Uhlenbeck process fitted by its exact step, x(t+1) = a + φ·x(t)
/// + noise (Vasicek, 1977). Null where the series doesn't come back.
#[derive(Debug, Serialize)]
pub struct Reversion {
    pub half_life: f64,
    pub speed: f64,
    pub mean: f64,
    /// Spread it settles to around its mean.
    pub stdev: f64,
    pub phi: f64,
}

pub fn reversion(x: &[f64]) -> Res<Reversion> {
    need(x.len(), 20, "mean reversion")?;
    moves(x, "the series")?;
    let n = x.len() - 1;
    let fit = ols(&with_constant(&[x[..n].to_vec()]), &x[1..])?;
    let phi = fit.b[1];
    let speed = if phi > 0.0 && phi < 1.0 { -phi.ln() } else { f64::NAN };
    Ok(Reversion {
        half_life: 2.0_f64.ln() / speed,
        speed,
        mean: if phi < 1.0 { fit.b[0] / (1.0 - phi) } else { f64::NAN },
        stdev: fit.sigma / (1.0 - phi * phi).sqrt(),
        phi,
    })
}

pub struct Pair {
    pub fit: Ols,
    pub stat: f64,
    pub p: f64,
    pub lags: usize,
    pub crit: [f64; 3],
}

/// Engle and Granger (1987): is what is left of y on the others stationary?
/// The chance is MacKinnon's for so many series, since the fit already made
/// what is left look as steady as it can.
pub fn engle_granger(y: &[f64], x: &[Vec<f64>]) -> Res<Pair> {
    let fit = ols(&with_constant(x), y)?;
    if fit.r2 > 1.0 - 1e-12 {
        return Err("one series is an exact multiple of the others".into());
    }
    let (stat, lags, n) = dickey_fuller(&fit.resid, Trend::None, schwert(y.len()))?;
    let series = x.len() + 1;
    Ok(Pair { stat, p: mackinnon_p(stat, Trend::Constant, series), lags, crit: mackinnon_crit(Trend::Constant, series, n), fit })
}

/// How far each value is from the mean of the `window` that ends with it.
pub fn trailing_z(x: &[f64], window: usize) -> Vec<f64> {
    (0..x.len())
        .map(|i| {
            if i + 1 < window {
                return f64::NAN;
            }
            let w = &x[i + 1 - window..=i];
            (x[i] - mean(w)) / stdev(w)
        })
        .collect()
}

pub struct Johansen {
    pub values: Vec<f64>,
    /// Weights of the steadiest mix, the first being 1.
    pub weights: Vec<f64>,
    pub trace: Vec<f64>,
}

/// Trace test of Johansen (1991) with a constant left free, so the series may
/// drift.
pub fn johansen(x: &[Vec<f64>], lags: usize) -> Res<Johansen> {
    let k = x.len();
    let n = x[0].len();
    need(n, 20 + (lags + 2) * k * 2, "the Johansen test")?;
    let d: Vec<Vec<f64>> = x.iter().map(|s| diff(s)).collect();
    let rows = n - 1 - lags;
    let base = basis(&Mat::new(rows, 1 + k * lags, |i, j| if j == 0 { 1.0 } else { d[(j - 1) % k][i + lags - 1 - (j - 1) / k] }));
    let rest = |s: &[f64]| project_out(&base, &s[lags..lags + rows]);
    let r0: Vec<Vec<f64>> = d.iter().map(|s| rest(s)).collect();
    let r1: Vec<Vec<f64>> = x.iter().map(|s| rest(s)).collect();
    let s = |a: &[Vec<f64>], b: &[Vec<f64>]| Mat::new(k, k, |i, j| dot(&a[i], &b[j]) / rows as f64);
    let tied = || "the series are exact mixes of one another".to_string();
    // S10·S00⁻¹·S01·v = λ·S11·v, made symmetric by the root of S11.
    let l = s(&r1, &r1).cholesky().ok_or_else(tied)?;
    let back = l.inverse().ok_or_else(tied)?;
    let s01 = s(&r0, &r1);
    let mid = s01.t().mul(&s(&r0, &r0).solve_mat(&s01).ok_or_else(tied)?);
    let whole = back.mul(&mid).mul(&back.t());
    let even = Mat::new(k, k, |i, j| 0.5 * (whole[(i, j)] + whole[(j, i)]));
    let (values, v) = even.eigen();
    let first = back.t().apply(&v.col(0));
    let values: Vec<f64> = values.iter().map(|l| l.clamp(0.0, 1.0 - 1e-12)).collect();
    let trace = (0..k).map(|r| -(rows as f64) * values[r..].iter().map(|l| (-l).ln_1p()).sum::<f64>()).collect();
    Ok(Johansen { values, trace, weights: first.iter().map(|w| w / first[0]).collect() })
}

/// 90, 95 and 99% points of the trace with a constant, for one to six series
/// less those already tied: MacKinnon, Haug and Michelis (1999).
pub const TRACE: [[f64; 3]; 6] = [
    [2.7055, 3.8415, 6.6349],
    [13.4294, 15.4943, 19.9349],
    [27.0669, 29.7961, 35.4628],
    [44.4929, 47.8545, 54.6815],
    [65.8202, 69.8189, 77.8202],
    [91.1090, 95.7542, 104.9637],
];

pub struct Moving {
    /// Hedge ratio and constant after seeing each row; NaN before the start.
    pub beta: Vec<f64>,
    pub alpha: Vec<f64>,
    /// Surprise at each row over the size expected of it, from earlier rows only.
    pub z: Vec<f64>,
    pub loglik: f64,
}

/// Rows that set the filter off.
const WARM: usize = 30;

/// y = α + β·x where both wander: Kalman's (1960) filter. `delta` is how much
/// they may move at a step, as a share of the noise in y. Started by least
/// squares on the first rows, so a row's figures come from it and those before.
pub fn moving_hedge(y: &[f64], x: &[f64], delta: f64) -> Res<Moving> {
    need(y.len(), WARM + 20, "a moving hedge ratio")?;
    // Measured from the first x, or the constant and the ratio pull together.
    let from = x[0];
    let c: Vec<f64> = x.iter().map(|v| v - from).collect();
    let start = ols(&with_constant(&[c[..WARM].to_vec()]), &y[..WARM])?;
    let wide = dot(&c[..WARM], &c[..WARM]) / WARM as f64;
    let (mut a, mut b) = (start.b[0], start.b[1]);
    let (mut paa, mut pab, mut pbb) = (start.inv[(0, 0)], start.inv[(0, 1)], start.inv[(1, 1)]);
    let mut out = Moving { beta: vec![f64::NAN; WARM], alpha: vec![f64::NAN; WARM], z: vec![f64::NAN; WARM], loglik: 0.0 };
    // Everything is in units of the noise of y, which is learnt on the way.
    let (mut sum, mut count) = (start.rss, (WARM - 2) as f64);
    let (mut logs, mut squares) = (0.0, 0.0);
    for t in WARM..y.len() {
        paa += delta;
        pbb += delta / wide;
        let h = c[t];
        let (ka, kb) = (paa + h * pab, pab + h * pbb);
        let f = 1.0 + ka + h * kb;
        let e = y[t] - a - b * h;
        out.z.push(e / (f * sum / count).sqrt());
        a += ka / f * e;
        b += kb / f * e;
        (paa, pab, pbb) = (paa - ka * ka / f, pab - ka * kb / f, pbb - kb * kb / f);
        sum += e * e / f;
        count += 1.0;
        logs += f.ln();
        squares += e * e / f;
        out.beta.push(b);
        out.alpha.push(a - b * from);
    }
    let n = (y.len() - WARM) as f64;
    out.loglik = -0.5 * (n * (squares / n).ln() + logs);
    Ok(out)
}

/// The step that makes the series likeliest, over a grid.
pub fn likeliest_delta(y: &[f64], x: &[f64]) -> Res<f64> {
    let mut best = (f64::NEG_INFINITY, 1e-4);
    for i in 0..=16 {
        let delta = 10f64.powf(-8.0 + 0.5 * i as f64);
        let l = moving_hedge(y, x, delta)?.loglik;
        if l > best.0 {
            best = (l, delta);
        }
    }
    Ok(best.1)
}

/// Granger (1969): do past values of x help to tell y, given y's own past?
pub fn granger(y: &[f64], x: &[f64], lags: usize) -> Res<(f64, f64)> {
    need(y.len(), 4 * lags + 15, "Granger's test")?;
    let n = y.len() - lags;
    let rows = Mat::new(n, 1 + 2 * lags, |i, j| match j {
        0 => 1.0,
        _ if j <= lags => y[i + lags - j],
        _ => x[i + 2 * lags - j],
    });
    let rss = nested_rss(&rows, &y[lags..]);
    let (short, long) = (rss[lags], rss[2 * lags]);
    let (a, b) = (lags as f64, (n - 1 - 2 * lags) as f64);
    let f = (short - long) / a / (long / b);
    Ok((f, f_above(f, a, b)))
}

/// Correlation of y with x `k` steps earlier, for k from −`most` to `most`:
/// high above 0 means x leads.
pub fn lead_lag(x: &[f64], y: &[f64], most: usize) -> Vec<(i64, f64)> {
    let n = x.len();
    let m = most as i64;
    (-m..=m)
        .map(|k| {
            let s = k.unsigned_abs() as usize;
            (k, if k >= 0 { corr(&x[..n - s], &y[s..]) } else { corr(&x[s..], &y[..n - s]) })
        })
        .collect()
}

// ---- requests --------------------------------------------------------------

#[derive(Deserialize)]
struct Cointegration {
    log: bool,
    z_window: usize,
    johansen_lags: usize,
    delta: Option<f64>,
}

pub fn cointegration(data: &Data, o: Value) -> Res<Value> {
    let o: Cointegration = options(o)?;
    let a = data.need_assets(2)?;
    if a.len() > 6 {
        return Err("at most 6 markets: the published tables stop there".into());
    }
    let x: Vec<Vec<f64>> = a.iter().map(|a| a.closes.iter().map(|c| if o.log { c.ln() } else { *c }).collect()).collect();
    let n = x[0].len();
    need(n, 60, "cointegration")?;
    a.iter().zip(&x).try_for_each(|(a, x)| moves(x, &format!("'{}'", a.id)))?;
    let pair = engle_granger(&x[0], &x[1..])?;
    let spread = &pair.fit.resid;
    let z = trailing_z(spread, o.z_window.min(n / 2).max(5));
    let turn = reversion(spread).ok();
    let test = |name: String, p: &Pair| json!({ "test": name, "stat": p.stat, "p": p.p, "crit_5": p.crit[1], "lags": p.lags });
    let mut tests = vec![test(format!("{} explained by the rest", a[0].id), &pair)];
    // The answer can depend on which one is explained.
    if let Some(t) = (a.len() == 2).then(|| engle_granger(&x[1], &x[..1]).ok()).flatten() {
        tests.push(test(format!("{} explained by {}", a[1].id, a[0].id), &t));
    }
    let mut reading = vec![if pair.p < 0.05 {
        format!("The spread keeps coming back to its average, more than luck allows ({}).", chance(pair.p))
    } else {
        format!("No evidence that the spread comes back ({}): trading it is a bet, not a tested relation.", chance(pair.p))
    }];
    let mut notes = vec!["The hedge ratios are fitted on the whole history, so the past spread knows its own future. The moving ratio doesn't, once its step is given.".to_string()];
    let mut out = json!({
        "n": n, "tests": tests, "explained": pair.fit.r2, "constant": pair.fit.b[0],
        "hedge": a[1..].iter().zip(&pair.fit.b[1..]).map(|(a, b)| json!({ "id": a.id, "ratio": b })).collect::<Vec<_>>(),
        "latest_z": z.last(), "latest_z_whole": spread.last().map(|s| s / stdev(spread)), "reversion": turn,
    });
    match johansen(&x, o.johansen_lags) {
        Ok(j) => {
            let limit = |r: usize| TRACE[a.len() - r - 1];
            let rank = (0..a.len()).take_while(|&r| j.trace[r] > limit(r)[1]).count();
            reading.push(match rank {
                0 => "Johansen's test finds no relation that holds them together.".into(),
                r if r == a.len() => "Johansen's test finds each market steady by itself, which prices seldom are: check the data.".into(),
                r => format!("Johansen's test finds {r} relation{} that hold{} them together.", if r == 1 { "" } else { "s" }, if r == 1 { "s" } else { "" }),
            });
            out["relations"] = json!(rank);
            out["johansen"] = json!((0..a.len()).map(|r| json!({ "at_most": r, "trace": j.trace[r], "crit_90": limit(r)[0], "crit_95": limit(r)[1],
                "crit_99": limit(r)[2], "rejected": j.trace[r] > limit(r)[1], "eigenvalue": j.values[r] })).collect::<Vec<_>>());
            out["mix"] = json!(a.iter().zip(&j.weights).map(|(a, w)| json!({ "id": a.id, "weight": w })).collect::<Vec<_>>());
            notes.push("The last line of Johansen's table supposes that prices drift; without drift it rejects somewhat too often.".into());
        }
        Err(e) => notes.push(format!("Johansen's test was left out: {e}.")),
    }
    let mut moving = None;
    if a.len() == 2 {
        let delta = o.delta.map_or_else(|| likeliest_delta(&x[0], &x[1]), Ok)?;
        moving = moving_hedge(&x[0], &x[1], delta).ok();
        if let Some(m) = &moving {
            out["moving"] = json!({ "delta": delta, "ratio": m.beta.last(), "z": m.z.last() });
        }
        if o.delta.is_none() {
            notes.push("The step of the moving ratio was chosen to make the whole history likeliest.".into());
        }
    }
    let mut lines: Vec<(&str, &[f64])> = vec![("spread", spread), ("z", &z)];
    if let Some(m) = &moving {
        lines.extend([("ratio", m.beta.as_slice()), ("moving_z", m.z.as_slice())]);
    }
    data.chart(&mut out, "history", 0, &lines);
    out["reading"] = json!(reading);
    out["notes"] = json!(notes);
    Ok(out)
}

#[derive(Deserialize)]
struct Lags {
    lags: usize,
}

/// Every pair costs a test, so this many markets at most.
const FEW: usize = 10;

fn few(data: &Data) -> Res<Vec<(&str, Vec<f64>)>> {
    let a = data.need_assets(2)?;
    if a.len() > FEW {
        return Err(format!("at most {FEW} markets here"));
    }
    let r: Vec<(&str, Vec<f64>)> = a.iter().map(|a| (a.id.as_str(), log_returns(&a.closes))).collect();
    r.iter().try_for_each(|(id, r)| moves(r, &format!("the return of '{id}'")))?;
    Ok(r)
}

const HOURS: &str = "Markets that close at different hours seem to lead one another without any real lead.";

pub fn granger_request(data: &Data, o: Value) -> Res<Value> {
    let o: Lags = options(o)?;
    let r = few(data)?;
    let mut found = vec![];
    for (from, x) in &r {
        for (to, y) in r.iter().filter(|(id, _)| id != from) {
            let (f, p) = granger(y, x, o.lags)?;
            found.push((from, to, f, p));
        }
    }
    let [_, holm, _] = corrected(&found.iter().map(|f| if f.3.is_nan() { 1.0 } else { f.3 }).collect::<Vec<_>>());
    let helps: Vec<String> = found.iter().zip(&holm).filter(|(_, h)| **h < 0.05).map(|(f, _)| format!("{} for {}", f.0, f.1)).collect();
    Ok(json!({
        "reading": if helps.is_empty() { "No market's past returns improve a forecast of another.".to_string() }
            else { format!("Past returns that improve a forecast of another market: {}.", helps.join("; ")) },
        "n": r[0].1.len(),
        "tests": found.iter().zip(&holm).map(|((from, to, f, p), h)| json!({ "from": from, "to": to, "f": f, "p": p, "p_corrected": h, "helps": *h < 0.05 })).collect::<Vec<_>>(),
        "notes": ["This is about forecasting, not about one market causing the other.", HOURS],
    }))
}

pub fn lead_lag_request(data: &Data, o: Value) -> Res<Value> {
    let o: Lags = options(o)?;
    let r = few(data)?;
    let n = r[0].1.len();
    need(n, 3 * o.lags + 20, "a lead or lag")?;
    let tried = 2.0 * o.lags as f64 + 1.0;
    let (mut pairs, mut found, mut first) = (vec![], vec![], Value::Null);
    for i in 0..r.len() {
        for j in i + 1..r.len() {
            let all = lead_lag(&r[i].1, &r[j].1, o.lags);
            let Some(best) = all.iter().filter(|b| b.1.is_finite()).max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())) else { continue };
            let t = best.1 * ((n as f64 - 2.0) / (1.0 - best.1 * best.1)).sqrt();
            let p = (t_beyond(t, n as f64 - 2.0) * tried).min(1.0);
            let leader = if p >= 0.05 || best.0 == 0 { None } else { Some(if best.0 > 0 { r[i].0 } else { r[j].0 }) };
            if let Some(l) = leader {
                found.push(format!("{l} moves {} bars before {}", best.0.abs(), if best.0 > 0 { r[j].0 } else { r[i].0 }));
            }
            if first.is_null() {
                first = json!({ "lag": all.iter().map(|a| a.0).collect::<Vec<_>>(), "correlation": all.iter().map(|a| short(a.1)).collect::<Vec<_>>() });
            }
            pairs.push(json!({ "first": r[i].0, "second": r[j].0, "leader": leader, "best_lag": best.0, "best_correlation": best.1, "p_corrected": p, "same_time": all[o.lags].1 }));
        }
    }
    Ok(json!({
        "reading": if found.is_empty() { "No market leads another: they move together, or not at all.".to_string() } else { format!("{}.", found.join("; ")) },
        "pairs": pairs, "profile": first, "n": n, "band": 1.96 / (n as f64).sqrt(),
        "notes": ["A lag above 0 means the first market moves before the second.", HOURS],
    }))
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    #[test]
    fn half_life_of_a_known_process() {
        // φ = 0.9 halves a gap in ln 2 / −ln 0.9 = 6.58 steps, and settles to a
        // spread of 1/√(1−0.81) = 2.294.
        let r = reversion(&ar1(1, 5_000, 0.9)).unwrap();
        near(r.half_life, 6.58, 0.8);
        near(r.stdev, 2.294, 0.2);
        let never = reversion(&(0..100).map(|i| 1.05f64.powi(i)).collect::<Vec<_>>()).unwrap();
        assert!(never.half_life.is_nan() && never.phi > 1.0);
    }

    #[test]
    fn tied_and_untied_pairs() {
        let x = summed(&normals(3, 600));
        let y: Vec<f64> = ar1(4, 600, 0.5).iter().zip(&x).map(|(e, x)| 2.0 + 0.7 * x + e).collect();
        let p = engle_granger(&y, std::slice::from_ref(&x)).unwrap();
        near(p.fit.b[1], 0.7, 0.05);
        assert!(p.p < 0.001);
        // Walks with nothing to do with each other: rarely tied.
        let hits = (0..60)
            .filter(|s| engle_granger(&summed(&normals(100 + s, 250)), &[summed(&normals(900 + s, 250))]).unwrap().p < 0.05)
            .count();
        assert!(hits <= 9, "{hits} of 60");
        let j = johansen(&[y, x], 1).unwrap();
        assert!(j.trace[0] > TRACE[1][2] && j.trace[1] < TRACE[0][2]);
        near(j.weights[1], -0.7, 0.05);
    }

    #[test]
    fn johansens_trace_of_one_series_is_a_dickey_fuller_regression() {
        // With one series λ is the r² of the change on the level, so the
        // trace is −n·ln(1 − r²).
        let x = summed(&normals(8, 200));
        let j = johansen(std::slice::from_ref(&x), 0).unwrap();
        let fit = ols(&with_constant(&[x[..199].to_vec()]), &diff(&x)).unwrap();
        near(j.trace[0], -199.0 * (1.0 - fit.r2).ln(), 1e-8);
    }

    /// The published points by brute force: drifting walks, tied to nothing.
    #[test]
    #[ignore = "a check of the tables; slow in a debug build"]
    fn trace_points_by_simulation() {
        for k in 1..=4 {
            let mut t: Vec<f64> = (0..4_000)
                .map(|s| {
                    let e = normals(s * 7 + k as u64, 400 * k);
                    let x: Vec<Vec<f64>> = (0..k).map(|j| summed(&e[j * 400..(j + 1) * 400].iter().map(|v| v + 1.0).collect::<Vec<_>>())).collect();
                    johansen(&x, 0).unwrap().trace[0]
                })
                .collect();
            t.sort_by(f64::total_cmp);
            println!("{k} series: 90% {:.2} 95% {:.2} 99% {:.2}, published {:?}", t[3_600], t[3_800], t[3_960], TRACE[k - 1]);
            near(t[3_800] / TRACE[k - 1][1], 1.0, 0.06);
        }
    }

    #[test]
    fn a_hedge_ratio_that_moves_is_followed_without_seeing_ahead() {
        let e = normals(5, 1_200);
        let x: Vec<f64> = summed(&e[..600]).iter().map(|v| 20.0 + v).collect();
        let y: Vec<f64> = (0..600).map(|i| 1.0 + (1.0 + i as f64 / 600.0) * x[i] + 0.3 * e[600 + i]).collect();
        let m = moving_hedge(&y, &x, likeliest_delta(&y, &x).unwrap()).unwrap();
        near(m.beta[599] + (m.alpha[599] - 1.0) / x[599], 2.0, 0.05);
        // Without movement the filter ends where least squares does.
        let still: Vec<f64> = (0..600).map(|i| 1.0 + 1.5 * x[i] + 0.3 * e[600 + i]).collect();
        let whole = ols(&with_constant(std::slice::from_ref(&x)), &still).unwrap();
        let f = moving_hedge(&still, &x, 0.0).unwrap();
        near(f.beta[599], whole.b[1], 1e-8);
        near(f.alpha[599], whole.b[0], 1e-6);
        // Another future changes nothing before it.
        let other: Vec<f64> = y.iter().enumerate().map(|(i, v)| if i < 400 { *v } else { -3.0 * v }).collect();
        let g = moving_hedge(&other, &x, 1e-4).unwrap();
        let h = moving_hedge(&y, &x, 1e-4).unwrap();
        assert_eq!(g.beta[WARM..400], h.beta[WARM..400]);
        assert_eq!(g.z[WARM..400], h.z[WARM..400]);
        let (p, q) = (trailing_z(&y, 20), trailing_z(&other, 20));
        assert!(p[19..400] == q[19..400] && p[400] != q[400]);
    }

    #[test]
    fn who_leads() {
        let e = normals(6, 1_000);
        let x = e[..500].to_vec();
        let y: Vec<f64> = (0..500).map(|i| if i < 2 { 0.0 } else { 0.5 * x[i - 2] } + e[500 + i]).collect();
        assert!(granger(&y, &x, 3).unwrap().1 < 1e-6);
        assert!(granger(&x, &y, 3).unwrap().1 > 0.01);
        let l = lead_lag(&x, &y, 5);
        let best = l.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        assert_eq!(best.0, 2);
        near(best.1, 0.5 / 1.25f64.sqrt(), 0.1);
        // Seen from the other side the lag turns its sign.
        near(lead_lag(&y, &x, 5)[3].1, best.1, 1e-12);
        // With one lag the F is the square of the lagged term's t.
        let rows = with_constant(&[y[..499].to_vec(), x[..499].to_vec()]);
        let f = ols(&rows, &y[1..]).unwrap();
        near(granger(&y, &x, 1).unwrap().0, (f.b[2] / f.se[2]).powi(2), 1e-8);
    }
}
