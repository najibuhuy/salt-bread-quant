//! Backtests: strategies, the engine that trades them, and what came of it.

pub mod engine;
pub mod metrics;
pub mod robust;
pub mod strategies;

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::market::Bar;
use engine::{Reason, Rules, Run};
use metrics::{headline, num, probable_sharpe, report, returns, sharpe, underwater};
use robust::{Case, Grid, Plan};
use strategies::{Param, Rule, Strategy, ALL};

/// The fewest bars worth a verdict.
const LEAST: usize = 60;
/// Trades told one by one; the figures count all.
const MOST_TRADES: usize = 1_000;

/// What to test. Percentages are written as people do: 0.1 is 0.1%.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Ask {
    pub strategy: String,
    /// Settings that differ from the strategy's own.
    pub params: HashMap<String, f64>,
    pub cash: f64,
    pub fee_pct: f64,
    pub fee_min: f64,
    pub sell_tax_pct: f64,
    pub slip_pct: f64,
    pub lot: f64,
    pub leverage: f64,
    pub borrow_pct: f64,
    pub interest_pct: f64,
    pub stop_pct: Option<f64>,
    pub target_pct: Option<f64>,
    pub trail_pct: Option<f64>,
    pub short: bool,
    /// A year's return without risk.
    pub free_pct: f64,
    /// Settings to try, each from, to and by how much.
    pub grid: HashMap<String, [f64; 3]>,
    pub objective: String,
    pub folds: usize,
    /// How many times as long as a test the stretch before it is.
    pub ratio: f64,
    pub anchored: bool,
    pub sims: usize,
    pub block: f64,
    pub seed: u64,
}

impl Default for Ask {
    fn default() -> Self {
        Self {
            strategy: "sma_cross".into(),
            params: HashMap::new(),
            cash: 100_000.0,
            fee_pct: 0.1,
            fee_min: 0.0,
            sell_tax_pct: 0.0,
            slip_pct: 0.05,
            lot: 0.0,
            leverage: 1.0,
            borrow_pct: 0.0,
            interest_pct: 0.0,
            stop_pct: None,
            target_pct: None,
            trail_pct: None,
            short: false,
            free_pct: 0.0,
            grid: HashMap::new(),
            objective: "sharpe".into(),
            folds: 5,
            ratio: 3.0,
            anchored: false,
            sims: 2_000,
            block: 20.0,
            seed: 1,
        }
    }
}

fn within(what: &str, x: f64, low: f64, high: f64) -> Result<f64, String> {
    // Also turns away a NaN.
    if x >= low && x <= high { Ok(x) } else { Err(format!("{what} must be from {low} to {high}")) }
}

impl Ask {
    fn rules(&self) -> Result<Rules, String> {
        let part = |what: &str, x: Option<f64>| x.map(|x| within(what, x, 0.01, 99.0).map(|x| x / 100.0)).transpose();
        Ok(Rules {
            cash: within("cash", self.cash, 1.0, 1e15)?,
            fee: within("fee_pct", self.fee_pct, 0.0, 10.0)? / 100.0,
            fee_min: within("fee_min", self.fee_min, 0.0, 1e9)?,
            sell_tax: within("sell_tax_pct", self.sell_tax_pct, 0.0, 10.0)? / 100.0,
            slip: within("slip_pct", self.slip_pct, 0.0, 10.0)? / 100.0,
            lot: within("lot", self.lot, 0.0, 1e9)?,
            leverage: within("leverage", self.leverage, 0.1, 10.0)?,
            borrow: within("borrow_pct", self.borrow_pct, 0.0, 200.0)? / 100.0,
            interest: within("interest_pct", self.interest_pct, 0.0, 200.0)? / 100.0,
            stop: part("stop_pct", self.stop_pct)?,
            target: part("target_pct", self.target_pct)?,
            trail: part("trail_pct", self.trail_pct)?,
            short: self.short,
        })
    }

    fn settings(&self, s: &Strategy) -> Result<Vec<f64>, String> {
        if let Some(k) = self.params.keys().find(|k| s.params.iter().all(|p| p.key != k.as_str())) {
            return Err(format!("{} has no setting {k:?}", s.id));
        }
        let q: Vec<f64> = s
            .params
            .iter()
            .map(|p| within(p.key, self.params.get(p.key).copied().unwrap_or(p.default), p.min, p.max))
            .collect::<Result<_, _>>()?;
        if let Some((a, b)) = s.ordered {
            let of = |k| q[s.params.iter().position(|p| p.key == k).unwrap()];
            if of(a) >= of(b) {
                return Err(format!("{a} must be below {b}"));
            }
        }
        Ok(q)
    }

    /// What to try of each setting. When nothing is said, the first two go from
    /// half to twice what they are.
    fn grid(&self, s: &Strategy, q: &[f64]) -> Result<Grid, String> {
        if let Some(k) = self.grid.keys().find(|k| s.params.iter().all(|p| p.key != k.as_str())) {
            return Err(format!("{} has no setting {k:?}", s.id));
        }
        if s.params.is_empty() {
            return Err(format!("{} has no settings to try", s.id));
        }
        let steps = |p: &Param, from: f64, to: f64, by: f64| -> Result<Vec<f64>, String> {
            let (from, to) = (within(p.key, from, p.min, p.max)?, within(p.key, to, p.min, p.max)?);
            if !(by > 0.0) || to < from || (to - from) / by > 500.0 {
                return Err(format!("{}: from, to and by don't make a list of at most 500", p.key));
            }
            let n = ((to - from) / by + 1e-9) as usize;
            // Free of the dust that adding a step many times gathers.
            Ok((0..=n).map(|i| ((from + by * i as f64) * 1e9).round() / 1e9).collect())
        };
        s.params
            .iter()
            .zip(q)
            .enumerate()
            .map(|(i, (p, v))| match self.grid.get(p.key) {
                Some([from, to, by]) => steps(p, *from, *to, *by),
                None if self.grid.is_empty() && i < 2 => {
                    let (a, b) = if *v >= 0.0 { (v * 0.5, v * 2.0) } else { (v * 2.0, v * 0.5) };
                    let on = |x: f64| (p.min + ((x - p.min) / p.step).round() * p.step).clamp(p.min, p.max);
                    let (a, b) = (on(a), on(b));
                    let by = (((b - a) / 7.0 / p.step).ceil()).max(1.0) * p.step;
                    steps(p, a, b, by)
                }
                None => Ok(vec![*v]),
            })
            .collect()
    }
}

/// Keeps the bars all markets have, matched by day for daily bars and longer,
/// as exchanges open at different hours. The times are the first market's.
pub fn align(markets: Vec<Vec<Bar>>, daily: bool) -> Vec<Vec<Bar>> {
    let key = |b: &Bar| if daily { (b.t + 6 * 3_600_000).div_euclid(86_400_000) } else { b.t };
    let sound = |b: &Bar| [b.o, b.h, b.l, b.c].iter().all(|p| p.is_finite() && *p > 0.0) && b.v.is_finite();
    let maps: Vec<HashMap<i64, Bar>> =
        markets.iter().map(|m| m.iter().filter(|b| sound(b)).map(|b| (key(b), *b)).collect()).collect();
    let Some(first) = maps.first() else { return Vec::new() };
    let mut days: Vec<i64> = first.keys().copied().filter(|k| maps.iter().all(|m| m.contains_key(k))).collect();
    days.sort_unstable();
    maps.iter().map(|m| days.iter().map(|d| Bar { t: first[d].t, ..m[d] }).collect()).collect()
}

/// A market's id and its bars; all of them aligned.
pub type Series = (String, Vec<Bar>);

fn curve(run: &Run, other: &Run, start: f64) -> Value {
    let all = |x: &[f64]| x.iter().map(|v| num(*v)).collect::<Vec<_>>();
    json!({
        "times": run.times,
        "equity": all(&run.equity),
        "benchmark": all(&other.equity),
        "drawdown_pct": underwater(&run.equity, start).iter().map(|u| num(u * 100.0)).collect::<Vec<_>>(),
        "held": all(&run.net),
    })
}

fn told(run: &Run, ids: &[Series]) -> Vec<Value> {
    let from = run.trades.len().saturating_sub(MOST_TRADES);
    run.trades[from..]
        .iter()
        .map(|t| {
            let mut v = json!(t);
            v["id"] = ids[t.asset].0.clone().into();
            v
        })
        .collect()
}

/// What the strategy wants after the last bar, for the next one's open. Without
/// `short` a wish to be short is one to hold nothing, as the engine takes it.
fn now(plan: &Plan, ids: &[Series], short: bool) -> Value {
    let may = |part: f64| if short { part } else { part.max(0.0) };
    let holds: Vec<(f64, bool)> = match plan {
        Plan::Parts(p) => {
            let last = may(p.last().copied().unwrap_or(0.0));
            vec![(last, p.len() > 1 && may(p[p.len() - 2]) != last)]
        }
        Plan::Orders(o) => o.iter().map(|o| (may(o.iter().rev().find_map(|x| *x).unwrap_or(0.0)), o.last().is_some_and(Option::is_some))).collect(),
    };
    holds.iter().zip(ids).map(|((part, new), s)| json!({ "id": s.0, "part": num(*part), "new": new })).collect()
}

fn case<'a>(s: &'static Strategy, all: &'a [Series], warm: usize, ask: &Ask) -> Result<Case<'a>, String> {
    if all.len() < s.markets {
        return Err(format!("{} needs at least {} markets", s.name, s.markets));
    }
    let n = all[0].1.len();
    let skip = warm.min(n.saturating_sub(LEAST));
    if n < LEAST {
        return Err(format!("only {n} bars in common; at least {LEAST} are needed"));
    }
    Ok(Case {
        strategy: s,
        markets: all.iter().map(|m| &m.1[..]).collect(),
        skip,
        rules: ask.rules()?,
        free: within("free_pct", ask.free_pct, -10.0, 100.0)? / 100.0,
    })
}

/// Every strategy with its own settings on the same markets.
fn compare(all: &[Series], warm: usize, ask: &Ask) -> Result<Value, String> {
    let list: Vec<&'static Strategy> = ALL.iter().filter(|s| if all.len() > 1 { s.markets > 1 } else { s.markets == 1 }).collect();
    let mut rows = Vec::new();
    let mut other = Value::Null;
    for s in list {
        let c = case(s, all, warm, ask)?;
        let q: Vec<f64> = s.params.iter().map(|p| p.default).collect();
        let run = c.play(&c.plan(&q), c.skip, c.len());
        if other.is_null() {
            other = headline(&c.benchmark(c.skip, c.len()), c.rules.cash, c.free);
        }
        let mut v = headline(&run, c.rules.cash, c.free);
        v["strategy"] = s.id.into();
        v["name"] = s.name.into();
        v["group"] = s.group.into();
        rows.push((v, returns(&run.equity, c.rules.cash)));
    }
    let ratios: Vec<f64> = rows.iter().map(|r| sharpe(&r.1, 0.0, 1.0)).filter(|s| s.is_finite()).collect();
    let luck = if ratios.len() > 1 { robust::best_by_luck(ratios.len(), crate::quant::math::var(&ratios)) } else { 0.0 };
    let of = |r: &(Value, Vec<f64>)| r.0["sharpe"].as_f64().unwrap_or(f64::NEG_INFINITY);
    rows.sort_by(|a, b| of(b).total_cmp(&of(a)));
    Ok(json!({
        "chance_best_better_than_luck_pct": num(probable_sharpe(&rows[0].1, luck) * 100.0),
        "benchmark": other,
        "rows": rows.into_iter().map(|r| r.0).collect::<Vec<_>>(),
    }))
}

pub const KINDS: [&str; 5] = ["backtest", "optimise", "walk_forward", "monte_carlo", "compare"];

/// Answers a question of one of the `KINDS` about aligned markets, the first
/// `warm` bars of which come before the test.
pub fn run(kind: &str, all: &[Series], warm: usize, ask: &Ask) -> Result<Value, String> {
    if all.is_empty() {
        return Err("no market was given".into());
    }
    if kind == "compare" {
        return compare(all, warm, ask);
    }
    let s = strategies::find(&ask.strategy).ok_or_else(|| format!("no strategy {:?}", ask.strategy.chars().take(40).collect::<String>()))?;
    let c = case(s, all, warm, ask)?;
    let q = ask.settings(s)?;
    let (from, to, start) = (c.skip, c.len(), c.rules.cash);
    let by = ask.objective.as_str();
    if !robust::OBJECTIVES.contains(&by) {
        return Err(format!("objective must be one of {}", robust::OBJECTIVES.join(", ")));
    }
    let params: serde_json::Map<String, Value> = s.params.iter().zip(&q).map(|(p, v)| (p.key.into(), json!(v))).collect();
    let mut out = match kind {
        "backtest" => {
            let plan = c.plan(&q);
            let (run, other) = (c.play(&plan, from, to), c.benchmark(from, to));
            let bars = &c.markets[0][from..to];
            // Moving one market's holdings about says nothing about a basket.
            let luck = matches!(s.rule, Rule::One(_)).then(|| robust::timing_by_luck(bars, &run.net)).flatten();
            json!({
                "report": report(&run, start, c.free, bars, Some(&other)),
                "curve": curve(&run, &other, start),
                "trades": told(&run, all),
                "now": now(&plan, all, c.rules.short),
                "cost_levels": robust::cost_levels(&c, &plan),
                "chance_timing_is_luck_pct": luck.map(|p| p * 100.0),
            })
        }
        "optimise" => robust::optimise(&c, &ask.grid(s, &q)?, by)?,
        "walk_forward" => {
            let folds = within("folds", ask.folds as f64, 2.0, 20.0)? as usize;
            let ratio = within("ratio", ask.ratio, 0.5, 20.0)?;
            let (mut v, run, first) = robust::walk_forward(&c, &ask.grid(s, &q)?, by, folds, ratio, ask.anchored)?;
            let other = c.benchmark(first, to);
            v["report"] = report(&run, start, c.free, &c.markets[0][first..to], Some(&other));
            v["curve"] = curve(&run, &other, start);
            v
        }
        "monte_carlo" => {
            let run = c.play(&c.plan(&q), from, to);
            let sims = within("sims", ask.sims as f64, 100.0, 20_000.0)? as usize;
            if sims * (to - from) > 50_000_000 {
                return Err(format!("at most {} runs of {} bars", 50_000_000 / (to - from), to - from));
            }
            if run.trades.iter().all(|t| t.reason == Reason::Open) && run.trades.is_empty() {
                return Err("the strategy never traded, so there is nothing to shuffle".into());
            }
            let block = within("block", ask.block, 1.0, 500.0)?;
            let mut v = robust::monte_carlo(&returns(&run.equity, start), &run.times, sims, block, ask.seed);
            v["real"] = headline(&run, start, c.free);
            v
        }
        _ => return Err(format!("no test {:?}; there are {}", kind.chars().take(40).collect::<String>(), KINDS.join(", "))),
    };
    out["strategy"] = json!({ "id": s.id, "name": s.name, "params": params });
    Ok(out)
}

pub fn catalogue() -> Value {
    json!({ "strategies": ALL, "objectives": robust::OBJECTIVES, "kinds": KINDS })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::ta::tests::walk;

    fn series(k: usize, n: usize) -> Vec<Series> {
        (0..k).map(|i| (format!("X:M{i}"), walk(n, 60 + i as u64))).collect()
    }

    fn ask(v: Value) -> Ask {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn every_kind_answers_for_one_market() {
        let m = series(1, 700);
        let a = ask(json!({ "params": { "fast": 5, "slow": 15 }, "short": true }));
        let v = run("backtest", &m, 200, &a).unwrap();
        assert_eq!(v["curve"]["times"].as_array().unwrap().len(), 500);
        assert_eq!(v["curve"]["benchmark"].as_array().unwrap().len(), 500);
        assert_eq!(v["strategy"]["params"]["slow"], 15.0);
        assert_eq!(v["trades"][0]["id"], "X:M0");
        assert!(v["report"]["benchmark"]["beta"].is_number() && v["now"][0]["part"].as_f64().unwrap().abs() == 1.0);
        let v = run("optimise", &m, 200, &ask(json!({}))).unwrap();
        // 10 to 40 by 5 and 25 to 100 by 11, less those out of order.
        assert!(v["tried"].as_u64().unwrap() > 30 && v["map"]["x"] == "fast", "{}", v["tried"]);
        let v = run("walk_forward", &m, 200, &ask(json!({ "folds": 3, "grid": { "fast": [5, 15, 5] } }))).unwrap();
        assert_eq!((v["windows"].as_array().unwrap().len(), v["tried"].as_u64()), (3, Some(3)));
        let v = run("monte_carlo", &m, 200, &ask(json!({ "sims": 200 }))).unwrap();
        assert!(v["real"]["return_pct"].is_number());
        let v = run("compare", &m, 200, &ask(json!({}))).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), ALL.iter().filter(|s| s.markets == 1).count());
    }

    #[test]
    fn without_short_selling_the_advice_is_never_to_go_short() {
        let m = series(1, 400);
        let falling = Plan::Parts(vec![1.0, 1.0, -1.0]);
        assert_eq!(now(&falling, &m, true), json!([{ "id": "X:M0", "part": -1.0, "new": true }]));
        assert_eq!(now(&falling, &m, false), json!([{ "id": "X:M0", "part": 0.0, "new": true }]));
        // Flat to short is no news to someone who can't go short.
        assert_eq!(now(&Plan::Parts(vec![0.0, -1.0]), &m, false)[0]["new"], false);
    }

    #[test]
    fn and_for_several() {
        let m = series(4, 500);
        for s in ALL.iter().filter(|s| s.markets > 1) {
            let v = run("backtest", &m, 150, &ask(json!({ "strategy": s.id, "short": true }))).unwrap();
            assert_eq!(v["now"].as_array().unwrap().len(), 4, "{}", s.id);
            assert!(v["chance_timing_is_luck_pct"].is_null());
        }
        assert!(run("compare", &m, 150, &ask(json!({}))).unwrap()["rows"].as_array().unwrap().len() > 5);
        assert!(run("backtest", &m[..1], 0, &ask(json!({ "strategy": "pairs" }))).unwrap_err().contains("at least 2"));
    }

    #[test]
    fn wrong_questions_are_told_so() {
        let m = series(1, 300);
        for (v, word) in [
            (json!({ "strategy": "nope" }), "no strategy"),
            (json!({ "params": { "speed": 3 } }), "no setting"),
            (json!({ "params": { "fast": 60 } }), "below"),
            (json!({ "params": { "fast": 1e9 } }), "from 1 to 200"),
            (json!({ "cash": 0 }), "cash"),
            (json!({ "leverage": 50 }), "leverage"),
            (json!({ "stop_pct": 0 }), "stop_pct"),
            (json!({ "objective": "luck" }), "objective"),
        ] {
            let e = run("backtest", &m, 0, &ask(v)).unwrap_err();
            assert!(e.contains(word), "{e}");
        }
        for g in [json!({ "fast": [1, 100, 0] }), json!({ "fast": [50, 10, 1] }), json!({ "fast": [1, 200, 0.1] })] {
            assert!(run("optimise", &m, 0, &ask(json!({ "grid": g }))).is_err());
        }
        assert!(run("optimise", &m, 0, &ask(json!({ "strategy": "hold" }))).unwrap_err().contains("no settings"));
        assert!(run("backtest", &series(1, 40), 0, &ask(json!({}))).unwrap_err().contains("only 40"));
        assert!(run("backtest", &[], 0, &ask(json!({}))).is_err() && run("guess", &m, 0, &ask(json!({}))).is_err());
        // Longer than there is: some bars are still left to trade.
        assert!(run("backtest", &m, 5_000, &ask(json!({}))).is_ok());
    }

    #[test]
    fn every_strategy_can_be_searched_by_default() {
        let m = series(3, 260);
        for s in ALL.iter().filter(|s| !s.params.is_empty()) {
            let a = ask(json!({ "strategy": s.id, "short": true }));
            let g = a.grid(s, &a.settings(s).unwrap()).unwrap();
            assert!(g.iter().map(Vec::len).product::<usize>() <= 100, "{} {g:?}", s.id);
            assert!(run("optimise", &m, 100, &a).is_ok(), "{}", s.id);
        }
    }

    #[test]
    fn markets_are_matched_by_day() {
        let day = 86_400_000;
        let b = |t: i64, c: f64| Bar { t, o: c, h: c, l: c, c, v: 1.0 };
        // New York opens at 14:30, London's currencies at 23:00 the evening
        // before in summer, and one of each has a day the other lacks.
        let us: Vec<Bar> = [3, 4, 5, 7].iter().map(|d| b(d * day + 52_200_000, *d as f64)).collect();
        let fx: Vec<Bar> = [3, 5, 6, 7].iter().map(|d| b(d * day - 3_600_000, 10.0 + *d as f64)).collect();
        let m = align(vec![us.clone(), fx], true);
        assert_eq!(m[0].iter().map(|b| b.c).collect::<Vec<_>>(), [3.0, 5.0, 7.0]);
        assert_eq!(m[1].iter().map(|b| b.c).collect::<Vec<_>>(), [13.0, 15.0, 17.0]);
        assert!(m[0].iter().zip(&m[1]).all(|(a, b)| a.t == b.t));
        // A bar without a price is no bar.
        let mut bad = us.clone();
        bad[1].l = 0.0;
        assert_eq!(align(vec![bad], true)[0].len(), 3);
        assert!(align(vec![us, vec![]], false)[1].is_empty() && align(vec![], true).is_empty());
    }
}
