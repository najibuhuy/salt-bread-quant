//! How much more a bond pays than the curves do, with and without the right to
//! call it back early.

use super::super::math::root;
use super::bonds::Bond;
use super::curves::{bootstrap, in_order, periods, rate_rows, sample, Between, Curve, Quote};
use super::form::{choice, figure, form, frequency, money, note, num, or, rate, tip, when};
use serde::Deserialize;
use serde_json::{json, Value};

/// Early repayment: from when and at what price, by the issuer (a call) or
/// asked for by the holder (a put).
#[derive(Debug, Clone, Copy)]
pub struct Early {
    pub from: f64,
    pub price: f64,
}

/// A tree of one-period rates that prices the curve it is made from: Kalotay,
/// Williams and Fabozzi (1993). Rates one step apart differ by a factor of
/// e^(2σ√Δ), or in the normal kind by 2σ√Δ (Ho and Lee, 1986).
pub struct Tree {
    f: f64,
    rates: Vec<Vec<f64>>,
}

impl Tree {
    /// `df[i]` is the price of 1 paid after i + 1 periods.
    pub fn new(df: &[f64], f: f64, vol: f64, normal: bool) -> Result<Tree, String> {
        let step = 2.0 * vol / f.sqrt();
        // What 1 paid at each node is worth today.
        let mut at = vec![1.0];
        let mut rates = vec![];
        for (i, goal) in df.iter().enumerate() {
            let rate = |x: f64, j: usize| if normal { x + step * j as f64 } else { x * (step * j as f64).exp() };
            let sum = |x: f64| at.iter().enumerate().map(|(j, q)| q / (1.0 + rate(x, j) / f)).sum::<f64>();
            // The lowest rate of this step, at which the tree pays what the curve does.
            let low = if normal { 1e-9 - f } else { 1e-12 };
            let high = f * (at.iter().sum::<f64>() / goal) + 1.0;
            let x = root(|x| sum(x) - goal, low, high).ok_or(
                "the rate tree can't follow this curve: in the lognormal tree every forward rate must be above 0",
            )?;
            let row: Vec<f64> = (0..=i).map(|j| rate(x, j)).collect();
            let mut next = vec![0.0; i + 2];
            for (j, q) in at.iter().enumerate() {
                let half = 0.5 * q / (1.0 + row[j] / f);
                next[j] += half;
                next[j + 1] += half;
            }
            at = next;
            rates.push(row);
        }
        Ok(Tree { f, rates })
    }

    /// A bond's price with `spread` on every rate, each side doing what is best
    /// for it on every coupon date from its first.
    pub fn price(&self, coupon: f64, spread: f64, call: Option<Early>, put: Option<Early>) -> f64 {
        let n = self.rates.len();
        let mut v = vec![100.0 + coupon; n + 1];
        for i in (0..n).rev() {
            let t = i as f64 / self.f + 1e-9;
            for j in 0..=i {
                let mut x = 0.5 * (v[j] + v[j + 1]) / (1.0 + (self.rates[i][j] + spread) / self.f);
                if i > 0 {
                    if let Some(c) = call.filter(|c| t >= c.from) {
                        x = x.min(c.price);
                    }
                    if let Some(p) = put.filter(|p| t >= p.from) {
                        x = x.max(p.price);
                    }
                    x += coupon;
                }
                v[j] = x;
            }
        }
        v[0]
    }

    fn lowest(&self) -> f64 {
        self.rates.iter().flatten().fold(f64::MAX, |m, r| m.min(*r))
    }
}

#[derive(Debug, Deserialize)]
struct SpreadIn {
    coupon: f64,
    years: f64,
    frequency: f64,
    clean_price: f64,
    government: Vec<Quote>,
    swaps: Vec<Quote>,
    zero_curve_from: String,
    call_from: Option<f64>,
    call_price: f64,
    put_from: Option<f64>,
    put_price: f64,
    tree: String,
    rate_volatility: f64,
    normal_volatility: f64,
}

/// A yield read off a list, straight between its rows.
fn read_off(quotes: &[Quote], t: f64) -> f64 {
    Curve::new(Between::Linear, &quotes.iter().map(|q| (q.years, q.rate)).collect::<Vec<_>>()).zero(t)
}

pub fn spread(input: Value) -> Result<Value, String> {
    let i: SpreadIn = super::read(input)?;
    let f = i.frequency;
    let b = Bond::of_years(i.years, f, i.coupon, 100.0);
    let full = i.clean_price + b.accrued;
    let y = b.yield_at(full).ok_or("no yield gives this price")?;
    let (gov, swaps) = (in_order(i.government, "government")?, in_order(i.swaps, "swaps")?);
    let base = if i.zero_curve_from == "swaps" { &swaps } else { &gov };
    let c = Curve::new(Between::Linear, &bootstrap(base, f, Between::Linear)?);
    let z = b.spread_over(&c, full).ok_or("no spread over this curve gives the price")?;
    let mut out = json!({
        "yield": y,
        "government_yield": read_off(&gov, i.years),
        "swap_rate": read_off(&swaps, i.years),
        "g_spread": y - read_off(&gov, i.years),
        "i_spread": y - read_off(&swaps, i.years),
        "z_spread": z,
    });
    let count = i.years * f;
    if (count - count.round()).abs() > 1e-6 || count.round() > 480.0 {
        out["note"] = json!("The option-adjusted spread needs a whole number of coupon periods, at most 480.");
        return Ok(out);
    }
    let call = i.call_from.map(|from| Early { from, price: i.call_price });
    let put = i.put_from.map(|from| Early { from, price: i.put_price });
    if call.zip(put).is_some_and(|(c, p)| p.price > c.price) {
        return Err("the put price can't be above the call price".into());
    }
    let grid: Vec<f64> = periods(i.years, f).iter().map(|p| p.0).collect();
    let normal = i.tree == "normal";
    let vol = if normal { i.normal_volatility } else { i.rate_volatility };
    // The curve moved in rates that compound with the coupons, as yields do.
    let tree = |by: f64| {
        let df: Vec<f64> = grid.iter().map(|t| (1.0 + (f * (c.zero(*t) / f).exp_m1() + by) / f).powf(-t * f)).collect();
        Tree::new(&df, f, vol, normal)
    };
    let coupon = 100.0 * i.coupon / f;
    let base = tree(0.0)?;
    let at = |s: f64| base.price(coupon, s, call, put);
    // No rate and spread together may take back more than all of a payment.
    let least = 1e-6 - f - base.lowest();
    let found = [(-0.02, 0.05), (least, 20.0)].into_iter().filter(|w| w.0 >= least).find_map(|(a, b)| root(|s| at(s) - full, a, b));
    let Some(oas) = found else {
        out["note"] = json!("No option-adjusted spread gives this price: a bond that can be handed back soon isn't worth so little.");
        return Ok(out);
    };
    let h = 0.0025;
    let moved = [h, -h].map(|h| tree(h).map_or(f64::NAN, |t| t.price(coupon, oas, call, put)));
    let plain = base.price(coupon, oas, None, None);
    super::join(&mut out, json!({
        "option_adjusted_spread": oas,
        "option_cost_in_spread": z - oas,
        // Above 0 when the issuer holds the dearer option.
        "option_cost_in_price": plain - full,
        "price_without_options": plain,
        "price_without_spread": at(0.0),
        "effective_duration": (moved[1] - moved[0]) / (2.0 * h * full),
        "effective_convexity": (moved[0] + moved[1] - 2.0 * full) / (full * h * h),
    }));
    Ok(out)
}

pub fn forms() -> Vec<Value> {
    let swaps = json!([(1.0, 0.043), (2.0, 0.041), (3.0, 0.041), (5.0, 0.042), (7.0, 0.0435), (10.0, 0.0455), (30.0, 0.0485)]
        .map(|(years, rate)| json!({"years": years, "rate": rate})));
    let duration = "How much of its price is lost when rates rise by one percentage point, in percent, early repayment counted in.";
    vec![form("spread", "Bonds", "Bond spreads",
        "How much a bond yields over governments and over swaps, and how much of that only pays for the right to repay it early.",
        vec![
            rate("coupon", "Coupon a year", 0.06, 0.0, 1.0),
            num("years", "Years to maturity", 5.0, 0.01, 100.0),
            frequency("frequency", "Coupons a year", 2),
            tip(money("clean_price", "Clean price for 100", 101.0, 1e-3, 1e6), "Without the interest earned since the last coupon."),
            rate_rows("government", "Government yields (bonds at par)", sample()),
            rate_rows("swaps", "Swap rates", swaps),
            choice("zero_curve_from", "Compare each payment with", "government", &[("government", "Governments"), ("swaps", "Swaps")]),
            or(num("call_from", "The issuer can repay after, years", 2.0, 0.0, 200.0), "never"),
            money("call_price", "At price", 100.0, 1e-3, 1e4),
            or(num("put_from", "The holder can hand it back after, years", Value::Null, 0.0, 200.0), "never"),
            money("put_price", "At price (hand back)", 100.0, 1e-3, 1e4),
            choice("tree", "How rates may move", "lognormal", &[("lognormal", "By shares of themselves (lognormal tree)"), ("normal", "By points (normal tree)")]),
            when(rate("rate_volatility", "Volatility of the short rate", 0.15, 0.0, 1.0), "tree", &["lognormal"]),
            when(rate("normal_volatility", "Volatility in rate points", 0.01, 0.0, 0.2), "tree", &["normal"]),
        ], vec![
            tip(figure("option_adjusted_spread", "Option-adjusted spread", "rate"), "The extra yield left after taking out what early repayment is worth."),
            tip(figure("z_spread", "Spread over the whole curve", "rate"), "Also called Z-spread: added to every zero rate it gives the price."),
            tip(figure("g_spread", "Spread over governments", "rate"), "Yield less that of a government bond as long (G-spread)."),
            tip(figure("i_spread", "Spread over swaps", "rate"), "Yield less the swap rate for the same time (I-spread)."),
            tip(figure("option_cost_in_spread", "Cost of early repayment, in yield", "rate"), "How much of the spread only pays for that right."),
            tip(figure("option_cost_in_price", "Cost of early repayment, in price", "money"), "Below 0 the holder's right is worth more than the issuer's."),
            note("note", "Note"),
            figure("yield", "Yield to maturity", "rate"),
            figure("government_yield", "Government yield", "rate"),
            figure("swap_rate", "Swap rate", "rate"),
            tip(figure("effective_duration", "Effective duration", "number"), duration),
            figure("effective_convexity", "Effective convexity", "number"),
            figure("price_without_options", "Price without early repayment", "money"),
            figure("price_without_spread", "Price if it paid no spread", "money"),
        ])]
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::super::tools::near;
    use super::*;

    fn get(v: &Value, key: &str) -> f64 {
        v[key].as_f64().unwrap()
    }

    /// Fabozzi's curve for the lattice: par yields of 3.5, 4.2, 4.7 and 5.2%, once a year.
    fn lattice(vol: f64, normal: bool) -> (Curve, Tree) {
        let par: Vec<Quote> =
            [0.035, 0.042, 0.047, 0.052].iter().enumerate().map(|(i, r)| Quote { years: i as f64 + 1.0, rate: *r, price: 100.0 }).collect();
        let c = Curve::new(Between::Linear, &bootstrap(&par, 1.0, Between::Linear).unwrap());
        let df: Vec<f64> = (1..=4).map(|t| c.df(t as f64)).collect();
        (c, Tree::new(&df, 1.0, vol, normal).unwrap())
    }

    #[test]
    fn the_lattice_against_fabozzi() {
        // Fabozzi, "Valuing bonds with embedded options": a 6.5% four-year bond is worth
        // 104.643 on this curve, and 102.899 if it can be called at 100 from year one,
        // at a volatility of 10%; at a price of 102.218 its spread is 35 points.
        let (_, tree) = lattice(0.1, false);
        let call = Some(Early { from: 1.0, price: 100.0 });
        near(tree.price(6.5, 0.0, None, None), 104.643, 5e-4);
        near(tree.price(6.5, 0.0, call, None), 102.899, 1e-3);
        near(tree.price(6.5, 0.0035, call, None), 102.218, 5e-3);
    }

    #[test]
    fn the_tree_prices_its_curve() {
        for (vol, normal) in [(0.0, false), (0.1, false), (0.4, false), (0.0, true), (0.01, true), (0.03, true)] {
            let (c, tree) = lattice(vol, normal);
            // Without options the volatility doesn't matter.
            let plain: f64 = (1..=4).map(|t| (if t == 4 { 107.0 } else { 7.0 }) * c.df(t as f64)).sum();
            near(tree.price(7.0, 0.0, None, None), plain, 1e-10);
            let (call, put) = (Early { from: 1.0, price: 100.0 }, Early { from: 2.0, price: 99.0 });
            assert!(tree.price(7.0, 0.0, Some(call), None) < plain);
            assert!(tree.price(4.0, 0.0, None, Some(put)) > tree.price(4.0, 0.0, None, None));
        }
    }

    #[test]
    fn spreads_that_must_agree() {
        // On a level government curve the G and Z spreads are one, and without options
        // so is the adjusted one.
        let level = json!([{"years": 1.0, "rate": 0.04}, {"years": 30.0, "rate": 0.04}]);
        let of = |call: f64| {
            let input = json!({"government": level, "swaps": level, "call_from": call, "years": 6.0, "clean_price": 97.0});
            run("spread", input).unwrap()
        };
        let (soon, never) = (of(2.0), of(100.0));
        near(get(&never, "g_spread"), get(&never, "z_spread"), 1e-10);
        near(get(&never, "g_spread"), get(&never, "i_spread"), 1e-15);
        // Nearly: added to rates that move, a spread weighs a little differently.
        near(get(&never, "option_adjusted_spread"), get(&never, "z_spread"), 1e-5);
        near(get(&never, "option_cost_in_price"), 0.0, 1e-6);
        // The call is worth something to the issuer, and shortens the bond.
        assert!(get(&soon, "option_cost_in_spread") > 0.0);
        assert!(get(&soon, "effective_duration") < get(&never, "effective_duration"));
        assert!(run("spread", json!({"years": 5.2})).unwrap()["note"].is_string());
        // Nobody sells for 1 what can be handed back at 100 next period.
        assert!(run("spread", json!({"clean_price": 1.0, "put_from": 0.0})).unwrap()["note"].is_string());
    }
}
