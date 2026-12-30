//! Statistics, forecasts and machine learning over market data: `run` by name,
//! `catalogue` for what there is.
//!
//! Written from the papers and textbooks named beside each formula. Whatever
//! looks back is made from past rows only, and says so where it can't be.

// Rows are counted in several lists at once here, and the index is the date.
#![allow(clippy::needless_range_loop)]

mod catalogue;
mod data;
mod factors;
mod features;
mod forecast;
mod hypothesis;
mod learn;
mod models;
mod pairs;
mod regimes;
mod regression;
mod similar;
mod structure;
#[cfg(test)]
mod tests;
mod util;
mod volatility;

use serde_json::{json, Map, Value};
use std::time::Duration;

/// Every analysis with its inputs and outputs, for a page to draw.
pub fn catalogue() -> Value {
    json!(catalogue::catalogue())
}

/// The longest a request may take, whatever was guessed beforehand. A debug
/// build is some twenty times slower, and is given the time.
const LONGEST: Duration = Duration::from_millis(if cfg!(debug_assertions) { 90_000 } else { 9_000 });

/// Runs one analysis. Whatever is wrong with the input comes back as a
/// sentence.
pub fn run(name: &str, input: Value) -> Result<Value, String> {
    util::within(LONGEST, || answer(name, input))
}

fn answer(name: &str, input: Value) -> Result<Value, String> {
    let mut input = match input {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err("the input must be an object".into()),
    };
    let given: Vec<&str> = catalogue::DATA.into_iter().filter(|k| input.get(*k).is_some_and(|v| !v.is_null())).collect();
    let data = data::Data::take(&mut input)?;
    let options = catalogue::fill(name, input, &given)?;
    let mut out = match name {
        "describe" => hypothesis::describe,
        "stationarity" => hypothesis::stationarity,
        "compare" => hypothesis::compare,
        "chi_square" => hypothesis::chi_square_request,
        "multiple_testing" => hypothesis::multiple_testing,
        "regression" => regression::request,
        "cointegration" => pairs::cointegration,
        "granger" => pairs::granger_request,
        "lead_lag" => pairs::lead_lag_request,
        "pca" => structure::pca,
        "clusters" => structure::clusters,
        "volatility" => volatility::request,
        "garch" => volatility::garch_request,
        "forecast" => forecast::request,
        "decompose" => forecast::decompose_request,
        "similar" => similar::request,
        "regimes" => regimes::request,
        "breaks" => regimes::breaks_request,
        "anomalies" => regimes::anomalies,
        "learn" => learn::request,
        "factor" => factors::request,
        "factor_regression" => factors::exposure,
        _ => return Err(format!("there is no '{name}'")),
    }(&data, options)?;
    // What was left out of the data comes before what is always worth knowing.
    if !data.notes.is_empty() {
        let own = out["notes"].as_array().cloned().unwrap_or_default();
        out["notes"] = json!(data.notes.iter().map(|n| json!(n)).chain(own).collect::<Vec<_>>());
    }
    Ok(out)
}
