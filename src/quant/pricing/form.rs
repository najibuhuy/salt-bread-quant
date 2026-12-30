//! What each calculation asks for and gives back: one description that a page
//! draws its forms and results from, and that the server checks what comes in
//! against, so that the two can't disagree about a default or a limit.

use super::tools::Day;
use serde_json::{json, Map, Value};

pub fn form(name: &str, group: &str, label: &str, about: &str, inputs: Vec<Value>, outputs: Vec<Value>) -> Value {
    json!({"name": name, "group": group, "label": label, "about": about, "inputs": inputs, "outputs": outputs})
}

// ---- inputs ----------------------------------------------------------------

fn sized(kind: &str, key: &str, label: &str, default: Value, min: f64, max: f64) -> Value {
    json!({"key": key, "label": label, "type": kind, "default": default, "min": min, "max": max})
}

/// A number. Without a default (`Value::Null`) it may be left out.
pub fn num(key: &str, label: &str, default: impl Into<Value>, min: f64, max: f64) -> Value {
    sized("number", key, label, default.into(), min, max)
}

/// A fraction, such as 0.05, that a page shows as 5%.
pub fn rate(key: &str, label: &str, default: impl Into<Value>, min: f64, max: f64) -> Value {
    sized("rate", key, label, default.into(), min, max)
}

/// A price or an amount.
pub fn money(key: &str, label: &str, default: impl Into<Value>, min: f64, max: f64) -> Value {
    sized("money", key, label, default.into(), min, max)
}

pub fn int(key: &str, label: &str, default: impl Into<Value>, min: i64, max: i64) -> Value {
    json!({"key": key, "label": label, "type": "integer", "default": default.into(), "min": min, "max": max})
}

pub fn choice(key: &str, label: &str, default: impl Into<Value>, options: &[(&str, &str)]) -> Value {
    let options: Vec<Value> = options.iter().map(|(v, l)| json!({"value": v, "label": l})).collect();
    json!({"key": key, "label": label, "type": "choice", "default": default.into(), "options": options})
}

/// Payments a year.
pub fn frequency(key: &str, label: &str, default: i64) -> Value {
    let options = [(1, "Yearly"), (2, "Twice a year"), (4, "Quarterly"), (12, "Monthly")];
    let options: Vec<Value> = options.iter().map(|(v, l)| json!({"value": v, "label": l})).collect();
    json!({"key": key, "label": label, "type": "choice", "default": default, "options": options})
}

pub fn flag(key: &str, label: &str, default: bool) -> Value {
    json!({"key": key, "label": label, "type": "boolean", "default": default})
}

pub fn date(key: &str, label: &str) -> Value {
    json!({"key": key, "label": label, "type": "date", "default": null})
}

/// A plain list of numbers.
pub fn nums(key: &str, label: &str, default: Value, min: f64, max: f64, most: usize) -> Value {
    json!({"key": key, "label": label, "type": "numbers", "default": default, "min": min, "max": max, "max_items": most})
}

/// A plain list of fractions.
pub fn rates(key: &str, label: &str, default: Value, min: f64, max: f64, most: usize) -> Value {
    json!({"key": key, "label": label, "type": "rates", "default": default, "min": min, "max": max, "max_items": most})
}

/// Rows, each with the columns given.
pub fn table(key: &str, label: &str, default: Value, most: usize, columns: Vec<Value>) -> Value {
    json!({"key": key, "label": label, "type": "table", "default": default, "max_items": most, "columns": columns})
}

/// Marks an input without a default that can't be left out.
pub fn needed(mut input: Value) -> Value {
    input["required"] = json!(true);
    input
}

/// Marks an input that only matters when the choice `key` is one of `values`.
pub fn when(mut input: Value, key: &str, values: &[&str]) -> Value {
    input["when"] = json!({"key": key, "is": values});
    input
}

/// Marks an input that may be left empty, and says what that stands for. With
/// a default, that is what it starts at; an explicit null then means empty.
pub fn or(mut input: Value, empty: &str) -> Value {
    input["empty"] = json!(empty);
    input
}

/// Adds what a word means, for a tooltip.
pub fn tip(mut item: Value, about: &str) -> Value {
    item["about"] = json!(about);
    item
}

// ---- outputs ---------------------------------------------------------------

/// Key, label and type of a figure, a line or a column.
type Shown<'a> = (&'a str, &'a str, &'a str);

fn each(all: &[Shown]) -> Vec<Value> {
    all.iter().map(|(k, l, t)| json!({"key": k, "label": l, "type": t})).collect()
}

/// Single figures.
pub fn figures(all: &[Shown]) -> Vec<Value> {
    each(all)
}

/// One figure.
pub fn figure(key: &str, label: &str, kind: &str) -> Value {
    json!({"key": key, "label": label, "type": kind})
}

/// Lines on one scale over `x`, whose key and type are given.
pub fn lines(key: &str, label: &str, x: (&str, &str), all: &[Shown]) -> Value {
    json!({"key": key, "label": label, "show": "line", "x": x.0, "x_type": x.1, "lines": each(all)})
}

pub fn bars(key: &str, label: &str, name: &str, value: &str, kind: &str) -> Value {
    json!({"key": key, "label": label, "show": "bars", "name": name, "value": value, "type": kind})
}

pub fn rows(key: &str, label: &str, columns: &[Shown]) -> Value {
    json!({"key": key, "label": label, "show": "table", "columns": each(columns)})
}

pub fn matrix(key: &str, label: &str, down: &str, across: &str, kind: &str) -> Value {
    json!({"key": key, "label": label, "show": "matrix", "rows": down, "cols": across, "type": kind})
}

pub fn note(key: &str, label: &str) -> Value {
    json!({"key": key, "label": label, "show": "note"})
}

// ---- checking --------------------------------------------------------------

/// The input as the calculation wants it: blanks take their default, unless
/// they may be empty and are sent so; a name
/// that isn't asked for (most likely misspelt), a wrong type or a number
/// outside its limits is refused.
pub fn fill(form: &Value, input: Value) -> Result<Value, String> {
    match input {
        Value::Null => fields(&form["inputs"], Map::new(), ""),
        Value::Object(given) => fields(&form["inputs"], given, ""),
        _ => Err("the input must be an object with named values".into()),
    }
}

fn fields(asked: &Value, mut given: Map<String, Value>, place: &str) -> Result<Value, String> {
    let mut out = Map::new();
    for f in asked.as_array().into_iter().flatten() {
        let key = f["key"].as_str().unwrap_or_default();
        let name = format!("{place}{key}");
        let value = match given.remove(key) {
            Some(Value::Null) if f["empty"].is_string() => Value::Null,
            None | Some(Value::Null) => f["default"].clone(),
            Some(v) => v,
        };
        if !value.is_null() {
            out.insert(key.into(), check(f, value, &name)?);
        } else if f["required"] == true {
            return Err(format!("{name} is missing"));
        }
    }
    match given.keys().next() {
        Some(k) => Err(format!("{place}{k} is not an input here")),
        None => Ok(Value::Object(out)),
    }
}

fn number(f: &Value, v: &Value, name: &str) -> Result<f64, String> {
    let x = v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| format!("{name} must be a number"))?;
    let (min, max) = (f["min"].as_f64().unwrap_or(f64::MIN), f["max"].as_f64().unwrap_or(f64::MAX));
    if x < min || x > max {
        return Err(format!("{name} must be between {min} and {max}"));
    }
    Ok(x)
}

fn items(f: &Value, v: Value, name: &str) -> Result<Vec<Value>, String> {
    let most = f["max_items"].as_u64().unwrap_or(0) as usize;
    match v {
        Value::Array(a) if a.len() > most => Err(format!("{name} takes at most {most} entries, not {}", a.len())),
        Value::Array(a) => Ok(a),
        _ => Err(format!("{name} must be a list")),
    }
}

fn check(f: &Value, v: Value, name: &str) -> Result<Value, String> {
    match f["type"].as_str().unwrap_or_default() {
        "number" | "rate" | "money" => number(f, &v, name).map(|x| json!(x)),
        // A page may well send 100.0.
        "integer" => match number(f, &v, name)? {
            x if x.fract() == 0.0 => Ok(json!(x as i64)),
            _ => Err(format!("{name} must be a whole number")),
        },
        "choice" => {
            let options = f["options"].as_array().into_iter().flatten().map(|o| &o["value"]);
            let same = |o: &&Value| **o == v || o.as_f64().is_some_and(|x| v.as_f64() == Some(x));
            options.clone().find(same).cloned().ok_or_else(|| {
                let all: Vec<String> = options.map(|o| o.to_string().replace('"', "")).collect();
                format!("{name} must be one of {}", all.join(", "))
            })
        }
        "text" => match v.as_str() {
            Some(s) if s.chars().count() <= 100 => Ok(v),
            _ => Err(format!("{name} must be a text of at most 100 letters")),
        },
        "boolean" if v.is_boolean() => Ok(v),
        "boolean" => Err(format!("{name} must be true or false")),
        "date" => {
            let s = v.as_str().ok_or_else(|| format!("{name} must be a date"))?;
            Day::parse(s).map(|_| v.clone()).map_err(|e| format!("{name}: {e}"))
        }
        "numbers" | "rates" => {
            let all = items(f, v, name)?;
            all.iter().map(|x| number(f, x, name).map(|x| json!(x))).collect::<Result<Vec<_>, _>>().map(Value::Array)
        }
        "table" => {
            let row = |(i, r): (usize, Value)| match r {
                Value::Object(m) => fields(&f["columns"], m, &format!("{name}[{i}].")),
                _ => Err(format!("{name}[{i}] must be an object")),
            };
            items(f, v, name)?.into_iter().enumerate().map(row).collect::<Result<Vec<_>, _>>().map(Value::Array)
        }
        other => Err(format!("{name} has an unknown type {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blanks_are_filled_and_mistakes_refused() {
        let f = form("x", "g", "X", "", vec![
            num("spot", "Spot", 100.0, 0.0, 1e6),
            int("steps", "Steps", 50, 1, 2_000),
            num("price", "Price", Value::Null, 0.0, 1e6),
            or(num("limit", "Limit", 7.0, 0.0, 1e6), "none"),
            choice("side", "Side", "call", &[("call", "Call"), ("put", "Put")]),
            frequency("frequency", "Payments", 2),
            table("legs", "Legs", json!([{"strike": 90.0}]), 2, vec![
                needed(num("strike", "Strike", Value::Null, 0.0, 1e6)),
                num("quantity", "Quantity", 1.0, -10.0, 10.0),
            ]),
        ], vec![]);
        let all = json!({"spot": 100.0, "steps": 50, "limit": 7.0, "side": "call", "frequency": 2, "legs": [{"strike": 90.0, "quantity": 1.0}]});
        assert_eq!(fill(&f, json!({})).unwrap(), all);
        assert_eq!(fill(&f, Value::Null).unwrap(), all);
        assert_eq!(fill(&f, json!({"spot": null, "steps": 50.0, "frequency": 2.0})).unwrap(), all);
        // Only what may be empty stays so.
        assert!(fill(&f, json!({"limit": null})).unwrap().get("limit").is_none());
        for (input, says) in [
            (json!([1]), "object"),
            (json!({"spto": 1.0}), "spto is not an input"),
            (json!({"spot": "1"}), "spot must be a number"),
            (json!({"spot": -1.0}), "between 0 and 1000000"),
            (json!({"steps": 2_001}), "between 1 and 2000"),
            (json!({"steps": 2.5}), "whole"),
            (json!({"side": "calls"}), "one of call, put"),
            (json!({"frequency": 3}), "one of 1, 2, 4, 12"),
            (json!({"legs": [{}]}), "legs[0].strike is missing"),
            (json!({"legs": [{"strike": 1.0, "quantity": 11.0}]}), "legs[0].quantity"),
            (json!({"legs": [{"strike": 1.0}, {"strike": 1.0}, {"strike": 1.0}]}), "at most 2"),
            (json!({"legs": 5}), "list"),
        ] {
            let e = fill(&f, input).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }
}
