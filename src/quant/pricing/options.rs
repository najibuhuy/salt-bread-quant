//! Plain calls and puts: closed forms, trees, jumps, Heston and simulation.

use super::super::math::{mean, pdf, root, stdev, Rng};
use super::form::{choice, figure, figures, form, int, money, needed, num, rate, table, tip, when};
use super::tools::{floor0, gauss, norm, C};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Call,
    Put,
}

impl Side {
    pub fn sign(self) -> f64 {
        if self == Side::Call {
            1.0
        } else {
            -1.0
        }
    }
    pub fn payoff(self, s: f64, k: f64) -> f64 {
        floor0(self.sign() * (s - k))
    }
}

/// An option: spot, strike, years, rate, dividend yield, volatility. The rates
/// are compounded continuously.
#[derive(Debug, Clone, Copy)]
pub struct Terms {
    pub side: Side,
    pub s: f64,
    pub k: f64,
    pub t: f64,
    pub r: f64,
    pub q: f64,
    pub v: f64,
}

/// What a price does when its inputs move, each by one whole unit: a volatility
/// from 0.2 to 1.2, a year. Theta, charm, veta and colour are changes as time
/// passes. NaN where there is none.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Greeks {
    pub delta: f64,
    pub gamma: f64,
    pub vega: f64,
    pub theta: f64,
    pub rho: f64,
    /// To the dividend yield.
    pub phi: f64,
    /// Delta to volatility.
    pub vanna: f64,
    /// Vega to volatility.
    pub volga: f64,
    /// Delta to time.
    pub charm: f64,
    /// Vega to time.
    pub veta: f64,
    /// Gamma to spot.
    pub speed: f64,
    /// Gamma to volatility.
    pub zomma: f64,
    /// Gamma to time.
    pub colour: f64,
    /// Volga to volatility.
    pub ultima: f64,
}

impl Greeks {
    pub fn all(x: f64) -> Greeks {
        Greeks::from_fn(|_| x)
    }
    fn from_fn(f: impl Fn(usize) -> f64) -> Greeks {
        Greeks {
            delta: f(0), gamma: f(1), vega: f(2), theta: f(3), rho: f(4), phi: f(5), vanna: f(6),
            volga: f(7), charm: f(8), veta: f(9), speed: f(10), zomma: f(11), colour: f(12), ultima: f(13),
        }
    }
    pub fn list(&self) -> [f64; 14] {
        [
            self.delta, self.gamma, self.vega, self.theta, self.rho, self.phi, self.vanna,
            self.volga, self.charm, self.veta, self.speed, self.zomma, self.colour, self.ultima,
        ]
    }
    /// These and `k` times the others.
    pub fn plus(&self, o: &Greeks, k: f64) -> Greeks {
        let (a, b) = (self.list(), o.list());
        Greeks::from_fn(|i| a[i] + k * b[i])
    }
    /// The three most read, in the units traders quote them in.
    pub fn quoted(&self) -> Value {
        json!({"theta_per_day": self.theta / 365.0, "vega_per_point": self.vega / 100.0, "rho_per_point": self.rho / 100.0})
    }
}

// ---- closed forms ----------------------------------------------------------

/// Black's formula on present values: of the forward, of the strike, and the
/// standard deviation over the option's whole life.
pub fn black(side: Side, f: f64, k: f64, sd: f64) -> f64 {
    if f.is_nan() || k.is_nan() || sd.is_nan() {
        return f64::NAN;
    }
    if sd <= 0.0 || f <= 0.0 || k <= 0.0 {
        return side.payoff(f, k);
    }
    let z = side.sign();
    let d = (f / k).ln() / sd + 0.5 * sd;
    floor0(z * (f * norm(z * d) - k * norm(z * (d - sd))))
}

/// Black and Scholes (1973) with Merton's dividend yield (1973). With q = r it
/// is Black's price of an option on a future (1976), `s` being the future.
pub fn bsm(o: &Terms) -> f64 {
    black(o.side, o.s * (-o.q * o.t).exp(), o.k * (-o.r * o.t).exp(), o.v * o.t.sqrt())
}

/// The Greeks of `bsm`; formulas as listed by Haug (2007), chapter 2.
pub fn bsm_greeks(o: &Terms) -> Greeks {
    let Terms { s, k, t, r, q, v, .. } = *o;
    let z = o.side.sign();
    let (df, dq, sd) = ((-r * t).exp(), (-q * t).exp(), v * t.sqrt());
    if sd <= 0.0 {
        // Nothing is left to chance: the option is its forward, or nothing.
        let ahead = z * (s * dq - k * df);
        if ahead == 0.0 {
            return Greeks::all(f64::NAN);
        }
        let on = f64::from(ahead > 0.0) * z;
        return Greeks {
            delta: on * dq,
            theta: on * (q * s * dq - r * k * df),
            rho: on * k * t * df,
            phi: -on * s * t * dq,
            charm: on * q * dq,
            ..Greeks::all(0.0)
        };
    }
    let d1 = ((s / k).ln() + (r - q) * t) / sd + 0.5 * sd;
    let d2 = d1 - sd;
    let n = pdf(d1);
    let gamma = dq * n / (s * sd);
    let vega = s * dq * n * t.sqrt();
    let drift = 2.0 * (r - q) * t - d2 * sd;
    Greeks {
        delta: z * dq * norm(z * d1),
        gamma,
        vega,
        theta: -vega * v / (2.0 * t) - z * r * k * df * norm(z * d2) + z * q * s * dq * norm(z * d1),
        rho: z * k * t * df * norm(z * d2),
        phi: -z * s * t * dq * norm(z * d1),
        vanna: -dq * n * d2 / v,
        volga: vega * d1 * d2 / v,
        charm: z * q * dq * norm(z * d1) - dq * n * drift / (2.0 * t * sd),
        veta: vega * (q + (r - q) * d1 / sd - (1.0 + d1 * d2) / (2.0 * t)),
        speed: -gamma / s * (d1 / sd + 1.0),
        zomma: gamma * (d1 * d2 - 1.0) / v,
        colour: gamma / (2.0 * t) * (2.0 * q * t + 1.0 + drift * d1 / sd),
        ultima: -vega / (v * v) * (d1 * d2 * (1.0 - d1 * d2) + d1 * d1 + d2 * d2),
    }
}

/// Bachelier (1900): a forward `s` that moves by `v` a year in its own units, so
/// that it and the strike may be negative.
pub fn bachelier(o: &Terms) -> f64 {
    let sd = o.v * o.t.sqrt();
    let df = (-o.r * o.t).exp();
    if sd.is_nan() || o.s.is_nan() || o.k.is_nan() {
        return f64::NAN;
    }
    if sd <= 0.0 {
        return df * o.side.payoff(o.s, o.k);
    }
    let d = o.side.sign() * (o.s - o.k) / sd;
    df * floor0(sd * (d * norm(d) + pdf(d)))
}

pub fn bachelier_greeks(o: &Terms) -> Greeks {
    let Terms { t, r, v, .. } = *o;
    let (z, df, sd) = (o.side.sign(), (-r * t).exp(), v * t.sqrt());
    if sd <= 0.0 {
        let on = f64::from(z * (o.s - o.k) > 0.0) * z;
        return Greeks { delta: on * df, theta: r * bachelier(o), rho: -t * bachelier(o), phi: f64::NAN, ..Greeks::all(0.0) };
    }
    let d = (o.s - o.k) / sd;
    let n = df * pdf(d);
    let (gamma, vega, price) = (n / sd, n * t.sqrt(), bachelier(o));
    Greeks {
        delta: z * df * norm(z * d),
        gamma,
        vega,
        theta: r * price - n * v / (2.0 * t.sqrt()),
        rho: -t * price,
        phi: f64::NAN,
        vanna: -n * d / v,
        volga: vega * d * d / v,
        charm: r * z * df * norm(z * d) + n * d / (2.0 * t),
        veta: vega * (r - (1.0 + d * d) / (2.0 * t)),
        speed: -gamma * d / sd,
        zomma: gamma * (d * d - 1.0) / v,
        colour: gamma * (r + (1.0 - d * d) / (2.0 * t)),
        ultima: vega * d * d * (d * d - 3.0) / (v * v),
    }
}

/// Greeks by central differences, for prices without closed ones. The steps
/// weigh the curve's bend against the price's last digits.
pub fn bumped(price: impl Fn(&Terms) -> f64, o: &Terms) -> Greeks {
    if o.t <= 0.0 || o.v <= 0.0 || o.s <= 0.0 {
        return Greeks::all(f64::NAN);
    }
    let (h, hv, ht, hr) = (o.s * 2e-3, (o.v * 0.1).min(2e-3), (o.t * 0.1).min(1e-3), 1e-4);
    let at = |s: f64, v: f64, t: f64| price(&Terms { s: o.s + s, v: o.v + v, t: o.t + t, ..*o });
    let mid = at(0.0, 0.0, 0.0);
    let delta = |v: f64, t: f64| (at(h, v, t) - at(-h, v, t)) / (2.0 * h);
    let vega = |t: f64| (at(0.0, hv, t) - at(0.0, -hv, t)) / (2.0 * hv);
    // Third differences need wider steps.
    let w = o.s * 3e-3;
    let gamma = |s: f64, v: f64, t: f64| (at(s + w, v, t) - 2.0 * at(s, v, t) + at(s - w, v, t)) / (w * w);
    let wv = (o.v * 0.1).min(3e-3);
    let volga = |v: f64| (at(0.0, v + wv, 0.0) - 2.0 * at(0.0, v, 0.0) + at(0.0, v - wv, 0.0)) / (wv * wv);
    let rate = |dr: f64, dq: f64| price(&Terms { r: o.r + dr, q: o.q + dq, ..*o });
    Greeks {
        delta: delta(0.0, 0.0),
        gamma: (at(h, 0.0, 0.0) - 2.0 * mid + at(-h, 0.0, 0.0)) / (h * h),
        vega: vega(0.0),
        theta: -(at(0.0, 0.0, ht) - at(0.0, 0.0, -ht)) / (2.0 * ht),
        rho: (rate(hr, 0.0) - rate(-hr, 0.0)) / (2.0 * hr),
        phi: (rate(0.0, hr) - rate(0.0, -hr)) / (2.0 * hr),
        vanna: (delta(hv, 0.0) - delta(-hv, 0.0)) / (2.0 * hv),
        volga: volga(0.0),
        charm: -(delta(0.0, ht) - delta(0.0, -ht)) / (2.0 * ht),
        veta: -(vega(ht) - vega(-ht)) / (2.0 * ht),
        speed: (gamma(w, 0.0, 0.0) - gamma(-w, 0.0, 0.0)) / (2.0 * w),
        zomma: (gamma(0.0, wv, 0.0) - gamma(0.0, -wv, 0.0)) / (2.0 * wv),
        colour: -(gamma(0.0, 0.0, ht) - gamma(0.0, 0.0, -ht)) / (2.0 * ht),
        ultima: (volga(wv) - volga(-wv)) / (2.0 * wv),
    }
}

// ---- implied volatility ----------------------------------------------------

/// The standard deviation at which `price`, which must rise with it, gives
/// `target`: Newton on the logarithms, which are close to straight where prices
/// are tiny, halving whenever a step leaves the bracket.
fn solve_sd(price: impl Fn(f64) -> (f64, f64), target: f64, start: f64, most: f64) -> Option<f64> {
    let (mut lo, mut hi) = (0.0, most);
    let mut x = start.clamp(most * 1e-12, most * 0.5);
    for _ in 0..200 {
        let (p, slope) = price(x);
        let off = (p / target).ln();
        if off == 0.0 {
            return Some(x);
        }
        if off > 0.0 {
            hi = x;
        } else {
            lo = x;
        }
        let step = x - off * p / slope;
        if (step - x).abs() <= 1e-15 * x {
            return (step < most * 0.999).then_some(step);
        }
        x = if step > lo && step < hi {
            step
        } else if lo > 0.0 {
            (lo * hi).sqrt()
        } else {
            hi * 0.1
        };
    }
    (hi - lo < 1e-9 * hi).then_some(x)
}

const BELOW: &str = "the price is at or below what the option is worth without any volatility, so none explains it";
const ABOVE: &str = "the price is above the most such an option can be worth, so no volatility explains it";

/// The standard deviation behind a Black price, all in present values.
pub fn implied_sd(side: Side, f: f64, k: f64, price: f64) -> Result<f64, String> {
    if !(f > 0.0 && k > 0.0) {
        return Err("the spot and the strike must be above 0".into());
    }
    // What a call and a put cost over their floor is the same (parity), and the
    // one out of the money has it as its whole price, with all its digits.
    let floor = side.payoff(f, k);
    let over = price - floor;
    if !(over > if floor > 0.0 { 1e-15 * f.max(k) } else { 0.0 }) {
        return Err(BELOW.into());
    }
    if over >= f.min(k) * (1.0 - 1e-15) {
        return Err(ABOVE.into());
    }
    let out = if f < k { Side::Call } else { Side::Put };
    let x = (f / k).ln();
    let of = |sd: f64| (black(out, f, k, sd), f * pdf(x / sd + 0.5 * sd));
    // The price's inflection point (Manaster and Koehler, 1982); at the money
    // it is at 0 and the straight line of Brenner and Subrahmanyam (1988) serves.
    let start = (2.0 * x.abs()).sqrt().max(over / f * (2.0 * PI).sqrt());
    solve_sd(of, over, start, 100.0).ok_or_else(|| ABOVE.into())
}

pub fn implied_bsm(o: &Terms, price: f64) -> Result<f64, String> {
    if !(o.t > 0.0) {
        return Err("an option that expires now has no implied volatility".into());
    }
    implied_sd(o.side, o.s * (-o.q * o.t).exp(), o.k * (-o.r * o.t).exp(), price).map(|sd| sd / o.t.sqrt())
}

pub fn implied_bachelier(o: &Terms, price: f64) -> Result<f64, String> {
    if !(o.t > 0.0) {
        return Err("an option that expires now has no implied volatility".into());
    }
    let price = price * (o.r * o.t).exp();
    let over = price - o.side.payoff(o.s, o.k);
    let size = 1.0 + o.s.abs() + o.k.abs();
    if !(over > 1e-15 * size) {
        return Err(BELOW.into());
    }
    let away = (o.s - o.k).abs();
    let of = |sd: f64| {
        let d = away / sd;
        (sd * (pdf(d) - d * norm(-d)), pdf(d))
    };
    let start = (over * (2.0 * PI).sqrt()).max(0.5 * away);
    // At the money the price is the deviation over √2π, and never less.
    let most = 1e3 * (over * (2.0 * PI).sqrt() + away);
    solve_sd(of, over, start, most).map(|sd| sd / o.t.sqrt()).ok_or_else(|| BELOW.into())
}

// ---- American options ------------------------------------------------------

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Dividend {
    pub years: f64,
    pub amount: f64,
}

/// Today's value of what is paid after `from` and up to `to`, seen from `from`.
fn dividends_pv(all: &[Dividend], r: f64, from: f64, to: f64) -> f64 {
    all.iter().filter(|d| d.years > from && d.years <= to).map(|d| d.amount * (-r * (d.years - from)).exp()).sum()
}

#[derive(Debug, Clone, Copy)]
pub struct Tree {
    pub price: f64,
    pub delta: f64,
    pub gamma: f64,
    pub theta: f64,
}

/// Cox, Ross and Rubinstein's tree (1979). Dividends in cash follow Hull: the
/// tree grows the spot less their present value, and each node adds back what
/// is still to come.
pub fn crr(o: &Terms, american: bool, steps: usize, dividends: &[Dividend]) -> Tree {
    let Terms { side, k, t, r, q, v, .. } = *o;
    let n = steps.max(3);
    let dt = t / n as f64;
    let s = o.s - dividends_pv(dividends, r, 0.0, t);
    let left: Vec<f64> = (0..=n).map(|i| dividends_pv(dividends, r, i as f64 * dt, t)).collect();
    let up = (v * dt.sqrt()).exp();
    let p = (((r - q) * dt).exp() - 1.0 / up) / (up - 1.0 / up);
    if !(p > 0.0 && p < 1.0) || t <= 0.0 {
        // So little volatility that the drift outruns the tree: one path is left.
        let on = |i: usize| (-r * i as f64 * dt).exp() * side.payoff(s * ((r - q) * i as f64 * dt).exp() + left[i], k);
        let price = if american { (0..=n).map(on).fold(0.0, f64::max) } else { on(n) };
        return Tree { price, delta: f64::NAN, gamma: f64::NAN, theta: f64::NAN };
    }
    // Every node's spot is s·up^(m − n) for some m up to 2n.
    let spots: Vec<f64> = (0..=2 * n).map(|m| s * (v * dt.sqrt() * (m as f64 - n as f64)).exp()).collect();
    let spot = |i: usize, j: usize| spots[n + 2 * j - i];
    let (a, b) = (p * (-r * dt).exp(), (1.0 - p) * (-r * dt).exp());
    let mut x: Vec<f64> = (0..=n).map(|j| side.payoff(spot(n, j), k)).collect();
    let mut kept = [[0.0; 3]; 3];
    for i in (0..n).rev() {
        for j in 0..=i {
            let hold = a * x[j + 1] + b * x[j];
            x[j] = if american { hold.max(side.payoff(spot(i, j) + left[i], k)) } else { hold };
        }
        if i < 3 {
            kept[i][..=i].copy_from_slice(&x[..=i]);
        }
    }
    let [[price, ..], [d, u, _], [dd, ud, uu]] = kept;
    let slope = |hi: f64, lo: f64, j: usize| (hi - lo) / (spot(2, j + 1) - spot(2, j));
    Tree {
        price,
        delta: (u - d) / (spot(1, 1) - spot(1, 0)),
        gamma: (slope(uu, ud, 1) - slope(ud, dd, 0)) / (0.5 * (spot(2, 2) - spot(2, 0))),
        theta: (ud - price) / (2.0 * dt),
    }
}

/// Barone-Adesi and Whaley's quadratic approximation (1987) of an American
/// option, for a rate of 0 or more. Also the spot at which to exercise.
pub fn baw(o: &Terms) -> (f64, Option<f64>) {
    let Terms { side, s, k, t, r, q, v } = *o;
    let z = side.sign();
    let plain = bsm(o);
    let now = side.payoff(s, k);
    if t <= 0.0 {
        return (now, None);
    }
    // Exercise gains the dividends and loses the interest on the strike.
    if side == Side::Call && q <= 0.0 || side == Side::Put && r <= 0.0 {
        return (plain, None);
    }
    if v <= 0.0 {
        return (crr(o, true, 500, &[]).price, None);
    }
    // 2r/σ² over 1 − e^(−rT), which is 2/σ²T when r is 0.
    let m_k = 2.0 / (v * v) * if r == 0.0 { 1.0 / t } else { r / -(-r * t).exp_m1() };
    let n1 = 2.0 * (r - q) / (v * v) - 1.0;
    let e = 0.5 * (-n1 + z * (n1 * n1 + 4.0 * m_k).sqrt());
    // The share of the spot's move that the European option doesn't follow.
    let slack = |x: f64| {
        let d = ((x / k).ln() + (r - q + 0.5 * v * v) * t) / (v * t.sqrt());
        1.0 - (-q * t).exp() * norm(z * d)
    };
    let gap = |x: f64| z * (x - k) - bsm(&Terms { s: x, ..*o }) - z * slack(x) * x / e;
    let far = if side == Side::Call { (1..=40).map(|i| k * 2.0_f64.powi(i)).find(|x| gap(*x) > 0.0) } else { Some(k * 1e-9) };
    let Some(edge) = far.and_then(|far| root(gap, k, far)) else {
        return (plain, None);
    };
    if z * (s - edge) >= 0.0 {
        return (now, Some(edge));
    }
    (plain + z * edge / e * slack(edge) * (s / edge).powf(e), Some(edge))
}

// ---- jumps, moving volatility, simulation ----------------------------------

/// Merton's jumps (1976): `rate` of them a year, a move of `size` each on
/// average, their logarithms spread by `spread`. A sum over how many occur.
pub fn merton(o: &Terms, rate: f64, size: f64, spread: f64) -> f64 {
    let many = rate * (1.0 + size) * o.t;
    if many == 0.0 {
        return bsm(o);
    }
    if o.t <= 0.0 {
        return o.side.payoff(o.s, o.k);
    }
    let wide = 12.0 * many.sqrt() + 40.0;
    let first = (many - wide).max(0.0).floor() as usize;
    let last = (many + wide).ceil() as usize;
    // ln n! up to the first count, then on by one factor each.
    let mut fact = super::super::math::ln_gamma(first as f64 + 1.0);
    let mut sum = 0.0;
    for n in first..=last {
        if n > first {
            fact += (n as f64).ln();
        }
        let n = n as f64;
        let weight = (n * many.ln() - many - fact).exp();
        let r = o.r - rate * size + n * size.ln_1p() / o.t;
        let v = (o.v * o.v + n * spread * spread / o.t).sqrt();
        sum += weight * bsm(&Terms { r, v, ..*o });
    }
    sum
}

/// Heston's model (1993): `long` is the variance it returns to at speed `back`,
/// `wild` the volatility of the variance, `rho` its correlation with the spot.
#[derive(Debug, Clone, Copy)]
pub struct Heston {
    pub back: f64,
    pub long: f64,
    pub wild: f64,
    pub rho: f64,
}

/// The logarithm of the characteristic function of ln(S_T/F) at `z`, in the form of Albrecher
/// and others (2007), whose logarithm doesn't jump, with the 1/ξ² cancelled by
/// hand so that a small ξ does no harm.
fn heston_ln_cf(h: &Heston, v0: f64, t: f64, z: C) -> C {
    let x2 = h.wild * h.wild;
    let iz = C(-z.1, z.0);
    let beta = C(h.back, 0.0) - iz.by(h.rho * h.wild);
    let c = z * z + iz;
    let d = (beta * beta + c.by(x2)).sqrt();
    let part = c / (beta + d);
    // (β − d)/(β + d) over ξ².
    let g = -(part / (beta + d));
    let gone = C(1.0, 0.0) - (-d.by(t)).exp();
    let one_g = C(1.0, 0.0) - g.by(x2);
    let w = g * gone / one_g;
    let small = w.by(x2);
    let log = if small.size() < 1e-9 { w } else { small.ln_1p().by(1.0 / x2) };
    let dd = -(part * gone) / (one_g + g.by(x2) * gone);
    dd.by(v0) - (part.by(t) + log.by(2.0)).by(h.back * h.long)
}

/// Heston's price by Lewis's single integral (2001), which needs the
/// characteristic function on one line only. `o.v` is today's volatility.
pub fn heston(o: &Terms, h: &Heston) -> f64 {
    lewis(o, h, 1.0)
}

/// `fine` cuts the integral finer and takes it further; the tests use it to
/// see that 1 is enough.
fn lewis(o: &Terms, h: &Heston, fine: f64) -> f64 {
    let v0 = o.v * o.v;
    let (f, k) = (o.s * (-o.q * o.t).exp(), o.k * (-o.r * o.t).exp());
    if o.t <= 0.0 {
        return o.side.payoff(o.s, o.k);
    }
    // The variance to come, on average.
    let kt = h.back * o.t;
    let part = if kt < 1e-8 { 1.0 } else { -(-kt).exp_m1() / kt };
    let total = (h.long + (v0 - h.long) * part) * o.t;
    if h.wild == 0.0 || total <= 0.0 {
        return black(o.side, f, k, total.max(0.0).sqrt());
    }
    let x = (f / k).ln();
    let ln_cf = |u: f64| heston_ln_cf(h, v0, o.t, C(u, -0.5));
    let at = |u: f64| (ln_cf(u) + C(0.0, u * x)).exp().by(1.0 / (u * u + 0.25));
    // How fast the logarithm of that changes: the imaginary part is its waves.
    let slope = |u: f64| {
        let e = 1e-4 * u;
        (ln_cf(u + e) - ln_cf(u - e)).by(0.5 / e) + C(-2.0 * u / (u * u + 0.25), x)
    };
    // Panels double, each cut so that twenty points see some 20 radians of
    // waves. A slow tail isn't chased: ∫G from a on is −G/L − GL'/L³ − ..., L
    // being the slope of ln G, so it ends once the second term is nothing.
    let (mut sum, mut from, mut wide, mut used) = (0.0, 0.0, 0.5, 0.0);
    let mut was = slope(wide);
    loop {
        let to = from + wide;
        let now = slope(to);
        let cuts = (1.0 + (wide * was.1.abs().max(now.1.abs()) * fine / 20.0).floor() + f64::from(wide > 1.0)).min(1_000.0 * fine * fine);
        let step = wide / cuts;
        (0..cuts as usize).for_each(|i| sum += gauss(|u| at(u).0, from + i as f64 * step, from + (i + 1) as f64 * step));
        used += cuts;
        let (end, bend) = (at(to), (now - was).by(1.0 / wide));
        let (rest, next) = (end / now, end * bend / (now * now * now));
        let settled = from > 0.0 && next.size() < 1e-14 / fine.powi(4);
        if settled || end.size() * to < 1e-16 || used >= 1_000.0 * fine * fine {
            sum -= if rest.size() < 1.0 { rest.0 } else { 0.0 };
            break;
        }
        (was, from, wide) = (now, to, to);
    }
    let call = f - (f * k).sqrt() / PI * sum;
    let price = if o.side == Side::Call { call } else { call - f + k };
    price.clamp(o.side.payoff(f, k), if o.side == Side::Call { f } else { k })
}

/// The spot at expiry simulated `paths` times, in pairs that mirror each other,
/// and the price with its standard error, taken over the pairs.
pub fn monte_carlo(o: &Terms, paths: usize, seed: u64) -> (f64, f64) {
    let mut rng = Rng::new(seed);
    let (drift, sd) = ((o.r - o.q - 0.5 * o.v * o.v) * o.t, o.v * o.t.sqrt());
    let end = |z: f64| o.side.payoff(o.s * (drift + sd * z).exp(), o.k);
    let df = (-o.r * o.t).exp();
    let pairs: Vec<f64> = (0..(paths / 2).max(2))
        .map(|_| {
            let z = rng.normal();
            0.5 * df * (end(z) + end(-z))
        })
        .collect();
    (mean(&pairs), stdev(&pairs) / (pairs.len() as f64).sqrt())
}

// ---- requests --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    Bsm,
    Black76,
    Bachelier,
    AmericanTree,
    AmericanBaw,
    MertonJump,
    Heston,
    MonteCarlo,
}

#[derive(Debug, Deserialize)]
struct OptionIn {
    model: Model,
    side: Side,
    spot: f64,
    strike: f64,
    years: f64,
    rate: f64,
    dividend_yield: f64,
    volatility: f64,
    normal_volatility: f64,
    dividends: Vec<Dividend>,
    steps: usize,
    paths: usize,
    seed: u64,
    jumps_per_year: f64,
    jump_size: f64,
    jump_spread: f64,
    long_run_volatility: f64,
    mean_reversion: f64,
    vol_of_vol: f64,
    correlation: f64,
}

/// The terms with cash dividends taken off the spot and, on a future, no carry.
fn terms(o: &Terms, model: Model, dividends: &[Dividend]) -> Result<Terms, String> {
    let paid = !dividends.is_empty();
    match model {
        Model::Bachelier | Model::Black76 if paid => {
            return Err("a forward price already allows for the dividends: leave them out".into())
        }
        Model::AmericanBaw if paid => return Err("this approximation can't take dividends in cash: use the tree".into()),
        Model::AmericanBaw if o.r < 0.0 => return Err("this approximation needs a rate of 0 or more: use the tree".into()),
        _ => {}
    }
    if model != Model::Bachelier && !(o.s > 0.0 && o.k > 0.0) {
        return Err("the spot and the strike must be above 0 in this model".into());
    }
    let s = if model == Model::AmericanTree { o.s } else { o.s - dividends_pv(dividends, o.r, 0.0, o.t) };
    if model != Model::Bachelier && o.s - dividends_pv(dividends, o.r, 0.0, o.t) <= 0.0 {
        return Err("the dividends are worth more than the spot".into());
    }
    let q = if matches!(model, Model::Black76 | Model::Bachelier) { o.r } else { o.q };
    Ok(Terms { s, q, ..*o })
}

fn tree_greeks(o: &Terms, steps: usize, dividends: &[Dividend]) -> (f64, Greeks) {
    let price = |o: &Terms| crr(o, true, steps, dividends).price;
    let base = crr(o, true, steps, dividends);
    let (hv, hr) = ((o.v * 0.1).min(5e-3), 1e-3);
    let slope = |a: Terms, b: Terms, h: f64| (price(&a) - price(&b)) / (2.0 * h);
    let greeks = Greeks {
        delta: base.delta,
        gamma: base.gamma,
        theta: base.theta,
        vega: slope(Terms { v: o.v + hv, ..*o }, Terms { v: o.v - hv, ..*o }, hv),
        rho: slope(Terms { r: o.r + hr, ..*o }, Terms { r: o.r - hr, ..*o }, hr),
        phi: slope(Terms { q: o.q + hr, ..*o }, Terms { q: o.q - hr, ..*o }, hr),
        ..Greeks::all(f64::NAN)
    };
    (base.price, greeks)
}

pub fn option(input: Value) -> Result<Value, String> {
    let i: OptionIn = super::read(input)?;
    let v = if i.model == Model::Bachelier { i.normal_volatility } else { i.volatility };
    let raw = Terms { side: i.side, s: i.spot, k: i.strike, t: i.years, r: i.rate, q: i.dividend_yield, v };
    let o = terms(&raw, i.model, &i.dividends)?;
    let mut extra = json!({});
    let (price, greeks) = match i.model {
        Model::Bsm => (bsm(&o), bsm_greeks(&o)),
        Model::Black76 => {
            // The forward carries nothing: a rate only discounts.
            let g = bsm_greeks(&o);
            (bsm(&o), Greeks { rho: g.rho + g.phi, phi: f64::NAN, ..g })
        }
        Model::Bachelier => (bachelier(&o), bachelier_greeks(&o)),
        Model::AmericanTree => tree_greeks(&o, i.steps, &i.dividends),
        Model::AmericanBaw => {
            let (price, edge) = baw(&o);
            extra["exercise_at_spot"] = json!(edge);
            (price, bumped(|x| baw(x).0, &o))
        }
        Model::MertonJump => {
            if i.jumps_per_year * (1.0 + i.jump_size) * i.years > 1_000.0 {
                return Err("that is more than 1,000 jumps in the option's life: lower jumps_per_year".into());
            }
            let f = |x: &Terms| merton(x, i.jumps_per_year, i.jump_size, i.jump_spread);
            (f(&o), bumped(f, &o))
        }
        Model::Heston => {
            let h = Heston {
                back: i.mean_reversion,
                long: i.long_run_volatility.powi(2),
                wild: i.vol_of_vol,
                rho: i.correlation,
            };
            let f = |x: &Terms| heston(x, &h);
            let price = f(&o);
            extra["black_scholes_volatility"] = json!(implied_bsm(&o, price).ok());
            extra["variance_never_reaches_zero"] = json!(2.0 * h.back * h.long >= h.wild * h.wild);
            (price, bumped(f, &o))
        }
        Model::MonteCarlo => {
            let (price, error) = monte_carlo(&o, i.paths, i.seed);
            extra["standard_error"] = json!(error);
            extra["range_95"] = json!({"low": price - 1.959964 * error, "high": price + 1.959964 * error});
            extra["closed_form"] = json!(bsm(&o));
            (price, Greeks::all(f64::NAN))
        }
    };
    if !price.is_finite() {
        return Err("these inputs are too extreme to price".into());
    }
    if matches!(i.model, Model::AmericanTree | Model::AmericanBaw) {
        let european = Terms { s: raw.s - dividends_pv(&i.dividends, o.r, 0.0, o.t), ..o };
        extra["european_price"] = json!(bsm(&european));
        extra["early_exercise_premium"] = json!(price - bsm(&european));
    }
    if matches!(i.model, Model::Bsm | Model::Black76) && o.t > 0.0 && o.v > 0.0 {
        let sd = o.v * o.t.sqrt();
        let d1 = ((o.s / o.k).ln() + (o.r - o.q) * o.t) / sd + 0.5 * sd;
        extra["d1"] = json!(d1);
        extra["d2"] = json!(d1 - sd);
        extra["chance_in_the_money"] = json!(norm(i.side.sign() * (d1 - sd)));
    }
    let exercise = i.side.payoff(raw.s, raw.k);
    let mut out = json!({
        "model": i.model,
        "price": price,
        "intrinsic_value": exercise,
        "time_value": price - exercise,
        "greeks": greeks,
        "greeks_as_quoted": greeks.quoted(),
    });
    super::join(&mut out, extra);
    Ok(out)
}

#[derive(Debug, Deserialize)]
struct ImpliedIn {
    model: Model,
    side: Side,
    price: f64,
    spot: f64,
    strike: f64,
    years: f64,
    rate: f64,
    dividend_yield: f64,
    dividends: Vec<Dividend>,
    steps: usize,
}

/// The volatility at which an American model gives `target`. There is none for
/// a price that is just the exercise value: every low volatility gives that.
fn implied_american(price: impl Fn(f64) -> f64, now: f64, target: f64) -> Result<f64, String> {
    if target <= now * (1.0 + 1e-12) {
        return Err("the price is no more than exercising now would bring, so no volatility explains it".into());
    }
    let low = 1e-4;
    if price(low) >= target {
        return Err(BELOW.into());
    }
    let high = [0.5, 1.0, 2.0, 5.0, 10.0].into_iter().find(|v| price(*v) > target).ok_or(ABOVE)?;
    // Halving: trees have small steps in them that faster methods trip over.
    let (mut lo, mut hi) = (low, high);
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if price(mid) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(0.5 * (lo + hi))
}

pub fn implied_vol(input: Value) -> Result<Value, String> {
    let i: ImpliedIn = super::read(input)?;
    let raw = Terms { side: i.side, s: i.spot, k: i.strike, t: i.years, r: i.rate, q: i.dividend_yield, v: 0.0 };
    if i.years <= 0.0 {
        return Err("an option that expires now has no implied volatility".into());
    }
    let o = terms(&raw, i.model, &i.dividends)?;
    let v = match i.model {
        Model::Bsm | Model::Black76 => implied_bsm(&o, i.price)?,
        Model::Bachelier => implied_bachelier(&o, i.price)?,
        Model::AmericanTree => {
            let f = |v| crr(&Terms { v, ..o }, true, i.steps, &i.dividends).price;
            implied_american(f, i.side.payoff(o.s, o.k), i.price)?
        }
        Model::AmericanBaw => implied_american(|v| baw(&Terms { v, ..o }).0, i.side.payoff(o.s, o.k), i.price)?,
        _ => return Err("this model has no single volatility to imply".into()),
    };
    let o = Terms { v, ..o };
    let (back, vega) = match i.model {
        Model::Bachelier => (bachelier(&o), bachelier_greeks(&o).vega),
        Model::AmericanTree => (crr(&o, true, i.steps, &i.dividends).price, f64::NAN),
        Model::AmericanBaw => (baw(&o).0, bumped(|x| baw(x).0, &o).vega),
        _ => (bsm(&o), bsm_greeks(&o).vega),
    };
    // Bachelier's is in units of the price, not a share of it.
    let key = if i.model == Model::Bachelier { "implied_normal_volatility" } else { "implied_volatility" };
    Ok(json!({"model": i.model, key: v, "price_at_that_volatility": back, "vega": vega}))
}

pub const SIDES: &[(&str, &str)] = &[("call", "Call (the right to buy)"), ("put", "Put (the right to sell)")];

/// The Greeks in the object at `from`, with what each says.
pub fn greek_outputs(from: &str) -> Vec<Value> {
    [
        ("_as_quoted.theta_per_day", "Theta a day", "What it gains or loses as one day passes and nothing else changes."),
        ("_as_quoted.vega_per_point", "Vega a point", "What it gains when volatility rises by one percentage point."),
        ("_as_quoted.rho_per_point", "Rho a point", "What it gains when the interest rate rises by one percentage point."),
        (".delta", "Delta", "What it gains when the price rises by 1."),
        (".gamma", "Gamma", "How much delta changes when the price rises by 1."),
        (".vega", "Vega", "What it gains per 1.00 (100 points) of volatility."),
        (".theta", "Theta", "What it gains or loses over a year at today's pace."),
        (".rho", "Rho", "What it gains per 1.00 (100 points) of interest rate."),
        (".phi", "Phi", "What it gains per 1.00 (100 points) of dividend yield."),
        (".vanna", "Vanna", "How delta changes per 1.00 of volatility."),
        (".volga", "Volga", "How vega changes per 1.00 of volatility."),
        (".charm", "Charm", "How delta changes over a year at today's pace."),
        (".veta", "Veta", "How vega changes over a year at today's pace."),
        (".speed", "Speed", "How gamma changes when the price rises by 1."),
        (".zomma", "Zomma", "How gamma changes per 1.00 of volatility."),
        (".colour", "Colour", "How gamma changes over a year at today's pace."),
        (".ultima", "Ultima", "How volga changes per 1.00 of volatility."),
    ]
    .iter()
    .map(|(key, label, about)| tip(figure(&format!("{from}{key}"), label, "number"), about))
    .collect()
}

pub fn forms() -> Vec<Value> {
    let market = |models: &[&str]| {
        let about = "For Black-76 and Bachelier: the forward or futures price.";
        vec![
            choice("side", "Call or put", "call", SIDES),
            tip(money("spot", "Price now", 100.0, -1e9, 1e9), about),
            money("strike", "Strike price", 100.0, -1e9, 1e9),
            num("years", "Years to expiry", 0.5, 0.0, 100.0),
            tip(rate("rate", "Interest rate", 0.05, -0.5, 1.0), "A year, compounded continuously."),
            when(tip(rate("dividend_yield", "Dividend yield", 0.0, -0.5, 1.0), "A year, compounded continuously."), "model", models),
        ]
    };
    let dividends = |models: &[&str]| {
        let columns = vec![
            needed(num("years", "Years until paid", Value::Null, 0.0, 100.0)),
            needed(money("amount", "Amount", Value::Null, 0.0, 1e9)),
        ];
        when(table("dividends", "Dividends in cash", json!([]), 100, columns), "model", models)
    };
    let mut option = vec![choice("model", "Model", "bsm", &[
        ("bsm", "Black-Scholes-Merton (European)"),
        ("black76", "Black-76 (European, on a future)"),
        ("bachelier", "Bachelier (European, normal moves)"),
        ("american_tree", "American, binomial tree"),
        ("american_baw", "American, Barone-Adesi-Whaley"),
        ("merton_jump", "Merton jump diffusion"),
        ("heston", "Heston stochastic volatility"),
        ("monte_carlo", "Monte Carlo simulation"),
    ])];
    let shares = ["bsm", "american_tree", "american_baw", "merton_jump", "heston", "monte_carlo"];
    let all_but_normal = ["bsm", "black76", "american_tree", "american_baw", "merton_jump", "heston", "monte_carlo"];
    option.extend(market(&shares));
    let heston = |f| when(f, "model", &["heston"]);
    let jumps = |f| when(f, "model", &["merton_jump"]);
    option.extend([
        when(tip(rate("volatility", "Volatility", 0.2, 0.0, 10.0), "A year. In Heston's model: today's."), "model", &all_but_normal),
        when(tip(money("normal_volatility", "Volatility in price units", 20.0, 0.0, 1e9), "How far the price moves in a year, one standard deviation."),
            "model", &["bachelier"]),
        dividends(&["bsm", "american_tree", "merton_jump", "heston", "monte_carlo"]),
        when(int("steps", "Tree steps", 500, 3, 2_000), "model", &["american_tree"]),
        when(int("paths", "Simulated paths", 100_000, 100, 200_000), "model", &["monte_carlo"]),
        when(tip(int("seed", "Random seed", 1, 0, 1 << 53), "The same seed gives the same result."), "model", &["monte_carlo"]),
        jumps(num("jumps_per_year", "Jumps a year", 1.0, 0.0, 1_000.0)),
        jumps(rate("jump_size", "Average move of a jump", -0.05, -0.99, 10.0)),
        jumps(rate("jump_spread", "Spread of the jumps", 0.1, 0.0, 3.0)),
        heston(rate("long_run_volatility", "Long-run volatility", 0.2, 0.0, 5.0)),
        heston(num("mean_reversion", "Speed of return to it, a year", 2.0, 0.0, 100.0)),
        heston(num("vol_of_vol", "Volatility of the variance", 0.5, 0.0, 10.0)),
        heston(num("correlation", "Correlation of price and variance", -0.7, -1.0, 1.0)),
    ]);
    let mut implied = vec![choice("model", "Model", "bsm", &[
        ("bsm", "Black-Scholes-Merton (European)"),
        ("black76", "Black-76 (European, on a future)"),
        ("bachelier", "Bachelier (European, normal moves)"),
        ("american_tree", "American, binomial tree"),
        ("american_baw", "American, Barone-Adesi-Whaley"),
    ])];
    implied.push(money("price", "Market price of the option", 7.0, 0.0, 1e9));
    implied.extend(market(&["bsm", "american_tree", "american_baw"]));
    implied.extend([
        dividends(&["bsm", "american_tree"]),
        when(int("steps", "Tree steps", 200, 3, 500), "model", &["american_tree"]),
    ]);
    let mut priced = vec![
        figure("price", "Price", "money"),
        tip(figure("standard_error", "Standard error", "money"), "How far off chance alone makes the simulated price, typically."),
        figure("range_95.low", "Lowest likely price", "money"),
        figure("range_95.high", "Highest likely price", "money"),
        tip(figure("closed_form", "Exact price", "money"), "By the Black-Scholes formula, to compare the simulation with."),
        tip(figure("intrinsic_value", "Value if used now", "money"), "What exercising today would bring."),
        tip(figure("time_value", "Time value", "money"), "What is paid on top for what may still happen."),
        tip(figure("chance_in_the_money", "Chance of ending in the money", "rate"), "If the price grew at the interest rate less dividends."),
        figure("european_price", "Price without early exercise", "money"),
        figure("early_exercise_premium", "Worth of early exercise", "money"),
        figure("exercise_at_spot", "Exercise when the price reaches", "money"),
        tip(figure("black_scholes_volatility", "Same price in Black-Scholes at", "rate"), "The single volatility that gives this price."),
        tip(figure("variance_never_reaches_zero", "Volatility never dies out", "boolean"), "Feller's condition: the pull back to the long-run level is strong enough."),
    ];
    priced.extend(greek_outputs("greeks"));
    priced.extend(figures(&[("d1", "d1 in the formula", "number"), ("d2", "d2 in the formula", "number")]));
    vec![
        form("option", "Options", "Option price and Greeks",
            "What a call or a put is worth, and how that changes with the price, volatility, time and rates.", option, priced),
        form("implied_vol", "Options", "Implied volatility",
            "The volatility that makes the model agree with the market price of an option.", implied, vec![
                figure("implied_volatility", "Implied volatility", "rate"),
                tip(figure("implied_normal_volatility", "Implied volatility in price units", "money"), "How far the price moves in a year, one standard deviation."),
                figure("price_at_that_volatility", "Price at that volatility", "money"),
                tip(figure("vega", "Vega", "number"), "What the option gains per 1.00 (100 points) of volatility."),
            ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::tools::near;
    use super::*;
    use Side::{Call, Put};

    fn terms(side: Side, s: f64, k: f64, t: f64, r: f64, q: f64, v: f64) -> Terms {
        Terms { side, s, k, t, r, q, v }
    }

    #[test]
    fn black_scholes_against_the_books() {
        // Hull, Options, Futures and Other Derivatives, "Black-Scholes-Merton": 4.76 and 0.81.
        near(bsm(&terms(Call, 42.0, 40.0, 0.5, 0.1, 0.0, 0.2)), 4.76, 5e-3);
        near(bsm(&terms(Put, 42.0, 40.0, 0.5, 0.1, 0.0, 0.2)), 0.81, 5e-3);
        // Haug (2007), 1.1.1, 1.1.2 and 1.1.3.
        near(bsm(&terms(Call, 60.0, 65.0, 0.25, 0.08, 0.0, 0.3)), 2.1334, 5e-5);
        near(bsm(&terms(Put, 100.0, 95.0, 0.5, 0.1, 0.05, 0.2)), 2.4648, 5e-5);
        for side in [Call, Put] {
            near(bsm(&terms(side, 19.0, 19.0, 0.75, 0.1, 0.1, 0.28)), 1.7011, 5e-5);
        }
        // Hull, on a futures put: 1.12.
        near(bsm(&terms(Put, 20.0, 20.0, 4.0 / 12.0, 0.09, 0.09, 0.25)), 1.12, 5e-3);
        // Hull, dividends of 0.50 after two and five months: 3.67.
        let paid = [Dividend { years: 2.0 / 12.0, amount: 0.5 }, Dividend { years: 5.0 / 12.0, amount: 0.5 }];
        let s = 40.0 - dividends_pv(&paid, 0.09, 0.0, 0.5);
        near(bsm(&terms(Call, s, 40.0, 0.5, 0.09, 0.0, 0.3)), 3.67, 5e-3);
    }

    #[test]
    fn calls_and_puts_keep_parity() {
        let h = Heston { back: 1.5, long: 0.05, wild: 0.6, rho: -0.6 };
        for (k, t, r, q, v) in [(80.0, 0.3, 0.05, 0.0, 0.2), (100.0, 2.0, -0.01, 0.03, 0.5), (140.0, 1.0, 0.1, 0.02, 0.1)] {
            let of = |side| terms(side, 100.0, k, t, r, q, v);
            let ahead = 100.0 * (-q * t).exp() - k * (-r * t).exp();
            near(bsm(&of(Call)) - bsm(&of(Put)), ahead, 1e-12);
            near(merton(&of(Call), 2.0, -0.1, 0.2) - merton(&of(Put), 2.0, -0.1, 0.2), ahead, 1e-11);
            near(heston(&of(Call), &h) - heston(&of(Put), &h), ahead, 1e-11);
            near(crr(&of(Call), false, 60, &[]).price - crr(&of(Put), false, 60, &[]).price, ahead, 1e-10);
            near(bachelier(&of(Call)) - bachelier(&of(Put)), (100.0 - k) * (-r * t).exp(), 1e-12);
        }
    }

    #[test]
    fn greeks_agree_with_differences() {
        for side in [Call, Put] {
            for (k, t, v) in [(90.0, 0.4, 0.25), (105.0, 1.5, 0.35), (100.0, 0.75, 0.15)] {
                let o = terms(side, 100.0, k, t, 0.06, 0.02, v);
                let (a, b) = (bsm_greeks(&o).list(), bumped(bsm, &o).list());
                (0..14).for_each(|i| near(a[i], b[i], 2e-3 * a[i].abs() + 2e-5));
                // A forward that starts at the spot and carries nothing, in price units.
                let o = Terms { v: 100.0 * v, q: 0.06, ..o };
                let (a, b) = (bachelier_greeks(&o).list(), bumped(bachelier, &o).list());
                (0..14).filter(|i| *i != 5).for_each(|i| near(a[i], b[i], 5e-3 * a[i].abs() + 2e-5));
            }
        }
    }

    #[test]
    fn prices_solve_the_equation_they_come_from() {
        // Black and Scholes: θ + ½σ²S²Γ + (r − q)SΔ = rV.
        for side in [Call, Put] {
            let o = terms(side, 100.0, 93.0, 0.8, 0.07, 0.03, 0.3);
            let g = bsm_greeks(&o);
            near(g.theta + 0.5 * 0.09 * 1e4 * g.gamma + 0.04 * 100.0 * g.delta, 0.07 * bsm(&o), 1e-11);
            let g = bachelier_greeks(&Terms { v: 30.0, ..o });
            near(g.theta + 0.5 * 900.0 * g.gamma, 0.07 * bachelier(&Terms { v: 30.0, ..o }), 1e-11);
        }
    }

    #[test]
    fn nothing_left_to_chance() {
        for (t, v) in [(0.0, 0.2), (1.0, 0.0), (0.0, 0.0)] {
            let o = terms(Call, 100.0, 90.0, t, 0.05, 0.0, v);
            near(bsm(&o), 100.0 - 90.0 * (-0.05 * t).exp(), 1e-12);
            assert_eq!((bsm_greeks(&o).delta, bsm_greeks(&o).gamma), (1.0, 0.0));
            assert_eq!(bsm(&Terms { side: Put, ..o }), 0.0);
            near(bachelier(&o), 10.0 * (-0.05 * t).exp(), 1e-12);
            assert!(monte_carlo(&o, 100, 1).0 > 9.9);
        }
        assert!(bsm(&terms(Call, f64::NAN, 1.0, 1.0, 0.0, 0.0, 0.2)).is_nan());
        assert!(bachelier(&terms(Call, 1.0, 1.0, 1.0, 0.0, 0.0, f64::NAN)).is_nan());
    }

    #[test]
    fn implied_volatility_comes_back() {
        let mut tried = 0;
        for side in [Call, Put] {
            for k in [20.0, 50.0, 80.0, 95.0, 100.0, 101.0, 130.0, 200.0, 500.0] {
                for t in [0.01, 0.1, 1.0, 10.0] {
                    for v in [0.01, 0.05, 0.2, 0.6, 1.5, 4.0] {
                        let o = terms(side, 100.0, k, t, 0.03, 0.01, v);
                        let price = bsm(&o);
                        let vega = bsm_greeks(&o).vega;
                        // A price has 16 digits: what they can't tell apart, nobody can.
                        let blur = 1e-13 * price.max(100.0) / vega;
                        if blur < 1e-3 * v {
                            tried += 1;
                            near(implied_bsm(&o, price).unwrap(), v, 1e-12 + 10.0 * blur);
                        }
                    }
                }
            }
        }
        assert!(tried > 200, "{tried}");
        // Far out of the money the whole price is time value, with every digit.
        let o = terms(Call, 100.0, 500.0, 0.1, 0.0, 0.0, 0.35);
        assert!(bsm(&o) < 1e-40);
        near(implied_sd(Call, 100.0, 120.0, black(Call, 100.0, 120.0, 0.02)).unwrap(), 0.02, 1e-12);
        for (price, says) in [(0.0, "at or below"), (9.0, "at or below"), (100.0, "above the most"), (f64::NAN, "at or below")] {
            let e = implied_bsm(&terms(Call, 100.0, 90.0, 0.5, 0.0, 0.0, 0.0), price).unwrap_err();
            assert!(e.contains(says), "{price}: {e}");
        }
    }

    #[test]
    fn implied_normal_volatility_comes_back() {
        for side in [Call, Put] {
            for (s, k) in [(0.02, 0.02), (0.02, 0.035), (-0.005, 0.01), (100.0, 90.0), (0.0, 0.0)] {
                for (t, v) in [(0.25, 0.006), (5.0, 0.012), (1.0, 20.0)] {
                    let o = terms(side, s, k, t, 0.03, 0.03, v);
                    let blur = 1e-15 * (1.0 + s.abs()) / bachelier_greeks(&o).vega;
                    if blur < 1e-6 * v {
                        near(implied_bachelier(&o, bachelier(&o)).unwrap(), v, 1e-11 * v + 100.0 * blur);
                    }
                }
            }
        }
    }

    #[test]
    fn trees_grow_towards_the_closed_form() {
        for side in [Call, Put] {
            let o = terms(side, 100.0, 105.0, 0.75, 0.05, 0.02, 0.3);
            let off = |n| (crr(&o, false, n, &[]).price - bsm(&o)).abs();
            assert!(off(400) < 0.01 && off(400) < off(20), "{} {}", off(20), off(400));
            let (tree, exact) = (crr(&o, false, 400, &[]), bsm_greeks(&o));
            near(tree.delta, exact.delta, 1e-3);
            near(tree.gamma, exact.gamma, 1e-4);
            near(tree.theta, exact.theta, 0.02);
        }
    }

    #[test]
    fn american_puts_against_hull() {
        // Hull, "Basic numerical procedures": 4.49 with 5 steps, 4.278 with 100.
        let o = terms(Put, 50.0, 50.0, 5.0 / 12.0, 0.1, 0.0, 0.4);
        near(crr(&o, true, 5, &[]).price, 4.49, 5e-3);
        near(crr(&o, true, 100, &[]).price, 4.278, 5e-4);
        near(baw(&o).0, 4.28, 0.03);
    }

    #[test]
    fn whaley_against_the_published_table() {
        // Haug (2007), table of American calls on futures, strike 100, r = 0.10.
        // Close to the exercise price the book is up to 0.003 higher than this;
        // the test below shows that the approximation's own equations hold here.
        let table = [
            (0.1, 0.15, [0.0206, 1.8771, 10.0089]), (0.1, 0.25, [0.3159, 3.1280, 10.3919]), (0.1, 0.35, [0.9495, 4.3777, 11.1679]),
            (0.5, 0.15, [0.8208, 4.0842, 10.8087]), (0.5, 0.25, [2.7437, 6.8015, 13.0170]), (0.5, 0.35, [5.0063, 9.5106, 15.5689]),
        ];
        for (t, v, prices) in table {
            for (s, price) in [90.0, 100.0, 110.0].into_iter().zip(prices) {
                near(baw(&terms(Call, s, 100.0, t, 0.1, 0.1, v)).0, price, if s < 110.0 { 5e-4 } else { 3e-3 });
            }
        }
    }

    #[test]
    fn whaley_meets_the_exercise_value_smoothly() {
        for (side, r, q, v) in [(Call, 0.1, 0.1, 0.15), (Call, 0.05, 0.08, 0.4), (Put, 0.08, 0.0, 0.25), (Put, 0.03, 0.02, 0.1)] {
            let at = |s| baw(&terms(side, s, 100.0, 0.3, r, q, v)).0;
            let edge = baw(&terms(side, 100.0, 100.0, 0.3, r, q, v)).1.unwrap();
            let inside = edge - side.sign() * 1e-4;
            near(at(inside), side.payoff(inside, 100.0), 1e-7);
            near((at(edge) - at(inside)) / (edge - inside), side.sign(), 1e-4);
        }
    }

    #[test]
    fn american_options_keep_their_bounds() {
        for side in [Call, Put] {
            for (s, r, q) in [(80.0, 0.08, 0.04), (100.0, 0.0, 0.05), (120.0, 0.05, 0.12), (100.0, 0.03, 0.0)] {
                let o = terms(side, s, 100.0, 0.5, r, q, 0.25);
                let (tree, quick) = (crr(&o, true, 300, &[]).price, baw(&o).0);
                assert!(quick >= side.payoff(s, 100.0) - 1e-9 && quick >= bsm(&o) - 1e-9);
                assert!(tree >= side.payoff(s, 100.0) && tree >= bsm(&o) - 0.01);
                near(quick, tree, 0.06);
            }
        }
        // Without dividends a call is never worth exercising early.
        let o = terms(Call, 100.0, 90.0, 1.0, 0.05, 0.0, 0.3);
        near(baw(&o).0, bsm(&o), 1e-12);
        near(crr(&o, true, 100, &[]).price, crr(&o, false, 100, &[]).price, 1e-12);
        // One about to pay a large dividend is.
        let paid = [Dividend { years: 0.98, amount: 20.0 }];
        let european = bsm(&Terms { s: 100.0 - dividends_pv(&paid, 0.05, 0.0, 1.0), ..o });
        assert!(crr(&o, true, 200, &paid).price > european + 5.0);
        // A drift too strong for the volatility leaves one path.
        near(crr(&terms(Call, 100.0, 90.0, 1.0, 0.1, 0.0, 1e-5), true, 50, &[]).price, 100.0 - 90.0 * (-0.1_f64).exp(), 1e-9);
        near(crr(&terms(Put, 90.0, 100.0, 1.0, 0.1, 0.0, 0.0), true, 50, &[]).price, 10.0, 1e-12);
    }

    #[test]
    fn american_volatility_comes_back() {
        for (side, s, v) in [(Put, 95.0, 0.3), (Put, 110.0, 0.15), (Call, 105.0, 0.45)] {
            let o = terms(side, s, 100.0, 0.5, 0.05, 0.04, v);
            let f = |v| crr(&Terms { v, ..o }, true, 60, &[]).price;
            near(implied_american(f, side.payoff(s, 100.0), f(v)).unwrap(), v, 1e-8);
            let f = |v| baw(&Terms { v, ..o }).0;
            near(implied_american(f, side.payoff(s, 100.0), f(v)).unwrap(), v, 1e-8);
        }
    }

    #[test]
    fn jumps() {
        let o = terms(Call, 100.0, 110.0, 0.5, 0.04, 0.01, 0.2);
        // Jumps of no size and no spread change nothing, however many.
        near(merton(&o, 30.0, 0.0, 0.0), bsm(&o), 1e-12);
        near(merton(&o, 0.0, -0.3, 0.2), bsm(&o), 1e-15);
        near(merton(&o, 1e-9, -0.3, 0.2), bsm(&o), 1e-6);
        // The same from the model itself: normal moves and a Poisson number of jumps.
        let (rate, size, spread) = (1.5, -0.1, 0.15);
        let mut rng = Rng::new(3);
        let x: Vec<f64> = (0..60_000)
            .map(|_| {
                let (mut n, mut wait) = (0, -(1.0 - rng.unit()).ln() / rate);
                while wait < o.t {
                    n += 1;
                    wait -= (1.0 - rng.unit()).ln() / rate;
                }
                let mut ln = (o.r - o.q - rate * size - 0.02) * o.t + 0.2 * o.t.sqrt() * rng.normal();
                (0..n).for_each(|_| ln += (1.0_f64 + size).ln() - 0.5 * spread * spread + spread * rng.normal());
                (-o.r * o.t).exp() * Call.payoff(100.0 * ln.exp(), 110.0)
            })
            .collect();
        near(merton(&o, rate, size, spread), mean(&x), 3.5 * stdev(&x) / (x.len() as f64).sqrt());
    }

    #[test]
    fn heston_doesnt_hang_on_how_finely_it_is_summed() {
        // Slow tails (a volatile variance, |ρ| = 1, short times) and strikes far away.
        for (k, t) in [(1e-6, 1.0), (95.0, 0.003), (100.0, 10.0), (130.0, 0.1), (1e4, 1.0), (1e9, 50.0)] {
            for (v, wild) in [(0.01, 1.0), (0.2, 0.3), (0.2, 5.0)] {
                for rho in [-1.0, -0.7, 1.0] {
                    let (o, h) = (terms(Call, 100.0, k, t, 0.03, 0.01, v), Heston { back: 2.0, long: 0.04, wild, rho });
                    near(heston(&o, &h), lewis(&o, &h, 2.0), 1e-8);
                }
            }
        }
    }

    #[test]
    fn heston_against_published_prices() {
        // Broadie and Kaya (2006), tables 1 and 2, exact simulation: 6.8061 and 34.9998.
        let h = Heston { back: 6.21, long: 0.019, wild: 0.61, rho: -0.7 };
        near(heston(&terms(Call, 100.0, 100.0, 1.0, 0.0319, 0.0, 0.010201_f64.sqrt()), &h), 6.8061, 1e-4);
        let h = Heston { back: 2.0, long: 0.09, wild: 1.0, rho: -0.3 };
        near(heston(&terms(Call, 100.0, 100.0, 5.0, 0.05, 0.0, 0.3), &h), 34.9998, 1e-4);
    }

    #[test]
    fn heston_with_a_calm_variance_is_black_scholes() {
        for (k, t, v) in [(100.0, 1.0, 0.2), (150.0, 0.5, 0.3), (60.0, 3.0, 0.15), (101.0, 0.01, 0.1)] {
            let o = terms(Call, 100.0, k, t, 0.03, 0.01, v);
            for wild in [0.0, 1e-7, 1e-4] {
                near(heston(&o, &Heston { back: 1.3, long: v * v, wild, rho: -0.5 }), bsm(&o), 2e-3 * wild.max(1e-9) * 1e3);
            }
            // The variance glides from one level to another: its average prices.
            let long = 0.09;
            let average: f64 = long + (v * v - long) * (1.0 - (-1.3 * t).exp()) / (1.3 * t);
            near(heston(&o, &Heston { back: 1.3, long, wild: 1e-6, rho: 0.0 }), bsm(&Terms { v: average.sqrt(), ..o }), 1e-7);
        }
        // The edges of its range still answer.
        for (rho, back, wild, v) in [(1.0, 0.0, 10.0, 0.0), (-1.0, 100.0, 10.0, 5.0), (0.0, 0.0, 1e-3, 1e-3)] {
            for t in [1e-6, 1.0, 100.0] {
                let p = heston(&terms(Put, 100.0, 1.0, t, 0.0, 0.0, v), &Heston { back, long: 0.0, wild, rho });
                assert!((0.0..=1.0).contains(&p), "{p}");
            }
        }
    }

    #[test]
    fn simulation_stays_within_its_error() {
        for (side, k, seed) in [(Call, 100.0, 1), (Put, 90.0, 2), (Call, 130.0, 3)] {
            let o = terms(side, 100.0, k, 1.0, 0.04, 0.01, 0.25);
            let (price, error) = monte_carlo(&o, 60_000, seed);
            assert!(error > 0.0 && error < 0.1);
            near(price, bsm(&o), 3.0 * error);
            assert_eq!(monte_carlo(&o, 60_000, seed), (price, error));
        }
    }
}
