//! Bar sizes, and how bars an upstream lacks are built from the ones it has.

use chrono::{Datelike, Duration, NaiveDate, TimeZone};
use chrono_tz::Tz;

use super::Bar;

const DAY: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
}

/// A bar size: N of a unit, as TradingView writes it (`5s 6m 3h 2d 1w 3M`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Interval {
    pub n: i64,
    pub unit: Unit,
}

impl Interval {
    /// Reads a key written one way only (`6m`, not `06m`), within the limits
    /// the API documents.
    pub fn parse(key: &str) -> Option<Self> {
        let unit = match key.chars().last()? {
            's' => Unit::Second,
            'm' => Unit::Minute,
            'h' => Unit::Hour,
            'd' => Unit::Day,
            'w' => Unit::Week,
            'M' => Unit::Month,
            _ => return None,
        };
        let digits = &key[..key.len() - 1];
        if digits.is_empty() || digits.len() > 4 || digits.starts_with('0') {
            return None;
        }
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: i64 = digits.parse().ok()?;
        let most = match unit {
            Unit::Second => 59,
            Unit::Minute => 1440,
            Unit::Hour => 24,
            Unit::Day => 365,
            Unit::Week => 52,
            Unit::Month => 12,
        };
        (n <= most).then_some(Self { n, unit })
    }

    /// How long a bar is; a month counts as 30 days.
    pub fn ms(&self) -> i64 {
        self.n
            * match self.unit {
                Unit::Second => 1000,
                Unit::Minute => 60_000,
                Unit::Hour => 3_600_000,
                Unit::Day => DAY,
                Unit::Week => 7 * DAY,
                Unit::Month => 30 * DAY,
            }
    }

    /// The longest a bar can be: a month of 31 days.
    pub fn longest_ms(&self) -> i64 {
        if self.unit == Unit::Month {
            self.n * 31 * DAY
        } else {
            self.ms()
        }
    }

    pub fn intraday(&self) -> bool {
        matches!(self.unit, Unit::Second | Unit::Minute | Unit::Hour)
    }

    /// How many bars of `base` make one of these: minutes and hours of minutes
    /// or hours, days of days, weeks of weeks, months of months.
    fn of(&self, base: &Interval) -> Option<i64> {
        if self.intraday() != base.intraday() || (!self.intraday() && self.unit != base.unit) {
            return None;
        }
        (self.ms() % base.ms() == 0).then(|| self.ms() / base.ms())
    }
}

impl std::fmt::Display for Interval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let unit = match self.unit {
            Unit::Second => 's',
            Unit::Minute => 'm',
            Unit::Hour => 'h',
            Unit::Day => 'd',
            Unit::Week => 'w',
            Unit::Month => 'M',
        };
        write!(f, "{}{unit}", self.n)
    }
}

/// The longest of `natives` that divides `iv`, and how many of it make one.
pub fn base_of(iv: Interval, natives: &[&str]) -> Option<(Interval, i64)> {
    natives
        .iter()
        .filter_map(|k| Interval::parse(k))
        .filter_map(|b| iv.of(&b).map(|n| (b, n)))
        .min_by_key(|(_, n)| *n)
}

/// The clock a market's bars are counted on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clock {
    /// Crypto: minutes and hours restart at midnight UTC, days count from 1970.
    Utc,
    /// A venue's: minutes and hours count from the session's open, `opens`
    /// minutes after midnight there. With `eve` the session opens the evening
    /// before its day, as CME futures do at 18:00 in New York.
    Session { tz: Tz, opens: i64, eve: bool },
}

/// Local midnight of a date in `tz`, Unix ms. Where a clock change skips
/// midnight, the first moment of that day.
pub fn midnight(tz: Tz, d: NaiveDate) -> i64 {
    at_minute(tz, d, 0)
}

/// The moment `minutes` after midnight on `d`'s clock in `tz`, Unix ms.
pub fn at_minute(tz: Tz, d: NaiveDate, minutes: i64) -> i64 {
    let naive = d.and_hms_opt(0, 0, 0).expect("midnight") + Duration::minutes(minutes);
    for skip in 0..4 {
        if let Some(t) = tz.from_local_datetime(&(naive + Duration::hours(skip))).earliest() {
            return t.timestamp_millis();
        }
    }
    naive.and_utc().timestamp_millis()
}

pub fn local_date(tz: Tz, t: i64) -> NaiveDate {
    tz.timestamp_millis_opt(t).single().map(|d| d.date_naive()).unwrap_or_default()
}

fn epoch_days(d: NaiveDate) -> i64 {
    d.signed_duration_since(NaiveDate::default()).num_days()
}

fn from_epoch_days(days: i64) -> NaiveDate {
    NaiveDate::default() + Duration::days(days)
}

impl Clock {
    /// When the session (for crypto the UTC day) holding `t` began.
    pub fn session_start(&self, t: i64) -> i64 {
        match *self {
            Clock::Utc => t.div_euclid(DAY) * DAY,
            Clock::Session { tz, opens, eve } => {
                let day = local_date(tz, t);
                let start = at_minute(tz, day, opens);
                if eve && t < start {
                    return at_minute(tz, day - Duration::days(1), opens);
                }
                start
            }
        }
    }
}

/// How bars of `iv` are made from smaller ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grouping {
    pub iv: Interval,
    pub clock: Clock,
    /// Days made of hours: each group is a session and opens with it.
    pub by_session: bool,
}

impl Grouping {
    /// Which group a base bar opening at `t` belongs to. For minutes, hours
    /// and sessions this is also when the group opens.
    pub fn key(&self, t: i64) -> i64 {
        let Interval { n, unit } = self.iv;
        if self.by_session {
            return self.clock.session_start(t);
        }
        if self.iv.intraday() {
            let start = self.clock.session_start(t);
            let size = self.iv.ms();
            if size >= DAY {
                return start;
            }
            return start + (t - start).div_euclid(size) * size;
        }
        // A venue's days open at midnight, at its open, or for a future the
        // evening before: twelve hours on, each is on its own day.
        let (tz, t, weekdays) = match self.clock {
            Clock::Utc => (Tz::UTC, t, false),
            Clock::Session { tz, .. } => (tz, t + DAY / 2, true),
        };
        let date = local_date(tz, t);
        let days = epoch_days(date);
        let first = match unit {
            Unit::Day if weekdays => {
                // Weekdays only, so that 2 days are two sessions and not a
                // Friday alone. 1 January 1970 was a Thursday.
                let weekday = (days + 3).div_euclid(7) * 5 + (days + 3).rem_euclid(7).min(4);
                let weekday = weekday.div_euclid(n) * n;
                from_epoch_days(weekday.div_euclid(5) * 7 + weekday.rem_euclid(5) - 3)
            }
            Unit::Day => from_epoch_days(days.div_euclid(n) * n),
            Unit::Week => from_epoch_days((days + 3).div_euclid(7).div_euclid(n) * n * 7 - 3),
            _ => {
                let m = (date.year() as i64 * 12 + date.month0() as i64).div_euclid(n) * n;
                NaiveDate::from_ymd_opt(m.div_euclid(12) as i32, m.rem_euclid(12) as u32 + 1, 1)
                    .unwrap_or(date)
            }
        };
        midnight(tz, first)
    }

    fn opens_at_key(&self) -> bool {
        self.iv.intraday() || self.by_session
    }

    /// Merges base bars, oldest first. A group of minutes or hours opens at
    /// its key; a longer one at its first bar, as the market's own days do.
    pub fn group(&self, bars: &[Bar]) -> Vec<Bar> {
        let mut out: Vec<Bar> = Vec::new();
        let mut current = None;
        for b in bars {
            let key = self.key(b.t);
            if current == Some(key) {
                if let Some(last) = out.last_mut() {
                    last.absorb(b);
                }
                continue;
            }
            current = Some(key);
            let mut first = *b;
            if self.opens_at_key() {
                first.t = key;
            }
            out.push(first);
        }
        out
    }
}

/// Puts an older page in front of a newer one: in order, no bar twice, and
/// where both have a bar the newer page's.
pub fn merge_older(mut older: Vec<Bar>, newer: Vec<Bar>) -> Vec<Bar> {
    if let Some(first) = newer.first() {
        older.retain(|b| b.t < first.t);
    }
    older.extend(newer);
    older
}

/// Sorts a page by time and drops repeats, keeping the last of each.
pub fn tidy(mut bars: Vec<Bar>) -> Vec<Bar> {
    bars.sort_by_key(|b| b.t);
    let mut out: Vec<Bar> = Vec::with_capacity(bars.len());
    for b in bars {
        match out.last_mut() {
            Some(last) if last.t == b.t => *last = b,
            _ => out.push(b),
        }
    }
    out
}

/// Follows the newest group while its base bars stream in.
pub struct Assembler {
    grouping: Option<Grouping>,
    base: Interval,
    /// The newest group's finished base bars, merged.
    done: Option<Bar>,
    current: Option<(Bar, bool)>,
    /// Whether the newest group was reported closed already.
    closed: bool,
}

impl Assembler {
    pub fn new(base: Interval, grouping: Option<Grouping>) -> Self {
        Self { grouping, base, done: None, current: None, closed: false }
    }

    fn key(&self, t: i64) -> i64 {
        self.grouping.as_ref().map_or(t, |g| g.key(t))
    }

    /// The newest base bar's open, if any came yet.
    pub fn newest(&self) -> Option<i64> {
        self.current.map(|(b, _)| b.t)
    }

    pub fn whole(&self) -> Option<Bar> {
        let (cur, _) = self.current?;
        let mut whole = match self.done {
            Some(mut d) => {
                d.absorb(&cur);
                d
            }
            None => cur,
        };
        if self.grouping.as_ref().is_some_and(Grouping::opens_at_key) {
            whole.t = self.key(cur.t);
        }
        Some(whole)
    }

    fn ends_group(&self, t: i64) -> bool {
        let next = t + self.base.longest_ms();
        self.key(next) != self.key(t)
    }

    /// Takes a base bar and returns the bars to publish, each with whether it
    /// is closed. A group is closed by the upstream saying so of its last base
    /// bar, or by the next group beginning.
    pub fn add(&mut self, b: Bar, closed: bool) -> Vec<(Bar, bool)> {
        let mut out = Vec::new();
        if let Some((cur, _)) = self.current {
            if b.t < cur.t {
                return out; // a replayed older bar: its group is complete already
            }
            if b.t > cur.t {
                if self.key(b.t) == self.key(cur.t) {
                    self.done = self.whole();
                } else {
                    if !self.closed {
                        out.extend(self.whole().map(|w| (w, true)));
                    }
                    self.done = None;
                    self.closed = false;
                }
            }
        }
        self.current = Some((b, closed));
        self.closed = closed && self.ends_group(b.t);
        out.extend(self.whole().map(|w| (w, self.closed)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::New_York;
    use chrono_tz::Asia::Jakarta;

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    fn bar(t: i64, o: f64, h: f64, l: f64, c: f64, v: f64) -> Bar {
        Bar { t, o, h, l, c, v }
    }

    fn flat(t: i64) -> Bar {
        bar(t, 1.0, 1.0, 1.0, 1.0, 1.0)
    }

    fn utc(s: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    fn crypto(key: &str) -> Grouping {
        Grouping { iv: Interval::parse(key).unwrap(), clock: Clock::Utc, by_session: false }
    }

    const NYSE: Clock = Clock::Session { tz: New_York, opens: 570, eve: false };
    const GLOBEX: Clock = Clock::Session { tz: New_York, opens: 1080, eve: true };

    fn venue(key: &str, clock: Clock) -> Grouping {
        Grouping { iv: Interval::parse(key).unwrap(), clock, by_session: false }
    }

    #[test]
    fn parses_keys_within_limits() {
        for key in ["1s", "30s", "1m", "7m", "60m", "1440m", "24h", "365d", "52w", "12M"] {
            assert_eq!(Interval::parse(key).unwrap().to_string(), key);
        }
        for key in ["", "m", "0m", "06m", "1441m", "25h", "366d", "53w", "13M", "60s", "1y", "-1m", "1.5h", "１m"] {
            assert!(Interval::parse(key).is_none(), "{key} taken");
        }
    }

    #[test]
    fn builds_from_the_longest_that_divides() {
        let natives = ["1m", "3m", "5m", "15m", "1h", "4h", "1d", "1w", "1M"];
        let pick = |k: &str| {
            base_of(Interval::parse(k).unwrap(), &natives).map(|(b, n)| (b.to_string(), n))
        };
        assert_eq!(pick("6m"), Some(("3m".into(), 2)));
        assert_eq!(pick("7m"), Some(("1m".into(), 7)));
        assert_eq!(pick("60m"), Some(("1h".into(), 1)));
        assert_eq!(pick("2h"), Some(("1h".into(), 2)));
        assert_eq!(pick("12h"), Some(("4h".into(), 3)));
        assert_eq!(pick("2d"), Some(("1d".into(), 2)));
        assert_eq!(pick("3M"), Some(("1M".into(), 3)));
        assert_eq!(pick("5s"), None);
    }

    #[test]
    fn crypto_minutes_restart_at_midnight() {
        // 1440 is 205 sevens and 5: the day's last bar opens at 23:55.
        let day = utc("2026-11-26T00:00:00Z");
        let base: Vec<Bar> = (-10..10).map(|i| flat(day + i * MIN)).collect();
        let got = crypto("7m").group(&base);
        let opens: Vec<i64> = got.iter().map(|b| (b.t - day) / MIN).collect();
        assert_eq!(opens, [-12, -5, 0, 7]);
        assert_eq!(got.iter().map(|b| b.v).collect::<Vec<_>>(), [5.0, 5.0, 7.0, 3.0]);
    }

    #[test]
    fn groups_keep_open_high_low_close_volume() {
        let t = utc("2026-11-26T10:00:00Z");
        let got = crypto("3m").group(&[
            bar(t, 1.0, 3.0, 0.5, 2.0, 10.0),
            bar(t + MIN, 2.0, 5.0, 1.5, 4.0, 20.0),
            bar(t + 2 * MIN, 4.0, 4.5, 0.2, 1.0, 30.0),
        ]);
        assert_eq!(got, [bar(t, 1.0, 5.0, 0.2, 1.0, 60.0)]);
    }

    #[test]
    fn crypto_days_weeks_months() {
        let d = |s: &str| utc(&format!("{s}T00:00:00Z"));
        // Two days count from 1 January 1970: 20782 is even.
        assert_eq!(crypto("2d").key(20_783 * DAY), 20_782 * DAY);
        // Weeks open on Monday; 2026-12-28 is one.
        assert_eq!(crypto("1w").key(d("2027-01-02")), d("2026-12-28"));
        assert_eq!(crypto("3M").key(d("2026-11-26")), d("2026-10-01"));
        assert_eq!(crypto("12M").key(d("2026-11-26")), d("2026-01-01"));
    }

    #[test]
    fn stock_bars_count_from_the_open() {
        // 9:30 in New York is 14:30 UTC in winter and 13:30 in summer.
        let g = venue("2h", NYSE);
        let winter = utc("2026-12-01T14:30:00Z");
        assert_eq!(g.key(winter + 119 * MIN), winter);
        assert_eq!(g.key(winter + 120 * MIN), winter + 2 * HOUR);
        let summer = utc("2026-07-01T13:30:00Z");
        assert_eq!(g.key(summer + 5 * MIN), summer);
        // 24h is the whole session.
        assert_eq!(venue("24h", NYSE).key(winter + 6 * HOUR), winter);
    }

    #[test]
    fn futures_sessions_open_the_evening_before() {
        let g = venue("4h", GLOBEX);
        let open = utc("2026-12-01T23:00:00Z"); // 18:00 in New York
        assert_eq!(g.key(open), open);
        assert_eq!(g.key(open + 15 * HOUR), open + 12 * HOUR);
        assert_eq!(g.key(open - HOUR), open - 24 * HOUR + 20 * HOUR);
    }

    #[test]
    fn stock_days_skip_the_weekend() {
        let clock = Clock::Session { tz: Jakarta, opens: 540, eve: false };
        let g = venue("5d", clock);
        // Monday to Friday, 2026-12-21 to 25, then the next Monday.
        let days: Vec<Bar> = [21, 22, 23, 24, 25, 28]
            .iter()
            .map(|d| flat(utc(&format!("2026-12-{d}T02:00:00Z"))))
            .collect();
        let got = g.group(&days);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].t, got[0].v), (days[0].t, 5.0));
        assert_eq!(got[1].t, days[5].t);
    }

    #[test]
    fn days_made_of_hours_are_sessions() {
        let g = Grouping { iv: Interval::parse("1d").unwrap(), clock: GLOBEX, by_session: true };
        let open = utc("2026-12-01T23:00:00Z");
        let hours: Vec<Bar> = (0..26).map(|i| flat(open + i * HOUR)).collect();
        let got = g.group(&hours);
        assert_eq!(got.iter().map(|b| (b.t, b.v)).collect::<Vec<_>>(), [(open, 24.0), (open + DAY, 2.0)]);
    }

    #[test]
    fn pages_join_without_gap_or_repeat() {
        let older = vec![flat(1), flat(2), bar(3, 9.0, 9.0, 9.0, 9.0, 9.0)];
        let newer = vec![flat(3), flat(4)];
        assert_eq!(merge_older(older, newer), [flat(1), flat(2), flat(3), flat(4)]);
        assert_eq!(merge_older(vec![flat(1)], vec![]), [flat(1)]);
        let messy = vec![flat(5), flat(1), bar(5, 2.0, 2.0, 2.0, 2.0, 2.0)];
        assert_eq!(tidy(messy), [flat(1), bar(5, 2.0, 2.0, 2.0, 2.0, 2.0)]);
    }

    #[test]
    fn assembler_follows_a_group() {
        let t = utc("2026-11-26T10:00:00Z");
        let one = Interval::parse("1m").unwrap();
        let mut a = Assembler::new(one, Some(crypto("3m")));
        assert_eq!(a.add(bar(t, 1.0, 2.0, 1.0, 2.0, 1.0), true), [(bar(t, 1.0, 2.0, 1.0, 2.0, 1.0), false)]);
        // The same minute twice is replaced, not added.
        a.add(bar(t + MIN, 2.0, 3.0, 2.0, 3.0, 1.0), false);
        let got = a.add(bar(t + MIN, 2.0, 4.0, 0.5, 3.5, 2.0), true);
        assert_eq!(got, [(bar(t, 1.0, 4.0, 0.5, 3.5, 3.0), false)]);
        // Its last minute closing closes it, once.
        let got = a.add(bar(t + 2 * MIN, 3.5, 3.5, 3.5, 3.5, 1.0), true);
        assert_eq!(got, [(bar(t, 1.0, 4.0, 0.5, 3.5, 4.0), true)]);
        let next = flat(t + 3 * MIN);
        assert_eq!(a.add(next, false), [(next, false)]);
        // A replay of the group before is ignored.
        assert!(a.add(flat(t), true).is_empty());
    }

    #[test]
    fn assembler_closes_when_the_next_begins() {
        // Polled markets never say a bar closed.
        let one = Interval::parse("1m").unwrap();
        let mut a = Assembler::new(one, None);
        a.add(flat(0), false);
        assert_eq!(a.add(flat(MIN), false), [(flat(0), true), (flat(MIN), false)]);
    }
}
