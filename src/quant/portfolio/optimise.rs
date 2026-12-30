//! Weights: every method behind the names "optimise" and "frontier".

use super::super::math::{cov, dot, mean, root, stdev, var, Mat};
use super::estimate::{covariance, expected, Covariance};
use super::limits::{percent, Extras, Group, Limits};
use super::risk::{drawdown_tail, effective_bets, sample_tail};
use super::schemes::{black_litterman, hierarchical, risk_parity, risk_shares, Outlook};
use super::{by_id, mix_returns, place, Data, Market, PerAsset, FLAT};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::cell::OnceCell;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize)]
pub struct Estimates {
    pub returns_model: String,
    pub expected_returns: Option<PerAsset>,
    pub covariance_model: String,
    pub half_life: f64,
    pub risk_free: f64,
    pub market_return: Option<f64>,
    pub downside_target: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LimitsIn {
    long_only: bool,
    net: Option<f64>,
    lower: Option<PerAsset>,
    upper: Option<PerAsset>,
    groups: Option<Vec<Group>>,
    max_gross: Option<f64>,
    l2: f64,
    turnover_cost: f64,
    current_weights: Option<PerAsset>,
}

/// One view on returns: `asset` returns `return` a year; or `asset` beats
/// `over` by it; or the mix `weights` returns it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    #[serde(default)]
    asset: Option<String>,
    #[serde(default)]
    over: Option<String>,
    #[serde(default)]
    weights: Option<BTreeMap<String, f64>>,
    #[serde(rename = "return")]
    value: f64,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    variance: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(flatten)]
    market: Market,
    #[serde(flatten)]
    estimates: Estimates,
    #[serde(flatten)]
    limits: LimitsIn,
    method: String,
    target_return: Option<f64>,
    target_volatility: Option<f64>,
    risk_aversion: f64,
    risk_budgets: Option<PerAsset>,
    confidence: f64,
    linkage: String,
    beta_neutral: bool,
    views: Option<Vec<View>>,
    market_weights: Option<PerAsset>,
    tau: f64,
    posterior_method: String,
}

#[derive(Debug, Deserialize)]
pub struct FrontierRequest {
    #[serde(flatten)]
    market: Market,
    #[serde(flatten)]
    estimates: Estimates,
    #[serde(flatten)]
    limits: LimitsIn,
    points: usize,
}

#[derive(Debug, Deserialize)]
pub struct EstimateRequest {
    #[serde(flatten)]
    market: Market,
    #[serde(flatten)]
    estimates: Estimates,
}

impl Estimates {
    fn read(&self, data: &Data, notes: &mut Vec<String>) -> Result<(Vec<f64>, Covariance), String> {
        let (mut mu, said) = expected(data, &self.returns_model, self.half_life, self.risk_free, self.market_return)?;
        notes.extend(said);
        if let Some(own) = &self.expected_returns {
            for (m, v) in mu.iter_mut().zip(own.some("expected_returns", &data.ids, 100.0)?) {
                *m = v.unwrap_or(*m);
            }
        }
        let c = covariance(data, &self.covariance_model, self.half_life, self.downside_target)?;
        let rows = data.returns[0].len();
        if rows < 30 {
            notes.push(format!("There are only {rows} periods of history, so these numbers are little more than a guess."));
        }
        if c.repaired {
            notes.push("The covariance matrix was not positive definite (too little history, or assets that copy each other) and was repaired.".into());
        }
        Ok((mu, c))
    }
}

impl LimitsIn {
    fn read(&self, ids: &[String], neutral: bool, notes: &mut Vec<String>) -> Result<(Limits, Extras), String> {
        let n = ids.len();
        let long_only = self.long_only && !neutral;
        let net = self.net.unwrap_or(if neutral { 0.0 } else { 1.0 });
        if neutral && net != 0.0 {
            return Err("A market-neutral portfolio has weights that add up to 0: leave out the net exposure.".into());
        }
        let bounds = |p: &Option<PerAsset>, what: &str, default: f64| match p {
            Some(p) => p.read(what, ids, default, 10.0),
            None => Ok(vec![default; n]),
        };
        let lower = bounds(&self.lower, "lower", if long_only { 0.0 } else { -net.abs().max(1.0) })?;
        let upper = bounds(&self.upper, "upper", net.abs().max(1.0))?;
        if let Some(i) = (0..n).find(|&i| long_only && lower[i] < 0.0) {
            return Err(format!("The lowest weight of {} is below 0, but the portfolio is long-only.", ids[i]));
        }
        let groups = self.groups.iter().flatten().enumerate().map(|(k, g)| {
            let name = if g.name.is_empty() { format!("{}", k + 1) } else { g.name.clone() };
            let mut members = g.assets.ids().into_iter().map(|id| place(id, ids)).collect::<Result<Vec<_>, _>>()?;
            members.sort_unstable();
            members.dedup();
            if members.is_empty() {
                return Err(format!("The group {name} has no assets."));
            }
            if [g.min, g.max].iter().flatten().any(|v| v.abs() > 100.0) {
                return Err(format!("The limits of the group {name} must be between -100 and 100, where 1 is all the money."));
            }
            if matches!((g.min, g.max), (Some(a), Some(b)) if a > b) {
                return Err(format!("No portfolio fits: the least weight of the group {name} is above its most."));
            }
            Ok((name, members, g.min, g.max))
        }).collect::<Result<Vec<_>, String>>()?;
        let current = match &self.current_weights {
            Some(p) => p.read("current_weights", ids, 0.0, 100.0)?,
            None => {
                if self.turnover_cost > 0.0 {
                    notes.push("No current weights were given, so trades are counted from an empty portfolio.".into());
                }
                vec![0.0; n]
            }
        };
        let limits = Limits { ids: ids.to_vec(), lower, upper, groups, net, gross: self.max_gross.or(neutral.then_some(2.0)), betas: None };
        Ok((limits, Extras { l2: self.l2, cost: self.turnover_cost, current }))
    }
}

/// Everything a method may need.
struct Desk<'a> {
    data: &'a Data,
    mu: Vec<f64>,
    m: Mat,
    risk_free: f64,
    limits: Limits,
    extras: Extras,
    /// The highest gain·w the limits allow, once somebody has asked.
    top: OnceCell<f64>,
}

impl Desk<'_> {
    /// Returns over the risk-free rate. What isn't invested earns that rate,
    /// so for any weights the portfolio's own excess is gain·w.
    fn gain(&self) -> Vec<f64> {
        self.mu.iter().map(|m| m - self.risk_free).collect()
    }

    fn highest_gain(&self) -> Result<f64, String> {
        if let Some(v) = self.top.get() {
            return Ok(*v);
        }
        let v = self.limits.highest(&self.gain(), &self.extras, 0.0)?.1;
        Ok(*self.top.get_or_init(|| v))
    }

    fn expected(&self, w: &[f64]) -> f64 {
        self.risk_free + dot(&self.gain(), w)
    }

    /// Lowest variance (+ l2·|w|² + cost·trades), of the mixes that are
    /// expected to return `floor` if there is one.
    fn min_variance(&self, floor: Option<f64>) -> Result<Vec<f64>, String> {
        let row = self.return_row(floor)?;
        self.limits.lowest(&self.m, &vec![0.0; self.mu.len()], self.extras.cost / 2.0, &self.extras, |p| {
            row.into_iter().for_each(|(at, h)| p.at_most(at, h));
        })
    }

    /// "Expected return at least `floor`" as a line for the solver, or `Err`
    /// when the limits don't allow that much.
    fn return_row(&self, floor: Option<f64>) -> Result<Option<(Vec<(usize, f64)>, f64)>, String> {
        let Some(floor) = floor else { return Ok(None) };
        let gain = self.gain();
        let top = self.highest_gain()?;
        let need = floor - self.risk_free;
        let size = gain.iter().fold(1e-12_f64, |m, g| m.max(g.abs()));
        if need > top + 1e-7 * size {
            return Err(format!("A return of {} is out of reach: these limits allow {} at most.", percent(floor), percent(top + self.risk_free)));
        }
        // A hair below the top, or the solver has no room to move.
        let need = need.min(top - 1e-8 * size);
        Ok(Some((gain.iter().enumerate().map(|(i, g)| (i, -g / size)).collect(), -need / size)))
    }

    /// Highest return − aversion/2·variance.
    fn max_utility(&self, aversion: f64) -> Result<Vec<f64>, String> {
        let n = self.mu.len();
        let p = Mat::new(n, n, |i, j| aversion * self.m[(i, j)]);
        let q: Vec<f64> = self.gain().iter().map(|g| -g).collect();
        let extras = Extras { l2: aversion * self.extras.l2, ..self.extras.clone() };
        self.limits.lowest(&p, &q, self.extras.cost, &extras, |_| {})
    }

    fn max_sharpe(&self) -> Result<Vec<f64>, String> {
        if self.limits.net == 0.0 {
            return Err("With weights that add up to 0 the Sharpe ratio doesn't say how much to hold. Use the market-neutral method.".into());
        }
        self.limits.best_ratio(&self.m, &self.gain(), &self.extras)?.ok_or_else(|| {
            "No mix within these limits is expected to beat the risk-free rate, so there is no highest Sharpe ratio to look for.".into()
        })
    }

    /// The return half way between the calmest mix and the highest there is.
    fn middle_return(&self) -> Result<f64, String> {
        Ok(0.5 * (self.expected(&self.min_variance(None)?) + self.highest_gain()? + self.risk_free))
    }

    /// Highest return with a volatility of `cap` at most: the utility whose
    /// aversion lands on it, as volatility only falls when aversion rises.
    /// Without a cap, half way between the calmest and the boldest mix.
    fn target_volatility(&self, cap: Option<f64>, notes: &mut Vec<String>) -> Result<Vec<f64>, String> {
        let n = self.mu.len();
        let vol = |w: &[f64]| self.m.quad(w).sqrt();
        let plain = Extras { l2: 0.0, cost: 0.0, ..self.extras.clone() };
        let calm = self.limits.lowest(&self.m, &vec![0.0; n], 0.0, &plain, |_| {})?;
        if let Some(cap) = cap.filter(|c| *c < vol(&calm) * (1.0 - 1e-9)) {
            return Err(format!("A volatility of {} is out of reach: these limits allow {} at the lowest.", percent(cap), percent(vol(&calm))));
        }
        let gain = self.gain();
        let q: Vec<f64> = gain.iter().map(|g| -g).collect();
        let at = |aversion: f64| {
            let p = Mat::new(n, n, |i, j| aversion * self.m[(i, j)]);
            self.limits.lowest(&p, &q, self.extras.cost, &self.extras, |_| {})
        };
        let (low, high): (f64, f64) = (1e-6, 1e8);
        let bold = at(low)?;
        let cap = cap.unwrap_or_else(|| {
            let half = 0.5 * (vol(&calm) + vol(&bold));
            notes.push(format!("No target was given, so {} was taken: half way between the calmest mix and the one with the highest return.", percent(half)));
            half
        });
        if vol(&bold) <= cap * (1.0 + 1e-9) {
            notes.push(format!("Even the mix with the highest return has a volatility of {} only, below the target.", percent(vol(&bold))));
            return Ok(bold);
        }
        if vol(&at(high)?) >= cap {
            return Ok(calm);
        }
        let miss = |x: f64| at(x.exp()).map_or(f64::NAN, |w| {
            let d = vol(&w) / cap - 1.0;
            if d.abs() < 1e-9 { 0.0 } else { d }
        });
        let x = root(miss, low.ln(), high.ln()).ok_or("The optimiser did not settle on an answer for this input.")?;
        at(x.exp())
    }

    /// The scenarios of a tail measure, in units of their own size, so that
    /// the solver sees numbers near 1.
    fn scenarios(&self, sums: bool) -> (Vec<Vec<f64>>, f64) {
        let r = &self.data.returns;
        let mut rows: Vec<Vec<f64>> = (0..r[0].len()).map(|t| r.iter().map(|x| x[t]).collect()).collect();
        if sums {
            (1..rows.len()).for_each(|t| (0..r.len()).for_each(|i| rows[t][i] += rows[t - 1][i]));
        }
        let size = (rows.iter().map(|x| dot(x, x)).sum::<f64>() / (rows.len() * r.len()) as f64).sqrt().max(1e-12);
        rows.iter_mut().for_each(|x| x.iter_mut().for_each(|v| *v /= size));
        (rows, size)
    }

    /// Lowest CVaR of the history (Rockafellar and Uryasev 2000): the lowest
    /// a + 1/((1 − c)T)·Σ zₜ with zₜ ≥ loss − a and zₜ ≥ 0.
    ///
    /// Lowest CDaR (Chekhlov, Uryasev and Zabarankin 2005): the same with the
    /// drawdown uₜ − sumₜ in the loss's place, where uₜ is the highest sum yet.
    fn min_tail(&self, confidence: f64, drawdown: bool, floor: Option<f64>) -> Result<Vec<f64>, String> {
        let row = self.return_row(floor)?;
        let n = self.mu.len();
        let (r, size) = self.scenarios(drawdown);
        let t = r.len();
        let each = 1.0 / ((1.0 - confidence) * t as f64);
        let extras = Extras { l2: 2.0 * self.extras.l2 / size, ..self.extras.clone() };
        self.limits.lowest(&Mat::zeros(n, n), &vec![0.0; n], self.extras.cost / size, &extras, |p| {
            row.into_iter().for_each(|(at, h)| p.at_most(at, h));
            let a = p.variable(1.0);
            let line = |t: usize, f: f64| r[t].iter().enumerate().map(move |(i, v)| (i, f * v));
            if !drawdown {
                p.tail(vec![0.0; t], vec![each; t], 0);
                for k in 0..t {
                    p.with_tail(line(k, -1.0).chain([(a, -1.0)]).collect(), vec![(k, -1.0)], 0.0);
                    p.with_tail(vec![], vec![(k, -1.0)], 0.0);
                }
                return;
            }
            // z of day k at 2k, u at 2k + 1.
            p.tail(vec![0.0; 2 * t], (0..2 * t).map(|k| if k % 2 == 0 { each } else { 0.0 }).collect(), 2);
            for k in 0..t {
                let (z, u) = (2 * k, 2 * k + 1);
                p.with_tail(line(k, -1.0).chain([(a, -1.0)]).collect(), vec![(z, -1.0), (u, 1.0)], 0.0);
                p.with_tail(vec![], vec![(z, -1.0)], 0.0);
                p.with_tail(line(k, 1.0).collect(), vec![(u, -1.0)], 0.0);
                let before = if k > 0 { vec![(u - 2, 1.0), (u, -1.0)] } else { vec![(u, -1.0)] };
                p.with_tail(vec![], before, 0.0);
            }
        })
    }

    /// Lowest mean square of what falls short of `target` a period
    /// (Markowitz 1959, chapter 9), from the days themselves and not from a
    /// semicovariance matrix, which only comes near it.
    fn min_semivariance(&self, target: f64, floor: Option<f64>) -> Result<Vec<f64>, String> {
        let row = self.return_row(floor)?;
        let n = self.mu.len();
        let (r, size) = self.scenarios(false);
        let t = r.len();
        let square = size * size;
        let extras = Extras { l2: 2.0 * self.extras.l2 / square, ..self.extras.clone() };
        self.limits.lowest(&Mat::zeros(n, n), &vec![0.0; n], self.extras.cost / square, &extras, |p| {
            row.into_iter().for_each(|(at, h)| p.at_most(at, h));
            p.tail(vec![2.0 / t as f64; t], vec![0.0; t], 0);
            for (k, x) in r.iter().enumerate() {
                p.with_tail(x.iter().enumerate().map(|(i, v)| (i, -v)).collect(), vec![(k, -1.0)], -target / size);
                p.with_tail(vec![], vec![(k, -1.0)], 0.0);
            }
        })
    }

    /// Lowest variance of the difference to the benchmark.
    fn min_tracking_error(&self, floor: Option<f64>) -> Result<Vec<f64>, String> {
        let b = self.data.benchmark.as_ref().ok_or("Tracking needs a benchmark.")?;
        let row = self.return_row(floor)?;
        let (r, ppy, n) = (&self.data.returns, self.data.ppy, self.mu.len());
        let p = Mat::new(n, n, |i, j| cov(&r[i], &r[j]) * ppy);
        let q: Vec<f64> = r.iter().map(|x| -cov(x, b) * ppy).collect();
        self.limits.lowest(&p, &q, self.extras.cost / 2.0, &self.extras, |p| row.into_iter().for_each(|(at, h)| p.at_most(at, h)))
    }

    /// What the output says about a set of weights.
    fn describe(&self, w: &[f64], budgets: Option<&[f64]>, confidence: f64) -> Map<String, Value> {
        let n = w.len();
        let (vol, back) = (self.m.quad(w).max(0.0).sqrt(), self.expected(w));
        let shares = risk_shares(&self.m, w);
        let r = mix_returns(&self.data.returns, w, 0.0);
        let losses: Vec<f64> = r.iter().map(|v| -v).collect();
        let tail = sample_tail(&losses, confidence).1;
        let alone: f64 = (0..n).map(|i| w[i].abs() * self.m[(i, i)].sqrt()).sum();
        let tracking = self.data.benchmark.as_ref().map(|b| {
            stdev(&r.iter().zip(b).map(|(x, y)| x - y).collect::<Vec<_>>()) * self.data.ppy.sqrt()
        });
        let trades: f64 = w.iter().zip(&self.extras.current).map(|(a, b)| (a - b).abs()).sum();
        let out = json!({
            "weights": self.limits.ids.iter().cloned().zip(w.iter().map(|v| json!(v))).collect::<Map<_, _>>(),
            "assets": (0..n).map(|i| json!({
                "id": self.limits.ids[i], "weight": w[i], "expected_return": self.mu[i],
                "volatility": self.m[(i, i)].sqrt(), "risk_share": shares[i], "risk_budget": budgets.map(|b| b[i]),
            })).collect::<Vec<_>>(),
            "expected_return": back, "volatility": vol, "sharpe": (back - self.risk_free) / vol,
            "diversification_ratio": alone / vol, "effective_bets": effective_bets(&self.m, w),
            "net": w.iter().sum::<f64>(), "gross": w.iter().map(|v| v.abs()).sum::<f64>(), "turnover": trades,
            "history": {
                "confidence": confidence, "cvar": tail, "cdar": drawdown_tail(&r, confidence),
                "downside_deviation": (r.iter().map(|v| v.min(0.0).powi(2)).sum::<f64>() / r.len() as f64 * self.data.ppy).sqrt(),
                "tracking_error": tracking,
            },
        });
        match out {
            Value::Object(o) => o,
            _ => Map::new(),
        }
    }
}

fn outlooks(views: &[View], ids: &[String]) -> Result<Vec<Outlook>, String> {
    views.iter().enumerate().map(|(k, v)| {
        let k = k + 1;
        let mut p = vec![0.0; ids.len()];
        match (&v.asset, &v.over, &v.weights) {
            (Some(a), over, None) => {
                p[place(a, ids)?] += 1.0;
                if let Some(b) = over {
                    p[place(b, ids)?] -= 1.0;
                }
            }
            (None, None, Some(w)) => p = by_id(w, "views", ids, 100.0)?.into_iter().map(|x| x.unwrap_or(0.0)).collect(),
            _ => return Err(format!("View {k} needs either an asset (and maybe the one it beats) or a list of weights.")),
        }
        if p.iter().all(|x| *x == 0.0) {
            return Err(format!("View {k} is about nothing: its weights are all 0."));
        }
        let confidence = v.confidence.unwrap_or(0.5);
        if !(0.0..=1.0).contains(&confidence) {
            return Err(format!("The confidence of view {k} must be between 0 and 1."));
        }
        if v.value.abs() > 100.0 || v.variance.is_some_and(|x| !(0.0..=1e6).contains(&x)) {
            return Err(format!("The return or the variance of view {k} is out of range."));
        }
        Ok(Outlook { p, value: v.value, confidence, variance: v.variance })
    }).collect()
}

pub fn run(q: Request) -> Result<Value, String> {
    let data = q.market.read()?;
    let n = data.ids.len();
    let mut notes = vec![];
    let neutral = q.method == "market_neutral";
    let (mut limits, extras) = q.limits.read(&data.ids, neutral, &mut notes)?;
    if q.beta_neutral {
        let b = data.benchmark.as_ref().filter(|b| var(b) > FLAT).ok_or("A beta of 0 needs a benchmark that moves.")?;
        limits.betas = Some(data.returns.iter().map(|r| cov(r, b) / var(b)).collect());
    }
    limits.check()?;
    let (mu, c) = q.estimates.read(&data, &mut notes)?;
    let mut desk = Desk { data: &data, mu, m: c.m, risk_free: q.estimates.risk_free, limits, extras, top: OnceCell::new() };
    let mut more = Map::new();
    let mut budgets: Option<Vec<f64>> = None;
    let target = q.target_return;

    // Recipes know nothing of limits: they are followed by the nearest
    // weights that keep them.
    let recipe = |w: Vec<f64>, desk: &Desk, notes: &mut Vec<String>| -> Result<Vec<f64>, String> {
        if desk.limits.net <= 0.0 {
            return Err("This method only makes long portfolios: the net exposure must be above 0.".into());
        }
        if desk.extras.l2 > 0.0 || desk.extras.cost > 0.0 {
            notes.push("This method follows a fixed recipe: the L2 and turnover settings have no part in it.".into());
        }
        let w: Vec<f64> = w.iter().map(|v| v * desk.limits.net).collect();
        let (w, moved) = desk.limits.nearest(&w, &desk.extras)?;
        if moved {
            notes.push("The method's own weights break a limit, so these are the nearest weights that don't.".into());
        }
        Ok(w)
    };
    let by_volatility = |m: &Mat| {
        let raw: Vec<f64> = (0..n).map(|i| 1.0 / m[(i, i)].sqrt()).collect();
        let sum: f64 = raw.iter().sum();
        raw.iter().map(|v| v / sum).collect::<Vec<_>>()
    };

    let floor_ignored = target.is_some()
        && !matches!(q.method.as_str(), "target_return" | "min_cvar" | "min_cdar" | "min_semivariance" | "min_tracking_error");
    if floor_ignored {
        notes.push("The target return has no part in this method.".into());
    }
    let few = (1.0 - q.confidence) * (data.returns[0].len() as f64) < 1.0;
    if few && matches!(q.method.as_str(), "min_cvar" | "min_cdar") {
        notes.push("The history is too short for this confidence: only its single worst period counts.".into());
    }
    let w = match q.method.as_str() {
        "equal" => recipe(vec![1.0 / n as f64; n], &desk, &mut notes)?,
        "inverse_volatility" => recipe(by_volatility(&desk.m), &desk, &mut notes)?,
        "min_variance" => desk.min_variance(None)?,
        "max_sharpe" => desk.max_sharpe()?,
        "target_return" => {
            let floor = match target {
                Some(v) => v,
                None => {
                    let half = desk.middle_return()?;
                    notes.push(format!("No target was given, so {} was taken: half way between the calmest mix and the highest return there is.", percent(half)));
                    half
                }
            };
            desk.min_variance(Some(floor))?
        }
        "target_volatility" => desk.target_volatility(q.target_volatility, &mut notes)?,
        "max_utility" | "market_neutral" => desk.max_utility(q.risk_aversion)?,
        "risk_parity" => {
            let b = match &q.risk_budgets {
                Some(b) => b.read("risk_budgets", &data.ids, 0.0, 1e6)?,
                None => vec![1.0; n],
            };
            if let Some(i) = (0..n).find(|&i| !(b[i] > 0.0)) {
                return Err(format!("Every asset needs a risk budget above 0; {} has none. Leave the asset out instead.", data.ids[i]));
            }
            let sum: f64 = b.iter().sum();
            let b: Vec<f64> = b.iter().map(|v| v / sum).collect();
            if b.iter().any(|v| *v < 1e-6) {
                return Err("One risk budget is less than a millionth of the others together. Leave that asset out instead.".into());
            }
            let w = recipe(risk_parity(&desk.m, &b)?, &desk, &mut notes)?;
            budgets = Some(b);
            w
        }
        // Choueifaty and Coignard 2008: volatilities take the place of returns.
        "max_diversification" => {
            if desk.limits.lower.iter().any(|l| *l < 0.0) || desk.limits.net <= 0.0 {
                return Err("The diversification ratio is only defined for long portfolios: turn long-only on.".into());
            }
            let sd: Vec<f64> = (0..n).map(|i| desk.m[(i, i)].sqrt()).collect();
            desk.limits.best_ratio(&desk.m, &sd, &desk.extras)?.ok_or("The trading cost eats every gain, so there is no best mix.")?
        }
        "hierarchical" => {
            let (w, order) = hierarchical(&desk.m, &q.linkage);
            more.insert("order".into(), json!(order.iter().map(|&i| &data.ids[i]).collect::<Vec<_>>()));
            recipe(w, &desk, &mut notes)?
        }
        "black_litterman" => {
            let given = match &q.market_weights {
                Some(w) => w.read("market_weights", &data.ids, 0.0, 1e18)?,
                None => {
                    notes.push("No market weights were given, so equal weights stand in for the market.".into());
                    vec![1.0; n]
                }
            };
            let sum: f64 = given.iter().sum();
            if given.iter().any(|v| *v < 0.0) || !(sum > 0.0) {
                return Err("Market weights must not be below 0, and not all 0.".into());
            }
            let w: Vec<f64> = given.iter().map(|v| v / sum).collect();
            let views = outlooks(q.views.as_deref().unwrap_or_default(), &data.ids)?;
            let (prior, posterior, m) = black_litterman(&desk.m, &w, q.risk_aversion, q.tau, desk.risk_free, &views)?;
            more.insert("black_litterman".into(), json!({
                "assets": (0..n).map(|i| json!({
                    "id": data.ids[i], "market_weight": w[i], "prior_return": prior[i], "posterior_return": posterior[i],
                })).collect::<Vec<_>>(),
                "views": views.iter().map(|v| json!({
                    "asked": v.value, "prior": dot(&v.p, &prior), "posterior": dot(&v.p, &posterior),
                })).collect::<Vec<_>>(),
            }));
            (desk.mu, desk.m, desk.top) = (posterior, m, OnceCell::new());
            match q.posterior_method.as_str() {
                "min_variance" => desk.min_variance(None)?,
                "max_utility" => desk.max_utility(q.risk_aversion)?,
                _ => desk.max_sharpe()?,
            }
        }
        "min_cvar" => desk.min_tail(q.confidence, false, target)?,
        "min_cdar" => desk.min_tail(q.confidence, true, target)?,
        "min_semivariance" => desk.min_semivariance(q.estimates.downside_target / data.ppy, target)?,
        "min_tracking_error" => desk.min_tracking_error(target)?,
        other => return Err(format!("There is no method “{other}”.")),
    };
    if w.iter().all(|v| *v == 0.0) {
        notes.push("Within these limits the best portfolio is to hold nothing.".into());
    }
    if (desk.limits.net - 1.0).abs() > 1e-9 {
        notes.push(format!("The weights add up to {}. The rest is taken to earn the risk-free rate, or to be borrowed at it.", percent(desk.limits.net)));
    }
    let mut out = desk.describe(&w, budgets.as_deref(), q.confidence);
    out.insert("method".into(), json!(q.method));
    out.insert("shrinkage".into(), json!(c.shrinkage));
    out.insert("periods".into(), json!(data.returns[0].len()));
    out.extend(more);
    out.insert("notes".into(), json!(notes));
    Ok(Value::Object(out))
}

/// The lowest variance for returns between that of the calmest mix and the
/// highest the limits allow (Markowitz 1952).
pub fn frontier(q: FrontierRequest) -> Result<Value, String> {
    let data = q.market.read()?;
    let mut notes = vec![];
    let (limits, extras) = q.limits.read(&data.ids, false, &mut notes)?;
    limits.check()?;
    let (mu, c) = q.estimates.read(&data, &mut notes)?;
    let desk = Desk { data: &data, mu, m: c.m, risk_free: q.estimates.risk_free, limits, extras, top: OnceCell::new() };
    let calm = desk.min_variance(None)?;
    let top = desk.highest_gain()?;
    let (low, high) = (desk.expected(&calm), top + desk.risk_free);
    let point = |w: &[f64]| {
        let (back, vol) = (desk.expected(w), desk.m.quad(w).sqrt());
        let named: Map<String, Value> = data.ids.iter().cloned().zip(w.iter().map(|v| json!(v))).collect();
        json!({ "expected_return": back, "volatility": vol, "sharpe": (back - desk.risk_free) / vol, "weights": named })
    };
    let mut line = vec![calm.clone()];
    if high - low > 1e-9 {
        for k in 1..q.points {
            line.push(desk.min_variance(Some(low + (high - low) * k as f64 / (q.points - 1) as f64))?);
        }
    } else {
        notes.push("The calmest mix is also the one with the highest return, so the frontier is one point.".into());
    }
    let best = desk.max_sharpe().map_err(|e| notes.push(e)).ok();
    Ok(json!({
        "ids": data.ids, "points": line.iter().map(|w| point(w)).collect::<Vec<_>>(),
        // The same weights as a grid: a line for each point, named by its return.
        "mix": { "returns": line.iter().map(|w| percent(desk.expected(w))).collect::<Vec<_>>(), "rows": line },
        "min_variance": point(&calm), "max_sharpe": best.map(|w| point(&w)),
        "assets": (0..data.ids.len()).map(|i| json!({
            "id": data.ids[i], "expected_return": desk.mu[i], "volatility": desk.m[(i, i)].sqrt(),
        })).collect::<Vec<_>>(),
        "shrinkage": c.shrinkage, "periods": data.returns[0].len(), "notes": notes,
    }))
}

/// The inputs of the optimiser on their own, to look at.
pub fn estimates(q: EstimateRequest) -> Result<Value, String> {
    let data = q.market.read()?;
    let mut notes = vec![];
    let (mu, c) = q.estimates.read(&data, &mut notes)?;
    let n = data.ids.len();
    let rows = |m: &Mat| (0..n).map(|i| m.row(i).to_vec()).collect::<Vec<_>>();
    Ok(json!({
        "ids": data.ids, "periods": data.returns[0].len(),
        "assets": (0..n).map(|i| json!({
            "id": data.ids[i], "expected_return": mu[i], "volatility": c.m[(i, i)].sqrt(),
            "sharpe": (mu[i] - q.estimates.risk_free) / c.m[(i, i)].sqrt(), "mean_return": mean(&data.returns[i]) * data.ppy,
        })).collect::<Vec<_>>(),
        "covariance": rows(&c.m), "correlation": rows(&super::estimate::correlation(&c.m)),
        "shrinkage": c.shrinkage, "repaired": c.repaired, "notes": notes,
    }))
}
