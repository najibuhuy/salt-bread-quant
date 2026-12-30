//! Does a number known today sort the markets by what they do next?

use super::super::math::*;
use super::data::{log_returns, price, Data};
use super::hypothesis::options;
use super::regression::{ols, with_constant, Errors};
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};

/// Fewest markets on a day to compare them at all.
const LEAST: usize = 5;

/// Most factors at once: each is held against every other.
pub const MOST: usize = 8;

pub const BUILT_IN: [(&str, &str); 3] = [("momentum", "Momentum"), ("reversal", "Short-term reversal"), ("low_volatility", "Low volatility")];

/// A factor made from closes, at each bar from it and those before; NaN until
/// there are enough.
pub fn built_in(name: &str, c: &[f64], back: usize, skip: usize) -> Vec<f64> {
    (0..c.len())
        .map(|t| {
            if t < back {
                return f64::NAN;
            }
            match name {
                // Jegadeesh and Titman (1993): the return, the last bars left out
                "momentum" => (c[t - skip.min(back - 1)] / c[t - back]).ln(),
                // Jegadeesh (1990): what fell of late
                "reversal" => -(c[t] / c[t - back.min(5)]).ln(),
                // Ang, Hodrick, Xing and Zhang (2006): what is calm
                _ => -stdev(&log_returns(&c[t - back..=t])),
            }
        })
        .collect()
}

/// For each day the correlation, plain and by rank, between the factor and the
/// return over the next `ahead` bars. `factor` and `closes` are by market.
pub fn information(factor: &[Vec<f64>], closes: &[Vec<f64>], ahead: usize) -> Vec<(usize, f64, f64)> {
    (0..closes[0].len().saturating_sub(ahead))
        .filter_map(|t| {
            let (f, r): (Vec<f64>, Vec<f64>) =
                factor.iter().zip(closes).filter(|(f, _)| f[t].is_finite()).map(|(f, c)| (f[t], (c[t + ahead] / c[t]).ln())).unzip();
            let ic = corr(&f, &r);
            (f.len() >= LEAST && ic.is_finite()).then(|| (t, ic, corr(&ranks(&f), &ranks(&r))))
        })
        .collect()
}

/// The group of each market by its factor, 0 the lowest; `None` without one.
fn groups(factor: &[Vec<f64>], t: usize, count: usize) -> Vec<Option<usize>> {
    let known: Vec<usize> = (0..factor.len()).filter(|&i| factor[i][t].is_finite()).collect();
    let r = ranks(&known.iter().map(|&i| factor[i][t]).collect::<Vec<_>>());
    let mut out = vec![None; factor.len()];
    known.iter().zip(&r).for_each(|(&i, r)| out[i] = Some((((r - 0.5) / known.len() as f64 * count as f64) as usize).min(count - 1)));
    out
}

#[derive(Deserialize)]
struct Given {
    name: String,
    id: String,
    values: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct Request {
    factors: Option<Vec<Given>>,
    built_in: String,
    lookback: usize,
    skip: usize,
    ahead: usize,
    groups: usize,
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Request = options(o)?;
    let a = data.need_assets(LEAST)?;
    let closes: Vec<Vec<f64>> = a.iter().map(|a| a.closes.clone()).collect();
    let n = closes[0].len();
    need(n, 30 + o.ahead, "a factor")?;
    let made: Vec<(&str, &str)> = BUILT_IN.into_iter().filter(|b| o.built_in == "all" || o.built_in == b.0).collect();
    if !made.is_empty() && n <= o.lookback + o.ahead + 10 {
        return Err(format!("a lookback of {} needs more than the {n} rows there are", o.lookback));
    }
    // Before anything is laid out: every factor takes as much room as the closes.
    let mut own: Vec<&str> = o.factors.iter().flatten().map(|g| g.name.as_str()).collect();
    own.sort_unstable();
    own.dedup();
    let count = own.len() + made.len();
    if !(1..=MOST).contains(&count) {
        return Err(format!("choose a ready-made factor, or give your own: up to {MOST} in all, the ready-made ones included"));
    }
    let (cells, calm) = ((n * a.len()) as f64, made.iter().any(|b| b.0 == "low_volatility"));
    afford(cells * ((count * 1_700 + count * (count - 1) * 100) as f64 + if calm { 11.0 * o.lookback as f64 } else { 0.0 }))?;
    // Key of its line in the chart, name, values by market.
    let mut factors: Vec<(&str, String, Vec<Vec<f64>>)> = vec![];
    for g in o.factors.into_iter().flatten() {
        let Some(i) = a.iter().position(|a| a.id == g.id) else { return Err(format!("factor '{}' names '{}', which isn't among the markets", g.name, g.id)) };
        let v = data.align(&g.values, &format!("factor '{}' of '{}'", g.name, g.id))?;
        let at = factors.iter().position(|f| f.1 == g.name).unwrap_or_else(|| {
            factors.push((if factors.is_empty() { "own" } else { "" }, g.name.clone(), vec![vec![f64::NAN; n]; a.len()]));
            factors.len() - 1
        });
        factors[at].2[i] = v.iter().map(|v| super::data::usable(*v).unwrap_or(f64::NAN)).collect();
    }
    factors.extend(made.iter().map(|(key, name)| (*key, name.to_string(), closes.iter().map(|c| built_in(key, c, o.lookback, o.skip)).collect())));
    if a.len() < 2 * o.groups {
        return Err(format!("{} groups need at least {} markets; there are {}", o.groups, 2 * o.groups, a.len()));
    }
    let (mut rows, mut bars, mut fades, mut lines, mut notes) = (vec![], vec![], vec![], vec![], vec![]);
    let mut reading = vec![];
    for (key, name, f) in &factors {
        in_time()?;
        let found = information(f, &closes, o.ahead);
        if found.len() < 20 {
            notes.push(format!("{name} was left out: fewer than 20 dates on which it tells the markets apart."));
            continue;
        }
        // Returns over several bars overlap, and so do their correlations.
        let shared = |n: usize| (o.ahead - 1).max(nw_lags(n));
        let (plain, rank): (Vec<f64>, Vec<f64>) = found.iter().map(|v| (v.1, v.2)).unzip();
        let ((plain_t, _), (rank_t, rank_p)) = (mean_test(&plain, shared(plain.len())), mean_test(&rank, shared(rank.len())));
        let days: Vec<usize> = found.iter().map(|v| v.0).collect();
        // Average return of each group, day by day; the gap between the ends.
        let (mut by, mut gaps) = (vec![vec![]; o.groups], vec![]);
        for &t in &days {
            let g = groups(f, t, o.groups);
            let each: Vec<f64> = (0..o.groups)
                .map(|q| mean(&g.iter().zip(&closes).filter(|(g, _)| **g == Some(q)).map(|(_, c)| c[t + o.ahead] / c[t] - 1.0).collect::<Vec<_>>()))
                .collect();
            each.iter().zip(&mut by).filter(|(v, _)| v.is_finite()).for_each(|(v, b)| b.push(*v));
            let gap = each[o.groups - 1] - each[0];
            if gap.is_finite() {
                gaps.push(gap);
            }
        }
        // Held for `ahead` bars, then sorted anew: how much of the ends changes.
        let held: Vec<Vec<Option<usize>>> = days.iter().step_by(o.ahead).map(|&t| groups(f, t, o.groups)).collect();
        let changed = |q: usize| {
            mean(&held.windows(2).filter_map(|w| {
                let now: Vec<usize> = (0..a.len()).filter(|&i| w[1][i] == Some(q)).collect();
                (!now.is_empty()).then(|| now.iter().filter(|&&i| w[0][i] != Some(q)).count() as f64 / now.len() as f64)
            }).collect::<Vec<_>>())
        };
        let (gap_t, gap_p) = mean_test(&gaps, shared(gaps.len()));
        let means: Vec<f64> = by.iter().map(|b| mean(b)).collect();
        let order: Vec<f64> = (0..o.groups).map(|q| q as f64).collect();
        for (q, m) in means.iter().enumerate() {
            let end = if q == 0 { ", lowest" } else if q == o.groups - 1 { ", highest" } else { "" };
            bars.push(json!({ "name": format!("{name}: group {}{end}", q + 1), "return": m }));
        }
        for h in [1, 5, 10, 20, 60].into_iter().filter(|h| n > o.lookback + h + 20) {
            fades.push(json!({ "name": name, "ahead": h, "rank_ic": mean(&information(f, &closes, h).iter().map(|v| v.2).collect::<Vec<_>>()) }));
        }
        if !key.is_empty() {
            let mut line = vec![f64::NAN; n];
            found.iter().for_each(|v| line[v.0] = v.2);
            lines.push((*key, line));
        }
        rows.push(json!({
            "name": name, "dates": found.len(), "rank_ic": mean(&rank), "rank_ic_t": rank_t, "rank_ic_p": rank_p,
            "ic": mean(&plain), "ic_t": plain_t, "steadiness": mean(&rank) / stdev(&rank),
            "above_0": rank.iter().filter(|v| **v > 0.0).count() as f64 / rank.len() as f64,
            "top_less_bottom": mean(&gaps), "gap_t": gap_t, "gap_p": gap_p, "in_order": corr(&order, &ranks(&means)),
            "turnover_top": changed(o.groups - 1), "turnover_bottom": changed(0),
        }));
        reading.push((name.clone(), mean(&rank), rank_p));
    }
    if rows.is_empty() {
        return Err("no factor tells the markets apart on 20 dates or more".into());
    }
    // The more factors tried, the likelier that one shines by luck.
    let sure = super::hypothesis::corrected(&reading.iter().map(|r| if r.2.is_nan() { 1.0 } else { r.2 }).collect::<Vec<_>>())[1].clone();
    let reading: Vec<String> = reading
        .iter()
        .zip(&sure)
        .map(|((name, ic, _), p)| {
            if *p >= 0.05 {
                format!("{name}: no evidence that it sorts these markets ({}).", chance(*p))
            } else if *ic > 0.0 {
                format!("{name}: markets that score high went on to do better, more than luck allows ({}).", chance(*p))
            } else {
                format!("{name}: markets that score high went on to do worse, more than luck allows ({}).", chance(*p))
            }
        })
        .collect();
    // Do two factors say the same? Their rank correlation, averaged over days.
    let same = |i: usize, j: usize| {
        let x: Vec<f64> = (0..n)
            .filter_map(|t| {
                let (p, q): (Vec<f64>, Vec<f64>) =
                    factors[i].2.iter().zip(&factors[j].2).map(|(a, b)| (a[t], b[t])).filter(|(a, b)| a.is_finite() && b.is_finite()).unzip();
                (p.len() >= LEAST).then(|| corr(&ranks(&p), &ranks(&q))).filter(|c| c.is_finite())
            })
            .collect();
        mean(&x)
    };
    let mut alike = vec![vec![1.0; factors.len()]; factors.len()];
    for i in 0..factors.len() {
        for j in 0..i {
            alike[i][j] = same(i, j);
            alike[j][i] = alike[i][j];
        }
    }
    notes.push("Markets that no longer trade are missing from most lists, which flatters every factor. Costs are not counted: set the turnover against them.".into());
    let mut out = json!({
        "reading": reading, "factors": rows, "groups": bars, "by_horizon": fades,
        "names": factors.iter().map(|f| &f.1).collect::<Vec<_>>(),
        "correlation": alike,
        "notes": notes,
    });
    data.chart(&mut out, "history", 0, &lines.iter().map(|l| (l.0, l.1.as_slice())).collect::<Vec<_>>());
    Ok(out)
}

#[derive(Deserialize)]
struct Named {
    name: String,
    values: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct Exposure {
    market: Option<Vec<Option<f64>>>,
    factor_returns: Option<Vec<Named>>,
    risk_free: Option<Vec<Option<f64>>>,
    per_year: f64,
}

/// Fama and French (1993): what of a return do the factors given explain, and
/// is anything left over?
pub fn exposure(data: &Data, o: Value) -> Res<Value> {
    let o: Exposure = options(o)?;
    let a = data.need_assets(1)?;
    let n = a[0].closes.len();
    need(n, 25, "a factor regression")?;
    let sent = data.row(n - 1) + 1;
    // Returns given are one for each row sent after the first. Where rows were
    // left out, those in between are put together.
    let over = |v: &[Option<f64>], name: &str| -> Res<Vec<Option<f64>>> {
        if v.len() < sent - 1 {
            return Err(format!("'{name}' has {} returns and the markets have {sent} rows: one is needed for each row after the first", v.len()));
        }
        Ok((1..n)
            .map(|i| v[data.row(i - 1)..data.row(i)].iter().map(|r| r.filter(|r| r.abs() < 10.0).map(|r| 1.0 + r)).product::<Option<f64>>().map(|g| g - 1.0))
            .collect())
    };
    let mut given: Vec<(String, Vec<Option<f64>>)> = vec![];
    if let Some(m) = &o.market {
        let m = data.align(m, "the benchmark")?;
        given.push(("Benchmark".into(), m.windows(2).map(|w| Some(price(w[1])? / price(w[0])? - 1.0)).collect()));
    }
    for f in o.factor_returns.iter().flatten() {
        given.push((f.name.clone(), over(&f.values, &f.name)?));
    }
    if given.is_empty() || given.len() > 10 {
        return Err("choose a benchmark, or give the returns of between 1 and 10 factors".into());
    }
    let free = o.risk_free.as_ref().map(|r| over(r, "the risk-free rate")).transpose()?;
    let rows: Vec<usize> = (0..n - 1).filter(|&t| given.iter().all(|g| g.1[t].is_some()) && free.as_ref().is_none_or(|f| f[t].is_some())).collect();
    let pick = |v: &[Option<f64>]| rows.iter().filter_map(|&t| v[t]).collect::<Vec<_>>();
    let x: Vec<Vec<f64>> = given.iter().map(|g| pick(&g.1)).collect();
    need(rows.len(), 3 * x.len() + 20, "a factor regression")?;
    let free = free.map_or(vec![0.0; rows.len()], |f| pick(&f));
    let design = with_constant(&x);
    let lags = nw_lags(rows.len());
    let (mut out, mut slopes, mut left) = (vec![], vec![], vec![]);
    for a in a {
        let y: Vec<f64> = rows.iter().zip(&free).map(|(&t, f)| a.closes[t + 1] / a.closes[t] - 1.0 - f).collect();
        moves(&y, &format!("the return of '{}'", a.id))?;
        let f = ols(&design, &y)?;
        let v = f.covariance(&design, Errors::NeweyWest(lags));
        let df = (f.n - f.k) as f64;
        let t: Vec<f64> = (0..f.k).map(|i| f.b[i] / v[(i, i)].sqrt()).collect();
        let p = t_beyond(t[0], df);
        if p < 0.05 {
            left.push(a.id.as_str());
        }
        out.push(json!({ "id": a.id, "alpha_a_year": f.b[0] * o.per_year, "alpha_t": t[0], "alpha_p": p, "explained": f.r2, "own_risk_a_year": f.sigma * o.per_year.sqrt() }));
        for (i, (name, _)) in given.iter().enumerate() {
            slopes.push(json!({ "id": a.id, "factor": name, "coef": f.b[i + 1], "se": v[(i + 1, i + 1)].sqrt(), "t": t[i + 1], "p": t_beyond(t[i + 1], df) }));
        }
    }
    Ok(json!({
        "reading": if left.is_empty() { "The factors explain these returns: no market has anything sure left over (alpha).".to_string() }
            else { format!("Something is left that the factors don't explain (alpha) for {}. One market in twenty shows this by luck alone.", left.join(", ")) },
        "n": rows.len(), "markets": out, "exposures": slopes,
        "notes": [format!("Errors allow for returns that remember and change in size (Newey-West, {lags} lags).")],
    }))
}

#[cfg(test)]
mod tests {
    use super::super::data::Asset;
    use super::super::util::check::*;
    use super::*;

    /// Markets whose next return is `pull` times a number seen today, and noise.
    fn world(seed: u64, count: usize, n: usize, pull: f64) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
        let mut r = Rng::new(seed);
        (0..count)
            .map(|_| {
                let f: Vec<f64> = (0..n).map(|_| r.normal()).collect();
                let mut p = 100.0_f64;
                let c = (0..n)
                    .map(|t| {
                        if t > 0 {
                            p *= f64::exp(0.01 * (pull * f[t - 1] + r.normal()));
                        }
                        p
                    })
                    .collect();
                (f, c)
            })
            .unzip()
    }

    fn market(id: &str, r: &[f64]) -> Asset {
        Asset { id: id.into(), closes: [100.0].into_iter().chain(r.iter().scan(100.0, |p, r| { *p *= 1.0 + r; Some(*p) })).collect() }
    }

    #[test]
    fn a_factor_that_works_and_one_that_does_not() {
        // Next return = 0.3·f + noise: a correlation of 0.3/√1.09 = 0.287.
        let (f, c) = world(1, 30, 200, 0.3);
        let ic: Vec<f64> = information(&f, &c, 1).iter().map(|v| v.1).collect();
        assert_eq!(ic.len(), 199);
        near(mean(&ic), 0.287, 0.04);
        assert!(mean_test(&ic, 4).0 > 8.0);
        let (f, c) = world(2, 30, 200, 0.0);
        let ic: Vec<f64> = information(&f, &c, 1).iter().map(|v| v.2).collect();
        assert!(mean_test(&ic, 4).0.abs() < 3.0);
        // A factor that is the return to come is perfect.
        let sure: Vec<Vec<f64>> = c.iter().map(|c| (0..200).map(|t| c.get(t + 1).map_or(0.0, |v| v / c[t])).collect()).collect();
        assert!(information(&sure, &c, 1).iter().all(|v| (v.2 - 1.0).abs() < 1e-9));
    }

    #[test]
    fn the_whole_request() {
        let (f, c) = world(3, 20, 160, 0.4);
        let data = Data { assets: c.iter().enumerate().map(|(i, c)| Asset { id: format!("A{i}"), closes: c.clone() }).collect(), ..Data::default() };
        let given: Vec<Value> = f.iter().enumerate().map(|(i, f)| json!({ "name": "mine", "id": format!("A{i}"), "values": f })).collect();
        let r = request(&data, json!({ "factors": given, "built_in": "momentum", "lookback": 20, "skip": 0, "ahead": 1, "groups": 4 })).unwrap();
        let mine = &r["factors"][0];
        assert!(mine["rank_ic_t"].as_f64().unwrap() > 5.0 && mine["gap_t"].as_f64().unwrap() > 5.0);
        near(mine["in_order"].as_f64().unwrap(), 1.0, 1e-9);
        // Numbers drawn anew each day: three in four of a quarter change.
        near(mine["turnover_top"].as_f64().unwrap(), 0.75, 0.05);
        near(r["correlation"][0][1].as_f64().unwrap(), 0.0, 0.1);
        // The last row has no return after it yet.
        assert!(r["history"]["own"][158].is_number() && r["history"]["own"][159].is_null());
    }

    #[test]
    fn factors_know_only_the_past() {
        let c = summed(&normals(4, 120)).iter().map(|v| (v / 50.0).exp()).collect::<Vec<_>>();
        let mut other = c.clone();
        other[80..].iter_mut().for_each(|v| *v *= 3.0);
        for (name, _) in BUILT_IN {
            let (a, b) = (built_in(name, &c, 20, 0), built_in(name, &other, 20, 0));
            assert!(a[20..80] == b[20..80] && a[80] != b[80], "{name}");
        }
        near(built_in("momentum", &c, 20, 5)[60], (c[55] / c[40]).ln(), 1e-15);
    }

    #[test]
    fn exposures_are_recovered() {
        let e = normals(5, 1_500);
        let (m, s): (Vec<f64>, Vec<f64>) = ((0..500).map(|i| 0.01 * e[i]).collect(), (0..500).map(|i| 0.005 * e[500 + i]).collect());
        let y: Vec<f64> = (0..500).map(|i| 0.001 + 1.2 * m[i] - 0.4 * s[i] + 0.002 * e[1_000 + i]).collect();
        let data = Data { assets: vec![market("A", &y)], ..Data::default() };
        let index = market("M", &m).closes;
        let r = exposure(&data, json!({ "market": index, "factor_returns": [{ "name": "size", "values": s }], "risk_free": null, "per_year": 252.0 })).unwrap();
        near(r["exposures"][0]["coef"].as_f64().unwrap(), 1.2, 0.05);
        near(r["exposures"][1]["coef"].as_f64().unwrap(), -0.4, 0.08);
        near(r["markets"][0]["alpha_a_year"].as_f64().unwrap(), 0.252, 0.08);
        assert!(exposure(&data, json!({ "market": [1.0], "factor_returns": null, "risk_free": null, "per_year": 252.0 })).is_err());
    }

    #[test]
    fn a_missing_date_puts_the_returns_on_both_sides_together() {
        // The market doubles with its factor each day; one close is missing.
        let e = normals(6, 40);
        let f: Vec<f64> = e.iter().map(|v| 0.01 * v).collect();
        let mut c: Vec<Value> = market("A", &f).closes.iter().map(|v| json!(v)).collect();
        c[20] = Value::Null;
        let mut input = json!({ "assets": [{ "id": "A", "closes": c }] });
        let data = Data::take(input.as_object_mut().unwrap()).unwrap();
        let r = exposure(&data, json!({ "market": null, "factor_returns": [{ "name": "f", "values": f }], "risk_free": null, "per_year": 252.0 })).unwrap();
        near(r["exposures"][0]["coef"].as_f64().unwrap(), 1.0, 1e-9);
        assert_eq!(r["n"], 39);
    }
}
