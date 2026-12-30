//! Portfolios: how to weigh them, what they may lose and how they did.
//!
//! `run` takes a name and JSON and gives JSON back. `catalogue` lists the
//! names and their inputs, and is also what `run` reads defaults and limits
//! from, so that a form drawn from it and the server can't disagree.

mod catalogue;
mod estimate;
mod limits;
mod optimise;
mod performance;
mod plan;
mod risk;
mod schemes;
mod solver;
#[cfg(test)]
mod tests;

use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub use catalogue::catalogue;

// The server has no login: these keep a single request from tying it up.
pub const MAX_ASSETS: usize = 50;
pub const MAX_ROWS: usize = 5_000;
/// A price that grows more than this many times in one period is a mistake.
const MAX_JUMP: f64 = 1_000.0;
/// A variance a period below this is an asset that doesn't move.
const FLAT: f64 = 1e-18;

pub fn run(name: &str, input: Value) -> Result<Value, String> {
    let input = catalogue::complete(name, input)?;
    match name {
        "optimise" => optimise::run(read(input)?),
        "frontier" => optimise::frontier(read(input)?),
        "estimates" => optimise::estimates(read(input)?),
        "allocate" => plan::allocate(read(input)?),
        "risk" => risk::run(read(input)?),
        "performance" => performance::run(read(input)?),
        "attribution" => performance::attribution(read(input)?),
        "project" => plan::project(read(input)?),
        "irr" => plan::irr(read(input)?),
        "skill" => plan::skill(read(input)?),
        _ => Err(format!("There is no portfolio tool “{name}”.")),
    }
}

fn read<T: DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|e| format!("The input can't be read: {e}."))
}

/// Text from outside, short enough for a message.
fn short(s: &str) -> String {
    s.chars().take(40).collect()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    id: String,
    closes: Vec<Option<f64>>,
}

/// Prices as they arrive: one list an asset, all of the same days, oldest first.
#[derive(Debug, Clone, Deserialize)]
pub struct Market {
    assets: Option<Vec<Asset>>,
    benchmark: Option<Vec<Option<f64>>>,
    /// Always there, but for "allocate", which has no use for it.
    #[serde(default)]
    periods_per_year: f64,
}

/// Checked prices, as returns: one list an asset.
#[derive(Debug, Clone)]
pub struct Data {
    pub ids: Vec<String>,
    pub returns: Vec<Vec<f64>>,
    pub benchmark: Option<Vec<f64>>,
    pub ppy: f64,
}

/// A list without gaps.
fn series(name: &str, x: &[Option<f64>]) -> Result<Vec<f64>, String> {
    if x.len() > MAX_ROWS {
        return Err(format!("{} has {} rows; at most {MAX_ROWS} are allowed.", short(name), x.len()));
    }
    x.iter().enumerate().map(|(i, v)| v.filter(|v| v.is_finite()).ok_or_else(|| format!("{} has no number in row {}.", short(name), i + 1))).collect()
}

/// Returns of a list of prices.
fn returns_of(name: &str, x: &[f64]) -> Result<Vec<f64>, String> {
    if x.len() < 3 {
        return Err(format!("{} has {} prices; at least 3 are needed.", short(name), x.len()));
    }
    if let Some(i) = x.iter().position(|v| *v <= 0.0) {
        return Err(format!("{} has a price of {} in row {}. Prices must be above 0.", short(name), x[i], i + 1));
    }
    let r: Vec<f64> = x.windows(2).map(|w| w[1] / w[0] - 1.0).collect();
    match r.iter().position(|v| !(*v <= MAX_JUMP)) {
        Some(i) => Err(format!("{} grows more than {MAX_JUMP} times in row {}. That looks like a mistake in the prices.", short(name), i + 2)),
        None => Ok(r),
    }
}

impl Market {
    fn is_empty(&self) -> bool {
        self.assets.as_ref().is_none_or(|a| a.is_empty())
    }

    fn closes(&self) -> Result<(Vec<String>, Vec<Vec<f64>>), String> {
        let assets = self.assets.as_deref().unwrap_or_default();
        if assets.is_empty() {
            return Err("There are no assets.".into());
        }
        if assets.len() > MAX_ASSETS {
            return Err(format!("There are {} assets; at most {MAX_ASSETS} are allowed.", assets.len()));
        }
        let ids: Vec<String> = assets.iter().map(|a| a.id.clone()).collect();
        for (i, id) in ids.iter().enumerate() {
            if id.is_empty() || id.chars().count() > 64 {
                return Err(format!("The id of asset {} must have 1 to 64 characters.", i + 1));
            }
            if ids[..i].contains(id) {
                return Err(format!("{} is in the list twice.", short(id)));
            }
        }
        let closes = assets.iter().map(|a| series(&a.id, &a.closes)).collect::<Result<Vec<_>, _>>()?;
        for (id, c) in ids.iter().zip(&closes) {
            if c.len() != closes[0].len() {
                return Err(format!("{} has {} prices and {} has {}. All must cover the same days.", short(id), c.len(), short(&ids[0]), closes[0].len()));
            }
            returns_of(id, c)?;
        }
        Ok((ids, closes))
    }

    fn benchmark_prices(&self) -> Result<Option<Vec<f64>>, String> {
        self.benchmark.as_ref().filter(|b| !b.is_empty()).map(|b| series("The benchmark", b)).transpose()
    }

    fn read(&self) -> Result<Data, String> {
        let (ids, closes) = self.closes()?;
        let benchmark = match self.benchmark_prices()? {
            Some(b) if b.len() != closes[0].len() => {
                return Err(format!("The benchmark has {} prices and the assets {}. They must cover the same days.", b.len(), closes[0].len()));
            }
            Some(b) => Some(returns_of("The benchmark", &b)?),
            None => None,
        };
        let returns = ids.iter().zip(&closes).map(|(id, c)| returns_of(id, c)).collect::<Result<Vec<_>, _>>()?;
        Ok(Data { ids, returns, benchmark, ppy: self.periods_per_year })
    }
}

/// Returns of a mix whose weights are put back every period. What isn't
/// invested earns `idle` a period.
fn mix_returns(returns: &[Vec<f64>], w: &[f64], idle: f64) -> Vec<f64> {
    let rest = (1.0 - w.iter().sum::<f64>()) * idle;
    (0..returns[0].len()).map(|t| rest + returns.iter().zip(w).map(|(r, w)| w * r[t]).sum::<f64>()).collect()
}

/// A number for each asset: one for all, a list in the assets' order, or by id.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, expecting = "a number for each asset must be one number, a list of numbers, or numbers by asset id")]
pub enum PerAsset {
    One(f64),
    List(Vec<f64>),
    ById(BTreeMap<String, f64>),
}

fn place(id: &str, ids: &[String]) -> Result<usize, String> {
    ids.iter().position(|x| x == id).ok_or_else(|| format!("{} is not one of the assets.", short(id)))
}

fn by_id(map: &BTreeMap<String, f64>, what: &str, ids: &[String], most: f64) -> Result<Vec<Option<f64>>, String> {
    let mut out = vec![None; ids.len()];
    for (id, v) in map {
        if !(v.abs() <= most) {
            return Err(format!("{what}: {v} for {} is out of range.", short(id)));
        }
        out[place(id, ids).map_err(|e| format!("{what}: {e}"))?] = Some(*v);
    }
    Ok(out)
}

impl PerAsset {
    /// What was given for each asset. `most` is the largest size allowed.
    fn some(&self, what: &str, ids: &[String], most: f64) -> Result<Vec<Option<f64>>, String> {
        let list = match self {
            Self::ById(map) => return by_id(map, what, ids, most),
            Self::One(v) => vec![*v; ids.len()],
            Self::List(v) => v.clone(),
        };
        if list.len() != ids.len() {
            return Err(format!("{what}: there are {} numbers for {} assets.", list.len(), ids.len()));
        }
        match list.iter().find(|v| !(v.abs() <= most)) {
            Some(v) => Err(format!("{what}: {v} is out of range.")),
            None => Ok(list.into_iter().map(Some).collect()),
        }
    }

    fn read(&self, what: &str, ids: &[String], default: f64, most: f64) -> Result<Vec<f64>, String> {
        Ok(self.some(what, ids, most)?.into_iter().map(|v| v.unwrap_or(default)).collect())
    }
}
