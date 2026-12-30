//! What the rest of `quant` stands on: distributions, moments, small matrices,
//! seeded random numbers and solvers.

use std::f64::consts::PI;
use std::ops::{Index, IndexMut};

// ---- distributions ---------------------------------------------------------

/// Density of the standard normal.
pub fn pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() / (2.0 * PI).sqrt()
}

/// Distribution of the standard normal: Marsaglia's series (2004) around the
/// middle, the continued fraction of Mills' ratio in the tails, where the
/// series would lose its digits.
pub fn cdf(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x.abs() > 5.0 {
        let a = x.abs();
        let tail = pdf(a) / (1..=80).rev().fold(a, |f, k| a + k as f64 / f);
        return if x > 0.0 { 1.0 - tail } else { tail };
    }
    let (mut sum, mut term, mut i) = (x, x, 1.0);
    loop {
        i += 2.0;
        term *= x * x / i;
        let next = sum + term;
        if next == sum {
            return 0.5 + sum * pdf(x);
        }
        sum = next;
    }
}

/// The normal's quantile: Acklam's approximation, then one Halley step.
pub fn inv_cdf(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969683028665376e1, 2.209460984245205e2, -2.759285104469687e2,
        1.383577518672690e2, -3.066479806614716e1, 2.506628277459239,
    ];
    const B: [f64; 6] = [
        -5.447609879822406e1, 1.615858368580409e2, -1.556989798598866e2,
        6.680131188771972e1, -1.328068155288572e1, 1.0,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-3, -3.223964580411365e-1, -2.400758277161838,
        -2.549732539343734, 4.374664141464968, 2.938163982698783,
    ];
    const D: [f64; 5] = [7.784695709041462e-3, 3.224671290700398e-1, 2.445134137142996, 3.754408661907416, 1.0];
    if p.is_nan() || !(0.0..=1.0).contains(&p) {
        return f64::NAN;
    }
    if p == 0.0 || p == 1.0 {
        return if p == 0.0 { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let poly = |c: &[f64], x: f64| c.iter().fold(0.0, |s, k| s * x + k);
    let tail = |p: f64| {
        let q = (-2.0 * p.ln()).sqrt();
        poly(&C, q) / poly(&D, q)
    };
    let x = if p < 0.02425 {
        tail(p)
    } else if p > 1.0 - 0.02425 {
        -tail(1.0 - p)
    } else {
        let q = p - 0.5;
        q * poly(&A, q * q) / poly(&B, q * q)
    };
    let u = (cdf(x) - p) / pdf(x);
    x - u / (1.0 + x * u / 2.0)
}

/// Logarithm of the gamma function, by Lanczos.
pub fn ln_gamma(x: f64) -> f64 {
    const C: [f64; 9] = [
        0.999_999_999_999_809_9, 676.5203681218851, -1259.1392167224028,
        771.323_428_777_653_1, -176.615_029_162_140_6, 12.507343278686905,
        -0.13857109526572012, 9.984_369_578_019_572e-6, 1.5056327351493116e-7,
    ];
    if x < 0.5 {
        return (PI / (PI * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let t = x + 7.5;
    let a = C[1..].iter().enumerate().fold(C[0], |s, (i, c)| s + c / (x + i as f64 + 1.0));
    0.5 * (2.0 * PI).ln() + (x + 0.5) * t.ln() - t + a.ln()
}

/// Lentz's evaluation of b0 + a1/(b1 + a2/(b2 + …)).
fn fraction(b0: f64, term: impl Fn(usize) -> (f64, f64)) -> f64 {
    const TINY: f64 = 1e-300;
    let mut f = if b0 == 0.0 { TINY } else { b0 };
    let (mut c, mut d) = (f, 0.0);
    for i in 1..500 {
        let (a, b) = term(i);
        d = b + a * d;
        c = b + a / c;
        if d == 0.0 {
            d = TINY;
        }
        if c == 0.0 {
            c = TINY;
        }
        d = 1.0 / d;
        f *= c * d;
        if (c * d - 1.0).abs() < 1e-15 {
            break;
        }
    }
    f
}

/// Upper regularised incomplete gamma function Q(a, x).
fn gamma_q(a: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    let scale = (a * x.ln() - x - ln_gamma(a)).exp();
    if x < a + 1.0 {
        let (mut term, mut sum, mut k) = (1.0 / a, 1.0 / a, a);
        while term.abs() > sum.abs() * 1e-16 {
            k += 1.0;
            term *= x / k;
            sum += term;
        }
        1.0 - scale * sum
    } else {
        let f = fraction(x + 1.0 - a, |i| {
            let i = i as f64;
            (-i * (i - a), x + 2.0 * i + 1.0 - a)
        });
        scale / f
    }
}

/// Regularised incomplete beta function I_x(a, b).
fn beta_i(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 || x >= 1.0 {
        return x.clamp(0.0, 1.0);
    }
    if x > (a + 1.0) / (a + b + 2.0) {
        return 1.0 - beta_i(b, a, 1.0 - x);
    }
    let scale = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp() / a;
    let f = fraction(1.0, |i| {
        let m = (i / 2) as f64;
        let num = if i % 2 == 0 {
            m * (b - m) * x / ((a + 2.0 * m - 1.0) * (a + 2.0 * m))
        } else {
            -(a + m) * (a + b + m) * x / ((a + 2.0 * m) * (a + 2.0 * m + 1.0))
        };
        (num, 1.0)
    });
    scale / f
}

/// Chance of a chi-squared of `k` degrees above `x`.
pub fn chi2_above(x: f64, k: f64) -> f64 {
    gamma_q(k / 2.0, x / 2.0)
}

/// Chance of a Student's t of `v` degrees further from 0 than `t`.
pub fn t_beyond(t: f64, v: f64) -> f64 {
    beta_i(v / 2.0, 0.5, v / (v + t * t))
}

/// Chance of an F of `a` and `b` degrees above `x`.
pub fn f_above(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    beta_i(b / 2.0, a / 2.0, b / (b + a * x))
}

// ---- moments ---------------------------------------------------------------

pub fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len() as f64
}

/// Sample covariance, over n − 1.
pub fn cov(x: &[f64], y: &[f64]) -> f64 {
    let (a, b) = (mean(x), mean(y));
    x.iter().zip(y).map(|(p, q)| (p - a) * (q - b)).sum::<f64>() / (x.len() as f64 - 1.0)
}

pub fn var(x: &[f64]) -> f64 {
    cov(x, x)
}

pub fn stdev(x: &[f64]) -> f64 {
    var(x).sqrt()
}

/// NaN when either never moves.
pub fn corr(x: &[f64], y: &[f64]) -> f64 {
    cov(x, y) / (var(x) * var(y)).sqrt()
}

fn moment(x: &[f64], k: i32) -> f64 {
    let m = mean(x);
    x.iter().map(|v| (v - m).powi(k)).sum::<f64>() / x.len() as f64
}

pub fn skew(x: &[f64]) -> f64 {
    moment(x, 3) / moment(x, 2).powf(1.5)
}

/// Kurtosis over the normal's 3.
pub fn excess_kurtosis(x: &[f64]) -> f64 {
    moment(x, 4) / moment(x, 2).powi(2) - 3.0
}

/// The value `p` of the way through the sorted numbers, between neighbours in
/// proportion. NaN without numbers.
pub fn quantile(x: &[f64], p: f64) -> f64 {
    let mut s: Vec<f64> = x.iter().copied().filter(|v| !v.is_nan()).collect();
    if s.is_empty() {
        return f64::NAN;
    }
    s.sort_by(f64::total_cmp);
    let at = p.clamp(0.0, 1.0) * (s.len() - 1) as f64;
    let i = at.floor() as usize;
    match s.get(i + 1) {
        Some(next) => s[i] + (next - s[i]) * (at - i as f64),
        None => s[i],
    }
}

// ---- matrices --------------------------------------------------------------

/// A small dense matrix, by rows.
#[derive(Debug, Clone, PartialEq)]
pub struct Mat {
    pub rows: usize,
    pub cols: usize,
    a: Vec<f64>,
}

impl Index<(usize, usize)> for Mat {
    type Output = f64;
    fn index(&self, (i, j): (usize, usize)) -> &f64 {
        &self.a[i * self.cols + j]
    }
}

impl IndexMut<(usize, usize)> for Mat {
    fn index_mut(&mut self, (i, j): (usize, usize)) -> &mut f64 {
        &mut self.a[i * self.cols + j]
    }
}

impl Mat {
    pub fn new(rows: usize, cols: usize, f: impl Fn(usize, usize) -> f64) -> Self {
        let a = (0..rows * cols).map(|k| f(k / cols, k % cols)).collect();
        Self { rows, cols, a }
    }

    pub fn zeros(rows: usize, cols: usize) -> Self {
        Self { rows, cols, a: vec![0.0; rows * cols] }
    }

    pub fn eye(n: usize) -> Self {
        Self::new(n, n, |i, j| f64::from(i == j))
    }

    pub fn row(&self, i: usize) -> &[f64] {
        &self.a[i * self.cols..(i + 1) * self.cols]
    }

    pub fn col(&self, j: usize) -> Vec<f64> {
        (0..self.rows).map(|i| self[(i, j)]).collect()
    }

    pub fn t(&self) -> Self {
        Self::new(self.cols, self.rows, |i, j| self[(j, i)])
    }

    pub fn mul(&self, o: &Mat) -> Self {
        assert_eq!(self.cols, o.rows);
        Self::new(self.rows, o.cols, |i, j| (0..self.cols).map(|k| self[(i, k)] * o[(k, j)]).sum())
    }

    pub fn apply(&self, x: &[f64]) -> Vec<f64> {
        assert_eq!(self.cols, x.len());
        (0..self.rows).map(|i| dot(self.row(i), x)).collect()
    }

    /// xᵀ·M·x
    pub fn quad(&self, x: &[f64]) -> f64 {
        dot(x, &self.apply(x))
    }

    /// Solves M·X = B by elimination with pivots; `None` when M is singular.
    pub fn solve_mat(&self, b: &Mat) -> Option<Mat> {
        assert!(self.rows == self.cols && self.rows == b.rows);
        let n = self.rows;
        let (mut m, mut x) = (self.clone(), b.clone());
        let size = self.a.iter().fold(0.0_f64, |s, v| s.max(v.abs()));
        for k in 0..n {
            let p = (k..n).max_by(|&i, &j| m[(i, k)].abs().total_cmp(&m[(j, k)].abs()))?;
            // Also turns away a NaN.
            if !(m[(p, k)].abs() > size * 1e-14) {
                return None;
            }
            if p != k {
                (0..n).for_each(|j| m.a.swap(k * n + j, p * n + j));
                (0..x.cols).for_each(|j| x.a.swap(k * b.cols + j, p * b.cols + j));
            }
            for i in k + 1..n {
                let f = m[(i, k)] / m[(k, k)];
                (k..n).for_each(|j| m[(i, j)] -= f * m[(k, j)]);
                (0..x.cols).for_each(|j| x[(i, j)] -= f * x[(k, j)]);
            }
        }
        for j in 0..x.cols {
            for i in (0..n).rev() {
                let known: f64 = (i + 1..n).map(|k| m[(i, k)] * x[(k, j)]).sum();
                x[(i, j)] = (x[(i, j)] - known) / m[(i, i)];
            }
        }
        Some(x)
    }

    pub fn solve(&self, b: &[f64]) -> Option<Vec<f64>> {
        self.solve_mat(&Mat::new(b.len(), 1, |i, _| b[i])).map(|x| x.a)
    }

    pub fn inverse(&self) -> Option<Mat> {
        self.solve_mat(&Mat::eye(self.rows))
    }

    /// The lower L of M = L·Lᵀ; `None` unless M is positive definite.
    pub fn cholesky(&self) -> Option<Mat> {
        let n = self.rows;
        let mut l = Mat::zeros(n, n);
        for i in 0..n {
            for j in 0..=i {
                let s = self[(i, j)] - (0..j).map(|k| l[(i, k)] * l[(j, k)]).sum::<f64>();
                if i == j {
                    if !(s > 0.0) {
                        return None;
                    }
                    l[(i, i)] = s.sqrt();
                } else {
                    l[(i, j)] = s / l[(j, j)];
                }
            }
        }
        Some(l)
    }

    /// Values, largest first, and vectors, by columns, of a symmetric matrix:
    /// Jacobi's rotations.
    pub fn eigen(&self) -> (Vec<f64>, Mat) {
        let n = self.rows;
        let (mut m, mut v) = (self.clone(), Mat::eye(n));
        let size: f64 = self.a.iter().map(|x| x * x).sum();
        for _ in 0..100 {
            let off: f64 = (0..n).flat_map(|i| (0..i).map(move |j| (i, j))).map(|ij| m[ij] * m[ij]).sum();
            // Not `>`: a NaN ends it too.
            if !(off > size * 1e-30) {
                break;
            }
            for p in 0..n {
                for q in p + 1..n {
                    if m[(p, q)] == 0.0 {
                        continue;
                    }
                    let theta = (m[(q, q)] - m[(p, p)]) / (2.0 * m[(p, q)]);
                    let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                    let c = 1.0 / (t * t + 1.0).sqrt();
                    let s = t * c;
                    for k in 0..n {
                        let (a, b) = (m[(k, p)], m[(k, q)]);
                        m[(k, p)] = c * a - s * b;
                        m[(k, q)] = s * a + c * b;
                    }
                    for k in 0..n {
                        let (a, b) = (m[(p, k)], m[(q, k)]);
                        m[(p, k)] = c * a - s * b;
                        m[(q, k)] = s * a + c * b;
                    }
                    for k in 0..n {
                        let (a, b) = (v[(k, p)], v[(k, q)]);
                        v[(k, p)] = c * a - s * b;
                        v[(k, q)] = s * a + c * b;
                    }
                }
            }
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&i, &j| m[(j, j)].total_cmp(&m[(i, i)]));
        (order.iter().map(|&i| m[(i, i)]).collect(), Mat::new(n, n, |i, j| v[(i, order[j])]))
    }
}

pub fn dot(x: &[f64], y: &[f64]) -> f64 {
    x.iter().zip(y).map(|(a, b)| a * b).sum()
}

/// Covariances of the series given, one series an entry, all as long.
pub fn cov_matrix(series: &[Vec<f64>]) -> Mat {
    Mat::new(series.len(), series.len(), |i, j| cov(&series[i], &series[j]))
}

/// Least squares: the coefficients of y on the columns of `x`, and (XᵀX)⁻¹ for
/// their errors. By Gram and Schmidt, done twice for its digits. `None` when a
/// column is made of the others, or there are fewer rows than columns.
pub fn least_squares(x: &Mat, y: &[f64]) -> Option<(Vec<f64>, Mat)> {
    let k = x.cols;
    if x.rows < k || x.rows != y.len() {
        return None;
    }
    let mut q: Vec<Vec<f64>> = Vec::with_capacity(k);
    let mut r = Mat::zeros(k, k);
    for j in 0..k {
        let mut v = x.col(j);
        let before = dot(&v, &v).sqrt();
        for _ in 0..2 {
            for (i, u) in q.iter().enumerate() {
                let d = dot(u, &v);
                r[(i, j)] += d;
                v.iter_mut().zip(u).for_each(|(a, b)| *a -= d * b);
            }
        }
        let left = dot(&v, &v).sqrt();
        if !(left > before * 1e-10) {
            return None;
        }
        r[(j, j)] = left;
        v.iter_mut().for_each(|a| *a /= left);
        q.push(v);
    }
    let inv = r.inverse()?;
    let qy: Vec<f64> = q.iter().map(|u| dot(u, y)).collect();
    Some((inv.apply(&qy), inv.mul(&inv.t())))
}

// ---- random numbers --------------------------------------------------------

/// xoshiro256++ (Blackman and Vigna), seeded by SplitMix64: the same seed gives
/// the same numbers, so a simulation can be repeated.
pub struct Rng {
    s: [u64; 4],
    spare: Option<f64>,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed;
        let s = std::array::from_fn(|_| {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        });
        Self { s, spare: None }
    }

    pub fn bits(&mut self) -> u64 {
        let s = &mut self.s;
        let out = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        out
    }

    /// From 0 up to, never, 1.
    pub fn unit(&mut self) -> f64 {
        (self.bits() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A whole number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.bits() as u128 * n as u128) >> 64) as usize
    }

    /// Standard normal, by Marsaglia's polar method.
    pub fn normal(&mut self) -> f64 {
        if let Some(x) = self.spare.take() {
            return x;
        }
        loop {
            let (u, v) = (2.0 * self.unit() - 1.0, 2.0 * self.unit() - 1.0);
            let s = u * u + v * v;
            if s > 0.0 && s < 1.0 {
                let f = (-2.0 * s.ln() / s).sqrt();
                self.spare = Some(v * f);
                return u * f;
            }
        }
    }
}

// ---- solvers ---------------------------------------------------------------

/// Where `f` crosses 0 between `a` and `b`, by Ridders' method; `None` unless
/// its signs differ there.
pub fn root(f: impl Fn(f64) -> f64, a: f64, b: f64) -> Option<f64> {
    let (mut lo, mut hi) = (a, b);
    let (mut fl, mut fh) = (f(lo), f(hi));
    if fl == 0.0 {
        return Some(lo);
    }
    if fh == 0.0 {
        return Some(hi);
    }
    if !(fl * fh < 0.0) {
        return None;
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        let fm = f(mid);
        let s = (fm * fm - fl * fh).sqrt();
        if fm == 0.0 || (hi - lo).abs() <= 1e-15 * (1.0 + mid.abs()) {
            return Some(mid);
        }
        if s.is_nan() {
            return None;
        }
        let x = mid + (mid - lo) * (fl - fh).signum() * fm / s;
        let fx = f(x);
        if fx == 0.0 {
            return Some(x);
        }
        if fx.is_nan() {
            return None;
        }
        // The narrowest bracket of the four points.
        if fm * fx < 0.0 {
            (lo, fl, hi, fh) = if mid < x { (mid, fm, x, fx) } else { (x, fx, mid, fm) };
        } else if fl * fx < 0.0 {
            (hi, fh) = (x, fx);
        } else {
            (lo, fl) = (x, fx);
        }
    }
    Some(0.5 * (lo + hi))
}

/// The lowest point near `start`, by Nelder and Mead's simplex, and the value
/// there. `f` may answer NaN or infinity where it has no value.
pub fn minimise(f: impl Fn(&[f64]) -> f64, start: &[f64], step: f64, rounds: usize) -> (Vec<f64>, f64) {
    let n = start.len();
    let at = |x: Vec<f64>| {
        let v = f(&x);
        (x, if v.is_nan() { f64::INFINITY } else { v })
    };
    let mut s: Vec<(Vec<f64>, f64)> = vec![at(start.to_vec())];
    for i in 0..n {
        let mut x = start.to_vec();
        x[i] += if x[i] == 0.0 { step } else { step * x[i].abs().max(1e-3) };
        s.push(at(x));
    }
    for _ in 0..rounds {
        s.sort_by(|a, b| a.1.total_cmp(&b.1));
        let wide = s[1..].iter().flat_map(|p| p.0.iter().zip(&s[0].0)).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        if (s[n].1 - s[0].1).abs() <= 1e-14 * (1.0 + s[0].1.abs()) && wide < 1e-9 {
            break;
        }
        let centre: Vec<f64> = (0..n).map(|j| s[..n].iter().map(|p| p.0[j]).sum::<f64>() / n as f64).collect();
        let towards = |k: f64| at(centre.iter().zip(&s[n].0).map(|(c, w)| c + k * (c - w)).collect());
        let turned = towards(1.0);
        if turned.1 < s[0].1 {
            let far = towards(2.0);
            s[n] = if far.1 < turned.1 { far } else { turned };
        } else if turned.1 < s[n - 1].1 {
            s[n] = turned;
        } else {
            let near = if turned.1 < s[n].1 { towards(0.5) } else { towards(-0.5) };
            if near.1 < s[n].1.min(turned.1) {
                s[n] = near;
            } else {
                let best = s[0].0.clone();
                for p in &mut s[1..] {
                    *p = at(p.0.iter().zip(&best).map(|(x, b)| b + 0.5 * (x - b)).collect());
                }
            }
        }
    }
    s.sort_by(|a, b| a.1.total_cmp(&b.1));
    s.swap_remove(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b}");
    }

    #[test]
    fn the_normal() {
        near(cdf(0.0), 0.5, 1e-16);
        near(cdf(1.96), 0.975_002_104_851_779_5, 1e-14);
        near(cdf(-6.0), 9.865_876_450_376_98e-10, 1e-22);
        near(cdf(5.0 + 1e-12) - cdf(5.0 - 1e-12), 0.0, 1e-14);
        assert_eq!((cdf(f64::INFINITY), cdf(f64::NEG_INFINITY)), (1.0, 0.0));
        near(inv_cdf(0.975), 1.959_963_984_540_054, 1e-12);
        for p in [1e-9, 0.01, 0.3, 0.5, 0.8, 0.999] {
            near(cdf(inv_cdf(p)), p, 1e-14);
        }
        assert!(inv_cdf(0.0) == f64::NEG_INFINITY && inv_cdf(1.5).is_nan());
    }

    #[test]
    fn chances_from_the_tables() {
        near(ln_gamma(0.5), PI.sqrt().ln(), 1e-13);
        near(ln_gamma(10.0), 362_880.0_f64.ln(), 1e-12);
        near(chi2_above(3.841_458_820_694_124, 1.0), 0.05, 1e-12);
        near(chi2_above(18.307_038, 10.0), 0.05, 1e-7);
        near(t_beyond(2.228_138_85, 10.0), 0.05, 1e-8);
        near(t_beyond(-2.228_138_85, 10.0), 0.05, 1e-8);
        // An F of 1 and v degrees is the square of a t of v.
        near(f_above(2.5 * 2.5, 1.0, 17.0), t_beyond(2.5, 17.0), 1e-13);
        near(f_above(3.325_834_53, 5.0, 10.0), 0.05, 1e-8);
    }

    #[test]
    fn moments_by_hand() {
        let x = [2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        near(mean(&x), 5.0, 1e-15);
        near(var(&x), 32.0 / 7.0, 1e-14);
        near(skew(&x), 5.25 / 8.0, 1e-14);
        near(excess_kurtosis(&x), 44.5 / 16.0 - 3.0, 1e-14);
        near(corr(&x, &x.map(|v| 3.0 - 2.0 * v)), -1.0, 1e-14);
        near(quantile(&x, 0.5), 4.5, 1e-15);
        near(quantile(&[1.0, 2.0, 3.0, 4.0], 0.1), 1.3, 1e-14);
        assert!(quantile(&[], 0.5).is_nan() && quantile(&[7.0], 0.9) == 7.0);
    }

    #[test]
    fn matrices() {
        // The first pivot is 0: rows must change places.
        let m = Mat::new(3, 3, |i, j| [[0.0, 2.0, 1.0], [1.0, 1.0, 0.0], [3.0, 0.0, 1.0]][i][j]);
        let x = m.solve(&[7.0, 3.0, 6.0]).unwrap();
        m.apply(&x).iter().zip([7.0, 3.0, 6.0]).for_each(|(a, b)| near(*a, b, 1e-13));
        let unit = m.mul(&m.inverse().unwrap());
        (0..9).for_each(|k| near(unit[(k / 3, k % 3)], f64::from(k % 4 == 0), 1e-14));
        assert!(Mat::new(2, 2, |_, j| j as f64 + 1.0).solve(&[1.0, 2.0]).is_none());

        let s = Mat::new(2, 2, |i, j| [[4.0, 2.0], [2.0, 3.0]][i][j]);
        let l = s.cholesky().unwrap();
        near(l[(1, 1)], 2.0_f64.sqrt(), 1e-15);
        assert_eq!((l[(0, 0)], l[(1, 0)], l[(0, 1)]), (2.0, 1.0, 0.0));
        assert!(Mat::new(2, 2, |i, j| if i == j { 1.0 } else { 2.0 }).cholesky().is_none());
    }

    #[test]
    fn eigenvectors_rebuild_the_matrix() {
        let m = Mat::new(4, 4, |i, j| 1.0 / (1.0 + i as f64 + j as f64) + f64::from(i == j));
        let (values, v) = m.eigen();
        assert!(values.windows(2).all(|w| w[0] >= w[1]));
        let back = v.mul(&Mat::new(4, 4, |i, j| if i == j { values[i] } else { 0.0 })).mul(&v.t());
        (0..16).for_each(|k| near(back[(k / 4, k % 4)], m[(k / 4, k % 4)], 1e-13));
        let (two, _) = Mat::new(2, 2, |i, j| if i == j { 2.0 } else { 1.0 }).eigen();
        near(two[0], 3.0, 1e-14);
        near(two[1], 1.0, 1e-14);
    }

    #[test]
    fn a_plane_is_found_again() {
        let x = Mat::new(12, 3, |i, j| [1.0, i as f64, ((i * 7) % 5) as f64][j]);
        let y: Vec<f64> = (0..12).map(|i| 2.0 - 0.5 * x[(i, 1)] + 3.0 * x[(i, 2)]).collect();
        let (b, inv) = least_squares(&x, &y).unwrap();
        b.iter().zip([2.0, -0.5, 3.0]).for_each(|(a, c)| near(*a, c, 1e-12));
        let whole = x.t().mul(&x).inverse().unwrap();
        (0..9).for_each(|k| near(inv[(k / 3, k % 3)], whole[(k / 3, k % 3)], 1e-12));
        let twice = Mat::new(12, 2, |i, j| (i * (j + 1)) as f64);
        assert!(least_squares(&twice, &y).is_none());
    }

    #[test]
    fn random_numbers_repeat_and_are_fair() {
        let draw = |seed| {
            let mut r = Rng::new(seed);
            (0..200_000).map(|_| r.normal()).collect::<Vec<_>>()
        };
        let x = draw(7);
        assert!(x[..50] == draw(7)[..50] && x[..50] != draw(8)[..50]);
        near(mean(&x), 0.0, 0.01);
        near(var(&x), 1.0, 0.02);
        near(excess_kurtosis(&x), 0.0, 0.05);
        let mut r = Rng::new(1);
        let mut seen = [0; 6];
        (0..60_000).for_each(|_| seen[r.below(6)] += 1);
        assert!(seen.iter().all(|n| (9_500..10_500).contains(n)), "{seen:?}");
    }

    #[test]
    fn roots_and_lowest_points() {
        near(root(|x| x.cos() - x, 0.0, 1.0).unwrap(), 0.739_085_133_215_160_7, 1e-13);
        near(root(|x| x.powi(3) - 8.0, 10.0, -10.0).unwrap(), 2.0, 1e-12);
        assert!(root(|x| x * x + 1.0, -1.0, 1.0).is_none());
        let (x, v) = minimise(|p| (1.0 - p[0]).powi(2) + 100.0 * (p[1] - p[0] * p[0]).powi(2), &[-1.2, 1.0], 0.1, 2_000);
        near(x[0], 1.0, 1e-5);
        near(x[1], 1.0, 1e-5);
        assert!(v < 1e-10);
        // No value left of 1: it must stay out.
        let (x, _) = minimise(|p| if p[0] < 1.0 { f64::NAN } else { p[0] }, &[3.0], 0.1, 500);
        near(x[0], 1.0, 1e-6);
    }
}
