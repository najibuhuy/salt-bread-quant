//! What was bought and sold at each price inside each bar, counted from the
//! exchange's trades. A busy market has more of them than one request can
//! load, so a tape is kept for each and reaches further back with every
//! request, `partial` until it is all there.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use super::id::{Crypto, MarketId};
use super::interval::{Clock, Grouping, Interval, Unit};
use super::{binance, bitget, gate, mock, okx, tidy_sum, Market, MarketError, Result, Trade};
use crate::model::now_ms;

const MINUTE: i64 = 60_000;
/// The most one request loads, in pages and in time.
const PAGES: usize = 80;
const PATIENCE: Duration = Duration::from_secs(8);
const MOST_BARS: usize = 200;
const REACH: i64 = 7 * 86_400_000;
const MOST_TAPES: usize = 40;
const IDLE: Duration = Duration::from_secs(600);

pub type Tapes = DashMap<String, Arc<Mutex<Tape>>>;

/// Rows of a price step in short buckets, which any bar size is built from.
pub struct Tape {
    step: f64,
    bucket: i64,
    /// Bucket's start → row → bought, sold.
    rows: BTreeMap<i64, HashMap<i64, [f64; 2]>>,
    /// Time and number of the oldest and newest trade counted; every trade
    /// between them is.
    first: Option<(i64, i64)>,
    last: Option<(i64, i64)>,
    /// The market has no older trades.
    ended: bool,
    used: Instant,
}

impl Tape {
    fn new(step: f64, bucket: i64) -> Self {
        Self { step, bucket, rows: BTreeMap::new(), first: None, last: None, ended: false, used: Instant::now() }
    }

    fn row(&self, price: f64) -> i64 {
        (price / self.step + 1e-6).floor() as i64
    }

    fn count(&mut self, trades: &[Trade]) {
        for t in trades {
            let row = self.row(t.price);
            let cell = self.rows.entry(t.t.div_euclid(self.bucket) * self.bucket).or_default().entry(row).or_default();
            cell[usize::from(!t.buy)] += t.qty;
            let at = (t.t, t.key);
            if self.first.is_none_or(|f| at.1 < f.1) {
                self.first = Some(at);
            }
            if self.last.is_none_or(|l| at.1 > l.1) {
                self.last = Some(at);
            }
        }
    }

    /// Counts the newest trades, those counted before left out. Ones that
    /// don't reach back to the last counted leave a hole: the tape starts over.
    fn append(&mut self, mut trades: Vec<Trade>) {
        if let (Some((_, last)), Some(first)) = (self.last, trades.first()) {
            if first.key > last + 1 {
                *self = Self::new(self.step, self.bucket);
            } else {
                trades.retain(|t| t.key > last);
            }
        }
        self.count(&trades);
    }

    fn prepend(&mut self, mut trades: Vec<Trade>) {
        if let Some((_, first)) = self.first {
            trades.retain(|t| t.key < first);
        }
        if trades.is_empty() {
            self.ended = true;
        }
        self.count(&trades);
    }

    fn reaches(&self, start: i64) -> bool {
        self.ended || self.first.is_some_and(|(t, _)| t < start)
    }

    /// The bars from `start` on, oldest first, each one's rows by price.
    fn bars(&self, g: &Grouping, start: i64) -> Vec<Value> {
        let mut bars: BTreeMap<i64, BTreeMap<i64, [f64; 2]>> = BTreeMap::new();
        for (t, rows) in self.rows.range(start.div_euclid(self.bucket) * self.bucket..) {
            let bar = bars.entry(g.key(*t)).or_default();
            for (row, [buy, sell]) in rows {
                let cell = bar.entry(*row).or_default();
                cell[0] += buy;
                cell[1] += sell;
            }
        }
        bars.into_iter()
            .map(|(t, rows)| {
                let (buy, sell) = rows.values().fold((0.0, 0.0), |a, c| (a.0 + c[0], a.1 + c[1]));
                let levels: Vec<[f64; 3]> = rows
                    .iter()
                    .map(|(r, [b, s])| [tidy_sum(*r as f64 * self.step), tidy_sum(*b), tidy_sum(*s)])
                    .collect();
                json!({ "t": t, "buy": tidy_sum(buy), "sell": tidy_sum(sell), "delta": tidy_sum(buy - sell), "levels": levels })
            })
            .collect()
    }
}

/// The height of a row at `price`: the market's step grown by 1, 2, 5, 10…
/// to at least a hundredth of a percent.
fn row_step(tick: f64, price: f64) -> f64 {
    let least = price * 1e-4;
    if least <= 0.0 {
        return tick.max(1.0);
    }
    let tick = if tick > 0.0 { tick } else { 10f64.powf(least.log10().floor()) };
    let mut e = 1.0;
    loop {
        for m in [1.0, 2.0, 5.0] {
            let s = tick * m * e;
            if s >= least * (1.0 - 1e-9) {
                return tidy_step(s);
            }
        }
        e *= 10.0;
    }
}

/// `0.00005000000000000001` as `0.00005`.
fn tidy_step(s: f64) -> f64 {
    format!("{s:.9e}").parse().unwrap_or(s)
}

/// A row height asked for: whole steps of the market, and not so fine that
/// one bar would have thousands of rows.
fn asked_step(asked: f64, tick: f64, price: f64) -> f64 {
    let least = asked.max(price * 1e-5);
    if tick <= 0.0 {
        return tidy_step(least);
    }
    tidy_step((least / tick - 1e-6).ceil().max(1.0) * tick)
}

/// Trades older than the one at `before` (its time and number), or the newest:
/// oldest first, and how many pages that took. None where an exchange has no
/// older ones.
async fn older(m: &Market, ex: Crypto, id: &MarketId, before: Option<(i64, i64)>, pages: usize) -> Result<Option<(Vec<Trade>, usize)>> {
    let mut got = match (ex, before) {
        (Crypto::Binance, _) => return binance::older_trades(m, id, before.map(|b| b.1), pages).await.map(Some),
        (_, None) => m.trades(id).await?,
        (Crypto::Okx, b) => okx::trades(m, id, b.map(|b| b.1)).await?,
        (Crypto::Gate, b) => gate::trades(m, id, b).await?,
        (Crypto::Bitget, b) => bitget::trades(m, id, b.map(|b| b.1)).await?,
        (Crypto::Bybit | Crypto::Mexc, _) => return Ok(None),
    };
    got.sort_by_key(|t| t.key);
    Ok(Some((got, 1)))
}

/// Brings a tape up to now, then back to `start` as far as one request goes.
async fn update(m: &Market, ex: Crypto, id: &MarketId, tape: &mut Tape, start: i64) -> Result<()> {
    let began = Instant::now();
    let mut left = PAGES;
    let (mut fresh, _) = older(m, ex, id, None, 1).await?.unwrap_or_default();
    if let Some((_, last)) = tape.last {
        while left > 0 && began.elapsed() < PATIENCE && fresh.first().is_some_and(|f| f.key > last + 1) {
            match older(m, ex, id, fresh.first().map(|f| (f.t, f.key)), left.min(8)).await {
                Ok(Some((page, used))) if !page.is_empty() => {
                    left = left.saturating_sub(used);
                    fresh.splice(0..0, page);
                }
                _ => break,
            }
        }
    }
    tape.append(fresh);
    while left > 0 && began.elapsed() < PATIENCE && !tape.reaches(start) {
        let Some(first) = tape.first else { break };
        match older(m, ex, id, Some(first), left.min(8)).await {
            Ok(Some((page, used))) => {
                left = left.saturating_sub(used);
                tape.prepend(page);
            }
            Ok(None) => break,
            // What is counted stays; the answer says it is partial.
            Err(e) => {
                tracing::debug!("market: {id}: older trades: {e}");
                break;
            }
        }
    }
    Ok(())
}

impl Market {
    pub async fn footprint(&self, id: &MarketId, iv: Interval, bars: usize, tick: Option<f64>) -> Result<Value> {
        let ex = id
            .crypto()
            .ok_or_else(|| MarketError::Unsupported(format!("there are no single trades for {id}, so no footprint")))?;
        if matches!(iv.unit, Unit::Week | Unit::Month) || iv.ms() > REACH {
            return Err(MarketError::Unsupported("footprints are served for bars of up to 7 days".into()));
        }
        if tick.is_some_and(|t| !t.is_finite() || t <= 0.0) {
            return Err(MarketError::Bad("tick must be a positive number".into()));
        }
        let listing = self.listing(id).await?;
        let now = now_ms();
        let g = Grouping { iv, clock: Clock::Utc, by_session: false };
        let mut start = g.key(now);
        for _ in 1..bars.clamp(1, MOST_BARS) {
            let before = g.key(start - 1);
            if before < now - REACH {
                break;
            }
            start = before;
        }

        let price = self.quote(id).await?.price;
        let step = match tick {
            Some(t) => asked_step(t, listing.tick, price),
            None => row_step(listing.tick, price),
        };
        let bucket = if iv.ms() % MINUTE == 0 { MINUTE } else { 1000 };
        let answer = |tape: &Tape| {
            json!({
                "id": id.to_string(), "interval": iv.to_string(), "tick": step,
                "bars": tape.bars(&g, start), "partial": !tape.reaches(start),
            })
        };
        if self.mock {
            let mut tape = Tape::new(step, bucket);
            tape.count(&mock::tape(id, iv, start, now));
            tape.ended = true;
            return Ok(answer(&tape));
        }

        let key = format!("{id}|{step}|{bucket}");
        self.tidy_tapes(&key);
        let slot = self.tapes.entry(key).or_insert_with(|| Arc::new(Mutex::new(Tape::new(step, bucket)))).clone();
        let mut tape = slot.lock().await;
        if tape.rows.len() > 20_000 {
            *tape = Tape::new(step, bucket);
        }
        let updated = update(self, ex, id, &mut tape, start).await;
        tape.used = Instant::now();
        match updated {
            Err(e) if tape.rows.is_empty() => Err(e),
            _ => Ok(answer(&tape)),
        }
    }

    /// Forgets tapes nobody asked about for a while.
    fn tidy_tapes(&self, keep: &str) {
        self.tapes.retain(|k, t| k == keep || t.try_lock().map_or(true, |t| t.used.elapsed() < IDLE));
        while self.tapes.len() >= MOST_TAPES {
            let oldest = self
                .tapes
                .iter()
                .filter(|t| t.key() != keep)
                .filter_map(|t| t.try_lock().ok().map(|tape| (tape.used, t.key().clone())))
                .min();
            let Some((_, key)) = oldest else { break };
            self.tapes.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(key: i64, t: i64, price: f64, qty: f64, buy: bool) -> Trade {
        Trade { t, price, qty, buy, key }
    }

    fn minutes(n: i64) -> Grouping {
        Grouping { iv: Interval { n, unit: Unit::Minute }, clock: Clock::Utc, by_session: false }
    }

    #[test]
    fn rows_are_a_hundredth_of_a_percent() {
        for (tick, price, want) in [
            (0.01, 90000.0, 10.0),
            (0.01, 3000.0, 0.5),
            (0.00001, 0.4, 0.00005),
            (0.0, 90000.0, 10.0),
            (0.1, 48000.0, 5.0),
            (0.5, 0.0, 1.0),
        ] {
            assert_eq!(row_step(tick, price), want, "{tick} {price}");
        }
        assert_eq!(asked_step(25.0, 0.1, 48000.0), 25.0);
        assert_eq!(asked_step(0.25, 0.1, 100.0), 0.3, "whole steps of the market");
        assert_eq!(asked_step(0.01, 0.01, 48000.0), 0.48, "not too fine");
    }

    #[test]
    fn counts_each_side_at_each_price() {
        let mut tape = Tape::new(10.0, MINUTE);
        tape.append(vec![
            trade(1, 5_000, 104.0, 1.0, true),
            trade(2, 6_000, 109.9, 2.0, false),
            trade(3, 59_999, 110.0, 3.0, true),
            trade(4, 60_000, 95.0, 4.0, false),
        ]);
        let bars = tape.bars(&minutes(1), 0);
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0], json!({"t": 0, "buy": 4.0, "sell": 2.0, "delta": 2.0,
            "levels": [[100.0, 1.0, 2.0], [110.0, 3.0, 0.0]]}));
        assert_eq!(bars[1], json!({"t": 60_000, "buy": 0.0, "sell": 4.0, "delta": -4.0, "levels": [[90.0, 0.0, 4.0]]}));
        // The same minutes make a longer bar.
        let two = tape.bars(&minutes(2), 0);
        assert_eq!(two.len(), 1);
        assert_eq!(two[0]["levels"], json!([[90.0, 0.0, 4.0], [100.0, 1.0, 2.0], [110.0, 3.0, 0.0]]));
        assert_eq!(tape.bars(&minutes(1), 60_000).len(), 1);
    }

    #[test]
    fn decimals_fall_in_their_row() {
        let tape = Tape::new(0.1, MINUTE);
        assert_eq!(tape.row(90000.1), 900_001);
        assert_eq!(tape.row(0.3), 3);
    }

    #[test]
    fn pages_join_and_no_trade_counts_twice() {
        let all: Vec<Trade> = (1..=30).map(|k| trade(k, k * 1000, 100.0, 1.0, k % 2 == 0)).collect();
        let mut tape = Tape::new(1.0, MINUTE);
        tape.append(all[15..20].to_vec());
        tape.prepend(all[8..17].to_vec()); // overlaps
        tape.append(all[17..30].to_vec()); // overlaps
        assert!(!tape.reaches(5_000));
        tape.prepend(all[0..8].to_vec());
        assert!(tape.reaches(5_000));
        let bar = &tape.bars(&minutes(1), 0)[0];
        assert_eq!((bar["buy"].as_f64(), bar["sell"].as_f64()), (Some(15.0), Some(15.0)));
        // Nothing older: the tape is whole however early the start.
        tape.prepend(vec![]);
        assert!(tape.reaches(0));
    }

    #[test]
    fn a_hole_starts_the_tape_over() {
        let mut tape = Tape::new(1.0, MINUTE);
        tape.append(vec![trade(1, 1000, 100.0, 1.0, true)]);
        tape.append(vec![trade(50, 9000, 100.0, 2.0, true)]);
        assert_eq!(tape.first, Some((9000, 50)));
        assert_eq!(tape.bars(&minutes(1), 0)[0]["buy"], 2.0);
    }
}
