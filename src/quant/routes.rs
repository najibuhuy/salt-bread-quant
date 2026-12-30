//! The HTTP side of the Quant Lab: finds the bars a question is about and
//! works on it away from the threads that serve everyone else.

use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;

use super::backtest::metrics::per_year;
use super::backtest::{self, align, Series};
use super::{portfolio, pricing, stats, valuation};
use crate::api::AppState;
use crate::market::bars::MOST;
use crate::market::id::MarketId;
use crate::market::interval::Interval;
use crate::market::routes::{interval, Body};
use crate::market::session::Session;
use crate::market::MarketError;

/// Bars before the test for the indicators to settle.
const WARM: usize = 400;
const MOST_MARKETS: usize = 20;
/// Markets read at a time.
const READERS: usize = 4;
/// Questions worked on at once: each may use several cores for seconds.
static DESK: Semaphore = Semaphore::const_new(2);
const PATIENCE: Duration = Duration::from_secs(30);

/// A set of calculations: each takes and gives JSON, and is described by an
/// entry of the set's catalogue, from which the page draws its form and result.
struct Area {
    name: &'static str,
    run: fn(&str, Value) -> Result<Value, String>,
    catalogue: LazyLock<Value>,
}

static AREAS: [Area; 4] = [
    Area { name: "portfolio", run: portfolio::run, catalogue: LazyLock::new(portfolio::catalogue) },
    Area { name: "pricing", run: pricing::run, catalogue: LazyLock::new(pricing::catalogue) },
    Area { name: "stats", run: stats::run, catalogue: LazyLock::new(stats::catalogue) },
    Area { name: "valuation", run: valuation::run, catalogue: LazyLock::new(valuation::catalogue) },
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/quant/catalogue", get(catalogue))
        .route("/api/quant/backtest/{kind}", post(test))
        .route("/api/quant/{area}/{name}", post(calculate))
}

async fn catalogue() -> Json<Value> {
    let mut all = json!({ "backtest": backtest::catalogue() });
    for a in &AREAS {
        all[a.name] = (*a.catalogue).clone();
    }
    Json(all)
}

/// Works `f` out on a thread of its own once there is room for it.
async fn work<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, MarketError> {
    let seat = tokio::time::timeout(PATIENCE, DESK.acquire())
        .await
        .map_err(|_| MarketError::Timeout("other calculations are still running; try again in a moment".into()))?
        .expect("never closed");
    let done = tokio::task::spawn_blocking(f).await;
    drop(seat);
    match done {
        Ok(answer) => answer.map_err(MarketError::Bad),
        Err(e) => {
            tracing::error!("quant: a calculation failed: {e}");
            Err(MarketError::Upstream("the calculation failed; its reason is in the backend's log".into()))
        }
    }
}

/// The newest `want` bars that all the markets have.
async fn series(s: &AppState, ids: &[String], iv: Interval, session: Session, want: usize) -> Result<Vec<Series>, MarketError> {
    if ids.is_empty() || ids.len() > MOST_MARKETS {
        return Err(MarketError::Bad(format!("ids must name 1 to {MOST_MARKETS} markets")));
    }
    let mut known: Vec<MarketId> = Vec::new();
    for raw in ids {
        let id = MarketId::parse(raw)?;
        if known.iter().any(|k| k.to_string() == id.to_string()) {
            return Err(MarketError::Bad(format!("{id} is named twice")));
        }
        known.push(id);
    }
    let read: Vec<Result<_, MarketError>> = stream::iter(known.clone())
        .map(|id| async move { s.market.bars_of(&id, iv, session, None, want.min(MOST)).await })
        .buffered(READERS)
        .collect()
        .await;
    let mut all = Vec::new();
    for page in read {
        all.push(page?.bars.clone());
    }
    let daily = iv.ms() >= 86_400_000;
    Ok(known.iter().map(MarketId::to_string).zip(align(all, daily)).collect())
}

#[derive(Deserialize)]
struct TestReq {
    #[serde(default)]
    ids: Vec<String>,
    interval: Option<String>,
    session: Option<String>,
    /// Bars to test on, besides those the indicators settle in.
    bars: Option<usize>,
    #[serde(flatten)]
    ask: backtest::Ask,
}

async fn test(State(s): State<AppState>, Path(kind): Path<String>, Body(q): Body<TestReq>) -> Result<Json<Value>, MarketError> {
    let iv = interval(q.interval.as_deref().unwrap_or("1d"))?;
    let session = Session::parse(q.session.as_deref())?;
    let bars = q.bars.unwrap_or(1000);
    if !(60..=MOST).contains(&bars) {
        return Err(MarketError::Bad(format!("bars must be from 60 to {MOST}")));
    }
    let all = series(&s, &q.ids, iv, session, bars + WARM).await?;
    let ids: Vec<String> = all.iter().map(|m| m.0.clone()).collect();
    let have = all[0].1.len();
    // With less history than asked for, the test gives way, not the settling:
    // half of what there is at the least.
    let warm = have.saturating_sub(bars).max(WARM.min(have / 2));
    let newest = all[0].1.last().map(|b| b.t);
    let mut out = work(move || backtest::run(&kind, &all, warm, &q.ask)).await?;
    out["ids"] = json!(ids);
    out["interval"] = iv.to_string().into();
    out["tested_bars"] = (have - warm.min(have)).into();
    // The last bar may still be moving, and with it what the strategy wants.
    out["last_bar_open"] = newest.is_some_and(|t| crate::model::now_ms() < t + iv.ms()).into();
    Ok(Json(out))
}

#[derive(Deserialize)]
struct SumReq {
    /// What the calculation's catalogue entry asks for, by key.
    #[serde(default)]
    input: Map<String, Value>,
    /// Markets whose prices it is about; the server puts them into `input`.
    #[serde(default)]
    ids: Vec<String>,
    /// The market to measure the others against.
    benchmark: Option<String>,
    interval: Option<String>,
    session: Option<String>,
    bars: Option<usize>,
}

fn asks_for<'a>(entry: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a str> {
    entry["inputs"].as_array().into_iter().flatten().filter(move |i| i["type"] == kind).filter_map(|i| i["key"].as_str())
}

/// Puts prices where the calculation asks for them, and how many bars make a
/// year unless that was given.
fn feed(entry: &Value, input: &mut Map<String, Value>, all: &[Series], ids: &[String], benchmark: Option<&str>) {
    let closes = |m: &Series| m.1.iter().map(|b| b.c).collect::<Vec<_>>();
    let picked: Vec<&Series> = ids.iter().filter_map(|id| all.iter().find(|m| m.0 == *id)).collect();
    for key in asks_for(entry, "assets") {
        input.insert(key.into(), picked.iter().map(|m| json!({ "id": m.0, "closes": closes(m) })).collect());
    }
    for key in asks_for(entry, "bars") {
        if let Some(m) = picked.first() {
            input.insert(key.into(), m.1.iter().map(|b| json!({ "t": b.t, "o": b.o, "h": b.h, "l": b.l, "c": b.c, "v": b.v })).collect());
        }
    }
    for key in asks_for(entry, "series") {
        if let Some(m) = all.iter().find(|m| Some(m.0.as_str()) == benchmark) {
            input.insert(key.into(), json!(closes(m)));
        }
    }
    let times: Vec<i64> = all[0].1.iter().map(|b| b.t).collect();
    for i in entry["inputs"].as_array().into_iter().flatten() {
        if let Some(key @ ("periods_per_year" | "per_year")) = i["key"].as_str() {
            if input.get(key).is_none_or(Value::is_null) {
                input.insert(key.into(), ((per_year(&times) * 100.0).round() / 100.0).into());
            }
        }
    }
}

async fn calculate(
    State(s): State<AppState>, Path((area, name)): Path<(String, String)>, Body(mut q): Body<SumReq>,
) -> Result<Json<Value>, MarketError> {
    let area = AREAS.iter().find(|a| a.name == area).ok_or_else(|| MarketError::Bad(format!("there is no area called {area}")))?;
    let entry = area.catalogue.as_array().into_iter().flatten().find(|e| e["name"] == name.as_str());
    let entry = entry.ok_or_else(|| MarketError::Bad(format!("{} has no calculation called {name}", area.name)))?;
    let mut out = json!({});
    let priced = ["assets", "bars", "series"].iter().any(|k| asks_for(entry, k).next().is_some());
    if priced && !q.ids.is_empty() {
        let iv = interval(q.interval.as_deref().unwrap_or("1d"))?;
        let bars = q.bars.unwrap_or(1000);
        if !(30..=MOST).contains(&bars) {
            return Err(MarketError::Bad(format!("bars must be from 30 to {MOST}")));
        }
        let ids = q.ids.iter().map(|i| Ok(MarketId::parse(i)?.to_string())).collect::<Result<Vec<_>, MarketError>>()?;
        let mut read = ids.clone();
        let benchmark = match q.benchmark.as_deref().filter(|_| asks_for(entry, "series").next().is_some()) {
            Some(b) => Some(MarketId::parse(b)?.to_string()),
            None => None,
        };
        if let Some(b) = benchmark.as_ref().filter(|b| !ids.contains(b)) {
            read.push(b.clone());
        }
        let mut all = series(&s, &read, iv, Session::parse(q.session.as_deref())?, bars).await?;
        for m in &mut all {
            m.1.drain(..m.1.len().saturating_sub(bars));
        }
        if all[0].1.is_empty() {
            return Err(MarketError::Bad("these markets have no bars at the same times".into()));
        }
        feed(entry, &mut q.input, &all, &ids, benchmark.as_deref());
        out = json!({ "ids": ids, "interval": iv.to_string(), "times": all[0].1.iter().map(|b| b.t).collect::<Vec<_>>() });
    }
    let run = area.run;
    out["result"] = work(move || run(&name, Value::Object(q.input))).await?;
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quant::ta::tests::walk;

    #[test]
    fn prices_go_where_they_are_asked_for() {
        let entry = json!({ "inputs": [
            { "key": "assets", "type": "assets" }, { "key": "index", "type": "series" }, { "key": "candles", "type": "bars" },
            { "key": "per_year", "type": "number" }, { "key": "window", "type": "integer" },
        ] });
        let all: Vec<Series> = vec![("A".into(), walk(40, 1)), ("B".into(), walk(40, 2)), ("X".into(), walk(40, 3))];
        let ids = ["B".to_string(), "A".to_string()];
        let mut input = Map::new();
        feed(&entry, &mut input, &all, &ids, Some("X"));
        // In the order they were picked, and without the benchmark among them.
        assert_eq!(input["assets"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect::<Vec<_>>(), ["B", "A"]);
        assert_eq!(input["assets"][0]["closes"][39], json!(all[1].1[39].c));
        assert_eq!(input["index"][0], json!(all[2].1[0].c));
        assert_eq!(input["candles"][5]["h"], json!(all[1].1[5].h));
        assert!((input["per_year"].as_f64().unwrap() - 365.25).abs() < 0.5, "{}", input["per_year"]);
        assert!(!input.contains_key("window"));

        let mut own = Map::from_iter([("per_year".to_string(), json!(52))]);
        feed(&entry, &mut own, &all, &ids, None);
        assert_eq!(own["per_year"], json!(52));
        assert!(!own.contains_key("index"));
    }

    #[test]
    fn the_catalogues_can_be_drawn() {
        let kinds = [
            "number", "integer", "money", "rate", "boolean", "text", "date", "choice", "numbers", "rates", "dates", "table", "assets",
            "bars", "series", "per_asset",
        ];
        for a in &AREAS {
            let tools = a.catalogue.as_array().unwrap();
            let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), tools.len(), "{}: two calculations share a name", a.name);
            for t in tools {
                let at = format!("{}/{}", a.name, t["name"]);
                for k in ["group", "label", "about"] {
                    assert!(t[k].as_str().is_some_and(|s| !s.is_empty()), "{at} has no {k}");
                }
                assert!(t["outputs"].as_array().is_some_and(|o| !o.is_empty()), "{at} has no outputs");
                for i in t["inputs"].as_array().unwrap() {
                    let kind = i["type"].as_str().unwrap_or("");
                    assert!(kinds.contains(&kind), "{at}: {} is of the unknown type {kind}", i["key"]);
                    assert!(i["label"].is_string() && i["key"].is_string(), "{at}: {i}");
                    assert!(kind != "choice" || i["options"].as_array().is_some_and(|o| o.iter().any(|x| x["value"] == i["default"])), "{at}: {i}");
                    assert!(kind != "table" || i["columns"].as_array().is_some_and(|c| !c.is_empty()), "{at}: {i}");
                }
            }
        }
    }
}
