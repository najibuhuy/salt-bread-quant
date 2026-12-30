//! Volatility by strike and by expiry: smiles fitted and checked for free
//! lunches, forward volatility, and what a chain of options says about where
//! the price may end.

use super::super::math::{minimise, root};
use super::form::{bars, choice, figure, form, lines, matrix, money, needed, num, rate, rows, table, tip, when};
use super::options::{black, implied_sd, Side};
use super::tools::norm;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::f64::consts::PI;

// ---- SVI -------------------------------------------------------------------

/// Gatheral's raw SVI (2004): the total variance (σ²T) at log-moneyness
/// k = ln(K/F) is a + b(ρ(k − m) + √((k − m)² + s²)).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Svi {
    pub a: f64,
    pub b: f64,
    pub rho: f64,
    pub m: f64,
    pub s: f64,
}

impl Svi {
    /// The total variance at k and its first two slopes.
    pub fn at(&self, k: f64) -> [f64; 3] {
        let x = k - self.m;
        let r = x.hypot(self.s);
        [self.a + self.b * (self.rho * x + r), self.b * (self.rho + x / r), self.b * self.s * self.s / (r * r * r)]
    }
}

/// Gatheral and Jacquier's g (2014): the chance of ending at k has its sign, so
/// a smile that no butterfly beats has none below 0.
pub fn butterfly([w, d, dd]: [f64; 3], k: f64) -> f64 {
    (1.0 - k * d / (2.0 * w)).powi(2) - d * d / 4.0 * (1.0 / w + 0.25) + dd / 2.0
}

/// How likely each ln(K/F) is, from the smile's total variance there.
fn density(w: [f64; 3], k: f64) -> f64 {
    let d2 = -k / w[0].sqrt() - 0.5 * w[0].sqrt();
    butterfly(w, k) / (2.0 * PI * w[0]).sqrt() * (-0.5 * d2 * d2).exp()
}

/// Fits SVI to (k, total variance) as De Marco and Martini (2009) do: for a
/// given m and s the rest is a least-squares problem with one bend in it, so
/// only those two are searched for.
pub fn fit_svi(points: &[(f64, f64)]) -> Option<Svi> {
    let (lo, hi) = points.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let wide = hi - lo;
    if points.len() < 5 || !(wide > 1e-6) || points.iter().any(|p| !(p.1 > 0.0)) {
        return None;
    }
    let n = points.len() as f64;
    let mean_y = points.iter().map(|p| p.1).sum::<f64>() / n;
    let given = |m: f64, s: f64| -> Option<(Svi, f64)> {
        // Straight least squares on x = k − m and r = √(x² + s²), about their means.
        let (mx, mr) = points.iter().fold((0.0, 0.0), |t, p| (t.0 + (p.0 - m) / n, t.1 + (p.0 - m).hypot(s) / n));
        let [mut xx, mut xr, mut rr, mut xy, mut ry] = [0.0; 5];
        for p in points {
            let (x, r, y) = (p.0 - m - mx, (p.0 - m).hypot(s) - mr, p.1 - mean_y);
            xx += x * x;
            xr += x * r;
            rr += r * r;
            xy += x * y;
            ry += r * y;
        }
        let score = |a: f64, d: f64, c: f64| points.iter().map(|p| (a + d * (p.0 - m) + c * (p.0 - m).hypot(s) - p.1).powi(2)).sum::<f64>();
        let level = |d: f64, c: f64| (mean_y - d * mx - c * mr, d, c);
        let det = xx * rr - xr * xr;
        let (d, c) = ((xy * rr - ry * xr) / det, (ry * xx - xy * xr) / det);
        let mut all = vec![];
        if det > 1e-13 * xx * rr && c >= 0.0 && d.abs() <= c {
            all.push(level(d, c));
        } else {
            // Outside |ρ| ≤ 1: the best is on the edge, one wing flat, or flat all over.
            for z in [1.0, -1.0] {
                let c = (ry + z * xy) / (rr + 2.0 * z * xr + xx);
                if c >= 0.0 {
                    all.push(level(z * c, c));
                }
            }
            all.push(level(0.0, 0.0));
        }
        all.into_iter()
            // Nowhere may the variance be below 0.
            .filter(|(a, d, c)| a + s * (c * c - d * d).max(0.0).sqrt() >= 0.0)
            .map(|(a, d, c)| (Svi { a, b: c, rho: if c > 0.0 { (d / c).clamp(-1.0, 1.0) } else { 0.0 }, m, s }, score(a, d, c)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    };
    let at = |p: &[f64]| {
        let inside = p[0] > lo - 2.0 * wide && p[0] < hi + 2.0 * wide && p[1] > (wide * 1e-3).ln() && p[1] < (wide * 20.0).ln();
        inside.then(|| given(p[0], p[1].exp())).flatten()
    };
    let mut best: Option<(Svi, f64)> = None;
    for i in 0..3 {
        for s in [0.1, 0.5] {
            let start = [lo + wide * (0.2 + 0.3 * i as f64), (wide * s).ln()];
            let (x, _) = minimise(|p| at(p).map_or(f64::INFINITY, |r| r.1), &start, 0.2, 150);
            if let Some(found) = at(&x) {
                if best.is_none_or(|b| found.1 < b.1) {
                    best = Some(found);
                }
            }
        }
    }
    best.map(|b| b.0)
}

// ---- SABR ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Sabr {
    pub alpha: f64,
    pub beta: f64,
    pub rho: f64,
    pub nu: f64,
}

/// The Black volatility of SABR, by Hagan and others' expansion (2002), 2.17a.
pub fn sabr(p: &Sabr, f: f64, k: f64, t: f64) -> f64 {
    let Sabr { alpha, beta, rho, nu } = *p;
    let c = 1.0 - beta;
    let ln = (f / k).ln();
    let mid = (f * k).powf(0.5 * c);
    let z = nu / alpha * mid * ln;
    let bend = if z.abs() < 1e-7 {
        1.0 - 0.5 * rho * z
    } else {
        // Two forms of one logarithm; each keeps its digits on its own side.
        let r = (1.0 - 2.0 * rho * z + z * z).sqrt();
        z / if z > 0.0 { ((r + z - rho) / (1.0 - rho)).ln() } else { -((r - z + rho) / (1.0 + rho)).ln() }
    };
    let slow = c * c / 24.0 * (alpha / mid).powi(2) + rho * beta * nu * alpha / (4.0 * mid) + (2.0 - 3.0 * rho * rho) / 24.0 * nu * nu;
    let l2 = c * c * ln * ln;
    alpha / (mid * (1.0 + l2 / 24.0 + l2 * l2 / 1920.0)) * bend * (1.0 + slow * t)
}

/// Fits all but `beta` to (strike, volatility) by least squares.
pub fn fit_sabr(points: &[(f64, f64)], f: f64, t: f64, beta: f64) -> Option<Sabr> {
    if points.len() < 3 || !(f > 0.0) {
        return None;
    }
    let near = points.iter().min_by(|a, b| (a.0 / f).ln().abs().total_cmp(&(b.0 / f).ln().abs()))?.1;
    let of = |p: &[f64]| Sabr { alpha: p[0].exp(), beta, rho: 0.9999 * p[1].tanh(), nu: p[2].exp() };
    let score = |p: &[f64]| {
        let s = of(p);
        if s.nu > 50.0 || p[1].abs() > 6.0 {
            return f64::INFINITY;
        }
        points.iter().map(|q| (sabr(&s, f, q.0, t) - q.1).powi(2)).sum::<f64>()
    };
    let start = (near * f.powf(1.0 - beta)).ln();
    let tries = [-0.6, 0.0, 0.6].into_iter().flat_map(|r| [0.3_f64, 1.5].map(|n| [start, r, n.ln()]));
    let best = tries.map(|s| minimise(score, &s, 0.2, 400)).min_by(|a, b| a.1.total_cmp(&b.1))?;
    best.1.is_finite().then(|| of(&best.0))
}

// ---- reading a smile -------------------------------------------------------

/// Its level, tilt and bend. `vol` takes ln(K/F). Deltas are of the forward,
/// N(d1), so that rates play no part.
fn statistics(vol: &dyn Fn(f64) -> f64, f: f64, t: f64) -> Value {
    let atm = vol(0.0);
    let h = 1e-3;
    let wing = |side: Side, delta: f64| -> Option<(f64, f64)> {
        let z = side.sign();
        let off = |k: f64| {
            let sd = vol(k) * t.sqrt();
            norm(z * (-k / sd + 0.5 * sd)) - delta
        };
        // Out from the forward in steps until the delta is low enough.
        let step = 0.25 * atm * t.sqrt();
        let far = (1..=80).map(|i| z * i as f64 * step).find(|k| off(*k) < 0.0)?;
        let k = root(off, far - z * step, far)?;
        Some((f * k.exp(), vol(k)))
    };
    let pair = |delta: f64| {
        let (c, p) = (wing(Side::Call, delta), wing(Side::Put, delta));
        let both = c.zip(p);
        json!({
            "call_strike": c.map(|c| c.0), "call_volatility": c.map(|c| c.1),
            "put_strike": p.map(|p| p.0), "put_volatility": p.map(|p| p.1),
            "risk_reversal": both.map(|(c, p)| c.1 - p.1),
            "butterfly": both.map(|(c, p)| 0.5 * (c.1 + p.1) - atm),
        })
    };
    json!({
        "at_the_money": atm,
        "slope": (vol(h) - vol(-h)) / (2.0 * h),
        "curvature": (vol(h) - 2.0 * atm + vol(-h)) / (h * h),
        "delta_25": pair(0.25),
        "delta_10": pair(0.10),
    })
}

/// The lowest g over a wide span of strikes, and where.
fn lowest_butterfly(w: &dyn Fn(f64) -> [f64; 3], reach: f64) -> (f64, f64) {
    let all = (0..=400).map(|i| reach * (i as f64 / 200.0 - 1.0)).map(|k| (butterfly(w(k), k), k));
    all.min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((f64::NAN, 0.0))
}

fn reach(k: impl Iterator<Item = f64>) -> f64 {
    k.fold(0.5_f64, |m, k| m.max(1.5 * k.abs()))
}

// ---- across expiries -------------------------------------------------------

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Point {
    pub years: f64,
    pub volatility: f64,
}

/// The volatility between two dates that two volatilities from today imply.
/// `None` when the later total variance is the smaller: a free lunch.
pub fn forward_volatility(a: Point, b: Point) -> Option<f64> {
    let v = (b.volatility.powi(2) * b.years - a.volatility.powi(2) * a.years) / (b.years - a.years);
    (v >= 0.0).then(|| v.sqrt())
}

/// The volatility to `t`, with the total variance going straight between
/// expiries and the volatility flat outside them.
pub fn constant_maturity(points: &[Point], t: f64) -> Option<f64> {
    let after = points.iter().position(|p| p.years >= t);
    match after {
        Some(0) => Some(points[0].volatility),
        None => points.last().map(|p| p.volatility),
        Some(i) => {
            let (a, b) = (points[i - 1], points[i]);
            let w = |p: Point| p.volatility.powi(2) * p.years;
            let total = w(a) + (w(b) - w(a)) * (t - a.years) / (b.years - a.years);
            Some((total / t).max(0.0).sqrt())
        }
    }
}

/// How far one standard deviation reaches by `t`: as a share, and the range.
fn expected_move(spot: f64, v: f64, t: f64) -> Value {
    let sd = v * t.sqrt();
    json!({"share": sd, "amount": spot * sd, "low": spot * (-sd).exp(), "high": spot * sd.exp()})
}

fn term(points: &[Point], spot: f64, target: f64) -> Value {
    let steps: Vec<Value> = points
        .windows(2)
        .map(|w| {
            let v = forward_volatility(w[0], w[1]);
            json!({"from_years": w[0].years, "to_years": w[1].years, "forward_volatility": v, "calendar_arbitrage": v.is_none()})
        })
        .collect();
    let at = constant_maturity(points, target);
    json!({
        "expiries": points.iter().map(|p| json!({
            "years": p.years, "volatility": p.volatility, "expected_move": p.volatility * p.years.sqrt(),
            "low": spot * (-p.volatility * p.years.sqrt()).exp(), "high": spot * (p.volatility * p.years.sqrt()).exp(),
        })).collect::<Vec<_>>(),
        "forward": steps,
        "constant_maturity": {
            "years": target, "volatility": at, "expected_move": at.map(|v| expected_move(spot, v, target)),
        },
    })
}

/// Sorted by time, one a date.
fn in_order(mut points: Vec<Point>) -> Result<Vec<Point>, String> {
    points.sort_by(|a, b| a.years.total_cmp(&b.years));
    if points.windows(2).any(|w| w[1].years - w[0].years < 1e-6) {
        return Err("two rows have the same expiry".into());
    }
    if points.is_empty() {
        return Err("give at least one expiry".into());
    }
    Ok(points)
}

// ---- requests --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Shape {
    Svi,
    Sabr,
}

#[derive(Debug, Deserialize)]
struct Quote {
    #[serde(default)]
    years: f64,
    strike: f64,
    volatility: f64,
}

#[derive(Debug, Deserialize)]
struct SmileIn {
    quotes: Vec<Quote>,
    forward: f64,
    years: f64,
    shape: Shape,
    beta: f64,
}

pub fn smile(input: Value) -> Result<Value, String> {
    let i: SmileIn = super::read(input)?;
    let (f, t) = (i.forward, i.years);
    let k: Vec<f64> = i.quotes.iter().map(|q| (q.strike / f).ln()).collect();
    let few = "the smile could not be fitted: give at least 5 different strikes with a volatility above 0";
    let (shape, w): (Value, Box<dyn Fn(f64) -> [f64; 3]>) = match i.shape {
        Shape::Svi => {
            let points: Vec<(f64, f64)> = k.iter().zip(&i.quotes).map(|(k, q)| (*k, q.volatility.powi(2) * t)).collect();
            let s = fit_svi(&points).ok_or(few)?;
            (json!(s), Box::new(move |k| s.at(k)))
        }
        Shape::Sabr => {
            let points: Vec<(f64, f64)> = i.quotes.iter().map(|q| (q.strike, q.volatility)).collect();
            let s = fit_sabr(&points, f, t, i.beta).ok_or("the smile could not be fitted: give at least 3 strikes")?;
            let w = move |k: f64| sabr(&s, f, f * k.exp(), t).powi(2) * t;
            let h = 1e-3;
            (json!(s), Box::new(move |k| [w(k), (w(k + h) - w(k - h)) / (2.0 * h), (w(k + h) - 2.0 * w(k) + w(k - h)) / (h * h)]))
        }
    };
    let vol = |k: f64| (w(k)[0] / t).sqrt();
    let rows: Vec<Value> = k
        .iter()
        .zip(&i.quotes)
        .map(|(k, q)| json!({"strike": q.strike, "market": q.volatility, "fitted": vol(*k), "error": vol(*k) - q.volatility}))
        .collect();
    let off = k.iter().zip(&i.quotes).map(|(k, q)| (vol(*k) - q.volatility).powi(2)).sum::<f64>();
    let wide = reach(k.iter().copied());
    let (lowest, at) = lowest_butterfly(&*w, wide);
    let curve: Vec<Value> = (0..=80)
        .map(|j| wide * (j as f64 / 40.0 - 1.0))
        .map(|k| json!({"strike": f * k.exp(), "volatility": vol(k), "density": density(w(k), k) / (f * k.exp())}))
        .collect();
    Ok(json!({
        "shape": i.shape,
        "parameters": shape,
        "root_mean_square_error": (off / k.len() as f64).sqrt(),
        "fit": rows,
        "statistics": statistics(&vol, f, t),
        "butterfly_arbitrage": !(lowest >= -1e-9),
        "lowest_g": lowest,
        "lowest_g_at_strike": f * at.exp(),
        "curve": curve,
    }))
}

#[derive(Debug, Deserialize)]
struct SurfaceIn {
    quotes: Vec<Quote>,
    spot: f64,
    rate: f64,
    dividend_yield: f64,
    target_years: f64,
}

pub fn surface(input: Value) -> Result<Value, String> {
    let i: SurfaceIn = super::read(input)?;
    let mut dates: Vec<f64> = i.quotes.iter().map(|q| q.years).collect();
    dates.sort_by(f64::total_cmp);
    dates.dedup();
    if dates.is_empty() || dates.len() > 20 {
        return Err("give quotes for 1 to 20 expiries".into());
    }
    let mut all: Vec<(f64, f64, Svi)> = vec![];
    let mut wide = 0.5_f64;
    for t in dates {
        let f = i.spot * ((i.rate - i.dividend_yield) * t).exp();
        let points: Vec<(f64, f64)> =
            i.quotes.iter().filter(|q| q.years == t).map(|q| ((q.strike / f).ln(), q.volatility.powi(2) * t)).collect();
        wide = wide.max(reach(points.iter().map(|p| p.0)));
        let s = fit_svi(&points)
            .ok_or_else(|| format!("the expiry in {t} years needs at least 5 different strikes with a volatility above 0"))?;
        all.push((t, f, s));
    }
    let slices: Vec<Value> = all
        .iter()
        .map(|(t, f, s)| {
            let vol = |k: f64| (s.at(k)[0] / t).sqrt();
            let mine: Vec<f64> =
                i.quotes.iter().filter(|q| q.years == *t).map(|q| (vol((q.strike / f).ln()) - q.volatility).powi(2)).collect();
            let (lowest, at) = lowest_butterfly(&|k| s.at(k), wide);
            let read = statistics(&vol, *f, *t);
            json!({
                "years": t,
                "forward": f,
                "at_the_money": read["at_the_money"],
                "slope": read["slope"],
                "risk_reversal_25": read["delta_25"]["risk_reversal"],
                "butterfly_25": read["delta_25"]["butterfly"],
                "butterfly_arbitrage": !(lowest >= -1e-9),
                "lowest_g": lowest,
                "lowest_g_at_strike": f * at.exp(),
                "root_mean_square_error": (mine.iter().sum::<f64>() / mine.len() as f64).sqrt(),
                "a": s.a, "b": s.b, "rho": s.rho, "m": s.m, "s": s.s,
            })
        })
        .collect();
    // The total variance at one moneyness may never shrink with time.
    let crossings: Vec<Value> = all
        .windows(2)
        .filter_map(|w| {
            let gap = |k: f64| w[1].2.at(k)[0] - w[0].2.at(k)[0];
            let (least, k) = (0..=400)
                .map(|j| wide * (j as f64 / 200.0 - 1.0))
                .map(|k| (gap(k), k))
                .min_by(|a, b| a.0.total_cmp(&b.0))?;
            Some(json!({
                "from_years": w[0].0, "to_years": w[1].0, "calendar_arbitrage": !(least >= -1e-9),
                "least_gain_in_variance": least, "at_log_moneyness": k,
            }))
        })
        .collect();
    let atm: Vec<Point> = all.iter().map(|(t, _, s)| Point { years: *t, volatility: (s.at(0.0)[0] / t).sqrt() }).collect();
    // The surface itself: strikes as a share of the forward, over what was quoted.
    let shares: Vec<f64> = (0..=12).map(|j| (wide / 1.5 * (j as f64 / 6.0 - 1.0)).exp()).collect();
    let grid: Vec<Vec<f64>> =
        all.iter().map(|(t, _, s)| shares.iter().map(|k| (s.at(k.ln())[0] / t).sqrt()).collect()).collect();
    Ok(json!({
        "slices": slices,
        "calendar": crossings,
        "grid": {"years": atm.iter().map(|p| p.years).collect::<Vec<_>>(), "strike_to_forward": shares, "volatility": grid},
        "term": term(&atm, i.spot, i.target_years),
    }))
}

#[derive(Debug, Deserialize)]
struct TermIn {
    expiries: Vec<Point>,
    spot: f64,
    target_years: f64,
}

pub fn vol_term(input: Value) -> Result<Value, String> {
    let i: TermIn = super::read(input)?;
    Ok(term(&in_order(i.expiries)?, i.spot, i.target_years))
}

#[derive(Debug, Clone, Deserialize)]
struct Row {
    strike: f64,
    call_price: Option<f64>,
    put_price: Option<f64>,
    call_open_interest: f64,
    put_open_interest: f64,
    call_volume: f64,
    put_volume: f64,
}

#[derive(Debug, Deserialize)]
struct ChainIn {
    rows: Vec<Row>,
    spot: f64,
    years: f64,
    rate: f64,
    dividend_yield: f64,
}

/// What holders would be paid if the price ended at `s`.
fn paid(rows: &[Row], s: f64) -> f64 {
    let one = |r: &Row| {
        r.call_open_interest * Side::Call.payoff(s, r.strike) + r.put_open_interest * Side::Put.payoff(s, r.strike)
    };
    rows.iter().map(one).sum()
}

/// The chances behind a row of calls (Breeden and Litzenberger, 1978): how much
/// a call loses from one strike to the next is the chance of ending above. Each
/// strike gets the change in that chance across it.
fn distribution(calls: &[(f64, f64)]) -> Value {
    let above: Vec<f64> = calls.windows(2).map(|w| (w[0].1 - w[1].1) / (w[1].0 - w[0].0)).collect();
    let mass: Vec<(f64, f64)> = above.windows(2).enumerate().map(|(i, w)| (calls[i + 1].0, w[0] - w[1])).collect();
    let (first, last) = (above[0], above[above.len() - 1]);
    let bad: Vec<f64> = mass.iter().filter(|m| m.1 < -1e-9).map(|m| m.0).collect();
    // The tails are put at the outermost strikes; what lies beyond isn't quoted.
    let mut all = vec![(calls[0].0, 1.0 - first)];
    all.extend(&mass);
    all.push((calls[calls.len() - 1].0, last));
    let mean: f64 = all.iter().map(|m| m.0 * m.1).sum();
    let spread = all.iter().map(|m| (m.0 - mean).powi(2) * m.1).sum::<f64>().max(0.0).sqrt();
    let skew = all.iter().map(|m| (m.0 - mean).powi(3) * m.1).sum::<f64>() / spread.powi(3);
    let mut below = 0.0;
    let rows: Vec<Value> = all
        .iter()
        .map(|m| {
            below += m.1;
            json!({"strike": m.0, "chance": m.1, "chance_up_to": below})
        })
        .collect();
    json!({
        "chances": rows, "mean": mean, "standard_deviation": spread, "skew": skew,
        "arbitrage": !bad.is_empty() || first > 1.0 + 1e-9 || last < -1e-9, "arbitrage_at_strikes": bad.iter().map(|k| json!({"strike": k})).collect::<Vec<_>>(),
    })
}

pub fn chain(input: Value) -> Result<Value, String> {
    let i: ChainIn = super::read(input)?;
    let mut rows = i.rows;
    rows.sort_by(|a, b| a.strike.total_cmp(&b.strike));
    if rows.is_empty() {
        return Err("give at least one strike".into());
    }
    if rows.windows(2).any(|w| w[0].strike == w[1].strike) {
        return Err("a strike appears twice".into());
    }
    let (df, f) = ((-i.rate * i.years).exp(), i.spot * ((i.rate - i.dividend_yield) * i.years).exp());
    let vol = |side: Side, k: f64, price: Option<f64>| {
        let sd = implied_sd(side, f * df, k * df, price?).ok()?;
        (i.years > 0.0).then(|| sd / i.years.sqrt())
    };
    let ratio = |a: f64, b: f64| (b > 0.0).then(|| a / b);
    let sum = |g: fn(&Row) -> f64| rows.iter().map(g).sum::<f64>();
    let (calls, puts) = (sum(|r| r.call_open_interest), sum(|r| r.put_open_interest));
    let pain = (calls + puts > 0.0)
        .then(|| rows.iter().map(|r| (paid(&rows, r.strike), r.strike)).min_by(|a, b| a.0.total_cmp(&b.0)))
        .flatten();
    let lines: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "strike": r.strike,
                "call_implied_volatility": vol(Side::Call, r.strike, r.call_price),
                "put_implied_volatility": vol(Side::Put, r.strike, r.put_price),
                "paid_to_holders_here": paid(&rows, r.strike),
            })
        })
        .collect();
    // Each strike's call at expiry's money, from whichever side is out of the money.
    let undiscounted: Vec<(f64, f64)> = rows
        .iter()
        .filter_map(|r| {
            let from_put = r.put_price.map(|p| p / df + f - r.strike);
            let call = r.call_price.map(|c| c / df);
            let c = if r.strike < f { from_put.or(call) } else { call.or(from_put) };
            c.map(|c| (r.strike, c))
        })
        .collect();
    let straddle = rows
        .iter()
        .filter_map(|r| Some((r.strike, r.call_price? + r.put_price?)))
        .min_by(|a, b| (a.0 - f).abs().total_cmp(&(b.0 - f).abs()));
    let moved = straddle.map(|(k, price)| {
        // A straddle at the forward is worth the average move, 0.8 of the
        // standard deviation (√(2/π)).
        json!({
            "strike": k, "straddle_price": price, "low": i.spot - price, "high": i.spot + price,
            "share_of_spot": price / i.spot, "one_standard_deviation": price / df * (PI / 2.0).sqrt(),
        })
    });
    Ok(json!({
        "forward": f,
        "max_pain": pain.map(|p| json!({"strike": p.1, "paid_to_holders": p.0})),
        "put_call_ratio": {
            "open_interest": ratio(puts, calls),
            "volume": ratio(sum(|r| r.put_volume), sum(|r| r.call_volume)),
        },
        "expected_move": moved,
        "distribution": if undiscounted.len() >= 3 { distribution(&undiscounted) } else { Value::Null },
        "strikes": lines,
    }))
}

pub fn forms() -> Vec<Value> {
    let strike = || needed(money("strike", "Strike", Value::Null, 1e-6, 1e9));
    let volatility = || needed(rate("volatility", "Implied volatility", Value::Null, 1e-4, 10.0));
    let years = |label: &str| needed(num("years", label, Value::Null, 1e-4, 100.0));
    let spot = || money("spot", "Price now", 100.0, 1e-6, 1e9);
    let target = || num("target_years", "Read the volatility at, years", 0.25, 1e-3, 100.0);
    let yearly = |key: &str, label: &str, default: f64| tip(rate(key, label, default, -0.5, 1.0), "A year, compounded continuously.");
    let quote = |k: f64, v: f64| json!({"strike": k, "volatility": v});
    let points = [(80.0, 0.29), (90.0, 0.245), (95.0, 0.225), (100.0, 0.21), (105.0, 0.2), (110.0, 0.195), (120.0, 0.197)];
    let slice = |t: f64, up: f64| points.map(|(k, v)| json!({"years": t, "strike": k, "volatility": v + up}));
    // Priced at a volatility of 0.2 for a quarter, to the cent.
    let cents = |side: Side, k: f64| (black(side, 100.0, k, 0.1) * 100.0).round() / 100.0;
    let open = [(85.0, 200, 1_500), (90.0, 600, 2_100), (95.0, 900, 1_700), (100.0, 2_400, 2_000), (105.0, 2_800, 800), (110.0, 1_900, 300), (115.0, 900, 100)];
    let chain = open.map(|(k, calls, puts)| json!({
        "strike": k, "call_price": cents(Side::Call, k), "put_price": cents(Side::Put, k),
        "call_open_interest": calls, "put_open_interest": puts, "call_volume": calls / 5, "put_volume": puts / 4,
    }));
    let count = |key: &str, label: &str| num(key, label, 0.0, 0.0, 1e12);
    let free = "True means that a set of options costs less than it is sure to pay: the quotes or the fit can't be right there.";
    let wing = |key: &str, share: &str| {
        let about = format!("At the strikes whose options have a delta of {share}: the call's volatility less the put's. Below 0 the market pays up for falls.");
        let bend = "How much the volatility of both sides, on average, is above the one at the money.";
        vec![
            tip(figure(&format!("statistics.{key}.risk_reversal"), &format!("Tilt between the {share} delta sides"), "rate"), &about),
            tip(figure(&format!("statistics.{key}.butterfly"), &format!("Bend at the {share} delta sides"), "rate"), bend),
            figure(&format!("statistics.{key}.call_strike"), &format!("{share} delta call strike"), "money"),
            figure(&format!("statistics.{key}.call_volatility"), &format!("{share} delta call volatility"), "rate"),
            figure(&format!("statistics.{key}.put_strike"), &format!("{share} delta put strike"), "money"),
            figure(&format!("statistics.{key}.put_volatility"), &format!("{share} delta put volatility"), "rate"),
        ]
    };
    let smile_outputs = [
        vec![
            tip(figure("statistics.at_the_money", "Volatility at the money", "rate"), "For a strike at the forward price."),
            lines("curve", "Volatility by strike", ("strike", "money"), &[("volatility", "Fitted volatility", "rate")]),
            tip(lines("curve", "How likely each price is at expiry", ("strike", "money"), &[("density", "Likelihood", "number")]), "What the smile says; the area under it is 1."),
            tip(figure("butterfly_arbitrage", "Free money in a butterfly", "boolean"), free),
        ],
        wing("delta_25", "0.25"),
        wing("delta_10", "0.10"),
        vec![
            tip(figure("statistics.slope", "Slope at the money", "number"), "Change in volatility per 1.00 of the logarithm of the strike."),
            figure("statistics.curvature", "Curvature at the money", "number"),
            figure("root_mean_square_error", "Typical error of the fit", "rate"),
            rows("fit", "Fit at each strike", &[
                ("strike", "Strike", "money"), ("market", "Market", "rate"), ("fitted", "Fitted", "rate"), ("error", "Error", "rate"),
            ]),
            tip(figure("lowest_g", "Lowest butterfly value", "number"), "Below 0 somewhere means free money there (Gatheral and Jacquier's g)."),
            figure("lowest_g_at_strike", "Found at strike", "money"),
        ],
        [("a", "a: level"), ("b", "b: steepness of the wings"), ("rho", "rho: tilt"), ("m", "m: sideways shift"), ("s", "s: roundness"), ("alpha", "alpha: level"), ("beta", "beta"), ("nu", "nu: volatility of the volatility")]
            .iter().map(|(key, label)| figure(&format!("parameters.{key}"), label, "number")).collect(),
    ].concat();
    let term_outputs = |from: &str| {
        vec![
            figure(&format!("{from}constant_maturity.volatility"), "Volatility at the horizon asked for", "rate"),
            figure(&format!("{from}constant_maturity.years"), "That horizon, years", "number"),
            tip(figure(&format!("{from}constant_maturity.expected_move.share"), "Expected move by then", "rate"), "One standard deviation: about two times in three the price ends within it."),
            figure(&format!("{from}constant_maturity.expected_move.amount"), "Expected move in money", "money"),
            figure(&format!("{from}constant_maturity.expected_move.low"), "Down to", "money"),
            figure(&format!("{from}constant_maturity.expected_move.high"), "Up to", "money"),
            lines(&format!("{from}expiries"), "Volatility by expiry", ("years", "number"), &[("volatility", "Volatility", "rate")]),
            rows(&format!("{from}expiries"), "Expected move by expiry", &[
                ("years", "Years", "number"), ("volatility", "Volatility", "rate"), ("expected_move", "Expected move", "rate"),
                ("low", "Down to", "money"), ("high", "Up to", "money"),
            ]),
            tip(rows(&format!("{from}forward"), "Volatility between expiries", &[
                ("from_years", "From, years", "number"), ("to_years", "To, years", "number"),
                ("forward_volatility", "Volatility in between", "rate"), ("calendar_arbitrage", "Free money", "boolean"),
            ]), "What the market prices in for the time between two expiries."),
        ]
    };
    let surface_outputs = [
        vec![
            matrix("grid.volatility", "Volatility by expiry in years (down) and strike as a share of the forward (across)", "grid.years", "grid.strike_to_forward", "rate"),
            rows("slices", "Each expiry", &[
                ("years", "Years", "number"), ("forward", "Forward price", "money"), ("at_the_money", "At the money", "rate"), ("slope", "Slope", "number"),
                ("risk_reversal_25", "Tilt (0.25 delta)", "rate"), ("butterfly_25", "Bend (0.25 delta)", "rate"), ("butterfly_arbitrage", "Free butterfly", "boolean"),
                ("lowest_g", "Lowest butterfly value", "number"), ("lowest_g_at_strike", "At strike", "money"), ("root_mean_square_error", "Typical error", "rate"),
                ("a", "a", "number"), ("b", "b", "number"), ("rho", "rho", "number"), ("m", "m", "number"), ("s", "s", "number"),
            ]),
            tip(rows("calendar", "Between one expiry and the next", &[
                ("from_years", "From, years", "number"), ("to_years", "To, years", "number"), ("calendar_arbitrage", "Free calendar spread", "boolean"),
                ("least_gain_in_variance", "Smallest gain in variance", "number"), ("at_log_moneyness", "At log of strike over forward", "number"),
            ]), "The variance up to a later date can't be less than up to an earlier one."),
        ],
        term_outputs("term."),
    ].concat();
    let chain_outputs = vec![
        tip(figure("max_pain.strike", "Max pain", "money"), "The strike at which all open options together would pay their holders the least."),
        figure("max_pain.paid_to_holders", "Paid to holders there", "money"),
        tip(figure("put_call_ratio.open_interest", "Puts per call, open", "number"), "Open puts divided by open calls."),
        tip(figure("put_call_ratio.volume", "Puts per call, traded", "number"), "Puts traded divided by calls traded."),
        tip(figure("expected_move.share_of_spot", "Expected move", "rate"), "What a call and a put at the money cost together: about the average move the market expects."),
        figure("expected_move.low", "Down to", "money"),
        figure("expected_move.high", "Up to", "money"),
        figure("expected_move.straddle_price", "Price of that call and put", "money"),
        figure("expected_move.strike", "At strike", "money"),
        tip(figure("expected_move.one_standard_deviation", "One standard deviation", "money"), "About two times in three the price ends within it."),
        tip(bars("distribution.chances", "Chance of ending near each strike", "strike", "chance", "rate"), "The outermost strikes stand for everything beyond them."),
        rows("distribution.chances", "Chances in figures", &[("strike", "Strike", "money"), ("chance", "Chance near it", "rate"), ("chance_up_to", "Chance up to it", "rate")]),
        figure("distribution.mean", "Average price at expiry", "money"),
        figure("distribution.standard_deviation", "Its spread (standard deviation)", "money"),
        tip(figure("distribution.skew", "Its skew", "number"), "Below 0: large falls are likelier than large rises."),
        tip(figure("distribution.arbitrage", "Free money in the prices", "boolean"), free),
        rows("distribution.arbitrage_at_strikes", "Where a butterfly is free", &[("strike", "Strike", "money")]),
        lines("strikes", "Implied volatility by strike", ("strike", "money"), &[
            ("call_implied_volatility", "Calls", "rate"), ("put_implied_volatility", "Puts", "rate"),
        ]),
        rows("strikes", "Each strike", &[
            ("strike", "Strike", "money"), ("call_implied_volatility", "Call volatility", "rate"), ("put_implied_volatility", "Put volatility", "rate"),
            ("paid_to_holders_here", "Paid to holders if it ends here", "money"),
        ]),
        figure("forward", "Forward price", "money"),
    ];
    vec![
        form("smile", "Volatility", "Volatility smile",
            "Draws one smooth curve through the volatilities of one expiry, measures how lopsided it is and checks that it leaves no free money.",
            vec![
                table("quotes", "Volatility by strike", json!(points.map(|(k, v)| quote(k, v))), 200, vec![strike(), volatility()]),
                money("forward", "Forward price", 100.0, 1e-6, 1e9),
                num("years", "Years to expiry", 0.25, 1e-4, 100.0),
                choice("shape", "Curve", "svi", &[("svi", "SVI"), ("sabr", "SABR")]),
                when(tip(num("beta", "SABR beta", 0.5, 0.0, 1.0), "0: moves are absolute amounts. 1: moves are shares of the price."), "shape", &["sabr"]),
            ], smile_outputs),
        form("surface", "Volatility", "Volatility surface",
            "Fits a smile to every expiry and checks that neither butterflies nor calendar spreads are free money.",
            vec![
                table("quotes", "Volatility by expiry and strike", json!([slice(0.25, 0.0), slice(0.5, 0.005), slice(1.0, 0.01)].concat()), 400,
                    vec![years("Years to expiry"), strike(), volatility()]),
                spot(),
                yearly("rate", "Interest rate", 0.03),
                yearly("dividend_yield", "Dividend yield", 0.0),
                target(),
            ], surface_outputs),
        form("vol_term", "Volatility", "Volatility over time",
            "From the volatility of several expiries: what is priced in between them, at a fixed horizon, and how far the price is expected to move.",
            vec![
                table("expiries", "At-the-money volatility by expiry",
                    json!([{"years": 0.08, "volatility": 0.24}, {"years": 0.25, "volatility": 0.22}, {"years": 0.5, "volatility": 0.215}, {"years": 1.0, "volatility": 0.21}]),
                    100, vec![years("Years to expiry"), volatility()]),
                spot(),
                target(),
            ], term_outputs("")),
        form("chain", "Volatility", "Option chain",
            "Reads one expiry's option chain: max pain, puts against calls, the move that is priced in and the chance of ending near each strike.",
            vec![
                table("rows", "Strikes", json!(chain), 500, vec![
                    strike(),
                    money("call_price", "Call price", Value::Null, 0.0, 1e9),
                    money("put_price", "Put price", Value::Null, 0.0, 1e9),
                    count("call_open_interest", "Calls open"),
                    count("put_open_interest", "Puts open"),
                    count("call_volume", "Calls traded"),
                    count("put_volume", "Puts traded"),
                ]),
                spot(),
                num("years", "Years to expiry", 0.25, 0.0, 100.0),
                yearly("rate", "Interest rate", 0.0),
                yearly("dividend_yield", "Dividend yield", 0.0),
            ], chain_outputs),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::tools::{gauss, near};
    use super::*;

    const REAL: Svi = Svi { a: 0.01, b: 0.12, rho: -0.4, m: 0.02, s: 0.15 };

    #[test]
    fn svi_is_found_again() {
        for real in [REAL, Svi { a: -0.002, b: 0.08, rho: 0.3, m: -0.1, s: 0.2 }] {
            let points: Vec<(f64, f64)> = (0..15).map(|i| -0.5 + 0.07 * i as f64).map(|k| (k, real.at(k)[0])).collect();
            let got = fit_svi(&points).unwrap();
            for k in [-0.7, -0.2, 0.0, 0.35, 0.6] {
                near(got.at(k)[0], real.at(k)[0], 1e-7);
            }
            near(got.rho, real.rho, 1e-3);
        }
        let [w, d, dd] = REAL.at(0.1);
        let h = 1e-4;
        near(d, (REAL.at(0.1 + h)[0] - REAL.at(0.1 - h)[0]) / (2.0 * h), 1e-7);
        near(dd, (REAL.at(0.1 + h)[0] - 2.0 * w + REAL.at(0.1 - h)[0]) / (h * h), 1e-5);
        assert!(fit_svi(&[(0.0, 0.04); 9]).is_none() && fit_svi(&[]).is_none());
        // One level for all strikes, and a straight line, still get a curve.
        for tilt in [0.0, 0.05, -0.2] {
            let line: Vec<(f64, f64)> = (0..9).map(|i| -0.2 + 0.05 * i as f64).map(|k| (k, 0.1 + tilt * k)).collect();
            let got = fit_svi(&line).unwrap();
            line.iter().for_each(|p| near(got.at(p.0)[0], p.1, 1e-3));
        }
    }

    #[test]
    fn a_smile_known_to_break() {
        // Axel Vogt's example, in Gatheral and Jacquier (2014), section 3.1.
        let vogt = Svi { a: -0.0410, b: 0.1331, rho: 0.3060, m: 0.3586, s: 0.4153 };
        let (lowest, at) = lowest_butterfly(&|k| vogt.at(k), 1.5);
        assert!(lowest < 0.0 && at > 0.5, "{lowest} at {at}");
        assert!(lowest_butterfly(&|k| REAL.at(k), 1.5).0 > 0.0);
        // One level for all strikes bends nowhere.
        near(butterfly([0.04, 0.0, 0.0], 0.3), 1.0, 1e-15);
    }

    #[test]
    fn a_smile_is_a_distribution() {
        // The chances add up to 1, the average is the forward, and a call priced
        // from them is Black's at the smile's volatility.
        let sum = |g: &dyn Fn(f64) -> f64| (0..240).map(|i| -12.0 + 0.1 * i as f64).map(|a| gauss(|k| density(REAL.at(k), k) * g(k), a, a + 0.1)).sum::<f64>();
        near(sum(&|_| 1.0), 1.0, 1e-6);
        near(sum(&f64::exp), 1.0, 1e-6);
        let k0 = 0.2_f64;
        near(sum(&|k| (k.exp() - k0.exp()).max(0.0)), black(Side::Call, 1.0, k0.exp(), REAL.at(k0)[0].sqrt()), 1e-6);
    }

    #[test]
    fn sabr_limits() {
        // No volatility of volatility and a beta of 1: one level.
        let flat = Sabr { alpha: 0.25, beta: 1.0, rho: 0.3, nu: 1e-12 };
        [50.0, 100.0, 170.0].iter().for_each(|k| near(sabr(&flat, 100.0, *k, 2.0), 0.25, 1e-10));
        let p = Sabr { alpha: 0.05, beta: 0.5, rho: -0.4, nu: 0.6 };
        // Hagan's own form at the money, 2.18.
        let (f, t) = (0.04_f64, 1.5);
        let m = f.powf(0.5);
        let at = 0.05 / m * (1.0 + (0.25 / 24.0 * (0.05 / m).powi(2) + 0.25 * -0.4 * 0.5 * 0.6 * 0.05 / m + (2.0 - 0.48) / 24.0 * 0.36) * t);
        for k in [f, f * (1.0 + 1e-9), f * (1.0 - 1e-9)] {
            near(sabr(&p, f, k, t), at, 1e-8);
        }
        // Both ways to write the logarithm meet.
        near(sabr(&p, f, f * 1.000001, t), sabr(&p, f, f / 1.000001, t), 1e-5);
        // Without correlation and with a beta of 1 the smile is even.
        let even = Sabr { alpha: 0.2, beta: 1.0, rho: 0.0, nu: 0.8 };
        near(sabr(&even, 100.0, 125.0, 1.0), sabr(&even, 100.0, 80.0, 1.0), 1e-14);
    }

    #[test]
    fn sabr_is_found_again() {
        let real = Sabr { alpha: 0.05, beta: 0.5, rho: -0.4, nu: 0.6 };
        let points: Vec<(f64, f64)> = (0..9).map(|i| 0.02 + 0.005 * i as f64).map(|k| (k, sabr(&real, 0.04, k, 1.5))).collect();
        let got = fit_sabr(&points, 0.04, 1.5, 0.5).unwrap();
        near(got.alpha, real.alpha, 1e-6);
        near(got.rho, real.rho, 1e-4);
        near(got.nu, real.nu, 1e-4);
    }

    #[test]
    fn smile_statistics() {
        let flat = statistics(&|_| 0.2, 100.0, 0.25);
        near(flat["at_the_money"].as_f64().unwrap(), 0.2, 1e-15);
        near(flat["delta_25"]["risk_reversal"].as_f64().unwrap(), 0.0, 1e-15);
        // The strike of a delta, by hand: k = −sd·N⁻¹(0.25) + sd²/2.
        let k = 0.1 * 0.674_489_750_196_081_7 + 0.005;
        near(flat["delta_25"]["call_strike"].as_f64().unwrap(), 100.0 * f64::exp(k), 1e-9);
        near(flat["delta_25"]["put_strike"].as_f64().unwrap(), 100.0 * f64::exp(0.01 - k), 1e-9);
        let tilted = statistics(&|k| 0.2 - 0.3 * k + 0.5 * k * k, 100.0, 0.25);
        assert!(tilted["delta_25"]["risk_reversal"].as_f64().unwrap() < -0.03);
        assert!(tilted["delta_25"]["butterfly"].as_f64().unwrap() > 0.0);
        near(tilted["slope"].as_f64().unwrap(), -0.3, 1e-10);
        near(tilted["curvature"].as_f64().unwrap(), 1.0, 1e-6);
    }

    #[test]
    fn volatility_over_time() {
        let p = |years, volatility| Point { years, volatility };
        // σ² adds up over time: 0.2² for a year, then 0.3² for one more.
        near(forward_volatility(p(1.0, 0.2), p(2.0, 0.065_f64.sqrt())).unwrap(), 0.3, 1e-14);
        assert!(forward_volatility(p(1.0, 0.4), p(1.1, 0.3)).is_none());
        let all = [p(1.0, 0.2), p(2.0, 0.065_f64.sqrt())];
        near(constant_maturity(&all, 1.5).unwrap(), ((0.04 + 0.045) / 1.5_f64).sqrt(), 1e-14);
        assert_eq!((constant_maturity(&all, 0.5), constant_maturity(&all, 9.0)), (Some(0.2), Some(0.065_f64.sqrt())));
        assert!(in_order(vec![p(1.0, 0.2), p(1.0, 0.3)]).is_err() && in_order(vec![]).is_err());
    }

    #[test]
    fn a_chain_gives_its_distribution_back() {
        // Fine strikes priced with one volatility must return the lognormal.
        let (sd, f) = (0.1, 100.0);
        let calls: Vec<(f64, f64)> = (60..=150).map(|k| k as f64).map(|k| (k, black(Side::Call, f, k, sd))).collect();
        let d = distribution(&calls);
        near(d["mean"].as_f64().unwrap(), 100.0, 0.01);
        near(d["standard_deviation"].as_f64().unwrap(), 100.0 * (sd * sd).exp_m1().sqrt(), 0.05);
        assert_eq!(d["arbitrage"], false);
        let sum: f64 = d["chances"].as_array().unwrap().iter().map(|r| r["chance"].as_f64().unwrap()).sum();
        near(sum, 1.0, 1e-12);
        let up_to = d["chances"].as_array().unwrap().iter().find(|r| r["strike"] == 105.0).unwrap()["chance_up_to"].as_f64().unwrap();
        near(up_to, norm((105.5_f64 / 100.0).ln() / sd + 0.5 * sd), 1e-3);
        // A call dearer than the mean of its neighbours is a free butterfly.
        let d = distribution(&[(90.0, 12.0), (100.0, 9.0), (110.0, 3.0)]);
        assert_eq!(d["arbitrage_at_strikes"], json!([{"strike": 100.0}]));
    }

    #[test]
    fn max_pain_by_hand() {
        let row = |strike, c, p| Row {
            strike, call_price: None, put_price: None, call_open_interest: c, put_open_interest: p, call_volume: 0.0, put_volume: 0.0,
        };
        let rows = [row(90.0, 10.0, 0.0), row(100.0, 5.0, 5.0), row(110.0, 0.0, 20.0)];
        // At 90: puts 5·10 + 20·20 = 450. At 100: 10·10 + 20·10 = 300. At 110: 10·20 + 5·10 = 250.
        assert_eq!([90.0, 100.0, 110.0].map(|s| paid(&rows, s)), [450.0, 300.0, 250.0]);
    }
}
