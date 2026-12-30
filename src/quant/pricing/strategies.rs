//! Several options, and the thing itself, held together: what they pay, where
//! they break even and how likely that is.

use super::super::math::{cdf, root};
use super::form::{choice, figure, form, lines, matrix, money, needed, num, rate, rates, rows, table, tip};
use super::options::{bsm, bsm_greeks, greek_outputs, Greeks, Side, Terms};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Call,
    Put,
    Underlying,
}

/// One holding: below 0 it is sold. The premium is the price a unit was bought
/// or sold at.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Leg {
    pub kind: What,
    pub strike: f64,
    pub quantity: f64,
    pub premium: f64,
    pub years: f64,
    pub volatility: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Market {
    pub spot: f64,
    pub rate: f64,
    pub dividend_yield: f64,
}

impl Leg {
    fn side(&self) -> Option<Side> {
        match self.kind {
            What::Call => Some(Side::Call),
            What::Put => Some(Side::Put),
            What::Underlying => None,
        }
    }

    fn terms(&self, side: Side, m: &Market, s: f64, after: f64, dv: f64) -> Terms {
        let (t, v) = ((self.years - after).max(0.0), (self.volatility + dv).max(0.0));
        Terms { side, s, k: self.strike, t, r: m.rate, q: m.dividend_yield, v }
    }

    /// What a unit is worth `after` years with the price at `s`.
    fn value(&self, m: &Market, s: f64, after: f64, dv: f64) -> f64 {
        match self.side() {
            None => s,
            Some(side) if self.years <= after => side.payoff(s, self.strike),
            Some(side) => bsm(&self.terms(side, m, s, after, dv)),
        }
    }
}

/// Profit `after` years with the price at `s`, all volatilities moved by `dv`.
/// No interest is counted on the premiums.
pub fn profit(legs: &[Leg], m: &Market, s: f64, after: f64, dv: f64) -> f64 {
    legs.iter().map(|l| l.quantity * (l.value(m, s, after, dv) - l.premium)).sum()
}

/// What the holdings come to at the first expiry.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub break_evens: Vec<f64>,
    /// `None`: without limit.
    pub best: Option<f64>,
    pub worst: Option<f64>,
    /// Exact when every option has expired: the profit is made of straight lines.
    pub exact: bool,
}

pub fn outcome(legs: &[Leg], m: &Market, end: f64) -> Outcome {
    let mut knots: Vec<f64> = legs.iter().filter(|l| l.side().is_some()).map(|l| l.strike).collect();
    knots.push(0.0);
    let later = |l: &Leg| l.side().is_some() && l.years > end;
    let exact = !legs.iter().any(later);
    let at = |s: f64| profit(legs, m, s, end, 0.0);
    // Far up, calls and the thing itself move with the price; an option that
    // runs on, only as much as the dividends leave it.
    let slope: f64 = legs
        .iter()
        .map(|l| match l.kind {
            What::Put => 0.0,
            What::Call if later(l) => l.quantity * (-m.dividend_yield * (l.years - end)).exp(),
            _ => l.quantity,
        })
        .sum();
    let held: f64 = legs.iter().map(|l| l.quantity.abs()).sum();
    let slope = if slope.abs() < 1e-9 * held { 0.0 } else { slope };
    let top = knots.iter().fold(m.spot, |a, b| a.max(*b));
    if !exact {
        // Curved in between: a fine net, later narrowed down around its peaks.
        let low = knots.iter().filter(|k| **k > 0.0).fold(m.spot, |a, b| a.min(*b)) * 0.01;
        let far = top * 100.0;
        knots.extend((0..=2_000).map(|i| low * (far / low).powf(i as f64 / 2_000.0)));
    }
    knots.sort_by(f64::total_cmp);
    knots.dedup();
    // Zero, but for the last digits of what was added up.
    let size: f64 = legs.iter().map(|l| l.quantity.abs() * (l.premium.abs() + l.strike.abs())).sum::<f64>() + held * m.spot;
    let zero = |p: f64| p.abs() <= 1e-13 * size;
    let mut p: Vec<f64> = knots.iter().map(|s| at(*s)).collect();
    p.iter_mut().filter(|p| zero(**p)).for_each(|p| *p = 0.0);
    let mut even = vec![];
    for i in 0..knots.len() {
        // A stretch of zeros counts by its ends, a price of 0 not being one.
        let flat = i == 0 || p[i - 1] == 0.0 && p.get(i + 1).map_or(slope == 0.0, |next| *next == 0.0);
        if p[i] == 0.0 && !flat {
            even.push(knots[i]);
        }
        if i + 1 < p.len() && p[i] * p[i + 1] < 0.0 {
            let (a, b) = (knots[i], knots[i + 1]);
            even.push(if exact { a + (b - a) * p[i] / (p[i] - p[i + 1]) } else { root(at, a, b).unwrap_or(0.5 * (a + b)) });
        }
    }
    let (last, end_profit) = (knots[knots.len() - 1], p[p.len() - 1]);
    if exact && end_profit * slope < 0.0 {
        even.push(last - end_profit / slope);
    }
    let peak = |sign: f64| {
        let i = (0..p.len()).max_by(|a, b| (sign * p[*a]).total_cmp(&(sign * p[*b]))).unwrap_or(0);
        if exact {
            return p[i];
        }
        // Golden section between the neighbours of the highest point.
        let (mut a, mut b) = (knots[i.saturating_sub(1)], knots[(i + 1).min(knots.len() - 1)]);
        for _ in 0..60 {
            let (c, d) = (b - 0.618_033_988_749_894_9 * (b - a), a + 0.618_033_988_749_894_9 * (b - a));
            if sign * at(c) > sign * at(d) {
                b = d;
            } else {
                a = c;
            }
        }
        let found = at(0.5 * (a + b));
        if sign * found > sign * p[i] { found } else { p[i] }
    };
    Outcome {
        break_evens: even,
        best: (slope <= 0.0).then(|| peak(1.0)),
        worst: (slope >= 0.0).then(|| peak(-1.0)),
        exact,
    }
}

/// The chance that the first expiry ends in profit, for a lognormal price that
/// drifts by `drift` a year. The price ends between two break-evens or outside
/// them, and in each stretch the profit has one sign.
pub fn chance_of_profit(legs: &[Leg], m: &Market, end: f64, even: &[f64], drift: f64, v: f64) -> f64 {
    let sd = v * end.sqrt();
    let below = |s: f64| {
        let x = (s / m.spot).ln() - (drift - 0.5 * v * v) * end;
        if s <= 0.0 {
            0.0
        } else if sd > 0.0 {
            cdf(x / sd)
        } else {
            f64::from(x > 0.0)
        }
    };
    let mut edges = vec![0.0];
    edges.extend(even.iter().filter(|e| **e > 0.0));
    let last = edges[edges.len() - 1];
    let mut chance = 0.0;
    for (i, a) in edges.iter().enumerate() {
        let (inside, up) = match edges.get(i + 1) {
            Some(b) => (0.5 * (a + b), below(*b)),
            None => (2.0 * last.max(m.spot), 1.0),
        };
        if profit(legs, m, inside, end, 0.0) > 0.0 {
            chance += up - below(*a);
        }
    }
    chance.clamp(0.0, 1.0)
}

// ---- templates -------------------------------------------------------------

/// Kind, steps of the strike away from the middle, quantity, and whether it is
/// the later expiry.
type Part = (What, f64, f64, bool);

const TEMPLATES: &[(&str, &str, &[Part])] = {
    use What::{Call as C, Put as P, Underlying as U};
    &[
        ("long_call", "Long call", &[(C, 0.0, 1.0, false)]),
        ("long_put", "Long put", &[(P, 0.0, 1.0, false)]),
        ("covered_call", "Covered call", &[(U, 0.0, 1.0, false), (C, 1.0, -1.0, false)]),
        ("protective_put", "Protective put", &[(U, 0.0, 1.0, false), (P, -1.0, 1.0, false)]),
        ("collar", "Collar", &[(U, 0.0, 1.0, false), (P, -1.0, 1.0, false), (C, 1.0, -1.0, false)]),
        ("long_straddle", "Long straddle", &[(C, 0.0, 1.0, false), (P, 0.0, 1.0, false)]),
        ("short_straddle", "Short straddle", &[(C, 0.0, -1.0, false), (P, 0.0, -1.0, false)]),
        ("long_strangle", "Long strangle", &[(P, -1.0, 1.0, false), (C, 1.0, 1.0, false)]),
        ("short_strangle", "Short strangle", &[(P, -1.0, -1.0, false), (C, 1.0, -1.0, false)]),
        ("bull_call_spread", "Bull call spread", &[(C, 0.0, 1.0, false), (C, 1.0, -1.0, false)]),
        ("bear_call_spread", "Bear call spread", &[(C, 0.0, -1.0, false), (C, 1.0, 1.0, false)]),
        ("bull_put_spread", "Bull put spread", &[(P, 0.0, -1.0, false), (P, -1.0, 1.0, false)]),
        ("bear_put_spread", "Bear put spread", &[(P, 0.0, 1.0, false), (P, -1.0, -1.0, false)]),
        ("butterfly", "Butterfly", &[(C, -1.0, 1.0, false), (C, 0.0, -2.0, false), (C, 1.0, 1.0, false)]),
        ("iron_butterfly", "Iron butterfly",
            &[(P, -1.0, 1.0, false), (P, 0.0, -1.0, false), (C, 0.0, -1.0, false), (C, 1.0, 1.0, false)]),
        ("condor", "Condor", &[(C, -2.0, 1.0, false), (C, -1.0, -1.0, false), (C, 1.0, -1.0, false), (C, 2.0, 1.0, false)]),
        ("iron_condor", "Iron condor",
            &[(P, -2.0, 1.0, false), (P, -1.0, -1.0, false), (C, 1.0, -1.0, false), (C, 2.0, 1.0, false)]),
        ("calendar", "Calendar spread", &[(C, 0.0, -1.0, false), (C, 0.0, 1.0, true)]),
        ("call_ratio", "Call ratio spread", &[(C, 0.0, 1.0, false), (C, 1.0, -2.0, false)]),
        ("put_ratio", "Put ratio spread", &[(P, 0.0, 1.0, false), (P, -1.0, -2.0, false)]),
        ("box", "Box spread",
            &[(C, -1.0, 1.0, false), (C, 1.0, -1.0, false), (P, 1.0, 1.0, false), (P, -1.0, -1.0, false)]),
    ]
};

// ---- request ---------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct LegIn {
    kind: What,
    strike: Option<f64>,
    quantity: f64,
    premium: Option<f64>,
    years: Option<f64>,
    volatility: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct StrategyIn {
    template: String,
    legs: Vec<LegIn>,
    spot: f64,
    strike: Option<f64>,
    width: Option<f64>,
    years: f64,
    later_years: Option<f64>,
    volatility: f64,
    rate: f64,
    dividend_yield: f64,
    multiplier: f64,
    after_years: f64,
    drift: Option<f64>,
    spot_range: f64,
    volatility_moves: Vec<f64>,
}

pub fn strategy(input: Value) -> Result<Value, String> {
    let i: StrategyIn = super::read(input)?;
    let m = Market { spot: i.spot, rate: i.rate, dividend_yield: i.dividend_yield };
    let given = if !i.legs.is_empty() {
        i.legs.clone()
    } else {
        let parts = TEMPLATES.iter().find(|t| t.0 == i.template).ok_or("choose a template or give legs")?.2;
        let (mid, step) = (i.strike.unwrap_or(i.spot), i.width.unwrap_or(0.05 * i.spot));
        let later = i.later_years.unwrap_or(2.0 * i.years);
        if later < i.years {
            return Err("later_years can't be before years".into());
        }
        parts
            .iter()
            .map(|(kind, steps, quantity, late)| LegIn {
                kind: *kind,
                strike: Some(mid + steps * step),
                quantity: *quantity,
                premium: None,
                years: late.then_some(later),
                volatility: None,
            })
            .collect()
    };
    let mut legs = vec![];
    for (n, l) in given.iter().enumerate() {
        let strike = match (l.kind, l.strike) {
            (What::Underlying, _) => 0.0,
            (_, Some(k)) if k > 0.0 => k,
            (_, Some(k)) => return Err(format!("leg {} has a strike of {k}: it must be above 0", n + 1)),
            _ => return Err(format!("leg {} is an option without a strike", n + 1)),
        };
        let mut leg = Leg {
            kind: l.kind,
            strike,
            quantity: l.quantity,
            premium: 0.0,
            years: if l.kind == What::Underlying { 0.0 } else { l.years.unwrap_or(i.years) },
            volatility: l.volatility.unwrap_or(i.volatility),
        };
        leg.premium = l.premium.unwrap_or_else(|| leg.value(&m, m.spot, 0.0, 0.0));
        legs.push(leg);
    }
    let end = legs.iter().filter(|l| l.kind != What::Underlying).map(|l| l.years).fold(f64::INFINITY, f64::min);
    let end = if end.is_finite() { end } else { i.years };
    let after = i.after_years.min(end);
    let k = i.multiplier;
    let out = outcome(&legs, &m, end);
    let drift = i.drift.unwrap_or(i.rate - i.dividend_yield);
    let chance = chance_of_profit(&legs, &m, end, &out.break_evens, drift, i.volatility);

    let mut net = Greeks::all(0.0);
    for l in &legs {
        let g = match l.side() {
            Some(side) => bsm_greeks(&l.terms(side, &m, m.spot, after, 0.0)),
            None => Greeks { delta: 1.0, ..Greeks::all(0.0) },
        };
        net = net.plus(&g, l.quantity * k);
    }
    let cost: f64 = legs.iter().map(|l| l.quantity * l.premium).sum::<f64>() * k;

    // Spots around today's, wide enough to show every strike and break-even.
    let shown = legs.iter().map(|l| l.strike).filter(|s| *s > 0.0).chain(out.break_evens.iter().copied());
    let wide = shown.fold(i.spot_range, |w, s| w.max(1.15 * (s / i.spot - 1.0).abs())).min(3.0_f64.max(i.spot_range));
    let line = |n: usize| (0..n).map(move |j| 2.0 * j as f64 / (n - 1) as f64 - 1.0).map(move |x| (i.spot * (1.0 + wide * x)).max(0.0));
    let mut spots: Vec<f64> = line(101).chain(legs.iter().map(|l| l.strike).filter(|s| (s / i.spot - 1.0).abs() <= wide && *s > 0.0)).collect();
    spots.sort_by(f64::total_cmp);
    spots.dedup();
    let row = |spots: &[f64], t: f64, dv: f64| -> Vec<f64> { spots.iter().map(|s| k * profit(&legs, &m, *s, t, dv)).collect() };
    let coarse: Vec<f64> = (0..21).map(|j| (i.spot * (1.0 + i.spot_range * (0.1 * j as f64 - 1.0))).max(0.0)).collect();
    Ok(json!({
        "legs": legs,
        "cost": cost,
        "is_credit": cost < 0.0,
        "value_now": cost + k * profit(&legs, &m, m.spot, after, 0.0),
        "profit_now": k * profit(&legs, &m, m.spot, after, 0.0),
        "first_expiry_years": end,
        "break_evens": out.break_evens.iter().map(|s| json!({"price": s, "move_from_now": s / i.spot - 1.0})).collect::<Vec<_>>(),
        "maximum_profit": {"amount": out.best.map(|x| k * x), "unlimited": out.best.is_none()},
        "maximum_loss": {"amount": out.worst.map(|x| k * x), "unlimited": out.worst.is_none()},
        "exact": out.exact,
        "chance_of_profit": chance,
        "net_greeks": net,
        "net_greeks_as_quoted": net.quoted(),
        "chart": {"spot": spots, "at_expiry": row(&spots, end, 0.0), "before_expiry": row(&spots, after, 0.0)},
        "grid": {
            "spot": coarse,
            "volatility_move": i.volatility_moves,
            "after_years": after,
            "profit": i.volatility_moves.iter().map(|dv| row(&coarse, after, *dv)).collect::<Vec<_>>(),
        },
    }))
}

pub fn forms() -> Vec<Value> {
    let templates: Vec<(&str, &str)> = TEMPLATES.iter().map(|t| (t.0, t.1)).collect();
    let mut outputs = vec![
        tip(figure("cost", "Cost", "money"), "Below 0 it brings money in at the start."),
        figure("is_credit", "Brings money in", "boolean"),
        figure("maximum_profit.amount", "Most to win", "money"),
        figure("maximum_profit.unlimited", "No limit to the win", "boolean"),
        tip(figure("maximum_loss.amount", "Worst result", "money"), "The lowest profit there can be; below 0 it is a loss."),
        figure("maximum_loss.unlimited", "No limit to the loss", "boolean"),
        tip(figure("chance_of_profit", "Chance of a profit", "rate"), "At the first expiry, if the price grows as expected with the volatility given."),
        rows("break_evens", "Breaks even at", &[("price", "Price", "money"), ("move_from_now", "Move from now", "rate")]),
        lines("chart", "Profit by price", ("spot", "money"), &[("at_expiry", "At expiry", "money"), ("before_expiry", "Before expiry", "money")]),
        figure("value_now", "Value", "money"),
        figure("profit_now", "Profit so far", "money"),
        rows("legs", "What is held", &[
            ("kind", "What", "text"), ("strike", "Strike", "money"), ("quantity", "Quantity", "number"), ("premium", "Price", "money"),
            ("years", "Years to expiry", "number"), ("volatility", "Volatility", "rate"),
        ]),
        {
            let mut grid = matrix("grid.profit", "Profit by price (across) and change in volatility (down)", "grid.volatility_move", "grid.spot", "money");
            grid["rows_type"] = json!("rate");
            grid
        },
    ];
    outputs.extend(greek_outputs("net_greeks"));
    outputs.extend([
        figure("first_expiry_years", "Years to the first expiry", "number"),
        tip(figure("exact", "Worked out exactly", "boolean"), "Not when some options outlive the first expiry: then the limits are searched for."),
    ]);
    vec![form("strategy", "Options", "Option strategy",
        "What several options held together earn at expiry and before, where they break even and how likely a profit is. \
         No interest is counted on what is paid for them.",
        vec![
            choice("template", "Strategy (used when nothing is listed below)", "iron_condor", &templates),
            table("legs", "Own holdings", json!([]), 20, vec![
                needed(choice("kind", "What", Value::Null, &[("call", "Call"), ("put", "Put"), ("underlying", "The asset itself")])),
                money("strike", "Strike", Value::Null, 0.0, 1e9),
                num("quantity", "Quantity (below 0: sold)", 1.0, -1e6, 1e6),
                money("premium", "Price of one (blank: the model's)", Value::Null, 0.0, 1e9),
                num("years", "Years to expiry (blank: as below)", Value::Null, 0.0, 100.0),
                rate("volatility", "Volatility (blank: as below)", Value::Null, 0.0, 5.0),
            ]),
            money("spot", "Price now", 100.0, 1e-6, 1e9),
            money("strike", "Middle strike (blank: the price now)", Value::Null, 1e-6, 1e9),
            money("width", "Distance between strikes (blank: 5% of the price)", Value::Null, 1e-6, 1e9),
            num("years", "Years to expiry", 0.25, 0.0, 100.0),
            num("later_years", "Later expiry of a calendar spread (blank: twice as long)", Value::Null, 0.0, 100.0),
            rate("volatility", "Volatility a year", 0.2, 0.0, 5.0),
            rate("rate", "Interest rate, compounded continuously", 0.03, -0.5, 1.0),
            rate("dividend_yield", "Dividend yield, compounded continuously", 0.0, -0.5, 1.0),
            num("multiplier", "Units in a contract", 100.0, 1e-6, 1e6),
            num("after_years", "Show the value after this many years", 0.0, 0.0, 100.0),
            rate("drift", "Expected yearly growth (blank: interest rate less dividends)", Value::Null, -5.0, 5.0),
            rate("spot_range", "Prices to show, either way from now", 0.2, 0.01, 1.0),
            rates("volatility_moves", "Changes in volatility to show", json!([-0.1, -0.05, 0.0, 0.05, 0.1]), -5.0, 5.0, 21),
        ], outputs)]
}

#[cfg(test)]
mod tests {
    use super::super::tools::near;
    use super::*;

    const M: Market = Market { spot: 100.0, rate: 0.03, dividend_yield: 0.0 };

    fn leg(kind: What, strike: f64, quantity: f64, premium: f64) -> Leg {
        Leg { kind, strike, quantity, premium, years: 0.5, volatility: 0.25 }
    }

    fn check(legs: &[Leg], even: &[f64], best: Option<f64>, worst: Option<f64>) {
        let o = outcome(legs, &M, 0.5);
        assert!(o.exact);
        assert_eq!(o.break_evens.len(), even.len(), "{:?}", o.break_evens);
        o.break_evens.iter().zip(even).for_each(|(a, b)| near(*a, *b, 1e-11));
        for (a, b) in [(o.best, best), (o.worst, worst)] {
            assert_eq!(a.is_some(), b.is_some());
            near(a.unwrap_or(0.0), b.unwrap_or(0.0), 1e-11);
        }
    }

    #[test]
    fn payoffs_by_hand() {
        use What::*;
        check(&[leg(Call, 100.0, 1.0, 4.0)], &[104.0], None, Some(-4.0));
        check(&[leg(Call, 100.0, -1.0, 4.0)], &[104.0], Some(4.0), None);
        // A sold put loses at most its strike.
        check(&[leg(Put, 100.0, -1.0, 6.0)], &[94.0], Some(6.0), Some(-94.0));
        check(&[leg(Call, 100.0, 1.0, 4.0), leg(Put, 100.0, 1.0, 5.0)], &[91.0, 109.0], None, Some(-9.0));
        // Bought at 98, a call sold at 105 for 2.
        check(&[leg(Underlying, 0.0, 1.0, 98.0), leg(Call, 105.0, -1.0, 2.0)], &[96.0], Some(9.0), Some(-96.0));
        let condor = [leg(Put, 90.0, 1.0, 1.0), leg(Put, 95.0, -1.0, 2.0), leg(Call, 105.0, -1.0, 2.5), leg(Call, 110.0, 1.0, 1.0)];
        check(&condor, &[92.5, 107.5], Some(2.5), Some(-2.5));
        check(&[leg(Call, 95.0, 1.0, 7.0), leg(Call, 100.0, -2.0, 4.0), leg(Call, 105.0, 1.0, 2.0)], &[96.0, 104.0], Some(4.0), Some(-1.0));
        // Two sold for each bought: no floor above.
        check(&[leg(Call, 100.0, 1.0, 4.0), leg(Call, 105.0, -2.0, 2.0)], &[100.0, 110.0], Some(5.0), None);
        // Nothing held, nothing won.
        check(&[leg(Call, 100.0, 0.0, 4.0)], &[], Some(0.0), Some(0.0));
    }

    #[test]
    fn a_box_is_a_loan() {
        let out = super::super::run("strategy", json!({"template": "box", "multiplier": 1.0})).unwrap();
        // It pays the distance between its strikes, whatever happens: 10.
        let cost = 10.0 * (-0.03_f64 * 0.25).exp();
        near(out["cost"].as_f64().unwrap(), cost, 1e-11);
        near(out["maximum_profit"]["amount"].as_f64().unwrap(), 10.0 - cost, 1e-11);
        near(out["maximum_loss"]["amount"].as_f64().unwrap(), 10.0 - cost, 1e-11);
        near(out["net_greeks"]["delta"].as_f64().unwrap(), 0.0, 1e-12);
        assert_eq!((out["chance_of_profit"].as_f64(), out["break_evens"].as_array().unwrap().len()), (Some(1.0), 0));
    }

    #[test]
    fn chances() {
        let call = [leg(What::Call, 100.0, 1.0, 4.0)];
        let even = outcome(&call, &M, 0.5).break_evens;
        // A call bought breaks even above 104: N(d2) at that strike.
        let sd = 0.25 * 0.5_f64.sqrt();
        let d2 = ((100.0_f64 / 104.0).ln() + 0.03 * 0.5) / sd - 0.5 * sd;
        near(chance_of_profit(&call, &M, 0.5, &even, 0.03, 0.25), cdf(d2), 1e-13);
        let sold = [leg(What::Call, 100.0, -1.0, 4.0)];
        near(chance_of_profit(&sold, &M, 0.5, &even, 0.03, 0.25), 1.0 - cdf(d2), 1e-13);
        // Without volatility the forward decides.
        assert_eq!(chance_of_profit(&call, &M, 0.5, &even, 0.2, 0.0), 1.0);
        assert_eq!(chance_of_profit(&call, &M, 0.5, &even, 0.0, 0.0), 0.0);
        // Nothing is lost between the pieces.
        let out = super::super::run("strategy", json!({"template": "long_straddle"})).unwrap()["chance_of_profit"].as_f64().unwrap();
        let other = super::super::run("strategy", json!({"template": "short_straddle"})).unwrap()["chance_of_profit"].as_f64().unwrap();
        near(out + other, 1.0, 1e-12);
    }

    #[test]
    fn a_calendar_peaks_near_its_strike() {
        let near_leg = Leg { years: 0.25, ..leg(What::Call, 100.0, -1.0, 5.0) };
        let far_leg = Leg { years: 0.5, ..leg(What::Call, 100.0, 1.0, 7.5) };
        let legs = [near_leg, far_leg];
        let o = outcome(&legs, &M, 0.25);
        assert!(!o.exact && o.break_evens.len() == 2);
        assert!(o.break_evens[0] < 100.0 && o.break_evens[1] > 100.0);
        o.break_evens.iter().for_each(|s| near(profit(&legs, &M, *s, 0.25, 0.0), 0.0, 1e-9));
        // The best is at the strike, where the call sold runs out worthless.
        near(o.best.unwrap(), profit(&legs, &M, 100.0, 0.25, 0.0), 1e-9);
        // The worst is far away, where both are worth nothing.
        near(o.worst.unwrap(), -2.5, 1e-6);
    }

    #[test]
    fn templates_make_sense() {
        for (name, _, parts) in TEMPLATES {
            let out = super::super::run("strategy", json!({"template": name})).unwrap();
            assert_eq!(out["legs"].as_array().unwrap().len(), parts.len());
            // Bought and sold at the model's price: nothing won or lost yet.
            near(out["profit_now"].as_f64().unwrap(), 0.0, 1e-9);
            let (best, worst) = (&out["maximum_profit"], &out["maximum_loss"]);
            for (m, sign) in [(best, 1.0), (worst, -1.0)] {
                assert_eq!(m["amount"].is_null(), m["unlimited"] == true, "{name}");
                assert!(m["unlimited"] == true || sign * m["amount"].as_f64().unwrap() > 0.0 || *name == "box", "{name}");
            }
            for s in out["break_evens"].as_array().unwrap() {
                let legs: Vec<Leg> = out["legs"].as_array().unwrap().iter().map(|l| Leg {
                    kind: serde_json::from_value(l["kind"].clone()).unwrap(),
                    strike: l["strike"].as_f64().unwrap(), quantity: l["quantity"].as_f64().unwrap(),
                    premium: l["premium"].as_f64().unwrap(), years: l["years"].as_f64().unwrap(), volatility: 0.2,
                }).collect();
                near(profit(&legs, &M, s["price"].as_f64().unwrap(), 0.25, 0.0), 0.0, 1e-9);
            }
        }
        for (name, up, down) in [("long_straddle", true, false), ("short_strangle", false, true), ("call_ratio", false, true), ("iron_condor", false, false)] {
            let out = super::super::run("strategy", json!({"template": name})).unwrap();
            assert_eq!((out["maximum_profit"]["unlimited"] == true, out["maximum_loss"]["unlimited"] == true), (up, down), "{name}");
        }
    }

    #[test]
    fn the_grid_and_the_greeks_agree() {
        let at = |more: Value| {
            let mut input = json!({"legs": [
                {"kind": "call", "strike": 95.0, "quantity": 2.0, "premium": 8.0},
                {"kind": "put", "strike": 105.0, "quantity": -1.0, "years": 0.7, "volatility": 0.3},
                {"kind": "underlying", "quantity": -1.0},
            ], "volatility_moves": [0.0, 0.01]});
            super::super::join(&mut input, more);
            super::super::run("strategy", input).unwrap()
        };
        let out = at(json!({}));
        let mid = out["grid"]["profit"][0][10].as_f64().unwrap();
        near(mid, out["profit_now"].as_f64().unwrap(), 1e-9);
        let vega = out["net_greeks"]["vega"].as_f64().unwrap();
        near(out["grid"]["profit"][1][10].as_f64().unwrap() - mid, 0.01 * vega, 0.02 * vega.abs() * 0.01 + 0.5);
        for (legs, says) in [
            (json!([{"kind": "call"}]), "without a strike"),
            (json!([{"kind": "call", "strike": 0.0}]), "above 0"),
            (json!([{"strike": 5.0}]), "legs[0].kind is missing"),
        ] {
            let e = super::super::run("strategy", json!({"legs": legs})).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }
}
