//! Learning which way a market goes next, and the trial that says whether
//! anything was learnt: judged only on rows the learner has not seen, against
//! always giving the commoner answer.

use super::super::math::*;
use super::data::Data;
use super::features::*;
use super::hypothesis::{corrected, options};
use super::models::{fit, Fitted, Kind, Setup, HIDDEN, KINDS, ROUNDS};
use super::util::*;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct Scores {
    pub accuracy: f64,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    pub auc: f64,
    pub log_loss: f64,
    pub brier: f64,
}

/// Chance that a rise is given a higher number than a fall (Mann and Whitney).
pub fn auc(p: &[f64], y: &[f64]) -> f64 {
    let up = y.iter().filter(|v| **v > 0.5).count() as f64;
    let down = y.len() as f64 - up;
    let sum: f64 = ranks(p).iter().zip(y).filter(|(_, y)| **y > 0.5).map(|(r, _)| r).sum();
    (sum - up * (up + 1.0) / 2.0) / (up * down)
}

fn log_loss(p: f64, y: f64) -> f64 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    -(y * p.ln() + (1.0 - y) * (1.0 - p).ln())
}

/// Precision and the rest speak of rises.
pub fn scores(p: &[f64], y: &[f64]) -> Scores {
    let n = y.len() as f64;
    let count = |f: &dyn Fn(bool, bool) -> bool| p.iter().zip(y).filter(|(p, y)| f(**p > 0.5, **y > 0.5)).count() as f64;
    let (hit, said, were) = (count(&|a, b| a && b), count(&|a, _| a), count(&|_, b| b));
    Scores {
        accuracy: count(&|a, b| a == b) / n,
        precision: hit / said,
        recall: hit / were,
        f1: 2.0 * hit / (said + were),
        auc: auc(p, y),
        log_loss: p.iter().zip(y).map(|(p, y)| log_loss(*p, *y)).sum::<f64>() / n,
        brier: p.iter().zip(y).map(|(p, y)| (p - y).powi(2)).sum::<f64>() / n,
    }
}

/// A fold with its rows scaled by its own lessons.
struct Fold {
    learn: Vec<Vec<f64>>,
    learn_y: Vec<f64>,
    exam: Vec<Vec<f64>>,
    exam_y: Vec<f64>,
    base: f64,
}

fn prepare(x: &[Vec<f64>], y: &[f64], s: &Split) -> Fold {
    let scale = Scaler::fit(x, &s.train);
    let learn_y: Vec<f64> = s.train.iter().map(|&i| y[i]).collect();
    Fold {
        learn: s.train.iter().map(|&i| scale.apply(&x[i])).collect(),
        exam: s.test.clone().map(|i| scale.apply(&x[i])).collect(),
        exam_y: y[s.test.clone()].to_vec(),
        base: mean(&learn_y),
        learn_y,
    }
}

/// Rows an importance, or a look at the lessons, is measured on in each fold.
const FEW: usize = 300;

/// How much worse the answers get when one column is shuffled among the rows
/// (Breiman, 2001): on unseen rows, so a column the model only learnt by heart
/// counts for nothing.
fn importance(folds: &[Fold], fitted: &[Fitted], classes: bool, seed: u64) -> Res<Vec<(f64, f64)>> {
    let mut rng = Rng::new(seed);
    let loss = |p: f64, y: f64| if classes { log_loss(p, y) } else { (p - y).powi(2) };
    let wide = folds.first().map_or(0, |f| f.exam[0].len());
    // Spread over the fold, so that it isn't one short spell.
    let picks: Vec<Vec<usize>> = folds.iter().map(|f| (0..f.exam.len()).step_by(f.exam.len().div_ceil(FEW)).collect()).collect();
    let plain: Vec<Vec<f64>> =
        folds.iter().zip(fitted).zip(&picks).map(|((f, m), p)| p.iter().map(|&i| loss(m.at(&f.exam[i]), f.exam_y[i])).collect()).collect();
    (0..wide)
        .map(|j| {
            in_time()?;
            let worse: Vec<f64> = (0..folds.len())
                .map(|k| {
                    let (f, pick) = (&folds[k], &picks[k]);
                    let mut from = pick.clone();
                    shuffle(&mut from, &mut rng);
                    let all: f64 = pick
                        .iter()
                        .zip(&from)
                        .zip(&plain[k])
                        .map(|((&i, &other), before)| {
                            let mut row = f.exam[i].clone();
                            row[j] = f.exam[other][j];
                            loss(fitted[k].at(&row), f.exam_y[i]) - before
                        })
                        .sum();
                    all / pick.len() as f64
                })
                .collect();
            Ok((mean(&worse), stdev(&worse) / (worse.len() as f64).sqrt()))
        })
        .collect()
}

#[derive(Deserialize)]
struct Request {
    target: String,
    ahead: usize,
    model: String,
    scheme: String,
    folds: usize,
    embargo: Option<usize>,
    up: f64,
    down: f64,
    trees: usize,
    depth: usize,
    neighbours: usize,
    seed: u64,
}

struct Done {
    name: &'static str,
    kind: Kind,
    fitted: Vec<Fitted>,
    said: Vec<f64>,
    /// How good it is on rows it learnt from: the gap to the rest is what it
    /// only knows by heart.
    lessons: f64,
    p: f64,
}

pub fn request(data: &Data, o: Value) -> Res<Value> {
    let o: Request = options(o)?;
    let b = data.need_bars()?;
    need(b.len(), WARM + 150, "learning")?;
    moves(&b.iter().map(|b| b.c).collect::<Vec<_>>(), "the price")?;
    let classes = o.target != "return";
    let labels: Vec<Option<Label>> = match o.target.as_str() {
        "triple_barrier" => triple_barrier(b, o.ahead, o.up, o.down),
        _ => forward(b, o.ahead).into_iter().map(|l| l.map(|l| if classes { Label { y: f64::from(l.y > 0.0), ..l } } else { l })).collect(),
    };
    let mut x = features(b);
    let mut names = NAMES.to_vec();
    if b.iter().all(|b| b.v == 0.0) {
        names.pop();
        x.iter_mut().for_each(|r| { r.pop(); });
    }
    let newest = x[x.len() - 1].clone();
    let (at, known): (Vec<usize>, Vec<Label>) = (WARM..b.len()).filter_map(|i| labels[i].map(|l| (i, l))).unzip();
    let x: Vec<Vec<f64>> = at.iter().map(|i| x[i - WARM].clone()).collect();
    let y: Vec<f64> = known.iter().map(|l| l.y).collect();
    let end: Vec<usize> = known.iter().map(|l| l.end).collect();
    let embargo = o.embargo.unwrap_or(o.ahead);
    let cuts = splits(&at, &end, o.folds, embargo, o.scheme == "walk_forward");
    if cuts.is_empty() || cuts.iter().any(|s| s.train.len() < 60 || s.test.len() < 10) {
        return Err("too few bars for so many rounds, so long a look ahead and such a gap".into());
    }

    let set = Setup { classes, trees: o.trees, depth: o.depth, neighbours: o.neighbours, seed: o.seed };
    let mut notes = vec![];
    let mut kinds: Vec<(&str, &str, Kind)> = KINDS.iter().filter(|k| o.model == "all" || o.model == k.0).copied().collect();
    if !classes && kinds.len() > 1 {
        kinds.retain(|k| k.2 != Kind::Bayes);
        notes.push("Naive Bayes was left out: it tells rises from falls and has no answer for the size of a return.");
    }
    let (n, wide, folds) = (y.len() as f64, names.len() as f64, cuts.len() as f64);
    let (trees, depth) = (o.trees as f64, o.depth as f64);
    // Rows asked about in all: the exams, the importances, the lessons.
    let looks = (wide + 1.0) * folds * (FEW as f64).min(n / folds) + n + FEW as f64;
    afford(
        kinds
            .iter()
            .map(|k| match k.2 {
                Kind::Neighbours => looks * n * wide * 0.7,
                Kind::Forest => trees * ((folds + 1.0) * n * depth * 14.0 + looks * depth * 2.5),
                Kind::Boosted => trees * ((folds + 1.0) * n * (depth.min(3.0) * wide + 12.0) + looks * depth.min(3.0) * 2.5),
                Kind::Network => (folds + 1.0) * n * ROUNDS as f64 * HIDDEN as f64 * (wide + 12.0) * 1.2,
                _ => (folds + 1.0) * n * wide * wide * 12.0,
            })
            .sum(),
    )?;

    let ready: Vec<Fold> = cuts.iter().map(|s| prepare(&x, &y, s)).collect();
    let truth: Vec<f64> = ready.iter().flat_map(|f| f.exam_y.iter().copied()).collect();
    // What is there without a model: the commoner answer, or the average, of
    // the lessons of each fold.
    let plain: Vec<f64> = ready.iter().flat_map(|f| vec![f.base; f.exam_y.len()]).collect();
    // Answers that look `ahead` bars on share most of what they see.
    let shared = (o.ahead - 1).max(nw_lags(truth.len()));
    let good = |p: f64, y: f64| if classes { f64::from((p > 0.5) == (y > 0.5)) } else { -(p - y).powi(2) };
    let mut done: Vec<Done> = vec![];
    for (_, name, kind) in kinds {
        let fitted = ready.iter().map(|f| fit(kind, &f.learn, &f.learn_y, &set)).collect::<Res<Vec<Fitted>>>()?;
        in_time()?;
        let said: Vec<f64> = ready.iter().zip(&fitted).flat_map(|(f, m)| f.exam.iter().map(|r| m.at(r)).collect::<Vec<_>>()).collect();
        let gain: Vec<f64> = (0..truth.len()).map(|i| good(said[i], truth[i]) - good(plain[i], truth[i])).collect();
        let last = &ready[ready.len() - 1];
        let own = (0..last.learn.len()).step_by(last.learn.len().div_ceil(FEW));
        let lessons = mean(&own.map(|i| good(fitted[fitted.len() - 1].at(&last.learn[i]), last.learn_y[i])).collect::<Vec<_>>());
        done.push(Done { name, kind, p: better_chance(&gain, shared), fitted, said, lessons });
    }
    // The more models tried, the likelier that one shines by luck.
    let sure = corrected(&done.iter().map(|d| d.p).collect::<Vec<_>>())[1].clone();
    let loss = |p: &[f64]| mean(&p.iter().zip(&truth).map(|(p, y)| if classes { log_loss(*p, *y) } else { (p - y).powi(2) }).collect::<Vec<_>>());
    let base = scores(&plain, &truth);
    let flat = loss(&plain);

    // Learnt from every known row, asked about the newest bar.
    let every: Vec<usize> = (0..y.len()).collect();
    let newest = Scaler::fit(&x, &every).apply(&newest);
    let all = prepare(&x, &y, &Split { train: every, test: 0..1 });
    let (mut rows, mut folds) = (vec![], vec![]);
    for (d, sure) in done.iter().zip(&sure) {
        let next = fit(d.kind, &all.learn, &all.learn_y, &set).map(|m| m.at(&newest)).ok();
        let better = *sure < 0.05;
        if !classes {
            let own = loss(&d.said);
            let side = mean(&d.said.iter().zip(&truth).map(|(p, y)| f64::from((*p > 0.0) == (*y > 0.0))).collect::<Vec<_>>());
            rows.push(json!({
                "model": d.name, "better": better, "p_corrected": sure, "explained": 1.0 - own / flat, "error": own.sqrt(),
                "rank_correlation": corr(&ranks(&d.said), &ranks(&truth)), "right_side": side,
                "explained_in_lessons": 1.0 + d.lessons / autocov(&ready[ready.len() - 1].learn_y, 0), "expected_return": next,
            }));
            continue;
        }
        let s = scores(&d.said, &truth);
        rows.push(json!({
            "model": d.name, "better": better, "accuracy": s.accuracy, "base_accuracy": base.accuracy, "p_corrected": sure,
            "accuracy_in_lessons": d.lessons, "auc": s.auc, "precision": s.precision, "recall": s.recall, "f1": s.f1,
            "log_loss": s.log_loss, "log_loss_better": s.log_loss < base.log_loss, "brier": s.brier, "chance_of_rise": next,
        }));
        let mut from = 0;
        for (k, f) in ready.iter().enumerate() {
            let part = from..from + f.exam_y.len();
            from = part.end;
            let s = scores(&d.said[part], &f.exam_y);
            folds.push(json!({ "model": d.name, "round": k + 1, "rows": f.exam_y.len(), "accuracy": s.accuracy, "auc": s.auc,
                "base_accuracy": scores(&vec![f.base; f.exam_y.len()], &f.exam_y).accuracy }));
        }
    }
    let best = done.iter().min_by(|a, b| loss(&a.said).total_cmp(&loss(&b.said))).unwrap_or(&done[0]);
    let mut weigh: Vec<(&str, f64, f64)> = names.iter().zip(importance(&ready, &best.fitted, classes, o.seed)?).map(|(n, (v, e))| (*n, v, e)).collect();
    weigh.sort_by(|a, b| b.1.total_cmp(&a.1));
    let any: Vec<&str> = done.iter().zip(&sure).filter(|(_, s)| **s < 0.05).map(|(d, _)| d.name).collect();
    let against = if classes { "always giving the commoner answer" } else { "always expecting the average return" };
    let mut reading = vec![if any.is_empty() {
        format!("No model is better than {against} on bars it hasn't seen: there is nothing here to trade on.")
    } else {
        format!("{} did better than {against} on unseen bars. Trading costs, and all the settings one could try, are not counted.", any.join(", "))
    }];
    let top = done.iter().zip(&sure).min_by(|a, b| a.0.p.total_cmp(&b.0.p));
    if let Some((d, sure)) = top.filter(|_| classes) {
        reading.push(format!(
            "The strongest, {}, was right {:.1}% of the time, against {:.1}% without a model ({} after counting the models tried).",
            d.name, 100.0 * scores(&d.said, &truth).accuracy, 100.0 * base.accuracy, chance(*sure)
        ));
    }
    notes.push("Models are judged only on bars kept apart from those they learnt from, and features are made of past bars only.");
    notes.push("Importance is measured on unseen bars: features that say the same share it, and near 0 or below means no use.");
    if o.scheme != "walk_forward" {
        notes.push("With purged folds the models also learn from bars after those they are judged on. No answer leaks, but it couldn't have been done at the time.");
    }
    let count = |h: i8| known.iter().filter(|l| l.hit == h).count();
    let mut out = json!({
        "reading": reading, "rows": y.len(), "judged_on": truth.len(), "gap": embargo,
        "baseline": if classes { json!({ "accuracy": base.accuracy, "log_loss": base.log_loss, "brier": base.brier, "share_of_rises": mean(&truth) }) }
            else { json!({ "error": flat.sqrt() }) },
        "importance": weigh.iter().map(|(n, v, e)| json!({ "name": n, "loss_added": v, "error": e })).collect::<Vec<_>>(),
        "importance_of": best.name,
        "splits": cuts.iter().enumerate().map(|(k, s)| json!({
            "round": k + 1, "learnt_from": s.train.len(), "judged_on": s.test.len(),
            "from": data.time(at[s.test.start]), "to": data.time(at[s.test.end - 1]) })).collect::<Vec<_>>(),
        "notes": notes,
    });
    out[if classes { "models" } else { "return_models" }] = json!(rows);
    if classes {
        out["folds"] = json!(folds);
    }
    if o.target == "triple_barrier" {
        out["barriers"] = json!({ "Reached the top first": count(1), "Reached the bottom first": count(-1), "Time ran out": count(0) });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::data::Bar;
    use super::super::features::tests::bars;
    use super::super::util::check::*;
    use super::*;

    #[test]
    fn scores_by_hand() {
        let (p, y) = ([0.9, 0.8, 0.4, 0.3, 0.6], [1.0, 0.0, 1.0, 0.0, 1.0]);
        let s = scores(&p, &y);
        near(s.accuracy, 0.6, 1e-12);
        near(s.precision, 2.0 / 3.0, 1e-12);
        near(s.recall, 2.0 / 3.0, 1e-12);
        near(s.f1, 2.0 / 3.0, 1e-12);
        // Of the six pairs of a rise and a fall, four are the right way round.
        near(s.auc, 4.0 / 6.0, 1e-12);
        near(s.brier, (0.01 + 0.64 + 0.36 + 0.09 + 0.16) / 5.0, 1e-12);
        near(s.log_loss, -(0.9f64.ln() + 0.2f64.ln() + 0.4f64.ln() + 0.7f64.ln() + 0.6f64.ln()) / 5.0, 1e-12);
        near(auc(&[0.5; 4], &[1.0, 0.0, 1.0, 0.0]), 0.5, 1e-12);
    }

    fn ask(b: Vec<Bar>, target: &str, model: &str, scheme: &str) -> Value {
        let data = Data { bars: b, ..Data::default() };
        request(&data, json!({ "target": target, "ahead": 1, "model": model, "scheme": scheme, "folds": 4, "embargo": null,
            "up": 1.0, "down": 1.0, "trees": 20, "depth": 3, "neighbours": 0, "seed": 1 })).unwrap()
    }

    #[test]
    fn nothing_is_found_in_noise() {
        let found: usize = (0..4)
            .flat_map(|s| ["linear", "decision_tree", "naive_bayes"].map(|m| (s, m)))
            .filter(|(s, m)| ask(bars(20 + s, 450), "direction", m, "walk_forward")["models"][0]["better"] == true)
            .count();
        assert!(found <= 2, "{found} of 12");
    }

    /// Bars whose return leans on the one before.
    fn leaning(seed: u64, n: usize) -> Vec<Bar> {
        let mut r = Rng::new(seed);
        let (mut p, mut last) = (100.0_f64, 0.0);
        (0..n)
            .map(|_| {
                last = 0.7 * last + 0.01 * r.normal();
                let o = p;
                p *= f64::exp(last);
                Bar { t: f64::NAN, o, h: o.max(p) * 1.001, l: o.min(p) * 0.999, c: p, v: 0.0 }
            })
            .collect()
    }

    #[test]
    fn what_is_there_is_found() {
        // By theory the sign is right 50% + asin(0.7)/π = 74.7% of the time.
        for (scheme, model) in [("walk_forward", "random_forest"), ("purged", "linear")] {
            let r = ask(leaning(1, 600), "direction", model, scheme);
            let m = &r["models"][0];
            assert!(m["better"] == true && m["accuracy"].as_f64().unwrap() > 0.65, "{m}");
            assert!(r["importance"][0]["loss_added"].as_f64().unwrap() > 0.005);
        }
        let r = ask(leaning(2, 600), "return", "linear", "walk_forward");
        assert!(r["return_models"][0]["explained"].as_f64().unwrap() > 0.25);
    }

    /// Exams set before a change of the future give the same marks after it.
    #[test]
    fn marks_do_not_depend_on_what_comes_later() {
        let b = bars(9, 420);
        let mut other = b.clone();
        other[380..].iter_mut().for_each(|b| { b.c *= 2.0; b.h *= 2.5; b.v *= 9.0; });
        let ready = |b: &[Bar]| {
            let l = triple_barrier(b, 5, 1.0, 1.0);
            let x = features(b);
            let at: Vec<usize> = (WARM..415).collect();
            let y: Vec<f64> = at.iter().map(|&i| l[i].unwrap().y).collect();
            let end: Vec<usize> = at.iter().map(|&i| l[i].unwrap().end).collect();
            // The third of five forward folds ends well before bar 380.
            let s = splits(&at, &end, 5, 5, true).remove(2);
            assert!(at[s.test.end - 1] + 5 < 380);
            let f = prepare(&x, &y, &s);
            let set = Setup { classes: true, trees: 10, depth: 3, neighbours: 0, seed: 1 };
            KINDS.map(|(_, _, k)| { let m = fit(k, &f.learn, &f.learn_y, &set).unwrap(); f.exam.iter().map(|r| m.at(r)).collect::<Vec<_>>() })
        };
        assert_eq!(ready(&b), ready(&other));
    }
}
