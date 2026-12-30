//! What is written on interest rates: swaps, caps, swaptions, forwards, and
//! two models of the short rate. Formulas as in Hull, "Options, Futures and
//! Other Derivatives".

use super::curves::{curve_inputs, periods, Curve, CurveIn};
use super::form::{choice, figure, flag, form, frequency, lines, money, needed, num, nums, or, rate, rows, table, tip, when};
use super::options::{bachelier, black, Side, Terms};
use super::tools::gauss;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ---- swaps -----------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct Swap {
    pub notional: f64,
    pub fixed_rate: f64,
    pub years: f64,
    pub fixed_frequency: f64,
    pub float_frequency: f64,
    pub float_spread: f64,
    /// The yearly rate already set for the next floating payment.
    pub current_float_rate: Option<f64>,
}

impl Swap {
    /// Both legs and what 1 a year on the fixed one is worth. The floating leg
    /// is worth its face at each reset, so only the next payment matters (Hull).
    /// Payments are whole ones: a swap that isn't new has its first one running.
    fn legs(&self, c: &Curve) -> (f64, f64, f64) {
        let sum = |f: f64| periods(self.years, f).iter().map(|p| c.df(p.0)).sum::<f64>() / f;
        let next = periods(self.years, self.float_frequency)[0].0;
        let today = self.current_float_rate.map_or(1.0, |r| (1.0 + r / self.float_frequency) * c.df(next));
        let float = today - c.df(self.years) + self.float_spread * sum(self.float_frequency);
        let year = sum(self.fixed_frequency);
        (self.notional * self.fixed_rate * year, self.notional * float, year)
    }
}

#[derive(Debug, Deserialize)]
struct SwapIn {
    #[serde(flatten)]
    swap: Swap,
    pay_fixed: bool,
    #[serde(flatten)]
    curve: CurveIn,
}

/// The curve with every zero rate moved by `by`.
fn moved(nodes: &[(f64, f64)], curve: &CurveIn, by: f64) -> Curve {
    let all: Vec<(f64, f64)> = nodes.iter().map(|n| (n.0, n.1 + by)).collect();
    Curve::new(curve.interpolation, &all)
}

pub fn swap(input: Value) -> Result<Value, String> {
    let i: SwapIn = super::read(input)?;
    let nodes = i.curve.nodes()?;
    let s = &i.swap;
    let sign = if i.pay_fixed { 1.0 } else { -1.0 };
    let value = |c: &Curve| {
        let (fixed, float, _) = s.legs(c);
        sign * (float - fixed)
    };
    let c = moved(&nodes, &i.curve, 0.0);
    let (fixed, float, year) = s.legs(&c);
    let flows: Vec<Value> = periods(s.years, s.fixed_frequency)
        .iter()
        .map(|p| json!({"years": p.0, "amount": s.notional * s.fixed_rate / s.fixed_frequency, "discount_factor": c.df(p.0)}))
        .collect();
    Ok(json!({
        "value": value(&c),
        "par_rate": float / (s.notional * year),
        "fixed_leg": fixed,
        "floating_leg": float,
        "annuity": year,
        "dv01": 0.5 * (value(&moved(&nodes, &i.curve, 1e-4)) - value(&moved(&nodes, &i.curve, -1e-4))),
        "fixed_payments": flows,
    }))
}

// ---- caps, floors, swaptions -----------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RateKind {
    Cap,
    Floor,
    PayerSwaption,
    ReceiverSwaption,
}

#[derive(Debug, Deserialize)]
struct RateOptionIn {
    kind: RateKind,
    notional: f64,
    strike: f64,
    start_years: f64,
    end_years: f64,
    frequency: f64,
    volatility: f64,
    normal_volatility: f64,
    model: String,
    #[serde(flatten)]
    curve: CurveIn,
}

/// Black (1976) or Bachelier on a rate, undiscounted.
fn on_rate(side: Side, f: f64, k: f64, t: f64, v: f64, normal: bool) -> f64 {
    if normal {
        bachelier(&Terms { side, s: f, k, t, r: 0.0, q: 0.0, v })
    } else {
        black(side, f, k, v * t.sqrt())
    }
}

pub fn rate_option(input: Value) -> Result<Value, String> {
    let i: RateOptionIn = super::read(input)?;
    let c = i.curve.build()?;
    let (f, normal) = (i.frequency, i.model == "bachelier");
    let vol = if normal { i.normal_volatility } else { i.volatility };
    let count = (i.end_years - i.start_years) * f;
    if !(count > 0.5) || (count - count.round()).abs() > 1e-6 {
        return Err("end_years must come a whole number of payment periods after start_years".into());
    }
    let n = count.round() as usize;
    if n > 1_200 {
        return Err("that is more than 1,200 payments".into());
    }
    let at = |j: usize| i.start_years + j as f64 / f;
    let up = matches!(i.kind, RateKind::Cap | RateKind::PayerSwaption);
    let side = if up { Side::Call } else { Side::Put };
    let year: f64 = (1..=n).map(|j| c.df(at(j))).sum::<f64>() / f;
    let swap_rate = (c.df(at(0)) - c.df(at(n))) / year;
    let too_low = "Black's model needs forward rates above 0: use Bachelier";
    let (price, parts): (Box<dyn Fn(f64) -> f64>, Vec<Value>) = match i.kind {
        RateKind::Cap | RateKind::Floor => {
            // Each piece pays at its end the rate set at its start, over the strike.
            let pieces: Vec<(f64, f64, f64)> =
                (0..n).map(|j| (at(j), (c.df(at(j)) / c.df(at(j + 1)) - 1.0) * f, c.df(at(j + 1)) / f)).collect();
            if !normal && pieces.iter().any(|p| p.1 <= 0.0) {
                return Err(too_low.into());
            }
            let one = move |p: &(f64, f64, f64), v: f64| i.notional * p.2 * on_rate(side, p.1, i.strike, p.0, v, normal);
            let rows = pieces
                .iter()
                .map(|p| json!({"from_years": p.0, "to_years": p.0 + 1.0 / f, "forward_rate": p.1, "price": one(p, vol)}))
                .collect();
            (Box::new(move |v| pieces.iter().map(|p| one(p, v)).sum()), rows)
        }
        _ => {
            if !normal && swap_rate <= 0.0 {
                return Err(too_low.into());
            }
            (Box::new(move |v| i.notional * year * on_rate(side, swap_rate, i.strike, i.start_years, v, normal)), vec![])
        }
    };
    let h = (0.1 * vol).min(1e-4);
    let vega = (price(vol + h) - price(vol - h)) / (2.0 * h);
    Ok(json!({
        "kind": i.kind,
        "price": price(vol),
        "vega_per_point": vega / 100.0,
        "forward_swap_rate": swap_rate,
        "annuity": year,
        // Cap less floor, payer less receiver: the swap itself (parity).
        "forward_swap_value": i.notional * year * (swap_rate - i.strike),
        "pieces": parts,
    }))
}

// ---- forwards --------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct FraIn {
    notional: f64,
    agreed_rate: f64,
    start_years: f64,
    end_years: f64,
    #[serde(flatten)]
    curve: CurveIn,
}

pub fn fra(input: Value) -> Result<Value, String> {
    let i: FraIn = super::read(input)?;
    if i.end_years <= i.start_years {
        return Err("end_years must be after start_years".into());
    }
    let c = i.curve.build()?;
    let part = i.end_years - i.start_years;
    let forward = (c.df(i.start_years) / c.df(i.end_years) - 1.0) / part;
    let at_end = i.notional * (forward - i.agreed_rate) * part;
    Ok(json!({
        "forward_rate": forward,
        "value_paying_agreed_rate": at_end * c.df(i.end_years),
        "value_receiving_agreed_rate": -at_end * c.df(i.end_years),
        // Paid at the start, less the interest until the end.
        "expected_settlement_at_start": at_end / (1.0 + forward * part),
    }))
}

#[derive(Debug, Deserialize)]
struct Income {
    years: f64,
    amount: f64,
}

#[derive(Debug, Deserialize)]
struct FuturesIn {
    spot: f64,
    years: f64,
    rate: f64,
    income_yield: f64,
    storage_cost: f64,
    convenience_yield: f64,
    incomes: Vec<Income>,
    market_price: Option<f64>,
}

/// Cost of carry: what holding the thing until then costs, less what it brings.
pub fn futures(input: Value) -> Result<Value, String> {
    let i: FuturesIn = super::read(input)?;
    let t = i.years;
    let paid: f64 = i.incomes.iter().filter(|x| x.years <= t).map(|x| x.amount * (-i.rate * x.years).exp()).sum();
    let held = i.spot - paid;
    if held <= 0.0 {
        return Err("the incomes are worth more than the spot".into());
    }
    let carry = i.rate - i.income_yield + i.storage_cost - i.convenience_yield;
    let fair = held * (carry * t).exp();
    let mut out = json!({"fair_price": fair, "cost_of_carry": carry, "basis": i.spot - fair});
    if let Some(m) = i.market_price {
        let live = |x: f64| if t > 0.0 && m > 0.0 { x } else { f64::NAN };
        super::join(&mut out, json!({
            "market_price": m,
            "market_less_fair": m - fair,
            "implied_rate": live((m / held).ln() / t + i.income_yield - i.storage_cost + i.convenience_yield),
            "implied_convenience_yield": live(carry + i.convenience_yield - (m / held).ln() / t),
            "trade": if m > fair { "buy the asset, sell the future" } else if m < fair { "sell the asset, buy the future" } else { "none" },
        }));
    }
    Ok(out)
}

// ---- short-rate models -----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortModel {
    Vasicek,
    Cir,
}

/// A short rate that returns to `mean` at `speed`: its moves are `vol` a year
/// (Vasicek, 1977), or that times the root of the rate (Cox, Ingersoll and Ross, 1985).
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Short {
    pub model: ShortModel,
    pub short_rate: f64,
    pub speed: f64,
    pub mean: f64,
    pub volatility: f64,
}

impl Short {
    /// How much the bond's logarithm falls with the short rate.
    fn b(&self, t: f64) -> f64 {
        let a = self.speed;
        let h = match self.model {
            ShortModel::Vasicek => a,
            ShortModel::Cir => (a * a + 2.0 * self.volatility.powi(2)).sqrt(),
        };
        if h * t < 1e-9 {
            return t;
        }
        let grown = -(-h * t).exp_m1();
        match self.model {
            ShortModel::Vasicek => grown / a,
            ShortModel::Cir => 2.0 * grown / ((h + a) * grown + 2.0 * h * (-h * t).exp()),
        }
    }

    /// Today's price of 1 paid at `t`: e^(A − B·r), with A the integral of
    /// −speed·mean·B, and in Vasicek of ½vol²B² too. Integrated, not written
    /// out, as the closed forms divide by the speed and the volatility.
    pub fn bond(&self, t: f64) -> f64 {
        let part = |u: f64| {
            let b = self.b(u);
            let spread = if self.model == ShortModel::Vasicek { 0.5 * self.volatility.powi(2) * b * b } else { 0.0 };
            spread - self.speed * self.mean * b
        };
        let n = 1 + (t * (self.speed + self.volatility) / 4.0).min(400.0) as usize;
        let a: f64 = (0..n).map(|i| gauss(part, t * i as f64 / n as f64, t * (i + 1) as f64 / n as f64)).sum();
        (a - self.b(t) * self.short_rate).exp()
    }
}

#[derive(Debug, Deserialize)]
struct ShortIn {
    #[serde(flatten)]
    short: Short,
    years: Vec<f64>,
}

pub fn short_rate(input: Value) -> Result<Value, String> {
    let i: ShortIn = super::read(input)?;
    let s = i.short;
    if s.model == ShortModel::Cir && (s.short_rate < 0.0 || s.mean < 0.0) {
        return Err("this model's rates can't be below 0: use Vasicek".into());
    }
    let rows: Vec<Value> = i
        .years
        .iter()
        .map(|t| json!({"years": t, "price": s.bond(*t), "zero_rate": -s.bond(*t).ln() / t, "sensitivity_to_short_rate": s.b(*t)}))
        .collect();
    let (a, v2) = (s.speed, s.volatility.powi(2));
    // What the zero rate tends to far away.
    let far = match s.model {
        ShortModel::Vasicek => s.mean - v2 / (2.0 * a * a),
        ShortModel::Cir => 2.0 * a * s.mean / (a + (a * a + 2.0 * v2).sqrt()),
    };
    let never_zero = (s.model == ShortModel::Cir).then_some(2.0 * a * s.mean >= v2);
    Ok(json!({"model": s.model, "bonds": rows, "long_rate": far, "rate_never_reaches_zero": never_zero}))
}

pub fn forms() -> Vec<Value> {
    let with_curve = |mut own: Vec<Value>| {
        own.extend(curve_inputs());
        own
    };
    let notional = || money("notional", "Amount it is written on", 1_000_000.0, 0.01, 1e12);
    let always = |key: &str, label: &str, default: f64, min: f64, max: f64| tip(rate(key, label, default, min, max), "A year, compounded continuously.");
    vec![
        form("swap", "Rates", "Interest-rate swap",
            "What a swap of a fixed for a floating rate is worth today, and the fixed rate that would make it worth nothing.",
            with_curve(vec![
                notional(),
                flag("pay_fixed", "You pay the fixed rate", true),
                rate("fixed_rate", "Fixed rate a year", 0.04, -0.2, 1.0),
                num("years", "Years left", 5.0, 0.01, 100.0),
                frequency("fixed_frequency", "Fixed payments a year", 2),
                frequency("float_frequency", "Floating payments a year", 4),
                rate("float_spread", "Added to the floating rate", 0.0, -0.2, 0.2),
                rate("current_float_rate", "Floating rate already set (blank: it is set today)", Value::Null, -0.2, 1.0),
            ]), vec![
                tip(figure("value", "Worth to you today", "money"), "Below 0 you would have to pay to get out."),
                tip(figure("par_rate", "Fair fixed rate", "rate"), "The fixed rate at which the swap is worth nothing."),
                tip(figure("dv01", "Gain if rates rise 0.01 point", "money"), "How much its worth changes when every zero rate rises by one basis point."),
                figure("fixed_leg", "Worth of the fixed payments", "money"),
                figure("floating_leg", "Worth of the floating payments", "money"),
                tip(figure("annuity", "Worth of 1 a year", "number"), "Today's price of 1 a year paid on the fixed dates."),
                rows("fixed_payments", "Fixed payments", &[("years", "Years", "number"), ("amount", "Amount", "money"), ("discount_factor", "Price of 1", "number")]),
            ]),
        form("rate_option", "Rates", "Cap, floor or swaption",
            "The price of insurance against interest rates above or below a level, or of the right to enter a swap later.",
            with_curve(vec![
                choice("kind", "Kind", "cap", &[
                    ("cap", "Cap (pays when rates are above)"), ("floor", "Floor (pays when rates are below)"),
                    ("payer_swaption", "Right to a swap paying fixed"), ("receiver_swaption", "Right to a swap receiving fixed"),
                ]),
                notional(),
                rate("strike", "Strike rate", 0.04, -0.2, 1.0),
                tip(num("start_years", "Starts after, years", 0.25, 0.0, 100.0), "When the first rate is set, or the right to the swap expires."),
                num("end_years", "Last payment after, years", 5.25, 0.01, 200.0),
                frequency("frequency", "Payments a year", 4),
                choice("model", "Model", "black", &[("black", "Black-76"), ("bachelier", "Bachelier (rates may be below 0)")]),
                when(tip(rate("volatility", "Volatility", 0.2, 0.0, 5.0), "A year, as a share of the rate."), "model", &["black"]),
                when(tip(rate("normal_volatility", "Volatility in rate points", 0.01, 0.0, 1.0), "How far the rate itself moves in a year."), "model", &["bachelier"]),
            ]), vec![
                figure("price", "Price", "money"),
                tip(figure("vega_per_point", "Vega a point", "money"), "What it gains when the volatility rises by one percentage point."),
                figure("forward_swap_rate", "Fair fixed rate over that time", "rate"),
                tip(figure("forward_swap_value", "Worth of the swap itself", "money"), "A cap less a floor, or the right to pay less the right to receive, is worth exactly this."),
                tip(figure("annuity", "Worth of 1 a year", "number"), "Today's price of 1 a year paid on the payment dates."),
                rows("pieces", "Payment by payment", &[
                    ("from_years", "From, years", "number"), ("to_years", "To, years", "number"), ("forward_rate", "Forward rate", "rate"), ("price", "Price", "money"),
                ]),
            ]),
        form("fra", "Rates", "Forward rate agreement",
            "The rate the curve implies for a future period, and what an agreement at another rate is worth today.",
            with_curve(vec![
                notional(),
                rate("agreed_rate", "Agreed rate, simple interest", 0.04, -0.2, 1.0),
                num("start_years", "Years to the start", 1.0, 0.0, 100.0),
                num("end_years", "Years to the end", 1.25, 0.01, 100.0),
            ]), vec![
                figure("forward_rate", "Rate the curve implies", "rate"),
                figure("value_paying_agreed_rate", "Worth if you pay the agreed rate", "money"),
                figure("value_receiving_agreed_rate", "Worth if you receive it", "money"),
                tip(figure("expected_settlement_at_start", "Settlement at the start", "money"), "Paid to whoever pays the agreed rate, if the implied rate comes true."),
            ]),
        form("futures", "Rates", "Futures fair price",
            "What a future should cost given today's price and the cost of holding the asset until delivery.",
            vec![
                money("spot", "Price now", 100.0, 1e-6, 1e9),
                num("years", "Years to delivery", 0.5, 0.0, 100.0),
                always("rate", "Interest rate", 0.04, -0.5, 1.0),
                always("income_yield", "Dividend or income yield", 0.0, -0.5, 1.0),
                always("storage_cost", "Storage cost", 0.0, 0.0, 1.0),
                tip(rate("convenience_yield", "Convenience yield", 0.0, -1.0, 2.0), "What having the asset at hand is worth, a year."),
                table("incomes", "Incomes in cash", json!([]), 100, vec![
                    needed(num("years", "Years until paid", Value::Null, 0.0, 100.0)),
                    needed(money("amount", "Amount", Value::Null, 0.0, 1e9)),
                ]),
                or(money("market_price", "Market price of the future", 103.0, 0.0, 1e9), "none"),
            ], vec![
                figure("fair_price", "Fair price", "money"),
                figure("market_price", "Market price", "money"),
                figure("market_less_fair", "Market above fair by", "money"),
                tip(figure("trade", "What that calls for", "text"), "Before costs."),
                tip(figure("implied_rate", "Interest rate it implies", "rate"), "What buying the asset and selling the future earns a year."),
                tip(figure("implied_convenience_yield", "Convenience yield it implies", "rate"), "If the interest rate given is right."),
                tip(figure("basis", "Basis", "money"), "Today's price less the fair price of the future."),
                tip(figure("cost_of_carry", "Cost of holding", "rate"), "Interest and storage less income, a year."),
            ]),
        form("short_rate", "Rates", "Short-rate model",
            "What bonds without coupons are worth when the short rate wanders but keeps returning to a long-run level.",
            vec![
                choice("model", "Model", "vasicek", &[("vasicek", "Vasicek"), ("cir", "Cox-Ingersoll-Ross (never below 0)")]),
                rate("short_rate", "Short rate now", 0.04, -0.2, 1.0),
                num("speed", "Speed of return, a year", 0.3, 0.0, 20.0),
                rate("mean", "Long-run rate", 0.045, -0.2, 1.0),
                tip(rate("volatility", "Volatility", 0.01, 0.0, 1.0), "A year. In the second model it is multiplied by the root of the rate."),
                nums("years", "Maturities, years", json!([0.25, 0.5, 1, 2, 3, 5, 7, 10, 20, 30]), 1e-3, 100.0, 100),
            ], vec![
                lines("bonds", "Zero rates by maturity", ("years", "number"), &[("zero_rate", "Zero rate", "rate")]),
                figure("long_rate", "Rate for the very long run", "rate"),
                tip(figure("rate_never_reaches_zero", "The rate never reaches 0", "boolean"), "Feller's condition: the pull back is strong enough."),
                rows("bonds", "Each maturity", &[
                    ("years", "Years", "number"), ("price", "Price of 1", "number"), ("zero_rate", "Zero rate", "rate"),
                    ("sensitivity_to_short_rate", "Fall per 1.00 of short rate", "number"),
                ]),
            ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::super::math::Rng;
    use super::super::run;
    use super::super::tools::near;
    use super::*;

    fn get(v: &Value, key: &str) -> f64 {
        v[key].as_f64().unwrap()
    }

    #[test]
    fn a_swap_against_hull() {
        // Hull, "Swaps": 1.25 years left, 8% fixed twice a year, the floating rate last set
        // at 10.2%, zero rates 10, 10.5 and 11%: legs of 98.238 and 102.505 with their face.
        let out = run("swap", json!({
            "notional": 100.0, "pay_fixed": false, "fixed_rate": 0.08, "years": 1.25, "float_frequency": 2, "current_float_rate": 0.102,
            "curve": [{"years": 0.25, "rate": 0.10}, {"years": 0.75, "rate": 0.105}, {"years": 1.25, "rate": 0.11}],
        })).unwrap();
        near(get(&out, "value"), 98.238 - 102.505, 1.5e-3);
    }

    #[test]
    fn swaps_at_the_par_rate_are_worth_nothing() {
        for (how, years) in [("linear", 7.0), ("cubic", 3.0), ("monotone", 9.5), ("log_linear", 1.0)] {
            let mut input = json!({"years": years, "interpolation": how, "float_spread": 0.002});
            let rate = get(&run("swap", input.clone()).unwrap(), "par_rate");
            input["fixed_rate"] = json!(rate);
            near(get(&run("swap", input).unwrap(), "value"), 0.0, 1e-8);
        }
        // A curve made from par swap rates gives them back.
        let out = run("swap", json!({"years": 10.0, "curve_quote": "par", "interpolation": "monotone"})).unwrap();
        near(get(&out, "par_rate"), 0.0425, 1e-11);
        assert!(get(&out, "dv01") > 0.0);
    }

    #[test]
    fn a_caplet_and_a_swaption_against_hull() {
        // Hull, "Interest rate derivatives": a caplet at 8% on 10,000 for a quarter in a
        // year, 7% quarterly, volatility 20%: 5.162 (5.16 in later editions).
        let flat = |z: f64| json!([{"years": 1.0, "rate": z}]);
        let cap = |kind: &str| run("rate_option", json!({
            "kind": kind, "notional": 10_000.0, "strike": 0.08, "start_years": 1.0, "end_years": 1.25, "curve": flat(4.0 * 1.0175_f64.ln()),
        })).unwrap();
        near(get(&cap("cap"), "price"), 5.162, 1e-3);
        near(get(&cap("cap"), "price") - get(&cap("floor"), "price"), get(&cap("cap"), "forward_swap_value"), 1e-10);
        // The right to pay 6.2% for three years in five, 6% continuous, 20%, on 100: 2.07.
        let swaption = |kind: &str| run("rate_option", json!({
            "kind": kind, "notional": 100.0, "strike": 0.062, "start_years": 5.0, "end_years": 8.0, "frequency": 2, "curve": flat(0.06),
        })).unwrap();
        near(get(&swaption("payer_swaption"), "price"), 2.07, 5e-3);
        let gap = get(&swaption("payer_swaption"), "price") - get(&swaption("receiver_swaption"), "price");
        near(gap, get(&swaption("payer_swaption"), "forward_swap_value"), 1e-12);
    }

    #[test]
    fn caps_and_floors_keep_parity() {
        for (model, v) in [("black", 0.3), ("bachelier", 0.009), ("black", 0.0)] {
            let of = |kind: &str| run("rate_option", json!({"kind": kind, "model": model, "volatility": v, "normal_volatility": v, "strike": 0.038})).unwrap();
            let (cap, floor) = (of("cap"), of("floor"));
            near(get(&cap, "price") - get(&floor, "price"), get(&cap, "forward_swap_value"), 1e-6);
            assert_eq!(cap["pieces"].as_array().unwrap().len(), 20);
        }
        let below = json!({"curve": [{"years": 1.0, "rate": -0.01}]});
        assert!(run("rate_option", below).unwrap_err().contains("Bachelier"));
        assert!(run("rate_option", json!({"end_years": 5.3})).unwrap_err().contains("whole number"));
    }

    #[test]
    fn forwards() {
        let out = run("fra", json!({"notional": 100.0, "agreed_rate": 0.05, "curve": [{"years": 1.0, "rate": 0.04}]})).unwrap();
        let rate = 0.01_f64.exp_m1() * 4.0;
        near(get(&out, "forward_rate"), rate, 1e-14);
        near(get(&out, "value_paying_agreed_rate"), 25.0 * (rate - 0.05) * (-0.05_f64).exp(), 1e-12);
        // Hull, "Determination of forward and futures prices": a 40 share, 5% for three
        // months: 40.50; and a 900 bond paying 40 after four months, nine months, at 3 and 4%: 886.60.
        near(get(&run("futures", json!({"spot": 40.0, "rate": 0.05, "years": 0.25})).unwrap(), "fair_price"), 40.50, 5e-3);
        let pv = 40.0 * (-0.03_f64 * 4.0 / 12.0).exp();
        near((900.0 - pv) * (0.04_f64 * 0.75).exp(), 886.60, 5e-3);
        let same = json!({"spot": 900.0, "rate": 0.04, "years": 0.75, "incomes": [{"years": 0.0, "amount": pv}], "market_price": 886.60});
        let out = run("futures", same).unwrap();
        near(get(&out, "fair_price"), 886.60, 5e-3);
        near(get(&out, "implied_rate"), 0.04, 1e-5);
    }

    #[test]
    fn short_rates_against_their_closed_forms() {
        let v = Short { model: ShortModel::Vasicek, short_rate: 0.04, speed: 0.3, mean: 0.05, volatility: 0.02 };
        let c = Short { model: ShortModel::Cir, volatility: 0.12, ..v };
        for t in [0.1, 1.0, 5.0, 30.0] {
            // Hull's forms of both.
            let (a, s2) = (0.3, 0.0004);
            let b = (1.0 - f64::exp(-a * t)) / a;
            let ln = (b - t) * (a * a * 0.05 - s2 / 2.0) / (a * a) - s2 * b * b / (4.0 * a);
            near(v.bond(t), (ln - b * 0.04).exp(), 1e-13);
            let g = f64::sqrt(a * a + 2.0 * 0.0144);
            let e = f64::exp(g * t) - 1.0;
            let under = (g + a) * e + 2.0 * g;
            let scale = (2.0 * g * f64::exp((a + g) * t / 2.0) / under).powf(2.0 * a * 0.05 / 0.0144);
            near(c.bond(t), scale * (-2.0 * e / under * 0.04).exp(), 1e-13);
        }
        // No volatility: the rate glides to its mean, whichever the model.
        for m in [Short { volatility: 0.0, ..v }, Short { volatility: 0.0, ..c }] {
            let b = (1.0 - f64::exp(-1.5)) / 0.3;
            near(m.bond(5.0), (-(0.05 * 5.0 + (0.04 - 0.05) * b)).exp(), 1e-14);
        }
        // No return either: a rate that just wanders, e^(σ²t³/6 − rt).
        near(Short { speed: 0.0, ..v }.bond(5.0), f64::exp(0.0004 * 125.0 / 6.0 - 0.2), 1e-14);
        assert_eq!(Short { speed: 0.0, volatility: 0.0, ..c }.bond(5.0), f64::exp(-0.2));
    }

    #[test]
    fn short_rates_by_simulation() {
        let m = Short { model: ShortModel::Cir, short_rate: 0.04, speed: 0.5, mean: 0.06, volatility: 0.1 };
        let (mut rng, n) = (Rng::new(5), 4_000);
        let x: Vec<f64> = (0..n).map(|_| {
            let (mut r, mut sum) = (0.04_f64, 0.0);
            for _ in 0..100 {
                let next = r + 0.5 * (0.06 - r) * 0.02 + 0.1 * (r.max(0.0) * 0.02).sqrt() * rng.normal();
                sum += 0.5 * (r + next) * 0.02;
                r = next;
            }
            f64::exp(-sum)
        }).collect();
        let error = super::super::super::math::stdev(&x) / (n as f64).sqrt();
        near(super::super::super::math::mean(&x), m.bond(2.0), 3.5 * error);
    }
}
