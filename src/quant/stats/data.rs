//! What a request brings: bars of one market, closes of several, or plain
//! numbers. Cleaned once here, so nothing after has to think of a gap; answers
//! about rows go back to the rows as they were sent.

use super::util::{series, Res, ASSETS, ROWS};
use serde::Deserialize;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    /// Milliseconds; NaN when the request gave none.
    pub t: f64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
    pub v: f64,
}

#[derive(Debug, Clone)]
pub struct Asset {
    pub id: String,
    pub closes: Vec<f64>,
}

#[derive(Debug, Default)]
pub struct Data {
    pub bars: Vec<Bar>,
    pub assets: Vec<Asset>,
    pub values: Vec<f64>,
    pub notes: Vec<String>,
    /// Where each clean row was among those sent, and how many those were.
    /// Empty when nothing was left out.
    pub(super) kept: Vec<usize>,
    pub(super) sent: usize,
}

#[derive(Deserialize)]
struct RawBar {
    t: Option<f64>,
    o: Option<f64>,
    h: Option<f64>,
    l: Option<f64>,
    c: Option<f64>,
    v: Option<f64>,
}

#[derive(Deserialize)]
struct RawAsset {
    id: String,
    closes: Vec<Option<f64>>,
    t: Option<Vec<f64>>,
}

/// Beyond these no market has a price, and squares would leave f64.
pub fn price(x: Option<f64>) -> Option<f64> {
    x.filter(|v| (1e-12..=1e15).contains(v))
}

/// A number of one's own: beyond these, squares would leave f64 at one end or
/// come to nothing at the other.
pub fn usable(x: Option<f64>) -> Option<f64> {
    x.filter(|v| v.abs() <= 1e15).map(|v| if v.abs() < 1e-30 { 0.0 } else { v })
}

/// Turns away long lists before they are copied into anything.
pub fn small_enough(v: &Value, what: &str) -> Res<()> {
    fn count(v: &Value, longest: &mut usize) -> usize {
        match v {
            Value::Array(a) => {
                *longest = (*longest).max(a.len());
                1 + a.iter().map(|x| count(x, longest)).sum::<usize>()
            }
            Value::Object(o) => 1 + o.values().map(|x| count(x, longest)).sum::<usize>(),
            _ => 1,
        }
    }
    let mut longest = 0;
    let all = count(v, &mut longest);
    if longest > ROWS {
        return Err(format!("{what} has {longest} rows; the limit is {ROWS}"));
    }
    if all > 2 * ROWS * (ASSETS + 1) {
        return Err(format!("{what} is too large"));
    }
    Ok(())
}

fn read<T: for<'a> Deserialize<'a>>(input: &mut Map<String, Value>, key: &str) -> Res<Option<T>> {
    match input.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            small_enough(&v, key)?;
            serde_json::from_value(v).map(Some).map_err(|e| format!("{key}: {e}"))
        }
    }
}

impl Data {
    pub fn take(input: &mut Map<String, Value>) -> Res<Data> {
        let mut d = Data::default();
        if let Some(raw) = read::<Vec<RawBar>>(input, "bars")? {
            d.set_bars(raw);
        }
        if let Some(raw) = read::<Vec<RawAsset>>(input, "assets")? {
            d.set_assets(raw)?;
        }
        // Plain numbers: "returns" where that is what they must be.
        for key in ["values", "returns"] {
            if let Some(raw) = read::<Vec<Option<f64>>>(input, key)? {
                let good: Vec<(usize, f64)> =
                    raw.iter().enumerate().filter_map(|(i, v)| usable(*v).map(|v| (i, v))).collect();
                d.keep(raw.len(), good.iter().map(|g| g.0).collect(), "values that were missing or beyond any use");
                d.values = good.into_iter().map(|g| g.1).collect();
            }
        }
        Ok(d)
    }

    fn keep(&mut self, sent: usize, kept: Vec<usize>, what: &str) {
        let gone = sent - kept.len();
        if gone > 0 {
            self.notes.push(format!("Left out {gone} {what}."));
        }
        let whole = kept.iter().enumerate().all(|(i, k)| i == *k) && gone == 0;
        (self.kept, self.sent) = if whole { (vec![], 0) } else { (kept, sent) };
    }

    /// Where clean row `i` was among the rows sent; past the last, after them.
    pub fn row(&self, i: usize) -> usize {
        match self.kept.get(i) {
            Some(k) => *k,
            None if self.kept.is_empty() => i,
            None => self.sent + i - self.kept.len(),
        }
    }

    /// Lines for a chart over the rows sent, the first value belonging to clean
    /// row `first`. A row left out is a gap, so that dates stay in place.
    pub fn chart(&self, out: &mut Value, key: &str, first: usize, lines: &[(&str, &[f64])]) {
        let rows: Vec<usize> = (0..lines.iter().map(|l| l.1.len()).max().unwrap_or(0)).map(|i| self.row(first + i)).collect();
        let from = rows.iter().copied().min().unwrap_or(0);
        let long = rows.iter().max().map_or(0, |m| m + 1 - from);
        let mut held = Map::new();
        for (name, x) in lines {
            let mut y = vec![f64::NAN; long];
            rows.iter().zip(*x).for_each(|(r, v)| y[r - from] = *v);
            held.insert(name.to_string(), series(&y));
        }
        out[key] = Value::Object(held);
        out[format!("{key}_from")] = json!(from);
    }

    fn set_bars(&mut self, raw: Vec<RawBar>) {
        let n = raw.len();
        let mut mended = 0;
        let mut bars: Vec<(usize, Bar)> = raw
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let c = price(b.c)?;
                let o = price(b.o).unwrap_or(c);
                let (h, l) = (price(b.h).unwrap_or(o.max(c)), price(b.l).unwrap_or(o.min(c)));
                let (top, low) = (h.max(o).max(c), l.min(o).min(c));
                mended += usize::from(top != h || low != l);
                let v = b.v.filter(|v| (0.0..=1e18).contains(v)).unwrap_or(0.0);
                Some((i, Bar { t: b.t.unwrap_or(f64::NAN), o, h: top, l: low, c, v }))
            })
            .collect();
        if mended > 0 {
            self.notes.push(format!("{mended} bars had a high or low inside their open and close, and were widened."));
        }
        // Out of order, a "past" window would hold the future.
        if bars.iter().all(|b| !b.1.t.is_nan()) && bars.windows(2).any(|w| w[0].1.t >= w[1].1.t) {
            bars.sort_by(|a, b| a.1.t.total_cmp(&b.1.t));
            bars.dedup_by(|later, kept| {
                let same = later.1.t == kept.1.t;
                if same {
                    *kept = *later;
                }
                same
            });
            self.notes.push("The bars were not in time order, and were sorted; of two with one time the later stayed.".into());
        }
        self.keep(n, bars.iter().map(|b| b.0).collect(), "bars without a usable close, or with the time of another");
        self.bars = bars.into_iter().map(|b| b.1).collect();
    }

    fn set_assets(&mut self, raw: Vec<RawAsset>) -> Res<()> {
        if raw.len() > ASSETS {
            return Err(format!("{} assets; the limit is {ASSETS}", raw.len()));
        }
        for (i, a) in raw.iter().enumerate() {
            if raw[..i].iter().any(|b| b.id == a.id) {
                return Err(format!("asset '{}' is there twice", a.id));
            }
            if a.t.as_ref().is_some_and(|t| t.len() != a.closes.len()) {
                return Err(format!("asset '{}' has a different number of times than closes", a.id));
            }
        }
        let Some(first) = raw.first() else { return Ok(()) };
        // Rows by time when every asset has times, by place otherwise.
        let rows: Vec<Vec<Option<f64>>> = if raw.iter().all(|a| a.t.is_some()) {
            use std::collections::BTreeMap;
            let mut by_time: BTreeMap<i64, Vec<Option<f64>>> = BTreeMap::new();
            for (i, a) in raw.iter().enumerate() {
                for (t, c) in a.t.iter().flatten().zip(&a.closes) {
                    by_time.entry(*t as i64).or_insert_with(|| vec![None; raw.len()])[i] = *c;
                }
            }
            by_time.into_values().collect()
        } else {
            if let Some(b) = raw.iter().find(|a| a.closes.len() != first.closes.len()) {
                return Err(format!(
                    "'{}' has {} closes and '{}' has {}: send the same dates for each, or a list \"t\" of times beside every \"closes\" so they can be matched",
                    first.id, first.closes.len(), b.id, b.closes.len()
                ));
            }
            (0..first.closes.len()).map(|k| raw.iter().map(|a| a.closes[k]).collect()).collect()
        };
        let n = rows.len();
        let (kept, full): (Vec<usize>, Vec<Vec<f64>>) =
            rows.into_iter().enumerate().filter_map(|(i, r)| r.into_iter().map(price).collect::<Option<_>>().map(|r| (i, r))).unzip();
        self.keep(n, kept, "dates on which not every market had a price");
        self.assets = raw
            .into_iter()
            .enumerate()
            .map(|(i, a)| Asset { id: a.id, closes: full.iter().map(|r| r[i]).collect() })
            .collect();
        Ok(())
    }

    /// Prices of the one market meant, or the plain values.
    pub fn levels(&self) -> Res<Vec<f64>> {
        if !self.bars.is_empty() {
            Ok(self.bars.iter().map(|b| b.c).collect())
        } else if let Some(a) = self.assets.first() {
            Ok(a.closes.clone())
        } else if !self.values.is_empty() {
            Ok(self.values.clone())
        } else {
            Err("choose a market, or give numbers of your own".into())
        }
    }

    /// Whether the series is prices, so that logs and returns make sense.
    pub fn priced(&self) -> bool {
        !self.bars.is_empty() || !self.assets.is_empty()
    }

    /// Log returns of prices; plain values are taken to be returns already.
    pub fn returns(&self) -> Res<Vec<f64>> {
        let x = self.levels()?;
        Ok(if self.priced() { log_returns(&x) } else { x })
    }

    pub fn need_bars(&self) -> Res<&[Bar]> {
        if self.bars.is_empty() {
            return Err("choose a market: this needs its bars".into());
        }
        Ok(&self.bars)
    }

    pub fn need_assets(&self, least: usize) -> Res<&[Asset]> {
        if self.assets.len() < least {
            let s = if least == 1 { "" } else { "s" };
            return Err(format!("choose at least {least} market{s}; there are {}", self.assets.len()));
        }
        Ok(&self.assets)
    }

    /// Another list that goes with the rows sent, less those left out here.
    pub fn align(&self, x: &[Option<f64>], what: &str) -> Res<Vec<Option<f64>>> {
        let clean = self.assets.first().map_or(self.bars.len(), |a| a.closes.len());
        let sent = if self.kept.is_empty() { clean } else { self.sent };
        if x.len() != sent {
            return Err(format!("{what} has {} values and the markets have {sent} rows: one is needed for each row", x.len()));
        }
        Ok((0..clean).map(|i| x[self.row(i)]).collect())
    }

    pub fn ids(&self) -> Vec<&str> {
        self.assets.iter().map(|a| a.id.as_str()).collect()
    }

    /// Time of clean row `i`, when the request gave times.
    pub fn time(&self, i: usize) -> Value {
        self.bars.get(i).filter(|b| !b.t.is_nan()).map_or(Value::Null, |b| json!(b.t as i64))
    }
}

pub fn log_returns(x: &[f64]) -> Vec<f64> {
    x.windows(2).map(|w| (w[1] / w[0]).ln()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(v: Value) -> Res<Data> {
        let Value::Object(mut m) = v else { unreachable!() };
        Data::take(&mut m)
    }

    #[test]
    fn rows_left_out_keep_their_place() {
        let d = take(json!({ "bars": [{ "t": 1, "c": 10 }, { "t": 2, "c": null }, { "t": 3, "c": 12, "h": 11 }, { "t": 4, "c": 13 }] })).unwrap();
        assert_eq!(d.levels().unwrap(), [10.0, 12.0, 13.0]);
        assert_eq!((d.row(0), d.row(1), d.row(2), d.row(3)), (0, 2, 3, 4));
        assert_eq!((d.bars[1].h, d.notes.len()), (12.0, 2));
        assert_eq!(d.time(1), json!(3));
        let mut out = json!({});
        d.chart(&mut out, "line", 1, &[("a", &[5.0, 6.0])]);
        assert_eq!(out, json!({ "line": { "a": [5.0, 6.0] }, "line_from": 2 }));
        d.chart(&mut out, "line", 0, &[("a", &[4.0, 5.0, 6.0])]);
        assert_eq!(out["line"]["a"], json!([4.0, null, 5.0, 6.0]));
        assert_eq!(d.align(&[Some(1.0), Some(2.0), Some(3.0), None], "x").unwrap(), [Some(1.0), Some(3.0), None]);
        assert!(d.align(&[Some(1.0)], "x").is_err());
    }

    #[test]
    fn bars_out_of_order_are_sorted() {
        let d = take(json!({ "bars": [{ "t": 3, "c": 30 }, { "t": 1, "c": 10 }, { "t": 2, "c": 20 }, { "t": 1, "c": 11 }] })).unwrap();
        assert_eq!(d.levels().unwrap(), [11.0, 20.0, 30.0]);
        let mut out = json!({});
        d.chart(&mut out, "line", 0, &[("a", &[1.0, 2.0, 3.0])]);
        assert_eq!(out["line"]["a"], json!([3.0, null, 2.0, 1.0]));
    }

    #[test]
    fn markets_are_matched_by_time_or_must_be_as_long() {
        let a = |id: &str, c: Value| json!({ "id": id, "closes": c });
        assert!(take(json!({ "assets": [a("A", json!([1, 2, 3])), a("B", json!([1, 2]))] })).unwrap_err().contains("'A' has 3"));
        assert!(take(json!({ "assets": [a("A", json!([1])), a("A", json!([1]))] })).is_err());
        let d = take(json!({ "assets": [
            { "id": "A", "closes": [1, 2, 3], "t": [10, 20, 30] }, { "id": "B", "closes": [5, 6, 7], "t": [20, 30, 40] }] })).unwrap();
        assert_eq!((d.assets[0].closes.clone(), d.assets[1].closes.clone()), (vec![2.0, 3.0], vec![5.0, 6.0]));
        let d = take(json!({ "assets": [a("A", json!([1, 0, 3])), a("B", json!([4, 5, 6]))] })).unwrap();
        assert_eq!(d.assets[1].closes, [4.0, 6.0]);
        assert!(take(json!({ "bars": vec![json!({ "c": 1 }); ROWS + 1] })).unwrap_err().contains("limit"));
        assert!(take(json!({ "assets": (0..=ASSETS).map(|i| a(&i.to_string(), json!([1]))).collect::<Vec<_>>() })).is_err());
    }
}
