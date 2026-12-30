//! From weights to an order list, and from savings to a future.

use super::super::math::{cdf, dot, mean, quantile, root, Rng};
use super::{Market, PerAsset, MAX_ASSETS};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

// ---- whole shares ----------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AllocateRequest {
    #[serde(flatten)]
    market: Market,
    prices: Option<BTreeMap<String, f64>>,
    weights: Option<PerAsset>,
    cash: f64,
    lot: Option<PerAsset>,
}

/// Whole lots of each asset, near `wanted` (money per asset), for `cash` in
/// all. `cost` is the price of a lot.
///
/// Starts from whole lots rounded down, then buys, sells or swaps one lot at a
/// time while that brings the squares of the misses down, idle cash included.
/// No single trade can make the result better; a set of several might.
pub fn whole_lots(wanted: &[f64], cost: &[f64], cash: f64) -> Vec<f64> {
    let n = wanted.len();
    let mut lots: Vec<f64> = (0..n).map(|i| (wanted[i] / cost[i] + 1e-9).floor()).collect();
    let mut short: Vec<f64> = (0..n).map(|i| wanted[i] - lots[i] * cost[i]).collect();
    // Money that is meant to stay idle is not a miss.
    let meant = cash - wanted.iter().sum::<f64>();
    let mut left = cash - dot(&lots, cost);
    for _ in 0..10_000 {
        // What the sum of squares gains when asset i gets `d` lots more.
        let gain = |i: usize, d: f64| short[i].powi(2) - (short[i] - d * cost[i]).powi(2);
        let idle = |spent: f64| (left - meant).powi(2) - (left - spent - meant).powi(2);
        let mut best = (1e-9 * cash.max(1.0), None);
        let mut consider = |g: f64, buy: Option<usize>, sell: Option<usize>, spent: f64| {
            if g > best.0 && spent <= left + 1e-9 * cash {
                best = (g, Some((buy, sell)));
            }
        };
        for i in 0..n {
            consider(gain(i, 1.0) + idle(cost[i]), Some(i), None, cost[i]);
            if lots[i] < 1.0 {
                continue;
            }
            consider(gain(i, -1.0) + idle(-cost[i]), None, Some(i), -cost[i]);
            for j in (0..n).filter(|&j| j != i) {
                let spent = cost[j] - cost[i];
                consider(gain(j, 1.0) + gain(i, -1.0) + idle(spent), Some(j), Some(i), spent);
            }
        }
        let Some((buy, sell)) = best.1 else { break };
        for (i, d) in [(buy, 1.0), (sell, -1.0)] {
            if let Some(i) = i {
                lots[i] += d;
                short[i] -= d * cost[i];
                left -= d * cost[i];
            }
        }
    }
    lots
}

pub fn allocate(q: AllocateRequest) -> Result<Value, String> {
    let mut notes: Vec<String> = vec![];
    let (ids, prices): (Vec<String>, Vec<f64>) = match &q.prices {
        Some(p) if q.market.is_empty() => p.iter().map(|(k, v)| (k.clone(), *v)).unzip(),
        own => {
            let (ids, closes) = q.market.closes()?;
            let own = super::by_id(own.as_ref().unwrap_or(&BTreeMap::new()), "prices", &ids, 1e15)?;
            (ids, closes.iter().zip(own).map(|(c, p)| p.unwrap_or(c[c.len() - 1])).collect())
        }
    };
    if ids.is_empty() || ids.len() > MAX_ASSETS {
        return Err(format!("Between 1 and {MAX_ASSETS} prices are needed; there are {}.", ids.len()));
    }
    if let Some(i) = prices.iter().position(|p| !(1e-12..=1e15).contains(p)) {
        return Err(format!("The price of {} must be above 0.", ids[i]));
    }
    let w = match &q.weights {
        Some(w) => w.read("weights", &ids, 0.0, 100.0)?,
        None => {
            notes.push("No weights were given, so each asset gets the same.".into());
            vec![1.0 / ids.len() as f64; ids.len()]
        }
    };
    let lot = match &q.lot {
        Some(l) => l.read("lot", &ids, 1.0, 1e9)?,
        None => vec![1.0; ids.len()],
    };
    if let Some(i) = lot.iter().position(|l| *l < 1.0 || l.fract() != 0.0) {
        return Err(format!("The lot of {} must be a whole number of shares, 1 or more.", ids[i]));
    }
    if let Some(i) = w.iter().position(|v| *v < 0.0) {
        return Err(format!("{} has a weight below 0. Shares can only be bought here, not sold short.", ids[i]));
    }
    let sum: f64 = w.iter().sum();
    if sum > 1.0 + 1e-6 {
        return Err(format!("The weights add up to {}, which is more than the cash there is.", super::limits::percent(sum)));
    }
    if sum < 1.0 - 1e-6 {
        notes.push(format!("The weights add up to {}; the rest is meant to stay in cash.", super::limits::percent(sum)));
    }
    let wanted: Vec<f64> = w.iter().map(|v| v * q.cash).collect();
    let cost: Vec<f64> = prices.iter().zip(&lot).map(|(p, l)| p * l).collect();
    let lots = whole_lots(&wanted, &cost, q.cash);
    let missed: Vec<&String> = (0..ids.len()).filter(|&i| w[i] > 0.0 && lots[i] == 0.0).map(|i| &ids[i]).collect();
    if !missed.is_empty() {
        let names: Vec<&str> = missed.iter().map(|s| s.as_str()).collect();
        notes.push(format!("Too little cash for even one lot in proportion: {}.", names.join(", ")));
    }
    let spent = dot(&lots, &cost);
    let off = (0..ids.len()).map(|i| (lots[i] * cost[i] / q.cash - w[i]).powi(2)).sum::<f64>() / ids.len() as f64;
    Ok(json!({
        "holdings": (0..ids.len()).map(|i| json!({
            "id": ids[i], "price": prices[i], "lots": lots[i], "shares": lots[i] * lot[i], "cost": lots[i] * cost[i],
            "wanted_weight": w[i], "weight": lots[i] * cost[i] / q.cash,
        })).collect::<Vec<_>>(),
        "shares": ids.iter().cloned().zip((0..ids.len()).map(|i| json!(lots[i] * lot[i]))).collect::<Map<_, _>>(),
        "spent": spent, "cash_left": (q.cash - spent).max(0.0), "weight_error": off.sqrt(), "notes": notes,
    }))
}

// ---- projection ------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ProjectRequest {
    start: f64,
    monthly_saving: f64,
    saving_growth: f64,
    years: usize,
    monthly_spending: f64,
    spending_years: usize,
    expected_return: f64,
    volatility: f64,
    inflation: f64,
    goal: Option<f64>,
    simulations: usize,
    seed: u64,
}

/// Years of saving, then years of spending, month by month and many times
/// over. A month's log return is normal, with the mean that makes the expected
/// growth of a year equal to `expected_return`. Money moves at the month's end.
pub fn project(q: ProjectRequest) -> Result<Value, String> {
    let years = q.years + q.spending_years;
    if years == 0 || years > 100 {
        return Err("Between 1 and 100 years can be projected, saving and spending together.".into());
    }
    let work = q.simulations * years * 12;
    if work > 24_000_000 {
        return Err(format!("{} simulations of {years} years are too many. At most {} fit that many years.", q.simulations, 24_000_000 / (years * 12)));
    }
    let sd = q.volatility / 12.0_f64.sqrt();
    let drift = q.expected_return.ln_1p() / 12.0 - 0.5 * sd * sd;
    // What comes in (or goes out, below 0) at the end of month m. Spending is
    // in today's money and grows with prices; saving grows once a year.
    let flow = |m: usize| {
        if m < q.years * 12 {
            q.monthly_saving * (1.0 + q.saving_growth).powi((m / 12) as i32)
        } else {
            -q.monthly_spending * (1.0 + q.inflation).powf((m + 1) as f64 / 12.0)
        }
    };
    let flows: Vec<f64> = (0..years * 12).map(flow).collect();
    let steady = |growth: f64| {
        let mut v = q.start;
        flows.chunks(12).map(|year| {
            year.iter().for_each(|f| v = (v * growth + f).max(0.0));
            v
        }).collect::<Vec<f64>>()
    };
    let plain = steady((1.0 + q.expected_return).powf(1.0 / 12.0));
    let mut rng = Rng::new(q.seed);
    let mut ends: Vec<Vec<f64>> = vec![Vec::with_capacity(q.simulations); years];
    let mut lasted = 0;
    let mut empty_at: Vec<f64> = vec![];
    for _ in 0..q.simulations {
        let (mut v, mut dry) = (q.start, None);
        for (m, f) in flows.iter().enumerate() {
            v = v * (drift + sd * rng.normal()).exp() + f;
            if v < 0.0 {
                v = 0.0;
                dry = dry.or(Some(m));
            }
            if (m + 1) % 12 == 0 {
                ends[m / 12].push(v);
            }
        }
        match dry {
            None => lasted += 1,
            Some(m) => empty_at.push((m + 1) as f64 / 12.0),
        }
    }
    let all = q.simulations as f64;
    let rows: Vec<Value> = ends.iter().enumerate().map(|(y, v)| {
        let prices = (1.0 + q.inflation).powi(y as i32 + 1);
        let p = |a: f64| quantile(v, a);
        json!({
            "year": y + 1, "p5": p(0.05), "p25": p(0.25), "p50": p(0.5), "p75": p(0.75), "p95": p(0.95),
            "mean": mean(v), "steady": plain[y], "p50_todays_money": p(0.5) / prices,
            "empty": v.iter().filter(|x| **x <= 0.0).count() as f64 / all,
        })
    }).collect();
    let paid: f64 = q.start + flows.iter().filter(|f| **f > 0.0).sum::<f64>();
    // The goal is money at the end of the saving years, in today's prices.
    let reached = q.goal.filter(|_| q.years > 0).map(|g| {
        let need = g * (1.0 + q.inflation).powi(q.years as i32);
        ends[q.years - 1].iter().filter(|v| **v >= need).count() as f64 / all
    });
    Ok(json!({
        "years": rows, "paid_in": paid, "chance_of_goal": reached,
        "chance_it_lasts": if q.spending_years > 0 { json!(lasted as f64 / all) } else { Value::Null },
        "median_year_it_runs_out": if empty_at.is_empty() { Value::Null } else { json!(quantile(&empty_at, 0.5)) },
        "simulations": q.simulations,
    }))
}

// ---- rate of return of a list of payments ----------------------------------

/// A payment, with or without its day.
#[derive(Debug, Deserialize)]
#[serde(untagged, expecting = "a payment must be a number, or an amount and maybe a date")]
enum Flow {
    Plain(Option<f64>),
    Dated {
        amount: f64,
        #[serde(default)]
        date: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
pub struct IrrRequest {
    flows: Vec<Flow>,
    dates: Option<Vec<String>>,
    periods_per_year: f64,
}

/// Days since 1970-01-01 of a "2026-01-31": whole years, leap days, then the
/// days of the months before.
fn day(s: &str) -> Option<i64> {
    let mut parts = s.split('-').map(|p| if p.bytes().all(|b| b.is_ascii_digit()) { p.parse::<i64>().ok() } else { None });
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || !(1..=9999).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let months = [31, if leap(y) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=months[m as usize - 1]).contains(&d) {
        return None;
    }
    let before = y - 1;
    let days = before * 365 + before / 4 - before / 100 + before / 400;
    Some(days - 719_162 + months[..m as usize - 1].iter().sum::<i64>() + d - 1)
}

/// Every rate at which the payments are worth 0 today, lowest first. `at` is
/// the time of each. Looks from −99.99% to a million %, where a change of sign
/// is caught if it is wider than about 5% of 1 + rate.
pub fn rates(flows: &[f64], at: &[f64]) -> Vec<f64> {
    let (first, last) = at.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), t| (a.min(*t), b.max(*t)));
    // As x = ln(1 + rate). Below 0 the last payment counts in full and above
    // it the first: neither side can then overflow, and the sign is the same.
    let worth = |x: f64| {
        let from = if x < 0.0 { last } else { first };
        flows.iter().zip(at).map(|(f, t)| f * (-x * (t - from)).exp()).sum::<f64>()
    };
    let (low, high) = (1e-4_f64.ln(), 1e4_f64.ln());
    let grid: Vec<(f64, f64)> = (0..=400).map(|k| low + (high - low) * k as f64 / 400.0).map(|x| (x, worth(x))).collect();
    let mut out: Vec<f64> = vec![];
    for w in grid.windows(2) {
        // A 0 on the grid itself counts for the piece it ends.
        if w[1].1 == 0.0 {
            out.push(w[1].0.exp_m1());
        } else if w[0].1 * w[1].1 < 0.0 {
            out.extend(root(worth, w[0].0, w[1].0).map(|x| x.exp_m1()));
        }
    }
    out
}

pub fn irr(q: IrrRequest) -> Result<Value, String> {
    let own: Vec<String> = q.flows.iter().filter_map(|f| if let Flow::Dated { date, .. } = f { date.clone() } else { None }).collect();
    let flows: Vec<Option<f64>> = q.flows.iter().map(|f| match f {
        Flow::Plain(v) => *v,
        Flow::Dated { amount, .. } => Some(*amount),
    }).collect();
    let flows = super::series("The list of payments", &flows)?;
    if flows.len() < 2 || flows.len() > super::MAX_ROWS {
        return Err(format!("Between 2 and {} payments are needed; there are {}.", super::MAX_ROWS, flows.len()));
    }
    if flows.iter().any(|f| f.abs() > 1e15) {
        return Err("A payment is too large.".into());
    }
    if !(flows.iter().any(|f| *f > 0.0) && flows.iter().any(|f| *f < 0.0)) {
        return Err("A rate of return needs money going in (below 0) and money coming out (above 0).".into());
    }
    // With dates, years of 365 days, as spreadsheets count them.
    let dates = q.dates.or(if own.is_empty() { None } else { Some(own) });
    let at: Vec<f64> = match &dates {
        Some(d) if d.len() != flows.len() => return Err(format!("There are {} payments and {} dates. Give each a date, or none.", flows.len(), d.len())),
        Some(d) => {
            let days = d.iter().map(|s| day(s).ok_or(format!("“{}” is not a date like 2026-01-31.", s.chars().take(20).collect::<String>()))).collect::<Result<Vec<_>, _>>()?;
            if days.iter().all(|x| *x == days[0]) {
                return Err("All payments are on one day, so there is no rate.".into());
            }
            days.iter().map(|x| (x - days[0]) as f64 / 365.0).collect()
        }
        None => (0..flows.len()).map(|k| k as f64).collect(),
    };
    let found = rates(&flows, &at);
    let Some(&nearest) = found.iter().min_by(|a, b| a.abs().total_cmp(&b.abs())) else {
        return Err("No rate between -99.99% and a million percent makes these payments worth 0.".into());
    };
    let note = if found.len() > 1 { vec!["The payments change sign more than once, so more than one rate fits. The one nearest 0 is given; read it with care."] } else { vec![] };
    let yearly = |r: f64| if dates.is_some() { r } else { (r.ln_1p() * q.periods_per_year).exp_m1() };
    Ok(json!({
        "yearly_rate": yearly(nearest), "rate": if dates.is_some() { Value::Null } else { json!(nearest) },
        "gain": flows.iter().sum::<f64>(),
        "all_rates": found.iter().map(|&r| json!({ "yearly_rate": yearly(r) })).collect::<Vec<_>>(), "notes": note,
    }))
}

// ---- the worth of forecasts ------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct SkillRequest {
    skill: f64,
    breadth: f64,
    freedom: f64,
    active_risk: f64,
    benchmark_sharpe: f64,
    benchmark_volatility: f64,
}

/// Grinold's fundamental law of active management (1989), with the transfer
/// coefficient of Clarke, de Silva and Thorley (2002).
pub fn skill(q: SkillRequest) -> Result<Value, String> {
    let ratio = |breadth: f64| q.freedom * q.skill * breadth.sqrt();
    let ir = ratio(q.breadth);
    let mut notes: Vec<&str> = vec![];
    // The benchmark's own Sharpe ratio must be there to weigh against.
    let best = (ir > 0.0 && q.benchmark_sharpe > 0.0).then(|| ir / q.benchmark_sharpe * q.benchmark_volatility);
    if ir <= 0.0 {
        notes.push("Forecasts without skill earn nothing: the best is to hold the benchmark.");
    } else if best.is_none() {
        notes.push("With a benchmark that earns no more than cash there is no best mix with it.");
    }
    if q.skill > 0.15 {
        notes.push("Skill above 0.15 is very rare. Check that the forecasts were not made with later data.");
    }
    if q.breadth > 1_000.0 {
        notes.push("Bets count only when they are independent: ten bank shares are nearer to one bet than to ten.");
    }
    let sharpe = |risk: f64| (q.benchmark_sharpe * q.benchmark_volatility + ir * risk) / q.benchmark_volatility.hypot(risk);
    let bets: Vec<Value> = [1.0, 4.0, 12.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1_000.0]
        .iter().map(|&b| json!({ "bets": b, "information_ratio": ratio(b) })).collect();
    // Yearly returns above the benchmark, taken as normal and independent.
    let years: Vec<Value> = [1.0_f64, 3.0, 5.0, 10.0, 20.0]
        .iter().map(|&y| json!({ "years": y, "chance_ahead": cdf(ir * y.sqrt()) })).collect();
    Ok(json!({
        "information_ratio": ir, "active_return": ir * q.active_risk, "right_calls": (1.0 + q.skill) / 2.0,
        "best_active_risk": best, "best_sharpe": best.map(sharpe), "sharpe": sharpe(q.active_risk),
        "bets": bets, "years": years, "notes": notes,
    }))
}
