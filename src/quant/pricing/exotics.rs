//! Options with more to them than a strike: barriers, averages, extremes, two
//! assets, options on options. European, on a spot that moves as in Black and
//! Scholes; formulas as collected by Haug (2007), chapters 4 and 5, from the
//! papers named at each.

use super::super::math::root;
use super::form::{choice, figure, flag, form, money, needed, num, rate, table, tip, when};
use super::options::{black, bsm, Side, Terms, SIDES};
use super::tools::{exp_norm, floor0, gauss, norm, norm2};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Barrier {
    DownIn,
    DownOut,
    UpIn,
    UpOut,
}

/// Reiner and Rubinstein (1991). `h` is the barrier, watched all the time;
/// `rebate` is paid when it is hit (a knock-out) or at expiry when it never was
/// (a knock-in). A spot at or past the barrier has hit it.
pub fn barrier(o: &Terms, kind: Barrier, h: f64, rebate: f64) -> f64 {
    let Terms { s, k, t, r, q, v, .. } = *o;
    let (down, knock_in) = (matches!(kind, Barrier::DownIn | Barrier::DownOut), matches!(kind, Barrier::DownIn | Barrier::UpIn));
    if if down { s <= h } else { s >= h } {
        return if knock_in { bsm(o) } else { rebate };
    }
    let (df, dq, sd) = ((-r * t).exp(), (-q * t).exp(), v * t.sqrt());
    if sd <= 0.0 {
        // One path, straight on a log scale: it hits if it ends past the barrier.
        let end = s * ((r - q) * t).exp();
        let hit = if down { end <= h } else { end >= h };
        let when = (h / s).ln() / (r - q);
        return match (hit, knock_in) {
            (true, true) | (false, false) => bsm(o),
            (true, false) => rebate * (-r * when).exp(),
            (false, true) => rebate * df,
        };
    }
    let (z, e) = (o.side.sign(), if down { 1.0 } else { -1.0 });
    let mu = (r - q) / (v * v) - 0.5;
    let ln = (h / s).ln();
    // The spot's part and the strike's, each a power of H/S times a normal.
    let two = |sign: f64, x: f64, power: f64| {
        z * (s * dq * exp_norm(2.0 * (mu + 1.0) * power * ln, sign * x) - k * df * exp_norm(2.0 * mu * power * ln, sign * (x - sd)))
    };
    let shift = (1.0 + mu) * sd;
    let x1 = (s / k).ln() / sd + shift;
    let x2 = -ln / sd + shift;
    let y1 = (2.0 * ln + (s / k).ln()) / sd + shift;
    let y2 = ln / sd + shift;
    let (a, b, c, d) = (two(z, x1, 0.0), two(z, x2, 0.0), two(e, y1, 1.0), two(e, y2, 1.0));
    let above = k > h;
    let call = o.side == Side::Call;
    let within = match (call, down) {
        (true, true) if above => c,
        (true, true) => a - b + d,
        (true, false) if above => a,
        (true, false) => b - c + d,
        (false, true) if above => b - c + d,
        (false, true) => a,
        (false, false) if above => a - b + d,
        (false, false) => c,
    };
    let bonus = if rebate == 0.0 {
        0.0
    } else if knock_in {
        rebate * df * (norm(e * (x2 - sd)) - exp_norm(2.0 * mu * ln, e * (y2 - sd)))
    } else {
        let l = (mu * mu + 2.0 * r / (v * v)).sqrt();
        let zz = ln / sd + l * sd;
        rebate * (exp_norm((mu + l) * ln, e * zz) + exp_norm((mu - l) * ln, e * (zz - 2.0 * l * sd)))
    };
    // In and out together are the plain option.
    bonus + if knock_in { floor0(within) } else { floor0(a - within) }
}

/// Pays `cash` when it ends in the money (Reiner and Rubinstein, 1991).
pub fn cash_or_nothing(o: &Terms, cash: f64) -> f64 {
    let sd = o.v * o.t.sqrt();
    let ahead = (o.s / o.k).ln() + (o.r - o.q) * o.t;
    let z = o.side.sign();
    let d = if sd > 0.0 { ahead / sd - 0.5 * sd } else { ahead * f64::INFINITY };
    // Exactly at the strike with nothing left to chance, it doesn't pay.
    cash * (-o.r * o.t).exp() * if d.is_nan() { 0.0 } else { norm(z * d) }
}

/// Pays the asset itself when it ends in the money: the plain option and its strike in cash.
pub fn asset_or_nothing(o: &Terms) -> f64 {
    let strike = cash_or_nothing(o, o.k);
    floor0(o.side.sign() * bsm(o) + strike)
}

/// How much of an average is already known: over how long, and what it is.
#[derive(Debug, Clone, Copy)]
pub struct Past {
    pub years: f64,
    pub average: f64,
}

/// On the geometric average, watched all the time (Kemna and Vorst, 1990):
/// a product of lognormals is one.
pub fn geometric_asian(o: &Terms, past: Past) -> f64 {
    let share = if o.t + past.years > 0.0 { o.t / (o.t + past.years) } else { 1.0 };
    let known = if past.years > 0.0 { (1.0 - share) * past.average.ln() } else { 0.0 };
    let mid = known + share * (o.s.ln() + 0.5 * (o.r - o.q - 0.5 * o.v * o.v) * o.t);
    let sd = share * o.v * (o.t / 3.0).sqrt();
    let df = (-o.r * o.t).exp();
    black(o.side, (mid + 0.5 * sd * sd).exp() * df, o.k * df, sd)
}

/// On the arithmetic average (Turnbull and Wakeman, 1991): the average is
/// taken for a lognormal with its own first two moments.
pub fn arithmetic_asian(o: &Terms, past: Past) -> f64 {
    let Terms { side, s, k, t, r, q, v } = *o;
    let df = (-r * t).exp();
    if t <= 0.0 {
        return side.payoff(if past.years > 0.0 { past.average } else { s }, k);
    }
    let whole = t + past.years;
    // What the rest of the average has to beat.
    let k = (whole * k - past.years * past.average) / t;
    let b = r - q;
    let one = grow(b * t);
    let mean = s * one;
    if k <= 0.0 {
        return t / whole * df * if side == Side::Call { mean - k } else { 0.0 };
    }
    // E[A²] = 2/T² ∫∫ e^{b(u+w) + σ²u} over u < w, one integral done by hand.
    let c = b + v * v;
    let second = 2.0 * gauss(|x| x * (b * t * x).exp() * grow(c * t * x), 0.0, 1.0);
    let sd = floor0((second / (one * one)).ln()).sqrt();
    t / whole * black(side, mean * df, k * df, sd)
}

/// (e^x − 1)/x
fn grow(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        x.exp_m1() / x
    }
}

/// What the highest (or lowest) spot of the life will be beyond `m`, which it
/// is not past yet: max(highest − m, 0) for a call, max(m − lowest, 0) for a
/// put. Goldman, Sosin and Gatto (1979), Conze and Viswanathan (1991).
fn extreme(o: &Terms, m: f64) -> f64 {
    let Terms { side, s, t, r, q, v, .. } = *o;
    let sd = v * t.sqrt();
    let z = side.sign();
    if m <= 0.0 {
        return 0.0;
    }
    if sd <= 0.0 {
        let end = s * ((r - q) * t).exp();
        return (-r * t).exp() * side.payoff(if z > 0.0 { end.max(s) } else { end.min(s) }, m);
    }
    let with = |b: f64| {
        let (df, dq) = ((-r * t).exp(), ((b - r) * t).exp());
        let d = ((s / m).ln() + (b + 0.5 * v * v) * t) / sd;
        let power = 2.0 * b / (v * v);
        z * (s * dq * norm(z * d) - m * df * norm(z * (d - sd)))
            + z * s * df / power * ((b * t).exp() * norm(z * d) - exp_norm(-power * (s / m).ln(), z * (d - power * sd)))
    };
    // The formula divides by the drift; close to none, go straight between two sides of it.
    let (b, w) = (r - q, 1e-4 * v * v);
    floor0(if b.abs() < w { (with(w) * (w + b) + with(-w) * (w - b)) / (2.0 * w) } else { with(b) })
}

/// Pays the spot's distance from its lowest (call) or highest (put); `seen` is that so far.
pub fn floating_lookback(o: &Terms, seen: f64) -> f64 {
    let (df, dq) = ((-o.r * o.t).exp(), (-o.q * o.t).exp());
    match o.side {
        Side::Call => {
            let low = seen.min(o.s);
            floor0(o.s * dq - low * df + extreme(&Terms { side: Side::Put, ..*o }, low))
        }
        Side::Put => {
            let high = seen.max(o.s);
            floor0(high * df - o.s * dq + extreme(&Terms { side: Side::Call, ..*o }, high))
        }
    }
}

/// Pays the highest spot over the strike (call) or the strike over the lowest (put).
pub fn fixed_lookback(o: &Terms, seen: f64) -> f64 {
    let seen = if o.side == Side::Call { seen.max(o.s) } else { seen.min(o.s) };
    let from = if o.side == Side::Call { seen.max(o.k) } else { seen.min(o.k) };
    (-o.r * o.t).exp() * o.side.payoff(seen, o.k) + extreme(o, from)
}

/// The second asset of an exchange or a spread.
#[derive(Debug, Clone, Copy)]
pub struct Second {
    pub s: f64,
    pub q: f64,
    pub v: f64,
    pub rho: f64,
}

/// The right to give the second asset for the first (Margrabe, 1978).
pub fn exchange(o: &Terms, two: &Second) -> f64 {
    let sd = floor0(o.v * o.v + two.v * two.v - 2.0 * two.rho * o.v * two.v).sqrt() * o.t.sqrt();
    black(Side::Call, o.s * (-o.q * o.t).exp(), two.s * (-two.q * o.t).exp(), sd)
}

/// On the first price less the second, over a strike (Kirk, 1995): the second
/// and the strike together are taken for a lognormal.
pub fn spread(o: &Terms, two: &Second) -> f64 {
    let (df, t) = ((-o.r * o.t).exp(), o.t);
    let (f1, f2) = (o.s * (-o.q * t).exp(), two.s * (-two.q * t).exp());
    let k = o.k * df;
    if f2 + k <= 0.0 {
        return if o.side == Side::Call { f1 - f2 - k } else { 0.0 };
    }
    let part = two.v * f2 / (f2 + k);
    let sd = floor0(o.v * o.v - 2.0 * two.rho * o.v * part + part * part).sqrt() * t.sqrt();
    black(o.side, f1, f2 + k, sd)
}

/// To be made a call or a put at `t1` (Rubinstein, 1991). By parity it is a call
/// now and, at `t1`, a put on the difference.
pub fn chooser(o: &Terms, t1: f64) -> f64 {
    let rest = o.t - t1;
    let put = Terms { side: Side::Put, k: o.k * (-(o.r - o.q) * rest).exp(), t: t1, ..*o };
    bsm(&Terms { side: Side::Call, ..*o }) + (-o.q * rest).exp() * bsm(&put)
}

/// An option (`outer`), struck at `k1` and expiring at `t1`, on the option `o`: Geske (1979).
pub fn compound(o: &Terms, outer: Side, k1: f64, t1: f64) -> f64 {
    let Terms { s, k, t, r, q, v, .. } = *o;
    let (z, w) = (o.side.sign(), outer.sign());
    let then = |s: f64| bsm(&Terms { s, t: t - t1, ..*o });
    if t1 <= 0.0 || v <= 0.0 {
        let ahead = then(s * ((r - q) * t1).exp());
        return (-r * t1).exp() * outer.payoff(ahead, k1);
    }
    // The spot at which the inner option is worth just the outer strike.
    let edge = if k1 <= 0.0 {
        if z > 0.0 { 0.0 } else { f64::INFINITY }
    } else {
        let far = if z > 0.0 {
            (1..200).map(|i| k * 2.0_f64.powi(i)).find(|x| then(*x) > k1)
        } else {
            Some(k * 1e-12).filter(|x| then(*x) > k1)
        };
        let near = if z > 0.0 { k * 1e-12 } else { k * 1e12 };
        far.and_then(|far| root(|x| then(x.exp()) - k1, near.ln(), far.ln())).map_or(if z > 0.0 { f64::INFINITY } else { 0.0 }, f64::exp)
    };
    let (sd1, sd) = (v * t1.sqrt(), v * t.sqrt());
    let y = ((s / edge).ln() + (r - q + 0.5 * v * v) * t1) / sd1;
    let x = ((s / k).ln() + (r - q + 0.5 * v * v) * t) / sd;
    let rho = w * (t1 / t).sqrt();
    let inner = s * (-q * t).exp() * norm2(z * x, z * w * y, rho) - k * (-r * t).exp() * norm2(z * (x - sd), z * w * (y - sd1), rho);
    floor0(w * z * inner - w * k1 * (-r * t1).exp() * norm(z * w * (y - sd1)))
}

/// Starts at `t1` with a strike of `share` times the spot of that day (Rubinstein, 1990).
pub fn forward_start(o: &Terms, share: f64, t1: f64) -> f64 {
    o.s * (-o.q * t1).exp() * bsm(&Terms { s: 1.0, k: share, t: o.t - t1, ..*o })
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Quote {
    pub strike: f64,
    pub volatility: f64,
}

/// The variance a swap on it should be struck at: 2/T times the worth of the
/// out-of-the-money options, each over its strike squared (Demeterfi, Derman,
/// Kamal and Zou, 1999). Volatilities between strikes go straight in the
/// logarithm of the strike, and stay flat beyond the ends.
pub fn fair_variance(f: f64, t: f64, smile: &[Quote]) -> f64 {
    if !(t > 0.0) || smile.is_empty() {
        return f64::NAN;
    }
    let mut x: Vec<(f64, f64)> = smile.iter().map(|q| ((q.strike / f).ln(), q.volatility)).collect();
    x.sort_by(|a, b| a.0.total_cmp(&b.0));
    let vol = |k: f64| match x.partition_point(|p| p.0 <= k) {
        0 => x[0].1,
        i if i == x.len() => x[i - 1].1,
        i => x[i - 1].1 + (x[i].1 - x[i - 1].1) * (k - x[i - 1].0) / (x[i].0 - x[i - 1].0),
    };
    // Panels end where the volatility bends and where calls take over from puts.
    let most = x.iter().fold(0.0_f64, |m, p| m.max(p.1)) * t.sqrt();
    let wide = 9.0 * most + most * most;
    let mut cuts: Vec<f64> = x.iter().map(|p| p.0).filter(|k| k.abs() < wide).chain([-wide, 0.0, wide]).collect();
    cuts.sort_by(f64::total_cmp);
    let worth = |k: f64| {
        let side = if k < 0.0 { Side::Put } else { Side::Call };
        black(side, 1.0, k.exp(), vol(k) * t.sqrt()) * (-k).exp()
    };
    let panel = |a: f64, b: f64| {
        let n = ((b - a) / (0.7 * most)).ceil().clamp(1.0, 60.0);
        (0..n as usize).map(|i| gauss(worth, a + (b - a) * i as f64 / n, a + (b - a) * (i + 1) as f64 / n)).sum::<f64>()
    };
    2.0 / t * cuts.windows(2).map(|w| panel(w[0], w[1])).sum::<f64>()
}

// ---- requests --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Barrier,
    CashOrNothing,
    AssetOrNothing,
    GeometricAsian,
    ArithmeticAsian,
    FloatingLookback,
    FixedLookback,
    Exchange,
    Spread,
    Chooser,
    Compound,
    ForwardStart,
    VarianceSwap,
}

#[derive(Debug, Deserialize)]
struct ExoticIn {
    kind: Kind,
    side: Side,
    spot: f64,
    strike: f64,
    years: f64,
    rate: f64,
    dividend_yield: f64,
    volatility: f64,
    barrier_kind: Barrier,
    barrier: f64,
    rebate: f64,
    cash: f64,
    average_years: f64,
    average_so_far: Option<f64>,
    extreme_so_far: Option<f64>,
    second_spot: f64,
    second_dividend_yield: f64,
    second_volatility: f64,
    correlation: f64,
    first_years: f64,
    outer_side: Side,
    outer_strike: f64,
    strike_share: f64,
    smile: Vec<Quote>,
    spots_are_futures: bool,
}

pub fn exotic(input: Value) -> Result<Value, String> {
    let i: ExoticIn = super::read(input)?;
    let carry = |q: f64| if i.spots_are_futures && i.kind == Kind::Spread { i.rate } else { q };
    let o = Terms {
        side: i.side, s: i.spot, k: i.strike, t: i.years, r: i.rate, q: carry(i.dividend_yield), v: i.volatility,
    };
    if i.kind == Kind::VarianceSwap {
        if !(o.t > 0.0) {
            return Err("a variance swap needs time to run: years must be above 0".into());
        }
        let flat = [Quote { strike: o.s, volatility: o.v }];
        let f = o.s * ((o.r - o.q) * o.t).exp();
        let fair = fair_variance(f, o.t, if i.smile.is_empty() { &flat } else { &i.smile });
        return Ok(json!({"kind": i.kind, "fair_variance": fair, "fair_volatility": fair.sqrt(), "forward": f}));
    }
    if matches!(i.kind, Kind::Chooser | Kind::Compound | Kind::ForwardStart) && i.first_years > i.years {
        return Err("first_years can't be later than years".into());
    }
    let past = Past { years: i.average_years, average: i.average_so_far.unwrap_or(i.spot) };
    let two = Second { s: i.second_spot, q: carry(i.second_dividend_yield), v: i.second_volatility, rho: i.correlation };
    let price = |o: &Terms| match i.kind {
        Kind::Barrier => barrier(o, i.barrier_kind, i.barrier, i.rebate),
        Kind::CashOrNothing => cash_or_nothing(o, i.cash),
        Kind::AssetOrNothing => asset_or_nothing(o),
        Kind::GeometricAsian => geometric_asian(o, past),
        Kind::ArithmeticAsian => arithmetic_asian(o, past),
        Kind::FloatingLookback => floating_lookback(o, i.extreme_so_far.unwrap_or(i.spot)),
        Kind::FixedLookback => fixed_lookback(o, i.extreme_so_far.unwrap_or(i.spot)),
        Kind::Exchange => exchange(o, &two),
        Kind::Spread => spread(o, &two),
        Kind::Chooser => chooser(o, i.first_years),
        Kind::Compound => compound(o, i.outer_side, i.outer_strike, i.first_years),
        Kind::ForwardStart => forward_start(o, i.strike_share, i.first_years),
        Kind::VarianceSwap => f64::NAN,
    };
    let value = price(&o);
    if !value.is_finite() {
        return Err("these inputs are too extreme to price".into());
    }
    // Differences that stay on one side of what makes the price jump or bend.
    let mut h = o.s * 1e-3;
    if i.kind == Kind::Barrier && o.s != i.barrier {
        h = h.min(0.4 * (o.s - i.barrier).abs());
    }
    let extreme = i.extreme_so_far.unwrap_or(i.spot);
    if matches!(i.kind, Kind::FloatingLookback | Kind::FixedLookback) && o.s != extreme {
        h = h.min(0.4 * (o.s - extreme).abs());
    }
    let hv = (0.1 * o.v).min(1e-3);
    let ([down, up], alive) = ([-h, h].map(|h| price(&Terms { s: o.s + h, ..o })), o.t > 0.0 && o.v > 0.0);
    let vega = (price(&Terms { v: o.v + hv, ..o }) - price(&Terms { v: o.v - hv, ..o })) / (2.0 * hv);
    let only = |x: f64| if alive { x } else { f64::NAN };
    let mut out = json!({
        "kind": i.kind,
        "price": value,
        "delta": only((up - down) / (2.0 * h)),
        "gamma": only((up - 2.0 * value + down) / (h * h)),
        "vega": only(vega),
    });
    let single = !matches!(i.kind, Kind::Exchange | Kind::Spread | Kind::Chooser | Kind::Compound | Kind::ForwardStart);
    if single {
        out["plain_option_price"] = json!(bsm(&o));
    }
    if i.kind == Kind::Barrier {
        let down = matches!(i.barrier_kind, Barrier::DownIn | Barrier::DownOut);
        out["barrier_already_hit"] = json!(if down { o.s <= i.barrier } else { o.s >= i.barrier });
    }
    Ok(out)
}

pub fn forms() -> Vec<Value> {
    let only = |f, kinds: &[&str]| when(f, "kind", kinds);
    let two = &["exchange", "spread"];
    let later = &["chooser", "compound", "forward_start"];
    let struck = &[
        "barrier", "cash_or_nothing", "asset_or_nothing", "geometric_asian", "arithmetic_asian", "fixed_lookback",
        "spread", "chooser", "compound",
    ];
    let sided = &[
        "barrier", "cash_or_nothing", "asset_or_nothing", "geometric_asian", "arithmetic_asian", "floating_lookback",
        "fixed_lookback", "spread", "compound", "forward_start",
    ];
    let averages = &["geometric_asian", "arithmetic_asian"];
    let extremes = &["floating_lookback", "fixed_lookback"];
    vec![form("exotic", "Options", "Exotic option",
        "The price of a European option whose payoff depends on a barrier, an average, an extreme, a second asset or a later choice.",
        vec![
            choice("kind", "Kind", "barrier", &[
                ("barrier", "Barrier (knock-in or knock-out)"),
                ("cash_or_nothing", "Digital, pays cash"),
                ("asset_or_nothing", "Digital, pays the asset"),
                ("geometric_asian", "Asian, geometric average"),
                ("arithmetic_asian", "Asian, arithmetic average"),
                ("floating_lookback", "Lookback, floating strike"),
                ("fixed_lookback", "Lookback, fixed strike"),
                ("exchange", "Exchange one asset for another"),
                ("spread", "On the spread between two prices"),
                ("chooser", "Chooser: call or put, decided later"),
                ("compound", "Option on an option"),
                ("forward_start", "Forward start"),
                ("variance_swap", "Variance swap, fair strike"),
            ]),
            only(choice("side", "Call or put", "call", SIDES), sided),
            money("spot", "Price now", 100.0, 1e-6, 1e9),
            only(money("strike", "Strike price", 100.0, 0.0, 1e9), struck),
            num("years", "Years to expiry", 0.5, 0.0, 100.0),
            rate("rate", "Interest rate, compounded continuously", 0.05, -0.2, 1.0),
            rate("dividend_yield", "Dividend yield, compounded continuously", 0.0, -0.5, 1.0),
            rate("volatility", "Volatility a year", 0.2, 0.0, 5.0),
            only(choice("barrier_kind", "Barrier", "down_out", &[
                ("down_in", "Down and in"), ("down_out", "Down and out"), ("up_in", "Up and in"), ("up_out", "Up and out"),
            ]), &["barrier"]),
            only(money("barrier", "Barrier price", 90.0, 1e-6, 1e9), &["barrier"]),
            only(money("rebate", "Rebate", 0.0, 0.0, 1e9), &["barrier"]),
            only(money("cash", "Cash paid", 10.0, 0.0, 1e9), &["cash_or_nothing"]),
            only(num("average_years", "Years already averaged", 0.0, 0.0, 100.0), averages),
            only(money("average_so_far", "Average so far (blank: the price now)", Value::Null, 1e-6, 1e9), averages),
            only(money("extreme_so_far", "Lowest or highest so far (blank: the price now)", Value::Null, 1e-6, 1e9), extremes),
            only(money("second_spot", "Second price", 95.0, 1e-6, 1e9), two),
            only(rate("second_dividend_yield", "Second dividend yield", 0.0, -0.5, 1.0), two),
            only(rate("second_volatility", "Second volatility", 0.25, 0.0, 5.0), two),
            only(num("correlation", "Correlation of the two", 0.5, -1.0, 1.0), two),
            only(flag("spots_are_futures", "The two prices are futures prices", false), &["spread"]),
            only(num("first_years", "Years until the choice, the first expiry or the start", 0.25, 0.0, 100.0), later),
            only(choice("outer_side", "The option on it is a", "call", SIDES), &["compound"]),
            only(money("outer_strike", "Its strike price", 5.0, 0.0, 1e9), &["compound"]),
            only(rate("strike_share", "Strike as a share of the price at the start", 1.0, 1e-3, 1e3), &["forward_start"]),
            only(table("smile", "Volatility by strike (blank: the one above)", json!([]), 200, vec![
                needed(money("strike", "Strike", Value::Null, 1e-6, 1e9)),
                needed(rate("volatility", "Volatility", Value::Null, 0.0, 5.0)),
            ]), &["variance_swap"]),
        ], vec![
            figure("price", "Price", "money"),
            tip(figure("fair_volatility", "Fair volatility", "rate"), "The volatility at which a variance swap costs nothing today."),
            tip(figure("fair_variance", "Fair variance", "number"), "That volatility squared."),
            figure("forward", "Forward price", "money"),
            tip(figure("plain_option_price", "Plain option's price", "money"), "A call or put with the same strike and expiry and nothing special."),
            figure("barrier_already_hit", "Barrier already hit", "boolean"),
            tip(figure("delta", "Delta", "number"), "What it gains when the price rises by 1."),
            tip(figure("gamma", "Gamma", "number"), "How much delta changes when the price rises by 1."),
            tip(figure("vega", "Vega", "number"), "What it gains per 1.00 (100 points) of volatility."),
        ])]
}

#[cfg(test)]
mod tests {
    use super::super::super::math::{mean, stdev, Rng};
    use super::super::tools::near;
    use super::*;
    use Side::{Call, Put};

    fn terms(side: Side, s: f64, k: f64, t: f64, r: f64, b: f64, v: f64) -> Terms {
        // Haug writes the cost of carry b = r − q.
        Terms { side, s, k, t, r, q: r - b, v }
    }

    #[test]
    fn barriers_against_the_published_table() {
        // Haug (2007), table 4-13: S = 100, rebate 3, T = 0.5, r = 0.08, b = 0.04, σ = 0.25.
        let table = [
            (Call, Barrier::DownOut, 95.0, [9.0246, 6.7924, 4.8759]),
            (Call, Barrier::DownOut, 100.0, [3.0, 3.0, 3.0]),
            (Call, Barrier::UpOut, 105.0, [2.6789, 2.3580, 2.3453]),
            (Call, Barrier::DownIn, 95.0, [7.7627, 4.0109, 2.0576]),
            (Call, Barrier::DownIn, 100.0, [13.8333, 7.8494, 3.9795]),
            (Call, Barrier::UpIn, 105.0, [14.1112, 8.4482, 4.5910]),
            (Put, Barrier::DownOut, 95.0, [2.2798, 2.2947, 2.6252]),
            (Put, Barrier::UpOut, 105.0, [3.7760, 5.4932, 7.5187]),
            (Put, Barrier::DownIn, 95.0, [2.9586, 6.5677, 11.9752]),
            (Put, Barrier::DownIn, 100.0, [2.2845, 5.9085, 11.6465]),
            (Put, Barrier::UpIn, 105.0, [1.4653, 3.3721, 7.0846]),
        ];
        for (side, kind, h, prices) in table {
            for (k, price) in [90.0, 100.0, 110.0].into_iter().zip(prices) {
                near(barrier(&terms(side, 100.0, k, 0.5, 0.08, 0.04, 0.25), kind, h, 3.0), price, 5e-5);
            }
        }
    }

    #[test]
    fn in_and_out_make_the_whole() {
        for side in [Call, Put] {
            for (k, v, b) in [(80.0, 0.2, 0.03), (100.0, 0.6, -0.05), (125.0, 0.01, 0.05), (100.0, 0.002, 0.1), (100.0, 0.0, 0.05)] {
                let o = terms(side, 100.0, k, 1.0, 0.05, b, v);
                for (kin, kout, h) in [(Barrier::DownIn, Barrier::DownOut, 92.0), (Barrier::UpIn, Barrier::UpOut, 104.0)] {
                    let (a, b) = (barrier(&o, kin, h, 0.0), barrier(&o, kout, h, 0.0));
                    near(a + b, bsm(&o), 1e-10);
                    // A rebate is paid one way or the other: at least its value at the end.
                    let paid = barrier(&o, kin, h, 2.0) + barrier(&o, kout, h, 2.0) - bsm(&o);
                    assert!(paid >= 2.0 * (-0.05_f64).exp() - 1e-9 && paid <= 2.0 + 1e-9, "{paid}");
                }
            }
        }
        // A barrier out of reach.
        let o = terms(Call, 100.0, 100.0, 0.5, 0.05, 0.05, 0.2);
        near(barrier(&o, Barrier::DownOut, 1.0, 5.0), bsm(&o), 1e-12);
        near(barrier(&o, Barrier::UpIn, 1e4, 0.0), 0.0, 1e-12);
    }

    #[test]
    fn digitals() {
        // Haug (2007), 4.19.2 and 4.19.3: 2.6710 and 20.2069.
        near(cash_or_nothing(&terms(Put, 100.0, 80.0, 0.75, 0.06, 0.0, 0.35), 10.0), 2.6710, 5e-5);
        near(asset_or_nothing(&terms(Put, 70.0, 65.0, 0.5, 0.07, 0.02, 0.27)), 20.2069, 5e-5);
        let o = terms(Call, 100.0, 110.0, 0.7, 0.05, 0.03, 0.3);
        near(cash_or_nothing(&o, 1.0) + cash_or_nothing(&Terms { side: Put, ..o }, 1.0), (-0.035_f64).exp(), 1e-14);
        near(asset_or_nothing(&o) + asset_or_nothing(&Terms { side: Put, ..o }), 100.0 * (-0.014_f64).exp(), 1e-11);
        // A digital is how fast a call falls as its strike rises.
        let call = |k| bsm(&Terms { k, ..o });
        near(cash_or_nothing(&o, 1.0), (call(109.999) - call(110.001)) / 0.002, 1e-6);
        near(cash_or_nothing(&Terms { v: 0.0, ..o }, 1.0), 0.0, 1e-15);
        near(cash_or_nothing(&Terms { v: 0.0, k: 90.0, ..o }, 1.0), (-0.035_f64).exp(), 1e-15);
    }

    /// Paths of `n` steps, each with its mirror image; the mean of `pay` over them.
    fn simulate(o: &Terms, n: usize, paths: usize, pay: impl Fn(&[f64]) -> f64) -> (f64, f64) {
        let mut rng = Rng::new(11);
        let dt = o.t / n as f64;
        let (drift, sd) = ((o.r - o.q - 0.5 * o.v * o.v) * dt, o.v * dt.sqrt());
        let x: Vec<f64> = (0..paths)
            .map(|_| {
                let z: Vec<f64> = (0..n).map(|_| rng.normal()).collect();
                let one = |sign: f64| {
                    let mut at = o.s;
                    let path: Vec<f64> = z.iter().map(|z| {
                        at *= (drift + sd * sign * z).exp();
                        at
                    }).collect();
                    pay(&path)
                };
                0.5 * (-o.r * o.t).exp() * (one(1.0) + one(-1.0))
            })
            .collect();
        (mean(&x), stdev(&x) / (paths as f64).sqrt())
    }

    const FRESH: Past = Past { years: 0.0, average: 1.0 };

    #[test]
    fn averages() {
        // Haug (2007), 4.20.1: 4.6922.
        near(geometric_asian(&terms(Put, 80.0, 85.0, 0.25, 0.05, 0.08, 0.2), FRESH), 4.6922, 5e-5);
        for (side, k, b, v) in [(Call, 100.0, 0.05, 0.3), (Put, 105.0, 0.0, 0.2), (Call, 90.0, -0.04, 0.4)] {
            let o = terms(side, 100.0, k, 1.0, 0.05, b, v);
            // Midpoints of 50 steps stand for watching all the time.
            let average = |p: &[f64]| {
                let mut before = 100.0;
                let sum: f64 = p.iter().map(|x| { let m = 0.5 * (before + x); before = *x; m }).sum();
                side.payoff(sum / p.len() as f64, k)
            };
            let (price, error) = simulate(&o, 50, 4_000, average);
            // The lognormal stand-in is itself a few hundredths off.
            near(arithmetic_asian(&o, FRESH), price, 3.0 * error + 0.06);
        }
        let o = terms(Call, 100.0, 95.0, 1.0, 0.06, 0.03, 0.25);
        // Parity: the average's own mean less the strike.
        let gap = arithmetic_asian(&o, FRESH) - arithmetic_asian(&Terms { side: Put, ..o }, FRESH);
        near(gap, (-0.06_f64).exp() * (100.0 * 0.03_f64.exp_m1() / 0.03 - 95.0), 1e-11);
        // Without volatility the two averages are nearly one, and the arithmetic is the larger.
        assert!(arithmetic_asian(&o, FRESH) > geometric_asian(&o, FRESH));
        // Without drift, E[A²] has a closed form: 2(e^x − 1 − x)/x² with x = σ²T.
        let flat = Terms { q: o.r, ..o };
        let x: f64 = 0.0625;
        let sd = (2.0 * (x.exp_m1() - x) / (x * x)).ln().sqrt();
        near(arithmetic_asian(&flat, FRESH), black(Call, 100.0 * (-0.06_f64).exp(), 95.0 * (-0.06_f64).exp(), sd), 1e-11);
    }

    #[test]
    fn averages_under_way() {
        let o = terms(Call, 100.0, 95.0, 0.5, 0.06, 0.03, 0.25);
        let df = (-0.03_f64).exp();
        // So high an average so far that the call is sure to pay.
        let past = Past { years: 0.5, average: 250.0 };
        let mean = 100.0 * 0.015_f64.exp_m1() / 0.015;
        near(arithmetic_asian(&o, past), df * (0.5 * 250.0 + 0.5 * mean - 95.0), 1e-10);
        assert_eq!(arithmetic_asian(&Terms { side: Put, ..o }, past), 0.0);
        // Nothing left to average: what it is.
        near(arithmetic_asian(&Terms { t: 0.0, ..o }, Past { years: 1.0, average: 101.0 }), 6.0, 1e-12);
        near(geometric_asian(&Terms { t: 0.0, ..o }, Past { years: 1.0, average: 101.0 }), 6.0, 1e-12);
        // Little left: close to it.
        near(geometric_asian(&Terms { t: 1e-9, ..o }, Past { years: 1.0, average: 101.0 }), 6.0, 1e-6);
    }

    #[test]
    fn extremes_against_the_books() {
        // Haug (2007), 4.15.1: 25.3533. Some of the book's last digits are one
        // below what rounding gives here.
        near(floating_lookback(&terms(Call, 120.0, 0.0, 0.5, 0.1, 0.04, 0.3), 100.0), 25.3533, 1e-4);
        // Haug (2007), table 4-9: calls on the highest, S = 100, T = 0.5, r = b = 0.1.
        for (v, prices) in [(0.1, [13.2687, 8.5126, 4.3908]), (0.2, [18.9263, 14.1702, 9.8905]), (0.3, [24.9857, 20.2296, 15.8512])] {
            for (k, price) in [95.0, 100.0, 105.0].into_iter().zip(prices) {
                near(fixed_lookback(&terms(Call, 100.0, k, 0.5, 0.1, 0.1, v), 100.0), price, 1e-4);
            }
        }
    }

    #[test]
    fn extremes_by_simulation_and_without_drift() {
        // Watched 100 times instead of always, an extreme falls short by about
        // 0.5826·σ√dt (Broadie, Glasserman and Kou, 1999); the test widens by it.
        for (side, b) in [(Call, 0.05), (Put, -0.03)] {
            let o = terms(side, 100.0, 102.0, 0.5, 0.05, b, 0.25);
            let past = 0.5826 * 0.25 * (0.5_f64 / 100.0).sqrt();
            let most = |p: &[f64]| match side {
                Call => side.payoff(p.iter().fold(100.0 * (-past).exp(), |m, x| m.max(*x)) * past.exp(), 102.0),
                Put => side.payoff(p.iter().fold(100.0 * past.exp(), |m, x| m.min(*x)) * (-past).exp(), 102.0),
            };
            let (price, error) = simulate(&o, 100, 3_000, most);
            near(fixed_lookback(&o, 100.0), price, 3.0 * error + 0.05);
        }
        // Goldman, Sosin and Gatto's own formula for no drift, against the way between two sides.
        let (s, m, v, t, r) = (100.0, 96.0, 0.3_f64, 0.75_f64, 0.05_f64);
        let sd = v * t.sqrt();
        let a = ((s / m) as f64).ln() / sd + 0.5 * sd;
        let n = super::super::super::math::pdf;
        let df = (-r * t).exp();
        let exact = s * df * norm(a) - m * df * norm(a - sd) + s * df * sd * (n(a) + a * (norm(a) - 1.0));
        for b in [0.0, 1e-9, 1e-6] {
            near(floating_lookback(&terms(Call, s, 0.0, t, r, b, v), m), exact, 1e-5 + 100.0 * b);
        }
        // One path, up: its lowest is where it starts, its highest where it ends.
        let o = terms(Call, 100.0, 90.0, 1.0, 0.05, 0.05, 0.0);
        near(floating_lookback(&o, 100.0), 100.0 - 100.0 * (-0.05_f64).exp(), 1e-12);
        near(floating_lookback(&Terms { side: Put, ..o }, 100.0), 0.0, 1e-12);
    }

    #[test]
    fn two_assets() {
        let two = Second { s: 20.0, q: 0.05, v: 0.36, rho: 0.42 };
        // Haug (2007), 5.4 on futures: 2.1670.
        near(spread(&terms(Call, 28.0, 7.0, 0.25, 0.05, 0.0, 0.29), &two), 2.1670, 5e-5);
        // With no strike a spread is an exchange, whatever the rate.
        let o = terms(Call, 22.0, 0.0, 0.4, 0.08, 0.02, 0.25);
        near(spread(&o, &two), exchange(&o, &two), 1e-13);
        // A second asset that is cash is a strike.
        let cash = Second { s: 25.0 * (-0.08_f64 * 0.4).exp(), q: 0.0, v: 0.0, rho: 0.0 };
        near(exchange(&o, &cash), bsm(&Terms { k: 25.0, ..o }), 1e-13);
        let gap = spread(&Terms { k: 3.0, ..o }, &two) - spread(&Terms { k: 3.0, side: Put, ..o }, &two);
        near(gap, 22.0 * (-0.024_f64).exp() - 20.0 * (-0.02_f64).exp() - 3.0 * (-0.032_f64).exp(), 1e-12);
    }

    #[test]
    fn later_choices() {
        // Haug (2007), 4.12.1, 4.13 and 4.10: 6.1071, 21.1965 and 4.4064. The
        // second comes to 21.19635 here, which the integral below bears out.
        near(chooser(&terms(Call, 50.0, 50.0, 0.5, 0.08, 0.08, 0.25), 0.25), 6.1071, 5e-5);
        near(compound(&terms(Call, 500.0, 520.0, 0.5, 0.08, 0.05, 0.35), Put, 50.0, 0.25), 21.1965, 2e-4);
        near(forward_start(&terms(Call, 60.0, 0.0, 1.0, 0.08, 0.04, 0.3), 1.1, 0.25), 4.4064, 1e-4);
        // Chosen at once it is the dearer of the two; at the end it is both.
        let o = terms(Call, 100.0, 104.0, 1.0, 0.05, 0.02, 0.3);
        let (call, put) = (bsm(&o), bsm(&Terms { side: Put, ..o }));
        near(chooser(&o, 0.0), call.max(put), 1e-12);
        near(chooser(&o, 1.0), call + put, 1e-12);
        near(forward_start(&Terms { k: 1.0, ..o }, 1.04, 0.0), call, 1e-12);
    }

    #[test]
    fn options_on_options() {
        for side in [Call, Put] {
            for k1 in [0.0, 2.0, 9.0, 60.0, 150.0] {
                let o = terms(side, 100.0, 104.0, 1.0, 0.05, 0.02, 0.3);
                let (a, b) = (compound(&o, Call, k1, 0.4), compound(&o, Put, k1, 0.4));
                near(a - b, bsm(&o) - k1 * (-0.02_f64).exp(), 1e-9);
                // The same from the inner option's price on the day, weighed over the spot.
                let then = |z: f64| {
                    let s = 100.0 * ((0.02 - 0.045) * 0.4 + 0.3 * 0.4_f64.sqrt() * z).exp();
                    super::super::super::math::pdf(z) * Call.payoff(bsm(&Terms { s, t: 0.6, ..o }), k1)
                };
                let sum: f64 = (0..400).map(|i| gauss(then, -10.0 + 0.05 * i as f64, -9.95 + 0.05 * i as f64)).sum();
                near(a, (-0.02_f64).exp() * sum, 1e-4);
            }
        }
        // At once, and at the very end.
        let o = terms(Call, 100.0, 104.0, 1.0, 0.05, 0.02, 0.3);
        near(compound(&o, Call, 5.0, 0.0), bsm(&o) - 5.0, 1e-12);
        near(compound(&o, Call, 5.0, 1.0), bsm(&Terms { k: 109.0, ..o }), 1e-6);
    }

    #[test]
    fn variance_swaps() {
        // One volatility at every strike is the answer, whatever the drift.
        for (v, t) in [(0.2, 0.25), (0.8, 2.0), (0.05, 0.01)] {
            near(fair_variance(103.0, t, &[Quote { strike: 100.0, volatility: v }]), v * v, 1e-9);
        }
        // A smile that rises either way is worth more than its middle.
        let smile = [(80.0, 0.26), (100.0, 0.2), (120.0, 0.22)].map(|(strike, volatility)| Quote { strike, volatility });
        let fair = fair_variance(100.0, 0.5, &smile);
        assert!(fair > 0.04 && fair < 0.26 * 0.26, "{fair}");
        assert!(fair_variance(100.0, 0.0, &smile).is_nan() && fair_variance(100.0, 1.0, &[]).is_nan());
        assert_eq!(fair_variance(100.0, 1.0, &[Quote { strike: 100.0, volatility: 0.0 }]), 0.0);
    }
}
