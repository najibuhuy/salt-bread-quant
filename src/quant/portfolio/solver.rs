//! One solver for every quadratic and linear problem of the module:
//!
//!   lowest ½·xᵀPx + qᵀx  with  A·x = b  and  G·x ≤ h
//!
//! by Mehrotra's predictor and corrector (1992), as set out for quadratic
//! problems in Nocedal and Wright, "Numerical Optimization", 16.6.
//!
//! The variables come in two parts. The core (weights and a few more) may be
//! tied together in any way. The tail (one or two for each day of history, for
//! CVaR, CDaR and semivariance) only to the core and to its nearest
//! neighbours. The tail is then eliminated first, so 5,000 days cost 5,000
//! small steps and not a matrix of 5,000 by 5,000.

use super::super::math::{dot, Mat};

/// core·x + tail·x ≤ h, as (place, factor) pairs.
#[derive(Debug, Clone)]
pub struct Row {
    pub core: Vec<(usize, f64)>,
    pub tail: Vec<(usize, f64)>,
    pub h: f64,
}

#[derive(Debug, Clone)]
pub struct Program {
    /// Curvature of the first `p.rows` core variables; the others have none.
    p: Mat,
    q: Vec<f64>,
    /// Curvature and slope of the tail.
    tail_p: Vec<f64>,
    tail_q: Vec<f64>,
    /// How far apart two tail variables of one row may stand.
    band: usize,
    eq: Vec<(Vec<(usize, f64)>, f64)>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone)]
pub struct Solution {
    pub core: Vec<f64>,
    /// Only the tests look at it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub tail: Vec<f64>,
    /// The price of each row of `rows`: 0 where it doesn't bind.
    pub prices: Vec<f64>,
}

fn pairs_dot(pairs: &[(usize, f64)], x: &[f64]) -> f64 {
    pairs.iter().map(|&(i, a)| a * x[i]).sum()
}

fn biggest(x: &[f64]) -> f64 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

/// The lower L of a matrix whose lower half is given by rows. The same as
/// `Mat::cholesky`, but by whole lines at a time: this is where the time goes.
fn cholesky(mut a: Vec<f64>, n: usize) -> Option<Mat> {
    for i in 0..n {
        let (above, line) = a.split_at_mut(i * n);
        for j in 0..i {
            line[j] = (line[j] - dot(&line[..j], &above[j * n..j * n + j])) / above[j * n + j];
        }
        let left = line[i] - dot(&line[..i], &line[..i]);
        if !(left > 0.0) {
            return None;
        }
        line[i] = left.sqrt();
    }
    Some(Mat::new(n, n, |i, j| if j <= i { a[i * n + j] } else { 0.0 }))
}

/// L·Lᵀ·x = b
fn cholesky_solve(l: &Mat, b: &[f64]) -> Vec<f64> {
    let n = l.rows;
    let mut x = b.to_vec();
    for i in 0..n {
        x[i] = (x[i] - dot(&l.row(i)[..i], &x[..i])) / l[(i, i)];
    }
    for i in (0..n).rev() {
        x[i] /= l[(i, i)];
        let v = x[i];
        l.row(i)[..i].iter().zip(&mut x[..i]).for_each(|(a, y)| *y -= a * v);
    }
    x
}

/// The Newton matrix P + Gᵀ·D·G, factored with the tail first.
struct Factor {
    n: usize,
    band: usize,
    /// Lower band of the tail's factor: row k holds L[k][k − o] at o.
    l: Vec<f64>,
    /// L⁻¹ times the block between tail and core, by rows.
    w: Vec<f64>,
    core: Mat,
}

impl Factor {
    fn new(prog: &Program, d: &[f64], ridge: f64) -> Option<Self> {
        let (n, m, width) = (prog.q.len(), prog.tail_q.len(), prog.band + 1);
        // Only the lower half is filled in, line by line so that it is quick.
        let mut cc = vec![0.0; n * n];
        let add = |cc: &mut [f64], line: &[f64], f: f64| {
            for i in (0..n).filter(|&i| line[i] != 0.0) {
                let v = f * line[i];
                cc[i * n..=i * n + i].iter_mut().zip(line).for_each(|(a, b)| *a += v * b);
            }
        };
        (0..prog.p.rows).for_each(|i| (0..=i).for_each(|j| cc[i * n + j] = prog.p[(i, j)]));
        let mut full = vec![0.0; n];
        let mut l = vec![0.0; m * width];
        let mut w = vec![0.0; m * n];
        (0..m).for_each(|k| l[k * width] = prog.tail_p[k]);
        for (row, &d) in prog.rows.iter().zip(d) {
            row.core.iter().for_each(|&(i, a)| full[i] += a);
            add(&mut cc, &full, d);
            row.core.iter().for_each(|&(i, _)| full[i] = 0.0);
            for &(k, a) in &row.tail {
                row.tail.iter().filter(|t| t.0 <= k).for_each(|&(j, b)| l[k * width + k - j] += d * a * b);
                let line = &mut w[k * n..(k + 1) * n];
                row.core.iter().for_each(|&(j, b)| line[j] += d * a * b);
            }
        }
        // What is left on the diagonal may be rounding alone, so a ridge is
        // measured against what was there before the tail was taken out.
        let was: Vec<f64> = (0..n).map(|i| cc[i * n + i]).collect();
        for k in 0..m {
            for j in k.saturating_sub(prog.band)..=k {
                let known: f64 = (k.saturating_sub(prog.band)..j).map(|i| l[k * width + k - i] * l[j * width + j - i]).sum();
                let v = l[k * width + k - j] - known;
                if j < k {
                    l[k * width + k - j] = v / l[j * width];
                } else if v > 0.0 {
                    l[k * width] = v.sqrt();
                } else {
                    return None;
                }
            }
            let (before, line) = w.split_at_mut(k * n);
            let line = &mut line[..n];
            for i in k.saturating_sub(prog.band)..k {
                let f = l[k * width + k - i];
                line.iter_mut().zip(&before[i * n..(i + 1) * n]).for_each(|(a, b)| *a -= f * b);
            }
            line.iter_mut().for_each(|a| *a /= l[k * width]);
            add(&mut cc, line, -1.0);
        }
        (0..n).for_each(|i| cc[i * n + i] += ridge * (1e-12 + was[i]));
        let core = cholesky(cc, n)?;
        Some(Self { n, band: prog.band, l, w, core })
    }

    /// The step for a right side given by core and tail.
    fn solve(&self, core: &[f64], tail: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let (n, m, width) = (self.n, tail.len(), self.band + 1);
        let mut t = tail.to_vec();
        let mut c = core.to_vec();
        for k in 0..m {
            let known: f64 = (k.saturating_sub(self.band)..k).map(|i| self.l[k * width + k - i] * t[i]).sum();
            t[k] = (t[k] - known) / self.l[k * width];
            c.iter_mut().zip(&self.w[k * n..(k + 1) * n]).for_each(|(a, b)| *a -= b * t[k]);
        }
        let c = cholesky_solve(&self.core, &c);
        for k in 0..m {
            t[k] -= dot(&self.w[k * n..(k + 1) * n], &c);
        }
        for k in (0..m).rev() {
            t[k] /= self.l[k * width];
            for i in k.saturating_sub(self.band)..k {
                t[i] -= self.l[k * width + k - i] * t[k];
            }
        }
        (c, t)
    }
}

impl Program {
    pub fn new(p: Mat, q: Vec<f64>) -> Self {
        assert!(p.rows <= q.len());
        Self { p, q, tail_p: vec![], tail_q: vec![], band: 0, eq: vec![], rows: vec![] }
    }

    /// One more core variable, with its slope.
    pub fn variable(&mut self, cost: f64) -> usize {
        self.q.push(cost);
        self.q.len() - 1
    }

    /// Gives the program its tail; rows of it may span `band` neighbours.
    pub fn tail(&mut self, p: Vec<f64>, q: Vec<f64>, band: usize) {
        (self.tail_p, self.tail_q, self.band) = (p, q, band);
    }

    pub fn at_most(&mut self, core: Vec<(usize, f64)>, h: f64) {
        self.rows.push(Row { core, tail: vec![], h });
    }

    pub fn with_tail(&mut self, core: Vec<(usize, f64)>, tail: Vec<(usize, f64)>, h: f64) {
        self.rows.push(Row { core, tail, h });
    }

    pub fn equal(&mut self, core: Vec<(usize, f64)>, b: f64) {
        self.eq.push((core, b));
    }

    /// The equalities as full lines of length 1, without those the others
    /// already say; `None` when two of them contradict each other.
    fn equalities(&self) -> Option<Vec<(Vec<f64>, f64)>> {
        let mut out: Vec<(Vec<f64>, f64)> = vec![];
        for (pairs, b) in &self.eq {
            let mut line = vec![0.0; self.q.len()];
            pairs.iter().for_each(|&(i, a)| line[i] += a);
            let size = dot(&line, &line).sqrt();
            let mut b = *b;
            for _ in 0..2 {
                for (u, c) in &out {
                    let f = dot(u, &line);
                    line.iter_mut().zip(u).for_each(|(x, y)| *x -= f * y);
                    b -= f * c;
                }
            }
            let left = dot(&line, &line).sqrt();
            if left > 1e-10 * size {
                line.iter_mut().for_each(|x| *x /= left);
                out.push((line, b / left));
            } else if b.abs() > 1e-8 * (1.0 + size) {
                return None;
            }
        }
        Some(out)
    }

    /// Px + q, and the value ½xᵀPx + qᵀx.
    fn slope(&self, core: &[f64], tail: &[f64]) -> (Vec<f64>, Vec<f64>, f64) {
        let k = self.p.rows;
        let px = self.p.apply(&core[..k]);
        let mut value = 0.5 * dot(&px, &core[..k]) + dot(&self.q, core);
        let mut c = self.q.clone();
        c.iter_mut().zip(&px).for_each(|(a, b)| *a += b);
        let t = (0..tail.len())
            .map(|i| {
                value += (0.5 * self.tail_p[i] * tail[i] + self.tail_q[i]) * tail[i];
                self.tail_p[i] * tail[i] + self.tail_q[i]
            })
            .collect();
        (c, t, value)
    }

    /// Adds Gᵀ·v to the two parts.
    fn add_rows(&self, v: &[f64], core: &mut [f64], tail: &mut [f64]) {
        for (row, &v) in self.rows.iter().zip(v) {
            row.core.iter().for_each(|&(i, a)| core[i] += a * v);
            row.tail.iter().for_each(|&(i, a)| tail[i] += a * v);
        }
    }

    fn rows_at(&self, core: &[f64], tail: &[f64]) -> Vec<f64> {
        self.rows.iter().map(|r| pairs_dot(&r.core, core) + pairs_dot(&r.tail, tail)).collect()
    }

    /// The best point. The caller makes sure that there is one: `Err` here
    /// means that the search didn't settle, not that nothing fits.
    pub fn solve(&self) -> Result<Solution, String> {
        // A slope and curvature of about 1 let one set of tolerances do.
        let flat: Vec<f64> = (0..self.p.rows).flat_map(|i| self.p.row(i).to_vec()).collect();
        let size = [&flat, &self.q, &self.tail_p, &self.tail_q].iter().fold(0.0_f64, |m, x| m.max(biggest(x)));
        if !size.is_finite() {
            return Err("The numbers of this problem are too large to solve.".into());
        }
        let mut prog = self.clone();
        if size > 0.0 {
            prog.p = Mat::new(self.p.rows, self.p.cols, |i, j| self.p[(i, j)] / size);
            [&mut prog.q, &mut prog.tail_p, &mut prog.tail_q].into_iter().for_each(|x| x.iter_mut().for_each(|v| *v /= size));
        }
        let mut s = prog.search()?;
        s.prices.iter_mut().for_each(|z| *z *= if size > 0.0 { size } else { 1.0 });
        Ok(s)
    }

    fn factor(&self, d: &[f64]) -> Option<Factor> {
        [0.0, 1e-13, 1e-11, 1e-9, 1e-7].iter().find_map(|&ridge| Factor::new(self, d, ridge))
    }

    fn search(&self) -> Result<Solution, String> {
        let stuck = || "The optimiser did not settle on an answer for this input.".to_string();
        let eq = self.equalities().ok_or("Two of the limits contradict each other.")?;
        let (n, t, m) = (self.q.len(), self.tail_q.len(), self.rows.len());
        // The step for the right sides −rd, −rp, −rg − (what the slacks ask).
        // H·dx + Aᵀ·dy = r and A·dx = −rp, by way of A·H⁻¹·Aᵀ.
        let newton = |f: &Factor, ha: &[(Vec<f64>, Vec<f64>)], sc: &Option<Mat>, rc: &[f64], rt: &[f64], rp: &[f64]| {
            let (mut c, mut tl) = f.solve(rc, rt);
            let mut dy = vec![0.0; eq.len()];
            if let Some(l) = sc {
                let b: Vec<f64> = eq.iter().zip(rp).map(|(e, r)| dot(&e.0, &c) + r).collect();
                dy = cholesky_solve(l, &b);
                for (h, y) in ha.iter().zip(&dy) {
                    c.iter_mut().zip(&h.0).for_each(|(a, b)| *a -= y * b);
                    tl.iter_mut().zip(&h.1).for_each(|(a, b)| *a -= y * b);
                }
            }
            (c, tl, dy)
        };
        let prepare = |d: &[f64]| -> Option<(Factor, Vec<(Vec<f64>, Vec<f64>)>, Option<Mat>)> {
            let f = self.factor(d)?;
            let zero = vec![0.0; t];
            let ha: Vec<_> = eq.iter().map(|e| f.solve(&e.0, &zero)).collect();
            let sc = if eq.is_empty() {
                None
            } else {
                Some(Mat::new(eq.len(), eq.len(), |i, j| dot(&eq[i].0, &ha[j].0)).cholesky()?)
            };
            Some((f, ha, sc))
        };

        // Start where the slacks' squares are least, then push slacks and
        // prices above 0 (Vandenberghe 2010, 5.3).
        let h: Vec<f64> = self.rows.iter().map(|r| r.h).collect();
        let (f, ha, sc) = prepare(&vec![1.0; m]).ok_or_else(stuck)?;
        let (mut rc, mut rt): (Vec<f64>, Vec<f64>) = (self.q.iter().map(|v| -v).collect(), self.tail_q.iter().map(|v| -v).collect());
        self.add_rows(&h, &mut rc, &mut rt);
        let (mut x, mut xt, mut y) = newton(&f, &ha, &sc, &rc, &rt, &eq.iter().map(|e| -e.1).collect::<Vec<_>>());
        let gx = self.rows_at(&x, &xt);
        let raise = |v: Vec<f64>| {
            let low = v.iter().fold(f64::INFINITY, |m, a| m.min(*a));
            let up = if low > 1e-8 { 0.0 } else { 1.0 - low };
            v.into_iter().map(|a| a + up).collect::<Vec<f64>>()
        };
        let mut s = raise(h.iter().zip(&gx).map(|(a, b)| a - b).collect());
        let mut z = raise(gx.iter().zip(&h).map(|(a, b)| a - b).collect());

        let (scale_h, scale_q) = (1.0 + biggest(&h), 1.0 + biggest(&self.q).max(biggest(&self.tail_q)));
        let (mut best, mut best_at, mut found) = (f64::INFINITY, 0, None);
        for round in 0..120 {
            let (mut dc, mut dt, value) = self.slope(&x, &xt);
            self.add_rows(&z, &mut dc, &mut dt);
            eq.iter().zip(&y).for_each(|(e, v)| dc.iter_mut().zip(&e.0).for_each(|(a, b)| *a += v * b));
            let rp: Vec<f64> = eq.iter().map(|e| dot(&e.0, &x) - e.1).collect();
            let gx = self.rows_at(&x, &xt);
            let rg: Vec<f64> = (0..m).map(|i| gx[i] + s[i] - h[i]).collect();
            let gap = dot(&s, &z);
            let off = (biggest(&rp).max(biggest(&rg)) / scale_h)
                .max(biggest(&dc).max(biggest(&dt)) / scale_q)
                .max(gap / (1.0 + value.abs()));
            if !off.is_finite() {
                break;
            }
            if off < best {
                (best, best_at, found) = (off, round, Some((x.clone(), xt.clone(), z.clone())));
            }
            // Past the last useful digit steps go nowhere; near the answer two
            // of them are enough to tell.
            if off < 1e-13 || round > best_at + if best < 1e-8 { 2 } else { 8 } {
                break;
            }
            let d: Vec<f64> = z.iter().zip(&s).map(|(a, b)| a / b).collect();
            let Some((f, ha, sc)) = prepare(&d) else { break };
            // The step for S·dz + Z·ds = −c.
            let step = |c: &[f64]| {
                let v: Vec<f64> = (0..m).map(|i| (c[i] - z[i] * rg[i]) / s[i]).collect();
                let (mut rc, mut rt): (Vec<f64>, Vec<f64>) = (dc.iter().map(|a| -a).collect(), dt.iter().map(|a| -a).collect());
                self.add_rows(&v, &mut rc, &mut rt);
                let (dx, dxt, dy) = newton(&f, &ha, &sc, &rc, &rt, &rp);
                let ds: Vec<f64> = self.rows_at(&dx, &dxt).iter().zip(&rg).map(|(a, b)| -a - b).collect();
                let dz: Vec<f64> = (0..m).map(|i| (-c[i] - z[i] * ds[i]) / s[i]).collect();
                (dx, dxt, dy, ds, dz)
            };
            let room = |ds: &[f64], dz: &[f64]| {
                let far = |v: &[f64], dv: &[f64]| v.iter().zip(dv).filter(|p| *p.1 < 0.0).map(|(a, b)| -a / b).fold(f64::INFINITY, f64::min);
                far(&s, ds).min(far(&z, dz))
            };
            let long = |ds: &[f64], dz: &[f64]| (0.995 * room(ds, dz)).min(1.0);
            let gap_after = |a: f64, ds: &[f64], dz: &[f64]| (0..m).map(|i| (s[i] + a * ds[i]) * (z[i] + a * dz[i])).sum::<f64>();
            let plain: Vec<f64> = s.iter().zip(&z).map(|(a, b)| a * b).collect();
            let mut c = plain.clone();
            if m > 0 {
                let (_, _, _, ds, dz) = step(&c);
                let a = room(&ds, &dz).min(1.0);
                let centre = (gap_after(a, &ds, &dz) / gap).clamp(0.0, 1.0).powi(3) * gap / m as f64;
                (0..m).for_each(|i| c[i] += ds[i] * dz[i] - centre);
            }
            let mut all = step(&c);
            let mut a = long(&all.3, &all.4);
            if m > 0 && gap_after(a, &all.3, &all.4) > gap {
                // The corrector can go round in circles (Cartis 2009). A plain
                // step half way to the centre gets out of them: along it the
                // gap is gap·(1 − a/2) + a²·ds·dz, and it stops where that is
                // lowest.
                all = step(&plain.iter().map(|v| v - 0.5 * gap / m as f64).collect::<Vec<_>>());
                let bend = dot(&all.3, &all.4);
                a = long(&all.3, &all.4).min(if bend > 0.0 { 0.25 * gap / bend } else { 1.0 });
            }
            let (dx, dxt, dy, ds, dz) = all;
            let go = |v: &mut [f64], dv: &[f64]| v.iter_mut().zip(dv).for_each(|(p, q)| *p += a * q);
            go(&mut x, &dx);
            go(&mut xt, &dxt);
            go(&mut y, &dy);
            go(&mut s, &ds);
            go(&mut z, &dz);
        }
        match found {
            Some((core, tail, prices)) if best < 1e-7 => {
                debug_assert!(core.len() == n);
                Ok(Solution { core, tail, prices })
            }
            _ => Err(stuck()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b}");
    }

    #[test]
    fn a_quadratic_by_hand() {
        // Nocedal and Wright, example 16.4: (x − 1)² + (y − 2.5)² is least at
        // (1.4, 1.7) under these five limits.
        let mut p = Program::new(Mat::new(2, 2, |i, j| if i == j { 2.0 } else { 0.0 }), vec![-2.0, -5.0]);
        p.at_most(vec![(0, -1.0), (1, 2.0)], 2.0);
        p.at_most(vec![(0, 1.0), (1, 2.0)], 6.0);
        p.at_most(vec![(0, 1.0), (1, -2.0)], 2.0);
        p.at_most(vec![(0, -1.0)], 0.0);
        p.at_most(vec![(1, -1.0)], 0.0);
        let s = p.solve().unwrap();
        near(s.core[0], 1.4, 1e-9);
        near(s.core[1], 1.7, 1e-9);
        // Only the first limit binds: slope (0.8, −1.6) = −price·(−1, 2).
        near(s.prices[0], 0.8, 1e-8);
        assert!(s.prices[1..].iter().all(|z| *z < 1e-8));
    }

    #[test]
    fn a_linear_problem_by_hand() {
        // Highest 3x + 5y with x ≤ 4, 2y ≤ 12, 3x + 2y ≤ 18: Hillier and
        // Lieberman's first example, best at (2, 6).
        let mut p = Program::new(Mat::zeros(0, 0), vec![-3.0, -5.0]);
        p.at_most(vec![(0, 1.0)], 4.0);
        p.at_most(vec![(1, 2.0)], 12.0);
        p.at_most(vec![(0, 3.0), (1, 2.0)], 18.0);
        p.at_most(vec![(0, -1.0)], 0.0);
        p.at_most(vec![(1, -1.0)], 0.0);
        let s = p.solve().unwrap();
        near(s.core[0], 2.0, 1e-9);
        near(s.core[1], 6.0, 1e-9);
        // Its dual prices, from the same book: 0, 3/2, 1.
        [0.0, 1.5, 1.0].iter().zip(&s.prices).for_each(|(a, b)| near(*b, *a, 1e-8));
    }

    #[test]
    fn a_tail_gives_what_the_core_gives() {
        // The same problem twice: the slacks once in the core, once in a
        // banded tail. Nothing else may differ.
        let rows = |k: usize| vec![(0, (k as f64 * 1.7).sin()), (1, (k as f64 * 0.9).cos())];
        let build = |tail: bool| {
            let mut p = Program::new(Mat::eye(2), vec![0.3, -0.2]);
            p.equal(vec![(0, 1.0), (1, 1.0)], 1.0);
            let k = 6;
            if tail {
                p.tail(vec![0.5; k], vec![1.0; k], 1);
            } else {
                let mut wide = Mat::zeros(2 + k, 2 + k);
                (0..2 + k).for_each(|i| wide[(i, i)] = if i < 2 { 1.0 } else { 0.5 });
                p.p = wide;
                for _ in 0..k {
                    p.variable(1.0);
                }
            }
            for i in 0..k {
                let own = |list: Vec<(usize, f64)>, core: Vec<(usize, f64)>, h: f64, p: &mut Program| {
                    if tail {
                        p.with_tail(core, list, h);
                    } else {
                        let moved = list.into_iter().map(|(j, a)| (j + 2, a));
                        p.at_most(core.into_iter().chain(moved).collect(), h);
                    }
                };
                own(vec![(i, -1.0)], rows(i), 0.1, &mut p);
                own(vec![(i, -1.0)], vec![], 0.0, &mut p);
                if i > 0 {
                    own(vec![(i - 1, 1.0), (i, -1.0)], vec![], 0.0, &mut p);
                }
            }
            p.solve().unwrap()
        };
        let (a, b) = (build(true), build(false));
        (0..2).for_each(|i| near(a.core[i], b.core[i], 1e-9));
        (0..6).for_each(|i| near(a.tail[i], b.core[2 + i], 1e-9));
    }

    #[test]
    fn it_does_not_go_round_in_circles() {
        // Found by trying random portfolios: with these numbers the corrector
        // alone jumps between two points for ever. Lowest variance, the first
        // weight between 0.4203 and 0.6087.
        let m = [[0.06847, 0.0162, -0.00079], [0.0162, 0.1695, 0.02427], [-0.00079, 0.02427, 0.09261]];
        let mut p = Program::new(Mat::new(3, 3, |i, j| m[i][j]), vec![0.0; 3]);
        p.equal((0..3).map(|i| (i, 1.0)).collect(), 1.0);
        for i in 0..3 {
            p.at_most(vec![(i, 1.0)], 0.94165);
            p.at_most(vec![(i, -1.0)], 0.0);
        }
        p.at_most(vec![(0, 1.0)], 0.60866);
        p.at_most(vec![(0, -1.0)], -0.4203);
        let s = p.solve().unwrap();
        // No limit binds, so the slopes of all three are the same.
        let slope = p.p.apply(&s.core);
        assert!(s.prices.iter().all(|z| *z < 1e-9));
        (1..3).for_each(|i| near(slope[i], slope[0], 1e-10));
        near(s.core.iter().sum(), 1.0, 1e-12);
    }

    #[test]
    fn equalities_said_twice_or_against_each_other() {
        let mut p = Program::new(Mat::eye(2), vec![0.0, 0.0]);
        p.equal(vec![(0, 1.0), (1, 1.0)], 1.0);
        p.equal(vec![(0, 2.0), (1, 2.0)], 2.0);
        let s = p.solve().unwrap();
        near(s.core[0], 0.5, 1e-12);
        p.equal(vec![(0, 1.0), (1, 1.0)], 1.5);
        assert!(p.solve().unwrap_err().contains("contradict"));
    }
}
