//! Parts of a trading day other than an exchange's usual one: a CME future's
//! regular hours, a US stock's day with the hours before and after them.

use chrono::Timelike;
use chrono::TimeZone;
use chrono_tz::Tz;

use super::id::{Kind, MarketId, YahooSpec};
use super::interval::Interval;
use super::{MarketError, Result};

const NEW_YORK: Tz = Tz::America__New_York;
/// Minutes after midnight in New York.
const RTH: (i64, i64) = (9 * 60 + 30, 16 * 60 + 15);
const EXT: (i64, i64) = (4 * 60, 20 * 60);
const REGULAR: (i64, i64) = (9 * 60 + 30, 16 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Session {
    #[default]
    Usual,
    /// A future's regular hours only.
    Rth,
    /// A stock's with the pre-market and after-hours.
    Ext,
}

fn minute(t: i64) -> i64 {
    NEW_YORK.timestamp_millis_opt(t).single().map_or(0, |d| (d.hour() * 60 + d.minute()) as i64)
}

/// Whether a stock's bar opening at `t` is in New York's regular hours.
pub fn regular(t: i64) -> bool {
    (REGULAR.0..REGULAR.1).contains(&minute(t))
}

impl Session {
    pub fn parse(key: Option<&str>) -> Result<Self> {
        match key {
            None | Some("") => Ok(Self::Usual),
            Some("rth") => Ok(Self::Rth),
            Some("ext") => Ok(Self::Ext),
            Some(_) => Err(MarketError::Bad("session must be rth or ext, or left out".into())),
        }
    }

    /// As the API writes it; none for the usual hours.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Usual => None,
            Self::Rth => Some("rth"),
            Self::Ext => Some("ext"),
        }
    }

    /// What asking for it comes to: the usual hours for a market it says
    /// nothing of, and for days and longer.
    pub fn on(self, id: &MarketId, iv: Interval) -> Self {
        let applies = match self {
            Self::Usual => false,
            Self::Rth => id.ex == "CME",
            Self::Ext => id.has_extended_hours(),
        };
        if applies && iv.intraday() && iv.ms() < 86_400_000 {
            self
        } else {
            Self::Usual
        }
    }

    /// The market's hours with this part of the day for its session.
    pub fn hours(self, spec: YahooSpec) -> YahooSpec {
        let (opens, closes) = match self {
            Self::Usual => return spec,
            Self::Rth => RTH,
            Self::Ext => EXT,
        };
        YahooSpec { tz: NEW_YORK, opens, closes, eve: false, ..spec }
    }

    /// The sizes its bars are built from. Yahoo's hours open on the hour for a
    /// future and unevenly for a stock with its pre-market (9:00, 9:30,
    /// 10:30), so an hour is two halves.
    pub fn natives(self, usual: &'static [&'static str]) -> &'static [&'static str] {
        match self {
            Self::Usual => usual,
            _ => &["1m", "5m", "15m", "30m"],
        }
    }

    /// Whether a base bar opening at `t` is part of it.
    pub fn keeps(self, t: i64) -> bool {
        self != Self::Rth || (RTH.0..RTH.1).contains(&minute(t))
    }
}

impl MarketId {
    /// A stock or fund listed in New York; its indices have no such hours.
    pub fn has_extended_hours(&self) -> bool {
        self.ex == "US" && self.yahoo().is_some_and(|s| s.kind == Kind::Stock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::interval::Grouping;
    use crate::market::Bar;

    const MIN: i64 = 60_000;

    fn id(s: &str) -> MarketId {
        MarketId::parse(s).unwrap()
    }

    fn iv(k: &str) -> Interval {
        Interval::parse(k).unwrap()
    }

    fn utc(s: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    /// Half hours all through `days`, the session's kept and grouped.
    fn grouped(s: Session, market: &str, size: &str, days: &[&str], filter: impl Fn(i64) -> bool) -> Vec<Bar> {
        let clock = s.hours(id(market).yahoo().unwrap()).clock();
        let g = Grouping { iv: iv(size), clock, by_session: false };
        let bars: Vec<Bar> = days
            .iter()
            .flat_map(|d| (0..48).map(move |i| utc(&format!("{d}T00:00:00Z")) + i * 30 * MIN))
            .filter(|t| s.keeps(*t) && filter(*t))
            .map(|t| Bar { t, o: 1.0, h: 1.0, l: 1.0, c: 1.0, v: 1.0 })
            .collect();
        g.group(&bars)
    }

    fn opens(bars: &[Bar]) -> Vec<String> {
        let text = |b: &Bar| chrono::DateTime::from_timestamp_millis(b.t).unwrap().format("%d %H:%M").to_string();
        bars.iter().map(text).collect()
    }

    #[test]
    fn regular_hours_end_where_they_should() {
        // New York is 5 hours behind in winter, 4 in summer.
        for (at, kept) in [("14:29", false), ("14:30", true), ("21:14", true), ("21:15", false)] {
            assert_eq!(Session::Rth.keeps(utc(&format!("2026-12-01T{at}:00Z"))), kept, "{at}");
        }
        for (at, kept) in [("13:29", false), ("13:30", true), ("20:14", true), ("20:15", false)] {
            assert_eq!(Session::Rth.keeps(utc(&format!("2026-07-01T{at}:00Z"))), kept, "{at}");
        }
        assert!(Session::Ext.keeps(utc("2026-12-01T03:00:00Z")) && Session::Usual.keeps(0));
        let r = |s: &str| regular(utc(s));
        assert_eq!([r("2026-12-01T14:29:00Z"), r("2026-12-01T14:30:00Z"), r("2026-12-01T20:59:00Z"), r("2026-12-01T21:00:00Z")], [false, true, true, false]);
    }

    #[test]
    fn a_futures_hours_count_from_half_past_nine_across_a_clock_change() {
        // The clocks went back on Sunday 1 November 2026.
        let got = grouped(Session::Rth, "CME:ES", "1h", &["2026-10-30", "2026-11-02"], |_| true);
        assert_eq!(opens(&got), [
            "30 13:30", "30 14:30", "30 15:30", "30 16:30", "30 17:30", "30 18:30", "30 19:30",
            "02 14:30", "02 15:30", "02 16:30", "02 17:30", "02 18:30", "02 19:30", "02 20:30",
        ]);
        assert!(got.iter().all(|b| b.v == 2.0), "each of two half hours: {got:?}");
    }

    #[test]
    fn a_stocks_long_day_counts_from_four_across_a_clock_change() {
        // Forward on Sunday 8 March 2026: 4:00 is 9:00 UTC before, 8:00 after.
        let ny = |t: i64| (EXT.0..EXT.1).contains(&minute(t));
        let hours = grouped(Session::Ext, "US:AAPL", "1h", &["2026-03-06", "2026-03-07", "2026-03-09"], |t| ny(t) && t >= utc("2026-03-06T09:00:00Z") && !(utc("2026-03-07T02:00:00Z")..utc("2026-03-09T08:00:00Z")).contains(&t));
        let opens = opens(&hours);
        assert_eq!((opens.len(), opens[0].as_str(), opens[15].as_str()), (32, "06 09:00", "07 00:00"));
        assert_eq!((opens[16].as_str(), opens[31].as_str()), ("09 08:00", "09 23:00"));
        assert!(hours.iter().all(|b| b.v == 2.0));
        let halves = grouped(Session::Ext, "US:AAPL", "30m", &["2026-03-09"], ny);
        assert_eq!((halves.len(), halves[0].t), (32, utc("2026-03-09T08:00:00Z")));
        // Four hours: 4:00, 8:00, 12:00, 16:00.
        assert_eq!(grouped(Session::Ext, "US:AAPL", "4h", &["2026-03-09"], ny).len(), 4);
    }

    #[test]
    fn says_what_it_applies_to() {
        let on = |s: Session, m: &str, k: &str| s.on(&id(m), iv(k));
        assert_eq!(on(Session::Rth, "CME:ES", "1h"), Session::Rth);
        assert_eq!(on(Session::Ext, "US:AAPL", "1m"), Session::Ext);
        for (s, m, k) in [
            (Session::Rth, "US:AAPL", "1h"), (Session::Rth, "BINANCE:BTCUSDT", "1h"), (Session::Rth, "CMD:XAUUSD", "1h"),
            (Session::Ext, "CME:ES", "1h"), (Session::Ext, "US:SPX", "1h"), (Session::Ext, "IDX:BBCA", "1h"),
            (Session::Rth, "CME:ES", "1d"), (Session::Ext, "US:AAPL", "1w"), (Session::Ext, "US:AAPL", "24h"), (Session::Ext, "US:AAPL", "1440m"),
        ] {
            assert_eq!(on(s, m, k), Session::Usual, "{s:?} {m} {k}");
        }
        assert_eq!((Session::parse(Some("rth")).unwrap(), Session::parse(None).unwrap()), (Session::Rth, Session::Usual));
        assert!(Session::parse(Some("RTH")).is_err() && Session::parse(Some("eth")).is_err());
    }
}
