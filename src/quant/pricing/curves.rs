//! Yield curves: built from what is quoted, read between the quotes, fitted.
//! Rates inside are zero rates, compounded continuously.

use super::super::math::{least_squares, minimise, root, Mat};
use super::form::{choice, figure, form, frequency, lines, money, needed, num, nums, rate, rows, table, tip};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How to go from one known point to the next.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Between {
    /// The zero rate goes straight.
    Linear,
    /// The logarithm of the discount factor does: forwards are level steps.
    LogLinear,
    /// A natural cubic spline through the zero rates.
    Cubic,
    /// A cubic through the logarithms that never turns between points, so that
    /// forwards don't go below 0 unless the quotes make them.
    Monotone,
}

/// A curve through (years, zero rate), level beyond both ends.
#[derive(Debug, Clone)]
pub struct Curve {
    how: Between,
    t: Vec<f64>,
    /// The zero rates, or minus the discount factors' logarithms, from (0, 0).
    y: Vec<f64>,
    /// Second derivatives (`Cubic`) or slopes (`Monotone`).
    d: Vec<f64>,
}

impl Curve {
    /// `nodes` in order of time, at least one, none at 0.
    pub fn new(how: Between, nodes: &[(f64, f64)]) -> Curve {
        let logs = matches!(how, Between::LogLinear | Between::Monotone);
        let (mut t, mut y) = (vec![], vec![]);
        if logs {
            t.push(0.0);
            y.push(0.0);
        }
        for (a, z) in nodes {
            t.push(*a);
            y.push(if logs { a * z } else { *z });
        }
        let d = match how {
            Between::Cubic => natural(&t, &y),
            Between::Monotone => slopes(&t, &y),
            _ => vec![],
        };
        Curve { how, t, y, d }
    }

    /// One rate for all times.
    pub fn flat(rate: f64) -> Curve {
        Curve::new(Between::Linear, &[(1.0, rate)])
    }

    pub fn zero(&self, x: f64) -> f64 {
        let n = self.t.len();
        let logs = matches!(self.how, Between::LogLinear | Between::Monotone);
        let last = if logs { self.y[n - 1] / self.t[n - 1] } else { self.y[n - 1] };
        if x >= self.t[n - 1] {
            return last;
        }
        if !logs && x <= self.t[0] {
            return self.y[0];
        }
        // At time 0 the rate is the first slope: read it just after.
        let x = if logs { x.max(1e-6 * self.t[1]) } else { x };
        let i = self.t.partition_point(|t| *t <= x).clamp(1, n - 1);
        let (a, b, h) = (self.y[i - 1], self.y[i], self.t[i] - self.t[i - 1]);
        let u = (x - self.t[i - 1]) / h;
        let y = match self.how {
            Between::Linear | Between::LogLinear => a + (b - a) * u,
            Between::Cubic => {
                let w = 1.0 - u;
                w * a + u * b + h * h / 6.0 * ((w * w * w - w) * self.d[i - 1] + (u * u * u - u) * self.d[i])
            }
            Between::Monotone => {
                let (p, q) = (h * self.d[i - 1], h * self.d[i]);
                a + u * (p + u * (3.0 * (b - a) - 2.0 * p - q + u * (p + q - 2.0 * (b - a))))
            }
        };
        if logs {
            y / x
        } else {
            y
        }
    }

    /// Today's price of 1 paid at `t`.
    pub fn df(&self, t: f64) -> f64 {
        (-self.zero(t) * t).exp()
    }

    /// The rate from `a` to `b` agreed today, compounded continuously.
    pub fn forward(&self, a: f64, b: f64) -> f64 {
        (self.zero(b) * b - self.zero(a) * a) / (b - a)
    }

    /// The same for a moment.
    pub fn forward_at(&self, t: f64) -> f64 {
        let h = 1e-4;
        self.forward((t - h).max(0.0), t + h)
    }

    /// The coupon at which a new bond to `t` is worth its face.
    pub fn par(&self, t: f64, f: f64) -> f64 {
        let pay: f64 = periods(t, f).iter().map(|(t, part)| part * self.df(*t)).sum();
        (1.0 - self.df(t)) / pay
    }
}

/// Second derivatives of the natural spline, by elimination down its three diagonals.
fn natural(t: &[f64], y: &[f64]) -> Vec<f64> {
    let n = t.len();
    let (mut m, mut c) = (vec![0.0; n], vec![0.0; n]);
    for i in 1..n.saturating_sub(1) {
        let (a, b) = (t[i] - t[i - 1], t[i + 1] - t[i]);
        let p = 2.0 * (a + b) - a * c[i - 1];
        c[i] = b / p;
        m[i] = (6.0 * ((y[i + 1] - y[i]) / b - (y[i] - y[i - 1]) / a) - a * m[i - 1]) / p;
    }
    for i in (1..n.saturating_sub(1)).rev() {
        m[i] -= c[i] * m[i + 1];
    }
    m
}

/// Slopes that keep a cubic from turning between points (Fritsch and Butland, 1984).
fn slopes(t: &[f64], y: &[f64]) -> Vec<f64> {
    let s: Vec<(f64, f64)> = (1..t.len()).map(|i| (t[i] - t[i - 1], (y[i] - y[i - 1]) / (t[i] - t[i - 1]))).collect();
    let inner = s.windows(2).map(|w| {
        let ((a, p), (b, q)) = (w[0], w[1]);
        if p * q <= 0.0 {
            0.0
        } else {
            3.0 * (a + b) / ((2.0 * b + a) / p + (b + 2.0 * a) / q)
        }
    });
    [s[0].1].into_iter().chain(inner).chain([s[s.len() - 1].1]).collect()
}

/// When a bond to `t` pays, counted back from its end, and the share of a year
/// each payment is for: the first may be short.
pub fn periods(t: f64, f: f64) -> Vec<(f64, f64)> {
    let n = (t * f - 1e-9).ceil().max(1.0) as usize;
    let first = t - (n - 1) as f64 / f;
    (0..n).map(|i| (first + i as f64 / f, if i == 0 { first } else { 1.0 / f })).collect()
}

/// A bond with a yearly coupon `rate`, quoted at `price` for 100; a par rate
/// is one quoted at 100, a bill one without coupon.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Quote {
    pub years: f64,
    pub rate: f64,
    #[serde(default = "hundred")]
    pub price: f64,
}

fn hundred() -> f64 {
    100.0
}

/// Zero rates at the quotes' dates that price every quote, each found from the
/// ones before it. Curves that bend are read ahead as well, so those are gone
/// over again until nothing moves.
pub fn bootstrap(quotes: &[Quote], f: f64, how: Between) -> Result<Vec<(f64, f64)>, String> {
    let flows: Vec<Vec<(f64, f64)>> = quotes
        .iter()
        .map(|q| {
            let mut all: Vec<(f64, f64)> = periods(q.years, f).iter().map(|(t, part)| (*t, 100.0 * q.rate * part)).collect();
            if let Some(last) = all.last_mut() {
                last.1 += 100.0;
            }
            all
        })
        .collect();
    let off = |i: usize, nodes: &[(f64, f64)]| {
        let c = Curve::new(how, nodes);
        flows[i].iter().map(|(t, x)| x * c.df(*t)).sum::<f64>() / quotes[i].price - 1.0
    };
    let mut nodes: Vec<(f64, f64)> = vec![];
    for (i, q) in quotes.iter().enumerate() {
        let guess = nodes.last().map_or(q.rate, |n| n.1);
        let at = |z: f64| {
            let mut all = nodes.clone();
            all.push((q.years, z));
            off(i, &all)
        };
        let z = [(guess - 0.02, guess + 0.02), (-1.0, 3.0)].into_iter().find_map(|(a, b)| root(at, a, b));
        nodes.push((q.years, z.ok_or_else(|| format!("no zero rate prices the quote at {} years", q.years))?));
    }
    if matches!(how, Between::Cubic | Between::Monotone) {
        for _ in 0..100 {
            let mut worst = 0.0_f64;
            for i in 0..nodes.len() {
                let now = off(i, &nodes);
                worst = worst.max(now.abs());
                let h = 1e-6;
                nodes[i].1 += h;
                let slope = (off(i, &nodes) - now) / h;
                nodes[i].1 -= h + now / slope;
            }
            if worst < 1e-13 {
                break;
            }
        }
    }
    match (0..nodes.len()).find(|i| !(off(*i, &nodes).abs() < 1e-9)) {
        Some(i) => Err(format!("this curve can't pass through the quote at {} years: try another interpolation", quotes[i].years)),
        None => Ok(nodes),
    }
}

// ---- parametric curves -----------------------------------------------------

/// Nelson and Siegel (1987), and with a second hump Svensson (1994).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shape {
    pub beta: Vec<f64>,
    pub tau: Vec<f64>,
}

/// What each beta counts for at `t`.
fn loadings(tau: &[f64], t: f64) -> Vec<f64> {
    let part = |tau: f64| {
        let x = t / tau;
        let level = if x < 1e-9 { 1.0 } else { -(-x).exp_m1() / x };
        (level, level - (-x).exp())
    };
    let first = part(tau[0]);
    let mut all = vec![1.0, first.0, first.1];
    all.extend(tau[1..].iter().map(|x| part(*x).1));
    all
}

impl Shape {
    pub fn zero(&self, t: f64) -> f64 {
        loadings(&self.tau, t).iter().zip(&self.beta).map(|(a, b)| a * b).sum()
    }
}

/// The best fit to (years, zero rate): straight least squares for given decay
/// times, which alone are searched for, from a net of starting points.
pub fn fit_shape(points: &[(f64, f64)], humps: usize) -> Option<Shape> {
    if points.len() < 2 + humps {
        return None;
    }
    let y: Vec<f64> = points.iter().map(|p| p.1).collect();
    let given = |tau: &[f64]| -> Option<(Shape, f64)> {
        let rows: Vec<Vec<f64>> = points.iter().map(|p| loadings(tau, p.0)).collect();
        let (beta, _) = least_squares(&Mat::new(rows.len(), 2 + humps, |i, j| rows[i][j]), &y)?;
        // Two decay times close together make huge betas that cancel out.
        if beta.iter().any(|b| !(b.abs() < 2.0)) {
            return None;
        }
        let shape = Shape { beta, tau: tau.to_vec() };
        let off = points.iter().map(|p| (shape.zero(p.0) - p.1).powi(2)).sum();
        Some((shape, off))
    };
    let at = |p: &[f64]| {
        let tau: Vec<f64> = p.iter().map(|x| x.exp()).collect();
        tau.iter().all(|x| (0.02..=60.0).contains(x)).then(|| given(&tau)).flatten()
    };
    let net: Vec<f64> = (0..12).map(|i| (0.15_f64 * 1.6_f64.powi(i)).ln()).collect();
    let starts: Vec<Vec<f64>> = if humps == 1 {
        net.iter().map(|a| vec![*a]).collect()
    } else {
        net.iter().flat_map(|a| net.iter().filter(move |b| *b > a).map(move |b| vec![*a, *b])).collect()
    };
    let score = |p: &[f64]| at(p).map_or(f64::INFINITY, |r| r.1);
    let mut tried: Vec<(f64, &Vec<f64>)> = starts.iter().map(|s| (score(s), s)).collect();
    tried.sort_by(|a, b| a.0.total_cmp(&b.0));
    let best = tried.iter().take(4).map(|s| minimise(score, s.1, 0.2, 300)).min_by(|a, b| a.1.total_cmp(&b.1))?;
    at(&best.0).map(|r| r.0)
}

// ---- a curve in a request --------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quoted {
    Zero,
    Par,
}

/// The curve every rates calculation takes.
#[derive(Debug, Clone, Deserialize)]
pub struct CurveIn {
    pub curve: Vec<Quote>,
    pub curve_quote: Quoted,
    pub curve_frequency: f64,
    pub interpolation: Between,
}

/// In order of time, and no date twice.
pub fn in_order(mut rows: Vec<Quote>, name: &str) -> Result<Vec<Quote>, String> {
    rows.sort_by(|a, b| a.years.total_cmp(&b.years));
    if rows.is_empty() {
        return Err(format!("{name} needs at least one row"));
    }
    if rows.windows(2).any(|w| w[1].years - w[0].years < 1e-6) {
        return Err(format!("{name} has two rows for the same date"));
    }
    Ok(rows)
}

impl CurveIn {
    pub fn nodes(&self) -> Result<Vec<(f64, f64)>, String> {
        let rows = in_order(self.curve.clone(), "curve")?;
        match self.curve_quote {
            Quoted::Zero => Ok(rows.iter().map(|q| (q.years, q.rate)).collect()),
            Quoted::Par => bootstrap(&rows, self.curve_frequency, self.interpolation),
        }
    }
    pub fn build(&self) -> Result<Curve, String> {
        Ok(Curve::new(self.interpolation, &self.nodes()?))
    }
}

/// A plausible curve to start from.
pub const SAMPLE: [(f64, f64); 9] = [
    (0.25, 0.043), (0.5, 0.042), (1.0, 0.04), (2.0, 0.038), (3.0, 0.038), (5.0, 0.039), (7.0, 0.0405), (10.0, 0.0425), (30.0, 0.0465),
];

pub fn rate_rows(key: &str, label: &str, default: Value) -> Value {
    table(key, label, default, 40, vec![
        needed(num("years", "Years", Value::Null, 0.01, 100.0)),
        needed(rate("rate", "Rate", Value::Null, -0.2, 1.0)),
    ])
}

pub fn sample() -> Value {
    json!(SAMPLE.map(|(years, rate)| json!({"years": years, "rate": rate})))
}

pub fn curve_inputs() -> Vec<Value> {
    vec![
        rate_rows("curve", "Interest rates by maturity", sample()),
        choice("curve_quote", "The rates are", "zero", &[("zero", "Zero rates, compounded continuously"), ("par", "Par rates (swaps or bonds at par)")]),
        frequency("curve_frequency", "Payments a year behind the par rates", 2),
        choice("interpolation", "Between the maturities", "linear", &[
            ("linear", "Straight between zero rates"),
            ("log_linear", "Straight between log discount factors"),
            ("cubic", "Natural cubic spline"),
            ("monotone", "Monotone cubic (forwards stay above 0)"),
        ]),
    ]
}

// ---- requests --------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CurveRequest {
    #[serde(flatten)]
    quotes: CurveIn,
    forward_from: f64,
    forward_to: f64,
    at: Vec<f64>,
}

pub fn curve(input: Value) -> Result<Value, String> {
    let i: CurveRequest = super::read(input)?;
    let nodes = i.quotes.nodes()?;
    let (c, f) = (Curve::new(i.quotes.interpolation, &nodes), i.quotes.curve_frequency);
    let point = |t: f64| {
        json!({
            "years": t, "zero_rate": c.zero(t), "zero_rate_compounded_yearly": c.zero(t).exp_m1(),
            "discount_factor": c.df(t), "par_rate": c.par(t, f), "forward_rate": c.forward_at(t),
        })
    };
    if i.forward_to <= i.forward_from {
        return Err("forward_to must be after forward_from".into());
    }
    let ahead = |a: f64, b: f64| {
        json!({"from_years": a, "to_years": b, "rate": c.forward(a, b), "simple_rate": (c.df(a) / c.df(b) - 1.0) / (b - a)})
    };
    let last = nodes[nodes.len() - 1].0;
    Ok(json!({
        "nodes": nodes.iter().map(|n| point(n.0)).collect::<Vec<_>>(),
        "forwards": nodes.windows(2).map(|w| ahead(w[0].0, w[1].0)).collect::<Vec<_>>(),
        "forward": ahead(i.forward_from, i.forward_to),
        "at": i.at.iter().map(|t| point(*t)).collect::<Vec<_>>(),
        "chart": (1..=80).map(|j| last * j as f64 / 80.0)
            .map(|t| json!({"years": t, "zero_rate": c.zero(t), "forward_rate": c.forward_at(t)})).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
struct FitRequest {
    rates: Vec<Quote>,
    model: String,
}

pub fn curve_fit(input: Value) -> Result<Value, String> {
    let i: FitRequest = super::read(input)?;
    let rows = in_order(i.rates, "rates")?;
    let points: Vec<(f64, f64)> = rows.iter().map(|q| (q.years, q.rate)).collect();
    let humps = if i.model == "svensson" { 2 } else { 1 };
    let shape = fit_shape(&points, humps).ok_or_else(|| format!("give at least {} rates to fit", 2 + humps))?;
    let fit: Vec<Value> = points
        .iter()
        .map(|(t, z)| json!({"years": t, "rate": z, "fitted": shape.zero(*t), "error": shape.zero(*t) - z}))
        .collect();
    let off: f64 = points.iter().map(|(t, z)| (shape.zero(*t) - z).powi(2)).sum();
    let last = points[points.len() - 1].0;
    Ok(json!({
        "model": i.model,
        "level": shape.beta[0],
        "slope": shape.beta[1],
        "hump": shape.beta[2],
        "second_hump": shape.beta.get(3),
        "decay_years": shape.tau[0],
        "second_decay_years": shape.tau.get(1),
        "short_rate": shape.beta[0] + shape.beta[1],
        "root_mean_square_error": (off / points.len() as f64).sqrt(),
        "fit": fit,
        "chart": (1..=80).map(|j| last * j as f64 / 80.0).map(|t| json!({"years": t, "rate": shape.zero(t)})).collect::<Vec<_>>(),
    }))
}

pub fn forms() -> Vec<Value> {
    let mut curve = curve_inputs();
    curve[0] = table("curve", "Rates by maturity", sample(), 40, vec![
        needed(num("years", "Years", Value::Null, 0.01, 100.0)),
        needed(tip(rate("rate", "Rate", Value::Null, -0.2, 1.0), "For a bond: its yearly coupon.")),
        tip(money("price", "Price for 100", 100.0, 1e-3, 1e4), "Only for a bond that is not at par."),
    ]);
    curve[1]["default"] = json!("par");
    curve.extend([
        num("forward_from", "Forward rate from, years", 1.0, 0.0, 100.0),
        num("forward_to", "Forward rate to, years", 2.0, 0.0, 100.0),
        nums("at", "Also read the curve at, years", json!([4, 15]), 1e-3, 100.0, 100),
    ]);
    let point = [
        ("years", "Years", "number"), ("zero_rate", "Zero rate", "rate"), ("zero_rate_compounded_yearly", "Zero rate, compounded yearly", "rate"),
        ("discount_factor", "Price of 1", "number"), ("par_rate", "Par rate", "rate"), ("forward_rate", "Forward rate", "rate"),
    ];
    vec![
        form("curve", "Rates", "Yield curve",
            "Builds the curve of zero rates that prices all the quotes, and reads discount factors, par rates and forward rates off it.",
            curve, vec![
                lines("chart", "The curve", ("years", "number"), &[("zero_rate", "Zero rate", "rate"), ("forward_rate", "Forward rate", "rate")]),
                tip(figure("forward.rate", "Forward rate asked for", "rate"), "Compounded continuously: what the curve implies for that stretch of time."),
                figure("forward.simple_rate", "The same as simple interest", "rate"),
                figure("forward.from_years", "From, years", "number"),
                figure("forward.to_years", "To, years", "number"),
                rows("nodes", "At the quoted maturities", &point),
                rows("at", "At the other maturities asked for", &point),
                rows("forwards", "Forward rates between the quotes", &[
                    ("from_years", "From, years", "number"), ("to_years", "To, years", "number"),
                    ("rate", "Rate", "rate"), ("simple_rate", "As simple interest", "rate"),
                ]),
            ]),
        form("curve_fit", "Rates", "Smooth yield curve",
            "Describes a whole curve of zero rates by a handful of numbers: its level, its slope and one or two humps.",
            vec![
                rate_rows("rates", "Zero rates by maturity", sample()),
                choice("model", "Model", "nelson_siegel", &[("nelson_siegel", "Nelson-Siegel (one hump)"), ("svensson", "Svensson (two humps)")]),
            ], vec![
                lines("chart", "The fitted curve", ("years", "number"), &[("rate", "Zero rate", "rate")]),
                tip(figure("level", "Level", "rate"), "Where long rates tend to."),
                tip(figure("slope", "Slope", "rate"), "How far the shortest rate is from that level."),
                figure("short_rate", "Shortest rate", "rate"),
                figure("hump", "Hump", "rate"),
                figure("second_hump", "Second hump", "rate"),
                tip(figure("decay_years", "Decay time, years", "number"), "How long the slope and the hump take to fade."),
                figure("second_decay_years", "Second decay time, years", "number"),
                figure("root_mean_square_error", "Typical error of the fit", "rate"),
                rows("fit", "Fit at each maturity", &[("years", "Years", "number"), ("rate", "Rate", "rate"), ("fitted", "Fitted", "rate"), ("error", "Error", "rate")]),
            ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::tools::near;
    use super::*;

    const WAYS: [Between; 4] = [Between::Linear, Between::LogLinear, Between::Cubic, Between::Monotone];

    fn quote(years: f64, rate: f64, price: f64) -> Quote {
        Quote { years, rate, price }
    }

    #[test]
    fn bootstrap_against_hull() {
        // Hull, "Interest rates", bootstrapping five bonds: 10.127, 10.469, 10.536, 10.681, 10.808%.
        let bonds = [quote(0.25, 0.0, 97.5), quote(0.5, 0.0, 94.9), quote(1.0, 0.0, 90.0), quote(1.5, 0.08, 96.0), quote(2.0, 0.12, 101.6)];
        let nodes = bootstrap(&bonds, 2.0, Between::Linear).unwrap();
        for (n, z) in nodes.iter().zip([0.10127, 0.10469, 0.10536, 0.10681, 0.10808]) {
            near(n.1, z, 6e-6);
        }
    }

    #[test]
    fn bootstrap_prices_its_quotes() {
        let par: Vec<Quote> = SAMPLE.iter().map(|(t, r)| quote(*t, *r, 100.0)).collect();
        for how in WAYS {
            for f in [1.0, 2.0, 4.0] {
                let c = Curve::new(how, &bootstrap(&par, f, how).unwrap());
                par.iter().for_each(|q| near(c.par(q.years, f), q.rate, 1e-11));
            }
        }
        // One par rate for all: one yield, 6% twice a year.
        let level: Vec<Quote> = (1..=20).map(|i| quote(0.5 * i as f64, 0.06, 100.0)).collect();
        for how in WAYS {
            bootstrap(&level, 2.0, how).unwrap().iter().for_each(|n| near(n.1, 2.0 * 1.03_f64.ln(), 1e-12));
        }
        // A price no rate between −100% and 300% gives.
        assert!(bootstrap(&[quote(1.0, 0.9, 100.0), quote(2.0, 0.9, 1e4)], 1.0, Between::Linear).is_err());
    }

    #[test]
    fn curves_pass_through_their_points() {
        let nodes: Vec<(f64, f64)> = SAMPLE.to_vec();
        for how in WAYS {
            let c = Curve::new(how, &nodes);
            for (t, z) in &nodes {
                near(c.zero(*t), *z, 1e-15);
                near(c.zero(t + 1e-9), *z, 1e-9);
                near(c.zero(t - 1e-9), *z, 1e-9);
            }
            assert_eq!(c.zero(80.0), 0.0465);
            assert!(c.zero(0.0).is_finite() && c.forward_at(0.0).is_finite());
            // Discounting in two steps or one is the same.
            near(c.df(1.3) * (-c.forward(1.3, 4.2) * 2.9).exp(), c.df(4.2), 1e-15);
            assert_eq!(Curve::new(how, &[(2.0, 0.05)]).df(1.0), (-0.05_f64).exp());
        }
        // Forwards are steps when the logarithms go straight.
        let c = Curve::new(Between::LogLinear, &nodes);
        near(c.forward_at(3.5), c.forward(3.0, 5.0), 1e-10);
        // A cubic through points of a straight line is that line.
        let c = Curve::new(Between::Cubic, &[(1.0, 0.01), (2.0, 0.02), (5.0, 0.05), (6.0, 0.06)]);
        near(c.zero(3.3), 0.033, 1e-15);
        // Quotes with a sharp turn: the monotone curve's forwards hold, the spline's need not.
        let sharp = [(1.0, 0.08), (2.0, 0.041), (3.0, 0.03), (10.0, 0.06)];
        let c = Curve::new(Between::Monotone, &sharp);
        assert!((1..990).all(|i| c.forward_at(0.01 * i as f64) >= -1e-9));
    }

    #[test]
    fn fits_find_their_own_curves() {
        let one = Shape { beta: vec![0.045, -0.02, 0.015], tau: vec![1.7] };
        let two = Shape { beta: vec![0.045, -0.02, 0.015, -0.03], tau: vec![1.2, 6.0] };
        let times = [0.25, 0.5, 1.0, 2.0, 3.0, 5.0, 7.0, 10.0, 15.0, 20.0, 30.0];
        for real in [one, two] {
            let points: Vec<(f64, f64)> = times.iter().map(|t| (*t, real.zero(*t))).collect();
            let got = fit_shape(&points, real.tau.len()).unwrap();
            times.iter().for_each(|t| near(got.zero(*t), real.zero(*t), 2e-6));
            near(real.zero(0.0), 0.025, 1e-15);
            near(real.zero(1e7), 0.045, 1e-7);
        }
        assert!(fit_shape(&[(1.0, 0.03), (2.0, 0.03)], 1).is_none());
        assert!(fit_shape(&[(1.0, 0.03), (2.0, 0.03), (3.0, 0.03)], 1).is_some());
    }
}
