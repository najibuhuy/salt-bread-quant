//! What pricing needs beyond `math`: the normal's tails with all their digits,
//! two normals at once, integration, complex numbers and calendar days.

use super::super::math::{cdf, pdf};
use std::f64::consts::{FRAC_PI_2, PI};
use std::ops::{Add, Div, Mul, Neg, Sub};
use std::sync::OnceLock;

/// The largest of `x` and 0 that, unlike `f64::max`, does not turn a NaN into 0.
pub fn floor0(x: f64) -> f64 {
    if x < 0.0 {
        0.0
    } else {
        x
    }
}

// ---- normal ----------------------------------------------------------------

/// x + 1/(x + 2/(x + 3/(x + …))): density over upper tail, Mills' ratio upside down.
fn mills(x: f64) -> f64 {
    (1..=100).rev().fold(x, |f, k| x + k as f64 / f)
}

/// The normal's distribution. `math::cdf` is exact to 1e-16; far below 0 that
/// leaves few digits of a small number, and a cheap option is such a number.
pub fn norm(x: f64) -> f64 {
    if x < -2.0 && x.is_finite() {
        pdf(x) / mills(-x)
    } else {
        cdf(x)
    }
}

/// e^a times the normal's distribution at x, where e^a alone may be too large
/// to write down and the other factor too small.
pub fn exp_norm(a: f64, x: f64) -> f64 {
    if x < -2.0 && x.is_finite() {
        (a - 0.5 * x * x - 0.5 * (2.0 * PI).ln()).exp() / mills(-x)
    } else {
        a.exp() * cdf(x)
    }
}

/// Chance that two normals of correlation `rho` are below `a` and `b`:
/// Plackett's integral over the correlation (1954), in its arcsine form, with
/// panels that halve towards ±1, where it turns sharply.
pub fn norm2(a: f64, b: f64, rho: f64) -> f64 {
    if a.is_nan() || b.is_nan() || rho.is_nan() {
        return f64::NAN;
    }
    if a.is_infinite() || b.is_infinite() {
        return if a < 0.0 && a.is_infinite() || b < 0.0 && b.is_infinite() {
            0.0
        } else if a.is_infinite() {
            norm(b)
        } else {
            norm(a)
        };
    }
    let top = rho.clamp(-1.0, 1.0).asin();
    let f = |t: f64| {
        let t = t * top.signum();
        // The exponent, written so that nothing cancels near ±π/2.
        let (s, c) = t.sin_cos();
        if s >= 0.0 {
            (-(a - b).powi(2) / (2.0 * c * c) - a * b / (1.0 + s)).exp()
        } else {
            (-(a + b).powi(2) / (2.0 * c * c) + a * b / (1.0 - s)).exp()
        }
    };
    let (mut sum, mut from) = (0.0, 0.0);
    for k in 1..=40 {
        let to = (FRAC_PI_2 * (1.0 - 0.5_f64.powi(k))).min(top.abs());
        sum += gauss(f, from, to);
        from = to;
        if to >= top.abs() {
            break;
        }
    }
    (norm(a) * norm(b) + top.signum() * sum / (2.0 * PI)).clamp(0.0, 1.0)
}

// ---- integration -----------------------------------------------------------

/// Points and weights of Gauss and Legendre's rule on [−1, 1]; the points are
/// the roots of the 20th Legendre polynomial, by Newton.
fn rule() -> &'static [(f64, f64)] {
    static RULE: OnceLock<Vec<(f64, f64)>> = OnceLock::new();
    RULE.get_or_init(|| {
        const N: usize = 20;
        (0..N)
            .map(|i| {
                let mut x = (PI * (i as f64 + 0.75) / (N as f64 + 0.5)).cos();
                let mut slope = 1.0;
                for _ in 0..50 {
                    let (mut p, mut before) = (1.0, 0.0);
                    for k in 1..=N {
                        let k = k as f64;
                        (p, before) = (((2.0 * k - 1.0) * x * p - (k - 1.0) * before) / k, p);
                    }
                    slope = N as f64 * (x * p - before) / (x * x - 1.0);
                    x -= p / slope;
                }
                (x, 2.0 / ((1.0 - x * x) * slope * slope))
            })
            .collect()
    })
}

/// ∫ f from a to b, exact for polynomials up to degree 39.
pub fn gauss(f: impl Fn(f64) -> f64, a: f64, b: f64) -> f64 {
    let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
    half * rule().iter().map(|(x, w)| w * f(mid + half * x)).sum::<f64>()
}

// ---- complex numbers -------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct C(pub f64, pub f64);

impl Add for C {
    type Output = C;
    fn add(self, o: C) -> C {
        C(self.0 + o.0, self.1 + o.1)
    }
}
impl Sub for C {
    type Output = C;
    fn sub(self, o: C) -> C {
        C(self.0 - o.0, self.1 - o.1)
    }
}
impl Neg for C {
    type Output = C;
    fn neg(self) -> C {
        C(-self.0, -self.1)
    }
}
impl Mul for C {
    type Output = C;
    fn mul(self, o: C) -> C {
        C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}
impl Div for C {
    type Output = C;
    fn div(self, o: C) -> C {
        let size = o.0 * o.0 + o.1 * o.1;
        C((self.0 * o.0 + self.1 * o.1) / size, (self.1 * o.0 - self.0 * o.1) / size)
    }
}

impl C {
    pub fn by(self, k: f64) -> C {
        C(self.0 * k, self.1 * k)
    }
    pub fn size(self) -> f64 {
        self.0.hypot(self.1)
    }
    pub fn exp(self) -> C {
        let (s, c) = self.1.sin_cos();
        C(c, s).by(self.0.exp())
    }
    /// The root with a real part of 0 or more.
    pub fn sqrt(self) -> C {
        let size = self.size();
        let re = (0.5 * (size + self.0)).max(0.0).sqrt();
        let im = (0.5 * (size - self.0)).max(0.0).sqrt();
        C(re, if self.1 < 0.0 { -im } else { im })
    }
    /// ln(1 + z), good for a small z.
    pub fn ln_1p(self) -> C {
        C(0.5 * (2.0 * self.0 + self.0 * self.0 + self.1 * self.1).ln_1p(), self.1.atan2(1.0 + self.0))
    }
}

// ---- calendar --------------------------------------------------------------

/// Days since 1970-01-01 in the Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day(pub i64);

fn month_days(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Day {
    /// Years are counted from March, so that the leap day comes last.
    pub fn of(y: i64, m: i64, d: i64) -> Day {
        let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
        Day(365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + d - 1 - 719_468)
    }

    pub fn parse(s: &str) -> Result<Day, String> {
        let bad = || format!("{s:?} is not a date written as 2026-01-31");
        let part: Vec<i64> = s.split('-').map(|p| p.parse().map_err(|_| bad())).collect::<Result<_, _>>()?;
        match part[..] {
            [y, m, d] if (1900..=2300).contains(&y) && (1..=12).contains(&m) && (1..=month_days(y, m)).contains(&d) => {
                Ok(Day::of(y, m, d))
            }
            _ => Err(bad()),
        }
    }

    pub fn ymd(self) -> (i64, i64, i64) {
        // An estimate of the year that is never too late, then steps forward.
        let mut y = 1970 + self.0.div_euclid(366) - i64::from(self.0 < 0);
        while Day::of(y + 1, 1, 1) <= self {
            y += 1;
        }
        let mut left = self.0 - Day::of(y, 1, 1).0;
        let mut m = 1;
        while left >= month_days(y, m) {
            left -= month_days(y, m);
            m += 1;
        }
        (y, m, left + 1)
    }

    /// The same day `n` months on, or the month's last one when it is shorter.
    pub fn months_on(self, n: i64) -> Day {
        let (y, m, d) = self.ymd();
        let k = y * 12 + m - 1 + n;
        let (y, m) = (k.div_euclid(12), k.rem_euclid(12) + 1);
        Day::of(y, m, d.min(month_days(y, m)))
    }
}

impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (y, m, d) = self.ymd();
        write!(f, "{y:04}-{m:02}-{d:02}")
    }
}

#[cfg(test)]
pub fn near(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not {b}, off by {:e}", a - b);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tails_keep_their_digits() {
        for x in [-2.5, -3.0, -4.9, -6.0] {
            near(norm(x), cdf(x), 2e-16);
        }
        // Abramowitz and Stegun, table 26.2: Q(5) and Q(10).
        near(norm(-5.0) / 2.866_515_719e-7, 1.0, 1e-9);
        near(norm(-10.0) / 7.619_853_024e-24, 1.0, 1e-9);
        assert_eq!((norm(f64::NEG_INFINITY), norm(f64::INFINITY)), (0.0, 1.0));
        near(exp_norm(3.0, -2.1), 3.0_f64.exp() * cdf(-2.1), 1e-14);
        // Each factor alone is out of range: e^800 and N(−40).
        near(exp_norm(800.0, -40.0).ln(), -800.0 + 800.0 - (40.0 * (2.0 * PI).sqrt()).ln(), 1e-3);
        assert!(norm(f64::NAN).is_nan() && floor0(f64::NAN).is_nan());
    }

    #[test]
    fn two_normals() {
        // At the middle the chance is 1/4 + asin ρ / 2π (Sheppard).
        for r in [-1.0, -0.999, -0.5, 0.0, 0.3, 0.95, 0.99999, 1.0_f64] {
            near(norm2(0.0, 0.0, r), 0.25 + r.asin() / (2.0 * PI), 1e-9);
            for (a, b) in [(0.4, -1.1), (-2.0, 1.5), (0.7, 0.7)] {
                // The two halves of b's line make the whole of a's.
                near(norm2(a, b, r) + norm2(a, -b, -r), norm(a), 1e-9);
            }
        }
        near(norm2(0.4, -1.1, 0.0), norm(0.4) * norm(-1.1), 1e-16);
        near(norm2(0.4, -1.1, 1.0), norm(-1.1), 1e-9);
        // The same by integrating one normal given the other.
        let (a, b, r) = (0.3, -0.6, 0.65_f64);
        let given = |x: f64| pdf(x) * norm((b - r * x) / (1.0 - r * r).sqrt());
        let sum: f64 = (0..20).map(|i| gauss(given, a - 10.0 + 0.5 * i as f64, a - 9.5 + 0.5 * i as f64)).sum();
        near(norm2(a, b, r), sum, 1e-14);
        assert_eq!((norm2(f64::INFINITY, 0.0, 0.5), norm2(0.0, f64::NEG_INFINITY, 0.5)), (0.5, 0.0));
    }

    #[test]
    fn integrals_and_complex_numbers() {
        near(gauss(|x| x.powi(39) + x.powi(38), 0.0, 1.0), 1.0 / 40.0 + 1.0 / 39.0, 1e-15);
        near(gauss(f64::exp, -1.0, 2.0), 2.0_f64.exp() - (-1.0_f64).exp(), 1e-14);
        let z = C(-0.7, 1.9);
        let back = z.sqrt() * z.sqrt() - z;
        near(back.size(), 0.0, 1e-15);
        near(((z / C(0.3, -2.0)) * C(0.3, -2.0) - z).size(), 0.0, 1e-15);
        near((z.ln_1p().exp() - z - C(1.0, 0.0)).size(), 0.0, 1e-15);
        near(C(1e-12, 0.0).ln_1p().0, 1e-12, 1e-24);
    }

    #[test]
    fn days() {
        assert_eq!(Day::of(1970, 1, 1), Day(0));
        assert_eq!(Day::of(2000, 3, 1).0 - Day::of(2000, 2, 28).0, 2);
        for n in (-25_000..120_000).step_by(37) {
            let (y, m, d) = Day(n).ymd();
            assert_eq!(Day::of(y, m, d), Day(n));
        }
        assert_eq!(Day::parse("2027-08-31").unwrap().months_on(-6).to_string(), "2027-02-28");
        assert_eq!(Day::parse("2027-11-30").unwrap().months_on(3).to_string(), "2028-02-29");
        for bad in ["", "2027-02-29", "2027-13-01", "2027", "x-y-z", "2027-1-1-1", "99999999999-1-1"] {
            assert!(Day::parse(bad).is_err(), "{bad}");
        }
    }
}
