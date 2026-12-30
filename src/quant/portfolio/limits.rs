//! The limits a portfolio must keep, and the programs that keep them.

use super::super::math::{dot, Mat};
use super::solver::{Program, Solution};
use serde::Deserialize;

/// Ids as a list, or as one text with commas, which is how a form gives them.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, expecting = "the assets of a group must be a list of ids, or ids with commas between them")]
pub enum Members {
    List(Vec<String>),
    Text(String),
}

impl Members {
    pub fn ids(&self) -> Vec<&str> {
        match self {
            Self::List(v) => v.iter().map(|s| s.as_str()).collect(),
            Self::Text(s) => s.split(',').map(str::trim).filter(|s| !s.is_empty()).collect(),
        }
    }
}

/// A group of assets that together stay between two weights.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    #[serde(default)]
    pub name: String,
    pub assets: Members,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub ids: Vec<String>,
    pub lower: Vec<f64>,
    pub upper: Vec<f64>,
    pub groups: Vec<(String, Vec<usize>, Option<f64>, Option<f64>)>,
    /// What the weights add up to.
    pub net: f64,
    /// The most that longs and shorts together may be.
    pub gross: Option<f64>,
    /// Betas that must cancel out.
    pub betas: Option<Vec<f64>>,
}

/// What a program is charged for besides its own aim.
#[derive(Debug, Clone)]
pub struct Extras {
    /// Added to every variance: L2 regularisation.
    pub l2: f64,
    /// Cost of a unit traded away from `current`.
    pub cost: f64,
    pub current: Vec<f64>,
}

/// One line g·w ≤ h, and the words for it.
type Line = (String, Vec<(usize, f64)>, f64);

pub fn percent(x: f64) -> String {
    let s = format!("{:.2}", x * 100.0);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{}%", if s == "-0" { "0" } else { s })
}

impl Limits {
    pub fn n(&self) -> usize {
        self.ids.len()
    }

    /// The limits as lines, "at most" and "exactly". Bounds that meet are one
    /// "exactly": the solver needs room between two "at most"s.
    fn lines(&self) -> (Vec<Line>, Vec<Line>) {
        let (mut most, mut exact) = (vec![], vec![]);
        let mut between = |name: &str, at: Vec<(usize, f64)>, lo: Option<f64>, hi: Option<f64>| {
            if let (Some(l), Some(h)) = (lo, hi) {
                if (h - l).abs() < 1e-12 {
                    exact.push((format!("{name} exactly {}", percent(h)), at, h));
                    return;
                }
            }
            if let Some(h) = hi {
                most.push((format!("{name} at most {}", percent(h)), at.clone(), h));
            }
            if let Some(l) = lo {
                most.push((format!("{name} at least {}", percent(l)), at.iter().map(|&(i, a)| (i, -a)).collect(), -l));
            }
        };
        for i in 0..self.n() {
            between(&self.ids[i], vec![(i, 1.0)], Some(self.lower[i]), Some(self.upper[i]));
        }
        for (name, members, lo, hi) in &self.groups {
            between(&format!("group {name}"), members.iter().map(|&i| (i, 1.0)).collect(), *lo, *hi);
        }
        exact.push((format!("weights that add up to {}", percent(self.net)), (0..self.n()).map(|i| (i, 1.0)).collect(), self.net));
        if let Some(b) = &self.betas {
            exact.push(("betas that cancel out".into(), b.iter().copied().enumerate().collect(), 0.0));
        }
        (most, exact)
    }

    /// Whether longs and shorts need to be counted apart.
    fn gross_matters(&self) -> bool {
        self.gross.is_some_and(|g| self.lower.iter().any(|l| *l < 0.0) && g < self.lower.iter().zip(&self.upper).map(|(l, h)| l.abs().max(h.abs())).sum())
    }

    /// lowest ½wᵀPw + qᵀw + charge·|w − current| within the limits.
    ///
    /// With `scaled` the weights are y/κ and κ, the last variable that is
    /// returned, is free: every limit g·w ≤ h turns into g·y − h·κ ≤ 0. That
    /// is what makes a ratio a quadratic problem (`Limits::best_ratio`).
    /// `charged` lists the variables that hold |w − current|.
    fn program(&self, p: &Mat, q: &[f64], charge: f64, extras: &Extras, scaled: bool) -> (Program, Option<usize>, Vec<usize>) {
        let n = self.n();
        let p = Mat::new(n, n, |i, j| p[(i, j)] + if i == j { extras.l2 } else { 0.0 });
        let mut prog = Program::new(p, q.to_vec());
        let kappa = scaled.then(|| prog.variable(0.0));
        // The line, with its limit moved to κ when there is one.
        let line = |at: &[(usize, f64)], h: f64| match kappa {
            Some(k) => (at.iter().copied().chain([(k, -h)]).collect::<Vec<_>>(), 0.0),
            None => (at.to_vec(), h),
        };
        let (most, exact) = self.lines();
        for (_, at, h) in &most {
            let (at, h) = line(at, *h);
            prog.at_most(at, h);
        }
        for (_, at, h) in &exact {
            let (at, h) = line(at, *h);
            prog.equal(at, h);
        }
        if let Some(k) = kappa {
            prog.at_most(vec![(k, -1.0)], 0.0);
        }
        // v ≥ |w − from|
        let away = |prog: &mut Program, i: usize, from: f64, cost: f64| {
            let v = prog.variable(cost);
            let (at, h) = line(&[(i, 1.0), (v, -1.0)], from);
            prog.at_most(at, h);
            let (at, h) = line(&[(i, -1.0), (v, -1.0)], -from);
            prog.at_most(at, h);
            v
        };
        if self.gross_matters() {
            let sizes: Vec<(usize, f64)> = (0..n).map(|i| (away(&mut prog, i, 0.0, 0.0), 1.0)).collect();
            let (at, h) = line(&sizes, self.gross.unwrap_or(0.0));
            prog.at_most(at, h);
        }
        let charged = if charge > 0.0 {
            (0..n).map(|i| away(&mut prog, i, extras.current[i], if scaled { 0.0 } else { charge })).collect()
        } else {
            vec![]
        };
        (prog, kappa, charged)
    }

    /// `Err` with the limits that shut each other out, when no weights keep
    /// them all.
    pub fn check(&self) -> Result<(), String> {
        for (i, id) in self.ids.iter().enumerate() {
            if self.lower[i] > self.upper[i] {
                return Err(format!("No portfolio fits: the lowest weight of {id}, {}, is above its highest, {}.", percent(self.lower[i]), percent(self.upper[i])));
            }
        }
        let (low, high): (f64, f64) = (self.lower.iter().sum(), self.upper.iter().sum());
        if low > self.net + 1e-9 {
            return Err(format!("No portfolio fits: the lowest weights already add up to {}, over the {} to invest.", percent(low), percent(self.net)));
        }
        if high < self.net - 1e-9 {
            return Err(format!("No portfolio fits: the highest weights add up to {} only, short of the {} to invest.", percent(high), percent(self.net)));
        }
        if self.gross.is_some_and(|g| g < self.net.abs() - 1e-9) {
            return Err(format!("No portfolio fits: longs and shorts together may be {} at most, less than the {} to invest.", percent(self.gross.unwrap_or(0.0)), percent(self.net)));
        }
        // How little must every "at most" give way for something to fit? Above
        // 0 nothing fits, and the limits with a price are the ones in the way.
        let n = self.n();
        let (most, exact) = self.lines();
        let mut prog = Program::new(Mat::zeros(0, 0), vec![0.0; n]);
        let slack = prog.variable(1.0);
        prog.at_most(vec![(slack, -1.0)], 1.0);
        for (_, at, h) in &most {
            prog.at_most(at.iter().copied().chain([(slack, -1.0)]).collect(), *h);
        }
        if self.gross_matters() {
            let mut all = vec![(slack, -1.0)];
            for i in 0..n {
                let v = prog.variable(0.0);
                prog.at_most(vec![(i, 1.0), (v, -1.0)], 0.0);
                prog.at_most(vec![(i, -1.0), (v, -1.0)], 0.0);
                all.push((v, 1.0));
            }
            prog.at_most(all, self.gross.unwrap_or(0.0));
        }
        for (_, at, h) in &exact {
            prog.equal(at.clone(), *h);
        }
        let s = prog.solve().map_err(|e| if e.contains("contradict") { "No portfolio fits: two of the exact limits contradict each other.".into() } else { e })?;
        if s.core[slack] <= 1e-7 {
            return Ok(());
        }
        let mut names: Vec<String> = most.iter().zip(&s.prices[1..]).filter(|p| *p.1 > 1e-4).map(|p| p.0 .0.clone()).collect();
        if self.gross_matters() && s.prices.last().is_some_and(|z| *z > 1e-4) {
            names.push(format!("longs and shorts together at most {}", percent(self.gross.unwrap_or(0.0))));
        }
        names.extend(exact.iter().map(|e| e.0.clone()));
        let more = names.len().saturating_sub(8);
        names.truncate(8);
        let rest = if more > 0 { format!(" and {more} more") } else { String::new() };
        Err(format!("No portfolio fits. These can't all hold: {}{rest}.", names.join("; ")))
    }

    /// Weights cleaned of the solver's last digits: inside the bounds, and 0
    /// where they are 0 but for rounding.
    fn clean(&self, w: &[f64]) -> Vec<f64> {
        w.iter().enumerate().map(|(i, &v)| {
            let v = v.max(self.lower[i]).min(self.upper[i]);
            if v.abs() < 1e-9 { 0.0 } else { v }
        }).collect()
    }

    /// The weights with the lowest ½wᵀPw + qᵀw + charge·|w − current|. `add`
    /// puts in what else the problem has.
    pub fn lowest(&self, p: &Mat, q: &[f64], charge: f64, extras: &Extras, add: impl FnOnce(&mut Program)) -> Result<Vec<f64>, String> {
        let (mut prog, _, _) = self.program(p, q, charge, extras, false);
        add(&mut prog);
        Ok(self.clean(&prog.solve()?.core[..self.n()]))
    }

    /// The highest gain·w − cost·|w − current|, and the weights that reach it.
    pub fn highest(&self, gain: &[f64], extras: &Extras, cost: f64) -> Result<(Vec<f64>, f64), String> {
        let free = Extras { l2: 0.0, ..extras.clone() };
        let q: Vec<f64> = gain.iter().map(|g| -g).collect();
        let w = self.lowest(&Mat::zeros(self.n(), self.n()), &q, cost, &free, |_| {})?;
        let paid: f64 = w.iter().zip(&extras.current).map(|(a, b)| cost * (a - b).abs()).sum();
        let v = dot(gain, &w) - paid;
        Ok((w, v))
    }

    /// The highest (gain·w − cost·|w − current|) / √(wᵀ(P + l2)w), after
    /// Charnes and Cooper (1962): fix the top of the fraction, let the scale
    /// of the weights go free, and only the bottom is left to make small.
    /// `None` when no weights bring a gain above 0.
    pub fn best_ratio(&self, p: &Mat, gain: &[f64], extras: &Extras) -> Result<Option<Vec<f64>>, String> {
        let top = self.highest(gain, extras, extras.cost)?.1;
        if top <= 1e-9 * gain.iter().fold(0.0_f64, |m, g| m.max(g.abs())) {
            return Ok(None);
        }
        let n = self.n();
        let (mut prog, kappa, charged) = self.program(p, &vec![0.0; n], extras.cost, extras, true);
        // Over the highest gain, so that κ is near 1.
        let line = gain.iter().enumerate().map(|(i, g)| (i, -g / top)).chain(charged.iter().map(|&v| (v, extras.cost / top)));
        prog.at_most(line.collect(), -1.0);
        let Solution { core, .. } = prog.solve()?;
        let k = core[kappa.unwrap_or(n)];
        if !(k > 1e-9) {
            return Err("The optimiser did not settle on an answer for this input.".into());
        }
        Ok(Some(self.clean(&core[..n].iter().map(|y| y / k).collect::<Vec<_>>())))
    }

    /// `w` itself if it keeps the limits, else the nearest weights that do.
    pub fn nearest(&self, w: &[f64], extras: &Extras) -> Result<(Vec<f64>, bool), String> {
        let (most, exact) = self.lines();
        let at = |l: &[(usize, f64)]| l.iter().map(|&(i, a)| a * w[i]).sum::<f64>();
        let kept = most.iter().all(|l| at(&l.1) <= l.2 + 1e-9)
            && exact.iter().all(|l| (at(&l.1) - l.2).abs() <= 1e-9)
            && self.gross.is_none_or(|g| w.iter().map(|v| v.abs()).sum::<f64>() <= g + 1e-9);
        if kept {
            return Ok((w.to_vec(), false));
        }
        let none = Extras { l2: 0.0, ..extras.clone() };
        let q: Vec<f64> = w.iter().map(|v| -v).collect();
        Ok((self.lowest(&Mat::eye(self.n()), &q, 0.0, &none, |_| {})?, true))
    }
}
