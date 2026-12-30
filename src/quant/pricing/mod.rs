//! Prices and risks of options, bonds, rates, credit and mortgages. Pure
//! arithmetic on what is sent in: nothing here fetches or stores anything.

pub mod bonds;
pub mod credit;
pub mod curves;
pub mod exotics;
pub mod form;
pub mod mortgages;
pub mod options;
pub mod other;
pub mod rates;
pub mod spreads;
pub mod strategies;
pub mod tools;
pub mod volatility;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::sync::OnceLock;

fn read<T: DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|e| e.to_string())
}

/// Adds the entries of `more` to the object `out`.
fn join(out: &mut Value, more: Value) {
    if let (Value::Object(a), Value::Object(b)) = (out, more) {
        a.extend(b);
    }
}

fn forms() -> &'static Vec<Value> {
    static ALL: OnceLock<Vec<Value>> = OnceLock::new();
    ALL.get_or_init(|| {
        [
            options::forms(), exotics::forms(), strategies::forms(), volatility::forms(), bonds::forms(), spreads::forms(),
            curves::forms(), rates::forms(), credit::forms(), mortgages::forms(), other::forms(),
        ]
        .concat()
    })
}

/// Every calculation: its name, what it does and what it asks for.
pub fn catalogue() -> Value {
    json!(forms())
}

/// Runs the calculation `name`. What is left out of `input` takes the default
/// in the catalogue. A number that has no value comes back as null.
pub fn run(name: &str, input: Value) -> Result<Value, String> {
    let form = forms().iter().find(|f| f["name"] == name).ok_or_else(|| format!("there is no calculation called {name:?}"))?;
    let input = form::fill(form, input)?;
    match name {
        "option" => options::option(input),
        "implied_vol" => options::implied_vol(input),
        "exotic" => exotics::exotic(input),
        "strategy" => strategies::strategy(input),
        "smile" => volatility::smile(input),
        "surface" => volatility::surface(input),
        "vol_term" => volatility::vol_term(input),
        "chain" => volatility::chain(input),
        "bond" => bonds::bond(input),
        "floating_note" => bonds::floating_note(input),
        "bill" => bonds::bill(input),
        "immunise" => bonds::immunise(input),
        "cash_match" => bonds::cash_match(input),
        "spread" => spreads::spread(input),
        "curve" => curves::curve(input),
        "curve_fit" => curves::curve_fit(input),
        "swap" => rates::swap(input),
        "rate_option" => rates::rate_option(input),
        "fra" => rates::fra(input),
        "futures" => rates::futures(input),
        "short_rate" => rates::short_rate(input),
        "default_risk" => credit::default_risk(input),
        "cds" => credit::cds(input),
        "credit_loss" => credit::credit_loss(input),
        "rating" => credit::rating(input),
        "altman" => credit::altman(input),
        "mortgage" => mortgages::mortgage(input),
        "tranches" => mortgages::tranches(input),
        "prepayment" => mortgages::prepayment(input),
        "convertible" => other::convertible(input),
        "inflation_bond" => other::inflation_bond(input),
        "preferred" => other::preferred(input),
        "annuity" => other::annuity(input),
        "indexed_annuity" => other::indexed_annuity(input),
        "structured_note" => other::structured_note(input),
        "leveraged_fund" => other::leveraged_fund(input),
        "roll_yield" => other::roll_yield(input),
        "after_tax" => other::after_tax(input),
        _ => Err(format!("{name} is described but not built")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Results that only repeat what was chosen.
    const NOT_SHOWN: [&str; 3] = ["model", "kind", "shape"];

    /// Inputs that bring out what the defaults leave out.
    fn more(name: &str) -> Vec<Value> {
        match name {
            "option" => vec![json!({"model": "american_baw", "side": "put"})],
            "spread" => vec![json!({"years": 5.3})],
            "short_rate" => vec![json!({"model": "cir", "volatility": 0.1})],
            _ => vec![],
        }
    }

    /// Every way to choose one thing, the rest as it comes.
    fn runs(form: &Value) -> Vec<Value> {
        let mut all = vec![json!({})];
        for i in form["inputs"].as_array().unwrap().iter().filter(|i| i["type"] == "choice") {
            all.extend(i["options"].as_array().unwrap().iter().map(|o| json!({i["key"].as_str().unwrap(): o["value"]})));
        }
        all.extend(more(form["name"].as_str().unwrap()));
        all
    }

    fn at<'a>(v: &'a Value, path: &str) -> &'a Value {
        if path.is_empty() { v } else { path.split('.').fold(v, |v, k| &v[k]) }
    }

    /// The keys an output reads inside what it points at.
    fn inner(o: &Value) -> Vec<&str> {
        let listed = ["lines", "columns"].into_iter().flat_map(|k| o[k].as_array().into_iter().flatten()).filter_map(|c| c["key"].as_str());
        listed.chain(["x", "name", "value"].into_iter().filter_map(|k| o[k].as_str())).collect()
    }

    #[test]
    fn every_form_runs_as_it_comes_and_shows_all_it_finds() {
        let types = ["number", "integer", "money", "rate", "boolean", "text", "date"];
        for form in catalogue().as_array().unwrap() {
            let name = form["name"].as_str().unwrap();
            for key in ["group", "label", "about"] {
                assert!(form[key].as_str().is_some_and(|s| !s.is_empty()), "{name} lacks {key}");
            }
            let outputs = form["outputs"].as_array().unwrap();
            let shown: HashSet<&str> = outputs.iter().map(|o| o["key"].as_str().unwrap().split('.').next().unwrap()).collect();
            let results: Vec<Value> = runs(form)
                .into_iter()
                .map(|input| run(name, input.clone()).unwrap_or_else(|e| panic!("{name} {input}: {e}")))
                .collect();
            for r in &results {
                for key in r.as_object().unwrap().keys() {
                    assert!(shown.contains(key.as_str()) || NOT_SHOWN.contains(&key.as_str()), "{name} doesn't show {key}");
                }
            }
            for o in outputs {
                let key = o["key"].as_str().unwrap();
                let found: Vec<&Value> = results.iter().map(|r| at(r, key)).filter(|v| !v.is_null()).collect();
                assert!(!found.is_empty(), "{name}: nothing is ever at {key}");
                for shown in [vec![o], ["lines", "columns"].iter().flat_map(|k| o[*k].as_array().into_iter().flatten()).collect()].concat() {
                    assert!(shown["type"].is_null() || types.contains(&shown["type"].as_str().unwrap()), "{name}: {shown}");
                }
                for field in inner(o) {
                    // A list of rows, or an object of lists.
                    let has = |v: &&Value| match v {
                        Value::Array(rows) => rows.iter().any(|r| !r[field].is_null()),
                        v => v[field].is_array(),
                    };
                    // Nothing is wrong in the defaults, and nobody pays early in them.
                    let empty = found.iter().all(|v| v.as_array().is_some_and(|a| a.is_empty()));
                    assert!(empty && ["calls", "distribution.arbitrage_at_strikes"].contains(&key) || found.iter().any(has), "{name}: no {field} in {key}");
                }
                if o["show"] == "matrix" {
                    let (down, across) = (o["rows"].as_str().unwrap(), o["cols"].as_str().unwrap());
                    let size = |v: &Value| v.as_array().unwrap().len();
                    results.iter().for_each(|r| {
                        assert_eq!(size(at(r, key)), size(at(r, down)), "{name} {key}");
                        assert_eq!(size(&at(r, key)[0]), size(at(r, across)), "{name} {key}");
                    });
                }
                if o["show"].is_null() {
                    let fits = |v: &&Value| match o["type"].as_str().unwrap() {
                        "boolean" => v.is_boolean(),
                        "text" | "date" => v.is_string(),
                        _ => v.is_number(),
                    };
                    assert!(found.iter().all(fits), "{name}: {key} is no {}", o["type"]);
                }
            }
        }
    }

    #[test]
    fn inputs_follow_the_format() {
        let mut names = HashSet::new();
        for form in catalogue().as_array().unwrap() {
            assert!(names.insert(form["name"].as_str().unwrap().to_string()));
            let inputs = form["inputs"].as_array().unwrap();
            let keys: HashSet<&str> = inputs.iter().map(|i| i["key"].as_str().unwrap()).collect();
            assert_eq!(keys.len(), inputs.len(), "{} asks for something twice", form["name"]);
            for i in inputs {
                let label = i["label"].as_str().unwrap();
                assert!(!label.is_empty() && i.get("default").is_some() && i["required"].is_null(), "{i}");
                if let Some(key) = i["when"]["key"].as_str() {
                    let on = inputs.iter().find(|j| j["key"] == key).unwrap();
                    let options: Vec<&Value> = on["options"].as_array().unwrap().iter().map(|o| &o["value"]).collect();
                    assert!(i["when"]["is"].as_array().unwrap().iter().all(|v| options.contains(&v)), "{i}");
                }
            }
        }
        assert_eq!(names.len(), 38);
        assert!(run("nothing", json!({})).is_err());
    }

    /// Everything a value could be, for one input.
    fn odd(i: &Value) -> Vec<Value> {
        let mut all = vec![
            json!(0.0), json!(-1.0), json!(1e-300), json!(1e300), json!(-1e300), json!(1), json!("x"), json!(""), json!([]), json!({}), json!(true),
            json!([null]), json!([{}]), json!([1e300, -1e300]), json!(f64::NAN), json!([f64::INFINITY]),
        ];
        for k in ["min", "max"] {
            if !i[k].is_null() {
                all.push(i[k].clone());
                all.push(json!([i[k]]));
            }
        }
        all.extend(i["options"].as_array().into_iter().flatten().map(|o| o["value"].clone()));
        if i["type"] == "table" {
            // One column at a time at its ends, in the rows that come with the form.
            let mut rows: Vec<Value> = i["default"].as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                let some = |c: &Value| c["options"][0]["value"].as_str().map_or(json!(1.0), |s| json!(s));
                rows = vec![Value::Object(i["columns"].as_array().unwrap().iter().map(|c| (c["key"].as_str().unwrap().into(), some(c))).collect())];
            }
            for c in i["columns"].as_array().unwrap() {
                let ends = ["min", "max"].iter().map(|k| c[*k].clone()).chain(c["options"].as_array().into_iter().flatten().map(|o| o["value"].clone()));
                for end in ends.filter(|e| !e.is_null()) {
                    let mut one = rows.clone();
                    one[0][c["key"].as_str().unwrap()] = end.clone();
                    all.push(json!(one));
                    all.push(json!(rows.iter().map(|r| { let mut r = r.clone(); r[c["key"].as_str().unwrap()] = end.clone(); r }).collect::<Vec<_>>()));
                }
            }
            all.push(json!([rows[0], rows[0]]));
        }
        all
    }

    /// Dearer work than a quick test has time for; its limits are looked at apart.
    fn light(name: &str) -> Value {
        match name {
            "option" => json!({"steps": 20, "paths": 200}),
            "implied_vol" => json!({"steps": 10}),
            _ => json!({}),
        }
    }

    #[test]
    fn nothing_brings_it_down() {
        // One input at a time at its odd values, then many at once: an answer or a
        // reason, never a panic, whatever the choice made.
        let mut rng = super::super::math::Rng::new(9);
        let (mut good, mut bad) = (0, 0);
        for form in catalogue().as_array().unwrap() {
            let name = form["name"].as_str().unwrap();
            let inputs = form["inputs"].as_array().unwrap();
            let mut attempt = |input: Value| match run(name, input) {
                Ok(v) => {
                    good += 1;
                    assert!(v.is_object());
                }
                Err(e) => {
                    bad += 1;
                    assert!(!e.is_empty());
                }
            };
            for i in inputs {
                for v in odd(i) {
                    let mut input = light(name);
                    input[i["key"].as_str().unwrap()] = v;
                    attempt(input);
                }
            }
            for _ in 0..60 {
                let mut input = light(name);
                for i in inputs.iter().filter(|i| !["steps", "paths"].contains(&i["key"].as_str().unwrap())) {
                    if rng.below(3) == 0 {
                        let ends: Vec<Value> = if i["options"].is_array() {
                            i["options"].as_array().unwrap().iter().map(|o| o["value"].clone()).collect()
                        } else {
                            ["min", "max", "default"].iter().map(|k| i[*k].clone()).filter(|v| v.is_number()).collect()
                        };
                        if !ends.is_empty() {
                            input[i["key"].as_str().unwrap()] = ends[rng.below(ends.len())].clone();
                        }
                    }
                }
                attempt(input);
            }
        }
        assert!(good > 1_000 && bad > 1_000, "{good} {bad}");
        assert!(run("option", json!({"steps": 2_001})).unwrap_err().contains("2000"));
        assert!(run("option", json!({"paths": 200_001})).unwrap_err().contains("200000"));
        assert!(run("strategy", json!({"legs": vec![json!({"kind": "call", "strike": 1.0}); 21]})).unwrap_err().contains("at most 20"));
    }
}
