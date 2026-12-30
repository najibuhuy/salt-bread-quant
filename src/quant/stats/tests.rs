//! `run` and `catalogue` as the server meets them: what is promised is there,
//! nothing outside JSON's numbers gets out, and no input makes it panic.

use super::catalogue::DATA;
use super::util::{within, ASSETS, ROWS};
use super::{catalogue, run};
use super::super::math::Rng;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::time::Duration;

/// Parts of a result that the page doesn't draw by themselves.
const NOT_SHOWN: [&str; 0] = [];

/// Bars of a market that wanders, with volatility that comes in clusters.
fn some_bars(n: usize, seed: u64) -> Value {
    let mut r = Rng::new(seed);
    let (mut c, mut s) = (100.0f64, 0.01f64);
    let rows: Vec<Value> = (0..n)
        .map(|i| {
            let z = r.normal();
            s = (0.000_004 + 0.9 * s * s + 0.08 * s * s * z * z).sqrt();
            let o = c * (0.2 * s * r.normal()).exp();
            c = o * (0.0002 + s * z).exp();
            let (h, l) = (o.max(c) * (0.5 * s * r.unit()).exp(), o.min(c) * (-0.5 * s * r.unit()).exp());
            json!({ "t": 1.6e12 + i as f64 * 864e5, "o": o, "h": h, "l": l, "c": c, "v": 1000.0 * (0.3 * r.normal()).exp() })
        })
        .collect();
    json!(rows)
}

/// Markets that share a force, the second one tied to the first.
fn some_assets(k: usize, n: usize, seed: u64) -> Value {
    let mut r = Rng::new(seed);
    let mut level = vec![4.0f64; k];
    let mut gap = 0.0;
    let mut closes = vec![vec![]; k];
    for _ in 0..n {
        let all = 0.007 * r.normal();
        for v in level.iter_mut() {
            *v += all + 0.01 * r.normal();
        }
        gap = 0.8 * gap + 0.01 * r.normal();
        if k > 1 {
            level[1] = level[0] + gap;
        }
        for (c, v) in closes.iter_mut().zip(&level) {
            c.push(v.exp());
        }
    }
    json!(closes.into_iter().enumerate().map(|(i, c)| json!({ "id": format!("M{i}"), "closes": c })).collect::<Vec<_>>())
}

fn entries() -> Vec<Value> {
    catalogue().as_array().unwrap().clone()
}

/// The same for every entry, on threads of their own: some take a while.
fn each_entry<T: Send>(f: impl Fn(&Value) -> T + Sync) -> Vec<T> {
    let all = entries();
    let f = &f;
    std::thread::scope(|s| all.iter().map(|e| s.spawn(move || f(e))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect())
}

fn inputs(e: &Value) -> Vec<Value> {
    e["inputs"].as_array().unwrap().clone()
}

fn takes(e: &Value, key: &str) -> bool {
    inputs(e).iter().any(|i| i["key"] == key)
}

/// The market data an entry asks for.
fn sample(e: &Value, n: usize) -> Map<String, Value> {
    let mut m = Map::new();
    for i in inputs(e) {
        match i["type"].as_str().unwrap() {
            "bars" => m.insert("bars".into(), some_bars(n, 5)),
            "assets" => m.insert("assets".into(), some_assets(6.min(i["max_items"].as_u64().unwrap() as usize), n, 6)),
            "series" => m.insert(i["key"].as_str().unwrap().into(), some_assets(1, n, 7)[0]["closes"].clone()),
            _ => None,
        };
    }
    m
}

/// serde_json turns NaN into null by itself, so look for numbers it can't have.
fn clean(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::Array(a) => a.iter().all(clean),
        Value::Object(o) => o.values().all(clean),
        _ => true,
    }
}

fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(v);
    }
    path.split('.').try_fold(v, |v, k| v.get(k)).filter(|v| !v.is_null())
}

/// Whether what an output shows is really there, column by column. A column
/// that is there in some rows only is reported as missing.
fn shows(result: &Value, o: &Value) -> Result<bool, String> {
    let key = o["key"].as_str().unwrap();
    let Some(v) = at(result, key) else { return Ok(false) };
    let bad = |what: &str| Err(format!("{key}: {what}"));
    let has = |v: &Value, k: &str| match v {
        Value::Array(rows) => rows.iter().any(|r| r.get(k).is_some_and(|x| !x.is_null())),
        _ => v.get(k).is_some_and(Value::is_array),
    };
    match o["show"].as_str() {
        None => match o["type"].as_str().unwrap() {
            "text" if v.is_string() => Ok(true),
            "boolean" if v.is_boolean() => Ok(true),
            "integer" | "time" if v.as_f64().is_some_and(|x| x.fract() == 0.0) => Ok(true),
            "number" | "rate" | "money" if v.is_number() => Ok(true),
            t => bad(&format!("not a {t}: {v}")),
        },
        Some("note") => if v.is_string() || v.as_array().is_some_and(|a| a.iter().all(Value::is_string)) { Ok(true) } else { bad("no sentence") },
        Some("table") => if v.is_array() { Ok(true) } else { bad("no list") },
        Some("bars") if o.get("name").is_none() => if v.is_object() { Ok(true) } else { bad("no object") },
        Some("bars") => if v.is_array() && has(v, o["name"].as_str().unwrap()) && has(v, o["value"].as_str().unwrap()) { Ok(true) } else { bad("no name or value") },
        Some("matrix") => {
            let (r, c) = (at(result, o["rows"].as_str().unwrap()), at(result, o["cols"].as_str().unwrap()));
            let (Some(r), Some(c)) = (r.and_then(Value::as_array), c.and_then(Value::as_array)) else { return bad("no names") };
            let m = v.as_array().unwrap();
            if m.len() == r.len() && m.iter().all(|row| row.as_array().is_some_and(|x| x.len() == c.len())) { Ok(true) } else { bad("not the shape of its names") }
        }
        Some("line") => {
            if let Some(f) = o.get("first") {
                if at(result, f.as_str().unwrap()).and_then(Value::as_u64).is_none() {
                    return bad("no first row");
                }
            }
            if let Value::Object(lists) = v {
                let long: HashSet<usize> = lists.values().filter_map(|l| l.as_array().map(Vec::len)).collect();
                if long.len() > 1 {
                    return bad("lists of different lengths");
                }
            }
            match o["x"].as_str() {
                Some(x) if x != "@rows" && !has(v, x) => bad("no x"),
                _ => Ok(true),
            }
        }
        Some(s) => bad(&format!("unknown kind {s}")),
    }
}

/// The columns of a table or the lines of a chart that hold something.
fn parts(result: &Value, o: &Value) -> Vec<String> {
    let Some(v) = at(result, o["key"].as_str().unwrap()) else { return vec![] };
    let list = o.get("columns").or(o.get("lines")).and_then(Value::as_array).cloned().unwrap_or_default();
    let holds = |k: &str| match v {
        Value::Array(rows) => rows.iter().any(|r| r.get(k).is_some_and(|x| !x.is_null())),
        _ => v.get(k).and_then(Value::as_array).is_some_and(|a| a.iter().any(|x| !x.is_null())),
    };
    list.iter().filter_map(|c| c["key"].as_str()).filter(|k| holds(k)).map(String::from).collect()
}

/// The quickest settings, for runs whose marks don't matter.
fn quick(e: &Value, m: &mut Map<String, Value>) {
    for (k, v) in [("trees", 10), ("folds", 2), ("origins", 5), ("most_order", 1)] {
        if takes(e, k) {
            m.insert(k.into(), json!(v));
        }
    }
}

/// Every run of an entry worth making: the defaults, each choice, and its own
/// numbers in place of a market.
fn runs(e: &Value) -> Vec<(String, Map<String, Value>)> {
    let name = e["name"].as_str().unwrap();
    let n = match name { "learn" => 300, "garch" => 410, "forecast" => 80, _ => 300 };
    let base = sample(e, n);
    let mut out = vec![("the defaults".to_string(), base.clone())];
    for i in inputs(e) {
        let key = i["key"].as_str().unwrap();
        for o in i["options"].as_array().into_iter().flatten() {
            let mut m = base.clone();
            m.insert(key.into(), o["value"].clone());
            // A seasonal model alone needs a season, and no ready-made factor
            // one's own, which comes below.
            if name == "forecast" {
                m.insert("season".into(), json!(5));
            }
            quick(e, &mut m);
            if o["value"] == "none" {
                continue;
            }
            out.push((format!("{key} = {}", o["value"]), m));
        }
    }
    let mut own = |more: Value, without: &[&str]| {
        let mut m = base.clone();
        without.iter().for_each(|k| drop(m.remove(*k)));
        quick(e, &mut m);
        more.as_object().unwrap().iter().for_each(|(k, v)| drop(m.insert(k.clone(), v.clone())));
        out.push((format!("own numbers {:?}", more.as_object().unwrap().keys().collect::<Vec<_>>()), m));
    };
    let mut r = Rng::new(9);
    let mut some = |n: usize, s: f64| -> Vec<f64> { (0..n).map(|_| s * r.normal()).collect() };
    if takes(e, "returns") {
        own(json!({ "returns": some(300, 0.01) }), &["bars"]);
    }
    if takes(e, "values") {
        own(json!({ "values": some(300, 1.0) }), &["bars"]);
    }
    // A row without a price is left out, and the notes say so.
    if let Some(b) = base.get("bars") {
        let mut b = b.clone();
        b[7]["c"] = Value::Null;
        own(json!({ "bars": b }), &[]);
    } else if let Some(a) = base.get("assets") {
        let mut a = a.clone();
        a[0]["closes"][7] = Value::Null;
        own(json!({ "assets": a }), &[]);
    }
    match name {
        "compare" => own(json!({ "groups": [{ "name": "a", "values": some(30, 1.0) }, { "name": "b", "values": some(40, 2.0) }] }), &["assets"]),
        "chi_square" => {
            own(json!({ "counts": [12, 5, 7, 9], "columns": 2 }), &["bars"]);
            own(json!({ "counts": [12, 5, 7, 9], "expected": [0.25, 0.25, 0.25, 0.25] }), &["bars"]);
        }
        "regression" => {
            let x = some(200, 1.0);
            let y: Vec<f64> = x.iter().zip(some(200, 0.5)).map(|(x, e)| 2.0 * x + e).collect();
            let mut five = vec![json!({ "name": "x", "values": x })];
            five.extend((0..4).map(|i| json!({ "name": format!("z{i}"), "values": some(200, 1.0) })));
            own(json!({ "y": y, "x": five, "window": 40 }), &["assets"]);
            own(json!({ "window": 40 }), &[]);
        }
        "factor" => {
            let rows: Vec<Value> = (0..6).map(|i| json!({ "name": "mine", "id": format!("M{i}"), "values": some(300, 1.0) })).collect();
            own(json!({ "factors": rows, "built_in": "none" }), &[]);
            own(json!({ "factors": rows }), &[]);
        }
        "factor_regression" => own(json!({ "factor_returns": [{ "name": "size", "values": some(299, 0.01) }], "risk_free": vec![0.0001; 299] }), &["market"]),
        "breaks" => {
            let mut m = base["bars"].as_array().unwrap().clone();
            m.iter_mut().skip(150).for_each(|b| ["o", "h", "l", "c"].iter().for_each(|k| b[*k] = json!(b[*k].as_f64().unwrap() * 2.0)));
            own(json!({ "bars": m, "on": "level" }), &[]);
        }
        "cointegration" => own(json!({ "assets": some_assets(2, 300, 8) }), &[]),
        "lead_lag" => {
            // The second market does what the first did two rows before.
            let mut a = some_assets(2, 300, 8);
            let first = a[0]["closes"].as_array().unwrap().clone();
            a[1]["closes"] = (0..300usize).map(|i| first[i.saturating_sub(2)].clone()).collect();
            own(json!({ "assets": a }), &[]);
        }
        "learn" => {
            own(json!({ "target": "triple_barrier", "model": "naive_bayes" }), &[]);
            own(json!({ "target": "return", "model": "linear" }), &[]);
        }
        _ => {}
    }
    out
}

#[test]
fn the_catalogue_keeps_its_promises() {
    let kinds = ["number", "integer", "money", "rate", "boolean", "text", "date", "choice", "numbers", "rates", "table", "assets", "bars", "series", "per_asset"];
    let all = entries();
    let names: HashSet<&str> = all.iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), all.len());
    let problems = each_entry(|e| {
        let mut problems = vec![];
        let name = e["name"].as_str().unwrap();
        for i in inputs(e) {
            assert!(kinds.contains(&i["type"].as_str().unwrap()), "{name}: {i}");
            // A default null means it may be left out, but not of a choice or a figure.
            if i["default"].is_null() && ["choice", "boolean"].contains(&i["type"].as_str().unwrap()) {
                problems.push(format!("{name}: {} has no default", i["key"]));
            }
            if let Some(w) = i.get("when") {
                let on = inputs(e).into_iter().find(|j| j["key"] == w["key"]).expect("a condition on another input");
                for v in w["is"].as_array().unwrap() {
                    assert!(on["options"].as_array().unwrap().iter().any(|o| o["value"] == *v), "{name}: {w}");
                }
            }
        }
        let outputs = e["outputs"].as_array().unwrap();
        assert_eq!(outputs[0]["show"], "note", "{name}");
        let (mut seen, mut columns_seen, mut keys) = (HashSet::new(), HashSet::new(), HashSet::new());
        for (what, m) in runs(e) {
            match run(name, Value::Object(m)) {
                Err(why) => problems.push(format!("{name} with {what}: {why}")),
                Ok(v) => {
                    assert!(clean(&v), "{name} with {what}");
                    v.as_object().unwrap().iter().filter(|(_, v)| !v.is_null()).for_each(|(k, _)| {
                        keys.insert(k.clone());
                    });
                    for (i, o) in outputs.iter().enumerate() {
                        match shows(&v, o) {
                            Ok(true) => drop(seen.insert(i)),
                            Ok(false) => {}
                            Err(why) => problems.push(format!("{name} with {what}: {why}")),
                        }
                        columns_seen.extend(parts(&v, o).into_iter().map(|c| (i, c)));
                    }
                }
            }
        }
        for (i, o) in outputs.iter().enumerate() {
            if !seen.contains(&i) {
                problems.push(format!("{name}: nothing ever at '{}'", o["key"]));
            }
            for c in o.get("columns").or(o.get("lines")).and_then(Value::as_array).into_iter().flatten() {
                if seen.contains(&i) && !columns_seen.contains(&(i, c["key"].as_str().unwrap().to_string())) {
                    problems.push(format!("{name}: '{}' never has '{}'", o["key"], c["key"]));
                }
            }
        }
        for k in keys {
            let shown = outputs.iter().any(|o| {
                ["key", "first", "rows", "cols"].iter().filter_map(|p| o[*p].as_str()).any(|p| p.split('.').next() == Some(&k))
            });
            if !shown && !NOT_SHOWN.contains(&k.as_str()) {
                problems.push(format!("{name}: '{k}' isn't shown"));
            }
        }
        problems
    })
    .concat();
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// Leaving an input out, sending null, and sending its default are the same;
/// numbers past a limit are turned away, by name.
#[test]
fn inputs_are_held_to_their_limits() {
    for e in entries().iter().filter(|e| !["learn", "forecast", "garch", "similar", "factor"].contains(&e["name"].as_str().unwrap())) {
        let name = e["name"].as_str().unwrap();
        let base = sample(e, 120);
        let plain = run(name, json!(base));
        let (mut spelt, mut nulls) = (base.clone(), base.clone());
        for i in inputs(e) {
            let key = i["key"].as_str().unwrap();
            if !base.contains_key(key) {
                spelt.insert(key.into(), i["default"].clone());
                nulls.insert(key.into(), Value::Null);
            }
            for (end, step) in [("max", 1.0), ("min", -1.0)] {
                if let Some(x) = i.get(end).and_then(Value::as_f64) {
                    let mut m = base.clone();
                    m.insert(key.into(), json!(x + step));
                    let why = run(name, json!(m)).unwrap_err();
                    assert!(why.contains(i["label"].as_str().unwrap()), "{name} {key}: {why}");
                }
            }
            if ["number", "integer", "rate", "choice", "boolean", "table", "numbers"].contains(&i["type"].as_str().unwrap()) {
                let mut m = base.clone();
                m.insert(key.into(), json!({ "a": "b" }));
                assert!(run(name, json!(m)).is_err(), "{name} {key}");
            }
        }
        assert_eq!(plain, run(name, json!(spelt)), "{name}");
        assert_eq!(plain, run(name, json!(nulls)), "{name}");
    }
    assert!(run("nothing", json!({})).unwrap_err().contains("describe"));
    assert!(run("describe", json!([1, 2])).is_err());
    assert!(run("describe", json!({ "bars": some_bars(50, 1), "lag": 3 })).unwrap_err().contains("'lag'"));
    assert!(run("pca", json!({ "bars": some_bars(50, 1) })).unwrap_err().contains("'bars'"));
    // A whole number may arrive as 20.0, half a one may not.
    assert!(run("describe", json!({ "bars": some_bars(50, 1), "lags": 20.0 })).is_ok());
    assert!(run("describe", json!({ "bars": some_bars(50, 1), "lags": 20.5 })).is_err());
}

/// Whatever comes in, a result or a sentence comes out.
#[test]
fn bad_input_never_panics() {
    let bar = |c: Value| json!({ "t": 1.0, "o": c, "h": c, "l": c, "c": c, "v": 0 });
    let bars = |f: &dyn Fn(usize) -> Value, n: usize| json!((0..n).map(f).collect::<Vec<_>>());
    let mut r = Rng::new(3);
    let mut noise: Vec<f64> = (0..400).map(|_| r.normal()).collect();
    let steps: Vec<f64> = noise.iter().map(|z| (20.0 * z).exp()).collect();
    let odd: Vec<Value> = vec![
        json!([]), json!(null), json!("x"), json!(7), json!({}), json!([null]), json!([1, "a", null]), json!([{}]),
        bars(&|_| bar(json!(100)), 60), bars(&|_| bar(json!(null)), 60), bars(&|_| bar(json!(0)), 60), bars(&|i| bar(json!(-(i as f64))), 60),
        bars(&|i| bar(json!(1.0 + i as f64)), 260), bars(&|i| bar(json!(if i % 2 == 0 { 1e15 } else { 1e-12 })), 260), bars(&|i| bar(json!(steps[i])), 400),
        bars(&|i| bar(json!(if i == 100 { 101.0 } else { 100.0 })), 260), bars(&|i| bar(if i % 3 == 0 { json!(null) } else { json!(50.0 + noise[i]) }), 400),
        bars(&|i| json!({ "t": 400 - i as i64, "o": 1, "h": 0.5, "l": 2, "c": 50.0 + noise[i], "v": null }), 400),
    ];
    let mut lists: Vec<Vec<Value>> = [1, 2, 3, 5, 8, 13, 30, 60].iter().map(|n| (0..*n).map(|i| json!(100.0 + noise[i])).collect()).collect();
    lists.push(vec![json!(100); 300]);
    lists.push(vec![json!(null); 300]);
    lists.push((0..300).map(|i| json!(1.0 + i as f64)).collect());
    lists.push((0..300).map(|i| json!(if i % 2 == 0 { 1e15 } else { 1e-12 })).collect());
    lists.push((0..300).map(|i| if i % 4 == 0 { json!(null) } else { json!(noise[i]) }).collect());
    lists.push((0..300).map(|i| json!(1e300 * noise[i])).collect());
    lists.push((0..300).map(|i| json!(1e-300 * noise[i])).collect());
    noise.iter_mut().for_each(|v| *v *= 0.01);
    lists.push(noise.iter().map(|v| json!(v)).collect());
    let asked: usize = each_entry(|e| {
        let mut asked = 0;
        let name = e["name"].as_str().unwrap();
        // Forecasts fit eight models five times over, so fewer rows for them.
        let slow = name == "forecast";
        let base = sample(e, if slow { 45 } else { 210 });
        let mut try_one = |m: Map<String, Value>| {
            asked += 1;
            if let Ok(v) = run(name, Value::Object(m)) {
                assert!(clean(&v), "{name}");
            }
        };
        for i in inputs(e) {
            let key = i["key"].as_str().unwrap();
            let bad: Vec<Value> = match i["type"].as_str().unwrap() {
                "bars" => odd.clone(),
                "assets" => {
                    let same = |l: &Vec<Value>, k: usize| json!((0..k).map(|i| json!({ "id": format!("M{i}"), "closes": l })).collect::<Vec<_>>());
                    let mut v = odd.clone();
                    v.extend(lists.iter().flat_map(|l| [same(l, 1), same(l, 2), same(l, 6)]));
                    // One of them is flat, short, or missing half its rows.
                    for l in [&lists[8], &lists[4], &lists[12]] {
                        let mut a = base["assets"].as_array().unwrap().clone();
                        a[1]["closes"] = json!(l);
                        v.push(json!(a));
                    }
                    v.push(json!([{ "id": "A", "closes": lists[7] }, { "id": "A", "closes": lists[7] }]));
                    v
                }
                "numbers" | "rates" | "series" => lists.iter().map(|l| json!(l)).chain(odd[..8].iter().cloned()).collect(),
                "table" => lists.iter().flat_map(|l| [json!([{ "name": "a", "id": "M0", "values": l }]), json!([{ "name": "a", "id": "M0", "values": l }, { "name": "b", "id": "M1", "values": l }])]).chain(odd[..8].iter().cloned()).collect(),
                // The most work there can be is for `the_largest_requests`.
                "number" | "integer" | "rate" => {
                    let most = match key { "most_order" => json!(1), "origins" | "trees" => json!(12), _ => i["max"].clone() };
                    vec![i["min"].clone(), most, json!(-1), json!(1e300), json!("1"), json!(0.3)]
                }
                "choice" => i["options"].as_array().unwrap().iter().map(|o| o["value"].clone()).collect(),
                _ => vec![json!(true), json!(false), json!(3)],
            };
            for mut v in bad {
                if let (true, Some(rows)) = (slow, v.as_array_mut()) {
                    rows.truncate(45);
                }
                let mut m = base.clone();
                quick(e, &mut m);
                if slow && ["ahead", "level", "origins", "scale"].contains(&key) {
                    m.insert("model".into(), json!("theta"));
                }
                if ["values", "returns", "y", "groups", "counts"].contains(&key) {
                    DATA.iter().for_each(|k| drop(m.remove(*k)));
                }
                m.insert(key.into(), v);
                try_one(m);
            }
        }
        try_one(Map::new());
        for n in [1, 2, 3, 5, 10, 20, 40, 80] {
            let mut m = sample(e, n);
            quick(e, &mut m);
            try_one(m);
        }
        asked
    })
    .iter()
    .sum();
    assert!(asked > 500, "{asked}");
}

/// Too much of anything is refused in words, before any work.
#[test]
fn too_much_is_refused() {
    let long = json!(vec![1.0; ROWS + 1]);
    assert!(run("describe", json!({ "returns": long })).unwrap_err().contains("5000"));
    assert!(run("describe", json!({ "bars": some_bars(ROWS + 1, 1) })).unwrap_err().contains("5000"));
    let many: Vec<Value> = (0..=ASSETS).map(|i| json!({ "id": format!("M{i}"), "closes": [1, 2, 3] })).collect();
    assert!(run("pca", json!({ "assets": many })).unwrap_err().contains("50"));
    // Nested lists count in full, however they are cut up.
    let deep: Vec<Value> = (0..400).map(|i| json!({ "name": "a", "id": format!("M{i}"), "values": vec![1.0; ROWS] })).collect();
    assert!(run("factor", json!({ "assets": some_assets(6, 100, 1), "factors": deep })).is_err());
}

/// Whatever was guessed, the clock has the last word: with no time at all the
/// long ones give up, though some of their parts may do without a fit.
#[test]
fn the_clock_stops_what_takes_long() {
    for e in entries().iter().filter(|e| ["forecast", "learn", "garch", "factor"].contains(&e["name"].as_str().unwrap())) {
        let name = e["name"].as_str().unwrap();
        let why = within(Duration::ZERO, || super::answer(name, json!(sample(e, 250)))).unwrap_err();
        assert!(why.contains("too long"), "{name}: {why}");
    }
    assert!(run("describe", json!({ "bars": some_bars(60, 1) })).is_ok());
}

/// Not part of a usual run: how long the largest requests take, for the
/// factors given to `afford`. In a release build none may pass 5 seconds.
#[test]
#[ignore = "minutes; run with --release -- --ignored --nocapture the_largest"]
fn the_largest_requests() {
    let costly = ["trees", "folds", "depth", "neighbours", "origins", "most_order", "lags", "most", "count", "states", "band", "ahead", "groups", "window"];
    let mut late = vec![];
    for e in entries() {
        let name = e["name"].as_str().unwrap();
        let (mut worst, mut worst_what, mut ran, mut refused) = (0.0f64, String::new(), 0, HashSet::new());
        for n in [ROWS, 3500, 2500, 1500, 900, 500, 250] {
            let mut base = sample(&e, n);
            if let Some(i) = inputs(&e).iter().find(|i| i["type"] == "assets") {
                base.insert("assets".into(), some_assets(i["max_items"].as_u64().unwrap() as usize, n, 6));
            }
            let mut tries = vec![("defaults".to_string(), base.clone())];
            let with = |m: &Map<String, Value>, k: &str, v: &Value| {
                let mut m = m.clone();
                m.insert(k.into(), v.clone());
                m
            };
            for i in inputs(&e) {
                let key = i["key"].as_str().unwrap();
                for v in i["options"].as_array().into_iter().flatten().map(|o| &o["value"]).chain(i.get("min")).chain(i.get("max")) {
                    tries.push((format!("{key} = {v}"), with(&base, key, v)));
                }
            }
            // Everything that costs time at once, and all of it but one.
            let top: Vec<Value> = inputs(&e).into_iter().filter(|i| costly.contains(&i["key"].as_str().unwrap()) && i.get("max").is_some()).collect();
            for leave in 0..=top.len() {
                let m = top.iter().enumerate().filter(|(j, _)| *j != leave).fold(base.clone(), |m, (_, i)| with(&m, i["key"].as_str().unwrap(), &i["max"]));
                tries.push((format!("all but {}", top.get(leave).map_or("none", |i| i["key"].as_str().unwrap())), m));
            }
            if name == "factor" {
                let mut r = Rng::new(4);
                let own: Vec<Value> = (0..8 * ASSETS)
                    .map(|i| json!({ "name": format!("f{}", i / ASSETS), "id": format!("M{}", i % ASSETS), "values": (0..n).map(|_| r.normal()).collect::<Vec<_>>() }))
                    .collect();
                tries.push(("8 of one's own".into(), with(&with(&base, "factors", &json!(own)), "built_in", &json!("none"))));
            }
            if name == "forecast" {
                tries.push(("a large order".into(), with(&with(&with(&base, "model", &json!("arima")), "order", &json!([5, 1, 5])), "origins", &json!(60))));
            }
            for (what, m) in tries {
                let start = std::time::Instant::now();
                let answer = run(name, Value::Object(m));
                let took = start.elapsed().as_secs_f64();
                ran += 1;
                if answer.is_err_and(|e| e.contains("this would take") || e.contains("this took longer")) {
                    refused.insert(format!("{n} {what}"));
                }
                if took > worst {
                    (worst, worst_what) = (took, format!("{n} rows, {what}"));
                }
                if took > 5.0 {
                    late.push(format!("{name}, {n} rows, {what}: {took:.1} s"));
                }
            }
        }
        println!("{name}: at most {worst:.2} s ({worst_what}); {} of {ran} refused {}", refused.len(), if refused.len() < 40 { format!("{refused:?}") } else { String::new() });
    }
    assert!(late.is_empty(), "{late:#?}");
}
