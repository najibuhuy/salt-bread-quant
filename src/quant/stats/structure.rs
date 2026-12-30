//! What a group of markets has in common: principal components and clusters.

use super::super::math::*;
use super::data::{log_returns, Data};
use super::hypothesis::options;
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};

/// Shares and directions of a covariance matrix, each direction turned so that
/// its weights add up to more than 0.
pub fn components(c: &Mat) -> (Vec<f64>, Mat) {
    let (values, v) = c.eigen();
    let way: Vec<f64> = (0..c.cols).map(|j| if v.col(j).iter().sum::<f64>() < 0.0 { -1.0 } else { 1.0 }).collect();
    (values.iter().map(|l| l.max(0.0)).collect(), Mat::new(c.rows, c.cols, |i, j| v[(i, j)] * way[j]))
}

pub fn correlation(series: &[Vec<f64>]) -> Mat {
    let c = cov_matrix(series);
    Mat::new(c.rows, c.cols, |i, j| if i == j { 1.0 } else { c[(i, j)] / (c[(i, i)] * c[(j, j)]).sqrt() })
}

fn asset_returns(data: &Data, least: usize) -> Res<Vec<Vec<f64>>> {
    let a = data.need_assets(least)?;
    let r: Vec<Vec<f64>> = a.iter().map(|a| log_returns(&a.closes)).collect();
    need(r[0].len(), 20, "a comparison of markets")?;
    a.iter().zip(&r).try_for_each(|(a, r)| moves(r, &format!("the return of '{}'", a.id)))?;
    Ok(r)
}

#[derive(Deserialize)]
struct Pca {
    standardise: bool,
}

pub fn pca(data: &Data, o: Value) -> Res<Value> {
    let o: Pca = options(o)?;
    let r = asset_returns(data, 2)?;
    let (n, k) = (r[0].len(), r.len());
    let c = if o.standardise { correlation(&r) } else { cov_matrix(&r) };
    let (values, v) = components(&c);
    let all: f64 = values.iter().sum();
    let share: Vec<f64> = values.iter().map(|l| l / all).collect();
    let total: Vec<f64> = share.iter().scan(0.0, |s, x| { *s += x; Some(*s) }).collect();
    // Marchenko and Pastur (1967): the largest value pure noise would show.
    let noise = (1.0 + (k as f64 / n as f64).sqrt()).powi(2);
    let needed = total.iter().position(|t| *t >= 0.9 - 1e-12).map_or(k, |i| i + 1);
    let spread: Vec<(f64, f64)> = r.iter().map(|x| (mean(x), if o.standardise { stdev(x) } else { 1.0 })).collect();
    let names: Vec<&str> = ["first", "second", "third"].into_iter().take(k).collect();
    let scores: Vec<Vec<f64>> =
        (0..names.len()).map(|j| (0..n).map(|t| (0..k).map(|i| v[(i, j)] * (r[i][t] - spread[i].0) / spread[i].1).sum()).collect()).collect();
    let weights: Vec<Value> = (0..k)
        .map(|i| {
            let mut row = json!({ "id": data.assets[i].id });
            names.iter().enumerate().for_each(|(j, name)| row[*name] = json!(v[(i, j)]));
            row
        })
        .collect();
    let mut out = json!({
        "reading": format!("One common force explains {:.0}% of how these {k} markets move; {needed} of them explain 90%.", 100.0 * share[0]),
        "n": n, "weights": weights, "needed_for_90": needed,
        "components": (0..k).map(|j| json!({ "number": j + 1, "eigenvalue": values[j], "share": share[j], "cumulative": total[j] })).collect::<Vec<_>>(),
    });
    if o.standardise {
        out["above_noise"] = json!(values.iter().filter(|l| **l > noise).count());
        out["noise_limit"] = json!(noise);
    }
    data.chart(&mut out, "scores", 1, &names.iter().zip(&scores).map(|(n, s)| (*n, s.as_slice())).collect::<Vec<_>>());
    Ok(out)
}

// ---- clusters --------------------------------------------------------------

fn gap(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum()
}

/// Lloyd's k-means from the spread-out starts of Arthur and Vassilvitskii
/// (2007), the best of ten. Answers each point's group and the squares left.
pub fn k_means(points: &[Vec<f64>], k: usize, seed: u64) -> (Vec<usize>, f64) {
    let mut rng = Rng::new(seed);
    let nearest = |p: &[f64], c: &[Vec<f64>]| {
        c.iter().map(|c| gap(p, c)).enumerate().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, 0.0))
    };
    let mut best = (vec![0; points.len()], f64::INFINITY);
    for _ in 0..10 {
        let mut centres = vec![points[rng.below(points.len())].clone()];
        while centres.len() < k {
            let far: Vec<f64> = points.iter().map(|p| nearest(p, &centres).1).collect();
            let mut at = rng.unit() * far.iter().sum::<f64>();
            let pick = far.iter().position(|d| { at -= d; at < 0.0 }).unwrap_or(points.len() - 1);
            centres.push(points[pick].clone());
        }
        let mut group = vec![usize::MAX; points.len()];
        for _ in 0..100 {
            let next: Vec<usize> = points.iter().map(|p| nearest(p, &centres).0).collect();
            if next == group {
                break;
            }
            group = next;
            for (g, c) in centres.iter_mut().enumerate() {
                let own: Vec<&Vec<f64>> = points.iter().zip(&group).filter(|(_, h)| **h == g).map(|(p, _)| p).collect();
                if !own.is_empty() {
                    *c = (0..c.len()).map(|j| own.iter().map(|p| p[j]).sum::<f64>() / own.len() as f64).collect();
                }
            }
        }
        let left: f64 = points.iter().zip(&group).map(|(p, g)| gap(p, &centres[*g])).sum();
        if left < best.1 {
            best = (group, left);
        }
    }
    best
}

/// Rousseeuw's silhouette (1987): near 1 when groups stand apart, near 0 when
/// they run into each other. A point alone counts 0.
pub fn silhouette(d: &Mat, group: &[usize]) -> f64 {
    let n = group.len();
    let k = group.iter().max().map_or(0, |g| g + 1);
    let each: Vec<f64> = (0..n)
        .map(|i| {
            let to: Vec<f64> = (0..k)
                .map(|g| {
                    let own: Vec<f64> = (0..n).filter(|&j| j != i && group[j] == g).map(|j| d[(i, j)]).collect();
                    mean(&own)
                })
                .collect();
            let a = to[group[i]];
            let b = to.iter().enumerate().filter(|(g, v)| *g != group[i] && !v.is_nan()).map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
            if a.is_nan() || b.is_infinite() || a.max(b) == 0.0 { 0.0 } else { (b - a) / a.max(b) }
        })
        .collect();
    mean(&each)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Link {
    Single,
    Complete,
    Average,
    Ward,
}

/// Joins the nearest two groups until one is left. Each step: the two joined
/// (points first, then step i as n + i), how far apart, how many points.
/// Distances after a joining by Lance and Williams (1967).
pub fn joinings(d: &Mat, link: Link) -> Vec<(usize, usize, f64, usize)> {
    let n = d.rows;
    let mut d = if link == Link::Ward { Mat::new(n, n, |i, j| d[(i, j)].powi(2)) } else { d.clone() };
    let mut live: Vec<(usize, usize, usize)> = (0..n).map(|i| (i, i, 1)).collect();
    let mut out = vec![];
    while live.len() > 1 {
        let mut near = (0, 1, f64::INFINITY);
        for a in 0..live.len() {
            for b in a + 1..live.len() {
                let v = d[(live[a].0, live[b].0)];
                if v < near.2 {
                    near = (a, b, v);
                }
            }
        }
        let (a, b, far) = near;
        let (p, q) = (live[a], live[b]);
        let (np, nq) = (p.2 as f64, q.2 as f64);
        for r in live.iter().filter(|r| r.0 != p.0 && r.0 != q.0) {
            let (x, y, nr) = (d[(p.0, r.0)], d[(q.0, r.0)], r.2 as f64);
            let v = match link {
                Link::Single => x.min(y),
                Link::Complete => x.max(y),
                Link::Average => (np * x + nq * y) / (np + nq),
                Link::Ward => ((np + nr) * x + (nq + nr) * y - nr * far) / (np + nq + nr),
            };
            (d[(p.0, r.0)], d[(r.0, p.0)]) = (v, v);
        }
        out.push((p.1.min(q.1), p.1.max(q.1), if link == Link::Ward { far.max(0.0).sqrt() } else { far }, p.2 + q.2));
        live[a] = (p.0, n + out.len() - 1, p.2 + q.2);
        live.remove(b);
    }
    out
}

/// The groups there are when `k` are left, numbered as they first appear.
pub fn cut(n: usize, steps: &[(usize, usize, f64, usize)], k: usize) -> Vec<usize> {
    let mut root: Vec<usize> = (0..n + steps.len()).collect();
    for (i, s) in steps.iter().take(n.saturating_sub(k)).enumerate() {
        root[s.0] = n + i;
        root[s.1] = n + i;
    }
    let top = |mut i: usize| {
        while root[i] != i {
            i = root[i];
        }
        i
    };
    let mut names: Vec<usize> = vec![];
    (0..n)
        .map(|i| {
            let t = top(i);
            names.iter().position(|x| *x == t).unwrap_or_else(|| { names.push(t); names.len() - 1 })
        })
        .collect()
}

/// Points in the order a tree would show them without crossing branches.
fn leaves(n: usize, steps: &[(usize, usize, f64, usize)]) -> Vec<usize> {
    let mut wait = vec![n + steps.len() - 1];
    let mut out = vec![];
    while let Some(i) = wait.pop() {
        if i < n {
            out.push(i);
        } else {
            wait.extend([steps[i - n].1, steps[i - n].0]);
        }
    }
    out
}

#[derive(Deserialize)]
struct Clusters {
    method: String,
    linkage: String,
    groups: Option<usize>,
    seed: u64,
}

pub fn clusters(data: &Data, o: Value) -> Res<Value> {
    let o: Clusters = options(o)?;
    let r = asset_returns(data, 3)?;
    let n = r.len();
    let c = correlation(&r);
    // Mantegna (1999): the straight distance between returns of one spread.
    let d = Mat::new(n, n, |i, j| (2.0 * (1.0 - c[(i, j)])).max(0.0).sqrt());
    let link = match o.linkage.as_str() {
        "single" => Link::Single,
        "complete" => Link::Complete,
        "ward" => Link::Ward,
        _ => Link::Average,
    };
    let steps = joinings(&d, link);
    // Points whose distances are those above, in as few numbers as there are
    // markets: k-means on them is k-means on the returns.
    let (values, v) = c.eigen();
    let points: Vec<Vec<f64>> = (0..n).map(|i| (0..n).map(|j| v[(i, j)] * values[j].max(0.0).sqrt()).collect()).collect();
    let split = |k: usize| if o.method == "k_means" { k_means(&points, k, o.seed).0 } else { cut(n, &steps, k) };
    if o.groups.is_some_and(|k| k > n) {
        return Err(format!("{n} markets can't make so many groups"));
    }
    let tried: Vec<(usize, f64)> = (2..=(n - 1).min(8)).map(|k| (k, silhouette(&d, &split(k)))).collect();
    let k = o.groups.unwrap_or_else(|| tried.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(1, |b| b.0));
    let group = split(k);
    let score = silhouette(&d, &group);
    let ids = data.ids();
    let count = group.iter().max().map_or(0, |g| g + 1);
    // The tree in words: a joined pair is named after the step that made it.
    let name = |i: usize| if i < n { ids[i].to_string() } else { format!("group of step {}", i - n + 1) };
    let order = leaves(n, &steps);
    Ok(json!({
        "reading": if score < 0.1 { format!("The {count} groups barely stand apart: read little into them.") } else { format!("The markets fall into {count} groups that stand apart.") },
        "groups": (0..count).map(|g| {
            let own: Vec<&str> = ids.iter().zip(&group).filter(|(_, h)| **h == g).map(|(id, _)| *id).collect();
            json!({ "group": g + 1, "size": own.len(), "members": own.join(", ") })
        }).collect::<Vec<_>>(),
        "silhouette": score, "tried": tried.iter().map(|(k, s)| json!({ "groups": k, "silhouette": s })).collect::<Vec<_>>(),
        "tree": steps.iter().enumerate().map(|(i, s)| json!({ "step": i + 1, "a": name(s.0), "b": name(s.1), "distance": s.2, "size": s.3 })).collect::<Vec<_>>(),
        // In the order of the tree, so that groups show as squares.
        "ids": order.iter().map(|&i| ids[i]).collect::<Vec<_>>(),
        "correlation": order.iter().map(|&i| series(&order.iter().map(|&j| c[(i, j)]).collect::<Vec<_>>())).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    #[test]
    fn components_of_a_known_matrix() {
        // [[2, 1], [1, 2]]: 3 along (1, 1)/√2 and 1 along (1, −1)/√2.
        let (l, v) = components(&Mat::new(2, 2, |i, j| if i == j { 2.0 } else { 1.0 }));
        near(l[0], 3.0, 1e-12);
        near(l[1], 1.0, 1e-12);
        near(v[(0, 0)], 0.5f64.sqrt(), 1e-12);
        near(v[(1, 0)], 0.5f64.sqrt(), 1e-12);
        // All correlations ρ: the first value is 1 + (n − 1)ρ, the rest 1 − ρ.
        let (l, _) = components(&Mat::new(5, 5, |i, j| if i == j { 1.0 } else { 0.4 }));
        near(l[0], 2.6, 1e-12);
        l[1..].iter().for_each(|v| near(*v, 0.6, 1e-12));
        // The same from data: one shared force.
        let e = normals(1, 24_000);
        let r: Vec<Vec<f64>> = (0..5).map(|j| (0..4_000).map(|t| 0.4f64.sqrt() * e[t] + 0.6f64.sqrt() * e[4_000 * (j + 1) + t]).collect()).collect();
        near(components(&correlation(&r)).0[0], 2.6, 0.1);
    }

    #[test]
    fn joinings_by_hand() {
        // Points 0, 1, 5, 7 on a line.
        let p = [0.0_f64, 1.0, 5.0, 7.0];
        let d = Mat::new(4, 4, |i, j| (p[i] - p[j]).abs());
        let far = |l| joinings(&d, l).iter().map(|s| s.2).collect::<Vec<_>>();
        assert_eq!(far(Link::Single), [1.0, 2.0, 4.0]);
        assert_eq!(far(Link::Complete), [1.0, 2.0, 7.0]);
        assert_eq!(far(Link::Average), [1.0, 2.0, 5.5]);
        // Ward: √(2·n·m/(n+m)) times the gap between means, 0.5 and 6.
        near(far(Link::Ward)[2], 2f64.sqrt() * 5.5, 1e-12);
        let s = joinings(&d, Link::Average);
        assert_eq!((s[0].0, s[0].1, s[2].0, s[2].1, s[2].3), (0, 1, 4, 5, 4));
        assert_eq!(cut(4, &s, 2), [0, 0, 1, 1]);
        assert_eq!(cut(4, &s, 4), [0, 1, 2, 3]);
        assert_eq!(leaves(4, &s), [0, 1, 2, 3]);
    }

    #[test]
    fn groups_that_are_there_are_found() {
        let mut e = Rng::new(2);
        let truth: Vec<usize> = (0..12).map(|i| i % 3).collect();
        let force: Vec<Vec<f64>> = (0..3).map(|_| (0..300).map(|_| e.normal()).collect()).collect();
        let r: Vec<Vec<f64>> = truth.iter().map(|g| (0..300).map(|t| force[*g][t] + 0.7 * e.normal()).collect()).collect();
        let c = correlation(&r);
        let d = Mat::new(12, 12, |i, j| (2.0 * (1.0 - c[(i, j)])).max(0.0).sqrt());
        assert_eq!(cut(12, &joinings(&d, Link::Average), 3), truth);
        let (g, _) = k_means(&r, 3, 1);
        assert!((0..12).all(|i| (0..12).all(|j| (g[i] == g[j]) == (truth[i] == truth[j]))));
        assert!(silhouette(&d, &truth) > 0.2);
        // With each point its own centre nothing is left.
        near(k_means(&r, 12, 1).1, 0.0, 1e-9);
    }
}
