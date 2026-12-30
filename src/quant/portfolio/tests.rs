//! Every expected number here is a closed form, worked out by hand, found by
//! trying every point of a grid, or comes from the place that is named.

use super::super::math::{cdf, cov, dot, inv_cdf, mean, quantile, var, Mat, Rng};
use super::risk::{cornish_fisher_tail, drawdown_tail, effective_bets, normal_tail, sample_tail, worst_windows};
use super::*;
use serde_json::json;

fn near(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not {b}");
}

fn f(v: &Value, path: &str) -> f64 {
    path.split('.').fold(v, |v, k| k.parse::<usize>().map_or_else(|_| &v[k], |i| &v[i])).as_f64().unwrap_or(f64::NAN)
}

/// A number of each row of the list at `path`.
fn all(v: &Value, path: &str, key: &str) -> Vec<f64> {
    v[path].as_array().unwrap().iter().map(|r| r[key].as_f64().unwrap_or(f64::NAN)).collect()
}

fn weights(v: &Value) -> Vec<f64> {
    all(v, "assets", "weight")
}

/// Closes that have the returns asked for.
fn closes(r: &[f64]) -> Vec<f64> {
    let mut p = vec![100.0];
    r.iter().for_each(|x| p.push(p[p.len() - 1] * (1.0 + x)));
    p
}

fn assets(returns: &[Vec<f64>]) -> Value {
    returns.iter().enumerate().map(|(i, r)| json!({ "id": format!("A{i}"), "closes": closes(r) })).collect()
}

/// Seeded returns with one common driver.
fn draw(n: usize, t: usize, seed: u64) -> (Vec<Vec<f64>>, Vec<f64>) {
    let mut g = Rng::new(seed);
    let common: Vec<f64> = (0..t).map(|_| 0.008 * g.normal() + 0.0004).collect();
    let r = (0..n).map(|i| {
        let (b, s) = (0.4 + 0.3 * i as f64, 0.006 + 0.003 * ((i * 2) % 5) as f64);
        common.iter().map(|c| b * c + s * g.normal() + 0.0003).collect()
    }).collect();
    (r, common)
}

/// Runs a request on these returns with plain covariances, more keys in `more`.
fn ask(name: &str, returns: &[Vec<f64>], more: Value) -> Result<Value, String> {
    let mut q = json!({ "assets": assets(returns), "covariance_model": "sample" });
    q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    run(name, q)
}

fn best(returns: &[Vec<f64>], more: Value) -> Vec<f64> {
    weights(&ask("optimise", returns, more).unwrap())
}

fn yearly(returns: &[Vec<f64>]) -> (Vec<f64>, Mat) {
    let n = returns.len();
    (returns.iter().map(|r| mean(r) * 252.0).collect(), Mat::new(n, n, |i, j| cov(&returns[i], &returns[j]) * 252.0))
}

/// The four waves that the numbers from scipy were made with.
fn waves() -> Vec<Vec<f64>> {
    (0..4).map(|i| {
        let i = i as f64;
        (1..=40).map(|t| 0.01 * ((1.3 * t as f64 * (i + 1.0)).sin() + 0.5 * (0.7 * t as f64).cos()) * (1.0 + 0.3 * i) + 0.0005 * (i + 1.0)).collect()
    }).collect()
}

/// Every long mix of three assets in steps of 1/`n`.
fn mixes(n: usize) -> impl Iterator<Item = [f64; 3]> {
    (0..=n).flat_map(move |i| (0..=n - i).map(move |j| [i as f64 / n as f64, j as f64 / n as f64, (n - i - j) as f64 / n as f64]))
}

// ---- estimates -------------------------------------------------------------

#[test]
fn covariances_by_hand() {
    let d = Data { ids: vec!["a".into(), "b".into()], returns: vec![vec![0.02, -0.01, 0.05], vec![-0.02, -0.03, 0.02]], benchmark: None, ppy: 1.0 };
    // Below 0 only: a has -0.01 on day 2; b has -0.02 and -0.03.
    let m = estimate::covariance(&d, "semi", 1.0, 0.0).unwrap().m;
    near(m[(0, 0)], 0.0001 / 3.0, 1e-18);
    near(m[(0, 1)], 0.0003 / 3.0, 1e-18);
    near(m[(1, 1)], 0.0013 / 3.0, 1e-18);
    // A half-life of one day: weights 1/7, 2/7, 4/7.
    let m = estimate::covariance(&d, "exponential", 1.0, 0.0).unwrap().m;
    let centre = (0.02 - 0.02 + 0.2) / 7.0;
    near(m[(0, 0)], (0.0004 + 0.0002 + 0.01) / 7.0 - centre * centre, 1e-17);
    let (mu, _) = estimate::expected(&d, "exponential", 1.0, 0.0, None).unwrap();
    near(mu[0], centre, 1e-16);
}

#[test]
fn ledoit_and_wolf() {
    // From a second program in numpy, written from the paper's appendix with
    // matrix products in place of these loops, on the same four waves.
    let wave = |g: &dyn Fn(f64) -> f64| (1..=40).map(|t| g(t as f64)).collect::<Vec<f64>>();
    let r = [
        wave(&|t| 0.01 * (1.3 * t).sin()),
        wave(&|t| 0.01 * (1.3 * t).sin() + 0.004 * (2.9 * t).sin()),
        wave(&|t| 0.02 * (0.6 * t).cos() + 0.003 * (1.3 * t).sin()),
        wave(&|t| 0.015 * (0.35 * t * t).sin()),
    ];
    let (m, by) = estimate::ledoit_wolf(&r);
    near(by, 0.41186873805197316, 1e-12);
    near(m[(0, 1)], 3.614588672256013e-05, 1e-17);
}

#[test]
fn a_broken_matrix_is_repaired_and_a_sound_one_left_alone() {
    // a goes with b, b with c, but a against c: impossible.
    let m = Mat::new(3, 3, |i, j| [[4.0, 1.8, -0.9], [1.8, 1.0, 0.45], [-0.9, 0.45, 0.25]][i][j]);
    assert!(m.cholesky().is_none());
    let (fixed, mended) = estimate::repair(&m);
    assert!(mended && fixed.cholesky().is_some());
    (0..3).for_each(|i| near(fixed[(i, i)], m[(i, i)], 1e-15));
    let good = Mat::new(2, 2, |i, j| [[4.0, 1.0], [1.0, 1.0]][i][j]);
    assert_eq!(estimate::repair(&good), (good.clone(), false));
}

#[test]
fn capm_pays_for_beta() {
    let (r, b) = draw(2, 80, 3);
    let twice: Vec<f64> = b.iter().map(|x| 2.0 * x + 0.001).collect();
    let o = ask("estimates", &[r[0].clone(), twice], json!({ "benchmark": closes(&b), "returns_model": "capm", "risk_free": 0.03, "market_return": 0.08 })).unwrap();
    // Beta is 2 exactly: 3% + 2·(8% − 3%).
    near(f(&o, "assets.1.expected_return"), 0.13, 1e-10);
}

// ---- weights ---------------------------------------------------------------

#[test]
fn two_assets_in_closed_form() {
    let (r, _) = draw(2, 90, 5);
    let (_, m) = yearly(&r);
    let w = best(&r, json!({ "method": "min_variance", "long_only": false }));
    near(w[0], (m[(1, 1)] - m[(0, 1)]) / (m[(0, 0)] + m[(1, 1)] - 2.0 * m[(0, 1)]), 1e-8);
}

#[test]
fn the_tangency_portfolio_is_the_inverse_times_the_excess() {
    let (r, _) = draw(4, 120, 12);
    let (_, m) = yearly(&r);
    // Returns of one's own, so that the weights add up to more than 0; below
    // 0 there is no such portfolio.
    let mu = [0.08, 0.1, 0.14, 0.17];
    let excess: Vec<f64> = mu.iter().map(|v| v - 0.01).collect();
    let raw = m.solve(&excess).unwrap();
    let sum: f64 = raw.iter().sum();
    assert!(sum > 0.0);
    let w = best(&r, json!({ "method": "max_sharpe", "expected_returns": mu, "risk_free": 0.01, "long_only": false, "lower": -9, "upper": 9 }));
    w.iter().zip(&raw).for_each(|(a, b)| near(*a, b / sum, 1e-7));
}

#[test]
fn utility_and_target_return_in_closed_form() {
    let (r, _) = draw(3, 120, 12);
    let (mu, m) = yearly(&r);
    let one = vec![1.0; 3];
    let wide = |more: Value| {
        let mut q = json!({ "long_only": false, "lower": -10, "upper": 10 });
        q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        best(&r, q)
    };
    // Slope 0: w = Σ⁻¹(µ − λ1)/δ with λ such that the weights add up to 1.
    let (a, b) = (m.solve(&mu).unwrap(), m.solve(&one).unwrap());
    let l = (dot(&one, &a) - 6.0) / dot(&one, &b);
    let w = wide(json!({ "method": "max_utility", "risk_aversion": 6 }));
    (0..3).for_each(|i| near(w[i], (a[i] - l * b[i]) / 6.0, 1e-7));
    // Lagrange: Σw = λ1 + γµ, 1ᵀw = 1, µᵀw = target; solved as one system.
    let goal = 0.5 * (mu[0] + mu[1].max(mu[2])) + 0.05;
    let k = Mat::new(5, 5, |i, j| match (i, j) {
        (0..=2, 0..=2) => m[(i, j)],
        (3, 0..=2) | (0..=2, 3) => 1.0,
        (4, 0..=2) => mu[j],
        (0..=2, 4) => mu[i],
        _ => 0.0,
    });
    let x = k.solve(&[0.0, 0.0, 0.0, 1.0, goal]).unwrap();
    // Only where the target is above the calmest mix does it bind.
    assert!(x[4] < 0.0);
    let w = wide(json!({ "method": "target_return", "target_return": goal }));
    (0..3).for_each(|i| near(w[i], x[i], 1e-6));
}

#[test]
fn bounds_and_groups_keep_the_first_order_conditions() {
    // Karush, Kuhn and Tucker: at the lowest variance the slope is the same
    // for all assets between their bounds, no lower at a lower bound and no
    // higher at an upper one.
    let (r, _) = draw(8, 150, 21);
    let (_, m) = yearly(&r);
    let w = best(&r, json!({ "method": "min_variance", "upper": 0.3 }));
    let slope = m.apply(&w);
    let level = slope.iter().zip(&w).filter(|p| *p.1 > 1e-7 && *p.1 < 0.3 - 1e-7).map(|p| *p.0).fold(f64::NAN, f64::min);
    let mut kinds = [0; 3];
    for (s, v) in slope.iter().zip(&w) {
        if *v <= 1e-7 {
            assert!(*s > level - 1e-8);
            kinds[0] += 1;
        } else if *v >= 0.3 - 1e-7 {
            assert!(*s < level + 1e-8);
            kinds[1] += 1;
        } else {
            near(*s, level, 1e-8);
            kinds[2] += 1;
        }
    }
    assert!(kinds.iter().all(|k| *k > 0), "the case should show all three: {kinds:?}");
    near(w.iter().sum(), 1.0, 1e-9);

    let q = json!({ "method": "min_variance", "groups": [{ "name": "g", "assets": ["A0", "A1"], "max": 0.25 }, { "assets": "A5, A6", "min": 0.3 }] });
    let w = best(&r, q);
    near(w[0] + w[1], 0.25, 1e-8);
    near(w[5] + w[6], 0.3, 1e-8);
}

#[test]
fn a_target_volatility_is_met_by_the_highest_return() {
    let (r, _) = draw(3, 120, 8);
    let (mu, m) = yearly(&r);
    let vol = |w: &[f64]| m.quad(w).sqrt();
    let (low, high) = (0..3).map(|i| m[(i, i)].sqrt()).fold((f64::MAX, 0.0_f64), |(a, b), v| (a.min(v), b.max(v)));
    let cap = 0.5 * (low + high);
    let w = best(&r, json!({ "method": "target_volatility", "target_volatility": cap }));
    near(vol(&w), cap, 1e-7);
    // No mix on a grid of 5,151 does better.
    let top = mixes(100).filter(|w| vol(w) <= cap).map(|w| dot(&mu, &w)).fold(f64::MIN, f64::max);
    assert!(dot(&mu, &w) >= top - 1e-9 && dot(&mu, &w) < top + 0.01, "{} {top}", dot(&mu, &w));
}

#[test]
fn equal_risk_is_equal() {
    let (r, _) = draw(6, 150, 31);
    let (_, m) = yearly(&r);
    let share = |w: &[f64]| schemes::risk_shares(&m, w);
    let w = best(&r, json!({ "method": "risk_parity" }));
    share(&w).iter().for_each(|s| near(*s, 1.0 / 6.0, 1e-9));
    let asked = [0.3, 0.25, 0.2, 0.15, 0.07, 0.03];
    let w = best(&r, json!({ "method": "risk_parity", "risk_budgets": asked }));
    share(&w).iter().zip(asked).for_each(|(s, b)| near(*s, b, 1e-9));
    near(w.iter().sum(), 1.0, 1e-12);
    // Two assets: inverse volatility, whatever the correlation (Maillard,
    // Roncalli and Teïletche 2010).
    let w = best(&r[..2], json!({ "method": "risk_parity" }));
    let (a, b) = (m[(0, 0)].sqrt(), m[(1, 1)].sqrt());
    near(w[0], b / (a + b), 1e-10);
}

#[test]
fn the_most_diversified_mix() {
    // Without limits that bind it is Σ⁻¹σ, scaled (Choueifaty and Coignard).
    let (r, _) = draw(3, 200, 41);
    let (_, m) = yearly(&r);
    let sd: Vec<f64> = (0..3).map(|i| m[(i, i)].sqrt()).collect();
    let raw = m.solve(&sd).unwrap();
    assert!(raw.iter().all(|v| *v > 0.0));
    let sum: f64 = raw.iter().sum();
    let o = ask("optimise", &r, json!({ "method": "max_diversification" })).unwrap();
    let w = weights(&o);
    (0..3).for_each(|i| near(w[i], raw[i] / sum, 1e-7));
    near(f(&o, "diversification_ratio"), dot(&w, &sd) / m.quad(&w).sqrt(), 1e-12);
}

#[test]
fn hierarchical_parity_by_hand() {
    // Two pairs: variances 1 and 4, correlation ½ inside, 0 across. A pair's
    // own mix is half and half, with variance ¾ of the asset's: ¾ and 3. The
    // first pair gets 3/(¾ + 3) = 0.8, then each half of it.
    let m = Mat::new(4, 4, |i, j| {
        let v = [1.0, 4.0, 1.0, 4.0];
        if i == j { v[i] } else if i % 2 == j % 2 { 0.5 * v[i] } else { 0.0 }
    });
    let (w, order) = schemes::hierarchical(&m, "single");
    [0.4, 0.1, 0.4, 0.1].iter().zip(&w).for_each(|(a, b)| near(*b, *a, 1e-14));
    assert_eq!(order, [0, 2, 1, 3]);
    // From scipy 1.18's linkage and leaf order, with the halving in numpy.
    let w = best(&waves(), json!({ "method": "hierarchical" }));
    [0.4281039992006469, 0.2549590911852758, 0.17397482150157964, 0.14296208811249767].iter().zip(&w).for_each(|(a, b)| near(*b, *a, 1e-10));
}

#[test]
fn black_and_litterman() {
    let (r, _) = draw(3, 150, 51);
    let (_, m) = yearly(&r);
    let market = [0.5, 0.3, 0.2];
    let q = |views: Value| json!({ "method": "black_litterman", "market_weights": { "A0": 50, "A1": 30, "A2": 20 }, "views": views, "risk_free": 0.02 });
    // Without a view the best mix is the market.
    let w = best(&r, q(Value::Null));
    w.iter().zip(market).for_each(|(a, b)| near(*a, b, 1e-7));

    // The other way to write the posterior, by adding up precisions (Black and
    // Litterman's own): [(τΣ)⁻¹ + PᵀΩ⁻¹P]⁻¹[(τΣ)⁻¹π + PᵀΩ⁻¹q].
    let views = [
        schemes::Outlook { p: vec![1.0, 0.0, 0.0], value: 0.3, confidence: 0.0, variance: Some(0.002) },
        schemes::Outlook { p: vec![0.0, 1.0, -1.0], value: 0.05, confidence: 0.3, variance: None },
    ];
    let (tau, rf) = (0.05, 0.02);
    let (prior, post, wide) = schemes::black_litterman(&m, &market, 2.5, tau, rf, &views).unwrap();
    let ts = Mat::new(3, 3, |i, j| tau * m[(i, j)]);
    let doubt = [0.002, ts.quad(&views[1].p) * 0.7 / 0.3];
    let back = ts.inverse().unwrap();
    let precision = Mat::new(3, 3, |i, j| back[(i, j)] + (0..2).map(|k| views[k].p[i] * views[k].p[j] / doubt[k]).sum::<f64>());
    let side: Vec<f64> = (0..3).map(|i| dot(back.row(i), &prior) + (0..2).map(|k| views[k].p[i] * views[k].value / doubt[k]).sum::<f64>()).collect();
    precision.solve(&side).unwrap().iter().zip(&post).for_each(|(a, b)| near(*b, *a, 1e-10));
    let left = precision.inverse().unwrap();
    (0..9).for_each(|k| near(wide[(k / 3, k % 3)], m[(k / 3, k % 3)] + left[(k / 3, k % 3)], 1e-12));
    // Prior: 2% + 2.5·Σw.
    near(prior[1], rf + 2.5 * dot(m.row(1), &market), 1e-15);

    // A single view goes its confidence's share of the way (Idzorek).
    for c in [0.0, 0.25, 1.0] {
        let o = ask("optimise", &r, q(json!([{ "asset": "A2", "over": "A0", "return": 0.4, "confidence": c }]))).unwrap();
        let v = |k: &str| f(&o, &format!("black_litterman.views.0.{k}"));
        near(v("posterior"), v("prior") + c * (0.4 - v("prior")), 1e-9);
    }
}

#[test]
fn the_lowest_cvar_beats_a_grid_and_matches_a_linear_program() {
    let (r, _) = draw(3, 40, 61);
    let loss = |w: &[f64]| sample_tail(&mix_returns(&r, w, 0.0).iter().map(|v| -v).collect::<Vec<_>>(), 0.9).1;
    let w = best(&r, json!({ "method": "min_cvar", "confidence": 0.9 }));
    let grid = mixes(100).map(|w| loss(&w)).fold(f64::MAX, f64::min);
    assert!(loss(&w) <= grid + 1e-10 && loss(&w) > grid - 2e-4, "{} {grid}", loss(&w));
    // scipy 1.18's linprog (HiGHS) on the waves.
    let o = ask("optimise", &waves(), json!({ "method": "min_cvar", "confidence": 0.9 })).unwrap();
    near(f(&o, "history.cvar"), 0.00985370201189493, 1e-11);
    let o = ask("optimise", &waves(), json!({ "method": "min_cvar", "confidence": 0.93, "upper": 0.4 })).unwrap();
    near(f(&o, "history.cvar"), 0.010774715626691755, 1e-11);
    [0.4, 0.24810351, 0.19742611, 0.15447038].iter().zip(weights(&o)).for_each(|(a, b)| near(b, *a, 1e-7));
}

#[test]
fn the_lowest_cdar_beats_a_grid_and_matches_a_linear_program() {
    let (r, _) = draw(3, 40, 62);
    let fall = |w: &[f64]| drawdown_tail(&mix_returns(&r, w, 0.0), 0.8);
    let w = best(&r, json!({ "method": "min_cdar", "confidence": 0.8 }));
    let grid = mixes(100).map(|w| fall(&w)).fold(f64::MAX, f64::min);
    assert!(fall(&w) <= grid + 1e-10 && fall(&w) > grid - 5e-4, "{} {grid}", fall(&w));
    // scipy's linprog again, with a row for each pair of days in place of the
    // running high.
    let o = ask("optimise", &waves(), json!({ "method": "min_cdar", "confidence": 0.9 })).unwrap();
    near(f(&o, "history.cdar"), 0.018769474265729683, 1e-10);
}

#[test]
fn the_lowest_semivariance() {
    // scipy's SLSQP on the waves: 1.6691468931827508e-5 a day.
    let o = ask("optimise", &waves(), json!({ "method": "min_semivariance" })).unwrap();
    near(f(&o, "history.downside_deviation"), (1.6691468931827508e-05_f64 * 252.0).sqrt(), 1e-9);
    let (r, _) = draw(3, 60, 63);
    let short = |w: &[f64]| mix_returns(&r, w, 0.0).iter().map(|v| v.min(0.0).powi(2)).sum::<f64>();
    let w = best(&r, json!({ "method": "min_semivariance" }));
    assert!(mixes(60).all(|g| short(&w) <= short(&g) + 1e-12));
}

#[test]
fn a_benchmark_made_of_the_assets_is_found_again() {
    let (r, _) = draw(4, 60, 71);
    let own = [0.1, 0.4, 0.2, 0.3];
    let b = mix_returns(&r, &own, 0.0);
    let o = ask("optimise", &r, json!({ "method": "min_tracking_error", "benchmark": closes(&b) })).unwrap();
    weights(&o).iter().zip(own).for_each(|(a, b)| near(*a, b, 1e-6));
    assert!(f(&o, "history.tracking_error") < 1e-6);
}

#[test]
fn market_neutral_is_neutral() {
    let (r, b) = draw(6, 150, 81);
    let o = ask("optimise", &r, json!({ "method": "market_neutral", "beta_neutral": true, "benchmark": closes(&b), "max_gross": 1.2, "lower": -0.5, "upper": 0.5 })).unwrap();
    let w = weights(&o);
    let beta: f64 = r.iter().zip(&w).map(|(x, w)| w * cov(x, &b) / var(&b)).sum();
    near(w.iter().sum(), 0.0, 1e-9);
    near(beta, 0.0, 1e-8);
    near(f(&o, "gross"), 1.2, 1e-7);
}

#[test]
fn pulls_towards_equal_and_current_weights() {
    let (r, _) = draw(4, 100, 91);
    let w = best(&r, json!({ "method": "min_variance", "l2": 1000 }));
    w.iter().for_each(|v| near(*v, 0.25, 1e-4));
    let now = [0.4, 0.3, 0.2, 0.1];
    for m in ["min_variance", "max_utility", "min_cvar", "max_sharpe"] {
        let w = best(&r, json!({ "method": m, "turnover_cost": 5, "current_weights": now, "risk_free": -0.5 }));
        // Any trade costs more than it can bring, except for a ratio, which
        // looks at the rest of the return as well.
        w.iter().zip(now).for_each(|(a, b)| near(*a, b, 1e-6));
    }
}

#[test]
fn what_does_not_fit_is_said() {
    let (r, b) = draw(3, 60, 15);
    let no = |more: Value| ask("optimise", &r, more).unwrap_err();
    assert!(no(json!({ "upper": 0.3 })).contains("90% only"));
    assert!(no(json!({ "lower": 0.4 })).contains("120%"));
    let e = no(json!({ "lower": { "A0": 0.3 }, "groups": [{ "name": "banks", "assets": ["A0", "A1"], "max": 0.2 }] }));
    assert!(e.contains("A0 at least 30%") && e.contains("group banks at most 20%"), "{e}");
    assert!(no(json!({ "method": "target_return", "target_return": 50 })).contains("out of reach"));
    assert!(no(json!({ "method": "target_volatility", "target_volatility": 0.001 })).contains("out of reach"));
    assert!(no(json!({ "method": "max_sharpe", "risk_free": 5 })).contains("beat the risk-free rate"));
    assert!(no(json!({ "method": "min_tracking_error" })).contains("benchmark"));
    assert!(no(json!({ "method": "max_diversification", "long_only": false })).contains("long"));
    let e = no(json!({ "long_only": false, "max_gross": 1.2, "upper": { "A0": -0.3 }, "benchmark": closes(&b) }));
    assert!(e.contains("together at most 120%"), "{e}");
    // Limits that leave exactly one answer still give it.
    best(&r, json!({ "upper": [0.5, 0.3, 0.2], "method": "min_cvar" })).iter().zip([0.5, 0.3, 0.2]).for_each(|(a, b)| near(*a, b, 1e-7));
}

#[test]
fn the_frontier_is_the_hyperbola() {
    // Merton 1972, without bounds that bind: with a = 1ᵀΣ⁻¹1, b = 1ᵀΣ⁻¹µ and
    // c = µᵀΣ⁻¹µ the variance for a return m is (a·m² − 2b·m + c)/(ac − b²).
    let (r, _) = draw(3, 120, 23);
    let (mu, m) = yearly(&r);
    let one = vec![1.0; 3];
    let (x, y) = (m.solve(&one).unwrap(), m.solve(&mu).unwrap());
    let (a, b, c) = (dot(&one, &x), dot(&one, &y), dot(&mu, &y));
    let o = ask("frontier", &r, json!({ "long_only": false, "lower": -10, "upper": 10, "max_gross": 100, "points": 12 })).unwrap();
    let (e, v) = (all(&o, "points", "expected_return"), all(&o, "points", "volatility"));
    near(e[0], b / a, 1e-7);
    // The last points already touch the bounds.
    (0..4).for_each(|i| near(v[i], ((a * e[i] * e[i] - 2.0 * b * e[i] + c) / (a * c - b * b)).sqrt(), 1e-6 * v[i]));
    assert!(e.windows(2).all(|w| w[1] > w[0]) && v.windows(2).all(|w| w[1] > w[0]));
    let sharpe = all(&o, "points", "sharpe").into_iter().fold(f64::MIN, f64::max);
    assert!(f(&o, "max_sharpe.sharpe") >= sharpe - 1e-9);
}

#[test]
fn whole_lots_against_every_choice() {
    let (wanted, cost) = ([4_000.0, 3_500.0, 2_500.0], [310.0, 170.0, 420.0]);
    let miss = |n: &[f64]| {
        let left = 10_000.0 - dot(n, &cost);
        if left < 0.0 { f64::MAX } else { left * left + (0..3).map(|i| (wanted[i] - n[i] * cost[i]).powi(2)).sum::<f64>() }
    };
    let lots = plan::whole_lots(&wanted, &cost, 10_000.0);
    let mut least = f64::MAX;
    for i in 0..33 {
        for j in 0..59 {
            (0..24).for_each(|k| least = least.min(miss(&[i as f64, j as f64, k as f64])));
        }
    }
    near(miss(&lots), least, 1e-6);
    let o = run("allocate", json!({ "prices": { "IDX:BBCA": 9_000, "IDX:TLKM": 3_000 }, "weights": { "IDX:BBCA": 0.6, "IDX:TLKM": 0.4 }, "cash": 1e7, "lot": 100 })).unwrap();
    // Lots of 900,000 and 300,000, for 6 and 4 million: 7 and 12 lots miss by
    // 0.3 and 0.4 million and leave 0.1; 6 and 15 miss by 0.6 and 0.5.
    assert_eq!((f(&o, "shares.IDX:BBCA"), f(&o, "shares.IDX:TLKM")), (700.0, 1_200.0));
    near(f(&o, "cash_left"), 100_000.0, 1e-6);
}

// ---- risk ------------------------------------------------------------------

#[test]
fn tails_by_hand() {
    // Of ten losses, the worst 25% are 10, 9 and half of 8.
    let x: Vec<f64> = (1..=10).map(f64::from).collect();
    let (v, c) = sample_tail(&x, 0.75);
    near(v, 7.75, 1e-12);
    near(c, (10.0 + 9.0 + 4.0) / 2.5, 1e-12);
    near(sample_tail(&x, 0.99).1, 10.0, 1e-12);
    // The normal's 5% quantile, from any table, and CVaR as the mean of the
    // tail, added up in 200,000 slices.
    let (v, c) = normal_tail(0.001, 0.02, 0.95);
    near(v, 0.02 * 1.644_853_626_951_472_7 - 0.001, 1e-14);
    let slices = 200_000;
    let sum: f64 = (0..slices).map(|k| 0.02 * inv_cdf(0.95 + 0.05 * (k as f64 + 0.5) / slices as f64) - 0.001).sum();
    near(c, sum / slices as f64, 1e-7);
}

#[test]
fn cornish_and_fisher() {
    let (a, b) = (cornish_fisher_tail(0.001, 0.02, 0.0, 0.0, 0.95).unwrap(), normal_tail(0.001, 0.02, 0.95));
    near(a.0, b.0, 1e-14);
    near(a.1, b.1, 1e-14);
    // Its CVaR against the mean of its own VaR over the tail, in slices.
    let (s, k) = (-0.4, 1.5);
    let slices = 2_000;
    let sum: f64 = (0..slices).map(|i| cornish_fisher_tail(0.0, 1.0, s, k, 1.0 - 0.05 * (i as f64 + 0.5) / slices as f64).unwrap().0).sum();
    near(cornish_fisher_tail(0.0, 1.0, s, k, 0.95).unwrap().1, sum / slices as f64, 2e-3);
    // Too much skew turns the quantile around.
    assert!(cornish_fisher_tail(0.0, 1.0, 3.0, 0.5, 0.95).is_none());
}

#[test]
fn parts_of_the_risk_add_up() {
    let (r, b) = draw(4, 120, 33);
    let w = [0.5, 0.4, 0.3, -0.2];
    let q = json!({ "weights": w, "benchmark": closes(&b), "horizon": 10, "confidence": 0.99, "value": 1000, "simulations": 100 });
    let o = ask("risk", &r, q.clone()).unwrap();
    let (mu, m) = yearly(&r);
    let sd = (m.quad(&w) / 252.0 * 10.0).sqrt();
    let v = 2.326_347_874_040_841 * sd - dot(&mu, &w) / 252.0 * 10.0;
    near(f(&o, "measures.1.var"), v, 1e-12);
    near(f(&o, "measures.1.var_value"), 1000.0 * v, 1e-9);
    near(all(&o, "assets", "component_var").iter().sum(), v, 1e-12);
    near(all(&o, "assets", "component_cvar").iter().sum(), f(&o, "measures.1.cvar"), 1e-12);
    near(all(&o, "assets", "risk_share").iter().sum(), 1.0, 1e-12);
    near(all(&o, "assets", "beta").iter().zip(w).map(|(a, b)| a * b).sum(), f(&o, "beta"), 1e-12);
    // Marginal VaR is the slope: a small step in one weight shows it.
    let mut more = q;
    more["weights"][1] = json!(0.4 + 1e-5);
    let next = f(&ask("risk", &r, more.clone()).unwrap(), "measures.1.var");
    near((next - v) / 1e-5, f(&o, "assets.1.marginal_var"), 1e-5);
    more["weights"] = json!([0.5, 0.0, 0.3, -0.2]);
    near(v - f(&ask("risk", &r, more).unwrap(), "measures.1.var"), f(&o, "assets.1.incremental_var"), 1e-12);
}

#[test]
fn simulated_losses_match_the_lognormal() {
    // One asset: the loss passed with chance 1 − c is 1 − exp(µh − zσ√h).
    let (r, _) = draw(1, 200, 44);
    let logs: Vec<f64> = r[0].iter().map(|v| v.ln_1p()).collect();
    let o = ask("risk", &r, json!({ "horizon": 5, "simulations": 40_000 })).unwrap();
    let exact = -(5.0 * mean(&logs) + inv_cdf(0.05) * (5.0 * var(&logs)).sqrt()).exp_m1();
    // About four standard errors of a 5% quantile of 40,000.
    near(f(&o, "measures.3.var"), exact, 4.0 * 0.0106 * exact);
    let again = ask("risk", &r, json!({ "horizon": 5, "simulations": 40_000 })).unwrap();
    assert_eq!(o, again);
    // One day drawn from the history is the history.
    let o = ask("risk", &r, json!({ "simulations": 40_000, "simulation": "bootstrap" })).unwrap();
    near(f(&o, "measures.3.cvar"), f(&o, "measures.0.cvar"), 0.03 * f(&o, "measures.0.cvar"));
}

#[test]
fn bets_that_are_and_are_not_independent() {
    let m = Mat::new(4, 4, |i, j| if i == j { [1.0, 2.0, 3.0, 4.0][i] } else { 0.0 });
    // Equal variance from each of four uncorrelated assets is four bets.
    let w: Vec<f64> = (0..4).map(|i| 1.0 / m[(i, i)].sqrt()).collect();
    near(effective_bets(&m, &w), 4.0, 1e-12);
    near(effective_bets(&m, &[1.0, 0.0, 0.0, 0.0]), 1.0, 1e-12);
}

#[test]
fn crises_by_hand() {
    let r = [0.01, -0.02, -0.03, 0.04, -0.05, 0.01, -0.01];
    // Of two days: days 2 and 3 lose 1 − 0.98·0.97; the next that doesn't
    // touch them is days 5 and 6 (−0.95·1.01) or 4 and 5 (1.04·0.95 = −1.2%).
    let w = worst_windows(&r, 2, 2);
    assert_eq!((w[0].0, w[0].1, w[1].0, w[1].1), (1, 2, 4, 5));
    near(w[0].2, 0.98 * 0.97 - 1.0, 1e-15);
    assert!(worst_windows(&r, 9, 2).is_empty());

    let b: Vec<f64> = r.iter().rev().copied().collect();
    let twice: Vec<f64> = b.iter().map(|v| 2.0 * v).collect();
    let o = ask("risk", &[r.to_vec(), twice], json!({ "weights": [0.7, 0.3], "benchmark": closes(&b), "windows": [2],
        "shocks": [{ "name": "Crash", "asset": "A0", "shock": -0.5 }, { "name": "Crash", "benchmark": -0.1 }, { "shocks": { "A1": 0.1 } }] })).unwrap();
    // A1 is twice the benchmark: 0.7·(−0.5) + 0.3·2·(−0.1).
    near(f(&o, "stress.shocks.0.result"), -0.41, 1e-9);
    near(f(&o, "stress.shocks.1.result"), 0.03, 1e-12);
    assert_eq!(o["stress"]["shocks"].as_array().unwrap().len(), 2);
}

// ---- performance -----------------------------------------------------------

#[test]
fn performance_by_hand() {
    let o = run("performance", json!({ "values": [100, 110, 99, 88, 110, 121, 108.9], "periods_per_year": 12, "risk_free": 0.12 })).unwrap();
    let r = [0.1, -0.1, 88.0 / 99.0 - 1.0, 0.25, 0.1, -0.1];
    near(f(&o, "max_drawdown"), 0.2, 1e-12);
    // High in row 1, low in row 3, back in row 4; then row 5 to the end.
    let d = &o["worst_drawdowns"];
    assert_eq!((d[0]["peak_row"].as_u64(), d[0]["trough_row"].as_u64(), d[0]["recovery_row"].as_u64()), (Some(1), Some(3), Some(4)));
    assert!(d[1]["recovery_row"].is_null() && d[1]["peak_row"] == 5);
    near(f(&o, "total_return"), 0.089, 1e-12);
    near(f(&o, "cagr"), 1.089_f64.powi(2) - 1.0, 1e-12);
    near(f(&o, "calmar"), (1.089_f64.powi(2) - 1.0) / 0.2, 1e-11);
    near(f(&o, "ulcer_index"), ((0.01 + 0.04 + 0.01) / 6.0_f64).sqrt(), 1e-12);
    // Without a least return: gains 0.45, losses 0.1 + 1/9 + 0.1.
    near(f(&o, "omega"), 0.45 / (0.2 + 1.0 / 9.0), 1e-12);
    let year = mean(&r) * 12.0;
    near(f(&o, "sharpe"), (year - 0.12) / (var(&r) * 12.0).sqrt(), 1e-12);
    near(f(&o, "sortino"), year / ((0.02 + 1.0 / 81.0) / 6.0 * 12.0_f64).sqrt(), 1e-12);
}

#[test]
fn twice_the_benchmark() {
    let (_, b) = draw(1, 100, 55);
    let twice: Vec<f64> = b.iter().map(|v| 2.0 * v).collect();
    let o = ask_performance(json!({ "returns": twice, "benchmark": closes(&b), "risk_free": 0.03 }));
    let (mb, vb) = (mean(&b) * 252.0, (var(&b) * 252.0).sqrt());
    near(f(&o, "benchmark.beta"), 2.0, 1e-10);
    near(f(&o, "benchmark.correlation"), 1.0, 1e-10);
    // 2m − r − 2(m − r) = r.
    near(f(&o, "benchmark.jensen_alpha"), 0.03, 1e-10);
    near(f(&o, "benchmark.treynor"), (2.0 * mb - 0.03) / 2.0, 1e-9);
    near(f(&o, "benchmark.tracking_error"), vb, 1e-10);
    near(f(&o, "benchmark.information_ratio"), mb / vb, 1e-9);
    // At half the risk: r + (2m − r)/2.
    near(f(&o, "benchmark.m2"), 0.03 + (2.0 * mb - 0.03) / 2.0, 1e-9);
    assert!(f(&o, "benchmark.up_capture") > 1.9 && f(&o, "benchmark.down_capture") > 1.9);
    // The benchmark against itself: no distance, so no ratio to it.
    let o = ask_performance(json!({ "returns": b, "benchmark": closes(&b) }));
    assert!(o["benchmark"]["information_ratio"].is_null());
    near(f(&o, "benchmark.up_capture"), 1.0, 1e-9);
}

fn ask_performance(q: Value) -> Value {
    run("performance", q).unwrap()
}

#[test]
fn left_alone_the_winner_grows() {
    let r = [vec![1.0, 1.0], vec![0.0, 0.5]];
    let last = |how: &str| f(&ask_performance(json!({ "assets": assets(&r), "weights": [0.5, 0.5], "rebalance": how })), "total_return");
    near(last("never"), 0.5 * 4.0 + 0.5 * 1.5 - 1.0, 1e-12);
    near(last("every_period"), 1.5 * 1.75 - 1.0, 1e-12);
}

#[test]
fn attribution_by_hand() {
    // Benchmark 0.4·6% + 0.6·2% = 3.6%; portfolio 0.7·5% + 0.3·4% = 4.7%.
    let one = |name: &str, wp: f64, wb: f64, rp: f64, rb: f64| json!({ "name": name, "portfolio_weight": wp, "benchmark_weight": wb, "portfolio_return": rp, "benchmark_return": rb });
    let o = run("attribution", json!({ "groups": [one("a", 0.7, 0.4, 0.05, 0.06), one("b", 0.3, 0.6, 0.04, 0.02)] })).unwrap();
    near(f(&o, "difference"), 0.011, 1e-15);
    near(f(&o, "groups.0.allocation"), 0.3 * (0.06 - 0.036), 1e-15);
    near(f(&o, "groups.0.selection"), 0.4 * -0.01, 1e-15);
    near(f(&o, "groups.1.interaction"), -0.3 * 0.02, 1e-15);
    near(f(&o, "allocation") + f(&o, "selection") + f(&o, "interaction"), 0.011, 1e-15);
    // Two periods: Cariño's effects add up to the compounded difference.
    let mut lines = vec![];
    for (p, k) in [("Q1", 1.0), ("Q2", -2.0)] {
        for mut g in [one("a", 0.7, 0.4, 0.05 * k, 0.06), one("b", 0.3, 0.6, 0.04, 0.02 * k)] {
            g["period"] = json!(p);
            lines.push(g);
        }
    }
    let o = run("attribution", json!({ "groups": lines })).unwrap();
    let (p, b) = (1.047 * (1.0 - 0.07 + 0.012) - 1.0, 1.036 * (1.0 + 0.024 - 0.024) - 1.0);
    near(f(&o, "difference"), p - b, 1e-14);
    near(f(&o, "allocation") + f(&o, "selection") + f(&o, "interaction"), p - b, 1e-14);
    let bare = |l: &[Value]| l.iter().cloned().map(|mut g| { g.as_object_mut().unwrap().remove("period"); g }).collect::<Vec<_>>();
    let same = run("attribution", json!({ "periods": [bare(&lines[..2]), bare(&lines[2..])] })).unwrap();
    near(f(&same, "selection"), f(&o, "selection"), 1e-16);
    assert!(run("attribution", json!({ "groups": [one("a", 0.7, 0.4, 0.0, 0.0)] })).unwrap_err().contains("100%"));
}

// ---- plans -----------------------------------------------------------------

#[test]
fn savings_without_surprises_are_an_annuity() {
    let q = json!({ "start": 1000, "monthly_saving": 100, "years": 10, "expected_return": 0.05, "volatility": 0, "inflation": 0, "spending_years": 0, "goal": 17_000, "simulations": 100 });
    let o = run("project", q.clone()).unwrap();
    let i = 1.05_f64.powf(1.0 / 12.0) - 1.0;
    let end = 1000.0 * 1.05_f64.powi(10) + 100.0 * (1.05_f64.powi(10) - 1.0) / i;
    near(f(&o, "years.9.p5"), end, 1e-7);
    near(f(&o, "years.9.steady"), end, 1e-7);
    assert_eq!(f(&o, "chance_of_goal"), 1.0);
    near(f(&o, "paid_in"), 13_000.0, 1e-9);
    // With surprises the mean stays the same: growth 5% a year is expected.
    // The spread of 20,000 futures' mean is about 0.3% here.
    let mut wild = q;
    (wild["volatility"], wild["simulations"]) = (json!(0.15), json!(20_000));
    near(f(&run("project", wild).unwrap(), "years.9.mean") / end, 1.0, 0.012);
    // 1,200 lasts a year of 100 a month and not two.
    let spend = |years: u64| run("project", json!({ "start": 1200, "years": 0, "spending_years": years, "monthly_spending": 100, "expected_return": 0, "volatility": 0, "inflation": 0, "simulations": 100 })).unwrap();
    assert_eq!((f(&spend(1), "chance_it_lasts"), f(&spend(2), "chance_it_lasts")), (1.0, 0.0));
    near(f(&spend(2), "median_year_it_runs_out"), 13.0 / 12.0, 1e-12);
}

#[test]
fn rates_of_return_from_the_spreadsheet_manual() {
    // Microsoft's own examples for XIRR (0.373362535) and IRR (8.7%, −2.1%).
    let o = run("irr", json!({ "flows": [-10_000, 2_750, 4_250, 3_250, 2_750], "dates": ["2008-01-01", "2008-03-01", "2008-10-30", "2009-02-15", "2009-04-01"] })).unwrap();
    near(f(&o, "yearly_rate"), 0.373362535, 1e-8);
    let rows: Vec<Value> = [(-10_000, "2008-01-01"), (2_750, "2008-03-01"), (4_250, "2008-10-30"), (3_250, "2009-02-15"), (2_750, "2009-04-01")].iter().map(|(a, d)| json!({ "date": d, "amount": a })).collect();
    assert_eq!(run("irr", json!({ "flows": rows })).unwrap()["yearly_rate"], o["yearly_rate"]);
    let flows = [-70_000.0, 12_000.0, 15_000.0, 18_000.0, 21_000.0, 26_000.0];
    let rate = |k: usize| f(&run("irr", json!({ "flows": flows[..k], "periods_per_year": 1 })).unwrap(), "rate");
    near(rate(6), 0.087, 5e-4);
    near(rate(5), -0.021, 5e-4);
    near(flows.iter().enumerate().map(|(t, c)| c / (1.0 + rate(6)).powi(t as i32)).sum(), 0.0, 1e-6);
    // −1 + 5x − 6x² with x = 1/(1 + r) is 0 at x = ½ and ⅓: rates 100% and 200%.
    let o = run("irr", json!({ "flows": [-1, 5, -6], "periods_per_year": 1 })).unwrap();
    let found = all(&o, "all_rates", "yearly_rate");
    near(found[0], 1.0, 1e-9);
    near(found[1], 2.0, 1e-9);
    for (flows, dates) in [(json!([1, 2]), Value::Null), (json!([-1, 2]), json!(["2020-02-30", "2021-01-01"])), (json!([-1, 2]), json!(["2020-01-01", "2020-01-01"])), (json!([-1]), Value::Null)] {
        assert!(run("irr", json!({ "flows": flows, "dates": dates })).is_err());
    }
}

// ---- the door --------------------------------------------------------------

#[test]
fn bad_input_is_refused_and_never_panics() {
    let good = closes(&draw(1, 30, 1).0[0]);
    let many: Vec<Value> = (0..51).map(|i| json!({ "id": format!("{i}"), "closes": [1, 2, 3] })).collect();
    let two = |c: Value| json!([{ "id": "a", "closes": good }, { "id": "b", "closes": c }]);
    let cases = [
        (json!([]), "no assets"),
        (json!(many), "at most 50"),
        (two(json!([1, 2, 3])), "same days"),
        (two(json!([])), "same days"),
        (two(json!(vec![1.0; 5_001])), "5000"),
        (two(json!([1, null, 3])), "row 2"),
        (two(json!(["x"])), "can't be read"),
        (json!([{ "id": "a", "closes": [1, 0, 3, 4] }]), "above 0"),
        (json!([{ "id": "a", "closes": [1, 2] }]), "at least 3"),
        (json!([{ "id": "a", "closes": [1e-300, 1e300, 1] }]), "mistake"),
        (json!([{ "id": "a", "closes": good }, { "id": "a", "closes": good }]), "twice"),
        (json!(5), "must be a list"),
        (Value::Null, "missing"),
    ];
    for (a, words) in &cases {
        for name in ["optimise", "frontier", "estimates", "risk"] {
            let e = run(name, json!({ "assets": a })).unwrap_err();
            assert!(e.contains(words), "{name}: {e} has no “{words}”");
        }
        assert!(run("performance", json!({ "assets": a })).is_err() && run("allocate", json!({ "assets": a })).is_err());
    }
    // A flat asset has no risk to weigh, but it can be held.
    let flat = two(json!(vec![7.0; good.len()]));
    assert!(run("optimise", json!({ "assets": flat })).unwrap_err().contains("never moves"));
    let o = run("risk", json!({ "assets": flat })).unwrap();
    assert!(o["correlation"]["rows"][0][1].is_null() && f(&o, "volatility") > 0.0);
    let o = run("risk", json!({ "assets": [{ "id": "cash", "closes": vec![1.0; 9] }] })).unwrap();
    assert_eq!(f(&o, "measures.0.var"), 0.0);
    assert!(run("performance", json!({ "assets": [{ "id": "cash", "closes": vec![1.0; 9] }] })).unwrap()["sharpe"].is_null());

    let one = json!([{ "id": "a", "closes": good }]);
    for (key, v, words) in [
        ("confidence", json!(1.0), "between"), ("horizon", json!(1.5), "whole"), ("simulations", json!(100_001), "between 100 and 100000"),
        ("weights", json!({ "zzz": 1 }), "not one of the assets"), ("weights", json!([1, 2]), "2 numbers for 1 assets"), ("weights", json!("x"), "number for each asset"),
        ("weights", json!(0), "nothing at risk"), ("confidance", json!(0.9), "no input"), ("benchmark", json!([1, 2, 3]), "same days"),
        ("windows", json!([1.5]), "can't be read"), ("shocks", json!([{ "asset": "a" }]), "both"), ("shocks", json!([{ "benchmark": -0.1 }]), "needs a benchmark"),
        ("simulation", json!("x"), "one of"),
    ] {
        let mut q = json!({ "assets": one });
        q[key] = v;
        let e = run("risk", q).unwrap_err();
        assert!(e.contains(words), "{key}: {e}");
    }
    assert!(run("nothing", json!({})).is_err() && run("risk", json!([])).is_err() && run("risk", Value::Null).is_err());
    assert!(run("project", json!({ "simulations": 100_000, "years": 60 })).unwrap_err().contains("At most"));
    assert!(run("optimise", json!({ "assets": one, "groups": [{ "name": "g", "assets": "a, b" }] })).unwrap_err().contains("b is not one"));
}

#[test]
fn few_rows_and_copies_still_work() {
    let (mut r, b) = draw(5, 4, 9);
    r.push(r[0].clone());
    for m in options("optimise", "method") {
        let o = ask("optimise", &r, json!({ "method": m, "benchmark": closes(&b), "risk_free": -0.5 }));
        // Only a target may be out of reach.
        assert!(o.is_ok(), "{m}: {o:?}");
        assert!(!o.unwrap()["notes"].as_array().unwrap().is_empty());
    }
}

/// The values of a choice.
fn options(name: &str, key: &str) -> Vec<String> {
    let list = catalogue();
    let entry = list.as_array().unwrap().iter().find(|e| e["name"] == name).unwrap().clone();
    let field = entry["inputs"].as_array().unwrap().iter().find(|i| i["key"] == key).unwrap().clone();
    field["options"].as_array().unwrap().iter().map(|o| o["value"].as_str().unwrap().to_string()).collect()
}

/// Top-level keys of a result that the page doesn't draw: names that others
/// refer to, what was asked for, and numbers by id to feed into the next tool.
const NOT_SHOWN: [(&str, &str); 7] = [
    ("optimise", "weights"), ("optimise", "method"), ("estimates", "ids"), ("allocate", "shares"),
    ("risk", "confidence"), ("risk", "horizon"), ("risk", "value"),
];

/// Whether the page finds something to draw for `o` in this result.
fn resolves(o: &Value, r: &Value) -> bool {
    let at = |path: &str, v: &Value| path.split('.').filter(|k| !k.is_empty()).fold(v.clone(), |v, k| v[k].clone());
    let v = at(o["key"].as_str().unwrap(), r);
    let has = |v: &Value, k: &Value| !v[k.as_str().unwrap()].is_null();
    match o["show"].as_str() {
        None => !v.is_null() && !v.is_object() && !v.is_array(),
        Some("note") => v.is_string() || v.as_array().is_some_and(|a| a.iter().all(|s| s.is_string())),
        Some("bars") if o["name"].is_null() => v.as_object().is_some_and(|m| m.values().all(|x| x.is_number())),
        Some("bars") => v.as_array().is_some_and(|a| a.iter().any(|x| has(x, &o["name"]) && has(x, &o["value"]))),
        Some("table") => v.as_array().is_some_and(|a| o["columns"].as_array().unwrap().iter().all(|c| a.iter().any(|x| has(x, &c["key"])))),
        Some("line") => {
            let x = o["x"].as_str().filter(|x| !x.starts_with('@'));
            let keys: Vec<&str> = o["lines"].as_array().unwrap().iter().map(|l| l["key"].as_str().unwrap()).chain(x).collect();
            match v.as_array() {
                Some(a) => !a.is_empty() && a.iter().all(|p| keys.iter().all(|k| p[k].is_number())),
                None => keys.iter().all(|k| v[k].as_array().is_some_and(|a| !a.is_empty() && a.len() == v[keys[0]].as_array().unwrap().len())),
            }
        }
        Some("matrix") => {
            let len = |k: &str| at(o[k].as_str().unwrap(), r).as_array().map_or(0, |a| a.len());
            v.as_array().is_some_and(|a| a.len() == len("rows") && a.iter().all(|x| x.as_array().is_some_and(|x| x.len() == len("cols"))))
        }
        Some(other) => panic!("no such way to show: {other}"),
    }
}

#[test]
fn the_page_can_draw_every_form_and_result() {
    let (r, b) = draw(4, 80, 17);
    let list = catalogue();
    // What only shows when something is filled in.
    let extra = |name: &str| match name {
        "optimise" => vec![
            json!({ "method": "black_litterman", "views": [{ "asset": "A0", "over": "", "return": 0.2 }] }),
            json!({ "method": "risk_parity", "risk_budgets": { "A0": 0.4, "A1": 0.2, "A2": 0.2, "A3": 0.2 } }),
        ],
        "risk" => vec![json!({ "shocks": [{ "name": "Crash", "asset": "A1", "shock": -0.3 }] })],
        "irr" => vec![json!({ "flows": [{ "amount": -100 }, { "amount": 60 }, { "amount": 60 }] }), json!({ "flows": [-1, 5, -6] })],
        _ => vec![],
    };
    const INPUTS: [&str; 15] = ["number", "integer", "money", "rate", "boolean", "text", "date", "choice", "numbers", "rates", "table", "assets", "bars", "series", "per_asset"];
    for e in list.as_array().unwrap() {
        let name = e["name"].as_str().unwrap();
        let fields = e["inputs"].as_array().unwrap();
        let mut keys: Vec<&str> = fields.iter().map(|i| i["key"].as_str().unwrap()).collect();
        for i in fields.iter().chain(fields.iter().flat_map(|i| i["columns"].as_array().into_iter().flatten())) {
            assert!(INPUTS.contains(&i["type"].as_str().unwrap()), "{i}");
            assert!(i["type"] != "per_asset" || i["of"].is_string(), "{i}");
            if let Some(w) = i.get("when") {
                // It hangs on a choice that exists, by values that it has.
                let has = options(name, w["key"].as_str().unwrap());
                assert!(w["is"].as_array().unwrap().iter().all(|v| has.iter().any(|h| v == h)), "{i}");
            }
        }
        assert!(["group", "label", "about"].iter().all(|k| e[k].as_str().is_some_and(|s| !s.is_empty())));
        // Only what the server fills in; all the rest by default.
        let mut base = json!({});
        fields.iter().for_each(|i| match i["type"].as_str().unwrap() {
            "assets" => base["assets"] = assets(&r),
            "series" => base[i["key"].as_str().unwrap()] = json!(closes(&b)),
            _ => {}
        });
        let mut asked = vec![json!({})];
        for i in fields.iter().filter(|i| i["type"] == "choice") {
            asked.extend(i["options"].as_array().unwrap().iter().map(|o| json!({ i["key"].as_str().unwrap(): o["value"] })));
        }
        asked.extend(extra(name));
        let results: Vec<Value> = asked.iter().map(|more| {
            let mut q = base.clone();
            q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            run(name, q).unwrap_or_else(|e| panic!("{name} {more}: {e}"))
        }).collect();
        let outputs = e["outputs"].as_array().unwrap();
        for o in outputs {
            // A column that only some choice fills is looked for on its own.
            let parts: Vec<Value> = match o["columns"].as_array() {
                Some(c) => c.iter().map(|c| { let mut o = o.clone(); o["columns"] = json!([c]); o }).collect(),
                None => vec![o.clone()],
            };
            parts.iter().for_each(|p| assert!(results.iter().any(|r| resolves(p, r)), "{name}: nothing to draw for {p}"));
        }
        let mut shown: Vec<&str> = NOT_SHOWN.iter().filter(|n| n.0 == name).map(|n| n.1).collect();
        for o in outputs {
            shown.push(o["key"].as_str().unwrap().split('.').next().unwrap());
            ["rows", "cols"].iter().filter_map(|k| o[k].as_str()).for_each(|k| shown.push(k));
            if o["key"] == "" {
                shown.extend(o["lines"].as_array().unwrap().iter().map(|l| l["key"].as_str().unwrap()));
            }
        }
        for k in results.iter().flat_map(|r| r.as_object().unwrap().keys()) {
            assert!(shown.contains(&k.as_str()), "{name}: the page never shows {k}");
        }
        keys.sort_unstable();
        assert!(keys.windows(2).all(|w| w[0] != w[1]), "{name} asks for something twice");
    }
}

#[test]
fn helpers() {
    near(quantile(&[1.0, 2.0], 0.5), 1.5, 1e-15);
    near(cdf(0.0), 0.5, 1e-15);
    assert_eq!((limits::percent(0.1234567), limits::percent(1.0), limits::percent(-0.00001)), ("12.35%".into(), "100%".into(), "0%".into()));
}

#[test]
fn the_fundamental_law_by_hand() {
    // 0.6·0.05·√100 = 0.3: 1.2% at 4% of risk; best at 0.3/0.4·15%.
    let o = run("skill", json!({})).unwrap();
    near(f(&o, "information_ratio"), 0.3, 1e-15);
    near(f(&o, "active_return"), 0.012, 1e-15);
    near(f(&o, "right_calls"), 0.525, 1e-15);
    near(f(&o, "best_active_risk"), 0.1125, 1e-15);
    // The squares of the two ratios add up at the best mix: √(0.16 + 0.09).
    near(f(&o, "best_sharpe"), 0.5, 1e-15);
    near(f(&run("skill", json!({ "active_risk": 0.1125 })).unwrap(), "sharpe"), 0.5, 1e-15);
    near(f(&run("skill", json!({ "active_risk": 0 })).unwrap(), "sharpe"), 0.4, 1e-15);
    // N(0.3) and N(0.3·√5) = N(0.67082).
    near(f(&o, "years.0.chance_ahead"), 0.617911, 1e-6);
    near(f(&o, "years.2.chance_ahead"), 0.748833, 1e-5);
    for more in [json!({ "skill": 0 }), json!({ "skill": -0.1 }), json!({ "benchmark_sharpe": -0.1 })] {
        let o = run("skill", more).unwrap();
        assert!(o["best_active_risk"].is_null() && !o["notes"].as_array().unwrap().is_empty());
    }
}
