//! Times in the past that looked like now, and what came after them.

use super::super::math::*;
use super::data::Data;
use super::hypothesis::options;
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};

/// A window less its mean, over its spread; `None` if it stood still. The
/// shape alone is left, whatever the price and however wild the time.
fn shape(w: &[f64]) -> Option<Vec<f64>> {
    let (m, s) = (mean(w), autocov(w, 0).sqrt());
    (s > 1e-9 * m.abs().max(1e-9)).then(|| w.iter().map(|v| (v - m) / s).collect())
}

/// Root of the mean squared gap.
fn straight(a: &[f64], b: &[f64]) -> f64 {
    (a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f64>() / a.len() as f64).sqrt()
}

/// Dynamic time warping (Sakoe and Chiba, 1978): the least such gap when one
/// may run up to `band` rows before or behind the other. Gives up, with
/// infinity, once it must pass `most`.
pub fn warped(a: &[f64], b: &[f64], band: usize, most: f64) -> f64 {
    let n = a.len();
    let limit = most * most * n as f64;
    let mut before = vec![f64::INFINITY; n + 1];
    let mut now = vec![f64::INFINITY; n + 1];
    before[0] = 0.0;
    for i in 1..=n {
        let (lo, hi) = (i.saturating_sub(band).max(1), (i + band).min(n));
        now[lo - 1] = f64::INFINITY;
        let mut least = f64::INFINITY;
        for j in lo..=hi {
            let d = a[i - 1] - b[j - 1];
            // The row before went no further than its own band.
            let up = if j < i + band { before[j] } else { f64::INFINITY };
            now[j] = d * d + up.min(before[j - 1]).min(now[j - 1]);
            least = least.min(now[j]);
        }
        if least > limit {
            return f64::INFINITY;
        }
        std::mem::swap(&mut before, &mut now);
    }
    (before[n] / n as f64).sqrt()
}

/// The `k` windows most like the one that ends at row `end`, as (last row,
/// distance): only those whose next `ahead` rows were over by then, and no two
/// that share more than half their rows.
pub fn nearest(x: &[f64], end: usize, window: usize, ahead: usize, k: usize, band: Option<usize>) -> Vec<(usize, f64)> {
    let Some(now) = shape(&x[end + 1 - window..=end]) else { return vec![] };
    // A window that shares rows with the present one is no memory of the past.
    let gap = ahead.max(window);
    if end + 1 < window + gap {
        return vec![];
    }
    let mut far: Vec<(usize, f64)> = (window - 1..=end - gap)
        .filter_map(|e| shape(&x[e + 1 - window..=e]).map(|w| (e, straight(&now, &w))))
        .collect();
    far.sort_by(|a, b| a.1.total_cmp(&b.1));
    if let Some(band) = band {
        // Warped is never further than straight, so starting with the nearest
        // soon limits how long the rest need looking at. Enough are kept that
        // neighbours can be dropped and k still be left.
        let keep = k * window.max(2);
        let mut best: Vec<f64> = vec![];
        far = far
            .iter()
            .filter_map(|(e, _)| {
                let most = if best.len() < keep { f64::INFINITY } else { best[keep - 1] };
                let d = warped(&now, &shape(&x[e + 1 - window..=*e])?, band, most);
                if d < most {
                    best.insert(best.partition_point(|b| *b < d), d);
                    best.truncate(keep);
                }
                d.is_finite().then_some((*e, d))
            })
            .collect();
        far.sort_by(|a, b| a.1.total_cmp(&b.1));
    }
    let mut out: Vec<(usize, f64)> = vec![];
    for (e, d) in far {
        if out.iter().all(|o| o.0.abs_diff(e) >= window.div_ceil(2)) {
            out.push((e, d));
            if out.len() == k {
                break;
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct Request {
    window: usize,
    ahead: usize,
    count: usize,
    method: String,
    band: f64,
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Request = options(o)?;
    let raw = data.levels()?;
    let logs = data.priced();
    let x: Vec<f64> = if logs { raw.iter().map(|v| v.ln()).collect() } else { raw };
    let (n, w, h) = (x.len(), o.window, o.ahead);
    need(n, 3 * w + 2 * h + 20, "a search for times like now")?;
    moves(&x, "the series")?;
    let band = ((w as f64 * o.band).ceil() as usize).max(1);
    // How often the search is tried on the past, to see whether it helps.
    const TRIALS: usize = 60;
    let ways: Vec<(&str, Option<usize>)> = match o.method.as_str() {
        "distance" => vec![("Distance", None)],
        "warping" => vec![("Time warping", Some(band))],
        _ => vec![("Distance", None), ("Time warping", Some(band))],
    };
    let (nf, wf) = (n as f64, w as f64);
    let warp = if o.method == "distance" { 0.0 } else { nf * wf * (2 * band + 1) as f64 * 4.0 };
    afford(nf * wf * TRIALS as f64 * 4.0 + warp)?;
    let gain = |e: usize| x[e + h] - x[e];
    let shown = |v: f64| if logs { v.exp() - 1.0 } else { v };
    let now = shape(&x[n - w..]).ok_or("the last window never moves, so nothing can look like it")?;
    // Every past window of the same length, whatever its look.
    let all: Vec<f64> = (w - 1..n - h).map(gain).collect();
    let share = |v: &[f64]| v.iter().filter(|g| **g > 0.0).count() as f64 / v.len() as f64;
    let path = |e: usize| (0..=h).map(|k| shown(x[e + k] - x[e])).collect::<Vec<_>>();
    let (mut searches, mut matches) = (vec![], vec![]);
    let mut shapes = json!({ "now": series(&now) });
    let mut paths = json!({ "usual": series(&(0..=h).map(|k| mean(&(w - 1..n - h).map(|e| shown(x[e + k] - x[e])).collect::<Vec<_>>())).collect::<Vec<_>>()) });
    for (name, band) in ways {
        let found = nearest(&x, n - 1, w, h, o.count, band);
        if found.is_empty() {
            return Err("no past window can be compared: ask for a shorter window".into());
        }
        let after: Vec<f64> = found.iter().map(|f| gain(f.0)).collect();
        // Were they drawn at random, their mean would stray about this far.
        let stray = stdev(&all) / (after.len() as f64).sqrt();
        if searches.is_empty() {
            for ((e, _), key) in found.iter().zip(["first", "second", "third"]) {
                shapes[key] = series(&shape(&x[e + 1 - w..=*e]).unwrap_or_default());
                paths[key] = series(&path(*e));
            }
            let each: Vec<Vec<f64>> = found.iter().map(|f| path(f.0)).collect();
            paths["average"] = series(&(0..=h).map(|k| mean(&each.iter().map(|p| p[k]).collect::<Vec<_>>())).collect::<Vec<_>>());
        }
        searches.push(json!({
            "method": name, "matches": found.len(), "mean_after": mean(&after.iter().map(|v| shown(*v)).collect::<Vec<_>>()),
            "median_after": shown(quantile(&after, 0.5)), "rose": share(&after), "z": (mean(&after) - mean(&all)) / stray,
        }));
        matches.extend(found.iter().map(|&(e, d)| json!({
            "method": name, "from": data.time(e + 1 - w), "to": data.time(e), "from_row": data.row(e + 1 - w), "to_row": data.row(e),
            "distance": d, "return_after": shown(gain(e)),
        })));
    }
    // The same search made at past moments, from what was known at each.
    let from = (2 * w + h + n / 4).min(n - 1 - h);
    let gap = ((n - h - from) / TRIALS).max(1);
    let (mut said, mut came) = (vec![], vec![]);
    for e in (from..n - h).step_by(gap) {
        let like = nearest(&x, e, w, h, o.count, None);
        if !like.is_empty() {
            let usual = mean(&(w - 1..=e - h).map(gain).collect::<Vec<_>>());
            said.push(mean(&like.iter().map(|l| gain(l.0)).collect::<Vec<_>>()) - usual);
            came.push(gain(e) - usual);
        }
    }
    let r = corr(&said, &came);
    // Trials closer together than the look ahead share what came after.
    let own = (said.len() as f64 * (gap as f64 / h as f64).min(1.0)).max(3.0);
    let p = t_beyond(r * ((own - 2.0) / (1.0 - r * r)).sqrt(), own - 2.0);
    let helps = r > 0.0 && p < 0.05;
    Ok(json!({
        "reading": if helps { "In past trials, what followed the look-alikes did hint at what came next." }
            else { "In past trials, what followed the look-alikes said nothing about what came next: take the matches as a picture, not a forecast." },
        "searches": searches, "matches": matches, "shapes": shapes, "paths": paths,
        "usual": { "windows": all.len(), "mean_after": mean(&all.iter().map(|v| shown(*v)).collect::<Vec<_>>()), "median_after": shown(quantile(&all, 0.5)), "rose": share(&all) },
        "track_record": { "trials": said.len(), "correlation": r, "p": p, "helps": helps,
            "same_side": mean(&said.iter().zip(&came).map(|(a, b)| f64::from((*a > 0.0) == (*b > 0.0))).collect::<Vec<_>>()) },
        "notes": ["Windows are compared by shape alone: each is brought to the same height and the same spread.",
            "The past trials search by distance, using only what was over at each moment."],
    }))
}

#[cfg(test)]
mod tests {
    use super::super::util::check::*;
    use super::*;

    #[test]
    fn warping_against_all_paths() {
        // The least over every way through a small table, tried one by one.
        fn all(a: &[f64], b: &[f64], i: usize, j: usize, band: usize) -> f64 {
            if i.abs_diff(j) > band {
                return f64::INFINITY;
            }
            let d = (a[i] - b[j]).powi(2);
            match (i, j) {
                (0, 0) => d,
                (0, _) => d + all(a, b, 0, j - 1, band),
                (_, 0) => d + all(a, b, i - 1, 0, band),
                _ => d + all(a, b, i - 1, j, band).min(all(a, b, i, j - 1, band)).min(all(a, b, i - 1, j - 1, band)),
            }
        }
        let e = normals(1, 14);
        for band in [0, 1, 2, 6] {
            near(warped(&e[..7], &e[7..], band, f64::INFINITY), (all(&e[..7], &e[7..], 6, 6, band) / 7.0).sqrt(), 1e-12);
        }
        near(warped(&e[..7], &e[7..], 0, f64::INFINITY), straight(&e[..7], &e[7..]), 1e-12);
        assert!(warped(&e[..7], &e[7..], 2, 1e-3).is_infinite());
    }

    #[test]
    fn a_planted_shape_is_found() {
        let mut x = summed(&normals(2, 400));
        // The last thirty rows are there once before, higher and three times as tall.
        let last = x[370..].to_vec();
        for i in 0..30 {
            x[100 + i] = 50.0 + 3.0 * last[i];
        }
        for band in [None, Some(3)] {
            let f = nearest(&x, 399, 30, 10, 4, band);
            assert_eq!(f[0].0, 129);
            near(f[0].1, 0.0, 1e-9);
            assert!(f.len() == 4 && f.windows(2).all(|w| w[0].1 <= w[1].1));
            assert!(f.iter().enumerate().all(|(i, a)| f[..i].iter().all(|b| a.0.abs_diff(b.0) >= 15)));
        }
    }

    #[test]
    fn a_search_knows_only_what_was_over_by_then() {
        let x = summed(&normals(3, 300));
        let mut other = x.clone();
        other[201..].iter_mut().for_each(|v| *v = 7.0 - 2.0 * *v);
        for band in [None, Some(2)] {
            let f = nearest(&x, 200, 20, 25, 5, band);
            assert_eq!(f, nearest(&other, 200, 20, 25, 5, band));
            // What followed each match had already happened at row 200.
            assert!(f.iter().all(|m| m.0 + 25 <= 200));
        }
    }

    #[test]
    fn walks_have_no_memory_and_waves_have() {
        let ask = |x: Vec<f64>| request(&Data { values: x, ..Data::default() }, json!({ "window": 20, "ahead": 5, "count": 5, "method": "both", "band": 0.1 })).unwrap();
        let helped = (0..6).filter(|s| ask(summed(&normals(30 + s, 400)))["track_record"]["helps"] == true).count();
        assert!(helped <= 1, "{helped}");
        let e = normals(4, 400);
        let wave = ask((0..400).map(|i| (i as f64 / 6.0).sin() * 5.0 + 0.3 * e[i]).collect());
        assert!(wave["track_record"]["helps"] == true && wave["track_record"]["correlation"].as_f64().unwrap() > 0.8);
    }
}
