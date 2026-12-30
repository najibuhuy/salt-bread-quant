//! The learners: neighbours, naive Bayes, a tree, a forest, boosted trees, a
//! linear rule and a small neural network. Each gives the chance of a rise, or
//! the return to expect. Rows come scaled.

use super::super::math::*;
use super::regression::{elastic_net, logistic, Linear};
use super::util::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Neighbours,
    Bayes,
    Tree,
    Forest,
    Boosted,
    Linear,
    Network,
}

pub const KINDS: [(&str, &str, Kind); 7] = [
    ("nearest_neighbours", "Nearest neighbours", Kind::Neighbours),
    ("naive_bayes", "Naive Bayes", Kind::Bayes),
    ("decision_tree", "Decision tree", Kind::Tree),
    ("random_forest", "Random forest", Kind::Forest),
    ("boosted_trees", "Boosted trees", Kind::Boosted),
    ("linear", "Linear rule", Kind::Linear),
    ("neural_network", "Small neural network", Kind::Network),
];

#[derive(Debug, Clone, Copy)]
pub struct Setup {
    /// Whether the answers are 0 and 1.
    pub classes: bool,
    pub trees: usize,
    pub depth: usize,
    /// 0 for the root of the number of rows.
    pub neighbours: usize,
    pub seed: u64,
}

pub enum Fitted {
    Neighbours { rows: Vec<Vec<f64>>, y: Vec<f64>, k: usize, base: f64 },
    Bayes { prior: f64, mean: [Vec<f64>; 2], var: [Vec<f64>; 2] },
    /// What to start from, what each tree adds, and whether the sum is a logit.
    Trees { base: f64, share: f64, trees: Vec<Tree>, logit: bool },
    Linear { rule: Linear, logit: bool },
    Network(Network),
}

pub fn fit(kind: Kind, rows: &[Vec<f64>], y: &[f64], s: &Setup) -> Res<Fitted> {
    need(rows.len(), 20, "a learner")?;
    moves(y, "the answer in the training rows")?;
    in_time()?;
    let n = rows.len();
    let base = mean(y);
    let mut rng = Rng::new(s.seed);
    Ok(match kind {
        Kind::Neighbours => {
            let k = if s.neighbours == 0 { (n as f64).sqrt() as usize } else { s.neighbours };
            Fitted::Neighbours { rows: rows.to_vec(), y: y.to_vec(), k: k.clamp(1, n), base }
        }
        Kind::Bayes => {
            if !s.classes {
                return Err("naive Bayes tells rises from falls; it has no answer for a return".into());
            }
            let of = |c: f64| {
                let own: Vec<&Vec<f64>> = rows.iter().zip(y).filter(|(_, v)| **v == c).map(|(r, _)| r).collect();
                let column = |j: usize| own.iter().map(|r| r[j]).collect::<Vec<_>>();
                // A floor, or a column that stood still would rule alone.
                (0..rows[0].len()).map(|j| { let c = column(j); (mean(&c), autocov(&c, 0).max(1e-3)) }).unzip::<_, _, Vec<_>, Vec<_>>()
            };
            let ((m0, v0), (m1, v1)) = (of(0.0), of(1.0));
            Fitted::Bayes { prior: base, mean: [m0, m1], var: [v0, v1] }
        }
        Kind::Tree | Kind::Forest => {
            let cuts = Cuts::new(rows);
            let g: Vec<f64> = y.iter().map(|v| v - base).collect();
            let h = vec![1.0; n];
            let wide = rows[0].len();
            let forest = kind == Kind::Forest;
            let g_ = Growth {
                depth: s.depth,
                least: (n / 100).max(5) as f64,
                // Breiman's (2001) advice: the root of the columns for classes, a third for numbers.
                tried: if !forest { wide } else if s.classes { (wide as f64).sqrt().ceil() as usize } else { wide.div_ceil(3) },
                // Shrinks a leaf a little to the average, so none is ever sure.
                hold: 1.0,
            };
            let count = if forest { s.trees } else { 1 };
            let trees = (0..count)
                .map(|_| {
                    in_time()?;
                    let own = if forest { (0..n).map(|_| rng.below(n)).collect() } else { (0..n).collect() };
                    Ok(cuts.grow(&g, &h, own, &g_, &mut rng))
                })
                .collect::<Res<_>>()?;
            Fitted::Trees { base, share: 1.0 / count as f64, trees, logit: false }
        }
        Kind::Boosted => {
            // Friedman (2001) with Newton's leaves, each tree on half the rows (2002).
            const RATE: f64 = 0.05;
            let cuts = Cuts::new(rows);
            let start = if s.classes { logit(base) } else { base };
            let mut now = vec![start; n];
            let g_ = Growth { depth: s.depth.min(3), least: (n / 100).max(5) as f64, tried: rows[0].len(), hold: 1.0 };
            let mut all: Vec<usize> = (0..n).collect();
            let trees = (0..s.trees)
                .map(|_| {
                    in_time()?;
                    let p: Vec<f64> = now.iter().map(|v| if s.classes { sigmoid(*v) } else { *v }).collect();
                    let g: Vec<f64> = y.iter().zip(&p).map(|(y, p)| y - p).collect();
                    let h: Vec<f64> = p.iter().map(|p| if s.classes { p * (1.0 - p) } else { 1.0 }).collect();
                    shuffle(&mut all, &mut rng);
                    let tree = cuts.grow(&g, &h, all[..n.div_ceil(2)].to_vec(), &g_, &mut rng);
                    now.iter_mut().zip(rows).for_each(|(v, r)| *v += RATE * tree.at(r));
                    Ok(tree)
                })
                .collect::<Res<_>>()?;
            Fitted::Trees { base: start, share: RATE, trees, logit: s.classes }
        }
        Kind::Linear => {
            if s.classes {
                let x = Mat::new(n, rows[0].len() + 1, |i, j| if j == 0 { 1.0 } else { rows[i][j - 1] });
                // Held back by a hundredth of the rows: columns here are near copies of one another.
                let f = logistic(&x, y, 1.0 + n as f64 / 100.0)?;
                Fitted::Linear { rule: Linear { constant: f.b[0], weights: f.b[1..].to_vec() }, logit: true }
            } else {
                let x: Vec<Vec<f64>> = (0..rows[0].len()).map(|j| rows.iter().map(|r| r[j]).collect()).collect();
                Fitted::Linear { rule: elastic_net(&x, y, 0.0, &[0.1]).remove(0), logit: false }
            }
        }
        Kind::Network => Fitted::Network(Network::fit(rows, y, s, &mut rng)),
    })
}

impl Fitted {
    pub fn at(&self, row: &[f64]) -> f64 {
        match self {
            Fitted::Neighbours { rows, y, k, base } => {
                let mut near: Vec<(f64, f64)> =
                    rows.iter().zip(y).map(|(r, y)| (r.iter().zip(row).map(|(a, b)| (a - b) * (a - b)).sum(), *y)).collect();
                near.select_nth_unstable_by(k - 1, |a, b| a.0.total_cmp(&b.0));
                (near[..*k].iter().map(|v| v.1).sum::<f64>() + base) / (*k as f64 + 1.0)
            }
            Fitted::Bayes { prior, mean, var } => {
                let l = |c: usize| -> f64 { row.iter().zip(&mean[c]).zip(&var[c]).map(|((x, m), v)| -0.5 * (v.ln() + (x - m).powi(2) / v)).sum() };
                sigmoid(logit(*prior) + l(1) - l(0))
            }
            Fitted::Trees { base, share, trees, logit } => {
                let v = base + share * trees.iter().map(|t| t.at(row)).sum::<f64>();
                if *logit { sigmoid(v) } else { v }
            }
            Fitted::Linear { rule, logit } => {
                let v = rule.at(row.iter().copied());
                if *logit { sigmoid(v) } else { v }
            }
            Fitted::Network(n) => n.at(row),
        }
    }
}

// ---- trees -----------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Node {
    /// `usize::MAX` for a leaf.
    column: usize,
    cut: f64,
    left: usize,
    value: f64,
}

#[derive(Debug, Clone)]
pub struct Tree(Vec<Node>);

impl Tree {
    pub fn at(&self, row: &[f64]) -> f64 {
        let mut n = &self.0[0];
        while n.column != usize::MAX {
            n = &self.0[n.left + usize::from(row[n.column] > n.cut)];
        }
        n.value
    }
}

struct Growth {
    depth: usize,
    /// Fewest rows in a leaf.
    least: f64,
    /// Columns tried at each split.
    tried: usize,
    /// Weight that holds a leaf at 0.
    hold: f64,
}

/// Most places to cut a column.
const BINS: usize = 32;

/// Columns brought to a few places each, so that a split is found by one pass
/// over the rows, not by sorting them (Ke et al., 2017). The places come from
/// the training rows alone.
struct Cuts {
    places: Vec<Vec<f64>>,
    codes: Vec<Vec<u8>>,
}

impl Cuts {
    fn new(rows: &[Vec<f64>]) -> Self {
        let (places, codes) = (0..rows[0].len())
            .map(|j| {
                let mut v: Vec<f64> = rows.iter().map(|r| r[j]).collect();
                v.sort_by(f64::total_cmp);
                let mut p: Vec<f64> = (1..BINS)
                    .map(|i| i * v.len() / BINS)
                    .filter(|&i| i > 0 && v[i] > v[i - 1])
                    .map(|i| 0.5 * (v[i] + v[i - 1]))
                    .collect();
                p.dedup();
                // A column of few values may change nowhere near those places.
                if p.len() < BINS / 4 {
                    let mut few = v.clone();
                    few.dedup();
                    if few.len() <= BINS {
                        p = few.windows(2).map(|w| 0.5 * (w[0] + w[1])).collect();
                    }
                }
                let codes = rows.iter().map(|r| p.partition_point(|c| *c < r[j]) as u8).collect();
                (p, codes)
            })
            .unzip();
        Self { places, codes }
    }

    /// Splits where Σg²/Σh gains most, which for plain answers is where their
    /// spread falls most (Breiman et al., 1984; Chen and Guestrin, 2016).
    fn grow(&self, g: &[f64], h: &[f64], rows: Vec<usize>, s: &Growth, rng: &mut Rng) -> Tree {
        let leaf = |g: f64, h: f64| Node { column: usize::MAX, cut: 0.0, left: 0, value: g / (h + s.hold) };
        let mut tree = vec![leaf(0.0, 1.0)];
        let mut wait = vec![(0, rows, 0)];
        let mut columns: Vec<usize> = (0..self.places.len()).collect();
        while let Some((at, rows, depth)) = wait.pop() {
            let (sg, sh) = rows.iter().fold((0.0, 0.0), |(a, b), &i| (a + g[i], b + h[i]));
            tree[at] = leaf(sg, sh);
            if depth >= s.depth || (rows.len() as f64) < 2.0 * s.least {
                continue;
            }
            let wide = columns.len();
            (0..s.tried).for_each(|i| columns.swap(i, i + rng.below(wide - i)));
            let worth = |g: f64, h: f64| g * g / (h + s.hold);
            let mut best = (1e-12, 0, 0);
            for &j in &columns[..s.tried] {
                let mut bins = [(0.0, 0.0, 0.0); BINS];
                for &i in &rows {
                    let b = &mut bins[self.codes[j][i] as usize];
                    *b = (b.0 + g[i], b.1 + h[i], b.2 + 1.0);
                }
                let (mut lg, mut lh, mut ln) = (0.0, 0.0, 0.0);
                for (c, b) in bins[..self.places[j].len()].iter().enumerate() {
                    (lg, lh, ln) = (lg + b.0, lh + b.1, ln + b.2);
                    if ln < s.least || rows.len() as f64 - ln < s.least {
                        continue;
                    }
                    let gain = worth(lg, lh) + worth(sg - lg, sh - lh) - worth(sg, sh);
                    if gain > best.0 {
                        best = (gain, j, c);
                    }
                }
            }
            let (gain, j, c) = best;
            if gain <= 1e-12 {
                continue;
            }
            let (left, right): (Vec<usize>, Vec<usize>) = rows.iter().partition(|&&i| self.codes[j][i] as usize <= c);
            tree[at] = Node { column: j, cut: self.places[j][c], left: tree.len(), value: 0.0 };
            wait.push((tree.len(), left, depth + 1));
            wait.push((tree.len() + 1, right, depth + 1));
            tree.extend([leaf(0.0, 1.0); 2]);
        }
        Tree(tree)
    }
}

// ---- network ---------------------------------------------------------------

/// One hidden layer of tanh, taught by Adam (Kingma and Ba, 2015).
pub struct Network {
    /// For each hidden unit its constant and weights, then those of the answer.
    w: Vec<f64>,
    wide: usize,
    logit: bool,
    mid: f64,
    spread: f64,
}

pub const HIDDEN: usize = 8;
pub const ROUNDS: usize = 25;

impl Network {
    fn run(w: &[f64], wide: usize, row: &[f64], out: &mut [f64; HIDDEN]) -> f64 {
        for (k, o) in out.iter_mut().enumerate() {
            let own = &w[k * (wide + 1)..(k + 1) * (wide + 1)];
            *o = (own[0] + dot(&own[1..], row)).tanh();
        }
        let last = &w[HIDDEN * (wide + 1)..];
        last[0] + dot(&last[1..], out)
    }

    fn fit(rows: &[Vec<f64>], y: &[f64], s: &Setup, rng: &mut Rng) -> Self {
        let wide = rows[0].len();
        let (mid, spread) = if s.classes { (0.0, 1.0) } else { (mean(y), autocov(y, 0).sqrt()) };
        let size = HIDDEN * (wide + 1) + HIDDEN + 1;
        let mut w: Vec<f64> = (0..size).map(|_| rng.normal() * 0.5 / (wide as f64).sqrt()).collect();
        let (mut m, mut v) = (vec![0.0; size], vec![0.0; size]);
        let mut order: Vec<usize> = (0..rows.len()).collect();
        let (mut b1, mut b2) = (1.0, 1.0);
        for _ in 0..ROUNDS {
            shuffle(&mut order, rng);
            for part in order.chunks(32) {
                let mut g = vec![0.0; size];
                for &i in part {
                    let mut h = [0.0; HIDDEN];
                    let out = Self::run(&w, wide, &rows[i], &mut h);
                    // The same for squares and for the log loss of a sigmoid.
                    let miss = if s.classes { sigmoid(out) - y[i] } else { out - (y[i] - mid) / spread };
                    let last = HIDDEN * (wide + 1);
                    g[last] += miss;
                    for k in 0..HIDDEN {
                        g[last + 1 + k] += miss * h[k];
                        let back = miss * w[last + 1 + k] * (1.0 - h[k] * h[k]);
                        let own = &mut g[k * (wide + 1)..(k + 1) * (wide + 1)];
                        own[0] += back;
                        own[1..].iter_mut().zip(&rows[i]).for_each(|(g, x)| *g += back * x);
                    }
                }
                b1 *= 0.9;
                b2 *= 0.999;
                for j in 0..size {
                    let d = g[j] / part.len() as f64 + 1e-3 * w[j];
                    m[j] = 0.9 * m[j] + 0.1 * d;
                    v[j] = 0.999 * v[j] + 0.001 * d * d;
                    w[j] -= 0.005 * (m[j] / (1.0 - b1)) / ((v[j] / (1.0 - b2)).sqrt() + 1e-8);
                }
            }
        }
        Self { w, wide, logit: s.classes, mid, spread }
    }

    fn at(&self, row: &[f64]) -> f64 {
        let v = Self::run(&self.w, self.wide, row, &mut [0.0; HIDDEN]);
        if self.logit { sigmoid(v) } else { self.mid + self.spread * v }
    }
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    const SET: Setup = Setup { classes: true, trees: 40, depth: 5, neighbours: 0, seed: 1 };

    fn rows(seed: u64, n: usize) -> Vec<Vec<f64>> {
        normals(seed, n * 3).chunks(3).map(<[f64]>::to_vec).collect()
    }

    fn right(kind: Kind, rule: fn(&[f64]) -> bool) -> f64 {
        let (x, z) = (rows(1, 500), rows(2, 300));
        let y: Vec<f64> = x.iter().map(|r| f64::from(rule(r))).collect();
        let f = fit(kind, &x, &y, &SET).unwrap();
        z.iter().filter(|r| (f.at(r) > 0.5) == rule(r)).count() as f64 / 300.0
    }

    #[test]
    fn each_learns_what_it_can() {
        for (name, _, kind) in KINDS {
            assert!(right(kind, |r| r[0] - r[1] > 0.0) > 0.85, "{name} on a line");
        }
        // Whether two signs agree: beyond a linear rule, not beyond the others.
        let agree: fn(&[f64]) -> bool = |r| r[0] * r[1] > 0.0;
        for kind in [Kind::Neighbours, Kind::Forest, Kind::Network] {
            assert!(right(kind, agree) > 0.75, "{kind:?}: {}", right(kind, agree));
        }
        assert!(right(Kind::Linear, agree) < 0.65);
        // Far or near the middle: what Bayes sees in the spreads.
        assert!(right(Kind::Bayes, |r| r[0].abs() > 1.0) > 0.85);
    }

    #[test]
    fn returns_are_learnt_too() {
        let (x, z) = (rows(3, 500), rows(4, 200));
        let rule = |r: &[f64]| 0.02 + 0.01 * r[0] - 0.005 * r[2];
        let y: Vec<f64> = x.iter().map(|r| rule(r)).collect();
        for (name, _, kind) in KINDS.iter().filter(|k| k.2 != Kind::Bayes) {
            let f = fit(*kind, &x, &y, &Setup { classes: false, trees: 100, ..SET }).unwrap();
            let left: f64 = z.iter().map(|r| (f.at(r) - rule(r)).powi(2)).sum::<f64>() / 200.0;
            assert!(left / 1.25e-4 < 0.4, "{name}: {}", left / 1.25e-4);
        }
        assert!(fit(Kind::Bayes, &x, &y, &Setup { classes: false, ..SET }).is_err());
    }

    #[test]
    fn a_tree_by_hand() {
        // One step at 0: the first split must find it, and each leaf is the
        // mean of its side, held a little to the middle: 10/(10 + 1) of it.
        let x: Vec<Vec<f64>> = (0..20).map(|i| vec![i as f64 - 9.5]).collect();
        let y: Vec<f64> = x.iter().map(|r| f64::from(r[0] > 0.0)).collect();
        let f = fit(Kind::Tree, &x, &y, &Setup { depth: 1, ..SET }).unwrap();
        near(f.at(&[-0.4]), 0.5 - 0.5 * 10.0 / 11.0, 1e-12);
        near(f.at(&[0.4]), 0.5 + 0.5 * 10.0 / 11.0, 1e-12);
        // The one nearest neighbour, held half way to the average.
        let f = fit(Kind::Neighbours, &x, &y, &Setup { neighbours: 1, ..SET }).unwrap();
        near(f.at(&[7.4]), 0.75, 1e-12);
    }

    #[test]
    fn bayes_against_the_formula() {
        // Two normals of spread 1 at −1 and 1, equally likely: the chance of
        // the second at x is 1/(1 + e^(−2x)).
        let e = normals(5, 8_000);
        let x: Vec<Vec<f64>> = e.iter().enumerate().map(|(i, v)| vec![v + if i % 2 == 0 { -1.0 } else { 1.0 }]).collect();
        let y: Vec<f64> = (0..8_000).map(|i| (i % 2) as f64).collect();
        let f = fit(Kind::Bayes, &x, &y, &SET).unwrap();
        [-1.0, 0.0, 0.5].iter().for_each(|v| near(f.at(&[*v]), sigmoid(2.0 * v), 0.02));
    }

    #[test]
    fn the_same_seed_gives_the_same_model() {
        let x = rows(6, 200);
        let y: Vec<f64> = x.iter().map(|r| f64::from(r[0] > 0.3)).collect();
        for (_, _, kind) in KINDS {
            let ask = || fit(kind, &x, &y, &SET).unwrap().at(&[0.2, 0.1, -0.4]);
            assert_eq!(ask(), ask());
        }
    }
}
