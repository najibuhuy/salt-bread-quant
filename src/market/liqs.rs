//! Liquidations of perpetuals as the exchanges tell them.
//!
//! The handling (what is dropped as late or repeated) comes, through OpenBar
//! (MIT), from <https://github.com/zadescoxp/order-flow-screener> (Apache-2.0,
//! commit d65197f): rewritten in Rust and changed.

use std::collections::HashMap;

use serde::ser::SerializeTuple;
use serde::{Serialize, Serializer};

/// A stream that reconnects can tell one again long after.
const MOST_AGE: i64 = 60_000;

/// As JSON `[ts, price, qty, 1 | -1]`, 1 being a long closed by a sale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Liq {
    pub t: i64,
    pub price: f64,
    /// In coins.
    pub qty: f64,
    /// Whose position it was: a long's is sold, a short's bought back.
    pub long: bool,
}

impl Serialize for Liq {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut a = s.serialize_tuple(4)?;
        a.serialize_element(&self.t)?;
        a.serialize_element(&self.price)?;
        a.serialize_element(&self.qty)?;
        a.serialize_element(&if self.long { 1 } else { -1 })?;
        a.end()
    }
}

/// What was told of one market lately, to know a repeat by. None of the
/// exchanges numbers them: the same one is the same in everything, and of two
/// alike in one answer the second is another.
#[derive(Default)]
pub struct Seen(HashMap<(i64, u64, u64, bool, u32), i64>);

impl Seen {
    /// Those of `got` that are new and recent, oldest first.
    pub fn news(&mut self, got: Vec<Liq>, now: i64) -> Vec<Liq> {
        self.0.retain(|_, t| now - *t <= MOST_AGE * 2);
        let mut alike: HashMap<(i64, u64, u64, bool), u32> = HashMap::new();
        let mut out: Vec<Liq> = got
            .into_iter()
            .filter(|l| {
                let (t, p, q, side) = (l.t, l.price.to_bits(), l.qty.to_bits(), l.long);
                let nth = alike.entry((t, p, q, side)).or_default();
                *nth += 1;
                now - t <= MOST_AGE && l.price > 0.0 && l.qty > 0.0 && self.0.insert((t, p, q, side, *nth), t).is_none()
            })
            .collect();
        out.sort_by_key(|l| l.t);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn liq(t: i64, qty: f64) -> Liq {
        Liq { t, price: 10.0, qty, long: true }
    }

    #[test]
    fn late_ones_and_repeats_are_dropped() {
        let mut seen = Seen::default();
        let now = 1_000_000;
        // Two alike in one answer are two; the one of long ago is not told.
        let got = seen.news(vec![liq(now, 2.0), liq(now - 5, 1.0), liq(now - 5, 1.0), liq(now - 60_001, 1.0)], now);
        assert_eq!(got, [liq(now - 5, 1.0), liq(now - 5, 1.0), liq(now, 2.0)]);
        // The next answer has them again, and one more.
        assert_eq!(seen.news(vec![liq(now, 2.0), liq(now - 5, 1.0), liq(now - 5, 1.0), liq(now + 9, 1.0)], now + 10), [liq(now + 9, 1.0)]);
        // Forgotten only once they are too old to be told.
        assert!(seen.news(vec![liq(now, 2.0)], now + 59_000).is_empty());
        assert!(seen.news(vec![liq(now, 2.0)], now + 200_000).is_empty());
        assert!(seen.0.is_empty());
    }

    #[test]
    fn written_as_the_api_has_them() {
        let short = Liq { long: false, ..liq(5, 0.5) };
        assert_eq!(serde_json::to_string(&[liq(5, 0.5), short]).unwrap(), "[[5,10.0,0.5,1],[5,10.0,0.5,-1]]");
    }
}
