//! Calm and stormy times, breaks, and rows that don't belong.

use super::super::math::*;
use super::data::Data;
use super::hypothesis::options;
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::f64::consts::PI;

/// Most hidden states.
const TOP: usize = 4;
type States = [f64; TOP];

/// A chain that can't be seen, each of its states giving normal numbers.
#[derive(Debug, Clone)]
pub struct Hidden {
    pub k: usize,
    pub first: States,
    pub go: [States; TOP],
    pub mean: States,
    pub var: States,
}

pub struct Seen {
    /// Chance of each state at each row from that row and those before it.
    pub now: Vec<States>,
    pub loglik: f64,
}

impl Hidden {
    /// Densities over the largest of them, and the logarithm of that one: a
    /// wild row would otherwise be impossible in every state.
    fn density(&self, x: f64) -> (States, f64) {
        let mut l = [f64::NEG_INFINITY; TOP];
        (0..self.k).for_each(|j| l[j] = -0.5 * ((2.0 * PI * self.var[j]).ln() + (x - self.mean[j]).powi(2) / self.var[j]));
        let most = l.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        (l.map(|v| (v - most).exp()), most)
    }

    fn step(&self, p: &States) -> States {
        std::array::from_fn(|j| (0..self.k).map(|i| p[i] * self.go[i][j]).sum())
    }

    /// Forward pass (Rabiner, 1989), each row brought to a sum of 1.
    pub fn filter(&self, x: &[f64]) -> Seen {
        let mut now = Vec::with_capacity(x.len());
        let mut loglik = 0.0;
        let mut before = self.first;
        for v in x {
            let (d, most) = self.density(*v);
            let mut p: States = std::array::from_fn(|j| before[j] * d[j]);
            let sum: f64 = p.iter().sum();
            p.iter_mut().for_each(|v| *v /= sum);
            loglik += sum.ln() + most;
            before = self.step(&p);
            now.push(p);
        }
        Seen { now, loglik }
    }

    /// One round of Baum and Welch (1970): the likelihood never falls.
    fn learn(&self, x: &[f64], floor: f64) -> (Hidden, f64) {
        let (n, k) = (x.len(), self.k);
        let seen = self.filter(x);
        let mut later = [1.0; TOP];
        let mut go = [[0.0; TOP]; TOP];
        let mut held = vec![[0.0; TOP]; n];
        for t in (0..n).rev() {
            let mut g: States = std::array::from_fn(|j| if j < k { seen.now[t][j] * later[j] } else { 0.0 });
            let sum: f64 = g.iter().sum();
            g.iter_mut().for_each(|v| *v /= sum);
            held[t] = g;
            if t == 0 {
                break;
            }
            let d = self.density(x[t]).0;
            let pull: States = std::array::from_fn(|j| d[j] * later[j]);
            let p = &seen.now[t - 1];
            let pair = |i: usize, j: usize| p[i] * self.go[i][j] * pull[j];
            let sum: f64 = (0..k).flat_map(|i| (0..k).map(move |j| (i, j))).map(|(i, j)| pair(i, j)).sum();
            (0..k).for_each(|i| (0..k).for_each(|j| go[i][j] += pair(i, j) / sum));
            let back: States = std::array::from_fn(|i| if i < k { (0..k).map(|j| self.go[i][j] * pull[j]).sum() } else { 0.0 });
            let sum: f64 = back.iter().sum();
            later = back.map(|v| v / sum);
        }
        let mut out = self.clone();
        out.first = held[0];
        for j in 0..k {
            let w: f64 = held.iter().map(|g| g[j]).sum();
            let from: f64 = go[j].iter().sum();
            if w < 1e-9 || from < 1e-9 {
                continue;
            }
            out.go[j] = go[j].map(|v| v / from);
            out.mean[j] = held.iter().zip(x).map(|(g, v)| g[j] * v).sum::<f64>() / w;
            // A state may not close in on a single row, where likelihood has no end.
            out.var[j] = (held.iter().zip(x).map(|(g, v)| g[j] * (v - out.mean[j]).powi(2)).sum::<f64>() / w).max(floor);
        }
        (out, seen.loglik)
    }

    pub fn fit(x: &[f64], k: usize) -> Res<(Hidden, f64)> {
        need(x.len(), 40 * k, "a hidden Markov model")?;
        moves(x, "the return")?;
        let k = k.clamp(1, TOP);
        let (m, v) = (mean(x), autocov(x, 0));
        let floor = 1e-3 * v;
        let mut best: Option<(Hidden, f64)> = None;
        // Starts that differ in spread, in height, and in both.
        for (tilt, lift) in [(3.0_f64, 0.0), (1.0, 1.0), (2.0, 0.5), (6.0, -0.3)] {
            let place = |j: usize| if k == 1 { 0.0 } else { 2.0 * j as f64 / (k - 1) as f64 - 1.0 };
            let mut h = Hidden {
                k,
                first: std::array::from_fn(|j| if j < k { 1.0 / k as f64 } else { 0.0 }),
                go: std::array::from_fn(|i| std::array::from_fn(|j| match (i < k && j < k, i == j) {
                    (false, _) => 0.0,
                    (_, true) => if k == 1 { 1.0 } else { 0.95 },
                    _ => 0.05 / (k - 1) as f64,
                })),
                mean: std::array::from_fn(|j| m + lift * place(j) * v.sqrt()),
                var: std::array::from_fn(|j| v * tilt.powf(place(j))),
            };
            let mut before = f64::NEG_INFINITY;
            for _ in 0..300 {
                let (next, l) = h.learn(x, floor);
                if !l.is_finite() || l - before < 1e-7 * (1.0 + l.abs()) {
                    break;
                }
                before = l;
                h = next;
            }
            let l = h.filter(x).loglik;
            if l.is_finite() && best.as_ref().is_none_or(|b| l > b.1) {
                best = Some((h, l));
            }
        }
        let (h, l) = best.ok_or("no hidden Markov model fits this series")?;
        Ok((h.sorted(), l))
    }

    /// The calmest state first.
    fn sorted(&self) -> Hidden {
        let mut order: Vec<usize> = (0..self.k).collect();
        order.sort_by(|&a, &b| self.var[a].total_cmp(&self.var[b]));
        let at = |j: usize| order.get(j).copied().unwrap_or(j);
        let pick = |v: &States| -> States { std::array::from_fn(|j| v[at(j)]) };
        Hidden { k: self.k, first: pick(&self.first), go: std::array::from_fn(|i| pick(&self.go[at(i)])), mean: pick(&self.mean), var: pick(&self.var) }
    }

    /// The likeliest whole path (Viterbi, 1967).
    pub fn path(&self, x: &[f64]) -> Vec<usize> {
        let k = self.k;
        let mut from: Vec<[usize; TOP]> = vec![];
        let mut l: States = std::array::from_fn(|j| self.first[j].ln());
        for (t, v) in x.iter().enumerate() {
            let d = self.density(*v).0;
            let mut came = [0; TOP];
            if t > 0 {
                let before = l;
                for j in 0..k {
                    let way = |i: usize| before[i] + self.go[i][j].ln();
                    came[j] = (0..k).max_by(|&a, &b| way(a).total_cmp(&way(b))).unwrap_or(0);
                    l[j] = way(came[j]);
                }
            }
            (0..k).for_each(|j| l[j] += d[j].ln());
            from.push(came);
        }
        let mut at = (0..k).max_by(|&a, &b| l[a].total_cmp(&l[b])).unwrap_or(0);
        let mut out = vec![at; x.len()];
        for t in (1..x.len()).rev() {
            at = from[t][at];
            out[t - 1] = at;
        }
        out
    }
}

#[derive(Deserialize)]
struct Regimes {
    states: usize,
    per_year: f64,
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Regimes = options(o)?;
    let x = data.returns()?;
    let k = o.states;
    let (h, l) = Hidden::fit(&x, k)?;
    let n = x.len() as f64;
    let score = |k: usize, l: f64| ((k * (k - 1) + 2 * k + k - 1) as f64) * n.ln() - 2.0 * l;
    let (_, one) = Hidden::fit(&x, 1)?;
    let seen = h.filter(&x);
    let path = h.path(&x);
    let now = seen.now[x.len() - 1];
    let next = h.step(&now);
    let names: &[&str] = match k { 2 => &["Calm", "Stormy"], 3 => &["Calm", "Middling", "Stormy"], _ => &["Calm", "Middling", "Rough", "Stormy"] };
    let states: Vec<Value> = (0..k)
        .map(|j| {
            json!({
                "name": names[j], "now": now[j], "next": next[j], "volatility": (h.var[j] * o.per_year).sqrt(), "return_a_year": h.mean[j] * o.per_year,
                "lasts": 1.0 / (1.0 - h.go[j][j]), "share": path.iter().filter(|s| **s == j).count() as f64 / n,
            })
        })
        .collect();
    let (many, single) = (score(k, l), score(1, one));
    let at = (0..k).max_by(|&a, &b| now[a].total_cmp(&now[b])).unwrap_or(0);
    let mut out = json!({
        "reading": if many < single { vec![format!("{k} regimes fit better than one steady state."), format!("The market now looks {} ({:.0}% sure).", names[at].to_lowercase(), 100.0 * now[at])] }
            else { vec!["One steady state fits as well: don't read regimes into this.".to_string()] },
        "states": states, "names": names, "moves": (0..k).map(|i| h.go[i][..k].to_vec()).collect::<Vec<_>>(),
        "n": x.len(), "bic": many, "bic_one_state": single,
        "notes": ["The states and the path were found with the whole history in view. The chance of the stormiest at a row uses only rows up to it, though with states learnt from all.",
            "Rare extremes alone can look like a second regime."],
    });
    let first = usize::from(data.priced());
    let numbers: Vec<f64> = path.iter().map(|s| *s as f64 + 1.0).collect();
    data.chart(&mut out, "path", first, &[("state", &numbers)]);
    data.chart(&mut out, "chance", first, &[("stormiest", &seen.now.iter().map(|p| p[k - 1]).collect::<Vec<_>>())]);
    Ok(out)
}

// ---- breaks ----------------------------------------------------------------

/// Where the level strays furthest from its average, and the chance of that
/// without a break: Brown, Durbin and Evans' idea with the spread of a series
/// that remembers (Ploberger and Krämer, 1992).
pub fn cusum(x: &[f64]) -> (usize, f64, f64) {
    let (n, m) = (x.len() as f64, mean(x));
    let wide = (long_run_var(x, nw_lags(x.len())).max(0.0) * n).sqrt();
    let (mut sum, mut far) = (0.0, (0, 0.0_f64));
    for (i, v) in x.iter().enumerate() {
        sum += v - m;
        if sum.abs() > far.1 {
            far = (i + 1, sum.abs());
        }
    }
    (far.0, far.1 / wide, kolmogorov_above(far.1 / wide))
}

/// The best places for 0, 1, … `most` breaks, each stretch at least `least`
/// long, by the dynamic programme of Bai and Perron (2003). `cost` is that of
/// the rows from i up to j. A break is the first row of the new stretch.
pub fn best_breaks(n: usize, most: usize, least: usize, cost: impl Fn(usize, usize) -> f64) -> Vec<(f64, Vec<usize>)> {
    let mut low = vec![vec![f64::INFINITY; n + 1]; most + 1];
    let mut from = vec![vec![0; n + 1]; most + 1];
    for j in least..=n {
        low[0][j] = cost(0, j);
        for i in least..=j.saturating_sub(least) {
            let c = cost(i, j);
            for m in 1..=most {
                let whole = low[m - 1][i] + c;
                if whole < low[m][j] {
                    low[m][j] = whole;
                    from[m][j] = i;
                }
            }
        }
    }
    (0..=most)
        .filter(|&m| low[m][n].is_finite())
        .map(|m| {
            let (mut at, mut out) = (n, vec![]);
            for k in (1..=m).rev() {
                at = from[k][at];
                out.push(at);
            }
            out.reverse();
            (low[m][n], out)
        })
        .collect()
}

pub struct Breaks {
    /// Criterion for each number of breaks, and which is least.
    pub scores: Vec<f64>,
    pub at: Vec<usize>,
}

/// Breaks in the level, or in the spread around 0. How many: by BIC (Yao, 1988).
pub fn breaks(x: &[f64], most: usize, least: usize, spread: bool) -> Res<Breaks> {
    need(x.len(), 2 * least, "a search for breaks")?;
    moves(x, "the series")?;
    let n = x.len();
    let m = mean(x);
    let mut sums = vec![(0.0, 0.0); n + 1];
    (0..n).for_each(|i| sums[i + 1] = (sums[i].0 + x[i] - m, sums[i].1 + (x[i] - m).powi(2)));
    let tiny = 1e-12 * sums[n].1 / n as f64;
    let found = best_breaks(n, most, least, |i, j| {
        let (l, a, b) = ((j - i) as f64, sums[j].0 - sums[i].0, sums[j].1 - sums[i].1);
        if spread { l * (b / l + tiny).ln() } else { b - a * a / l }
    });
    let nf = n as f64;
    let scores: Vec<f64> = found
        .iter()
        .enumerate()
        .map(|(m, (c, _))| (if spread { *c } else { nf * (c / nf + tiny).ln() }) + (2 * m + 1) as f64 * nf.ln())
        .collect();
    let best = (0..scores.len()).min_by(|&a, &b| scores[a].total_cmp(&scores[b])).unwrap_or(0);
    let at = found.get(best).ok_or("no breaks can be placed in this series")?.1.clone();
    Ok(Breaks { at, scores })
}

#[derive(Deserialize)]
struct BreaksRequest {
    on: String,
    most: usize,
    least: usize,
}

pub fn breaks_request(data: &Data, o: Value) -> Res<Value> {
    let o: BreaksRequest = options(o)?;
    let level = o.on == "level";
    let (x, first) = if level { (data.levels()?, 0) } else { (data.returns()?, usize::from(data.priced())) };
    let n = x.len();
    let spread = o.on == "volatility";
    afford((n * n) as f64 / 2.0 * (if spread { 12.0 } else { 3.0 } + 2.0 * o.most as f64))?;
    let b = breaks(&x, o.most, o.least, spread)?;
    let m = mean(&x);
    let watched: Vec<f64> = if spread { x.iter().map(|v| (v - m).powi(2)).collect() } else { x.clone() };
    let (at, stat, p) = cusum(&watched);
    let edges: Vec<usize> = [0].into_iter().chain(b.at.iter().copied()).chain([n]).collect();
    let parts: Vec<Value> = edges
        .windows(2)
        .map(|w| {
            let part = &x[w[0]..w[1]];
            json!({ "from_row": data.row(w[0] + first), "from": data.time(w[0] + first), "to": data.time(w[1] - 1 + first), "n": part.len(), "mean": mean(part), "stdev": stdev(part) })
        })
        .collect();
    let what = match o.on.as_str() { "level" => "level", "volatility" => "volatility", _ => "average return" };
    let turn = at.min(n - 1) + first;
    let mut out = json!({
        "reading": match b.at.len() { 0 => format!("No break in the {what} shows."), 1 => format!("The {what} changed once."), k => format!("The {what} changed {k} times.") },
        "breaks": b.at.iter().map(|i| json!({ "row": data.row(i + first), "time": data.time(i + first) })).collect::<Vec<_>>(),
        "scores": b.scores.iter().enumerate().map(|(k, s)| json!({ "breaks": k, "bic": s })).collect::<Vec<_>>(),
        "cusum": { "row": data.row(turn), "time": data.time(turn), "stat": stat, "p": p },
        "notes": ["Breaks are seen in hindsight: on the day itself nobody could tell.",
            if level { "A price that wanders shows breaks in its level even when nothing changed. Breaks in the return or its volatility mean more." }
            else { "Rare extremes make for a few false breaks." }],
    });
    out[if level { "levels" } else { "stretches" }] = json!(parts);
    Ok(out)
}

// ---- outliers --------------------------------------------------------------

/// Distance from the middle in units of spread, by mean and deviation or by
/// median and median deviation (Iglewicz and Hoaglin, 1993), over the whole
/// series or, with a `window`, over that many rows before each.
pub fn scores(x: &[f64], window: usize, robust: bool) -> Vec<f64> {
    let judge = |v: f64, w: &[f64]| {
        if robust {
            let mid = quantile(w, 0.5);
            let far: Vec<f64> = w.iter().map(|a| (a - mid).abs()).collect();
            0.6745 * (v - mid) / quantile(&far, 0.5)
        } else {
            (v - mean(w)) / stdev(w)
        }
    };
    if window == 0 {
        if !robust {
            let (m, s) = (mean(x), stdev(x));
            return x.iter().map(|v| (v - m) / s).collect();
        }
        let mid = quantile(x, 0.5);
        let mad = quantile(&x.iter().map(|a| (a - mid).abs()).collect::<Vec<_>>(), 0.5);
        return x.iter().map(|v| 0.6745 * (v - mid) / mad).collect();
    }
    (0..x.len()).map(|i| if i < window { f64::NAN } else { judge(x[i], &x[i - window..i]) }).collect()
}

enum Node {
    Leaf(f64),
    Split(usize, f64, usize, usize),
}

/// Steps a search tree of `n` needs on average to find nothing.
fn search_depth(n: usize) -> f64 {
    let f = n as f64;
    match n {
        0 | 1 => 0.0,
        2 => 1.0,
        _ => 2.0 * ((f - 1.0).ln() + std::f64::consts::EULER_GAMMA) - 2.0 * (f - 1.0) / f,
    }
}

/// Isolation forest (Liu, Ting and Zhou, 2008): the odd rows are those that
/// random cuts set apart soonest. Near 1 is odd, 0.5 and below is ordinary.
pub fn isolation(rows: &[Vec<f64>], trees: usize, sample: usize, seed: u64) -> Vec<f64> {
    let n = rows.len();
    let size = sample.min(n);
    let deep = (size as f64).log2().ceil() as usize;
    let mut rng = Rng::new(seed);
    let mut sum = vec![0.0; n];
    let mut all: Vec<usize> = (0..n).collect();
    for _ in 0..trees {
        (0..size).for_each(|i| all.swap(i, i + rng.below(n - i)));
        let mut tree: Vec<Node> = vec![Node::Leaf(0.0)];
        let mut wait = vec![(0, all[..size].to_vec(), 0)];
        while let Some((at, own, depth)) = wait.pop() {
            let wide: Vec<(usize, f64, f64)> = (0..rows[0].len())
                .map(|j| {
                    let (lo, hi) = own.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &i| (a.min(rows[i][j]), b.max(rows[i][j])));
                    (j, lo, hi)
                })
                .filter(|w| w.2 > w.1)
                .collect();
            if depth >= deep || own.len() < 2 || wide.is_empty() {
                tree[at] = Node::Leaf(depth as f64 + search_depth(own.len()));
                continue;
            }
            let (j, lo, hi) = wide[rng.below(wide.len())];
            let cut = lo + (hi - lo) * rng.unit();
            let (left, right): (Vec<usize>, Vec<usize>) = own.iter().partition(|&&i| rows[i][j] <= cut);
            tree[at] = Node::Split(j, cut, tree.len(), tree.len() + 1);
            wait.push((tree.len(), left, depth + 1));
            wait.push((tree.len() + 1, right, depth + 1));
            tree.extend([Node::Leaf(0.0), Node::Leaf(0.0)]);
        }
        for (row, s) in rows.iter().zip(&mut sum) {
            let mut at = 0;
            loop {
                match tree[at] {
                    Node::Leaf(d) => { *s += d; break }
                    Node::Split(j, cut, a, b) => at = if row[j] <= cut { a } else { b },
                }
            }
        }
    }
    let usual = search_depth(size).max(1e-9);
    sum.iter().map(|s| 2f64.powf(-s / trees as f64 / usual)).collect()
}

#[derive(Deserialize)]
struct Anomalies {
    z_limit: f64,
    mad_limit: f64,
    forest_limit: f64,
    window: usize,
    trees: usize,
    seed: u64,
}

pub fn anomalies(data: &Data, o: Value) -> Res<Value> {
    let o: Anomalies = options(o)?;
    let x = data.returns()?;
    need(x.len(), 30.max(o.window + 10), "a search for odd rows")?;
    moves(&x, "the return")?;
    let first = usize::from(data.priced());
    // What a bar looks like: its return, its range, its gap, its volume.
    let rows: Vec<Vec<f64>> = if data.bars.is_empty() {
        (0..x.len()).map(|i| vec![x[i], if i == 0 { 0.0 } else { x[i] - x[i - 1] }]).collect()
    } else {
        let b = &data.bars;
        let row = |i: usize| {
            let past = &b[i.saturating_sub(20)..i];
            let usual = past.iter().map(|b| b.v).sum::<f64>() / past.len() as f64;
            let volume = if usual > 0.0 && b[i].v > 0.0 { (b[i].v / usual).ln() } else { 0.0 };
            vec![x[i - 1], (b[i].h / b[i].l).ln(), (b[i].o / b[i - 1].c).ln(), volume]
        };
        (1..b.len()).map(row).collect()
    };
    let (z, mad, forest) = (scores(&x, o.window, false), scores(&x, o.window, true), isolation(&rows, o.trees, 256, o.seed));
    let hits = |i: usize| [("z-score", z[i].abs() > o.z_limit), ("median", mad[i].abs() > o.mad_limit), ("forest", forest[i] > o.forest_limit)];
    let mut odd: Vec<usize> = (0..x.len()).filter(|&i| hits(i).iter().any(|h| h.1)).collect();
    let count = odd.len();
    odd.sort_by(|&a, &b| forest[b].total_cmp(&forest[a]));
    odd.truncate(200);
    let by = |k: usize| (0..x.len()).filter(|&i| hits(i)[k].1).count();
    let usual = 2.0 * cdf(-o.z_limit) * x.len() as f64;
    let mut notes = vec![if o.window == 0 {
        "Rows are judged against the whole history, later rows included. Set a window to judge each by what came before it.".to_string()
    } else {
        "The z-score and the median judge each row by those before it; the forest sees the whole history.".into()
    }];
    if count > odd.len() {
        notes.push(format!("Only the {} oddest are listed.", odd.len()));
    }
    Ok(json!({
        "reading": format!("{count} of {} rows stand out; {} by z-score alone, where a bell curve would give about {usual:.1}.", x.len(), by(0)),
        "found": count, "by_method": { "Z-score": by(0), "Median": by(1), "Forest": by(2) },
        "anomalies": odd.iter().map(|&i| json!({
            "row": data.row(i + first), "time": data.time(i + first), "return": x[i], "z": z[i], "mad": mad[i], "forest": forest[i],
            "flagged_by": hits(i).iter().filter(|h| h.1).map(|h| h.0).collect::<Vec<_>>().join(", "),
        })).collect::<Vec<_>>(),
        "notes": notes,
    }))
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    fn two() -> Hidden {
        let mut go = [[0.0; TOP]; TOP];
        (go[0][0], go[0][1], go[1][0], go[1][1]) = (0.98, 0.02, 0.05, 0.95);
        Hidden { k: 2, first: [0.6, 0.4, 0.0, 0.0], go, mean: [0.05, -0.1, 0.0, 0.0], var: [0.25, 4.0, 1.0, 1.0] }
    }

    fn drawn(h: &Hidden, seed: u64, n: usize) -> (Vec<f64>, Vec<usize>) {
        let mut r = Rng::new(seed);
        let mut s = 0;
        (0..n)
            .map(|_| {
                if r.unit() > h.go[s][s] {
                    s = 1 - s;
                }
                (h.mean[s] + h.var[s].sqrt() * r.normal(), s)
            })
            .unzip()
    }

    #[test]
    fn filter_and_path_against_every_path() {
        // Seven rows have 128 paths: their sum is the likelihood, the largest
        // of them the path sought.
        let h = two();
        let x = [0.1, -2.5, 3.0, 0.4, -0.2, 0.3, -4.0];
        let p = |v: f64, j: usize| pdf((v - h.mean[j]) / h.var[j].sqrt()) / h.var[j].sqrt();
        let (mut all, mut last, mut best) = (0.0, [0.0; 2], (0.0, 0));
        for c in 0..128usize {
            let s = |t: usize| c >> t & 1;
            let chance = (1..7).fold(h.first[s(0)] * p(x[0], s(0)), |a, t| a * h.go[s(t - 1)][s(t)] * p(x[t], s(t)));
            all += chance;
            last[s(6)] += chance;
            if chance > best.0 {
                best = (chance, c);
            }
        }
        let f = h.filter(&x);
        near(f.loglik, f64::ln(all), 1e-12);
        near(f.now[6][1], last[1] / all, 1e-12);
        assert_eq!(h.path(&x), (0..7).map(|t| best.1 >> t & 1).collect::<Vec<_>>());
    }

    #[test]
    fn regimes_are_recovered() {
        let h = two();
        let (x, s) = drawn(&h, 1, 2_000);
        let (f, l) = Hidden::fit(&x, 2).unwrap();
        near(f.var[0].sqrt(), 0.5, 0.05);
        near(f.var[1].sqrt(), 2.0, 0.2);
        near(f.go[0][0], 0.98, 0.015);
        near(f.go[1][1], 0.95, 0.03);
        assert!(l >= h.filter(&x).loglik);
        let right = f.path(&x).iter().zip(&s).filter(|(a, b)| a == b).count();
        assert!(right > 1_800, "{right}");
        // Each round of learning is no less likely than the last.
        let (mut g, mut before) = (h, f64::NEG_INFINITY);
        g.mean[0] = 0.5;
        for _ in 0..15 {
            let (next, l) = g.learn(&x, 1e-6);
            assert!(l >= before - 1e-8);
            (g, before) = (next, l);
        }
        // What is known of a row doesn't change with what comes after.
        let mut other = x.clone();
        other[900..].iter_mut().for_each(|v| *v = 7.0);
        assert_eq!(f.filter(&x).now[..900], f.filter(&other).now[..900]);
    }

    #[test]
    fn the_nile_broke_in_1898() {
        // Known from Cobb (1978) and the manuals of every package for breaks:
        // one, after the 28th year, when the first dam at Aswan was begun.
        let b = breaks(&NILE, 4, 15, false).unwrap();
        assert_eq!(b.at, [28]);
        let (at, _, p) = cusum(&NILE);
        assert_eq!(at, 28);
        assert!(p < 0.01);
        assert!(breaks(&normals(3, 300), 4, 30, false).unwrap().at.is_empty());
        assert!(cusum(&normals(3, 300)).2 > 0.05);
    }

    #[test]
    fn best_breaks_are_the_best_of_all() {
        let e = normals(4, 24);
        let x: Vec<f64> = (0..24).map(|i| e[i] + if (8..15).contains(&i) { 2.0 } else { 0.0 }).collect();
        let rss = |a: usize, b: usize| { let m = mean(&x[a..b]); x[a..b].iter().map(|v| (v - m).powi(2)).sum::<f64>() };
        let mut best = f64::INFINITY;
        (3..=18).for_each(|i| (i + 3..=21).for_each(|j| best = best.min(rss(0, i) + rss(i, j) + rss(j, 24))));
        near(best_breaks(24, 2, 3, rss)[2].0, best, 1e-12);
        // A change of spread, with the mean the same.
        let y: Vec<f64> = normals(5, 400).iter().enumerate().map(|(i, v)| v * if i < 250 { 1.0 } else { 3.0 }).collect();
        let b = breaks(&y, 3, 30, true).unwrap().at;
        assert!(b.len() == 1 && b[0].abs_diff(250) < 12, "{b:?}");
    }

    #[test]
    fn odd_rows_stand_out() {
        let mut x = normals(6, 400);
        x[123] = 9.0;
        x[300] = -8.0;
        for robust in [false, true] {
            let s = scores(&x, 0, robust);
            assert!(s[123] > 6.0 && s[300] < -6.0);
        }
        // By their value alone, with every row in each tree, nothing is set
        // apart sooner. (With a sample, or more columns, a row that is somewhat
        // odd in all of them can come before one that is very odd in one.)
        let rows: Vec<Vec<f64>> = x.iter().map(|v| vec![*v]).collect();
        let s = isolation(&rows, 60, 400, 1);
        let mut order: Vec<usize> = (0..400).collect();
        order.sort_by(|&a, &b| s[b].total_cmp(&s[a]));
        assert!(order[0] == 123 && order[1] == 300 && s[300] > 0.75, "{:?}", &order[..3]);
        near(quantile(&s, 0.5), 0.45, 0.08);
        // Rows all alike can't be told apart: each scores a half.
        assert!(isolation(&vec![vec![1.0]; 50], 10, 50, 1).iter().all(|v| (v - 0.5).abs() < 1e-12));
        // Judged by a window, a row knows nothing of those after it.
        let mut other = x.clone();
        other[200..].iter_mut().for_each(|v| *v *= 50.0);
        for robust in [false, true] {
            assert_eq!(scores(&x, 50, robust)[50..200], scores(&other, 50, robust)[50..200]);
        }
        // Harmonic numbers: the average failed search in a tree of 256 is 10.24.
        near(search_depth(256), 10.244_770_9, 1e-6);
    }
}
