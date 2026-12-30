//! What every calculation shares: the description of its inputs, from which the
//! form is drawn and the limits are enforced, the notes that explain an empty
//! result, and the internal rate of return.

use super::super::math;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

pub type Answer = Result<Value, String>;
pub type Options = &'static [(&'static str, &'static str)];

/// The largest amount taken, enough for a balance sheet in rupiah.
const MOST: f64 = 1e18;

#[derive(Clone, Copy)]
pub enum Kind {
    Money,
    Number,
    /// A share or a rate a year, as a decimal.
    Rate,
    Whole,
    Flag,
    Text,
    Choice(Options),
    Numbers,
    Rates,
    Table(&'static [Field]),
}

/// One input. The same line draws the form and checks what comes in, so the two
/// cannot drift apart.
#[derive(Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    label: &'static str,
    kind: Kind,
    min: f64,
    max: f64,
    /// How many entries a list or table may have.
    least: usize,
    most: usize,
    optional: bool,
    /// What a column holds when its row leaves it out.
    blank: f64,
    /// What it means, for those who don't know the word.
    about: &'static str,
    /// Asked for only while a choice has one of these values.
    when: Option<(&'static str, &'static [&'static str])>,
}

const fn field(key: &'static str, label: &'static str, kind: Kind, min: f64, max: f64) -> Field {
    Field { key, label, kind, min, max, least: 0, most: 0, optional: false, blank: 0.0, about: "", when: None }
}

/// Money that may be below 0.
pub const fn money(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Money, -MOST, MOST)
}

/// Money from 0.
pub const fn amount(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Money, 0.0, MOST)
}

/// A number of shares or goods, whole or not.
pub const fn count(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Number, 0.0, MOST)
}

/// A price that is divided by.
pub const fn price(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Money, 1e-9, MOST)
}

pub const fn number(key: &'static str, label: &'static str, min: f64, max: f64) -> Field {
    field(key, label, Kind::Number, min, max)
}

/// A number that is divided by, such as shares there must be.
pub const fn positive(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Number, 1e-9, MOST)
}

pub const fn rate(key: &'static str, label: &'static str, min: f64, max: f64) -> Field {
    field(key, label, Kind::Rate, min, max)
}

pub const fn whole(key: &'static str, label: &'static str, min: f64, max: f64) -> Field {
    field(key, label, Kind::Whole, min, max)
}

pub const fn flag(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Flag, 0.0, 0.0)
}

pub const fn text(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Text, 0.0, 0.0)
}

pub const fn choice(key: &'static str, label: &'static str, options: Options) -> Field {
    field(key, label, Kind::Choice(options), 0.0, 0.0)
}

pub const fn rates(key: &'static str, label: &'static str, min: f64, max: f64) -> Field {
    field(key, label, Kind::Rates, min, max).entries(1, 50)
}

/// Amounts of money, one a year.
pub const fn amounts(key: &'static str, label: &'static str) -> Field {
    field(key, label, Kind::Numbers, -MOST, MOST).entries(1, 50)
}

pub const fn table(
    key: &'static str,
    label: &'static str,
    least: usize,
    most: usize,
    columns: &'static [Field],
) -> Field {
    field(key, label, Kind::Table(columns), 0.0, 0.0).entries(least, most)
}

/// The length of the forecast, and the seed of a simulation, are always the same.
pub const YEARS: Field = whole("years", "Years", 1.0, 50.0);
pub const RUNS: Field = whole("simulations", "Simulations", 100.0, 100_000.0);
pub const SEED: Field = whole("seed", "Seed", 0.0, 9e15);

impl Field {
    pub const fn optional(self) -> Self {
        Field { optional: true, ..self }
    }

    pub const fn blank(self, blank: f64) -> Self {
        Field { blank, ..self }
    }

    pub const fn entries(self, least: usize, most: usize) -> Self {
        Field { least, most, ..self }
    }

    pub const fn about(self, about: &'static str) -> Self {
        Field { about, ..self }
    }

    pub const fn when(self, key: &'static str, is: &'static [&'static str]) -> Self {
        Field { when: Some((key, is)), ..self }
    }

    /// The same input under the name it has for this calculation.
    pub const fn called(self, label: &'static str) -> Self {
        Field { label, ..self }
    }

    /// A column whose empty value would not be allowed: each row must have it.
    fn needed(&self) -> bool {
        let number = matches!(self.kind, Kind::Money | Kind::Number | Kind::Rate | Kind::Whole);
        number && !self.optional && !(self.min..=self.max).contains(&self.blank)
    }

    /// What a column holds when its row leaves it out.
    fn empty(&self) -> Value {
        match self.kind {
            _ if self.optional => Value::Null,
            Kind::Money | Kind::Number | Kind::Rate => json!(self.blank),
            Kind::Whole => json!(self.blank as i64),
            Kind::Flag => json!(self.blank != 0.0),
            Kind::Text => json!(""),
            Kind::Choice(o) => json!(o[0].0),
            Kind::Numbers | Kind::Rates | Kind::Table(_) => json!([]),
        }
    }

    /// The input as the page draws it. A column that each row must have goes
    /// without a default.
    fn describe(&self, default: Option<Value>) -> Value {
        let mut d = Map::new();
        let mut put = |k: &str, v: Value| drop(d.insert(k.into(), v));
        put("key", json!(self.key));
        put("label", json!(self.label));
        if !self.about.is_empty() {
            put("about", json!(self.about));
        }
        match default {
            Some(v) => put("default", v),
            None => put("required", json!(true)),
        }
        // A box with a default can still be emptied, where that means something.
        if self.optional {
            put("empty", json!("none"));
        }
        let name = match self.kind {
            Kind::Money => "money",
            Kind::Number => "number",
            Kind::Rate => "rate",
            Kind::Whole => "integer",
            Kind::Flag => "boolean",
            Kind::Text => "text",
            Kind::Numbers => "numbers",
            Kind::Rates => "rates",
            Kind::Choice(o) => {
                put("options", o.iter().map(|(v, l)| json!({"value": v, "label": l})).collect());
                "choice"
            }
            Kind::Table(c) => {
                put("columns", c.iter().map(|f| f.describe((!f.needed()).then(|| f.empty()))).collect());
                "table"
            }
        };
        put("type", json!(name));
        // The largest amount is there to keep sums finite, and no news to anyone.
        if self.max > self.min && self.min > -MOST {
            put("min", json!(self.min));
        }
        if self.max > self.min && self.max < MOST {
            put("max", json!(self.max));
        }
        if self.most > 0 {
            put("max_items", json!(self.most));
        }
        if let Some((key, is)) = self.when {
            put("when", json!({"key": key, "is": is}));
        }
        Value::Object(d)
    }

    fn within(&self, v: &Value, at: &str) -> Result<f64, String> {
        let x = v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| format!("{at}{} must be a number.", self.label))?;
        if x < self.min || x > self.max {
            let hint = if matches!(self.kind, Kind::Rate | Kind::Rates) { " (a decimal: 0.05 is 5%)" } else { "" };
            return Err(format!("{at}{} must be from {} to {}{hint}; {x} was given.", self.label, self.min, self.max));
        }
        Ok(x)
    }

    fn accept(&self, v: Value, at: &str) -> Answer {
        let label = self.label;
        let count = |n: usize| {
            if n < self.least || n > self.most {
                return Err(format!("{at}{label} takes from {} to {} entries; {n} were given.", self.least, self.most));
            }
            Ok(())
        };
        match self.kind {
            Kind::Money | Kind::Number | Kind::Rate => self.within(&v, at).map(|x| json!(x)),
            Kind::Whole => match self.within(&v, at)? {
                x if x.fract() == 0.0 => Ok(json!(x as i64)),
                _ => Err(format!("{at}{label} must be a whole number.")),
            },
            Kind::Flag => v.is_boolean().then_some(v).ok_or_else(|| format!("{at}{label} must be true or false.")),
            Kind::Text => match v.as_str() {
                Some(s) if s.chars().count() <= 100 => Ok(v),
                _ => Err(format!("{at}{label} must be text of at most 100 letters.")),
            },
            Kind::Choice(o) => match v.as_str() {
                Some(s) if o.iter().any(|(k, _)| *k == s) => Ok(v),
                _ => Err(format!(
                    "{at}{label} must be one of: {}.",
                    o.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
                )),
            },
            Kind::Numbers | Kind::Rates => {
                let list = v.as_array().ok_or_else(|| format!("{at}{label} must be a list of numbers."))?;
                count(list.len())?;
                list.iter()
                    .enumerate()
                    .map(|(i, x)| self.within(x, &format!("{at}Entry {}: ", i + 1)).map(|x| json!(x)))
                    .collect()
            }
            Kind::Table(columns) => {
                let Value::Array(rows) = v else {
                    return Err(format!("{at}{label} must be a list of rows."));
                };
                count(rows.len())?;
                rows.into_iter()
                    .enumerate()
                    .map(|(i, row)| {
                        accept(columns, None, row, &format!("{label}, row {}: ", i + 1)).map(|r| Value::Object(r.0))
                    })
                    .collect()
            }
        }
    }
}

/// The inputs checked and completed, and the names of those left at their default.
fn accept(
    fields: &[Field],
    defaults: Option<Value>,
    input: Value,
    at: &str,
) -> Result<(Map<String, Value>, Vec<&'static str>), String> {
    let mut given = match input {
        Value::Null => Map::new(),
        Value::Object(m) => m,
        _ => return Err(format!("{at}The input must be an object of named values.")),
    };
    let of_a_row = defaults.is_none();
    let mut out = match defaults {
        Some(Value::Object(m)) => m,
        _ => fields.iter().map(|f| (f.key.to_string(), f.empty())).collect(),
    };
    let mut assumed = Vec::new();
    for f in fields {
        match given.remove(f.key) {
            // An empty box of a form: nothing where that is allowed, else the default.
            Some(Value::Null) if f.optional => drop(out.insert(f.key.into(), Value::Null)),
            None | Some(Value::Null) if of_a_row && f.needed() => return Err(format!("{at}{} is missing.", f.label)),
            None | Some(Value::Null) => assumed.push(f.key),
            Some(v) => drop(out.insert(f.key.into(), f.accept(v, at)?)),
        }
    }
    if let Some(k) = given.keys().next() {
        let known: Vec<_> = fields.iter().map(|f| f.key).collect();
        return Err(format!(
            "{at}There is no input \"{}\". Taken are: {}.",
            k.chars().take(40).collect::<String>(),
            known.join(", ")
        ));
    }
    Ok((out, assumed))
}

/// Why something in the answer is empty, or what a reader should know of it.
#[derive(Default)]
pub struct Notes {
    lines: Vec<String>,
    /// Whether one of them says why a figure is empty.
    explained: bool,
}

impl Notes {
    /// Something worth knowing, though nothing is empty for it.
    pub fn remark(&mut self, so: bool, s: impl Into<String>) {
        let s = s.into();
        if so && !self.lines.contains(&s) {
            self.lines.push(s);
        }
    }

    /// Why something is empty.
    pub fn add(&mut self, s: impl Into<String>) {
        self.remark(true, s);
        self.explained = true;
    }

    pub fn when(&mut self, so: bool, s: &str) {
        if so {
            self.add(s);
        }
    }

    /// The number, or an empty one and the reason.
    pub fn take(&mut self, r: Result<f64, String>) -> Option<f64> {
        r.map_err(|e| self.add(e)).ok()
    }
}

pub struct Tool {
    pub name: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub about: &'static str,
    /// Where the method comes from.
    pub source: &'static str,
    pub fields: &'static [Field],
    pub outputs: fn() -> Vec<Value>,
    pub defaults: fn() -> Value,
    pub run: fn(Value, &mut Notes) -> Answer,
}

pub const UNSAID: &str = "Some figures are empty: they have no value for these inputs, such as a division by zero.";

pub fn has_null(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.iter().any(has_null),
        Value::Object(m) => m.values().any(has_null),
        _ => false,
    }
}

impl Tool {
    pub fn answer(&self, input: Value) -> Answer {
        let (input, assumed) = accept(self.fields, Some((self.defaults)()), input, "")?;
        let mut notes = Notes::default();
        let mut out = (self.run)(Value::Object(input), &mut notes)?;
        notes.when(!notes.explained && has_null(&out), UNSAID);
        if let Value::Object(m) = &mut out {
            if !notes.lines.is_empty() {
                m.insert("note".into(), json!(notes.lines.join(" ")));
            }
            if !assumed.is_empty() {
                m.insert("assumed".into(), json!(assumed));
            }
        }
        Ok(out)
    }

    pub fn describe(&self) -> Value {
        let defaults = (self.defaults)();
        let mut outputs = (self.outputs)();
        outputs.push(json!({"key": "note", "label": "Note", "show": "note"}));
        json!({
            "name": self.name,
            "label": self.label,
            "group": self.group,
            "about": self.about,
            "source": self.source,
            "inputs": self.fields.iter().map(|f| f.describe(Some(defaults[f.key].clone()))).collect::<Vec<_>>(),
            "outputs": outputs,
        })
    }
}

pub fn parse<T: DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("The input could not be read: {e}."))
}

// ---- pieces of an answer ---------------------------------------------------

/// One line of a calculation: what, how, and how much.
pub fn step(what: &str, how: &str, value: f64) -> Value {
    json!({"what": what, "how": how, "value": value})
}

/// The entry for year `i`, from 0; the last one carries on.
pub fn at(list: &[f64], i: usize) -> f64 {
    list.get(i).or(list.last()).copied().unwrap_or(0.0)
}

/// `steps` values each side of the middle.
pub fn around(middle: f64, by: f64, steps: i32) -> Vec<f64> {
    (-steps..=steps).map(|k| middle + by * f64::from(k)).collect()
}

/// 0.085 as "8.5%".
pub fn percent(x: f64) -> String {
    format!("{}%", short(x * 100.0))
}

/// 9.5 as "9.5×".
pub fn times(x: f64) -> String {
    format!("{}×", short(x))
}

/// A number as a name: at most four figures that count, and commas.
pub fn short(x: f64) -> String {
    let decimals = if x == 0.0 { 0 } else { (3 - x.abs().log10().floor() as i32).clamp(0, 9) as usize };
    let s = format!("{:.decimals$}", x.abs());
    let (whole, rest) = s.split_once('.').unwrap_or((&s, ""));
    let mut out = String::new();
    for (k, c) in whole.chars().enumerate() {
        if k > 0 && (whole.len() - k) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    let rest = rest.trim_end_matches('0');
    if !rest.is_empty() {
        out = format!("{out}.{rest}");
    }
    if x < 0.0 && out != "0" {
        format!("−{out}")
    } else {
        out
    }
}

/// How a line or a column of a two-way table is named.
type Namer = fn(f64) -> String;

/// A two-way table: a line for each of `rows`, an entry for each of `columns`,
/// and both as names to put beside it.
pub fn grid(
    names: (Namer, Namer),
    rows: &[f64],
    columns: &[f64],
    f: impl Fn(f64, f64) -> Option<f64>,
) -> Value {
    json!({
        "row_names": rows.iter().map(|x| names.0(*x)).collect::<Vec<_>>(),
        "column_names": columns.iter().map(|x| names.1(*x)).collect::<Vec<_>>(),
        "rows": rows,
        "columns": columns,
        "values": rows.iter().map(|r| columns.iter().map(|c| f(*r, *c)).collect()).collect::<Vec<Vec<_>>>(),
    })
}

/// How a set of numbers is spread. Empty figures without any.
pub fn spread(x: &[f64]) -> Value {
    let q = |p| math::quantile(x, p);
    json!({"count": x.len(), "low": q(0.0), "q1": q(0.25), "median": q(0.5), "mean": math::mean(x), "q3": q(0.75), "high": q(1.0)})
}

/// What a simulation gave: its percentiles, and a histogram between the 1st and
/// the 99th, so that a stray result does not flatten the rest.
pub fn simulated(x: &[f64]) -> Value {
    if x.is_empty() {
        return Value::Null;
    }
    let mut s = x.to_vec();
    s.sort_by(f64::total_cmp);
    // Sorted already, so not math::quantile, which would sort for each one.
    let q = |p: f64| {
        let at = p * (s.len() - 1) as f64;
        let (i, j) = (at.floor() as usize, at.ceil() as usize);
        s[i] + (s[j] - s[i]) * (at - i as f64)
    };
    let (lo, hi) = (q(0.01), q(0.99));
    let mut bins = [0usize; 20];
    if hi > lo {
        for v in s.iter().filter(|v| (lo..=hi).contains(*v)) {
            bins[(((v - lo) / (hi - lo) * 20.0) as usize).min(19)] += 1;
        }
    }
    let edge = |k: usize| lo + (hi - lo) * k as f64 / 20.0;
    let histogram: Vec<Value> = bins.iter().enumerate().map(|(k, n)| json!({"from": edge(k), "to": edge(k + 1), "name": short(0.5 * (edge(k) + edge(k + 1))), "count": n})).collect();
    let sd = if s.len() > 1 { math::stdev(&s) } else { 0.0 };
    json!({
        "mean": math::mean(&s),
        "standard_deviation": sd,
        "standard_error": sd / (s.len() as f64).sqrt(),
        "p5": q(0.05), "p10": q(0.1), "p25": q(0.25), "p50": q(0.5), "p75": q(0.75), "p90": q(0.9), "p95": q(0.95),
        "histogram": if hi > lo { histogram } else { vec![json!({"from": lo, "to": hi, "name": short(lo), "count": s.len()})] },
    })
}

/// The parts of a result as the page draws them, in the order it does.
pub mod out {
    use serde_json::{json, Value};

    type Columns<'a> = &'a [(&'a str, &'a str, &'a str)];

    pub fn one(key: &str, label: &str, kind: &str) -> Value {
        json!({"key": key, "label": label, "type": kind})
    }

    /// The same, with a sentence on what it means.
    pub fn told(key: &str, label: &str, kind: &str, about: &str) -> Value {
        json!({"key": key, "label": label, "type": kind, "about": about})
    }

    fn columns(c: Columns) -> Vec<Value> {
        c.iter().map(|(k, l, t)| one(k, l, t)).collect()
    }

    pub fn table(key: &str, label: &str, c: Columns) -> Value {
        json!({"key": key, "label": label, "show": "table", "columns": columns(c)})
    }

    pub fn lines(key: &str, label: &str, x: (&str, &str), c: Columns) -> Value {
        json!({"key": key, "label": label, "show": "line", "x": x.0, "x_type": x.1, "lines": columns(c)})
    }

    pub fn bars(key: &str, label: &str, name: &str, value: &str, kind: &str) -> Value {
        json!({"key": key, "label": label, "show": "bars", "name": name, "value": value, "type": kind})
    }

    pub fn matrix(key: &str, label: &str, rows: &str, cols: &str, kind: &str) -> Value {
        json!({"key": key, "label": label, "show": "matrix", "rows": rows, "cols": cols, "type": kind})
    }

    /// One of the two-way tables of `grid`.
    pub fn grid(key: &str, label: &str, kind: &str) -> Value {
        matrix(&format!("{key}.values"), label, &format!("{key}.row_names"), &format!("{key}.column_names"), kind)
    }

    pub fn steps() -> Value {
        table(
            "steps",
            "How it is worked out",
            &[("what", "Step", "text"), ("how", "How", "text"), ("value", "Value", "number")],
        )
    }

    /// What `simulated` gives.
    pub fn simulated(key: &str, label: &str, kind: &str) -> Vec<Value> {
        let k = |s: &str| format!("{key}.{s}");
        vec![
            one(&k("p50"), &format!("{label}, middle of all runs"), kind),
            one(&k("mean"), &format!("{label}, average"), kind),
            told(&k("p5"), "One run in twenty is below", kind, "The fifth percentile."),
            told(&k("p95"), "One run in twenty is above", kind, "The ninety-fifth percentile."),
            told(
                &k("standard_deviation"),
                "Usual distance from the average",
                kind,
                "The standard deviation of all runs.",
            ),
            told(
                &k("standard_error"),
                "Error of the average itself",
                kind,
                "How far the average may be off because the number of runs is limited.",
            ),
            bars(&k("histogram"), "How often each result came up", "name", "count", "integer"),
        ]
    }
}

// ---- rates of return -------------------------------------------------------

/// Where `f` crosses 0, seen at the points given in order.
pub fn crossings(f: impl Fn(f64) -> f64, points: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut found: Vec<f64> = Vec::new();
    let mut last: Option<(f64, f64)> = None;
    for x in points {
        let y = f(x);
        if y == 0.0 {
            found.push(x);
        } else if let Some((a, _)) = last.filter(|(_, b)| b * y < 0.0) {
            found.extend(math::root(&f, a, x));
        }
        last = y.is_finite().then_some((x, y));
    }
    found
}

/// What flows of (year, amount) are worth at year 0.
pub fn npv(rate: f64, flows: &[(f64, f64)]) -> f64 {
    flows.iter().map(|(t, c)| c * (1.0 + rate).powf(-t)).sum()
}

/// Every yearly rate that makes the flows of (year, amount) worth nothing. A
/// flow that turns its sign once has one (Descartes' rule); with more turns the
/// whole range is looked through, and two rates closer than a tenth of a point
/// could be missed.
pub fn irrs(flows: &[(f64, f64)]) -> Vec<f64> {
    let mut f: Vec<(f64, f64)> = Vec::new();
    let mut sorted = flows.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (t, c) in sorted {
        match f.last_mut() {
            Some(l) if l.0 == t => l.1 += c,
            _ => f.push((t, c)),
        }
    }
    let size = f.iter().fold(0.0_f64, |s, p| s.max(p.1.abs()));
    f.retain(|p| p.1.abs() > size * 1e-14);
    let turns = f.windows(2).filter(|w| w[0].1 * w[1].1 < 0.0).count();
    if turns == 0 {
        return Vec::new();
    }
    let start = f[0].0;
    // In s = ln(1 + rate), which stays exact near −100% and far up alike.
    let worth = |s: f64| f.iter().map(|(t, c)| c / size * (-s * (t - start)).exp()).sum::<f64>();
    let reach = (600.0 / (f[f.len() - 1].0 - start)).min(14.0);
    let found = if turns == 1 {
        math::root(worth, -reach, reach).into_iter().collect()
    } else {
        let far = |k: i32| 0.02 * f64::from(k);
        let points = (-700..-50).map(far).chain((-1000..1500).map(|k| 0.001 * f64::from(k))).chain((75..=700).map(far));
        crossings(worth, points.filter(|s| s.abs() <= reach))
    };
    found.into_iter().map(f64::exp_m1).collect()
}

/// The internal rate of return, or why there is none to give.
pub fn irr(flows: &[(f64, f64)]) -> Result<f64, String> {
    match irrs(flows)[..] {
        [one] => Ok(one),
        [] => Err("There is no internal rate of return: no rate makes these cash flows worth nothing.".into()),
        ref many => {
            let list: Vec<_> = many.iter().map(|r| format!("{:.2}%", r * 100.0)).collect();
            Err(format!("The internal rate of return is not unique: {} all fit, because the cash flows change sign more than once.", list.join(" and ")))
        }
    }
}

/// Black and Scholes (1973) without dividends.
pub fn option(call: bool, spot: f64, strike: f64, years: f64, rate: f64, volatility: f64) -> f64 {
    let w = if call { 1.0 } else { -1.0 };
    let paid = strike * (-rate * years).exp();
    let sd = volatility * years.sqrt();
    if sd <= 0.0 || strike <= 0.0 || spot <= 0.0 {
        return (w * (spot - paid)).max(0.0);
    }
    let d = (spot / paid).ln() / sd + 0.5 * sd;
    w * (spot * math::cdf(w * d) - paid * math::cdf(w * (d - sd)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} is not {b}");
    }

    #[test]
    fn rates_of_return() {
        // 100 grows to 121 in two years: 10%.
        near(irr(&[(0.0, -100.0), (2.0, 121.0)]).unwrap(), 0.1, 1e-12);
        // −100, 230, −132 is −100·(1 − 1.1x)(1 − 1.2x): 10% and 20% both fit.
        let two = irrs(&[(0.0, -100.0), (1.0, 230.0), (2.0, -132.0)]);
        assert_eq!(two.len(), 2);
        near(two[0], 0.1, 1e-9);
        near(two[1], 0.2, 1e-9);
        assert!(irr(&[(0.0, -100.0), (1.0, 230.0), (2.0, -132.0)]).unwrap_err().contains("not unique"));
        // 100, −200, 150 at x = 1/(1+r): 150x² − 200x + 100 has no real root.
        assert!(irrs(&[(0.0, 100.0), (1.0, -200.0), (2.0, 150.0)]).is_empty());
        assert!(irr(&[(0.0, -100.0), (1.0, -5.0)]).is_err() && irr(&[]).is_err());
        // Any rate found makes the flows worth nothing, over odd dates too.
        let f = [(0.0, -80.0), (0.5, -20.0), (1.75, 30.0), (4.0, 45.0), (9.25, 60.0)];
        near(npv(irr(&f).unwrap(), &f), 0.0, 1e-10);
        // Nearly everything lost.
        near(irr(&[(0.0, -100.0), (1.0, 0.01)]).unwrap(), -0.9999, 1e-12);
    }

    #[test]
    fn options_keep_put_call_parity() {
        let (s, k, t, r, v) = (42.0, 40.0, 0.5, 0.1, 0.2);
        near(option(true, s, k, t, r, v) - option(false, s, k, t, r, v), s - k * (-r * t).exp(), 1e-12);
        // Hull's worked example: a call of 4.76 and a put of 0.81.
        near(option(true, s, k, t, r, v), 4.76, 0.005);
        near(option(false, s, k, t, r, v), 0.81, 0.005);
        near(option(true, 50.0, 40.0, 1.0, 0.0, 0.0), 10.0, 1e-12);
    }

    #[test]
    fn spreads() {
        let s = simulated(&(0..=100).map(f64::from).collect::<Vec<_>>());
        assert_eq!((s["p5"].as_f64(), s["p50"].as_f64(), s["mean"].as_f64()), (Some(5.0), Some(50.0), Some(50.0)));
        assert_eq!(s["histogram"].as_array().unwrap().iter().map(|v| v["count"].as_u64().unwrap()).sum::<u64>(), 99);
    }

    #[test]
    fn numbers_as_names() {
        for (x, name) in [
            (0.0, "0"),
            (12.0, "12"),
            (1.05, "1.05"),
            (-0.02, "−0.02"),
            (1_234_567.0, "1,234,567"),
            (14.23456, "14.23"),
            (1e-12, "0"),
        ] {
            assert_eq!(short(x), name);
        }
        assert_eq!((percent(0.085), times(9.5)), ("8.5%".into(), "9.5×".into()));
    }
}
