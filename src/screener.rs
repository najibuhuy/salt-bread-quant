//! `POST /api/screener`: indicators and a rating for many markets at once.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::AppState;
use crate::indicators::{bollinger_position, closes, ema, macd_hist, relative_volume, rsi};
use crate::market::id::MarketId;
use crate::market::interval::Interval;
use crate::market::routes::{interval, Body};
use crate::market::{Bar, Market, MarketError};
use crate::model::now_ms;

const MOST: usize = 200;
/// Enough for the 50 average to have settled.
const BARS: usize = 120;
/// Markets read at a time: gentle on the exchanges, which also have limits
/// of their own in `market::upstream`.
const WORKERS: usize = 4;

#[derive(Deserialize)]
pub struct ScreenerReq {
    #[serde(default)]
    ids: Vec<String>,
    interval: Option<String>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
struct Row {
    last: Option<f64>,
    change_pct: Option<f64>,
    rsi: Option<f64>,
    macd_hist: Option<f64>,
    /// 1 or −1 when the histogram changed its sign within the last 3 bars.
    macd_cross: i32,
    /// 2: above a 20 average that is above the 50's; 1: above the 20's; the
    /// same below.
    ema_trend: i32,
    rvol: Option<f64>,
    bb_pos: Option<f64>,
    score: i32,
    rating: i32,
}

/// Rates the newest of `bars`, each `size` ms long, at the moment `now`.
fn evaluate(bars: &[Bar], size: i64, now: i64) -> Row {
    let Some(last) = bars.last() else { return Row::default() };
    let n = bars.len();
    let some = |x: f64| x.is_finite().then_some(x);
    let x = closes(bars);
    let mut row = Row { last: Some(last.c), ..Default::default() };
    if n >= 2 && x[n - 2] != 0.0 {
        row.change_pct = Some((last.c - x[n - 2]) / x[n - 2] * 100.0);
    }
    let strength = rsi(&x, 14)[n - 1];
    row.rsi = some(strength);

    let (e20, e50) = (ema(&x, 20)[n - 1], ema(&x, 50)[n - 1]);
    // Comparisons with a NaN are false: without the 50 the trend is ±1.
    row.ema_trend = if last.c > e20 {
        1 + i32::from(e20 > e50)
    } else if last.c < e20 {
        -1 - i32::from(e20 < e50)
    } else {
        0
    };

    let hist = macd_hist(&x, 12, 26, 9);
    row.macd_hist = some(hist[n - 1]);
    for i in n.saturating_sub(3).max(1)..n {
        if hist[i - 1] <= 0.0 && hist[i] > 0.0 {
            row.macd_cross = 1;
        } else if hist[i - 1] >= 0.0 && hist[i] < 0.0 {
            row.macd_cross = -1;
        }
    }

    // Just after the hour every new bar has next to no volume: until it is a
    // little on, the one before speaks for the market, unless this one has
    // passed it already.
    let mut at = n - 1;
    let elapsed = now - last.t;
    if n >= 22 && elapsed >= 0 && elapsed < size * 15 / 100 && last.v < bars[n - 2].v {
        at = n - 2;
    }
    row.rvol = some(relative_volume(bars, at, 20));
    row.bb_pos = some(bollinger_position(&x, 20, 2.0));

    let mut score = row.ema_trend + row.macd_cross;
    if hist[n - 1] > 0.0 {
        score += 1;
    } else if hist[n - 1] < 0.0 {
        score -= 1;
    }
    if strength < 35.0 || (55.0..=70.0).contains(&strength) {
        score += 1;
    } else if strength > 75.0 || (30.0..=45.0).contains(&strength) {
        score -= 1;
    }
    row.score = score;
    row.rating = match score {
        3.. => 2,
        1..=2 => 1,
        0 => 0,
        -2..=-1 => -1,
        _ => -2,
    };
    row
}

async fn scan(market: Arc<Market>, raw: String, iv: Interval) -> Value {
    let read = async {
        let id = MarketId::parse(&raw)?;
        let page = market.bars(&id, iv, None, BARS).await?;
        if page.bars.is_empty() {
            return Err(MarketError::Missing(format!("no {iv} bars of {id}")));
        }
        Ok(evaluate(&page.bars, iv.ms(), now_ms()))
    };
    match read.await {
        Ok(row) => {
            let mut v = json!(row);
            v["id"] = raw.into();
            v
        }
        Err(e) => json!({ "id": raw, "error": e.to_string() }),
    }
}

pub async fn screener(State(s): State<AppState>, Body(q): Body<ScreenerReq>) -> Result<Json<Value>, MarketError> {
    let iv = interval(q.interval.as_deref().unwrap_or("1h"))?;
    if q.ids.is_empty() || q.ids.len() > MOST {
        return Err(MarketError::Bad(format!("ids must name 1 to {MOST} markets")));
    }
    let rows: Vec<Value> =
        stream::iter(q.ids).map(|id| scan(s.market.clone(), id, iv)).buffered(WORKERS).collect().await;
    Ok(Json(json!({ "interval": iv.to_string(), "rows": rows })))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    /// Bars of the closes given, all of volume 100 but the last.
    fn bars(closes: impl Iterator<Item = f64>, last: f64) -> Vec<Bar> {
        let mut out: Vec<Bar> = closes
            .enumerate()
            .map(|(i, c)| Bar { t: (i as i64 + 1) * HOUR, o: c, h: c * 1.001, l: c * 0.999, c, v: 100.0 })
            .collect();
        out.last_mut().unwrap().v = last;
        out
    }

    fn rate(b: &[Bar]) -> Row {
        evaluate(b, HOUR, b.last().unwrap().t + HOUR)
    }

    /// Ninety closes that go up by `up` and down by `down` in turn, faster
    /// from the 70th on.
    fn trend(start: f64, up: [f64; 2], down: [f64; 2], up_first: bool) -> Vec<Bar> {
        let mut p = start;
        bars(
            (0..90).map(|i| {
                let k = usize::from(i >= 70);
                p += if (i % 2 == 0) == up_first { up[k] } else { -down[k] };
                p
            }),
            250.0,
        )
    }

    /// Ninety closes, by steps in percent that change on the way.
    fn path(start: f64, step: impl Fn(i32) -> f64) -> Vec<Bar> {
        let mut p = start;
        bars((0..90).map(|i| { p *= step(i); p }), 100.0)
    }

    #[test]
    fn an_uptrend_is_a_strong_buy() {
        let r = rate(&trend(100.0, [0.7, 0.95], [0.45, 0.55], true));
        assert_eq!(r.ema_trend, 2);
        assert!(r.macd_hist.unwrap() > 0.0);
        assert!((r.rvol.unwrap() - 2.5).abs() < 1e-9);
        assert!(r.bb_pos.unwrap() > 0.5);
        assert!(r.score >= 3 && r.rating == 2, "{r:?}");
    }

    #[test]
    fn a_downtrend_is_a_strong_sell() {
        let r = rate(&trend(140.0, [0.45, 0.55], [0.70, 0.95], true));
        assert_eq!(r.ema_trend, -2);
        assert!((30.0..=45.0).contains(&r.rsi.unwrap()), "{r:?}");
        assert!(r.score <= -3 && r.rating == -2, "{r:?}");
    }

    #[test]
    fn extremes_and_crosses() {
        let calm = |i: i32| if i % 2 == 0 { 1.002 } else { 0.998 };
        let low = rate(&path(180.0, |i| if i < 72 { calm(i) } else { 0.982 }));
        assert!(low.rsi.unwrap() < 30.0);
        let high = rate(&path(600.0, |i| if i < 72 { calm(i) } else { 1.018 }));
        assert!(high.rsi.unwrap() > 70.0);
        let gold = rate(&path(3000.0, |i| match i { ..60 => 1.001, 60..86 => 0.994, _ => 1.022 }));
        assert_eq!(gold.macd_cross, 1);
        let death = rate(&path(0.2, |i| match i { ..60 => 0.999, 60..86 => 1.006, _ => 0.978 }));
        assert_eq!(death.macd_cross, -1);
    }

    #[test]
    fn a_bar_just_begun_does_not_hide_the_volume() {
        let mut b = bars((0..30).map(|i| 100.0 + i as f64 * 0.5), 4.0);
        b[28].v = 220.0;
        let early = b[29].t + 2 * 60_000;
        assert!((evaluate(&b, HOUR, early).rvol.unwrap() - 2.2).abs() < 1e-9);
        // Past the bar before already: it speaks for itself.
        b[29].v = 300.0;
        assert!((evaluate(&b, HOUR, early).rvol.unwrap() - 300.0 / 106.0).abs() < 1e-9);
    }

    #[test]
    fn few_bars_are_no_trouble() {
        assert_eq!(evaluate(&[], HOUR, 0), Row::default());
        let one = rate(&bars([42.5].into_iter(), 1.0));
        assert_eq!((one.last, one.change_pct, one.rsi, one.rating), (Some(42.5), None, None, 0));
        let few = rate(&bars([10.0, 11.0, 12.0, 11.5, 13.0].into_iter(), 0.0));
        assert!(few.change_pct.is_some() && few.rsi.is_none() && few.rvol.is_none());
    }
}
