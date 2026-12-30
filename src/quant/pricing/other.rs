//! What lies between shares, bonds and funds: convertibles, inflation-linked
//! bonds, preferred shares, annuities, notes made of a bond and options, funds
//! with leverage, and what rolling futures or taxes do to a return.

use super::bonds::Bond;
use super::form::{choice, figure, flag, form, frequency, int, lines, matrix, money, num, or, rate, rows, tip, when};
use super::options::{black, Side};
use super::tools::norm;
use super::super::math::{root, Rng};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The coupon periods in `years`, which must be whole.
fn whole(years: f64, f: f64) -> Result<usize, String> {
    let n = (years * f).round();
    if n < 1.0 || (years * f - n).abs() > 1e-6 {
        return Err("the years must be a whole number of coupon periods".into());
    }
    Ok(n as usize)
}

/// The rate compounded `f` times a year, as one compounded yearly.
fn yearly(y: f64, f: f64) -> f64 {
    (1.0 + y / f).powf(f) - 1.0
}

// ---- convertible bonds -----------------------------------------------------

#[derive(Clone, Deserialize)]
struct Convertible {
    face: f64,
    coupon: f64,
    frequency: f64,
    years: f64,
    spot: f64,
    ratio: f64,
    volatility: f64,
    dividend_yield: f64,
    rate: f64,
    credit_spread: f64,
    call_price: Option<f64>,
    call_from: f64,
    put_price: Option<f64>,
    put_from: f64,
    steps: usize,
}

/// Value and delta on a binomial tree. The issuer may fail at any moment, at
/// the pace its credit spread pays for, and then bond and share are both worth
/// nothing (Ayache, Forsyth and Vetzal, 2003, with total default): until then
/// the share grows faster by that pace, and all is discounted with the spread.
/// Splitting the value into cash and shares, each with a rate of its own, as is
/// often done, makes it jump at the call price and the tree never settles.
fn on_tree(i: &Convertible, spot: f64) -> Result<(f64, f64), String> {
    let periods = whole(i.years, i.frequency)?;
    let each = i.steps.div_ceil(periods);
    let n = periods * each;
    let dt = i.years / n as f64;
    let up = (i.volatility * dt.sqrt()).exp();
    let cost = i.rate + i.credit_spread;
    let p = (((cost - i.dividend_yield) * dt).exp() - 1.0 / up) / (up - 1.0 / up);
    if !(0.0..=1.0).contains(&p) {
        return Err("the volatility is too low for these rates on a tree of so few steps".into());
    }
    let off = (-cost * dt).exp();
    let paid = i.face * i.coupon / i.frequency;
    // What it converts into, k ups less downs from now.
    let shares: Vec<f64> = (0..=2 * n).map(|k| i.ratio * spot * up.powi(k as i32 - n as i32)).collect();
    let mut row: Vec<f64> = (0..=n).map(|j| shares[2 * j].max(i.face) + paid).collect();
    let mut delta = 0.0;
    for m in (0..n).rev() {
        if m == 0 {
            delta = (row[1] - row[0]) / (spot * (up - 1.0 / up));
        }
        let t = m as f64 * dt;
        // Whoever is paid back gets the interest earned since the last coupon.
        let earned = paid * (m % each) as f64 / each as f64;
        let call = i.call_price.filter(|_| t >= i.call_from - 1e-9).map_or(f64::INFINITY, |c| c + earned);
        let put = i.put_price.filter(|_| t >= i.put_from - 1e-9).map_or(0.0, |x| x + earned);
        let coupon = if m > 0 && m % each == 0 { paid } else { 0.0 };
        for j in 0..=m {
            let held = off * (p * row[j + 1] + (1.0 - p) * row[j]);
            row[j] = held.min(call).max(put).max(shares[2 * j + n - m]) + coupon;
        }
    }
    Ok((row[0], delta))
}

fn bond_floor(i: &Convertible) -> Result<f64, String> {
    let n = whole(i.years, i.frequency)?;
    let off = |k: usize| (-(i.rate + i.credit_spread) * k as f64 / i.frequency).exp();
    Ok((1..=n).map(|k| i.face * i.coupon / i.frequency * off(k)).sum::<f64>() + i.face * off(n))
}

pub fn convertible(input: Value) -> Result<Value, String> {
    let i: Convertible = super::read(input)?;
    let (price, delta) = on_tree(&i, i.spot)?;
    let (floor, shares) = (bond_floor(&i)?, i.ratio * i.spot);
    // A picture needs no finer tree than this.
    let rough = Convertible { steps: i.steps.min(200), ..i.clone() };
    let mut curve = Vec::new();
    for k in 0..=32 {
        let s = i.spot * (0.4 + 0.05 * k as f64);
        curve.push(json!({"spot": s, "price": on_tree(&rough, s)?.0, "conversion_value": i.ratio * s, "bond_floor": floor}));
    }
    let more_income = i.face * i.coupon - shares * i.dividend_yield;
    Ok(json!({
        "price": price,
        "bond_floor": floor,
        "conversion_value": shares,
        "conversion_premium": if shares > 0.0 { price / shares - 1.0 } else { f64::NAN },
        "floor_premium": price / floor - 1.0,
        "option_part": price - floor,
        "delta": delta,
        "equity_share": delta * i.spot / price,
        "current_yield": i.face * i.coupon / price,
        "break_even_years": if more_income > 0.0 { (price - shares).max(0.0) / more_income } else { f64::NAN },
        "curve": curve,
    }))
}

// ---- inflation-linked bonds ------------------------------------------------

#[derive(Deserialize)]
struct Linked {
    face: f64,
    index_ratio: f64,
    real_coupon: f64,
    frequency: f64,
    years: f64,
    clean_price: f64,
    nominal_yield: f64,
    inflation: f64,
}

/// A bond whose principal follows prices (Fisher, 1930, on its yield against
/// that of an ordinary bond).
pub fn inflation_bond(input: Value) -> Result<Value, String> {
    let i: Linked = super::read(input)?;
    whole(i.years, i.frequency)?;
    let bond = Bond::of_years(i.years, i.frequency, i.real_coupon, 100.0);
    let real = bond.yield_at(i.clean_price).ok_or("no yield gives this price")?;
    let (real_a, nominal_a) = (yearly(real, i.frequency), yearly(i.nominal_yield, i.frequency));
    let risk = bond.risk(real);
    let principal = i.face * i.index_ratio;
    let held = |inflation: f64| (1.0 + real_a) * (1.0 + inflation) - 1.0;
    let even = (1.0 + nominal_a) / (1.0 + real_a) - 1.0;
    let by: Vec<Value> = (-2..=10)
        .map(|k| {
            let x = k as f64 / 100.0;
            json!({"inflation": x, "linked": held(x), "ordinary": nominal_a, "difference": held(x) - nominal_a})
        })
        .collect();
    Ok(json!({
        "real_yield": real,
        "break_even_inflation": even,
        "expected_return": held(i.inflation),
        "better": if i.inflation > even { "the inflation-linked bond" } else { "the ordinary bond" },
        "principal_now": principal,
        "cost": principal * i.clean_price / 100.0,
        "next_coupon": principal * i.real_coupon / i.frequency,
        "principal_at_end": principal * (1.0 + i.inflation).powf(i.years),
        "real_duration": risk[1],
        "by_inflation": by,
    }))
}

// ---- preferred shares ------------------------------------------------------

#[derive(Deserialize)]
struct Preferred {
    price: f64,
    par: f64,
    dividend: f64,
    required: f64,
    call_price: Option<f64>,
    call_years: f64,
}

/// A share with a fixed dividend, paid quarterly and for ever unless called.
pub fn preferred(input: Value) -> Result<Value, String> {
    let i: Preferred = super::read(input)?;
    let paid = i.par * i.dividend;
    let current = paid / i.price;
    let quarters = whole(i.call_years, 4.0)?;
    let to_call = i.call_price.and_then(|c| {
        let mut flows: Vec<(f64, f64)> = (1..=quarters).map(|k| (k as f64, paid / 4.0)).collect();
        flows[quarters - 1].1 += c;
        Bond { flows, f: 4.0, accrued: 0.0 }.yield_at(i.price)
    });
    let by: Vec<Value> = (-4..=8)
        .map(|k| i.required + k as f64 * 0.005)
        .filter(|y| *y > 0.0)
        .map(|y| json!({"required": y, "worth": paid / y, "change": paid / y / i.price - 1.0}))
        .collect();
    Ok(json!({
        "worth": paid / i.required,
        "above_price": paid / i.required / i.price - 1.0,
        "current_yield": current,
        "yield_to_call": to_call,
        "yield_to_worst": to_call.map_or(current, |y| y.min(current)),
        "duration": 1.0 / current,
        "dividend_a_year": paid,
        "by_yield": by,
    }))
}

// ---- annuities -------------------------------------------------------------

#[derive(Deserialize)]
struct Annuity {
    premium: f64,
    age: f64,
    payout: Option<f64>,
    increase: f64,
    guaranteed: usize,
    rate: f64,
    inflation: f64,
    modal_age: f64,
    spread: f64,
}

/// The chance of being alive `t` years on, by Gompertz's law of 1825 with the
/// commonest age of death `m` and the spread `b` (as in Milevsky, "The
/// Calculus of Retirement Income").
fn alive(age: f64, t: f64, m: f64, b: f64) -> f64 {
    (((age - m) / b).exp() * -(t / b).exp_m1()).exp()
}

/// An income for life, paid at the end of each year.
pub fn annuity(input: Value) -> Result<Value, String> {
    let i: Annuity = super::read(input)?;
    let years = (120.0 - i.age).ceil() as usize;
    let live = |t: f64| alive(i.age, t, i.modal_age, i.spread);
    let grown = |k: usize| (1.0 + i.increase).powi(k as i32 - 1);
    let off = |k: usize| (1.0 + i.rate).powi(-(k as i32));
    let factor: f64 = (1..=years).map(|k| if k <= i.guaranteed { 1.0 } else { live(k as f64) } * grown(k) * off(k)).sum();
    if !(factor > 0.0) {
        return Err("at this age and with this law of dying nothing would ever be paid".into());
    }
    let fair = i.premium / factor;
    let payout = i.payout.unwrap_or(fair);
    let (mut got, mut rows, mut even) = (0.0, Vec::new(), None);
    for k in 1..=years {
        got += payout * grown(k);
        if even.is_none() && got >= i.premium {
            even = Some(k);
        }
        // What was paid is lost if the holder dies early, so the rate may be far below 0.
        let worth = |y: f64| (1..=k).map(|j| payout * grown(j) * (1.0 + y).powi(-(j as i32))).sum::<f64>() - i.premium;
        rows.push(json!({
            "age": i.age + k as f64, "alive": live(k as f64), "payment": payout * grown(k), "in_todays_money": payout * grown(k) * (1.0 + i.inflation).powi(-(k as i32)),
            "received": got, "yearly_return": root(worth, -0.95, 10.0),
        }));
    }
    // Trapezoids of a tenth of a year.
    let expected = (0..years * 10).map(|k| 0.05 * (live(k as f64 / 10.0) + live((k + 1) as f64 / 10.0))).sum::<f64>();
    Ok(json!({
        "fair_payout": fair,
        "payout_rate": payout / i.premium,
        "worth_of_a_dollar": payout * factor / i.premium,
        "life_expectancy": i.age + expected,
        "money_back_at": even.map(|k| i.age + k as f64),
        "chance_of_money_back": even.map(|k| if k <= i.guaranteed { 1.0 } else { live(k as f64) }),
        "years": rows,
    }))
}

// ---- interest that follows an index ----------------------------------------

#[derive(Deserialize)]
struct Indexed {
    premium: f64,
    years: f64,
    participation: f64,
    cap: f64,
    floor: f64,
    spread: f64,
    growth: f64,
    dividend_yield: f64,
    volatility: f64,
    rate: f64,
}

impl Indexed {
    fn credited(&self, index: f64) -> f64 {
        (self.participation * index - self.spread).clamp(self.floor, self.cap)
    }
    /// The mean credit of a year when the index is expected at `f` times its
    /// start: the floor and a call spread, by Black's formula.
    fn mean(&self, f: f64) -> f64 {
        let call = |x: f64| black(Side::Call, f, 1.0 + (x + self.spread) / self.participation, self.volatility);
        self.floor + self.participation * (call(self.floor) - call(self.cap))
    }
    /// The chance that the credit stays at or below `x`.
    fn below(&self, x: f64) -> f64 {
        let k = 1.0 + (x + self.spread) / self.participation;
        if k <= 0.0 {
            return 0.0;
        }
        norm((k / (1.0 + self.growth)).ln() / self.volatility + 0.5 * self.volatility)
    }
}

pub fn indexed_annuity(input: Value) -> Result<Value, String> {
    let i: Indexed = super::read(input)?;
    if i.cap <= i.floor {
        return Err("the cap must be above the floor".into());
    }
    let mean = i.mean(1.0 + i.growth);
    let index = (1.0 + i.growth) * (1.0 + i.dividend_yield) - 1.0;
    let (ends, whole) = (i.premium * (1.0 + mean).powf(i.years), i.premium * (1.0 + index).powf(i.years));
    let curve: Vec<Value> = (-40..=40)
        .map(|k| {
            let x = k as f64 / 100.0;
            json!({"index": x, "credited": i.credited(x), "index_itself": x})
        })
        .collect();
    Ok(json!({
        "expected_credit": mean,
        "expected_index": index,
        "chance_of_floor": i.below(i.floor),
        "chance_of_cap": 1.0 - i.below(i.cap),
        "expected_end": ends,
        "index_end": whole,
        "given_up": whole - ends,
        "fair_value_of_credit": (i.mean((i.rate - i.dividend_yield).exp())) * (-i.rate).exp(),
        "interest_instead": i.rate.exp_m1() * (-i.rate).exp(),
        "curve": curve,
    }))
}

// ---- structured notes ------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    ReverseConvertible,
    CapitalProtected,
    Autocallable,
}

#[derive(Deserialize)]
struct Note {
    kind: Kind,
    years: f64,
    volatility: f64,
    dividend_yield: f64,
    rate: f64,
    credit_spread: f64,
    price: f64,
    coupon: f64,
    frequency: f64,
    barrier: f64,
    protection: f64,
    participation: f64,
    cap: Option<f64>,
    call_level: f64,
    coupon_barrier: f64,
    memory: bool,
    paths: usize,
    seed: u64,
}

impl Note {
    /// What the last day pays besides coupons, on 1, with the share at `s`.
    fn end(&self, s: f64) -> f64 {
        match self.kind {
            Kind::CapitalProtected => self.protection + self.participation * (s - 1.0).max(0.0).min(self.cap.unwrap_or(f64::INFINITY)),
            _ if s >= self.barrier => 1.0,
            _ => s.min(1.0),
        }
    }
}

struct Outcome {
    value: f64,
    loss: f64,
    if_lost: f64,
    life: f64,
    error: f64,
}

/// The mean over simulated paths, each used with its mirror image.
fn simulate(n: &Note, periods: usize) -> Outcome {
    let mut rng = Rng::new(n.seed);
    let dt = n.years / periods as f64;
    let (drift, sd) = ((n.rate - n.dividend_yield - 0.5 * n.volatility * n.volatility) * dt, n.volatility * dt.sqrt());
    let off: Vec<f64> = (1..=periods).map(|k| (-(n.rate + n.credit_spread) * k as f64 * dt).exp()).collect();
    let paid = n.coupon / n.frequency;
    let pairs = n.paths.div_ceil(2);
    let (mut sum, mut squares, mut lost, mut lost_by, mut life) = (0.0, 0.0, 0usize, 0.0, 0.0);
    for _ in 0..pairs {
        let z: Vec<f64> = (0..periods).map(|_| rng.normal()).collect();
        let mut pair = 0.0;
        for sign in [1.0, -1.0] {
            let (mut x, mut missed, mut value) = (0.0f64, 0.0, 0.0);
            for k in 0..periods {
                x += drift + sd * sign * z[k];
                let s = x.exp();
                if s >= n.coupon_barrier {
                    value += (paid + missed) * off[k];
                    missed = 0.0;
                } else if n.memory {
                    missed += paid;
                }
                let last = k + 1 == periods;
                if s >= n.call_level || last {
                    let back = if last { n.end(s) } else { 1.0 };
                    value += back * off[k];
                    life += (k + 1) as f64 * dt;
                    if back < 1.0 {
                        lost += 1;
                        lost_by += 1.0 - back;
                    }
                    break;
                }
            }
            pair += value / 2.0;
        }
        sum += pair;
        squares += pair * pair;
    }
    let (m, all) = (pairs as f64, 2.0 * pairs as f64);
    let value = sum / m;
    Outcome {
        value,
        loss: lost as f64 / all,
        if_lost: if lost > 0 { lost_by / lost as f64 } else { f64::NAN },
        life: life / all,
        error: ((squares / m - value * value).max(0.0) / m).sqrt(),
    }
}

/// Notes made of a bond and options, on a share or an index that starts at 1.
/// Chances are those with the share expected to grow at the interest rate.
pub fn structured_note(input: Value) -> Result<Value, String> {
    let n: Note = super::read(input)?;
    let periods = whole(n.years, n.frequency)?;
    if periods > 120 {
        return Err("at most 120 coupon dates".into());
    }
    let (r, t) = (n.rate + n.credit_spread, n.years);
    let (f, sd) = (((n.rate - n.dividend_yield) * t).exp(), n.volatility * t.sqrt());
    let end = (-r * t).exp();
    let coupons = (1..=periods).map(|k| n.coupon / n.frequency * (-r * k as f64 / n.frequency).exp()).sum::<f64>();
    let below = |k: f64| norm((k / f).ln() / sd + 0.5 * sd);
    let out = match n.kind {
        Kind::Autocallable => simulate(&n, periods),
        Kind::ReverseConvertible => {
            // Below the barrier the holder gets the share and not the money.
            let b = n.barrier.min(1.0);
            let loss = below(b);
            let short = loss - f * norm((b / f).ln() / sd - 0.5 * sd);
            Outcome { value: coupons + end * (1.0 - short), loss, if_lost: short / loss, life: t, error: 0.0 }
        }
        Kind::CapitalProtected => {
            let call = |k: f64| black(Side::Call, f, k, sd);
            let above = call(1.0) - n.cap.map_or(0.0, |c| call(1.0 + c));
            // Under full protection the holder needs some rise to be back at 1.
            let need = if n.protection >= 1.0 { 0.0 } else { (1.0 - n.protection) / n.participation.max(1e-12) };
            let loss = if n.protection >= 1.0 { 0.0 } else if n.cap.is_some_and(|c| c < need) { 1.0 } else { below(1.0 + need) };
            // What is short of 1, on average: 1 − protection, less what the rise up to `need` makes good.
            let good = call(1.0) - call(1.0 + need.min(n.cap.unwrap_or(f64::INFINITY)).min(1e12));
            let short = if loss >= 1.0 { 1.0 - n.protection - n.participation * above } else { (1.0 - n.protection) - n.participation * good };
            Outcome { value: end * (n.protection + n.participation * above), loss, if_lost: if loss > 0.0 { short / loss } else { f64::NAN }, life: t, error: 0.0 }
        }
    };
    let with = if n.kind == Kind::CapitalProtected { 0.0 } else { n.coupon * t };
    let curve: Vec<Value> = (0..=40)
        .map(|k| {
            let s = 0.05 * k as f64;
            json!({"share": s - 1.0, "note": n.end(s) + if n.kind == Kind::ReverseConvertible { with } else { 0.0 } - 1.0, "share_itself": s - 1.0})
        })
        .collect();
    Ok(json!({
        "kind": n.kind,
        "value": out.value * 100.0,
        "price": n.price,
        "hidden_cost": n.price - out.value * 100.0,
        "hidden_cost_a_year": (n.price - out.value * 100.0) / n.price / out.life,
        "chance_of_loss": out.loss,
        "loss_if_lost": out.if_lost,
        "expected_life": out.life,
        "simulation_error": out.error * 100.0,
        "curve": curve,
    }))
}

// ---- funds with leverage ---------------------------------------------------

#[derive(Deserialize)]
struct Leveraged {
    leverage: f64,
    index_return: f64,
    volatility: f64,
    years: f64,
    rate: f64,
    fee: f64,
}

/// A fund that sets its leverage right every day, in the limit of doing so all
/// the time (Avellaneda and Zhang, 2010, "Path-dependence of leveraged ETF
/// returns").
pub fn leveraged_fund(input: Value) -> Result<Value, String> {
    let i: Leveraged = super::read(input)?;
    let l = i.leverage;
    let decay = |v: f64| -0.5 * (l * l - l) * v * v * i.years;
    let costs = -((l - 1.0) * i.rate + i.fee) * i.years;
    let fund = |a: f64, v: f64| (l * i.years * a.ln_1p() + decay(v) + costs).exp_m1();
    let whole = |a: f64| (i.years * a.ln_1p()).exp_m1();
    let (made, index) = (fund(i.index_return, i.volatility), whole(i.index_return));
    let moves: Vec<f64> = (-6..=6).map(|k| k as f64 / 10.0).collect();
    let vols = [0.1, 0.2, 0.3, 0.4, 0.6, 0.8];
    let curve: Vec<Value> = (-12..=12)
        .map(|k| {
            let a = k as f64 / 20.0;
            json!({"index": a, "fund": fund(a, i.volatility), "times": (l * whole(a)).max(-1.0)})
        })
        .collect();
    Ok(json!({
        "fund_return": made,
        "index_total": index,
        "times_index": l * index,
        "difference": made - l * index,
        "lost_to_swings": decay(i.volatility).exp_m1(),
        "lost_to_costs": costs.exp_m1(),
        "index_needed": if l != 0.0 { (-(decay(i.volatility) + costs) / (l * i.years)).exp_m1() } else { f64::NAN },
        "curve": curve,
        "grid": {"moves": moves, "volatilities": vols, "returns": moves.iter().map(|a| vols.iter().map(|v| fund(*a, *v)).collect::<Vec<_>>()).collect::<Vec<_>>()},
    }))
}

// ---- rolling futures -------------------------------------------------------

#[derive(Deserialize)]
struct Roll {
    near: f64,
    far: f64,
    months: f64,
    spot_change: f64,
    collateral: f64,
}

/// The three sources of a commodity future's return: the price, the roll into
/// the next contract, and the interest on the money put aside (Erb and
/// Harvey, 2006).
pub fn roll_yield(input: Value) -> Result<Value, String> {
    let i: Roll = super::read(input)?;
    let roll = (i.near / i.far).powf(12.0 / i.months) - 1.0;
    let excess = (1.0 + i.spot_change) * (1.0 + roll) - 1.0;
    Ok(json!({
        "roll_yield": roll,
        "shape": if i.far > i.near { "contango: later contracts cost more, so rolling loses" } else if i.far < i.near { "backwardation: later contracts cost less, so rolling earns" } else { "flat" },
        "excess_return": excess,
        "total_return": excess + i.collateral,
        "price_rise_needed": 1.0 / (1.0 + roll) - 1.0,
        "parts": [
            {"part": "Price", "value": i.spot_change}, {"part": "Roll", "value": excess - i.spot_change}, {"part": "Interest on collateral", "value": i.collateral},
        ],
    }))
}

// ---- taxes -----------------------------------------------------------------

#[derive(Deserialize)]
struct Taxed {
    amount: f64,
    years: usize,
    income: f64,
    growth: f64,
    income_tax: f64,
    gains_tax: f64,
    tax_later: f64,
}

/// The same investment in an account taxed each year, in one taxed at the end
/// only, and in one that isn't taxed. `amount` is what is left after tax now.
pub fn after_tax(input: Value) -> Result<Value, String> {
    let i: Taxed = super::read(input)?;
    let all = 1.0 + i.income + i.growth;
    let before = i.amount / (1.0 - i.income_tax);
    let (mut value, mut basis, mut path) = (i.amount, i.amount, vec![json!({"year": 0, "taxed": i.amount, "deferred": before * (1.0 - i.tax_later), "free": i.amount})]);
    let mut last = (i.amount, 0.0, i.amount);
    for y in 1..=i.years {
        let kept = value * i.income * (1.0 - i.income_tax);
        value = value * (1.0 + i.growth) + kept;
        basis += kept;
        let free = i.amount * all.powi(y as i32);
        last = (value - (value - basis) * i.gains_tax, before * all.powi(y as i32) * (1.0 - i.tax_later), free);
        path.push(json!({"year": y, "taxed": last.0, "deferred": last.1, "free": last.2}));
    }
    let a_year = |end: f64| (end / i.amount).powf(1.0 / i.years as f64) - 1.0;
    Ok(json!({
        "taxed": last.0,
        "deferred": last.1,
        "free": last.2,
        "yearly": {"taxed": a_year(last.0), "deferred": a_year(last.1), "free": a_year(last.2)},
        "tax_drag": a_year(last.2) - a_year(last.0),
        "worth_of_deferral": last.1 - last.0,
        "path": path,
    }))
}

// ---- what is asked for and shown -------------------------------------------

const GROUP: &str = "Other investments";

pub fn forms() -> Vec<Value> {
    let years = |label: &str, default: f64, max: f64| num("years", label, default, 0.25, max);
    let notes = ["reverse_convertible", "autocallable"];
    vec![
        form("convertible", GROUP, "Convertible bond",
            "A bond that can be swapped for shares: what it is worth, and how far it moves with the share.",
            vec![
                money("face", "Face value", 1000.0, 1e-6, 1e12), rate("coupon", "Coupon", 0.03, 0.0, 1.0), frequency("frequency", "Coupons are paid", 2),
                years("Years to maturity", 5.0, 40.0), money("spot", "Share price now", 40.0, 1e-6, 1e9),
                tip(num("ratio", "Shares for each bond", 20.0, 0.0, 1e9), "The conversion ratio."), rate("volatility", "Volatility of the share", 0.3, 0.01, 3.0),
                rate("dividend_yield", "Dividend yield", 0.01, 0.0, 0.5), rate("rate", "Safe interest rate", 0.04, -0.05, 0.5),
                tip(rate("credit_spread", "Credit spread", 0.03, 0.0, 1.0), "What the issuer pays above safe bonds. If it fails, the bond and the share are both taken to be worth nothing."),
                tip(or(money("call_price", "Issuer may call it at", 1100.0, 0.0, 1e12), "never"), "Leave empty if it can't. The holder gets the interest earned on top, and may still convert."),
                num("call_from", "From year", 3.0, 0.0, 40.0),
                tip(or(money("put_price", "Holder may hand it back at", Value::Null, 0.0, 1e12), "never"), "Leave empty if there is no such right."), num("put_from", "From year", 3.0, 0.0, 40.0),
                int("steps", "Steps of the tree", 300, 10, 600),
            ], vec![
                figure("price", "Worth", "money"), tip(figure("bond_floor", "As a plain bond", "money"), "What it would be worth without the right to convert."),
                tip(figure("conversion_value", "As shares now", "money"), "What the shares it can be swapped for are worth."),
                tip(figure("conversion_premium", "Paid above the shares", "rate"), "The conversion premium."), figure("floor_premium", "Paid above the plain bond", "rate"),
                tip(figure("option_part", "Worth of the right to convert", "money"), "After what the issuer's right to call takes from it."),
                tip(figure("delta", "Moves like this many shares", "number"), "The delta: shares to sell short against one bond."),
                tip(figure("equity_share", "Behaves like a share by", "rate"), "How much of a 1% move of the share it makes."),
                figure("current_yield", "Coupon over price", "rate"),
                tip(figure("break_even_years", "Years for income to earn back the premium", "number"), "The coupon over the dividends of the shares, against what is paid above them."),
                lines("curve", "Worth by share price", ("spot", "money"), &[("price", "Convertible", "money"), ("conversion_value", "As shares", "money"), ("bond_floor", "As a plain bond", "money")]),
            ]),
        form("inflation_bond", GROUP, "Inflation-linked bond",
            "A bond whose principal grows with prices, against an ordinary one: which is better depends on the inflation to come.",
            vec![
                money("face", "Face value", 1000.0, 1e-6, 1e12), tip(num("index_ratio", "Index ratio", 1.08, 0.1, 100.0), "How much prices rose since the issue."),
                rate("real_coupon", "Coupon above inflation", 0.0125, 0.0, 0.5), frequency("frequency", "Coupons are paid", 2), years("Years to maturity", 10.0, 50.0),
                tip(num("clean_price", "Price", 96.0, 1.0, 1000.0), "For 100 of principal, before inflation is added."),
                tip(rate("nominal_yield", "Yield of an ordinary bond", 0.044, -0.05, 1.0), "Of the same years and issuer."), rate("inflation", "Inflation you expect", 0.025, -0.1, 1.0),
            ], vec![
                figure("real_yield", "Yield above inflation", "rate"),
                tip(figure("break_even_inflation", "Inflation at which both are the same", "rate"), "With more inflation than this the linked bond does better."),
                figure("better", "Better, if you are right", "text"), figure("expected_return", "Its yearly return, if you are right", "rate"),
                figure("principal_now", "Principal now", "money"), figure("cost", "Cost of one bond", "money"), figure("next_coupon", "Next coupon", "money"),
                figure("principal_at_end", "Principal at the end, if you are right", "money"),
                tip(figure("real_duration", "Duration to real rates", "number"), "The price falls by about this many percent when real rates rise by one point."),
                lines("by_inflation", "Yearly return by inflation", ("inflation", "rate"), &[("linked", "Inflation-linked", "rate"), ("ordinary", "Ordinary", "rate")]),
                rows("by_inflation", "The same as a table", &[("inflation", "Inflation", "rate"), ("linked", "Inflation-linked", "rate"), ("ordinary", "Ordinary", "rate"), ("difference", "Difference", "rate")]),
            ]),
        form("preferred", GROUP, "Preferred share",
            "A share with a fixed dividend and no end: what it yields, also if the issuer buys it back, and how rates move it.",
            vec![
                money("price", "Price", 26.0, 1e-6, 1e9), money("par", "Face value", 25.0, 1e-6, 1e9), rate("dividend", "Dividend, of the face value", 0.06, 0.0001, 1.0),
                rate("required", "Yield you ask for", 0.055, 0.0001, 1.0), tip(or(money("call_price", "Issuer may buy it back at", 25.0, 0.01, 1e9), "never"), "Leave empty if it can't."),
                tip(num("call_years", "After years", 3.0, 0.25, 50.0), "In whole quarters."),
            ], vec![
                figure("worth", "Worth at the yield you ask for", "money"), figure("above_price", "Above the price", "rate"), tip(figure("current_yield", "Dividend over price", "rate"), "If it is never bought back."),
                figure("yield_to_call", "Yield if bought back", "rate"), tip(figure("yield_to_worst", "Yield to count on", "rate"), "The lower of the two."),
                tip(figure("duration", "Duration", "number"), "The price falls by about this many percent when yields rise by one point."), figure("dividend_a_year", "Dividend a year", "money"),
                rows("by_yield", "Worth by the yield asked for", &[("required", "Yield", "rate"), ("worth", "Worth", "money"), ("change", "Against the price", "rate")]),
            ]),
        form("annuity", GROUP, "Income for life",
            "Money handed to an insurer for a yearly income until death: whether the offer is fair, and what it returns at each age.",
            vec![
                money("premium", "Money paid in", 100_000.0, 1e-6, 1e15), num("age", "Age now", 65.0, 20.0, 110.0),
                tip(or(money("payout", "Yearly income offered", 7_000.0, 0.0, 1e15), "the fair one"), "Leave empty to use the fair one."), rate("increase", "It rises each year by", 0.0, -0.1, 0.5),
                int("guaranteed", "Years paid even after death", 0, 0, 40), rate("rate", "Interest rate", 0.045, -0.02, 0.5), rate("inflation", "Inflation", 0.025, -0.05, 0.5),
                tip(num("modal_age", "Commonest age of death", 88.0, 60.0, 110.0), "Of people like you; about 88 for healthy buyers in rich countries."),
                tip(num("spread", "Spread of that age, years", 10.0, 2.0, 30.0), "How widely ages of death lie around it; about 10."),
            ], vec![
                tip(figure("fair_payout", "Fair yearly income", "money"), "What an insurer without costs or profit could pay."),
                tip(figure("worth_of_a_dollar", "You get back, of each 1 paid in", "number"), "Expected payments at today's worth. Below 1 the rest is the insurer's cost and profit."),
                figure("payout_rate", "Income over money paid in", "rate"), figure("life_expectancy", "Average age of death", "number"),
                figure("money_back_at", "Money is back at age", "number"), figure("chance_of_money_back", "Chance to get it back", "rate"),
                lines("years", "Yearly return if you die at this age", ("age", "number"), &[("yearly_return", "Return a year", "rate"), ("alive", "Chance to live so long", "rate")]),
                rows("years", "Year by year", &[("age", "Age", "number"), ("alive", "Chance to be alive", "rate"), ("payment", "Payment", "money"), ("in_todays_money", "In today's money", "money"), ("received", "Received so far", "money"), ("yearly_return", "Return a year", "rate")]),
            ]),
        form("indexed_annuity", GROUP, "Savings that follow an index",
            "Interest tied to a share index with a floor and a cap, as in indexed annuities: how much of the index is really passed on.",
            vec![
                money("premium", "Money paid in", 100_000.0, 1e-6, 1e15), num("years", "Years", 10.0, 1.0, 60.0),
                tip(rate("participation", "Part of the index's rise", 1.0, 0.01, 10.0), "The participation rate."), rate("cap", "Most credited in a year", 0.07, -0.5, 10.0),
                rate("floor", "Least credited in a year", 0.0, -1.0, 1.0), rate("spread", "Taken off first", 0.0, 0.0, 0.5),
                tip(rate("growth", "Index expected to rise each year by", 0.07, -0.5, 1.0), "Without dividends, which are not passed on."), rate("dividend_yield", "Dividends of the index", 0.018, 0.0, 0.5),
                rate("volatility", "Volatility of the index", 0.17, 0.01, 3.0), rate("rate", "Interest rate", 0.04, -0.05, 0.5),
            ], vec![
                figure("expected_credit", "Expected a year", "rate"), figure("expected_index", "Expected of the index with dividends", "rate"),
                figure("chance_of_floor", "Chance of a year at the floor", "rate"), figure("chance_of_cap", "Chance of a year at the cap", "rate"),
                tip(figure("expected_end", "At the end, at that rate", "money"), "The expected yearly credit, compounded."), figure("index_end", "In the index itself", "money"), figure("given_up", "Given up", "money"),
                tip(figure("fair_value_of_credit", "What a year's credit is worth now", "rate"), "By option prices, of the money paid in."),
                tip(figure("interest_instead", "What a year's plain interest is worth now", "rate"), "If the credit is worth less than this, the insurer keeps the difference."),
                lines("curve", "Credited by what the index does", ("index", "rate"), &[("credited", "Credited", "rate"), ("index_itself", "Index", "rate")]),
            ]),
        form("structured_note", GROUP, "Structured note",
            "A bank's note made of a bond and options: what it is worth against its price, and how often it loses money.",
            vec![
                choice("kind", "Note", "autocallable", &[("autocallable", "Autocallable: may be paid back early"), ("reverse_convertible", "Reverse convertible: high coupon, paid back in shares after a fall"), ("capital_protected", "Capital protected: part of the rise")]),
                years("Years", 3.0, 30.0), rate("volatility", "Volatility of the share", 0.25, 0.01, 3.0), rate("dividend_yield", "Dividend yield", 0.02, 0.0, 0.5), rate("rate", "Safe interest rate", 0.04, -0.05, 0.5),
                tip(rate("credit_spread", "Credit spread of the bank", 0.01, 0.0, 1.0), "The note is only as good as the bank."), num("price", "Price", 100.0, 1.0, 1000.0),
                when(rate("coupon", "Coupon a year", 0.08, 0.0, 2.0), "kind", &notes), frequency("frequency", "Dates", 4),
                when(tip(rate("barrier", "Money is safe down to", 0.7, 0.0, 1.0), "Share price at the end, of its start. Below it the loss is that of the share."), "kind", &notes),
                when(rate("protection", "Paid back at least", 0.95, 0.0, 2.0), "kind", &["capital_protected"]), when(rate("participation", "Part of the rise", 0.8, 0.0, 10.0), "kind", &["capital_protected"]),
                when(tip(or(rate("cap", "Rise counts up to", Value::Null, 0.0, 100.0), "no limit"), "Leave empty for no limit."), "kind", &["capital_protected"]),
                when(tip(rate("call_level", "Paid back early from", 1.0, 0.01, 100.0), "Share price at a date, of its start."), "kind", &["autocallable"]),
                when(rate("coupon_barrier", "Coupon is paid from", 0.7, 0.0, 100.0), "kind", &["autocallable"]), when(flag("memory", "Missed coupons are paid later", true), "kind", &["autocallable"]),
                when(int("paths", "Simulated paths", 40_000, 100, 200_000), "kind", &["autocallable"]), when(int("seed", "Seed", 1, 0, 1_000_000), "kind", &["autocallable"]),
            ], vec![
                tip(figure("value", "Worth", "number"), "By option prices, against a price of 100 or whatever is asked."), figure("price", "Price", "number"),
                tip(figure("hidden_cost", "Paid above its worth", "number"), "What the bank keeps for costs and profit."), figure("hidden_cost_a_year", "The same a year", "rate"),
                tip(figure("chance_of_loss", "Chance of less than 100 back", "rate"), "Before coupons, if the share grows at the interest rate less dividends."),
                tip(figure("loss_if_lost", "Average loss then", "rate"), "Before coupons."), tip(figure("expected_life", "Average years until it is paid back", "number"), "Early repayment included."),
                tip(figure("simulation_error", "Give or take", "number"), "Standard error of the worth, from simulating it."),
                lines("curve", "Result at the end by the share's result", ("share", "rate"), &[("note", "Note", "rate"), ("share_itself", "Share", "rate")]),
            ]),
        form("leveraged_fund", GROUP, "Leveraged fund",
            "A fund that gives a multiple of each day's move: why it doesn't give that multiple over a year.",
            vec![
                num("leverage", "Multiple of the day's move", 3.0, -5.0, 5.0), rate("index_return", "Index a year", 0.1, -0.95, 10.0), rate("volatility", "Volatility of the index", 0.25, 0.0, 3.0),
                years("Years", 1.0, 30.0), rate("rate", "Interest rate", 0.04, -0.05, 0.5), rate("fee", "Fee a year", 0.0095, 0.0, 0.2),
            ], vec![
                figure("fund_return", "The fund makes", "rate"), tip(figure("times_index", "The multiple of the index", "rate"), "What one might expect it to make."), figure("difference", "Difference", "rate"),
                figure("index_total", "The index makes", "rate"), tip(figure("lost_to_swings", "Lost to ups and downs", "rate"), "The part that volatility takes, whichever way the index goes."),
                figure("lost_to_costs", "Lost to interest and fees", "rate"), figure("index_needed", "Index needed a year to break even", "rate"),
                lines("curve", "Result by the index a year", ("index", "rate"), &[("fund", "Fund", "rate"), ("times", "Multiple of the index", "rate")]),
                {
                    let mut grid = matrix("grid.returns", "Result by index a year (down) and volatility (across)", "grid.moves", "grid.volatilities", "rate");
                    grid["rows_type"] = json!("rate");
                    grid["cols_type"] = json!("rate");
                    grid
                },
            ]),
        form("roll_yield", GROUP, "Rolling futures",
            "A fund of commodity futures sells each contract before it ends and buys the next: what that adds or costs.",
            vec![
                money("near", "Price of the contract sold", 80.0, 1e-6, 1e9), money("far", "Price of the contract bought", 81.0, 1e-6, 1e9), num("months", "Months between them", 1.0, 0.1, 120.0),
                rate("spot_change", "The commodity itself, a year", 0.05, -0.99, 100.0), rate("collateral", "Interest on the money put aside", 0.04, -0.05, 1.0),
            ], vec![
                figure("total_return", "Return a year", "rate"), figure("roll_yield", "From rolling, a year", "rate"), figure("shape", "Shape of the prices", "text"),
                tip(figure("excess_return", "Without the interest", "rate"), "The excess return."), tip(figure("price_rise_needed", "Rise needed to make up for the roll", "rate"), "Of the commodity, a year."),
                json!({"key": "parts", "label": "Where it comes from", "show": "bars", "name": "part", "value": "value", "type": "rate"}),
            ]),
        form("after_tax", GROUP, "Taxed now, later or never",
            "The same investment in three kinds of account: taxed every year, taxed when the money is taken out, and never taxed.",
            vec![
                tip(money("amount", "Money, after tax", 10_000.0, 1e-6, 1e15), "The account taxed later takes it before tax, so more goes in."), int("years", "Years", 20, 1, 80),
                tip(rate("income", "Interest and dividends a year", 0.03, 0.0, 1.0), "Taxed each year."), tip(rate("growth", "Rise in price a year", 0.04, -0.5, 1.0), "Taxed when sold."),
                rate("income_tax", "Tax on income now", 0.25, 0.0, 0.95), rate("gains_tax", "Tax on gains", 0.15, 0.0, 0.95), rate("tax_later", "Tax on income later", 0.2, 0.0, 0.95),
            ], vec![
                figure("taxed", "Taxed every year", "money"), figure("deferred", "Taxed when taken out", "money"), figure("free", "Never taxed", "money"),
                figure("yearly.taxed", "Taxed every year, return", "rate"), figure("yearly.deferred", "Taxed when taken out, return", "rate"), figure("yearly.free", "Never taxed, return", "rate"),
                tip(figure("tax_drag", "Taxes cost a year", "rate"), "Never taxed less taxed every year."), figure("worth_of_deferral", "Gained by being taxed later", "money"),
                lines("path", "Left after tax if sold in this year", ("year", "integer"), &[("taxed", "Taxed every year", "money"), ("deferred", "Taxed when taken out", "money"), ("free", "Never taxed", "money")]),
            ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tools::near;
    use super::*;

    fn get(v: &Value, key: &str) -> f64 {
        key.split('.').fold(v, |v, k| &v[k]).as_f64().unwrap_or_else(|| panic!("no {key} in {v}"))
    }
    fn go(name: &str, input: Value) -> Value {
        run(name, input).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    #[test]
    fn a_convertible_is_a_bond_and_a_call() {
        // Without shares to swap for it is the plain bond.
        let plain = go("convertible", json!({"ratio": 0, "call_price": 1e12}));
        near(get(&plain, "price"), get(&plain, "bond_floor"), 1e-9);
        // Without coupons, dividends, credit risk or calls: a zero-coupon bond
        // and 20 calls struck at 50 by Black and Scholes.
        let q = json!({"coupon": 0, "dividend_yield": 0, "credit_spread": 0, "call_price": 1e12, "steps": 600});
        let v = go("convertible", q);
        let off = (-0.04f64 * 5.0).exp();
        let call = black(Side::Call, 40.0, 50.0 * off, 0.3 * 5f64.sqrt());
        near(get(&v, "price"), 1000.0 * off + 20.0 * call, 0.5);
        // With credit risk the same at a rate 3% higher: what fails is worth nothing.
        let q = json!({"coupon": 0, "dividend_yield": 0, "call_price": null, "steps": 600});
        let off = (-0.07f64 * 5.0).exp();
        let call = black(Side::Call, 40.0, 50.0 * off, 0.3 * 5f64.sqrt());
        near(get(&go("convertible", q), "price"), 1000.0 * off + 20.0 * call, 0.5);
        // The tree settles: more steps don't change what it says.
        let all: Vec<f64> = [100, 200, 300, 400, 500, 600].iter().map(|s| get(&go("convertible", json!({"steps": s})), "price")).collect();
        assert!(all.iter().all(|x| (x - all[5]).abs() < 1.5), "{all:?}");
        // A bond that must be converted as soon as it is called: its shares.
        let deep = go("convertible", json!({"spot": 90, "call_from": 0}));
        near(get(&deep, "price"), 1800.0, 1e-9);
        // The issuer's right to call takes from it, the holder's to hand it back adds.
        let free = get(&go("convertible", json!({"call_price": null})), "price");
        near(free, get(&go("convertible", json!({"call_price": 1e12})), "price"), 1e-9);
        let called = get(&go("convertible", json!({})), "price");
        let both = get(&go("convertible", json!({"put_price": 1000})), "price");
        assert!(called < free && both > called, "{called} {free} {both}");
        // Never less than its shares, nor when far in the money much more.
        let curve = go("convertible", json!({}))["curve"].as_array().unwrap().clone();
        assert!(curve.iter().all(|c| get(c, "price") >= get(c, "conversion_value") - 1e-9));
        // And always more for a dearer share.
        assert!(curve.windows(2).all(|c| get(&c[1], "price") > get(&c[0], "price")));
        assert!(run("convertible", json!({"years": 1.3})).is_err());
    }

    #[test]
    fn inflation_bonds_break_even_by_fisher() {
        // At par the real yield is the coupon.
        let v = go("inflation_bond", json!({"clean_price": 100, "real_coupon": 0.02, "nominal_yield": 0.05, "frequency": 1, "inflation": 0.03}));
        near(get(&v, "real_yield"), 0.02, 1e-12);
        near(get(&v, "break_even_inflation"), 1.05 / 1.02 - 1.0, 1e-12);
        near(get(&v, "expected_return"), 1.02 * 1.03 - 1.0, 1e-12);
        near(get(&v, "principal_now"), 1080.0, 1e-9);
        near(get(&v, "next_coupon"), 21.6, 1e-9);
        assert_eq!(v["better"], "the inflation-linked bond");
        // Cash flows of a bond held through 3% inflation, discounted at that return.
        let sum: f64 = (1..=10).map(|k| (if k == 10 { 102.0 } else { 2.0 }) * 1.03f64.powi(k) / (1.02f64 * 1.03).powi(k)).sum();
        near(sum, 100.0, 1e-9);
    }

    #[test]
    fn preferred_by_hand() {
        // 1.50 a year: 5.769% at 26, worth 27.27 at 5.5%.
        let v = go("preferred", json!({}));
        near(get(&v, "current_yield"), 1.5 / 26.0, 1e-15);
        near(get(&v, "worth"), 1.5 / 0.055, 1e-12);
        let y = get(&v, "yield_to_call") / 4.0;
        let back: f64 = (1..=12).map(|k| 0.375 / (1.0 + y).powi(k)).sum::<f64>() + 25.0 / (1.0 + y).powi(12);
        near(back, 26.0, 1e-9);
        assert_eq!(v["yield_to_worst"], v["yield_to_call"]);
        // Bought at its face value both yields are the dividend.
        near(get(&go("preferred", json!({"price": 25})), "yield_to_call"), 0.06, 1e-12);
    }

    #[test]
    fn annuities_follow_gompertz() {
        near(alive(65.0, 0.0, 88.0, 10.0), 1.0, 1e-15);
        // Living to 75 and from there to 85 is living to 85.
        near(alive(65.0, 10.0, 88.0, 10.0) * alive(75.0, 10.0, 88.0, 10.0), alive(65.0, 20.0, 88.0, 10.0), 1e-14);
        // The commonest age of death is where the density −S' is highest.
        let density = |x: f64| alive(20.0, x - 20.0 - 0.01, 88.0, 10.0) - alive(20.0, x - 20.0 + 0.01, 88.0, 10.0);
        assert!(density(88.0) > density(87.0) && density(88.0) > density(89.0));
        // At its fair price an annuity gives back what was paid in.
        let v = go("annuity", json!({}));
        let fair = get(&v, "fair_payout");
        near(get(&go("annuity", json!({"payout": fair})), "worth_of_a_dollar"), 1.0, 1e-12);
        near(get(&v, "worth_of_a_dollar"), 7000.0 / fair, 1e-12);
        // 100,000 in payments of 7,000 is back after 15, at 80.
        near(get(&v, "money_back_at"), 80.0, 1e-12);
        near(get(&v, "chance_of_money_back"), alive(65.0, 15.0, 88.0, 10.0), 1e-15);
        // All guaranteed for 40 years with nobody alive after: a plain annuity.
        let sure = go("annuity", json!({"age": 80, "guaranteed": 40}));
        near(get(&sure, "fair_payout"), 100_000.0 * 0.045 / (1.0 - 1.045f64.powi(-40)), 1e-6);
        // Whoever lives 14 years and 2/7 has made 0%: just before, a loss.
        assert!(get(&v["years"][13], "yearly_return") < 0.0 && get(&v["years"][14], "yearly_return") > 0.0);
    }

    #[test]
    fn indexed_credits_against_simulation() {
        let v = go("indexed_annuity", json!({"participation": 0.8, "spread": 0.01, "floor": 0.0, "cap": 0.07}));
        let (mut r, n) = (Rng::new(3), 400_000);
        let (mut sum, mut low, mut high) = (0.0, 0, 0);
        for _ in 0..n {
            let x = 1.07 * (0.17 * r.normal() - 0.17f64.powi(2) / 2.0).exp() - 1.0;
            let c = 0.8 * x - 0.01;
            sum += c.clamp(0.0, 0.07);
            low += (c <= 0.0) as i32;
            high += (c >= 0.07) as i32;
        }
        let n = n as f64;
        near(get(&v, "expected_credit"), sum / n, 3e-4);
        near(get(&v, "chance_of_floor"), low as f64 / n, 4e-3);
        near(get(&v, "chance_of_cap"), high as f64 / n, 4e-3);
        assert!(run("indexed_annuity", json!({"cap": 0.0})).is_err());
    }

    #[test]
    fn notes_against_their_parts() {
        let base = json!({"years": 2, "frequency": 1, "volatility": 0.25, "dividend_yield": 0.02, "rate": 0.04, "credit_spread": 0.01});
        let with = |more: Value| {
            let mut q = base.clone();
            super::super::join(&mut q, more);
            go("structured_note", q)
        };
        let (off, f, sd) = ((-0.05f64 * 2.0).exp(), (0.02f64 * 2.0).exp(), 0.25 * 2f64.sqrt());
        let coupons = 0.08 * ((-0.05f64).exp() + off);
        // With the barrier at the start it is a bond less a put.
        let v = with(json!({"kind": "reverse_convertible", "barrier": 1.0}));
        near(get(&v, "value"), 100.0 * (coupons + off * (1.0 - black(Side::Put, f, 1.0, sd))), 1e-9);
        // One that can't be paid back early and always pays coupons is the same note.
        for barrier in [0.7, 1.0] {
            let closed = with(json!({"kind": "reverse_convertible", "barrier": barrier}));
            let walked = with(json!({"kind": "autocallable", "barrier": barrier, "call_level": 100, "coupon_barrier": 0, "paths": 200_000}));
            near(get(&walked, "value"), get(&closed, "value"), 4.0 * get(&walked, "simulation_error"));
            near(get(&walked, "chance_of_loss"), get(&closed, "chance_of_loss"), 5e-3);
            near(get(&walked, "loss_if_lost"), get(&closed, "loss_if_lost"), 5e-3);
            near(get(&walked, "expected_life"), 2.0, 1e-12);
        }
        // Protection and part of a call; the average loss by adding it up.
        for more in [json!({}), json!({"cap": 0.2}), json!({"cap": 0.03})] {
            let mut q = json!({"kind": "capital_protected", "protection": 0.95, "participation": 0.8});
            super::super::join(&mut q, more.clone());
            let (v, cap) = (with(q), more["cap"].as_f64().unwrap_or(1e9));
            let (mut r, n) = (Rng::new(5), 400_000);
            let (mut value, mut lost, mut by) = (0.0, 0.0, 0.0);
            for _ in 0..n {
                let s = f * (sd * r.normal() - sd * sd / 2.0).exp();
                let back = 0.95 + 0.8 * (s - 1.0).clamp(0.0, cap);
                value += back;
                if back < 1.0 {
                    lost += 1.0;
                    by += 1.0 - back;
                }
            }
            near(get(&v, "value"), 100.0 * off * value / n as f64, 0.15);
            near(get(&v, "chance_of_loss"), lost / n as f64, 4e-3);
            near(get(&v, "loss_if_lost"), by / lost, 4e-4);
        }
    }

    #[test]
    fn leverage_against_daily_steps() {
        // Once the index itself: nothing lost to swings, only the fee.
        let one = go("leveraged_fund", json!({"leverage": 1, "fee": 0.01}));
        near(get(&one, "fund_return"), 1.1 * (-0.01f64).exp() - 1.0, 1e-12);
        near(get(&one, "lost_to_swings"), 0.0, 1e-15);
        // Up and down by 1% every tenth of a day, three times over.
        let (steps, d) = (2520, 0.005f64);
        let sigma = d * (steps as f64).sqrt();
        let (mut index, mut fund) = (1.0, 1.0);
        for k in 0..steps {
            let x = if k % 2 == 0 { d } else { -d };
            index *= 1.0 + x;
            fund *= 1.0 + 3.0 * x;
        }
        let v = go("leveraged_fund", json!({"leverage": 3, "index_return": index - 1.0, "volatility": sigma, "rate": 0, "fee": 0}));
        near(get(&v, "fund_return"), fund - 1.0, 2e-4);
        // At the index return it names, the fund is where it began.
        let even = get(&go("leveraged_fund", json!({})), "index_needed");
        near(get(&go("leveraged_fund", json!({"index_return": even})), "fund_return"), 0.0, 1e-12);
    }

    #[test]
    fn rolls_and_taxes_by_hand() {
        let v = go("roll_yield", json!({"near": 100, "far": 102, "months": 12, "spot_change": 0.02}));
        near(get(&v, "roll_yield"), 100.0 / 102.0 - 1.0, 1e-15);
        near(get(&v, "excess_return"), 0.0, 1e-15);
        near(get(&v, "total_return"), 0.04, 1e-15);
        near(get(&v, "price_rise_needed"), 0.02, 1e-15);
        // One year: 100 earns 3 in interest, taxed at 25%, and rises by 4, taxed at 15%.
        let v = go("after_tax", json!({"amount": 100, "years": 1}));
        near(get(&v, "taxed"), 104.0 + 2.25 - 4.0 * 0.15, 1e-12);
        near(get(&v, "free"), 107.0, 1e-12);
        near(get(&v, "deferred"), 100.0 / 0.75 * 1.07 * 0.8, 1e-12);
        // With the same tax now and later, deferring is as good as no tax.
        let same = go("after_tax", json!({"tax_later": 0.25}));
        near(get(&same, "deferred"), get(&same, "free"), 1e-9);
    }
}
