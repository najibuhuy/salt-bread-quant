//! Whether a good result means anything: the search for settings, what is left
//! of it on bars it hasn't seen, and how often luck alone does as well.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

use super::engine::{on_change, trade, Orders, Rules, Run};
use super::metrics::{cagr, headline, num, per_year, returns, sharpe};
use super::strategies::{Rule, Strategy};
use crate::market::Bar;
use crate::quant::math::{inv_cdf, mean, quantile, var, Rng};
use crate::quant::ta::closes;

/// The most sets of settings tried at once, and the most bars they may take
/// together.
pub const MOST_TRIALS: usize = 2_000;
pub const MOST_WORK: usize = 4_000_000;
const THREADS: usize = 4;

/// A strategy on its markets, to be tried with different settings. The first
/// `skip` bars are for the indicators to settle and are not traded.
pub struct Case<'a> {
    pub strategy: &'static Strategy,
    pub markets: Vec<&'a [Bar]>,
    pub skip: usize,
    pub rules: Rules,
    /// A year's return without risk.
    pub free: f64,
}

/// What a strategy wants over all bars.
pub enum Plan {
    Parts(Vec<f64>),
    Orders(Vec<Orders>),
}

impl Plan {
    /// The orders of the bars `from..to`, beginning with what is due at the
    /// first of them.
    pub fn cut(&self, from: usize, to: usize) -> Vec<Orders> {
        match self {
            Plan::Parts(p) => vec![on_change(&p[from..to])],
            Plan::Orders(all) => all
                .iter()
                .map(|o| {
                    let mut part = o[from..to].to_vec();
                    if let Some(first) = part.first_mut() {
                        *first = o[..=from].iter().rev().find_map(|x| *x);
                    }
                    part
                })
                .collect(),
        }
    }
}

impl<'a> Case<'a> {
    pub fn len(&self) -> usize {
        self.markets[0].len()
    }

    pub fn plan(&self, q: &[f64]) -> Plan {
        match self.strategy.rule {
            Rule::One(f) => Plan::Parts(f(self.markets[0], q)),
            Rule::Many(f) => Plan::Orders(f(&self.markets, q)),
        }
    }

    pub fn window(&self, from: usize, to: usize) -> Vec<&'a [Bar]> {
        let used = if matches!(self.strategy.rule, Rule::One(_)) { 1 } else { self.markets.len() };
        self.markets[..used].iter().map(|m| &m[from..to]).collect()
    }

    pub fn play(&self, plan: &Plan, from: usize, to: usize) -> Run {
        trade(&self.window(from, to), &plan.cut(from, to), &self.rules)
    }

    /// Everything bought in equal parts at the start and kept, at the same
    /// costs.
    pub fn benchmark(&self, from: usize, to: usize) -> Run {
        let m = self.window(from, to);
        let part = 1.0 / m.len() as f64;
        let orders: Vec<Orders> = m.iter().map(|b| (0..b.len()).map(|i| (i == 0).then_some(part)).collect()).collect();
        let rules = Rules { stop: None, target: None, trail: None, leverage: 1.0, ..self.rules.clone() };
        trade(&m, &orders, &rules)
    }
}

/// Runs `f` for 0 to `n` on a few threads; the answers in order.
fn spread<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let mut out: Vec<(usize, T)> = std::thread::scope(|s| {
        let hands: Vec<_> = (0..THREADS.min(n))
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            return mine;
                        }
                        mine.push((i, f(i)));
                    }
                })
            })
            .collect();
        hands.into_iter().flat_map(|h| h.join().expect("a trial panicked")).collect()
    });
    out.sort_by_key(|o| o.0);
    out.into_iter().map(|o| o.1).collect()
}

/// The values to try of each setting, in the strategy's order.
pub type Grid = Vec<Vec<f64>>;

/// All combinations the strategy allows.
fn combinations(s: &Strategy, grid: &Grid) -> Vec<Vec<f64>> {
    let mut all: Vec<Vec<f64>> = vec![vec![]];
    for values in grid {
        all = all.iter().flat_map(|q| values.iter().map(move |v| q.iter().copied().chain([*v]).collect())).collect();
    }
    if let Some((a, b)) = s.ordered {
        let at = |k| s.params.iter().position(|p| p.key == k).unwrap();
        let (a, b) = (at(a), at(b));
        all.retain(|q| q[a] < q[b]);
    }
    all
}

/// The combinations, or why there can't be so many.
pub fn trials(case: &Case, grid: &Grid, rounds: usize) -> Result<Vec<Vec<f64>>, String> {
    let raw: usize = grid.iter().map(Vec::len).fold(1, usize::saturating_mul);
    let most = MOST_TRIALS.min(MOST_WORK / (case.len() * case.markets.len() * rounds).max(1)).max(1);
    if raw > most {
        return Err(format!("{raw} combinations are too many for {} bars; try at most {most}", case.len()));
    }
    let all = combinations(case.strategy, grid);
    if all.is_empty() { Err("no combination of these settings is allowed".into()) } else { Ok(all) }
}

/// The figure settings are chosen by.
pub fn score(run: &Run, start: f64, free: f64, by: &str) -> f64 {
    headline(run, start, free)[by].as_f64().unwrap_or(f64::NEG_INFINITY)
}

pub const OBJECTIVES: [&str; 5] = ["sharpe", "sortino", "calmar", "cagr_pct", "return_pct"];

fn settings(s: &Strategy, q: &[f64]) -> Value {
    s.params.iter().zip(q).map(|(p, v)| (p.key.to_string(), json!(v))).collect::<serde_json::Map<_, _>>().into()
}

/// The Sharpe ratio the best of `n` tries is expected to have when none is any
/// good, for tries whose ratios vary by `spread` (Bailey and López de Prado,
/// 2014).
pub fn best_by_luck(n: usize, spread: f64) -> f64 {
    const EULER: f64 = 0.577_215_664_901_532_9;
    if n < 2 {
        return 0.0;
    }
    let n = n as f64;
    spread.sqrt() * ((1.0 - EULER) * inv_cdf(1.0 - 1.0 / n) + EULER * inv_cdf(1.0 - 1.0 / (n * std::f64::consts::E)))
}

/// The chance that the settings best on one half of the bars are in the lower
/// half of the field on the other: every split of 12 blocks into two sixes
/// (Bailey, Borwein, López de Prado and Zhu, 2017). Each entry is the returns
/// of one try.
pub fn overfit(tries: &[Vec<f64>]) -> Option<f64> {
    const BLOCKS: usize = 12;
    let size = tries.first()?.len() / BLOCKS;
    if tries.len() < 4 || size < 5 {
        return None;
    }
    // Count is alike everywhere, so sums and squares are all a ratio needs.
    let sums: Vec<[(f64, f64); BLOCKS]> = tries
        .iter()
        .map(|r| std::array::from_fn(|b| r[b * size..(b + 1) * size].iter().fold((0.0, 0.0), |(s, q), x| (s + x, q + x * x))))
        .collect();
    let n = (size * BLOCKS / 2) as f64;
    let (mut low, mut all) = (0, 0);
    for half in (0u32..1 << BLOCKS).filter(|m| m.count_ones() == 6) {
        let ratio = |t: &[(f64, f64); BLOCKS], inside: bool| {
            let (s, q) = (0..BLOCKS).filter(|b| (half >> b & 1 == 1) == inside).fold((0.0, 0.0), |(s, q), b| (s + t[b].0, q + t[b].1));
            let wide = q / n - (s / n).powi(2);
            if wide > 1e-30 { s / n / wide.sqrt() } else { f64::NEG_INFINITY }
        };
        let best = sums.iter().map(|t| ratio(t, true)).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?.0;
        let there = ratio(&sums[best], false);
        let beaten = sums.iter().filter(|t| ratio(t, false) < there).count();
        let level = sums.iter().filter(|t| ratio(t, false) == there).count();
        let rank = (beaten as f64 + (level as f64 + 1.0) / 2.0) / (sums.len() + 1) as f64;
        all += 1;
        low += usize::from(rank <= 0.5);
    }
    Some(low as f64 / all as f64)
}

/// Tries all settings of the grid over the bars after `skip`.
pub fn optimise(case: &Case, grid: &Grid, by: &str) -> Result<Value, String> {
    let all = trials(case, grid, 1)?;
    let (from, to, start) = (case.skip, case.len(), case.rules.cash);
    let runs: Vec<(f64, Value, Vec<f64>)> = spread(all.len(), |k| {
        let run = case.play(&case.plan(&all[k]), from, to);
        let head = headline(&run, start, case.free);
        (head[by].as_f64().unwrap_or(f64::NEG_INFINITY), head, returns(&run.equity, start))
    });
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by(|&a, &b| runs[b].0.total_cmp(&runs[a].0));
    let best = order[0];

    let ratios: Vec<f64> = runs.iter().map(|r| sharpe(&r.2, 0.0, 1.0)).filter(|s| s.is_finite()).collect();
    let bars = per_year(&case.markets[0][from..to].iter().map(|b| b.t).collect::<Vec<_>>());
    let luck = if ratios.len() > 1 { best_by_luck(ratios.len(), var(&ratios)) } else { 0.0 };
    // Those one step away in one setting: a lone peak is likely chance.
    let places: Vec<Vec<usize>> =
        all.iter().map(|q| q.iter().zip(grid).map(|(v, g)| g.iter().position(|x| x == v).unwrap()).collect()).collect();
    let beside: Vec<f64> = (0..all.len())
        .filter(|&k| places[k].iter().zip(&places[best]).map(|(a, b)| a.abs_diff(*b)).sum::<usize>() == 1)
        .map(|k| runs[k].0)
        .filter(|s| s.is_finite())
        .collect();

    let moving: Vec<usize> = (0..grid.len()).filter(|&j| grid[j].len() > 1).collect();
    let map = (moving.len() == 2).then(|| {
        let (x, y) = (moving[0], moving[1]);
        let cells: Vec<Vec<Value>> = grid[y]
            .iter()
            .map(|v| {
                grid[x]
                    .iter()
                    .map(|u| all.iter().position(|q| q[x] == *u && q[y] == *v).map_or(Value::Null, |k| num(runs[k].0)))
                    .collect()
            })
            .collect();
        json!({ "x": case.strategy.params[x].key, "y": case.strategy.params[y].key, "xs": grid[x], "ys": grid[y], "scores": cells })
    });
    Ok(json!({
        "objective": by,
        "tried": all.len(),
        "best": { "params": settings(case.strategy, &all[best]), "score": num(runs[best].0) },
        "rows": order.iter().take(50).map(|&k| {
            let mut v = runs[k].1.clone();
            v["params"] = settings(case.strategy, &all[k]);
            v["score"] = num(runs[k].0);
            v
        }).collect::<Vec<_>>(),
        "map": map,
        "evidence": {
            // What the best of this many tries reaches when all are worthless.
            "sharpe_expected_by_luck": num(luck * bars.sqrt()),
            "chance_better_than_luck_pct": num(super::metrics::probable_sharpe(&runs[best].2, luck) * 100.0),
            "chance_overfitted_pct": overfit(&runs.into_iter().map(|r| r.2).collect::<Vec<_>>()).map(|p| p * 100.0),
            "score_of_neighbours": if beside.is_empty() { Value::Null } else { num(mean(&beside)) },
        },
    }))
}

/// Chooses settings on one stretch, trades them on the next, and moves on: the
/// joined second stretches are a record no setting was chosen from. Returns
/// the windows and that record's run, with where it begins.
pub fn walk_forward(case: &Case, grid: &Grid, by: &str, folds: usize, ratio: f64, anchored: bool) -> Result<(Value, Run, usize), String> {
    let all = trials(case, grid, folds)?;
    let len = case.len() - case.skip;
    let test = (len as f64 / (folds as f64 + ratio)) as usize;
    if test < 20 {
        return Err(format!("{len} bars are too few for {folds} windows; each test would have only {test}"));
    }
    let start = case.rules.cash;
    let plans: Vec<Plan> = spread(all.len(), |k| case.plan(&all[k]));
    // The last test ends with the last bar.
    let first = case.len() - folds * test;
    let mut windows = Vec::new();
    let mut chosen = Vec::new();
    for f in 0..folds {
        let split = first + f * test;
        let from = if anchored { case.skip } else { case.skip.max(split.saturating_sub((test as f64 * ratio) as usize)) };
        let scores: Vec<f64> = spread(all.len(), |k| score(&case.play(&plans[k], from, split), start, case.free, by));
        let best = (0..all.len()).max_by(|&a, &b| scores[a].total_cmp(&scores[b])).unwrap();
        let (seen, unseen) = (case.play(&plans[best], from, split), case.play(&plans[best], split - 1, split + test));
        let t = |i: usize| case.markets[0][i].t;
        windows.push(json!({
            "train_from": t(from), "test_from": t(split), "test_to": t(split + test - 1),
            "params": settings(case.strategy, &all[best]),
            "train": headline(&seen, start, case.free), "test": headline(&unseen, start, case.free),
        }));
        chosen.push(best);
    }
    // What is decided at a close is traded in the bar after it, so a window's
    // settings speak from the bar before it on.
    let whose = |i: usize| chosen[((i + 1).saturating_sub(first) / test).min(folds - 1)];
    let joined = match &plans[chosen[0]] {
        Plan::Parts(_) => Plan::Parts(
            (0..case.len()).map(|i| match &plans[whose(i)] { Plan::Parts(p) => p[i], Plan::Orders(_) => unreachable!() }).collect(),
        ),
        Plan::Orders(o) => Plan::Orders(
            (0..o.len())
                .map(|a| {
                    (0..case.len())
                        .map(|i| match &plans[whose(i)] {
                            // New settings begin with what they already hold.
                            Plan::Orders(o) if i > 0 && whose(i) != whose(i - 1) => o[a][..=i].iter().rev().find_map(|x| *x),
                            Plan::Orders(o) => o[a][i],
                            Plan::Parts(_) => unreachable!(),
                        })
                        .collect()
                })
                .collect(),
        ),
    };
    let run = case.play(&joined, first - 1, case.len());
    let years = |n: usize| n as f64 / per_year(&run.times);
    let after = cagr(*run.equity.last().unwrap(), start, years(run.equity.len())) * 100.0;
    let before: Vec<f64> = windows.iter().filter_map(|w| w["train"]["cagr_pct"].as_f64()).collect();
    let won = windows.iter().filter(|w| w["test"]["return_pct"].as_f64().is_some_and(|r| r > 0.0)).count();
    let v = json!({
        "tried": all.len(),
        "windows": windows,
        "windows_won": won,
        "train_cagr_pct": num(mean(&before)),
        "test_cagr_pct": num(after),
        // Pardo's efficiency: how much of the return survives.
        "efficiency_pct": num(if mean(&before) > 0.0 { after / mean(&before) * 100.0 } else { f64::NAN }),
    });
    Ok((v, run, first - 1))
}

/// Many other orders in which the same returns could have come: blocks of
/// random length, `block` bars on average (Politis and Romano, 1994).
pub fn monte_carlo(r: &[f64], times: &[i64], sims: usize, block: f64, seed: u64) -> Value {
    let n = r.len();
    let points: Vec<usize> = {
        let k = n.min(120);
        (1..=k).map(|j| j * n / k - 1).collect()
    };
    let paths: Vec<(Vec<f64>, f64)> = spread(sims, |s| {
        let mut g = Rng::new(seed.wrapping_add(s as u64).wrapping_mul(0x9E37_79B9));
        let (mut at, mut value, mut top, mut deep) = (g.below(n), 1.0_f64, 1.0_f64, 0.0_f64);
        let mut seen = Vec::with_capacity(points.len());
        let mut next = 0;
        for i in 0..n {
            if g.unit() < 1.0 / block {
                at = g.below(n);
            }
            value *= 1.0 + r[at];
            at = (at + 1) % n;
            top = top.max(value);
            deep = deep.min(value / top - 1.0);
            if points[next.min(points.len() - 1)] == i {
                seen.push((value - 1.0) * 100.0);
                next += 1;
            }
        }
        (seen, deep * 100.0)
    });
    let of = |x: Vec<f64>| json!([0.05, 0.25, 0.5, 0.75, 0.95].map(|p| num(quantile(&x, p))));
    let ends: Vec<f64> = paths.iter().map(|p| *p.0.last().unwrap()).collect();
    let deeps: Vec<f64> = paths.iter().map(|p| p.1).collect();
    let share = |x: &[f64], f: &dyn Fn(f64) -> bool| num(x.iter().filter(|v| f(**v)).count() as f64 / sims as f64 * 100.0);
    json!({
        "sims": sims,
        "block": block,
        "percentiles": [5, 25, 50, 75, 95],
        "times": points.iter().map(|&i| times[i]).collect::<Vec<_>>(),
        "paths": (0..points.len()).map(|j| of(paths.iter().map(|p| p.0[j]).collect())).collect::<Vec<_>>(),
        "return_pct": of(ends.clone()),
        "max_drawdown_pct": of(deeps.clone()),
        "chance_of_loss_pct": share(&ends, &|v| v < 0.0),
        "chance_of_halving_pct": share(&deeps, &|v| v <= -50.0),
    })
}

/// How often the same holdings, moved to other times, would have done as well:
/// about 50% when the timing is worth nothing. `None` when what was held never
/// changed.
pub fn timing_by_luck(bars: &[Bar], net: &[f64]) -> Option<f64> {
    let c = closes(bars);
    let r: Vec<f64> = c.windows(2).map(|w| w[1] / w[0] - 1.0).collect();
    let n = r.len();
    if n < 60 || var(&net[..n]) < 1e-12 {
        return None;
    }
    let gain = |by: usize| (0..n).map(|i| (net[(i + by) % n] * r[i]).max(-0.999_999).ln_1p()).sum::<f64>();
    let real = gain(0);
    // Not so near that it is still almost the same.
    let (near, far) = (n / 20 + 1, n - n / 20 - 1);
    let step = ((far - near) / 1000).max(1);
    let shifts: Vec<usize> = (near..far).step_by(step).collect();
    let better = shifts.iter().filter(|&&s| gain(s) >= real).count();
    Some((better + 1) as f64 / (shifts.len() + 1) as f64)
}

/// The same run with its costs so many times as high.
pub fn cost_levels(case: &Case, plan: &Plan) -> Value {
    let r = &case.rules;
    [0.0, 0.5, 1.0, 2.0, 3.0]
        .map(|x| {
            let rules = Rules { fee: r.fee * x, fee_min: r.fee_min * x, sell_tax: r.sell_tax * x, slip: r.slip * x, ..r.clone() };
            let run = trade(&case.window(case.skip, case.len()), &plan.cut(case.skip, case.len()), &rules);
            let h = headline(&run, r.cash, case.free);
            json!({ "times": x, "return_pct": h["return_pct"], "sharpe": h["sharpe"] })
        })
        .to_vec()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::backtest::strategies::find;
    use crate::quant::ta::tests::walk;

    fn case<'a>(id: &str, m: &'a [Vec<Bar>], skip: usize) -> Case<'a> {
        Case { strategy: find(id).unwrap(), markets: m.iter().map(|b| &b[..]).collect(), skip, rules: Rules::default(), free: 0.0 }
    }

    /// Prices that swing round a rising line: a trend a fast average catches.
    fn waves(n: usize) -> Vec<Bar> {
        let mut r = Rng::new(6);
        let p = |i: usize| 100.0 * (0.0004 * i as f64 + 0.25 * (i as f64 / 35.0).sin()).exp();
        (0..n)
            .map(|i| {
                let (o, c) = (p(i), p(i + 1) * (1.0 + 0.004 * r.normal()));
                Bar { t: i as i64 * 86_400_000, o, h: o.max(c) * 1.001, l: o.min(c) * 0.999, c, v: 1.0 }
            })
            .collect()
    }

    #[test]
    fn luck_grows_with_the_number_of_tries() {
        // The expected highest of n normals: 1.5388 of 10 and 2.5076 of 100 by
        // the tables, which the formula comes near.
        assert!((best_by_luck(10, 1.0) - 1.5388).abs() < 0.05, "{}", best_by_luck(10, 1.0));
        assert!((best_by_luck(100, 1.0) - 2.5076).abs() < 0.03, "{}", best_by_luck(100, 1.0));
        assert_eq!(best_by_luck(1, 1.0), 0.0);
    }

    #[test]
    fn noise_is_overfitted_and_skill_is_not() {
        let mut g = Rng::new(12);
        let mut draw = || -> Vec<Vec<f64>> { (0..30).map(|_| (0..240).map(|_| 0.01 * g.normal()).collect()).collect() };
        // What is best on one half of noise is anywhere on the other: one half
        // on average, though one sample can be far from it.
        let chances: Vec<f64> = (0..30).map(|_| overfit(&draw()).unwrap()).collect();
        assert!((mean(&chances) - 0.5).abs() < 0.15, "{}", mean(&chances));
        let noise = draw();
        let mut skill = noise.clone();
        skill[7].iter_mut().for_each(|x| *x += 0.006);
        assert!(overfit(&skill).unwrap() < 0.02);
        assert!(overfit(&noise[..2]).is_none() && overfit(&[]).is_none());
    }

    #[test]
    fn the_grid_is_searched_whole_and_in_bounds() {
        let m = [waves(700)];
        let c = case("sma_cross", &m, 100);
        let grid: Grid = vec![vec![3.0, 10.0, 40.0], vec![10.0, 40.0, 90.0]];
        let v = optimise(&c, &grid, "sharpe").unwrap();
        // 10 and 10, 40 and 10, 40 and 40 are not allowed.
        assert_eq!(v["tried"], 6);
        assert_eq!(v["best"]["params"]["fast"], 3.0);
        assert!(v["map"]["scores"][0][1].is_null() && v["map"]["scores"][0][0].is_number());
        let scores: Vec<f64> = v["rows"].as_array().unwrap().iter().map(|r| r["score"].as_f64().unwrap()).collect();
        assert!(scores.windows(2).all(|w| w[0] >= w[1]));
        // The best on its own gives the same figure.
        let q = [v["best"]["params"]["fast"].as_f64().unwrap(), v["best"]["params"]["slow"].as_f64().unwrap()];
        assert_eq!(score(&c.play(&c.plan(&q), 100, 700), 100_000.0, 0.0, "sharpe"), scores[0]);
        let wide: Grid = vec![(1..=100).map(f64::from).collect(), (1..=100).map(f64::from).collect()];
        assert!(optimise(&c, &wide, "sharpe").unwrap_err().contains("too many"));
    }

    #[test]
    fn walking_forward_never_uses_what_comes_after() {
        let whole = waves(900);
        let grid: Grid = vec![vec![3.0, 10.0, 20.0], vec![30.0, 60.0]];
        let m = [whole.clone()];
        let (v, run, from) = walk_forward(&case("sma_cross", &m, 60), &grid, "sharpe", 4, 3.0, false).unwrap();
        // 840 bars: four tests of 120, from bar 420 on.
        assert_eq!((from, run.equity.len(), v["windows"].as_array().unwrap().len()), (419, 481, 4));
        assert!(v["test_cagr_pct"].as_f64().unwrap() > 0.0);
        // Other prices in the last test change nothing before it.
        let mut other = whole;
        other[780..].iter_mut().for_each(|b| (b.o, b.h, b.l, b.c) = (b.o * 0.5, b.h * 0.5, b.l * 0.5, b.c * 0.5));
        let m = [other];
        let (w, again, _) = walk_forward(&case("sma_cross", &m, 60), &grid, "sharpe", 4, 3.0, false).unwrap();
        assert_eq!(run.equity[..361], again.equity[..361]);
        for f in 0..4 {
            assert_eq!(v["windows"][f]["params"], w["windows"][f]["params"]);
        }
        assert!(walk_forward(&case("sma_cross", &m, 800), &grid, "sharpe", 4, 3.0, false).unwrap_err().contains("too few"));
    }

    #[test]
    fn several_markets_can_be_searched_too() {
        let m: Vec<Vec<Bar>> = (0..4).map(|k| walk(600, 30 + k)).collect();
        let c = case("rotation", &m, 130);
        let grid: Grid = vec![vec![20.0, 60.0], vec![1.0, 2.0], vec![10.0]];
        assert_eq!(optimise(&c, &grid, "calmar").unwrap()["tried"], 4);
        let (v, run, _) = walk_forward(&c, &grid, "return_pct", 3, 2.0, true).unwrap();
        assert!(v["windows"].as_array().unwrap().len() == 3 && !run.trades.is_empty());
        assert_eq!(c.benchmark(130, 600).trades.len(), 4);
    }

    #[test]
    fn other_orders_of_the_same_returns() {
        let mut g = Rng::new(3);
        let r: Vec<f64> = (0..500).map(|_| 0.001 + 0.01 * g.normal()).collect();
        let t: Vec<i64> = (0..500).collect();
        let v = monte_carlo(&r, &t, 1500, 10.0, 1);
        assert_eq!(v, monte_carlo(&r, &t, 1500, 10.0, 1));
        assert_ne!(v, monte_carlo(&r, &t, 1500, 10.0, 2));
        assert_eq!((v["paths"].as_array().unwrap().len(), v["times"][119].as_i64()), (120, Some(499)));
        // Half of them end on either side of the usual end.
        let usual = ((mean(&r.iter().map(|x| x.ln_1p()).collect::<Vec<_>>()) * 500.0).exp() - 1.0) * 100.0;
        let mid = v["return_pct"][2].as_f64().unwrap();
        assert!((mid - usual).abs() < 6.0, "{mid} {usual}");
        // Without any variety all are the same.
        let flat = monte_carlo(&[0.01; 50], &t[..50], 100, 5.0, 1);
        assert_eq!(flat["return_pct"][0], flat["return_pct"][4]);
        assert_eq!(flat["max_drawdown_pct"][0], 0.0);
        assert_eq!(monte_carlo(&[0.01], &[7], 10, 5.0, 1)["paths"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn good_timing_is_told_from_luck() {
        let b = walk(800, 17);
        let c = closes(&b);
        // Knows the next close: no real strategy can.
        let seer: Vec<f64> = (0..800).map(|i| f64::from(i + 1 < 800 && c[(i + 1).min(799)] > c[i])).collect();
        assert!(timing_by_luck(&b, &seer).unwrap() < 0.01);
        let mut g = Rng::new(5);
        let chances: Vec<f64> = (0..40)
            .map(|_| timing_by_luck(&b, &(0..800).map(|_| g.below(2) as f64).collect::<Vec<_>>()).unwrap())
            .collect();
        assert!((mean(&chances) - 0.5).abs() < 0.17, "{}", mean(&chances));
        assert!(timing_by_luck(&b, &[1.0; 800]).is_none());
    }

    #[test]
    fn higher_costs_earn_less() {
        let m = [waves(500)];
        let mut c = case("sma_cross", &m, 60);
        c.rules = Rules { fee: 0.002, slip: 0.001, ..Rules::default() };
        let v = cost_levels(&c, &c.plan(&[5.0, 20.0]));
        let r: Vec<f64> = v.as_array().unwrap().iter().map(|x| x["return_pct"].as_f64().unwrap()).collect();
        assert!(r.windows(2).all(|w| w[0] > w[1]), "{r:?}");
    }
}
