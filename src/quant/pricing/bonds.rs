//! Bonds, floating-rate notes and bills: price, yield and what a move in rates
//! does to them; and bonds chosen to pay a debt. Definitions as in Fabozzi,
//! "Bond Markets, Analysis, and Strategies".

use super::super::math::root;
use super::curves::{in_order, rate_rows, Between, Curve, Quote};
use super::form::{bars, choice, date, figure, form, frequency, int, lines, money, needed, num, rate, rates, rows, table, tip};
use super::tools::Day;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub enum DayCount {
    #[serde(rename = "30/360")]
    Thirty360,
    #[serde(rename = "act/360")]
    Act360,
    #[serde(rename = "act/365")]
    Act365,
    #[serde(rename = "act/act")]
    ActAct,
}

impl DayCount {
    /// Days from `a` to `b` as this convention counts them.
    pub fn days(self, a: Day, b: Day) -> f64 {
        if self != DayCount::Thirty360 {
            return (b.0 - a.0) as f64;
        }
        // Every month has 30: the bond basis, without a rule for February's end.
        let ((y, m, d), (y2, m2, d2)) = (a.ymd(), b.ymd());
        let d = d.min(30);
        let d2 = if d2 == 31 && d == 30 { 30 } else { d2 };
        (360 * (y2 - y) + 30 * (m2 - m) + d2 - d) as f64
    }
}

/// What a bond still pays: after how many coupon periods, and how much.
#[derive(Debug, Clone)]
pub struct Bond {
    pub flows: Vec<(f64, f64)>,
    /// Coupons a year.
    pub f: f64,
    pub accrued: f64,
}

impl Bond {
    /// `left` periods still to run, the first of them maybe under way.
    fn new(left: f64, f: f64, coupon: f64, redemption: f64, accrued: Option<f64>) -> Bond {
        let n = (left - 1e-9).ceil().max(1.0);
        let first = left - (n - 1.0);
        let mut flows: Vec<(f64, f64)> = (0..n as usize).map(|i| (first + i as f64, coupon)).collect();
        if let Some(last) = flows.last_mut() {
            last.1 += redemption;
        }
        Bond { flows, f, accrued: accrued.unwrap_or(coupon * (1.0 - first)) }
    }

    pub fn of_years(years: f64, f: f64, rate: f64, face: f64) -> Bond {
        Bond::new(years * f, f, face * rate / f, face, None)
    }

    /// Coupon dates are counted back from the maturity.
    pub fn of_dates(from: Day, to: Day, f: f64, rate: f64, face: f64, count: DayCount) -> Result<Bond, String> {
        if to <= from {
            return Err("the maturity must be after the settlement".into());
        }
        let months = 12 / f as i64;
        let mut n = 1;
        while to.months_on(-n * months) > from {
            n += 1;
        }
        let (last, next) = (to.months_on(-n * months), to.months_on(-(n - 1) * months));
        let gone = count.days(last, from);
        let coupon = face * rate / f;
        let period = if count == DayCount::Thirty360 { 360.0 / f } else { (next.0 - last.0) as f64 };
        let accrued = match count {
            DayCount::Act360 => face * rate * gone / 360.0,
            DayCount::Act365 => face * rate * gone / 365.0,
            _ => coupon * gone / period,
        };
        // A 31st can make 30/360 count a day over its period.
        let first = (1.0 - gone / period).clamp(0.0, 1.0);
        let mut b = Bond::new(n as f64, f, coupon, face, Some(accrued));
        b.flows.iter_mut().for_each(|x| x.0 += first - 1.0);
        Ok(b)
    }

    /// The full price at a yield compounded with the coupons.
    pub fn price(&self, y: f64) -> f64 {
        self.flows.iter().map(|(n, x)| x * (1.0 + y / self.f).powf(-n)).sum()
    }

    /// The yield at a full price. The logarithm of the price bends one way
    /// only, against the logarithm of 1 + yield, so that Newton can't miss.
    pub fn yield_at(&self, full: f64) -> Option<f64> {
        if !(full > 0.0) || !self.flows.iter().any(|x| x.1 > 0.0) {
            return None;
        }
        let mut x = 0.0;
        for _ in 0..200 {
            // The largest term is taken out, so that none overflows.
            let logs: Vec<(f64, f64)> = self.flows.iter().filter(|p| p.1 > 0.0).map(|(n, p)| (*n, p.ln() - n * x)).collect();
            let top = logs.iter().fold(f64::MIN, |m, l| m.max(l.1));
            let (sum, weighed) = logs.iter().fold((0.0, 0.0), |s, l| (s.0 + (l.1 - top).exp(), s.1 + l.0 * (l.1 - top).exp()));
            let step = (sum.ln() + top - full.ln()) * sum / weighed;
            x += step;
            if step.abs() < 1e-15 * (1.0 + x.abs()) {
                break;
            }
        }
        let y = self.f * x.exp_m1();
        y.is_finite().then_some(y)
    }

    /// Macaulay's duration, the modified one, and convexity, all in years.
    pub fn risk(&self, y: f64) -> [f64; 3] {
        let (p, g) = (self.price(y), 1.0 + y / self.f);
        let sum = |w: &dyn Fn(f64) -> f64| self.flows.iter().map(|(n, x)| w(*n) * x * g.powf(-n)).sum::<f64>() / p;
        let mac = sum(&|n| n) / self.f;
        [mac, mac / g, sum(&|n| n * (n + 1.0)) / (g * g * self.f * self.f)]
    }

    /// The bond if it were paid back at `price` after `years`.
    fn called(&self, years: f64, price: f64, coupon: f64) -> Bond {
        let end = years * self.f;
        let mut flows: Vec<(f64, f64)> = self.flows.iter().filter(|x| x.0 <= end + 1e-9).map(|x| (x.0, coupon)).collect();
        // Between coupons the part earned since the last one is paid too.
        let since = end - flows.last().map_or(self.flows[0].0 - 1.0, |x| x.0);
        flows.push((end, price + if since > 1e-9 { coupon * since } else { 0.0 }));
        Bond { flows, ..self.clone() }
    }

    /// The price off a zero curve, moved by `by` at each time, plus a spread;
    /// rates compound with the coupons, as the yield does.
    pub fn price_on(&self, c: &Curve, spread: f64, by: &dyn Fn(f64) -> f64) -> f64 {
        self.flows
            .iter()
            .map(|(n, x)| {
                let t = n / self.f;
                let z = self.f * (c.zero(t) / self.f).exp_m1();
                x * (1.0 + (z + spread + by(t)) / self.f).powf(-n)
            })
            .sum()
    }

    /// The spread over a curve that gives a full price (the Z-spread).
    pub fn spread_over(&self, c: &Curve, full: f64) -> Option<f64> {
        let at = |s: f64| self.price_on(c, s, &|_| 0.0) - full;
        [(-0.02, 0.05), (-0.3, 3.0), (-0.5, 1e4)].into_iter().find_map(|(a, b)| root(at, a, b))
    }
}

/// Where a curve is moved to see what each part of it does.
const KEYS: [f64; 10] = [0.5, 1.0, 2.0, 3.0, 5.0, 7.0, 10.0, 15.0, 20.0, 30.0];

/// Moves by 1 at key `i`, nothing at the next ones, and straight in between;
/// all keys together move the whole curve by 1.
fn key_shift(i: usize, t: f64) -> f64 {
    let k = KEYS[i];
    if t < k {
        if i == 0 { 1.0 } else { ((t - KEYS[i - 1]) / (k - KEYS[i - 1])).max(0.0) }
    } else if i + 1 == KEYS.len() {
        1.0
    } else {
        ((KEYS[i + 1] - t) / (KEYS[i + 1] - k)).max(0.0)
    }
}

// ---- requests --------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct Call {
    years: f64,
    price: f64,
}

#[derive(Debug, Deserialize)]
struct BondIn {
    face: f64,
    coupon: f64,
    frequency: f64,
    years: f64,
    settlement: Option<String>,
    maturity: Option<String>,
    day_count: DayCount,
    #[serde(rename = "yield")]
    yld: f64,
    clean_price: Option<f64>,
    calls: Vec<Call>,
    yield_change: f64,
    curve: Vec<Quote>,
}

pub fn bond(input: Value) -> Result<Value, String> {
    let i: BondIn = super::read(input)?;
    let f = i.frequency;
    let b = match (&i.settlement, &i.maturity) {
        (Some(a), Some(z)) => {
            let (a, z) = (Day::parse(a)?, Day::parse(z)?);
            if z > a.months_on(1_200) {
                return Err("the bond can't run for more than 100 years".into());
            }
            Bond::of_dates(a, z, f, i.coupon, i.face, i.day_count)?
        }
        (None, None) => Bond::of_years(i.years, f, i.coupon, i.face),
        _ => return Err("give both the settlement and the maturity, or neither".into()),
    };
    let y = match i.clean_price {
        Some(p) => b.yield_at(p + b.accrued).ok_or("no yield gives this price")?,
        None => i.yld,
    };
    let full = b.price(y);
    if !(full.is_finite() && full > 0.0) {
        return Err("these inputs are too extreme to price".into());
    }
    let clean = full - b.accrued;
    let [mac, modified, convexity] = b.risk(y);
    let life = b.flows[b.flows.len() - 1].0 / f;
    let mut worst = y;
    let mut calls = vec![];
    for c in &i.calls {
        if c.years >= life - 1e-9 {
            return Err(format!("a call after {} years comes after the bond has matured", c.years));
        }
        let to_call = b.called(c.years, c.price, i.face * i.coupon / f).yield_at(full);
        worst = to_call.map_or(worst, |c| c.min(worst));
        calls.push(json!({"years": c.years, "price": c.price, "yield_to_call": to_call}));
    }

    // Off a curve: the one given, or the level one at the yield.
    let c = if i.curve.is_empty() {
        Curve::flat(f * (y / f).ln_1p())
    } else {
        let nodes: Vec<(f64, f64)> = in_order(i.curve, "curve")?.iter().map(|q| (q.years, q.rate)).collect();
        Curve::new(Between::Linear, &nodes)
    };
    let spread = b.spread_over(&c, full).ok_or("no spread over this curve gives the price")?;
    let h = 1e-4;
    let moved = |by: &dyn Fn(f64) -> f64| [h, -h].map(|h| b.price_on(&c, spread, &|t| h * by(t)));
    let duration = |[up, down]: [f64; 2]| (down - up) / (2.0 * full * h);
    let all = moved(&|_| 1.0);
    let wide = [1e-3, -1e-3].map(|h| b.price_on(&c, spread, &|_| h));
    let keys: Vec<Value> =
        (0..KEYS.len()).map(|k| json!({"years": KEYS[k], "duration": duration(moved(&|t| key_shift(k, t)))})).collect();

    let dy = i.yield_change;
    let (first, second) = (-modified * dy * full, 0.5 * convexity * dy * dy * full);
    let flows: Vec<Value> = b
        .flows
        .iter()
        .map(|(n, x)| json!({"years": n / f, "amount": x, "present_value": x * (1.0 + y / f).powf(-n)}))
        .collect();
    Ok(json!({
        "clean_price": clean,
        "accrued_interest": b.accrued,
        "dirty_price": full,
        "yield": y,
        "yield_compounded_yearly": (1.0 + y / f).powf(f) - 1.0,
        "current_yield": i.coupon * i.face / clean,
        "calls": calls,
        "yield_to_worst": worst,
        "macaulay_duration": mac,
        "modified_duration": modified,
        "convexity": convexity,
        "dv01": modified * full * 1e-4,
        "effective_duration": duration(all),
        "effective_convexity": (wide[0] + wide[1] - 2.0 * full) / (full * 1e-6),
        "key_rate_durations": keys,
        "spread_over_curve": spread,
        "price_change": {
            "from_duration": first, "from_convexity": second, "estimate": first + second, "actual": b.price(y + dy) - full,
        },
        "cash_flows": flows,
    }))
}

#[derive(Debug, Deserialize)]
struct FloaterIn {
    face: f64,
    years: f64,
    frequency: f64,
    index_rate: f64,
    quoted_margin: f64,
    current_coupon: Option<f64>,
    discount_margin: f64,
    clean_price: Option<f64>,
}

/// A floating-rate note, its index taken to stay where it is; all is
/// discounted at the index and the discount margin.
pub fn floating_note(input: Value) -> Result<Value, String> {
    let i: FloaterIn = super::read(input)?;
    let f = i.frequency;
    let build = |index: f64| {
        let mut b = Bond::of_years(i.years, f, index + i.quoted_margin, i.face);
        let now = i.current_coupon.unwrap_or(i.index_rate + i.quoted_margin);
        let gone = 1.0 - b.flows[0].0;
        b.flows[0].1 += i.face * (now - index - i.quoted_margin) / f;
        b.accrued = i.face * now / f * gone;
        b
    };
    let b = build(i.index_rate);
    if b.flows.iter().any(|x| x.1 < 0.0) {
        return Err("the coupons would be below 0".into());
    }
    let margin = match i.clean_price {
        Some(p) => b.yield_at(p + b.accrued).ok_or("no margin gives this price")? - i.index_rate,
        None => i.discount_margin,
    };
    let price = |index: f64, margin: f64| build(index).price(index + margin);
    let full = price(i.index_rate, margin);
    if !(full.is_finite() && full > 0.0) {
        return Err("these inputs are too extreme to price".into());
    }
    let h = 1e-4;
    Ok(json!({
        "clean_price": full - b.accrued,
        "discount_margin": margin,
        "accrued_interest": b.accrued,
        "dirty_price": full,
        // Rates up: coupons rise too, all but the one already set.
        "rate_duration": (price(i.index_rate - h, margin) - price(i.index_rate + h, margin)) / (2.0 * h * full),
        "spread_duration": (price(i.index_rate, margin - h) - price(i.index_rate, margin + h)) / (2.0 * h * full),
    }))
}

#[derive(Debug, Deserialize)]
struct BillIn {
    face: f64,
    days: i64,
    discount_rate: f64,
    price: Option<f64>,
}

/// A bill is quoted by its discount from the face over a year of 360 days.
pub fn bill(input: Value) -> Result<Value, String> {
    let i: BillIn = super::read(input)?;
    let t = i.days as f64;
    let price = i.price.unwrap_or(i.face * (1.0 - i.discount_rate * t / 360.0));
    if !(price > 0.0) {
        return Err("the price must be above 0".into());
    }
    let gain = i.face / price - 1.0;
    let x = t / 365.0;
    // Past half a year a bond would have paid a coupon in between, which earns
    // interest: P(1 + y/2)(1 + (x − ½)y) = face.
    let equal = if i.days <= 182 { gain / x } else { ((x * x + (2.0 * x - 1.0) * gain).sqrt() - x) / (x - 0.5) };
    Ok(json!({
        "price": price,
        "discount_rate": (i.face - price) / i.face * 360.0 / t,
        "money_market_yield": gain * 360.0 / t,
        "bond_equivalent_yield": equal,
        "effective_annual_yield": (i.face / price).powf(1.0 / x) - 1.0,
    }))
}

#[derive(Debug, Deserialize)]
struct ImmuniseIn {
    amount: f64,
    years: f64,
    #[serde(rename = "yield")]
    yld: f64,
    frequency: f64,
    first_coupon: f64,
    first_years: f64,
    second_coupon: f64,
    second_years: f64,
    yield_moves: Vec<f64>,
}

/// Two bonds whose worth and duration are the debt's, so that a small move of
/// the yield, the same for all, changes both sides alike (Redington, 1952).
pub fn immunise(input: Value) -> Result<Value, String> {
    let i: ImmuniseIn = super::read(input)?;
    let (f, y) = (i.frequency, i.yld);
    let debt = |y: f64| i.amount * (1.0 + y / f).powf(-i.years * f);
    let two = [(i.first_coupon, i.first_years), (i.second_coupon, i.second_years)].map(|(c, t)| Bond::of_years(t, f, c, 100.0));
    let risk = [two[0].risk(y), two[1].risk(y)];
    let (d1, d2) = (risk[0][0], risk[1][0]);
    if (d1 - d2).abs() < 1e-9 {
        return Err("the two bonds have the same duration, so they can't be mixed to another one".into());
    }
    let share = (i.years - d2) / (d1 - d2);
    let shares = [share, 1.0 - share];
    let owed = debt(y);
    let units = [0, 1].map(|k| shares[k] * owed / two[k].price(y));
    let worth = |y: f64| units[0] * two[0].price(y) + units[1] * two[1].price(y);
    let g = 1.0 + y / f;
    let bend = i.years * (i.years + 1.0 / f) / (g * g);
    let held = shares[0] * risk[0][2] + shares[1] * risk[1][2];
    let bonds: Vec<Value> = (0..2)
        .map(|k| {
            json!({
                "bond": if k == 0 { "First" } else { "Second" }, "face_amount": 100.0 * units[k], "value": shares[k] * owed,
                "share": shares[k], "price": two[k].price(y), "macaulay_duration": risk[k][0], "convexity": risk[k][2],
            })
        })
        .collect();
    let moves: Vec<Value> = i
        .yield_moves
        .iter()
        .filter(|m| y + **m > -0.9 * f)
        .map(|m| json!({"yield_change": m, "bonds": worth(y + m), "liability": debt(y + m), "surplus": worth(y + m) - debt(y + m)}))
        .collect();
    Ok(json!({
        "bonds": bonds,
        "needs_a_short_sale": shares.iter().any(|s| *s < 0.0),
        // Spread out more than the debt, the bonds gain on it either way.
        "gains_from_any_small_move": held > bend,
        "liability": {"present_value": owed, "duration": i.years, "convexity": bend},
        "convexity": held,
        "moves": moves,
    }))
}

#[derive(Debug, Clone, Deserialize)]
struct Offer {
    coupon: f64,
    years: f64,
    price: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct Debt {
    years: f64,
    amount: f64,
}

#[derive(Debug, Deserialize)]
struct MatchIn {
    bonds: Vec<Offer>,
    liabilities: Vec<Debt>,
    frequency: f64,
    reinvestment_rate: f64,
}

/// The cheapest x ≥ 0 with G·x ≥ h, at prices c above 0: the simplex method
/// (Dantzig) on its dual, max h·y with Gᵀ·y ≤ c, where y = 0 is a start and the
/// slacks' last row is x. Bland's rule keeps it from going in circles.
fn cheapest(g: &[Vec<f64>], h: &[f64], c: &[f64]) -> Option<Vec<f64>> {
    let (down, across) = (c.len(), h.len());
    let end = across + down;
    let mut a: Vec<Vec<f64>> = (0..down)
        .map(|i| (0..across).map(|j| g[j][i]).chain((0..down).map(|k| f64::from(i == k))).chain([c[i]]).collect())
        .collect();
    let mut last: Vec<f64> = h.iter().map(|x| -x).chain(vec![0.0; down + 1]).collect();
    let mut basis: Vec<usize> = (across..end).collect();
    for _ in 0..20_000 {
        let Some(j) = (0..end).find(|j| last[*j] < -1e-10) else {
            return Some(last[across..end].to_vec());
        };
        let reach = |i: usize| a[i][end] / a[i][j];
        let i = (0..down)
            .filter(|i| a[*i][j] > 1e-11)
            .min_by(|x, y| reach(*x).total_cmp(&reach(*y)).then(basis[*x].cmp(&basis[*y])))?;
        basis[i] = j;
        let p = a[i][j];
        a[i].iter_mut().for_each(|x| *x /= p);
        let pivot = a[i].clone();
        for (k, row) in a.iter_mut().enumerate().chain([(down, &mut last)]) {
            let by = row[j];
            if k != i && by != 0.0 {
                row.iter_mut().zip(&pivot).for_each(|(x, p)| *x -= by * p);
            }
        }
    }
    None
}

/// The cheapest bonds, and cash, whose payments cover every debt when due.
pub fn cash_match(input: Value) -> Result<Value, String> {
    let i: MatchIn = super::read(input)?;
    let mut debts = i.liabilities.clone();
    debts.sort_by(|a, b| a.years.total_cmp(&b.years));
    if !debts.iter().any(|d| d.amount > 0.0) {
        return Err("give at least one debt above 0".into());
    }
    let size = debts.iter().fold(0.0_f64, |m, d| m.max(d.amount));
    let grown = |from: f64, to: f64| (1.0 + i.reinvestment_rate).powf(to - from);
    let bonds: Vec<Vec<(f64, f64)>> = i
        .bonds
        .iter()
        .map(|b| Bond::of_years(b.years, i.frequency, b.coupon, 1.0).flows.iter().map(|x| (x.0 / i.frequency, x.1)).collect())
        .collect();
    // What each unit of face, and of cash today, has brought by a date.
    let by = |t: f64| -> Vec<f64> {
        let paid = |b: &Vec<(f64, f64)>| b.iter().filter(|x| x.0 <= t + 1e-9).map(|x| x.1 * grown(x.0, t)).sum();
        bonds.iter().map(paid).chain([grown(0.0, t)]).collect()
    };
    let g: Vec<Vec<f64>> = debts.iter().map(|d| by(d.years)).collect();
    let due: Vec<f64> = debts
        .iter()
        .map(|d| debts.iter().filter(|e| e.years <= d.years).map(|e| e.amount / size * grown(e.years, d.years)).sum())
        .collect();
    let cost: Vec<f64> = i.bonds.iter().map(|b| b.price / 100.0).chain([1.0]).collect();
    let x = cheapest(&g, &due, &cost).ok_or("no plan was found for these bonds")?;
    let x: Vec<f64> = x.iter().map(|x| if *x < 1e-12 { 0.0 } else { x * size }).collect();
    let schedule: Vec<Value> = debts
        .iter()
        .zip(g.iter().zip(&due))
        .map(|(d, (g, due))| {
            let have: f64 = g.iter().zip(&x).map(|(a, b)| a * b).sum();
            json!({"years": d.years, "liability": d.amount, "cash_left_after": have - due * size})
        })
        .collect();
    let bought: Vec<Value> = i
        .bonds
        .iter()
        .zip(&x)
        .map(|(b, x)| json!({"coupon": b.coupon, "years": b.years, "price": b.price, "face_amount": x, "cost": x * b.price / 100.0}))
        .collect();
    Ok(json!({
        "cost": x.iter().zip(&cost).map(|(a, b)| a * b).sum::<f64>(),
        "cash_today": x[bonds.len()],
        "bonds": bought,
        "schedule": schedule,
    }))
}

pub fn forms() -> Vec<Value> {
    let years = |key: &str, label: &str, default: f64| num(key, label, default, 0.01, 100.0);
    let coupon = |key: &str, label: &str, default: f64| rate(key, label, default, 0.0, 1.0);
    let face = || money("face", "Face value", 100.0, 0.01, 1e12);
    let yld = |default: f64| tip(rate("yield", "Yield", default, -0.5, 5.0), "A year, compounded with the coupons.");
    let clean = |label: &str| tip(money("clean_price", label, Value::Null, 1e-6, 1e13), "The price without the interest earned since the last coupon.");
    let offer = |coupon: f64, years: f64, price: f64| json!({"coupon": coupon, "years": years, "price": price});
    let debt = |years: f64, amount: f64| json!({"years": years, "amount": amount});
    let duration = "How much of its price is lost when rates rise by one percentage point, in percent.";
    vec![
        form("bond", "Bonds", "Bond price, yield and risk",
            "What a bond with fixed coupons is worth at a yield, or yields at a price, and how much a change in rates moves it.",
            vec![
                face(),
                coupon("coupon", "Coupon a year", 0.05),
                frequency("frequency", "Coupons a year", 2),
                tip(years("years", "Years to maturity", 10.0), "Not used when the two dates are given."),
                date("settlement", "Settlement date (may be left out)"),
                date("maturity", "Maturity date (may be left out)"),
                tip(choice("day_count", "Days counted as", "30/360", &[
                    ("30/360", "30 a month, 360 a year"), ("act/360", "Real days, 360 a year"),
                    ("act/365", "Real days, 365 a year"), ("act/act", "Real days in a real coupon period"),
                ]), "For the interest earned since the last coupon, when the dates are given."),
                yld(0.045),
                clean("Clean price (if given, the yield is worked out)"),
                table("calls", "Dates on which it can be paid back early", json!([]), 50, vec![
                    needed(num("years", "Years from now", Value::Null, 0.01, 100.0)),
                    needed(money("price", "At price", Value::Null, 1e-6, 1e13)),
                ]),
                rate("yield_change", "Show what happens if the yield changes by", 0.01, -0.5, 1.0),
                rate_rows("curve", "Zero rates, compounded continuously (blank: one rate for all, the yield)", json!([])),
            ], vec![
                tip(figure("clean_price", "Clean price", "money"), "The price as quoted, without the interest earned since the last coupon."),
                figure("yield", "Yield to maturity", "rate"),
                figure("accrued_interest", "Interest earned since the last coupon", "money"),
                tip(figure("dirty_price", "Price to pay", "money"), "The clean price and that interest."),
                figure("yield_compounded_yearly", "Yield, compounded yearly", "rate"),
                tip(figure("current_yield", "Current yield", "rate"), "One year of coupons divided by the clean price."),
                tip(figure("yield_to_worst", "Lowest yield if paid back early", "rate"), "The lowest of the yields to each early date and to maturity."),
                rows("calls", "Yield if paid back early", &[("years", "Years", "number"), ("price", "At price", "money"), ("yield_to_call", "Yield", "rate")]),
                tip(figure("modified_duration", "Modified duration", "number"), duration),
                tip(figure("macaulay_duration", "Macaulay duration, years", "number"), "How long, on average, the money stays out."),
                tip(figure("convexity", "Convexity", "number"), "How much the duration itself changes with rates: more is better for the holder."),
                tip(figure("dv01", "Loss if the yield rises 0.01 point", "money"), "Also called DV01, the worth of one basis point."),
                figure("price_change.estimate", "Price change, estimated", "money"),
                figure("price_change.from_duration", "Of which from duration", "money"),
                figure("price_change.from_convexity", "Of which from convexity", "money"),
                figure("price_change.actual", "Price change, exact", "money"),
                tip(figure("effective_duration", "Effective duration", "number"), "The same as modified duration, but with the whole curve of zero rates moving."),
                figure("effective_convexity", "Effective convexity", "number"),
                tip(bars("key_rate_durations", "Which rates it depends on", "years", "duration", "number"), "The effective duration split over maturities in years."),
                figure("spread_over_curve", "Yield over the curve given", "rate"),
                lines("cash_flows", "Payments", ("years", "number"), &[("amount", "Amount", "money"), ("present_value", "Worth today", "money")]),
                rows("cash_flows", "Payments in figures", &[("years", "Years", "number"), ("amount", "Amount", "money"), ("present_value", "Worth today", "money")]),
            ]),
        form("floating_note", "Bonds", "Floating-rate note",
            "The price of a note whose coupon follows an index, or the margin over the index that its price implies.",
            vec![
                face(),
                years("years", "Years to maturity", 5.0),
                frequency("frequency", "Coupons a year", 4),
                rate("index_rate", "Index rate now", 0.04, -0.1, 1.0),
                tip(rate("quoted_margin", "Quoted margin", 0.008, -0.1, 0.5), "What the coupon pays over the index."),
                rate("current_coupon", "Coupon already set (blank: index and margin)", Value::Null, 0.0, 1.0),
                tip(rate("discount_margin", "Discount margin", 0.01, -0.1, 1.0), "What buyers ask for over the index."),
                clean("Clean price (if given, the discount margin is worked out)"),
            ], vec![
                figure("clean_price", "Clean price", "money"),
                tip(figure("discount_margin", "Discount margin", "rate"), "What a buyer at this price earns over the index, if the index stays put."),
                figure("accrued_interest", "Interest earned since the last coupon", "money"),
                figure("dirty_price", "Price to pay", "money"),
                tip(figure("rate_duration", "Duration to rates", "number"), duration),
                tip(figure("spread_duration", "Duration to the margin", "number"), "The same when the margin asked for rises by one point."),
            ]),
        form("bill", "Bonds", "Treasury bill",
            "Turns the discount a bill is quoted at into its price and into yields that compare with other investments.",
            vec![
                face(),
                int("days", "Days to maturity", 91, 1, 366),
                tip(rate("discount_rate", "Discount rate", 0.05, -0.2, 0.95), "Off the face value, over a year of 360 days."),
                money("price", "Price (if given, the discount is worked out)", Value::Null, 1e-6, 1e13),
            ], vec![
                figure("price", "Price", "money"),
                figure("discount_rate", "Discount rate", "rate"),
                tip(figure("bond_equivalent_yield", "Bond-equivalent yield", "rate"), "Compares with a bond that pays twice a year."),
                tip(figure("money_market_yield", "Money-market yield", "rate"), "Compares with a deposit: simple interest over 360 days."),
                figure("effective_annual_yield", "Yield, compounded yearly", "rate"),
            ]),
        form("immunise", "Bonds", "Immunise a debt with two bonds",
            "Splits money between two bonds so that a debt due later is covered even if rates move a little.",
            vec![
                money("amount", "Amount owed", 1_000_000.0, 0.01, 1e12),
                years("years", "Years until it is due", 7.0),
                yld(0.05),
                frequency("frequency", "Coupons a year", 2),
                coupon("first_coupon", "First bond's coupon", 0.04),
                years("first_years", "First bond's years", 3.0),
                coupon("second_coupon", "Second bond's coupon", 0.05),
                years("second_years", "Second bond's years", 15.0),
                rates("yield_moves", "Try these changes in the yield", json!([-0.02, -0.01, -0.005, 0.005, 0.01, 0.02]), -1.0, 1.0, 50),
            ], vec![
                rows("bonds", "What to hold", &[
                    ("bond", "Bond", "text"), ("face_amount", "Face value to buy", "money"), ("value", "Cost", "money"), ("share", "Share", "rate"),
                    ("price", "Price for 100", "money"), ("macaulay_duration", "Duration, years", "number"), ("convexity", "Convexity", "number"),
                ]),
                figure("liability.present_value", "What the debt is worth today", "money"),
                tip(figure("needs_a_short_sale", "One bond has to be sold short", "boolean"), "Happens when the debt is due before or after both bonds' durations."),
                tip(figure("gains_from_any_small_move", "Gains from any small move", "boolean"), "The bonds are spread out more than the debt, so a move either way leaves something over."),
                figure("liability.duration", "Duration of the debt, years", "number"),
                figure("liability.convexity", "Convexity of the debt", "number"),
                figure("convexity", "Convexity of the bonds", "number"),
                rows("moves", "If the yield changes", &[
                    ("yield_change", "Change", "rate"), ("bonds", "Bonds", "money"), ("liability", "Debt", "money"), ("surplus", "Left over", "money"),
                ]),
            ]),
        form("cash_match", "Bonds", "Match debts with bonds",
            "The cheapest mix of bonds whose coupons and repayments pay a list of debts on time, whatever rates do.",
            vec![
                table("bonds", "Bonds on offer",
                    json!([offer(0.03, 1.0, 99.0), offer(0.035, 2.0, 99.2), offer(0.04, 3.0, 99.8), offer(0.045, 5.0, 100.5)]), 40, vec![
                        needed(rate("coupon", "Coupon a year", Value::Null, 0.0, 1.0)),
                        needed(num("years", "Years", Value::Null, 0.01, 50.0)),
                        needed(tip(money("price", "Price for 100", Value::Null, 0.01, 1e4), "With the interest earned since the last coupon.")),
                    ]),
                table("liabilities", "Debts", json!([debt(1.0, 10_000.0), debt(2.0, 12_000.0), debt(3.0, 9_000.0), debt(5.0, 15_000.0)]), 100, vec![
                    needed(num("years", "Years until due", Value::Null, 0.0, 100.0)),
                    needed(money("amount", "Amount", Value::Null, 0.0, 1e12)),
                ]),
                frequency("frequency", "Coupons a year", 1),
                rate("reinvestment_rate", "Interest on cash held in between", 0.0, 0.0, 0.5),
            ], vec![
                figure("cost", "Cost today", "money"),
                figure("cash_today", "Of which kept in cash", "money"),
                rows("bonds", "What to buy", &[
                    ("coupon", "Coupon", "rate"), ("years", "Years", "number"), ("price", "Price for 100", "money"),
                    ("face_amount", "Face value to buy", "money"), ("cost", "Cost", "money"),
                ]),
                rows("schedule", "Debt by debt", &[("years", "Years", "number"), ("liability", "Debt", "money"), ("cash_left_after", "Cash left after paying", "money")]),
            ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tools::near;
    use super::*;

    fn get(v: &Value, key: &str) -> f64 {
        v[key].as_f64().unwrap()
    }

    #[test]
    fn prices_against_fabozzi() {
        // Fabozzi, the bonds of his duration and convexity examples, twice a year: 9%
        // for 20 years at 6% is worth 134.6722 with a duration of 10.66 and a convexity
        // of 164.106; 9% for 5 years 112.7953; 6% for 25 years at 9% 70.3570.
        let of = |c: f64, t: f64, y: f64| run("bond", json!({"coupon": c, "years": t, "yield": y})).unwrap();
        let long = of(0.09, 20.0, 0.06);
        near(get(&long, "clean_price"), 134.6722, 5e-5);
        near(get(&long, "modified_duration"), 10.66, 5e-3);
        near(get(&long, "convexity"), 164.106, 5e-4);
        near(get(&of(0.09, 5.0, 0.06), "clean_price"), 112.7953, 5e-5);
        near(get(&of(0.06, 25.0, 0.09), "clean_price"), 70.3570, 5e-5);
        // An 18-year 6% bond at 70.089 has a current yield of 8.56%.
        let cheap = run("bond", json!({"coupon": 0.06, "years": 18.0, "clean_price": 70.089})).unwrap();
        near(get(&cheap, "current_yield"), 0.0856, 5e-5);
    }

    #[test]
    fn duration_against_hull() {
        // Hull, "Interest rates": 10% for 3 years at 12% continuous: 94.213 and 2.653.
        let y = 2.0 * 0.06_f64.exp_m1();
        let b = Bond::of_years(3.0, 2.0, 0.1, 100.0);
        near(b.price(y), 94.213, 5e-4);
        near(b.risk(y)[0], 2.653, 5e-4);
    }

    #[test]
    fn yields_come_back() {
        for c in [0.0, 0.02, 0.09, 1.0] {
            for t in [0.1, 0.5, 1.3, 7.0, 30.0, 100.0] {
                for f in [1.0, 2.0, 12.0] {
                    for y in [-0.3, -0.01, 0.0, 0.05, 0.4, 3.0] {
                        let b = Bond::of_years(t, f, c, 100.0);
                        near(b.yield_at(b.price(y)).unwrap(), y, 1e-11 * (1.0 + y.abs()));
                    }
                }
            }
        }
        let b = Bond::of_years(5.0, 2.0, 0.05, 100.0);
        assert!(b.yield_at(0.0).is_none() && b.yield_at(f64::NAN).is_none());
        assert!(b.yield_at(1e-6).unwrap() > 10.0 && b.yield_at(1e6).unwrap() > -2.0);
    }

    #[test]
    fn risk_agrees_with_differences() {
        let out = run("bond", json!({"coupon": 0.07, "years": 12.3, "yield": 0.055})).unwrap();
        let b = Bond::of_years(12.3, 2.0, 0.07, 100.0);
        let (p, h) = (b.price(0.055), 1e-4);
        near(get(&out, "modified_duration"), (b.price(0.055 - h) - b.price(0.055 + h)) / (2.0 * h * p), 1e-5);
        near(get(&out, "convexity"), (b.price(0.055 - h) - 2.0 * p + b.price(0.055 + h)) / (h * h * p), 1e-3);
        // On a level curve effective and modified are one, and the keys share it out.
        near(get(&out, "effective_duration"), get(&out, "modified_duration"), 1e-5);
        near(get(&out, "effective_convexity"), get(&out, "convexity"), 1e-2);
        near(get(&out, "spread_over_curve"), 0.0, 1e-12);
        let keys = |v: &Value| v["key_rate_durations"].as_array().unwrap().iter().map(|k| get(k, "duration")).sum::<f64>();
        near(keys(&out), get(&out, "effective_duration"), 1e-5);
        let bent = json!({"coupon": 0.07, "years": 28.0, "clean_price": 97.0, "curve": super::super::curves::sample()});
        let out = run("bond", bent).unwrap();
        near(keys(&out), get(&out, "effective_duration"), 1e-5);
        assert!(get(&out, "spread_over_curve") > 0.02);
        let change = &out["price_change"];
        let (estimate, actual) = (get(change, "estimate"), get(change, "actual"));
        near(estimate, actual, 0.2);
        assert!((get(change, "from_duration") - actual).abs() > (estimate - actual).abs());
    }

    #[test]
    fn accrued_interest_by_hand() {
        // 6% twice a year to 15 November 2030, settled 10 March 2027: from 15 November
        // it is 115 days of 30/360, and 115 real ones out of 181.
        let of = |count: &str| {
            let input = json!({"coupon": 0.06, "settlement": "2027-03-10", "maturity": "2030-11-15", "day_count": count});
            run("bond", input).unwrap()
        };
        let all = [
            ("30/360", 3.0 * 115.0 / 180.0), ("act/360", 6.0 * 115.0 / 360.0), ("act/365", 6.0 * 115.0 / 365.0), ("act/act", 3.0 * 115.0 / 181.0),
        ];
        for (count, accrued) in all {
            let out = of(count);
            near(get(&out, "accrued_interest"), accrued, 1e-12);
            near(get(&out, "dirty_price"), get(&out, "clean_price") + accrued, 1e-12);
            assert_eq!(out["cash_flows"].as_array().unwrap().len(), 8);
        }
        near(get(&of("act/act")["cash_flows"][0], "years"), 0.5 * 66.0 / 181.0, 1e-12);
        // On a coupon date none is owed, and dates say the same as years.
        let on = run("bond", json!({"coupon": 0.06, "settlement": "2026-11-15", "maturity": "2030-11-15", "day_count": "act/act"})).unwrap();
        near(get(&on, "accrued_interest"), 0.0, 1e-15);
        near(get(&on, "clean_price"), get(&run("bond", json!({"coupon": 0.06, "years": 4.0})).unwrap(), "clean_price"), 1e-10);
        let day = |s| Day::parse(s).unwrap();
        assert_eq!(DayCount::Thirty360.days(day("2027-01-31"), day("2027-03-31")), 60.0);
        assert_eq!(DayCount::Thirty360.days(day("2027-01-15"), day("2027-03-31")), 76.0);
        assert!(run("bond", json!({"settlement": "2027-01-01"})).is_err());
        assert!(run("bond", json!({"settlement": "2027-01-01", "maturity": "2026-01-01"})).is_err());
        assert!(run("bond", json!({"settlement": "1950-01-01", "maturity": "2250-01-01", "frequency": 12})).is_err());
    }

    #[test]
    fn calls_set_the_worst_yield() {
        let calls = json!([{"years": 8.0, "price": 105.5}, {"years": 13.0, "price": 100.0}]);
        let out = run("bond", json!({"coupon": 0.11, "years": 18.0, "clean_price": 116.8973, "calls": calls})).unwrap();
        // Each yield prices the coupons up to its date and the call price then.
        for (k, n, price) in [(0, 16, 105.5), (1, 26, 100.0)] {
            let y = get(&out["calls"][k], "yield_to_call");
            let back: f64 = (1..=n).map(|j| 5.5 * (1.0 + y / 2.0).powi(-j)).sum::<f64>() + price * (1.0 + y / 2.0).powi(-n);
            near(back, 116.8973, 1e-9);
            assert!(get(&out, "yield_to_worst") <= y);
        }
        assert!(get(&out, "yield_to_worst") < get(&out, "yield"));
        // Called at par, a bond at par keeps its yield, on a coupon date or not.
        for years in [2.0, 2.25] {
            let par = json!({"coupon": 0.06, "years": 5.0, "clean_price": 100.0, "calls": [{"years": years, "price": 100.0}]});
            near(get(&run("bond", par).unwrap()["calls"][0], "yield_to_call"), 0.06, 1e-4);
        }
        assert!(run("bond", json!({"years": 5.0, "calls": [{"years": 5.0, "price": 100.0}]})).is_err());
    }

    #[test]
    fn floaters_against_fabozzi() {
        // Fabozzi's table for six years, the index at 10% and 80 points over it, twice
        // a year: 100 at a margin of 80, 99.3098 at 96.
        let of = |m: f64| {
            let input = json!({"years": 6.0, "frequency": 2, "index_rate": 0.1, "quoted_margin": 0.008, "discount_margin": m});
            run("floating_note", input).unwrap()
        };
        near(get(&of(0.008), "clean_price"), 100.0, 1e-11);
        near(get(&of(0.0096), "clean_price"), 99.3098, 5e-5);
        let back = run("floating_note", json!({"years": 6.2, "clean_price": 97.0, "current_coupon": 0.06})).unwrap();
        let margin = get(&back, "discount_margin");
        let again = run("floating_note", json!({"years": 6.2, "discount_margin": margin, "current_coupon": 0.06})).unwrap();
        near(get(&again, "clean_price"), 97.0, 1e-10);
        // Rates hardly touch it; its margin does.
        assert!(get(&back, "rate_duration") < 0.3 && get(&back, "spread_duration") > 4.0);
    }

    #[test]
    fn bills_against_fabozzi() {
        // 100 days, 97,569 for 100,000: a discount of 8.75%.
        let out = run("bill", json!({"face": 100_000.0, "days": 100, "price": 97_569.0})).unwrap();
        near(get(&out, "discount_rate"), 0.0875, 5e-5);
        let d = get(&out, "discount_rate");
        near(get(&out, "money_market_yield"), 360.0 * d / (360.0 - 100.0 * d), 1e-14);
        near(get(&out, "bond_equivalent_yield"), 365.0 * d / (360.0 - 100.0 * d), 1e-14);
        // Past half a year the yield prices the bill with one coupon in between.
        let out = run("bill", json!({"days": 300, "discount_rate": 0.06})).unwrap();
        let (y, x) = (get(&out, "bond_equivalent_yield"), 300.0 / 365.0);
        near(get(&out, "price") * (1.0 + y / 2.0) * (1.0 + (x - 0.5) * y), 100.0, 1e-11);
        let at = |days: i64| get(&run("bill", json!({"days": days})).unwrap(), "bond_equivalent_yield");
        near(at(182), at(183), 1e-3);
    }

    #[test]
    fn immunised_debts_survive_a_move() {
        let out = run("immunise", json!({})).unwrap();
        let bonds = out["bonds"].as_array().unwrap();
        near(bonds.iter().map(|b| get(b, "value")).sum(), get(&out["liability"], "present_value"), 1e-6);
        near(bonds.iter().map(|b| get(b, "share") * get(b, "macaulay_duration")).sum(), 7.0, 1e-12);
        assert!(out["gains_from_any_small_move"] == true && out["needs_a_short_sale"] == false);
        out["moves"].as_array().unwrap().iter().for_each(|m| assert!(get(m, "surplus") > 0.0, "{m}"));
        assert_eq!(run("immunise", json!({"years": 1.0})).unwrap()["needs_a_short_sale"], true);
        assert!(run("immunise", json!({"second_years": 3.0, "second_coupon": 0.04})).is_err());
    }

    #[test]
    fn matching_against_working_backwards() {
        // With a bond ending at each date the textbook way is from the last debt back:
        // buy its bond, take the coupons off the earlier debts, and go on.
        let bonds = [(0.05, 1.0, 100.0), (0.055, 2.0, 100.0), (0.06, 3.0, 100.0)];
        let debts = [10_000.0, 8_000.0, 12_000.0];
        let mut units = [0.0; 3];
        for k in (0..3).rev() {
            let coupons: f64 = (k + 1..3).map(|j| units[j] * bonds[j].0).sum();
            units[k] = (debts[k] - coupons) / (1.0 + bonds[k].0);
        }
        let out = run("cash_match", json!({
            "bonds": bonds.map(|(c, t, p)| json!({"coupon": c, "years": t, "price": p})),
            "liabilities": debts.iter().enumerate().map(|(k, d)| json!({"years": k + 1, "amount": d})).collect::<Vec<_>>(),
        })).unwrap();
        (0..3).for_each(|k| near(get(&out["bonds"][k], "face_amount"), units[k], 1e-6));
        near(get(&out, "cost"), units.iter().sum(), 1e-6);
        out["schedule"].as_array().unwrap().iter().for_each(|s| near(get(s, "cash_left_after"), 0.0, 1e-6));
        // No bond in time for the first debt: cash has to do. A dearer twin is left out.
        let out = run("cash_match", json!({
            "bonds": [{"coupon": 0.0, "years": 2.0, "price": 90.0}, {"coupon": 0.0, "years": 2.0, "price": 95.0}],
            "liabilities": [{"years": 1.0, "amount": 100.0}, {"years": 2.0, "amount": 200.0}],
        })).unwrap();
        near(get(&out, "cash_today"), 100.0, 1e-9);
        near(get(&out["bonds"][0], "face_amount"), 200.0, 1e-9);
        assert_eq!(get(&out["bonds"][1], "face_amount"), 0.0);
        // Many of each, at one price: ties must not send it in circles.
        let out = run("cash_match", json!({
            "bonds": (1..=40).map(|t| json!({"coupon": 0.04, "years": 0.5 * t as f64, "price": 100.0})).collect::<Vec<_>>(),
            "liabilities": (1..=80).map(|t| json!({"years": 0.25 * t as f64, "amount": 1_000.0})).collect::<Vec<_>>(),
            "frequency": 2, "reinvestment_rate": 0.02,
        })).unwrap();
        out["schedule"].as_array().unwrap().iter().for_each(|s| assert!(get(s, "cash_left_after") > -1e-6));
    }
}
