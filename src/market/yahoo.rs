//! Stocks, indices, currencies and futures, from the chart and spark
//! endpoints behind Yahoo Finance's own pages: keyless, unofficial, and for
//! most exchanges delayed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Datelike, Weekday};
use chrono_tz::Tz;
use futures_util::future::join_all;
use serde_json::Value;

use super::id::{Kind, MarketId, YahooSpec};
use super::interval::{at_minute, local_date, midnight, tidy, Interval, Unit};
use super::quotes::ONE_BY_ONE;
use super::session::Session;
use super::*;
use crate::model::now_ms;

const HOST: &str = "query1.finance.yahoo.com";
pub const NATIVES: &[&str] = &["1m", "5m", "15m", "30m", "1h", "1d", "1w", "1M"];
const DAY: i64 = 86_400_000;
/// How many markets one spark request takes.
const SPARK: usize = 20;
/// Of a long list, how many have their day's range asked for at a time.
const RANGES: usize = 4;

/// Yahoo's name for a bar size, how far back it keeps it and how much one
/// request may span, in days. A day short of its limits, which it checks
/// against its own clock.
fn source(iv: Interval) -> Result<(&'static str, Option<i64>, i64)> {
    Ok(match iv.to_string().as_str() {
        "1m" => ("1m", Some(29), 7),
        "5m" => ("5m", Some(59), 59),
        "15m" => ("15m", Some(59), 59),
        "30m" => ("30m", Some(59), 59),
        "1h" => ("1h", Some(729), 729),
        "1d" => ("1d", None, 36_500),
        "1w" => ("1wk", None, 36_500),
        "1M" => ("1mo", None, 36_500),
        _ => return Err(MarketError::Unsupported(format!("Yahoo has no {iv} bars"))),
    })
}

async fn chart(m: &Market, id: &MarketId, ticker: &str, query: &[(&str, String)]) -> Result<Option<Value>> {
    // `^` and `=` are escaped by the URL parser; the id let nothing else in.
    let mut r = m.ask(HOST, &format!("/v8/finance/chart/{ticker}"), query).await?;
    let v = r.body["chart"].take();
    if r.ok() && v["result"][0].is_object() {
        return Ok(Some(v["result"][0].clone()));
    }
    let why = text(&v["error"]["description"]).to_string();
    match r.status {
        404 => Err(missing(id)),
        // Asked for days before its first, or minutes it no longer has.
        400 if why.contains("Data doesn't exist") => Ok(None),
        422 if why.contains("not available") || why.contains("must be within") => Ok(None),
        s => Err(MarketError::Upstream(format!("Yahoo: HTTP {s}: {why}"))),
    }
}

pub async fn page(m: &Market, id: &MarketId, iv: Interval, session: Session, end: i64, n: usize) -> Result<Page> {
    let spec = session.hours(m.spec(id).await?);
    if spec.forex() && iv.unit == Unit::Day {
        return forex_days(m, id, &spec, end, n).await;
    }
    window(m, id, &spec, iv, session, end, n).await
}

/// How far back to ask for about `n` bars, given how much of a week trades.
fn span(spec: &YahooSpec, iv: Interval, n: usize) -> i64 {
    let n = n as i64;
    match iv.unit {
        Unit::Day => (n * 7 / 5 + 10) * DAY,
        Unit::Week | Unit::Month => (n + 1) * iv.longest_ms(),
        _ => {
            let days = (n * iv.ms()) / (spec.minutes() * 60_000) + 1;
            (days * 7 / 5 + 4) * DAY
        }
    }
}

/// The start of the period of `iv` holding `t`: a window that began inside
/// one would get only part of it.
fn aligned(tz: Tz, iv: Interval, t: i64) -> i64 {
    let d = local_date(tz, t);
    match iv.unit {
        Unit::Week => midnight(tz, d - chrono::Duration::days(d.weekday().num_days_from_monday() as i64)),
        Unit::Month => midnight(tz, d.with_day(1).unwrap_or(d)),
        _ => midnight(tz, d),
    }
}

async fn window(
    m: &Market,
    id: &MarketId,
    spec: &YahooSpec,
    iv: Interval,
    session: Session,
    end: i64,
    n: usize,
) -> Result<Page> {
    let (name, back, most) = source(iv)?;
    let now = now_ms();
    let live = end > now;
    let base = [("interval", name.to_string()), ("includePrePost", (session == Session::Ext).to_string())];
    let bars_of = |v: Value| -> Result<Vec<Bar>> {
        let mut bars = parse(&v, iv)?;
        bars.retain(|b| session.keeps(b.t));
        Ok(bars)
    };
    if live && n <= 5 {
        // The last few: the last session, however long ago it was.
        let range = match iv.unit {
            Unit::Week => "1mo",
            Unit::Month => "3mo",
            Unit::Minute => "1d",
            _ => "5d",
        };
        let got = chart(m, id, &spec.ticker, &[&base[..], &[("range", range.into())]].concat()).await?;
        let bars = got.map(bars_of).transpose()?.unwrap_or_default();
        if let Some(first) = bars.first() {
            return Ok(Page { next: Some(first.t), bars });
        }
    }
    let floor = back.map_or(0, |d| now - d * DAY);
    if end <= floor {
        return Ok(Page::default());
    }
    let end = end.min(now + DAY);
    let from = aligned(spec.tz, iv, end - span(spec, iv, n).min(most * DAY - DAY)).max(floor);
    // Past the end by a bar, or the last one could be cut short; and from a
    // second early, as it gives the bar at the very start no volume.
    let to = (end + iv.longest_ms()).min(now + 60_000);
    let span = [("period1", ((from / 1000) - 1).max(0).to_string()), ("period2", (to / 1000).to_string())];
    let Some(v) = chart(m, id, &spec.ticker, &[base, span].concat()).await? else { return Ok(Page::default()) };
    let listed = int(&v["meta"]["firstTradeDate"]).map_or(0, |t| t * 1000);
    let mut bars = bars_of(v)?;
    bars.retain(|b| b.t >= from && b.t < end);
    Ok(Page { bars, next: (from > floor.max(listed)).then_some(from) })
}

/// A currency's day: from midnight in London, the few hours of Sunday evening
/// counted with Monday, as every bank's calendar has them.
fn forex_day(t: i64) -> i64 {
    let d = local_date(Tz::Europe__London, t);
    let on = match d.weekday() {
        Weekday::Sat => 2,
        Weekday::Sun => 1,
        _ => 0,
    };
    midnight(Tz::Europe__London, d + chrono::Duration::days(on))
}

/// Yahoo's own days of a currency close where the day before did, so they are
/// made of its hours for as far back as it has those.
async fn forex_days(m: &Market, id: &MarketId, spec: &YahooSpec, end: i64, n: usize) -> Result<Page> {
    let day = Interval::parse("1d").expect("a day");
    let hour = Interval::parse("1h").expect("an hour");
    let cut = forex_day(now_ms() - 727 * DAY);
    if end <= cut {
        return window(m, id, spec, day, Session::Usual, end, n).await;
    }
    let from = forex_day(end.min(now_ms() + DAY) - (n as i64 * 7 / 5 + 4) * DAY).max(cut);
    // The day `end` falls in opens before it, so it is due whole.
    let hours = window(m, id, spec, hour, Session::Usual, end + DAY, ((end + DAY - from) / hour.ms()) as usize).await?;
    let mut bars: Vec<Bar> = Vec::new();
    for b in hours.bars {
        let t = forex_day(b.t);
        match bars.last_mut() {
            Some(d) if d.t == t => d.absorb(&b),
            _ => bars.push(Bar { t, ..b }),
        }
    }
    bars.retain(|b| b.t >= from && b.t < end);
    let listed = hours.next.is_some() || from == cut;
    Ok(Page { bars, next: listed.then_some(from) })
}

/// The hours a chart is of: when each part opens and closes, and which it is.
/// A list a day; with `includePrePost` three such, by name.
fn periods(meta: &Value) -> Vec<(i64, i64, &'static str)> {
    let v = &meta["tradingPeriods"];
    let of = |v: &Value, name: &'static str| -> Vec<(i64, i64, &'static str)> {
        let read = |p: &Value| Some((int(&p["start"])? * 1000, int(&p["end"])? * 1000, name));
        rows(v).iter().flat_map(rows).filter_map(read).collect()
    };
    if v.is_array() {
        return of(v, "regular");
    }
    ["pre", "regular", "post"].iter().flat_map(|k| of(&v[*k], k)).collect()
}

/// The newest trade outside the regular hours, for `Market::extended`: which
/// part of the day it was in, its price and time, and the last regular close.
pub async fn extended(m: &Market, id: &MarketId) -> Result<Option<(&'static str, f64, f64, i64)>> {
    let query = [("interval", "1m".into()), ("range", "1d".into()), ("includePrePost", "true".to_string())];
    let spec = m.spec(id).await?;
    Ok(chart(m, id, &spec.ticker, &query).await?.and_then(|v| newest_extended(&v)))
}

fn newest_extended(v: &Value) -> Option<(&'static str, f64, f64, i64)> {
    let closes = &v["indicators"]["quote"][0]["close"];
    let (t, price) = rows(&v["timestamp"]).iter().enumerate().rev().find_map(|(i, t)| Some((int(t)? * 1000, price(&closes[i])?)))?;
    let base = num(&v["meta"]["regularMarketPrice"]).filter(|p| *p > 0.0)?;
    // The last word of the regular hours comes at their very end, where the
    // hours after begin.
    let (_, _, part) = periods(&v["meta"]).into_iter().find(|(s, e, _)| t >= *s && t <= *e)?;
    (part != "regular").then_some((part, price, base, t))
}

/// A price of a chart: single precision there, so that 341.7 comes as
/// 341.70001220703125.
fn price(v: &Value) -> Option<f64> {
    let p = num(v)?;
    let single = p as f32;
    // Cut to 16 digits on the way, so not the same to the last of them.
    Some(if (f64::from(single) - p).abs() <= p.abs() * 1e-14 { single.to_string().parse().unwrap_or(p) } else { p })
}

/// The bars of a chart, without what is no bar of it.
fn parse(v: &Value, iv: Interval) -> Result<Vec<Bar>> {
    let meta = &v["meta"];
    let times = rows(&v["timestamp"]);
    if times.is_empty() {
        return Ok(Vec::new());
    }
    let (name, ..) = source(iv)?;
    let got = text(&meta["dataGranularity"]);
    // It quietly answers with longer bars than asked for.
    if got != name && !(got == "60m" && name == "1h") {
        return Err(MarketError::Upstream(format!("Yahoo sent {got} bars for {name}")));
    }
    let q = &v["indicators"]["quote"][0];
    let sessions: Vec<(i64, i64)> = periods(meta).into_iter().map(|(s, e, _)| (s, e)).collect();
    let mut bars: Vec<Bar> = Vec::with_capacity(times.len());
    let mut untraded = HashSet::new();
    for (i, t) in times.iter().enumerate() {
        let at = |k: &str| price(&q[k][i]);
        let (Some(t), Some(o), Some(h), Some(l), Some(c)) = (int(t), at("open"), at("high"), at("low"), at("close")) else {
            continue;
        };
        let t = t * 1000;
        // Brazil's newest rows have the close alone, the rest 0.
        let known = |p: f64| if p == 0.0 { c } else { p };
        let b = Bar { t, o: known(o), h: known(h), l: known(l), c, v: num(&q["volume"][i]).unwrap_or(0.0) };
        // The closing price comes again as a bar after the close.
        if b.v == 0.0 && !sessions.is_empty() && !sessions.iter().any(|(s, e)| t >= *s && t < *e) {
            continue;
        }
        if b.v == 0.0 && b.o == c && b.h == c && b.l == c {
            untraded.insert(t);
        }
        bars.push(b);
    }
    let mut bars = tidy(bars);
    if iv.unit == Unit::Day {
        bars = without_strays(bars, &untraded);
    }
    fold_quote(&mut bars, iv, meta);
    Ok(bars)
}

/// While a market trades, the last row is its price now, at its own time: it
/// belongs to the bar it falls in, and its volume isn't that bar's.
fn fold_quote(bars: &mut Vec<Bar>, iv: Interval, meta: &Value) {
    if let [.., prev, last] = bars.as_mut_slice() {
        let opens = if iv.intraday() {
            let since = last.t - prev.t;
            // Half hours and less keep their beat over nights and breaks;
            // where a new hour begins isn't known before Yahoo has it.
            if since < iv.ms() || (iv.ms() <= 1_800_000 && since % 60_000 != 0) {
                prev.t + since / iv.ms() * iv.ms()
            } else {
                last.t
            }
        } else {
            let tz = text(&meta["exchangeTimezoneName"]).parse().unwrap_or(Tz::America__New_York);
            period_open(tz, iv, prev.t, last.t, meta["instrumentType"] == "FUTURE")
        };
        if opens <= prev.t {
            prev.h = prev.h.max(last.h);
            prev.l = prev.l.min(last.l);
            prev.c = last.c;
            bars.pop();
        } else {
            if last.t != opens && iv.intraday() {
                last.v = 0.0;
            }
            last.t = opens;
        }
    }
    // One alone that is no bar's opening.
    if iv.intraday() && bars.last().is_some_and(|b| b.t % 60_000 != 0) {
        bars.pop();
    }
}

/// When the day, week or month holding `t` opens, at the time of day `prev`
/// did. A future trades for the next day from 18:00 in New York.
fn period_open(tz: Tz, iv: Interval, prev: i64, t: i64, future: bool) -> i64 {
    let mut d = local_date(tz, t);
    if future && t >= at_minute(Tz::America__New_York, local_date(Tz::America__New_York, t), 18 * 60) {
        d += chrono::Duration::days(1);
    }
    let d = match iv.unit {
        Unit::Week => d - chrono::Duration::days(d.weekday().num_days_from_monday() as i64),
        Unit::Month => d.with_day(1).unwrap_or(d),
        _ => d,
    };
    let clock = (prev - midnight(tz, local_date(tz, prev))) / 60_000;
    at_minute(tz, d, clock)
}

/// Days nobody traded, priced more than 5% off the trades around them: Yahoo
/// has some funds in another currency then. The newest stays, being the price
/// now, which can be far from the day before.
fn without_strays(days: Vec<Bar>, untraded: &HashSet<i64>) -> Vec<Bar> {
    let far = |price: f64, trade: f64| (price / trade - 1.0).abs() > 0.05;
    let mut next = vec![None; days.len()];
    for i in (0..days.len().saturating_sub(1)).rev() {
        next[i] = if days[i + 1].v > 0.0 { Some(days[i + 1].o) } else { next[i + 1] };
    }
    let mut prev: Option<f64> = None;
    let mut out = Vec::with_capacity(days.len());
    for (b, next) in days.into_iter().zip(next) {
        if b.v > 0.0 {
            prev = Some(b.c);
        } else if untraded.contains(&b.t) && next.is_some_and(|n| far(b.c, n)) && prev.is_none_or(|p| far(b.c, p)) {
            continue;
        }
        out.push(b);
    }
    out
}

/// What the chart says of a market itself: its name, currency, hours, day.
async fn meta(m: &Market, id: &MarketId, spec: &YahooSpec) -> Result<Value> {
    let v = chart(m, id, &spec.ticker, &[("interval", "1d".into()), ("range", "1d".into())]).await?;
    let meta = v.map(|mut v| v["meta"].take()).filter(|m| num(&m["regularMarketPrice"]).is_some_and(|p| p > 0.0));
    // It has an empty page for some tickers that are no longer traded.
    meta.ok_or_else(|| missing(id))
}

fn meta_key(id: &MarketId) -> String {
    format!("yahoo|{id}")
}

/// The same, remembered: for what changes little.
async fn kept_meta(m: &Market, id: &MarketId, spec: &YahooSpec) -> Result<Arc<Value>> {
    m.values.get(&meta_key(id), Duration::from_secs(300), || async { Ok(Arc::new(meta(m, id, spec).await?)) }).await
}

fn meta_quote(id: &MarketId, spec: &YahooSpec, v: &Value) -> Option<Quote> {
    let coin = v["currency"].as_str().unwrap_or(&spec.currency);
    let mut q = Quote::new(id, num(&v["regularMarketPrice"])?, num(&v["chartPreviousClose"]), coin, int(&v["regularMarketTime"])? * 1000);
    q.high = num(&v["regularMarketDayHigh"]);
    q.low = num(&v["regularMarketDayLow"]);
    q.volume = num(&v["regularMarketVolume"]).filter(|v| *v > 0.0);
    q.delay_secs = spec.delay_secs;
    Some(q)
}

/// A currency's price from its hours: elsewhere Yahoo rounds it to four
/// decimals, and compares it with another day's close.
async fn pair_quote(m: &Market, id: &MarketId, spec: &YahooSpec) -> Result<Quote> {
    let hour = Interval::parse("1h").expect("an hour");
    let v = chart(m, id, &spec.ticker, &[("interval", "1h".into()), ("range", "5d".into())]).await?;
    let v = v.ok_or_else(|| missing(id))?;
    let bars = parse(&v, hour)?;
    let last = bars.last().ok_or_else(|| missing(id))?;
    let today = forex_day(last.t);
    let (before, day): (Vec<&Bar>, Vec<&Bar>) = bars.iter().partition(|b| forex_day(b.t) < today);
    let ts = int(&v["meta"]["regularMarketTime"]).map_or(last.t, |t| t * 1000);
    let mut q = Quote::new(id, last.c, before.last().map(|b| b.c), &spec.currency, ts);
    q.high = day.iter().map(|b| b.h).reduce(f64::max);
    q.low = day.iter().map(|b| b.l).reduce(f64::min);
    Ok(q)
}

pub async fn quotes(m: &Market, ids: &[MarketId]) -> HashMap<MarketId, Result<Quote>> {
    let mut out = HashMap::new();
    let mut specs = Vec::new();
    for id in ids {
        match m.spec(id).await {
            Ok(s) => specs.push((id, s)),
            Err(e) => {
                out.insert(id.clone(), Err(e));
            }
        }
    }
    let (pairs, rest): (Vec<_>, Vec<_>) = specs.into_iter().partition(|(_, s)| s.forex());
    // One request each: the more there are, the longer each is kept.
    let ttl = Duration::from_secs(4 * (pairs.len() as u64 / 3 + 1));
    let asked = pairs.iter().map(async |(id, spec)| {
        let q = m
            .values
            .get(&format!("pair|{id}"), ttl, || async { Ok(Arc::new(json!(pair_quote(m, id, spec).await?))) })
            .await;
        ((*id).clone(), q.and_then(|v| quote_of(&v, id, spec)))
    });
    let (pairs, rest) = tokio::join!(join_all(asked), stock_quotes(m, &rest));
    out.extend(pairs);
    out.extend(rest);
    out
}

/// A quote read back from the shared memory for values.
fn quote_of(v: &Value, id: &MarketId, spec: &YahooSpec) -> Result<Quote> {
    let mut q = Quote::new(id, num(&v["price"]).ok_or_else(|| missing(id))?, num(&v["prev_close"]), &spec.currency, int(&v["ts"]).unwrap_or(0));
    (q.high, q.low) = (num(&v["high"]), num(&v["low"]));
    Ok(q)
}

async fn stock_quotes(m: &Market, all: &[(&MarketId, YahooSpec)]) -> Vec<(MarketId, Result<Quote>)> {
    let own = async |id: &MarketId, spec: &YahooSpec| -> Result<Quote> {
        meta_quote(id, spec, &meta(m, id, spec).await?).ok_or_else(|| missing(id))
    };
    if all.len() <= ONE_BY_ONE {
        return join_all(all.iter().map(async |(id, spec)| ((*id).clone(), own(id, spec).await))).await;
    }
    let answers = join_all(all.chunks(SPARK).map(async |chunk| {
        let symbols: Vec<&str> = chunk.iter().map(|(_, s)| s.ticker.as_str()).collect();
        let query = [("symbols", symbols.join(",")), ("range", "1d".into()), ("interval", "1d".into())];
        let r = m.ask(HOST, "/v8/finance/spark", &query).await?;
        // 404 is that it knows none of them.
        if r.ok() || r.status == 404 {
            Ok(r.body)
        } else {
            Err(MarketError::Upstream(format!("Yahoo: HTTP {}", r.status)))
        }
    }))
    .await;
    let mut budget = RANGES;
    let mut out = Vec::new();
    for (chunk, answer) in all.chunks(SPARK).zip(answers) {
        let answer = match answer {
            Ok(a) => a,
            Err(e) => {
                out.extend(chunk.iter().map(|(id, _)| ((*id).clone(), Err(e.clone()))));
                continue;
            }
        };
        for (id, spec) in chunk {
            let mut known = m.values.peek(&meta_key(id));
            if known.is_none() && budget > 0 {
                budget -= 1;
                known = kept_meta(m, id, spec).await.ok();
            }
            let q = match spark_quote(id, spec, &answer[&spec.ticker], known.as_deref()) {
                Some(q) => Ok(q),
                // Not in the answer: it traded nothing today, or isn't there.
                None => match known.as_deref().and_then(|v| meta_quote(id, spec, v)) {
                    Some(q) => Ok(q),
                    None => kept_meta(m, id, spec).await.and_then(|v| meta_quote(id, spec, &v).ok_or_else(|| missing(id))),
                },
            };
            out.push(((*id).clone(), q));
        }
    }
    out
}

/// The price of a spark, with the day's range and volume from what was last
/// known of the market: spark has neither.
fn spark_quote(id: &MarketId, spec: &YahooSpec, v: &Value, known: Option<&Value>) -> Option<Quote> {
    let price = rows(&v["close"]).iter().rev().find_map(price).filter(|p| *p > 0.0)?;
    let ts = rows(&v["timestamp"]).iter().rev().find_map(int)? * 1000;
    let mut q = Quote::new(id, price, num(&v["chartPreviousClose"]), &spec.currency, ts);
    q.delay_secs = spec.delay_secs;
    if let Some(k) = known.and_then(|k| meta_quote(id, spec, k)) {
        q.currency = k.currency;
        // Of the day before, if it was asked before today's open.
        if local_date(spec.tz, k.ts) == local_date(spec.tz, ts) {
            q.high = k.high.map(|h| h.max(price));
            q.low = k.low.map(|l| l.min(price));
            q.volume = k.volume;
        }
    }
    Some(q)
}

pub async fn name(m: &Market, id: &MarketId) -> Option<String> {
    let v = kept_meta(m, id, &m.spec(id).await.ok()?).await.ok()?;
    ["longName", "shortName"].iter().map(|k| text(&v[*k]).trim()).find(|n| !n.is_empty()).map(str::to_string)
}

pub async fn kind(m: &Market, id: &MarketId) -> Option<Kind> {
    let spec = m.spec(id).await.ok()?;
    if spec.kind != Kind::Stock {
        return Some(spec.kind);
    }
    kind_of(text(&kept_meta(m, id, &spec).await.ok()?["instrumentType"]))
}

fn kind_of(instrument: &str) -> Option<Kind> {
    Some(match instrument {
        "EQUITY" => Kind::Stock,
        "ETF" => Kind::Etf,
        "MUTUALFUND" => Kind::Fund,
        "INDEX" => Kind::Index,
        "CURRENCY" => Kind::Forex,
        "FUTURE" => Kind::Future,
        "CRYPTOCURRENCY" => Kind::Crypto,
        _ => return None,
    })
}

/// The hours, clock and currency of a market no table here has.
pub async fn learn(m: &Market, id: &MarketId, spec: YahooSpec) -> Result<YahooSpec> {
    let v = kept_meta(m, id, &spec).await?;
    Ok(learned(spec, &v))
}

fn learned(mut spec: YahooSpec, v: &Value) -> YahooSpec {
    spec.kind = kind_of(text(&v["instrumentType"])).unwrap_or(spec.kind);
    spec.currency = text(&v["currency"]).to_string();
    spec.name = ["longName", "shortName"].iter().map(|k| text(&v[*k]).trim()).find(|n| !n.is_empty()).map(str::to_string);
    if spec.kind == Kind::Future {
        (spec.tz, spec.opens, spec.closes, spec.eve) = (Tz::America__New_York, 18 * 60, 17 * 60, true);
        return spec;
    }
    spec.tz = text(&v["exchangeTimezoneName"]).parse().unwrap_or(spec.tz);
    let hours = &v["currentTradingPeriod"]["regular"];
    if let (Some(s), Some(e)) = (int(&hours["start"]), int(&hours["end"])) {
        let day = midnight(spec.tz, local_date(spec.tz, s * 1000));
        let minute = |t: i64| ((t * 1000 - day) + 59_999) / 60_000;
        if e > s && minute(e) <= 1440 {
            (spec.opens, spec.closes) = (minute(s), minute(e));
        }
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iv(k: &str) -> Interval {
        Interval::parse(k).unwrap()
    }

    fn utc(s: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    /// A chart of rows `[t, o, h, l, c, v]`.
    fn chart_of(size: &str, meta: Value, rows: &[[f64; 6]]) -> Value {
        let col = |i: usize| rows.iter().map(|r| if r[i].is_nan() { Value::Null } else { json!(r[i]) }).collect::<Vec<_>>();
        let mut meta = meta;
        meta["dataGranularity"] = json!(size);
        json!({ "meta": meta, "timestamp": rows.iter().map(|r| r[0] as i64).collect::<Vec<_>>(),
                "indicators": { "quote": [{ "open": col(1), "high": col(2), "low": col(3), "close": col(4), "volume": col(5) }] } })
    }

    #[test]
    fn leaves_out_what_is_no_bar() {
        let s = 1_798_423_200.0;
        let meta = json!({"exchangeTimezoneName":"Asia/Jakarta","instrumentType":"EQUITY",
            "tradingPeriods":[[{"start":s as i64,"end":s as i64 + 300}]]});
        let v = chart_of("1m", meta, &[
            [s, 10.0, 12.0, 9.0, 11.0, 5.0],
            [s + 60.0, f64::NAN, f64::NAN, f64::NAN, f64::NAN, f64::NAN], // nobody traded
            [s + 120.0, 0.0, 0.0, 0.0, 11.5, 2.0],                        // the close alone
            [s + 180.0, 11.0, 11.0, 11.0, 11.0, 1.0],
            [s + 203.0, 13.0, 13.0, 13.0, 13.0, 0.0], // the price now
            [s + 300.0, 11.0, 11.0, 11.0, 11.0, 0.0], // the closing price again
        ]);
        let got = parse(&v, iv("1m")).unwrap();
        let t = s as i64 * 1000;
        assert_eq!(got, [
            Bar { t, o: 10.0, h: 12.0, l: 9.0, c: 11.0, v: 5.0 },
            Bar { t: t + 120_000, o: 11.5, h: 11.5, l: 11.5, c: 11.5, v: 2.0 },
            Bar { t: t + 180_000, o: 11.0, h: 13.0, l: 11.0, c: 13.0, v: 1.0 },
        ]);
        assert!(parse(&v, iv("1h")).is_err(), "bars of another size");
        assert!(parse(&json!({"meta":{}}), iv("1h")).unwrap().is_empty());
    }

    #[test]
    fn reads_the_hours_before_and_after() {
        // As answered on 28 December 2026 at 4:19 in New York.
        let day = 1_798_448_400i64;
        let part = |s: i64, e: i64| json!([[{"timezone":"EST","start":day + s,"end":day + e,"gmtoffset":-18000}]]);
        let meta = json!({"exchangeTimezoneName":"America/New_York","instrumentType":"EQUITY","regularMarketPrice":345.67,
            "tradingPeriods":{"pre":part(0, 19_800),"regular":part(19_800, 43_200),"post":part(43_200, 57_600)}});
        let row = |t: i64, p: f64, v: f64| [(day + t) as f64, p, p, p, p, v];
        let v = chart_of("1m", meta.clone(), &[row(0, 347.22, 0.0), row(1080, 347.4, 0.0), row(1161, 347.4847, 0.0)]);
        // Yahoo counts no volume there: they are bars all the same.
        let bars = parse(&v, iv("1m")).unwrap();
        assert_eq!(bars.iter().map(|b| (b.t / 1000 - day, b.c)).collect::<Vec<_>>(), [(0, 347.22), (1080, 347.4), (1140, 347.4847)]);
        assert_eq!(newest_extended(&v), Some(("pre", 347.4847, 345.67, (day + 1161) * 1000)));
        // While the regular hours run, and once those after them began.
        let v = chart_of("1m", meta.clone(), &[row(0, 347.22, 0.0), row(20_000, 346.0, 9.0)]);
        assert_eq!(newest_extended(&v), None);
        let v = chart_of("1m", meta, &[row(20_000, 346.0, 9.0), row(45_000, 344.0, 0.0), [(day + 45_060) as f64, f64::NAN, f64::NAN, f64::NAN, f64::NAN, 0.0]]);
        assert_eq!(newest_extended(&v).unwrap().0, "post");
        assert_eq!(newest_extended(&json!({"meta":{}})), None);
    }

    #[test]
    fn reads_single_precision_as_written() {
        for (sent, want) in [(341.70001220703125, 341.7), (341.2699890136719, 341.27), (1.0676915645599363, 1.0676916), (5975.0, 5975.0), (0.1, 0.1), (28338.25, 28338.25), (1.1651, 1.1651)] {
            assert_eq!(price(&json!(sent)), Some(want));
        }
    }

    #[test]
    fn the_price_now_joins_its_week() {
        let monday = utc("2026-12-21T05:00:00Z") / 1000; // midnight in New York
        let v = chart_of("1wk", json!({"exchangeTimezoneName":"America/New_York","instrumentType":"EQUITY"}), &[
            [monday as f64, 1.0, 5.0, 1.0, 4.0, 100.0],
            [(monday + 3 * 86_400 + 37_000) as f64, 4.0, 9.0, 4.0, 8.0, 7.0],
        ]);
        let got = parse(&v, iv("1w")).unwrap();
        assert_eq!(got, [Bar { t: monday * 1000, o: 1.0, h: 9.0, l: 1.0, c: 8.0, v: 100.0 }]);
    }

    #[test]
    fn a_sunday_evening_is_the_futures_next_day() {
        let friday = utc("2026-12-18T05:00:00Z");
        let sunday = utc("2026-12-20T23:30:00Z"); // 18:30 in New York
        assert_eq!(period_open(Tz::America__New_York, iv("1d"), friday, sunday, true), utc("2026-12-21T05:00:00Z"));
        assert_eq!(period_open(Tz::America__New_York, iv("1M"), utc("2026-11-01T04:00:00Z"), sunday, false), utc("2026-12-01T05:00:00Z"));
    }

    #[test]
    fn drops_untraded_days_at_another_price() {
        let day = |i: i64, p: f64, v: f64| Bar { t: i, o: p, h: p, l: p, c: p, v };
        let days = vec![day(1, 10.0, 5.0), day(2, 12.0, 0.0), day(3, 10.1, 0.0), day(4, 10.0, 5.0), day(5, 13.0, 0.0)];
        let kept: Vec<i64> = without_strays(days, &HashSet::from([2, 3, 5])).iter().map(|b| b.t).collect();
        assert_eq!(kept, [1, 3, 4, 5]);
    }

    #[test]
    fn a_currencys_monday_begins_on_sunday() {
        assert_eq!(forex_day(utc("2026-12-20T22:00:00Z")), utc("2026-12-21T00:00:00Z"));
        assert_eq!(forex_day(utc("2026-12-22T23:59:00Z")), utc("2026-12-22T00:00:00Z"));
        // London's midnight in summer is 23:00 the day before.
        assert_eq!(forex_day(utc("2026-07-01T23:30:00Z")), utc("2026-07-01T23:00:00Z"));
    }

    #[test]
    fn windows_begin_with_a_period() {
        let ny = Tz::America__New_York;
        let t = utc("2026-12-23T15:00:00Z"); // a Wednesday
        assert_eq!(aligned(ny, iv("1w"), t), utc("2026-12-21T05:00:00Z"));
        assert_eq!(aligned(ny, iv("1M"), t), utc("2026-12-01T05:00:00Z"));
        assert_eq!(aligned(ny, iv("5m"), t), utc("2026-12-23T05:00:00Z"));
        let spec = MarketId::parse("US:AAPL").unwrap().yahoo().unwrap();
        // 78 five-minute bars are a day of New York's.
        assert_eq!(span(&spec, iv("5m"), 78) / DAY, 2 * 7 / 5 + 4);
    }

    #[test]
    fn reads_quotes_of_both_endpoints() {
        let id = MarketId::parse("IDX:BBCA").unwrap();
        let spec = id.yahoo().unwrap();
        let meta = json!({"currency":"IDR","regularMarketPrice":5950.0,"regularMarketTime":1798447798,"regularMarketDayHigh":6025.0,
            "regularMarketDayLow":5950.0,"regularMarketVolume":70375100,"chartPreviousClose":5975.0});
        let q = meta_quote(&id, &spec, &meta).unwrap();
        assert_eq!((q.change, q.volume, q.delay_secs, q.ts), (Some(-25.0), Some(70375100.0), 600, 1798447798000));
        let spark = json!({"timestamp":[1798447798],"chartPreviousClose":5975.0,"close":[6050.0]});
        let q = spark_quote(&id, &spec, &spark, Some(&meta)).unwrap();
        assert_eq!((q.price, q.high, q.low), (6050.0, Some(6050.0), Some(5950.0)));
        assert_eq!(spark_quote(&id, &spec, &spark, None).unwrap().high, None);
        // What was known is of another day.
        let later = json!({"timestamp":[1798547798],"chartPreviousClose":5975.0,"close":[6050.0]});
        assert_eq!(spark_quote(&id, &spec, &later, Some(&meta)).unwrap().volume, None);
        assert!(spark_quote(&id, &spec, &Value::Null, None).is_none());
    }

    #[test]
    fn learns_the_hours_of_a_market_it_lacks() {
        let spec = MarketId::parse("YAHOO:ABC.XX").unwrap().yahoo().unwrap();
        assert!(spec.unknown);
        let v = json!({"currency":"EUR","instrumentType":"ETF","exchangeTimezoneName":"Europe/Vilnius","longName":" Fund ",
            "currentTradingPeriod":{"regular":{"start":utc("2026-12-28T08:00:00Z")/1000,"end":utc("2026-12-28T14:00:00Z")/1000}}});
        let got = learned(spec, &v);
        assert_eq!((got.kind, got.opens, got.closes, got.name.as_deref()), (Kind::Etf, 600, 960, Some("Fund")));
        assert_eq!(got.tz, Tz::Europe__Vilnius);
    }
}
