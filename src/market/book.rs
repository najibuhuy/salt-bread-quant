//! An order book kept whole from a snapshot and the changes after it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::Notify;

use super::{num, rows, tidy_sum, Depth, Level};

/// Levels a side whose sizes are compared for the imbalance.
const NEAREST: usize = 20;
/// How far from the middle a whole book is told, and in how many rows.
const REACH: f64 = 0.03;
const MOST_ROWS: f64 = 600.0;

/// How a change shows that none before it went missing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Follows {
    /// It is the whole book.
    Snapshot,
    /// Binance spot: numbered from `first` on, without a gap.
    Spot { first: i64 },
    /// Binance perpetuals: each names the one before.
    Perp { first: i64, prev: i64 },
    /// OKX: the same, from the snapshot on.
    Prev(i64),
    /// The exchange sends them in order and says no more.
    Any,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub follows: Follows,
    pub last: i64,
    pub ts: i64,
    /// Quantities now; 0 for a level that is gone.
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}

/// A change went missing: the book needs a snapshot again.
#[derive(Debug, PartialEq)]
pub struct Gap;

/// Quantities by price. A positive price's bits sort as it does.
#[derive(Default)]
pub struct Book {
    bids: BTreeMap<u64, f64>,
    asks: BTreeMap<u64, f64>,
    id: i64,
    applied: bool,
}

/// Levels with those that are gone (`levels` in `mod.rs` leaves them out).
pub fn changes(v: &Value, size: f64) -> Vec<Level> {
    rows(v).iter().filter_map(|l| Some([num(&l[0]).filter(|p| *p > 0.0)?, tidy_sum(num(&l[1])? * size)])).collect()
}

fn set(side: &mut BTreeMap<u64, f64>, levels: &[Level]) {
    for [p, q] in levels {
        if *q > 0.0 {
            side.insert(p.to_bits(), *q);
        } else {
            side.remove(&p.to_bits());
        }
    }
}

impl Book {
    pub fn new(d: &Depth, id: i64) -> Self {
        let mut b = Self { id, ..Default::default() };
        set(&mut b.bids, &d.bids);
        set(&mut b.asks, &d.asks);
        b
    }

    pub fn apply(&mut self, c: &Change) -> Result<(), Gap> {
        let follows = match c.follows {
            Follows::Snapshot => {
                *self = Self::default();
                true
            }
            // From before the snapshot: it is in it.
            Follows::Spot { .. } if c.last <= self.id => return Ok(()),
            Follows::Perp { .. } if c.last < self.id => return Ok(()),
            Follows::Spot { first } if self.applied => first == self.id + 1,
            Follows::Spot { first } => first <= self.id + 1,
            Follows::Perp { prev, .. } if self.applied => prev == self.id,
            Follows::Perp { first, .. } => first <= self.id,
            Follows::Prev(prev) => prev == self.id,
            Follows::Any => true,
        };
        if !follows {
            return Err(Gap);
        }
        set(&mut self.bids, &c.bids);
        set(&mut self.asks, &c.asks);
        self.id = c.last;
        self.applied = true;
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.bids.is_empty() && self.asks.is_empty()
    }

    /// The `n` levels a side nearest the middle, best first.
    pub fn top(&self, n: usize, ts: i64) -> Depth {
        let level = |(p, q): (&u64, &f64)| [f64::from_bits(*p), *q];
        Depth {
            ts,
            bids: self.bids.iter().rev().take(n).map(level).collect(),
            asks: self.asks.iter().take(n).map(level).collect(),
        }
    }
}

impl Book {
    pub fn mid(&self) -> Option<f64> {
        let (bid, ask) = (self.bids.keys().next_back()?, self.asks.keys().next()?);
        Some((f64::from_bits(*bid) + f64::from_bits(*ask)) / 2.0)
    }

    /// Whether more is bid or asked near the price: −1 to 1.
    pub fn imbalance(&self) -> Option<f64> {
        let bids: f64 = self.bids.values().rev().take(NEAREST).sum();
        let asks: f64 = self.asks.values().take(NEAREST).sum();
        (bids + asks > 0.0).then(|| (bids - asks) / (bids + asks))
    }

    /// What rests near `mid`, summed into rows of `step`: row `k` is what is
    /// around `k * step`. Lowest first.
    pub fn rows(&self, mid: f64, step: f64) -> Vec<(i64, f64)> {
        let near = (mid * (1.0 - REACH)).to_bits()..=(mid * (1.0 + REACH)).to_bits();
        let mut out: BTreeMap<i64, f64> = BTreeMap::new();
        for (p, q) in self.bids.range(near.clone()).chain(self.asks.range(near)) {
            *out.entry((f64::from_bits(*p) / step).round() as i64).or_default() += q;
        }
        out.into_iter().map(|(k, q)| (k, tidy_sum(q))).collect()
    }
}

/// The height of a book's rows: a round number of ticks, for 600 rows at most
/// and as a rule 240 or more. The one in use stays until the price has moved so
/// far that it is off by more than twice, so that rows line up over time.
pub fn step_for(mid: f64, tick: f64, now: Option<f64>) -> f64 {
    let least = mid * REACH * 2.0 / MOST_ROWS;
    if let Some(s) = now.filter(|s| least / 2.0 <= *s && *s <= least * 6.0) {
        return s;
    }
    let from = least.log10().floor() as i32;
    let whole = |s: f64| tick <= 0.0 || ((s / tick) - (s / tick).round()).abs() < 1e-6 * (s / tick) && s / tick > 0.5;
    (from..from + 8)
        .flat_map(|e| [1, 2, 5].map(|m| format!("{m}e{e}").parse::<f64>().unwrap_or(0.0)))
        .find(|s| *s >= least * (1.0 - 1e-9) && whole(*s))
        .unwrap_or_else(|| (least / tick).ceil().max(1.0) * tick)
}

/// A market's book as its one feeder keeps it, for all who read it: levels
/// near the price often, the whole of it once a second.
#[derive(Default)]
pub struct Shared {
    readers: AtomicUsize,
    /// Rung when the whole book is wanted from now on.
    pub wake: Notify,
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    book: Option<Book>,
    ts: i64,
    /// The imbalance after each change of this second: their sum and count.
    leans: (f64, u32),
}

/// What became of a change.
#[derive(Debug, PartialEq)]
pub enum Applied {
    Yes,
    Gap,
    /// There is no book yet to put it on.
    Early,
}

/// A book as it was over a second.
#[derive(Debug, PartialEq)]
pub struct Second {
    pub mid: f64,
    pub step: f64,
    pub rows: Vec<(i64, f64)>,
    pub obi: f64,
}

/// Someone reads the whole book; dropping it ends that.
pub struct Reader(Arc<Shared>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.readers.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Kept {
    fn lean(&mut self) {
        if let Some(x) = self.book.as_ref().and_then(Book::imbalance) {
            self.leans.0 += x;
            self.leans.1 += 1;
        }
    }
}

impl Shared {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().expect("book lock")
    }

    pub fn read_whole(self: &Arc<Self>) -> Reader {
        self.readers.fetch_add(1, Ordering::Relaxed);
        self.wake.notify_one();
        Reader(self.clone())
    }

    /// Whether anyone wants more than the levels nearest the price.
    pub fn deep(&self) -> bool {
        self.readers.load(Ordering::Relaxed) > 0
    }

    pub fn set(&self, book: Book, ts: i64) {
        let mut k = self.kept();
        (k.book, k.ts) = (Some(book), ts);
        k.lean();
    }

    pub fn forget(&self) {
        *self.kept() = Kept::default();
    }

    pub fn apply(&self, c: &Change) -> Applied {
        let mut k = self.kept();
        if c.follows == Follows::Snapshot {
            k.book.get_or_insert_default();
        }
        let Some(b) = &mut k.book else { return Applied::Early };
        if b.apply(c).is_err() {
            *k = Kept::default();
            return Applied::Gap;
        }
        k.ts = c.ts;
        k.lean();
        Applied::Yes
    }

    pub fn top(&self, n: usize) -> Option<Depth> {
        let k = self.kept();
        k.book.as_ref().filter(|b| !b.is_empty()).map(|b| b.top(n, k.ts))
    }

    /// The second that just ended; none while there is no book.
    pub fn second(&self, tick: f64, step: Option<f64>) -> Option<Second> {
        let mut k = self.kept();
        let (sum, n) = std::mem::take(&mut k.leans);
        let b = k.book.as_ref()?;
        let mid = b.mid()?;
        let step = step_for(mid, tick, step);
        let obi = if n > 0 { sum / n as f64 } else { b.imbalance()? };
        Some(Second { mid, step, rows: b.rows(mid, step), obi })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(follows: Follows, last: i64, bids: &[Level]) -> Change {
        Change { follows, last, ts: 0, bids: bids.to_vec(), asks: vec![] }
    }

    fn book() -> Book {
        Book::new(&Depth { ts: 0, bids: vec![[9.0, 1.0], [10.0, 2.0]], asks: vec![[11.0, 1.0], [12.0, 5.0]] }, 100)
    }

    #[test]
    fn best_levels_come_first() {
        let d = book().top(1, 7);
        assert_eq!((d.ts, d.bids, d.asks), (7, vec![[10.0, 2.0]], vec![[11.0, 1.0]]));
    }

    #[test]
    fn spot_changes_follow_the_snapshot() {
        let mut b = book();
        b.apply(&change(Follows::Spot { first: 90 }, 100, &[[1.0, 1.0]])).unwrap(); // in the snapshot already
        assert_eq!(b.top(9, 0).bids.len(), 2);
        b.apply(&change(Follows::Spot { first: 95 }, 105, &[[10.0, 0.0], [9.5, 3.0]])).unwrap();
        assert_eq!(b.top(9, 0).bids, [[9.5, 3.0], [9.0, 1.0]]);
        b.apply(&change(Follows::Spot { first: 106 }, 107, &[])).unwrap();
        assert_eq!(b.apply(&change(Follows::Spot { first: 109 }, 110, &[])), Err(Gap));
    }

    #[test]
    fn perp_changes_name_the_one_before() {
        let mut b = book();
        assert_eq!(b.apply(&change(Follows::Perp { first: 103, prev: 102 }, 110, &[])), Err(Gap));
        b.apply(&change(Follows::Perp { first: 98, prev: 97 }, 110, &[])).unwrap();
        b.apply(&change(Follows::Perp { first: 115, prev: 110 }, 120, &[])).unwrap();
        assert_eq!(b.apply(&change(Follows::Perp { first: 121, prev: 119 }, 130, &[])), Err(Gap));
    }

    #[test]
    fn rows_sum_what_is_near() {
        let d = Depth {
            ts: 0,
            bids: vec![[99.9, 1.0], [99.6, 2.0], [98.0, 4.0], [96.9, 100.0]],
            asks: vec![[100.1, 3.0], [100.4, 1.0], [103.1, 50.0]],
        };
        let b = Book::new(&d, 0);
        assert_eq!(b.mid(), Some(100.0));
        // What lies more than 3% off is left out; 99.9 and 100.1 share a row.
        assert_eq!(b.rows(100.0, 0.5), [(196, 4.0), (199, 2.0), (200, 4.0), (201, 1.0)]);
        assert_eq!(b.imbalance(), Some((107.0 - 54.0) / 161.0));
        let many = |from: f64, dir: f64, q: f64| (0..30).map(|i| [from + dir * i as f64, if i < 20 { q } else { 1e6 }]).collect();
        let b = Book::new(&Depth { ts: 0, bids: many(99.0, -1.0, 2.0), asks: many(101.0, 1.0, 1.0) }, 0);
        assert!((b.imbalance().unwrap() - 1.0 / 3.0).abs() < 1e-12, "the best twenty only");
        assert_eq!(Book::default().imbalance(), None);
    }

    #[test]
    fn steps_are_round_and_stay() {
        for (mid, tick, want) in [
            (48_000.0, 0.01, 5.0), (48_000.0, 0.1, 5.0), (2600.0, 0.01, 0.5), (110.0, 0.01, 0.02), (1.1, 0.0001, 0.0002),
            (0.000_007, 1e-8, 1e-8), (100.0, 0.25, 0.5),
        ] {
            assert_eq!(step_for(mid, tick, None), want, "{mid} {tick}");
        }
        assert_eq!(step_for(60_000.0, 0.01, Some(5.0)), 5.0);
        assert_eq!(step_for(130_000.0, 0.01, Some(5.0)), 20.0, "1300 rows are too many");
        assert_eq!(step_for(5000.0, 0.01, Some(5.0)), 0.5, "60 rows are too few");
    }

    #[test]
    fn a_second_has_the_mean_of_its_changes() {
        let s = Arc::new(Shared::default());
        assert_eq!(s.apply(&change(Follows::Any, 1, &[[9.0, 1.0]])), Applied::Early);
        assert!(s.second(0.01, None).is_none() && s.top(5).is_none());
        s.set(Book::new(&Depth { ts: 5, bids: vec![[99.0, 1.0]], asks: vec![[101.0, 1.0]] }, 1), 5); // 0
        assert_eq!(s.apply(&change(Follows::Any, 2, &[[99.0, 3.0]])), Applied::Yes); // a half
        let got = s.second(0.01, None).unwrap();
        assert_eq!((got.mid, got.step, got.obi), (100.0, 0.01, 0.25));
        assert_eq!(got.rows, [(9900, 3.0), (10_100, 1.0)]);
        // A second without a change has the book as it stands.
        assert_eq!(s.second(0.01, Some(0.01)).unwrap().obi, 0.5);
        assert_eq!(s.apply(&change(Follows::Prev(9), 10, &[])), Applied::Gap);
        assert!(s.second(0.01, None).is_none(), "gone until there is a whole one again");
        let reader = s.read_whole();
        assert!(s.deep());
        drop(reader);
        assert!(!s.deep());
    }

    #[test]
    fn a_snapshot_replaces_all() {
        let mut b = book();
        b.apply(&change(Follows::Snapshot, 5, &[[8.0, 1.0]])).unwrap();
        assert_eq!(b.top(9, 0).bids, [[8.0, 1.0]]);
        assert!(b.top(9, 0).asks.is_empty());
        b.apply(&change(Follows::Prev(5), 9, &[[8.0, 2.0]])).unwrap();
        assert_eq!(b.apply(&change(Follows::Prev(8), 10, &[])), Err(Gap));
    }
}
