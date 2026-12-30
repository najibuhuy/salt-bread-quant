//! How a portfolio did: ratios, drawdowns, and where the difference to its
//! benchmark came from. Yearly numbers are means times periods a year, but for
//! `cagr` and what is made from it.

use super::super::math::{cov, excess_kurtosis, mean, skew, stdev, var};
use super::{mix_returns, series, Data, Market, PerAsset, FLAT};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(flatten)]
    market: Market,
    weights: Option<PerAsset>,
    rebalance: String,
    values: Option<Vec<Option<f64>>>,
    returns: Option<Vec<Option<f64>>>,
    risk_free: f64,
    target: f64,
    worst: usize,
}

/// One fall from a high. Places count from the start value, which is 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Fall {
    pub peak: usize,
    pub trough: usize,
    /// `None` while the old high has not been seen again.
    pub back: Option<usize>,
    pub depth: f64,
}

/// How far each value is under the highest before it (0 or below), and the
/// falls, deepest first.
pub fn drawdowns(values: &[f64]) -> (Vec<f64>, Vec<Fall>) {
    let (mut top, mut at) = (f64::NEG_INFINITY, 0);
    let mut falls: Vec<Fall> = vec![];
    let mut open = false;
    let line = values.iter().enumerate().map(|(i, &v)| {
        if v >= top {
            if let (true, Some(f)) = (open, falls.last_mut()) {
                f.back = Some(i);
            }
            (top, at, open) = (v, i, false);
            return 0.0;
        }
        let d = v / top - 1.0;
        match falls.last_mut() {
            Some(f) if open => {
                if d < f.depth {
                    (f.depth, f.trough) = (d, i);
                }
            }
            _ => falls.push(Fall { peak: at, trough: i, back: None, depth: d }),
        }
        open = true;
        d
    }).collect();
    falls.sort_by(|a, b| a.depth.total_cmp(&b.depth));
    (line, falls)
}

/// Mean return of a period, compounded.
fn compound(r: impl Iterator<Item = f64>) -> f64 {
    let (n, sum) = r.fold((0.0, 0.0), |(n, s), v| (n + 1.0, s + v.ln_1p()));
    (sum / n).exp_m1()
}

/// The portfolio's own returns: from its values, its returns, or its assets.
fn own_returns(q: &Request, data: Option<&Data>, notes: &mut Vec<String>) -> Result<Vec<f64>, String> {
    if let Some(v) = &q.values {
        let v = series("values", v)?;
        return super::returns_of("values", &v);
    }
    if let Some(r) = &q.returns {
        let r = series("returns", r)?;
        if let Some(i) = r.iter().position(|v| !(-1.0..=super::MAX_JUMP).contains(v)) {
            return Err(format!("Return {} is {}, which can't be: returns are fractions, so 0.01 is 1%, and not below -1.", i + 1, r[i]));
        }
        return if r.len() < 2 { Err("At least 2 returns are needed.".into()) } else { Ok(r) };
    }
    let data = data.ok_or("Give the assets, or the portfolio's own values or returns.")?;
    let n = data.ids.len();
    let w = match &q.weights {
        Some(w) => w.read("weights", &data.ids, 0.0, 100.0)?,
        None => {
            notes.push("No weights were given, so each asset has the same.".into());
            vec![1.0 / n as f64; n]
        }
    };
    let cash = 1.0 - w.iter().sum::<f64>();
    if cash.abs() > 1e-6 {
        notes.push(format!("The weights add up to {}. The rest is taken to earn the risk-free rate, or to be borrowed at it.", super::limits::percent(1.0 - cash)));
    }
    let idle = q.risk_free / data.ppy;
    if q.rebalance != "never" {
        return Ok(mix_returns(&data.returns, &w, idle));
    }
    // Bought once and left alone.
    let mut held: Vec<f64> = w.clone();
    let mut bank = cash;
    let mut before: f64 = 1.0;
    (0..data.returns[0].len()).map(|t| {
        held.iter_mut().zip(&data.returns).for_each(|(h, r)| *h *= 1.0 + r[t]);
        bank *= 1.0 + idle;
        let now = held.iter().sum::<f64>() + bank;
        if !(now > 0.0) {
            return Err(format!("The portfolio is worth nothing by period {}: with these short or borrowed positions it can't be left alone that long.", t + 1));
        }
        let r = now / before - 1.0;
        before = now;
        Ok(r)
    }).collect()
}

pub fn run(q: Request) -> Result<Value, String> {
    let ppy = q.market.periods_per_year;
    let mut notes: Vec<String> = vec![];
    let own = q.values.is_some() || q.returns.is_some();
    let data = if own { None } else { Some(q.market.read()?) };
    let r = own_returns(&q, data.as_ref(), &mut notes)?;
    let bench = match (&data, q.market.benchmark_prices()?) {
        (Some(d), _) => d.benchmark.clone(),
        (None, Some(b)) => Some(super::returns_of("benchmark", &b)?),
        _ => None,
    };
    if let Some(b) = bench.as_ref().filter(|b| b.len() != r.len()) {
        return Err(format!("The benchmark covers {} periods and the portfolio {}. They must cover the same.", b.len(), r.len()));
    }
    if r.iter().any(|v| *v <= -1.0) {
        notes.push("The portfolio lost everything on the way.".into());
    }
    let year = ppy.sqrt();
    let floor = q.target / ppy;
    let n = r.len() as f64;
    let (back, vol) = (mean(&r) * ppy, stdev(&r) * year);
    let mut values = vec![1.0];
    r.iter().for_each(|v| values.push(values[values.len() - 1] * (1.0 + v).max(0.0)));
    let (line, falls) = drawdowns(&values);
    let deepest = falls.first().map_or(0.0, |f| -f.depth);
    let cagr = (compound(r.iter().map(|v| v.max(-1.0))).ln_1p() * ppy).exp_m1();
    let short = (r.iter().map(|v| (v - floor).min(0.0).powi(2)).sum::<f64>() / n).sqrt();
    let (over, under) = r.iter().fold((0.0, 0.0), |(a, b), v| (a + (v - floor).max(0.0), b + (floor - v).max(0.0)));
    // A spread of 0 but for rounding has no ratio.
    let ratio = |a: f64, b: f64| if b.abs() > 1e-12 { a / b } else { f64::NAN };
    let sharpe = ratio(back - q.risk_free, vol);

    let against = bench.as_ref().map(|b| {
        let gap: Vec<f64> = r.iter().zip(b).map(|(x, y)| x - y).collect();
        let (mb, vb) = (mean(b) * ppy, stdev(b) * year);
        let beta = if var(b) > FLAT { cov(&r, b) / var(b) } else { f64::NAN };
        let alpha = back - q.risk_free - beta * (mb - q.risk_free);
        let error = stdev(&gap) * year;
        // Mean compounded return in the periods when the benchmark rose (or
        // fell), over the benchmark's own.
        let capture = |up: bool| {
            let when = |x: &[f64]| compound(x.iter().zip(b).filter(|p| if up { *p.1 > 0.0 } else { *p.1 < 0.0 }).map(|p| p.0.max(-1.0)));
            ratio(when(&r), when(b))
        };
        json!({
            "return": mb, "volatility": vb, "sharpe": ratio(mb - q.risk_free, vb),
            "beta": beta, "correlation": ratio(cov(&r, b) * ppy, vol * vb),
            "jensen_alpha": alpha, "treynor": ratio(back - q.risk_free, beta), "tracking_error": error,
            "information_ratio": ratio(mean(&gap) * ppy, error),
            // Modigliani and Modigliani 1997: the return at the benchmark's risk.
            "m2": q.risk_free + sharpe * vb,
            "up_capture": capture(true), "down_capture": capture(false),
        })
    });
    let table: Vec<Value> = falls.iter().take(q.worst).map(|f| json!({
        "peak_row": f.peak, "trough_row": f.trough, "recovery_row": f.back, "depth": -f.depth,
        "periods_down": f.trough - f.peak, "periods_back": f.back.map(|b| b - f.trough),
    })).collect();
    Ok(json!({
        "periods": r.len(), "total_return": values[values.len() - 1] - 1.0, "cagr": cagr,
        "return": back, "volatility": vol, "skew": skew(&r), "excess_kurtosis": excess_kurtosis(&r),
        "sharpe": sharpe, "sortino": ratio(back - q.target, short * year), "downside_deviation": short * year,
        "calmar": ratio(cagr, deepest), "omega": ratio(over, under),
        "max_drawdown": deepest,
        // Martin 1987: the root of the mean square of the drawdowns.
        "ulcer_index": (line[1..].iter().map(|d| d * d).sum::<f64>() / n).sqrt(),
        "best_period": r.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        "worst_period": r.iter().copied().fold(f64::INFINITY, f64::min),
        "share_of_gains": r.iter().filter(|v| **v > 0.0).count() as f64 / n,
        "benchmark": against, "values": values, "drawdowns": line, "worst_drawdowns": table, "notes": notes,
    }))
}

// ---- attribution -----------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sector {
    name: String,
    /// Groups of the same period belong together; its name is free.
    #[serde(default)]
    period: Option<Value>,
    #[serde(default)]
    portfolio_weight: f64,
    #[serde(default)]
    benchmark_weight: f64,
    #[serde(default)]
    portfolio_return: Option<f64>,
    #[serde(default)]
    benchmark_return: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct AttributionRequest {
    groups: Option<Vec<Sector>>,
    periods: Option<Vec<Vec<Sector>>>,
}

struct Split {
    name: String,
    effects: [f64; 3],
}

/// Brinson and Fachler (1985) for one period: allocation (wp − wb)(rb − RB),
/// selection wb(rp − rb) and interaction (wp − wb)(rp − rb). They add up to
/// the difference of the two returns.
fn brinson(groups: &[Sector]) -> Result<(Vec<Split>, f64, f64), String> {
    let (mut wp, mut wb, mut all, mut base) = (0.0, 0.0, 0.0, 0.0);
    let mut rows = vec![];
    for g in groups {
        if [g.portfolio_weight, g.benchmark_weight].iter().any(|v| v.abs() > 100.0)
            || [g.portfolio_return, g.benchmark_return].iter().flatten().any(|v| !(-1.0..=1e3).contains(v))
        {
            return Err(format!("A weight or return of {} is out of range. Both are fractions, so 0.1 is 10%.", g.name));
        }
        // A side that holds nothing here has no return of its own: it is given
        // the other's, so that nothing is said about choices it didn't make.
        let need = |r: Option<f64>, w: f64, other: Option<f64>, side: &str| match r {
            Some(r) => Ok(r),
            None if w == 0.0 => Ok(other.unwrap_or(0.0)),
            None => Err(format!("The {side} return of {} is missing.", g.name)),
        };
        let rp = need(g.portfolio_return, g.portfolio_weight, g.benchmark_return, "portfolio")?;
        let rb = need(g.benchmark_return, g.benchmark_weight, g.portfolio_return, "benchmark")?;
        wp += g.portfolio_weight;
        wb += g.benchmark_weight;
        all += g.portfolio_weight * rp;
        base += g.benchmark_weight * rb;
        rows.push((g, rp, rb));
    }
    if (wp - 1.0).abs() > 1e-3 || (wb - 1.0).abs() > 1e-3 {
        return Err(format!("The weights must add up to 100% on both sides. They are {} and {}: add a group for the cash.", super::limits::percent(wp), super::limits::percent(wb)));
    }
    let split = rows.iter().map(|(g, rp, rb)| {
        let more = g.portfolio_weight - g.benchmark_weight;
        Split { name: g.name.clone(), effects: [more * (rb - base), g.benchmark_weight * (rp - rb), more * (rp - rb)] }
    }).collect();
    Ok((split, all, base))
}

pub fn attribution(q: AttributionRequest) -> Result<Value, String> {
    let periods = match (q.groups, q.periods) {
        (_, Some(p)) => p,
        (g, None) => {
            let mut out: Vec<Vec<Sector>> = vec![];
            for s in g.unwrap_or_default() {
                match out.iter_mut().find(|p| p[0].period == s.period) {
                    Some(p) => p.push(s),
                    None => out.push(vec![s]),
                }
            }
            out
        }
    };
    if periods.is_empty() || periods.iter().any(|p| p.is_empty()) {
        return Err("There are no groups to compare.".into());
    }
    if periods.len() > 520 || periods.iter().any(|p| p.len() > 200) {
        return Err("At most 520 periods of 200 groups can be compared.".into());
    }
    let parts = periods.iter().map(|p| brinson(p)).collect::<Result<Vec<_>, _>>()?;
    let grow = |f: &dyn Fn(&(Vec<Split>, f64, f64)) -> f64| parts.iter().map(|p| 1.0 + f(p)).product::<f64>() - 1.0;
    let (all, base) = (grow(&|p| p.1), grow(&|p| p.2));
    // Cariño 1999: differences of single periods don't add up to that of the
    // whole time, their logarithms do. k turns one into the other; where both
    // returns are the same it is 1/(1 + r).
    let link = |a: f64, b: f64| if (a - b).abs() < 1e-12 { 1.0 / (1.0 + a) } else { (a.ln_1p() - b.ln_1p()) / (a - b) };
    if parts.iter().any(|p| p.1 <= -1.0 || p.2 <= -1.0) && parts.len() > 1 {
        return Err("A period lost everything, so the periods can't be linked.".into());
    }
    let mut names: Vec<String> = vec![];
    let mut sums: Vec<[f64; 3]> = vec![];
    for (split, a, b) in &parts {
        let k = if parts.len() == 1 { 1.0 } else { link(*a, *b) / link(all, base) };
        for s in split {
            let i = names.iter().position(|n| *n == s.name).unwrap_or_else(|| {
                names.push(s.name.clone());
                sums.push([0.0; 3]);
                names.len() - 1
            });
            (0..3).for_each(|j| sums[i][j] += k * s.effects[j]);
        }
    }
    let total = |j: usize| sums.iter().map(|s| s[j]).sum::<f64>();
    Ok(json!({
        "portfolio_return": all, "benchmark_return": base, "difference": all - base,
        "allocation": total(0), "selection": total(1), "interaction": total(2),
        "groups": names.iter().zip(&sums).map(|(n, s)| json!({
            "name": n, "allocation": s[0], "selection": s[1], "interaction": s[2], "total": s.iter().sum::<f64>(),
        })).collect::<Vec<_>>(),
        "periods": parts.iter().zip(&periods).enumerate().map(|(k, (p, g))| json!({
            "period": match &g[0].period {
                Some(Value::String(s)) => s.clone(),
                Some(v) if !v.is_null() => v.to_string(),
                _ => (k + 1).to_string(),
            },
            "portfolio_return": p.1, "benchmark_return": p.2, "difference": p.1 - p.2,
        })).collect::<Vec<_>>(),
    }))
}
