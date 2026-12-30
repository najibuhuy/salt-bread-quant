//! What a company, a deal, a building or a fund is worth, and the arithmetic of
//! corporate finance around it. Every calculation goes by a name, takes an
//! object of named inputs (rates as decimals, whatever is left out at its
//! default) and answers with its schedule as well as its result.

mod dcf;
mod economy;
mod funds;
mod lbo;
mod merger;
mod multiples;
mod property;
mod startup;
mod statements;
mod tool;

use serde_json::{json, Value};
use tool::Tool;

fn tools() -> impl Iterator<Item = &'static Tool> {
    [
        dcf::TOOLS,
        multiples::TOOLS,
        lbo::TOOLS,
        merger::TOOLS,
        startup::TOOLS,
        statements::TOOLS,
        property::TOOLS,
        funds::TOOLS,
        economy::TOOLS,
    ]
    .into_iter()
    .flatten()
}

/// Runs the calculation of that name. An empty figure in the answer is `null`,
/// with a `note` saying why; `assumed` names the inputs left at their default.
pub fn run(name: &str, input: Value) -> Result<Value, String> {
    let tool = tools()
        .find(|t| t.name == name)
        .ok_or_else(|| format!("There is no calculation called \"{}\".", name.chars().take(40).collect::<String>()))?;
    tool.answer(input)
}

/// Every calculation with its inputs, for a form to be drawn from.
pub fn catalogue() -> Value {
    json!(tools().map(Tool::describe).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::super::math::Rng;
    use super::*;
    use std::collections::HashMap;

    pub fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b}");
    }

    pub fn get(v: &Value, key: &str) -> f64 {
        v[key].as_f64().unwrap_or_else(|| panic!("no {key} in {v}"))
    }

    pub fn close(v: &Value, key: &str, to: f64, by: f64) {
        let x = get(v, key);
        assert!((x - to).abs() <= by, "{key} is {x}, not {to}");
    }

    fn all() -> Vec<Value> {
        catalogue().as_array().unwrap().clone()
    }

    fn holds_null(v: &Value) -> bool {
        match v {
            Value::Null => true,
            Value::Array(a) => a.iter().any(holds_null),
            Value::Object(m) => m.values().any(holds_null),
            _ => false,
        }
    }

    /// The kinds of input the page knows how to draw, of those used here.
    const KINDS: [&str; 10] =
        ["number", "integer", "money", "rate", "boolean", "text", "choice", "numbers", "rates", "table"];

    #[test]
    fn the_catalogue_describes_what_runs() {
        let mut names = std::collections::HashSet::new();
        for t in all() {
            let name = t["name"].as_str().unwrap();
            assert!(names.insert(name.to_string()), "{name} is there twice");
            assert!(
                ["label", "group", "about", "source"].iter().all(|k| t[k].as_str().is_some_and(|s| !s.is_empty())),
                "{name}"
            );
            let plain = run(name, json!({})).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!holds_null(&plain), "{name} has gaps at its defaults: {plain}");
            // The form as drawn, sent back untouched, is the same calculation.
            let inputs = t["inputs"].as_array().unwrap();
            let form: serde_json::Map<_, _> =
                inputs.iter().map(|i| (i["key"].as_str().unwrap().to_string(), i["default"].clone())).collect();
            let mut sent = run(name, Value::Object(form)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(sent.get("assumed").is_none());
            sent["assumed"] = plain["assumed"].clone();
            assert_eq!(sent, plain, "{name}");
            for i in inputs {
                let kind = i["type"].as_str().unwrap();
                assert!(KINDS.contains(&kind) && i.get("required").is_none(), "{name}: {i}");
                for c in i["columns"].as_array().into_iter().flatten() {
                    assert!(KINDS.contains(&c["type"].as_str().unwrap()), "{name}: {c}");
                }
                assert_eq!(i["max_items"].is_u64(), ["numbers", "rates", "table"].contains(&kind), "{name}: {i}");
                if let Some(w) = i["when"].as_object() {
                    let other = inputs.iter().find(|o| o["key"] == w["key"]).unwrap_or_else(|| panic!("{name}: {i}"));
                    let known = |v: &Value| other["options"].as_array().unwrap().iter().any(|o| o["value"] == *v);
                    assert!(w["is"].as_array().unwrap().iter().all(known), "{name}: {i}");
                }
            }
        }
    }

    /// Parts of an answer that no output draws: the names of the inputs left at
    /// their default, and lists whose content the note gives in words.
    const NOT_SHOWN: [&str; 3] = ["assumed", "all_rates", "all_growth_rates"];

    fn at_path<'a>(v: &'a Value, path: &str) -> &'a Value {
        path.split('.').fold(v, |v, k| &v[k])
    }

    fn fits(v: &Value, kind: &str) -> bool {
        match kind {
            "money" | "number" | "rate" => v.is_number(),
            "integer" => v.is_u64() || v.is_i64(),
            "boolean" => v.is_boolean(),
            "text" => v.is_string(),
            _ => false,
        }
    }

    /// Every output is there in at least one run, in the shape it is drawn in,
    /// and every part of an answer is drawn by an output.
    #[test]
    fn the_page_can_draw_every_answer() {
        for t in all() {
            let name = t["name"].as_str().unwrap();
            let mut runs = vec![run(name, json!({})).unwrap()];
            for i in t["inputs"].as_array().unwrap() {
                for o in i["options"].as_array().into_iter().flatten() {
                    runs.push(
                        run(name, json!({i["key"].as_str().unwrap(): o["value"]}))
                            .unwrap_or_else(|e| panic!("{name}, {o}: {e}")),
                    );
                }
            }
            let outputs = t["outputs"].as_array().unwrap();
            for o in outputs {
                let path = o["key"].as_str().unwrap();
                // A note is there only when there is something to say.
                if path == "note" {
                    continue;
                }
                let found: Vec<&Value> = runs.iter().map(|r| at_path(r, path)).filter(|v| !v.is_null()).collect();
                assert!(!found.is_empty(), "{name}: nothing at {path}");
                let list = |v: &Value| v.as_array().unwrap_or_else(|| panic!("{name}: {path} is no list")).clone();
                // Each column holds what it says, in some row at least.
                let column = |key: &str, kind: &str| {
                    let cells: Vec<Value> = found
                        .iter()
                        .flat_map(|v| list(v))
                        .map(|row| row[key].clone())
                        .filter(|v| !v.is_null())
                        .collect();
                    let empty = path == "peers" && cells.is_empty();
                    assert!(
                        empty || (!cells.is_empty() && cells.iter().all(|c| fits(c, kind))),
                        "{name}: {path}, column {key}"
                    );
                };
                let columns = |of: &str| {
                    o[of]
                        .as_array()
                        .unwrap()
                        .iter()
                        .for_each(|c| column(c["key"].as_str().unwrap(), c["type"].as_str().unwrap()))
                };
                match o["show"].as_str() {
                    None => assert!(found.iter().all(|v| fits(v, o["type"].as_str().unwrap())), "{name}: {path}"),
                    Some("table") => columns("columns"),
                    Some("line") => {
                        column(o["x"].as_str().unwrap(), o["x_type"].as_str().unwrap());
                        columns("lines");
                    }
                    Some("bars") => column(o["value"].as_str().unwrap(), o["type"].as_str().unwrap()),
                    Some("matrix") => {
                        for r in runs.iter().filter(|r| !at_path(r, path).is_null()) {
                            let (rows, cols) = (
                                list(at_path(r, o["rows"].as_str().unwrap())),
                                list(at_path(r, o["cols"].as_str().unwrap())),
                            );
                            let values = list(at_path(r, path));
                            assert!(
                                values.len() == rows.len() && values.iter().all(|l| list(l).len() == cols.len()),
                                "{name}: {path}"
                            );
                        }
                    }
                    other => panic!("{name}: {other:?}"),
                }
            }
            for key in runs.iter().flat_map(|r| r.as_object().unwrap().keys()) {
                let drawn = outputs.iter().any(|o| o["key"].as_str().unwrap().split('.').next() == Some(key));
                assert!(drawn || NOT_SHOWN.contains(&key.as_str()), "{name}: {key} is not drawn");
            }
        }
    }

    #[test]
    fn wrong_input_is_named() {
        let bad = |name: &str, v: Value, says: &str| {
            let e = run(name, v).unwrap_err();
            assert!(e.contains(says), "{e}");
        };
        bad("nothing", json!({}), "no calculation called");
        bad("dcf", json!([1]), "object");
        bad("dcf", json!({"groth": [0.1]}), "\"groth\"");
        bad("dcf", json!({"growth": [0.1, "a"]}), "Entry 2");
        bad("dcf", json!({"growth": []}), "from 1 to 50");
        bad("dcf", json!({"years": 51}), "from 1 to 50");
        bad("dcf", json!({"years": 2.5}), "whole number");
        bad("dcf", json!({"tax": 25}), "0.05 is 5%");
        bad("dcf_monte_carlo", json!({"simulations": 100_001}), "100000");
        bad(
            "lbo",
            json!({"tranches": [{"name": "a", "rate": 7}]}),
            "Loans, the first to be paid back first, row 1: Interest rate",
        );
        bad("collar", json!({"kind": "other"}), "fixed_value, fixed_exchange");
        // Nothing, and a number JSON has no word for, stand for the default.
        assert_eq!(run("wacc", json!({"beta": f64::NAN})), run("wacc", Value::Null));
    }

    /// Something for one input: mostly allowed, often at its limits.
    fn some(f: &Value, r: &mut Rng) -> Value {
        let near = |r: &mut Rng| {
            let (lo, hi) = (f["min"].as_f64().unwrap_or(-1e18), f["max"].as_f64().unwrap_or(1e18));
            let x = match r.below(8) {
                0 => lo,
                1 => hi,
                2 => 0.0,
                3 => 10f64.powf(18.0 * r.unit() - 9.0) * if r.below(2) == 0 { 1.0 } else { -1.0 },
                4 => lo + (hi - lo) * r.unit(),
                _ => r.unit(),
            };
            x.clamp(lo, hi)
        };
        if r.below(200) == 0 {
            return [json!("x"), json!(-1e300), json!([]), json!({}), json!(true)][r.below(5)].clone();
        }
        if r.below(12) == 0 {
            return Value::Null;
        }
        let many = |r: &mut Rng| {
            let most = f["max_items"].as_u64().unwrap() as usize;
            if r.below(10) == 0 {
                most
            } else {
                r.below(6).min(most)
            }
        };
        match f["type"].as_str().unwrap() {
            "integer" if f["key"] == "simulations" => json!(100 + r.below(200)),
            "integer" => json!(near(r).round()),
            "boolean" => json!(r.below(2) == 0),
            "text" => json!("name"),
            "choice" => f["options"][r.below(f["options"].as_array().unwrap().len())]["value"].clone(),
            "numbers" | "rates" => (0..many(r)).map(|_| near(r)).collect(),
            "table" => (0..many(r))
                .map(|_| {
                    f["columns"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| (c["key"].as_str().unwrap().to_string(), some(c, r)))
                        .collect::<Value>()
                })
                .collect(),
            _ => json!(near(r)),
        }
    }

    #[test]
    fn nothing_that_comes_in_breaks_it() {
        let mut r = Rng::new(11);
        let mut unsaid: HashMap<String, usize> = HashMap::new();
        for t in all() {
            let name = t["name"].as_str().unwrap();
            let mut answers = 0;
            for round in 0..80 {
                let mut input = serde_json::Map::new();
                for f in t["inputs"].as_array().unwrap() {
                    // From a few odd inputs among defaults to all of them odd.
                    if r.below(4) <= round % 4 {
                        input.insert(f["key"].as_str().unwrap().into(), some(f, &mut r));
                    }
                }
                match run(name, Value::Object(input.clone())) {
                    Ok(v) => {
                        answers += 1;
                        assert!(!holds_null(&v) || v["note"].is_string(), "{name} is silent on a gap: {v}");
                        if v["note"] == tool::UNSAID || v["note"].as_str().is_some_and(|n| n.ends_with(tool::UNSAID)) {
                            *unsaid.entry(name.into()).or_default() += 1;
                            if unsaid[name] == 1 {
                                println!("{name}: {}", Value::Object(input));
                            }
                        }
                    }
                    Err(e) => assert!(e.len() > 10 && e.ends_with('.'), "{name}: {e}"),
                }
            }
            println!("{name}: {answers} answers");
        }
        println!("without a reason of their own: {unsaid:?}");
    }
}
