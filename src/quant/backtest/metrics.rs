//! What came of a run: return, risk, trades, costs, and against a benchmark.
//! What has no value, such as a Sharpe ratio without any move, is `null`.

use chrono::Datelike;
use serde_json::{json, Value};

use super::engine::{Reason, Run, Trade};
use super::strategies::date;
use crate::market::Bar;
use crate::quant::math::{cdf, corr, cov, excess_kurtosis, mean, quantile, skew, stdev, var};

const YEAR_MS: f64 = 365.25 * 86_400_000.0;

pub fn num(x: f64) -> Value {
    if x.is_finite() { json!(x) } else { Value::Null }
}

/// Changes from one value to the next, the first from `start`.
pub fn returns(equity: &[f64], start: f64) -> Vec<f64> {
    let mut last = start;
    equity.iter().map(|e| if last > 0.0 { e / std::mem::replace(&mut last, *e) - 1.0 } else { 0.0 }).collect()
}

/// Bars in a year, as they really came: about 252 for daily stocks, 365 for
/// crypto.
pub fn per_year(times: &[i64]) -> f64 {
    match (times.first(), times.last()) {
        (Some(a), Some(b)) if b > a => (times.len() - 1) as f64 / ((b - a) as f64 / YEAR_MS),
        _ => 252.0,
    }
}

/// A yearly rate for one bar.
pub fn per_bar(rate: f64, bars: f64) -> f64 {
    (1.0 + rate).powf(1.0 / bars) - 1.0
}

/// Mean over deviation, for a year; NaN when nothing moved.
pub fn sharpe(r: &[f64], free: f64, bars: f64) -> f64 {
    let sd = stdev(r);
    if sd > 1e-15 { (mean(r) - free) / sd * bars.sqrt() } else { f64::NAN }
}

pub fn sortino(r: &[f64], free: f64, bars: f64) -> f64 {
    let down = (r.iter().map(|x| (x - free).min(0.0).powi(2)).sum::<f64>() / r.len() as f64).sqrt();
    if down > 1e-15 { (mean(r) - free) / down * bars.sqrt() } else { f64::NAN }
}

pub fn cagr(end: f64, start: f64, years: f64) -> f64 {
    if years > 0.0 && start > 0.0 { (end / start).max(0.0).powf(1.0 / years) - 1.0 } else { f64::NAN }
}

/// How far each value is under the highest before it, as a negative fraction.
pub fn underwater(equity: &[f64], start: f64) -> Vec<f64> {
    let mut top = start;
    equity
        .iter()
        .map(|e| {
            top = top.max(*e);
            e / top - 1.0
        })
        .collect()
}

pub fn deepest(equity: &[f64], start: f64) -> f64 {
    underwater(equity, start).into_iter().fold(0.0, f64::min)
}

/// Chance that the true Sharpe ratio is above `aim`, both for one bar, given
/// the length, skew and tails of the returns (Bailey and López de Prado, 2012).
pub fn probable_sharpe(r: &[f64], aim: f64) -> f64 {
    if r.len() < 4 {
        return f64::NAN;
    }
    let s = sharpe(r, 0.0, 1.0);
    let wide = 1.0 - skew(r) * s + (excess_kurtosis(r) + 2.0) / 4.0 * s * s;
    if wide > 0.0 { cdf((s - aim) * (r.len() as f64 - 1.0).sqrt() / wide.sqrt()) } else { f64::NAN }
}

/// The deepest falls from a high until it was reached again.
fn drawdowns(run: &Run, start: f64, most: usize) -> Vec<Value> {
    let (under, mut found) = (underwater(&run.equity, start), Vec::new());
    let mut i = 0;
    while i < under.len() {
        if under[i] >= 0.0 {
            i += 1;
            continue;
        }
        let from = i.saturating_sub(1);
        let mut low = i;
        while i < under.len() && under[i] < 0.0 {
            if under[i] < under[low] {
                low = i;
            }
            i += 1;
        }
        found.push((under[low], from, low, (i < under.len()).then_some(i)));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let t = |i: usize| run.times[i];
    found
        .into_iter()
        .take(most)
        .map(|(depth, from, low, back)| {
            let end = back.unwrap_or(run.times.len() - 1);
            json!({
                "depth_pct": num(depth * 100.0), "from": t(from), "lowest": t(low), "recovered": back.map(t),
                "days": (t(end) - t(from)) as f64 / 86_400_000.0,
            })
        })
        .collect()
}

/// Return of each month and year, in the time of the market.
fn calendar(run: &Run, start: f64, bars: &[Bar]) -> (Vec<Value>, Vec<Value>) {
    let mut months: Vec<(i32, u32, f64)> = Vec::new();
    let mut last = start;
    for (i, e) in run.equity.iter().enumerate() {
        let d = date(bars, i);
        let step = if last > 0.0 { e / last } else { 1.0 };
        match months.last_mut() {
            Some(m) if (m.0, m.1) == (d.year(), d.month()) => m.2 *= step,
            _ => months.push((d.year(), d.month(), step)),
        }
        last = *e;
    }
    let mut years: Vec<(i32, f64)> = Vec::new();
    for (y, _, f) in &months {
        match years.last_mut() {
            Some(l) if l.0 == *y => l.1 *= f,
            _ => years.push((*y, *f)),
        }
    }
    (
        months.iter().map(|(y, m, f)| json!({ "year": y, "month": m, "return_pct": num((f - 1.0) * 100.0) })).collect(),
        years.iter().map(|(y, f)| json!({ "year": y, "return_pct": num((f - 1.0) * 100.0) })).collect(),
    )
}

/// Longest runs of winners and of losers.
fn streaks(t: &[&Trade]) -> (usize, usize) {
    let longest = |won: bool| t.split(|t| (t.pnl > 0.0) != won).map(|s| s.len()).max().unwrap_or(0);
    (longest(true), longest(false))
}

fn trades(run: &Run) -> Value {
    let done: Vec<&Trade> = run.trades.iter().filter(|t| t.reason != Reason::Open).collect();
    let pnl: Vec<f64> = done.iter().map(|t| t.pnl).collect();
    let part: Vec<f64> = done.iter().map(|t| t.pnl_pct).collect();
    let (won, lost): (Vec<f64>, Vec<f64>) = part.iter().partition(|p| **p > 0.0);
    let gain: f64 = pnl.iter().filter(|p| **p > 0.0).sum();
    let loss: f64 = -pnl.iter().filter(|p| **p <= 0.0).sum::<f64>();
    let n = done.len() as f64;
    let rate = won.len() as f64 / n;
    // Of the average winner and loser in percent, not in money: that grows
    // with the account.
    let payoff = mean(&won) / -mean(&lost);
    let (wins, losses) = streaks(&done);
    json!({
        "count": done.len(),
        "open": run.trades.len() - done.len(),
        "long": done.iter().filter(|t| t.long).count(),
        "short": done.iter().filter(|t| !t.long).count(),
        "win_rate_pct": num(rate * 100.0),
        "profit_factor": num(gain / loss),
        "average_pct": num(mean(&part)),
        "average_win_pct": num(mean(&won)),
        "average_loss_pct": num(mean(&lost)),
        "payoff": num(payoff),
        "best_pct": num(part.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
        "worst_pct": num(part.iter().copied().fold(f64::INFINITY, f64::min)),
        "average_bars": num(done.iter().map(|t| t.bars as f64).sum::<f64>() / n),
        "most_wins_in_a_row": wins,
        "most_losses_in_a_row": losses,
        // Van Tharp's system quality number, at most of a hundred trades.
        "sqn": num(if n >= 2.0 { mean(&part) / stdev(&part) * n.min(100.0).sqrt() } else { f64::NAN }),
        "kelly_pct": num((rate - (1.0 - rate) / payoff) * 100.0),
    })
}

/// Against the returns of a benchmark over the same bars.
fn against(r: &[f64], b: &[f64], free: f64, bars: f64) -> Value {
    let beta = cov(r, b) / var(b);
    let extra: Vec<f64> = r.iter().zip(b).map(|(x, y)| x - y).collect();
    let off = stdev(&extra);
    // Of the average return in the benchmark's rising, or falling, bars.
    let caught = |up: bool| {
        let (x, y): (Vec<f64>, Vec<f64>) = r.iter().zip(b).filter(|(_, y)| if up { **y > 0.0 } else { **y < 0.0 }).map(|(x, y)| (*x, *y)).unzip();
        mean(&x) / mean(&y) * 100.0
    };
    json!({
        "beta": num(beta),
        "alpha_pct": num((mean(r) - free - beta * (mean(b) - free)) * bars * 100.0),
        "correlation": num(corr(r, b)),
        "tracking_error_pct": num(off * bars.sqrt() * 100.0),
        "information_ratio": num(if off > 1e-15 { mean(&extra) / off * bars.sqrt() } else { f64::NAN }),
        "up_capture_pct": num(caught(true)),
        "down_capture_pct": num(caught(false)),
    })
}

/// The few figures a list of runs is compared by.
pub fn headline(run: &Run, start: f64, free: f64) -> Value {
    let bars = per_year(&run.times);
    let r = returns(&run.equity, start);
    let end = run.equity.last().copied().unwrap_or(start);
    let growth = cagr(end, start, r.len() as f64 / bars);
    let deep = deepest(&run.equity, start);
    json!({
        "return_pct": num((end / start - 1.0) * 100.0),
        "cagr_pct": num(growth * 100.0),
        "volatility_pct": num(stdev(&r) * bars.sqrt() * 100.0),
        "sharpe": num(sharpe(&r, per_bar(free, bars), bars)),
        "sortino": num(sortino(&r, per_bar(free, bars), bars)),
        "max_drawdown_pct": num(deep * 100.0),
        "calmar": num(if deep < 0.0 { growth / -deep } else { f64::NAN }),
        "trades": run.trades.iter().filter(|t| t.reason != Reason::Open).count(),
    })
}

/// Everything about a run. `bars` are those it was traded on, `other` the
/// benchmark's run over them.
pub fn report(run: &Run, start: f64, free: f64, bars: &[Bar], other: Option<&Run>) -> Value {
    let year = per_year(&run.times);
    let r = returns(&run.equity, start);
    let years = r.len() as f64 / year;
    let bar_free = per_bar(free, year);
    let under = underwater(&run.equity, start);
    let low = quantile(&r, 0.05);
    let tail: Vec<f64> = r.iter().copied().filter(|x| *x <= low).collect();
    let (up, down) = r.iter().fold((0.0, 0.0), |(u, d), x| (u + (x - bar_free).max(0.0), d + (bar_free - x).max(0.0)));
    let (months, by_year) = calendar(run, start, bars);
    let average = mean(&run.equity);

    let mut out = headline(run, start, free);
    let more = json!({
        "start": run.times.first(),
        "end": run.times.last(),
        "bars": r.len(),
        "years": num(years),
        "start_equity": start,
        "end_equity": num(run.equity.last().copied().unwrap_or(start)),
        "ruined": run.ruined,
        "ulcer_index": num((under.iter().map(|u| (u * 100.0).powi(2)).sum::<f64>() / under.len() as f64).sqrt()),
        "var95_pct": num(-low * 100.0),
        "cvar95_pct": num(-mean(&tail) * 100.0),
        "omega": num(up / down),
        "tail_ratio": num(quantile(&r, 0.95) / -low),
        "skew": num(skew(&r)),
        "excess_kurtosis": num(excess_kurtosis(&r)),
        "best_bar_pct": num(r.iter().copied().fold(f64::NEG_INFINITY, f64::max) * 100.0),
        "worst_bar_pct": num(r.iter().copied().fold(f64::INFINITY, f64::min) * 100.0),
        "time_in_market_pct": num(run.gross.iter().filter(|g| **g > 0.0).count() as f64 / r.len() as f64 * 100.0),
        "chance_sharpe_above_0_pct": num(probable_sharpe(&r, bar_free / stdev(&r)) * 100.0),
        "trades": trades(run),
        "costs": {
            "fees": num(run.fees),
            "slippage": num(run.slippage),
            "financing": num(run.financing),
            "total_pct_of_start": num((run.fees + run.slippage + run.financing) / start * 100.0),
            "turnover_a_year": num(if average > 0.0 { run.traded / average / years } else { f64::NAN }),
        },
        "drawdowns": drawdowns(run, start, 5),
        "months": months,
        "calendar_years": by_year,
        "benchmark": other.map(|o| {
            let mut b = headline(o, start, free);
            let rel = against(&r, &returns(&o.equity, start), bar_free, year);
            b.as_object_mut().unwrap().extend(rel.as_object().unwrap().clone());
            b
        }),
    });
    out.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::backtest::engine::{on_change, trade, Rules};
    use crate::quant::ta::tests::walk;

    const DAY: i64 = 86_400_000;

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9 * (1.0 + b.abs()), "{a} is not {b}");
    }

    fn at(v: &Value, path: &str) -> f64 {
        v.pointer(path).and_then(Value::as_f64).unwrap_or_else(|| panic!("{path} of {v}"))
    }

    #[test]
    fn a_short_curve_by_hand() {
        let run = Run {
            times: (0..5).map(|i| i * DAY).collect(),
            equity: vec![100.0, 110.0, 99.0, 88.0, 121.0],
            gross: vec![0.0, 1.0, 1.0, 1.0, 0.0],
            net: vec![0.0; 5],
            ..Run::default()
        };
        let r = returns(&run.equity, 100.0);
        [0.0, 0.1, -0.1, -1.0 / 9.0, 0.375].iter().zip(&r).for_each(|(a, b)| near(*b, *a));
        near(per_year(&run.times), 365.25);
        near(deepest(&run.equity, 100.0), -0.2);
        let bars: Vec<Bar> = run.times.iter().map(|t| Bar { t: *t, o: 1.0, h: 1.0, l: 1.0, c: 1.0, v: 0.0 }).collect();
        let v = report(&run, 100.0, 0.0, &bars, None);
        near(at(&v, "/return_pct"), 21.0);
        near(at(&v, "/time_in_market_pct"), 60.0);
        near(at(&v, "/drawdowns/0/days"), 3.0);
        assert_eq!((v["drawdowns"][0]["from"].as_i64(), v["drawdowns"][0]["recovered"].as_i64()), (Some(DAY), Some(4 * DAY)));
        near(at(&v, "/omega"), 0.475 / (0.1 + 1.0 / 9.0));
        // Mean over deviation, by the textbook.
        let m = r.iter().sum::<f64>() / 5.0;
        let sd = (r.iter().map(|x| (x - m).powi(2)).sum::<f64>() / 4.0).sqrt();
        near(at(&v, "/sharpe"), m / sd * 365.25_f64.sqrt());
        assert!(v["trades"]["profit_factor"].is_null() && v["benchmark"].is_null());
    }

    #[test]
    fn months_and_years_multiply_to_the_whole() {
        let b = walk(800, 21);
        let run = trade(&[&b], &[on_change(&vec![1.0; 800])], &Rules::default());
        let v = report(&run, 100_000.0, 0.02, &b, Some(&run));
        for key in ["months", "calendar_years"] {
            let whole: f64 = v[key].as_array().unwrap().iter().map(|m| 1.0 + m["return_pct"].as_f64().unwrap() / 100.0).product();
            near((whole - 1.0) * 100.0, at(&v, "/return_pct"));
        }
        assert_eq!(v["months"].as_array().unwrap().len(), 27);
        // Against itself.
        near(at(&v, "/benchmark/beta"), 1.0);
        near(at(&v, "/benchmark/correlation"), 1.0);
        assert!(at(&v, "/benchmark/alpha_pct").abs() < 1e-9);
        near(at(&v, "/benchmark/up_capture_pct"), 100.0);
        assert!(v["benchmark"]["information_ratio"].is_null());
    }

    #[test]
    fn trades_by_hand() {
        let t = |pnl: f64, pct: f64, reason| Trade {
            asset: 0, long: pnl > 0.0, opened: 0, closed: DAY, bars: 2, units: 1.0, entry: 1.0, exit: 1.0, pnl, pnl_pct: pct,
            worst_pct: 0.0, best_pct: 0.0, reason,
        };
        let s = Reason::Signal;
        let run = Run {
            trades: vec![t(30.0, 3.0, s), t(10.0, 1.0, s), t(-10.0, -1.0, s), t(-10.0, -1.0, s), t(20.0, 2.0, s), t(99.0, 9.0, Reason::Open)],
            ..Run::default()
        };
        let v = trades(&run);
        assert_eq!((v["count"].as_u64(), v["open"].as_u64()), (Some(5), Some(1)));
        near(at(&v, "/win_rate_pct"), 60.0);
        near(at(&v, "/profit_factor"), 3.0);
        near(at(&v, "/payoff"), 2.0);
        near(at(&v, "/kelly_pct"), 40.0);
        assert_eq!((v["most_wins_in_a_row"].as_u64(), v["most_losses_in_a_row"].as_u64()), (Some(2), Some(2)));
    }

    #[test]
    fn a_long_good_record_is_more_probable_than_a_short_one() {
        let mut g = crate::quant::math::Rng::new(4);
        let r: Vec<f64> = (0..2000).map(|_| 0.001 + 0.01 * g.normal()).collect();
        let (short, long) = (probable_sharpe(&r[..60], 0.0), probable_sharpe(&r, 0.0));
        assert!(long > 0.99 && short < long, "{short} {long}");
        // Nothing known against its own average.
        near(probable_sharpe(&r, sharpe(&r, 0.0, 1.0)), 0.5);
        assert!(probable_sharpe(&[0.0; 50], 0.0).is_nan());
    }

    #[test]
    fn a_run_without_a_trade() {
        let b = walk(50, 2);
        let run = trade(&[&b], &[vec![None; 50]], &Rules::default());
        let v = report(&run, 100_000.0, 0.0, &b, None);
        assert_eq!((v["return_pct"].as_f64(), v["max_drawdown_pct"].as_f64()), (Some(0.0), Some(0.0)));
        assert!(v["sharpe"].is_null() && v["calmar"].is_null() && v["trades"]["win_rate_pct"].is_null());
    }
}
