//! `MOCK_SOURCES=1`: every market simulated, offline. Prices are a function
//! of the id and the time alone, so bars of every size, pages and restarts
//! agree with each other.

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde_json::{json, Value};

use super::gex::Contract;
use super::id::{catalog, from_yahoo, split_pair, Kind, MarketId, YahooSpec};
use super::info::stock_tick;
use super::interval::{at_minute, local_date, midnight, Clock, Grouping, Interval, Unit};
use super::liqs::Liq;
use super::session::{self, Session};
use super::{tidy_sum, Bar, Depth, Listing, OiPoint, Page, Perp, Quote, Result, Trade};
use crate::model::now_ms;

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
/// 1 January 2015: before it no market traded.
const HISTORY: i64 = 1_420_070_400_000;

/// Prices to look like, by code.
#[rustfmt::skip]
const COINS: [(&str, &str, f64); 24] = [
    ("BTC", "Bitcoin", 48_000.0), ("ETH", "Ethereum", 2_600.0), ("SOL", "Solana", 110.0), ("BNB", "BNB", 520.0),
    ("XRP", "XRP", 1.1), ("DOGE", "Dogecoin", 0.12), ("ADA", "Cardano", 0.38), ("TRX", "TRON", 0.25),
    ("AVAX", "Avalanche", 18.0), ("LINK", "Chainlink", 12.0), ("DOT", "Polkadot", 3.4), ("LTC", "Litecoin", 72.0),
    ("BCH", "Bitcoin Cash", 380.0), ("NEAR", "NEAR Protocol", 2.1), ("UNI", "Uniswap", 5.6), ("ATOM", "Cosmos", 3.2),
    ("SUI", "Sui", 1.6), ("APT", "Aptos", 3.0), ("ARB", "Arbitrum", 0.3), ("OP", "Optimism", 0.5),
    ("PEPE", "Pepe", 0.000_007), ("SHIB", "Shiba Inu", 0.000_01), ("TON", "Toncoin", 2.4), ("FIL", "Filecoin", 2.2),
];

/// Yahoo ticker, name, sector, price, shares outstanding.
#[rustfmt::skip]
const STOCKS: [(&str, &str, &str, f64, f64); 84] = [
    ("AAPL", "Apple Inc.", "Electronic Technology", 270.0, 14.8e9),
    ("MSFT", "Microsoft Corporation", "Technology Services", 480.0, 7.4e9),
    ("NVDA", "NVIDIA Corporation", "Electronic Technology", 180.0, 24.3e9),
    ("AMZN", "Amazon.com, Inc.", "Retail Trade", 230.0, 10.7e9),
    ("GOOGL", "Alphabet Inc.", "Technology Services", 300.0, 12.1e9),
    ("META", "Meta Platforms, Inc.", "Technology Services", 640.0, 2.5e9),
    ("TSLA", "Tesla, Inc.", "Consumer Durables", 420.0, 3.3e9),
    ("AVGO", "Broadcom Inc.", "Electronic Technology", 350.0, 4.7e9),
    ("BRK-B", "Berkshire Hathaway Inc.", "Finance", 500.0, 2.2e9),
    ("JPM", "JPMorgan Chase & Co.", "Finance", 310.0, 2.7e9),
    ("V", "Visa Inc.", "Finance", 330.0, 1.9e9),
    ("LLY", "Eli Lilly and Company", "Health Technology", 1000.0, 0.95e9),
    ("UNH", "UnitedHealth Group", "Health Services", 330.0, 0.9e9),
    ("JNJ", "Johnson & Johnson", "Health Technology", 205.0, 2.4e9),
    ("WMT", "Walmart Inc.", "Retail Trade", 112.0, 8.0e9),
    ("COST", "Costco Wholesale", "Retail Trade", 880.0, 0.44e9),
    ("XOM", "Exxon Mobil Corporation", "Energy Minerals", 117.0, 4.3e9),
    ("CVX", "Chevron Corporation", "Energy Minerals", 150.0, 2.0e9),
    ("PG", "Procter & Gamble", "Consumer Non-Durables", 145.0, 2.3e9),
    ("KO", "Coca-Cola Company", "Consumer Non-Durables", 70.0, 4.3e9),
    ("BAC", "Bank of America", "Finance", 55.0, 7.4e9),
    ("AMD", "Advanced Micro Devices", "Electronic Technology", 215.0, 1.6e9),
    ("NFLX", "Netflix, Inc.", "Technology Services", 95.0, 4.2e9),
    ("CAT", "Caterpillar Inc.", "Producer Manufacturing", 580.0, 0.47e9),
    ("BA", "Boeing Company", "Electronic Technology", 215.0, 0.76e9),
    ("NEE", "NextEra Energy", "Utilities", 80.0, 2.1e9),
    ("T", "AT&T Inc.", "Communications", 24.0, 7.1e9),
    ("UNP", "Union Pacific", "Transportation", 232.0, 0.59e9),
    ("BBCA.JK", "Bank Central Asia Tbk", "Finance", 8_000.0, 123.3e9),
    ("BBRI.JK", "Bank Rakyat Indonesia Tbk", "Finance", 3_800.0, 151.6e9),
    ("BMRI.JK", "Bank Mandiri Tbk", "Finance", 5_000.0, 93.3e9),
    ("BBNI.JK", "Bank Negara Indonesia Tbk", "Finance", 4_300.0, 37.3e9),
    ("TLKM.JK", "Telkom Indonesia Tbk", "Communications", 3_500.0, 99.1e9),
    ("ASII.JK", "Astra International Tbk", "Consumer Durables", 6_500.0, 40.5e9),
    ("UNVR.JK", "Unilever Indonesia Tbk", "Consumer Non-Durables", 2_600.0, 38.2e9),
    ("ICBP.JK", "Indofood CBP Tbk", "Consumer Non-Durables", 8_200.0, 11.7e9),
    ("ADRO.JK", "Alamtri Resources Tbk", "Energy Minerals", 1_800.0, 30.8e9),
    ("ANTM.JK", "Aneka Tambang Tbk", "Non-Energy Minerals", 3_000.0, 24.0e9),
    ("GOTO.JK", "GoTo Gojek Tokopedia Tbk", "Technology Services", 64.0, 1_191.0e9),
    ("AMMN.JK", "Amman Mineral Tbk", "Non-Energy Minerals", 6_400.0, 72.5e9),
    ("KLBF.JK", "Kalbe Farma Tbk", "Health Technology", 1_200.0, 46.9e9),
    ("PGAS.JK", "Perusahaan Gas Negara Tbk", "Utilities", 1_900.0, 24.2e9),
    ("0700.HK", "Tencent Holdings Ltd", "Technology Services", 600.0, 9.1e9),
    ("9988.HK", "Alibaba Group", "Retail Trade", 150.0, 19.1e9),
    ("0005.HK", "HSBC Holdings", "Finance", 115.0, 17.2e9),
    ("1299.HK", "AIA Group", "Finance", 80.0, 10.5e9),
    ("0941.HK", "China Mobile", "Communications", 86.0, 21.6e9),
    ("3690.HK", "Meituan", "Consumer Services", 100.0, 6.1e9),
    ("600519.SS", "Kweichow Moutai", "Consumer Non-Durables", 1_420.0, 1.25e9),
    ("601398.SS", "ICBC", "Finance", 7.8, 356.0e9),
    ("601318.SS", "Ping An Insurance", "Finance", 60.0, 18.2e9),
    ("300750.SZ", "CATL", "Producer Manufacturing", 380.0, 4.5e9),
    ("002594.SZ", "BYD", "Consumer Durables", 96.0, 9.1e9),
    ("000858.SZ", "Wuliangye", "Consumer Non-Durables", 112.0, 3.9e9),
    ("7203.T", "Toyota Motor", "Consumer Durables", 3_300.0, 13.0e9),
    ("6758.T", "Sony Group", "Consumer Durables", 4_100.0, 6.0e9),
    ("8306.T", "Mitsubishi UFJ", "Finance", 2_400.0, 11.5e9),
    ("9984.T", "SoftBank Group", "Communications", 17_000.0, 1.4e9),
    ("6861.T", "Keyence", "Producer Manufacturing", 55_000.0, 0.24e9),
    ("9983.T", "Fast Retailing", "Retail Trade", 57_000.0, 0.31e9),
    ("RELIANCE.NS", "Reliance Industries", "Energy Minerals", 1_550.0, 13.5e9),
    ("TCS.NS", "Tata Consultancy Services", "Technology Services", 3_200.0, 3.6e9),
    ("HDFCBANK.NS", "HDFC Bank", "Finance", 1_000.0, 15.3e9),
    ("INFY.NS", "Infosys", "Technology Services", 1_600.0, 4.1e9),
    ("ITC.NS", "ITC", "Consumer Non-Durables", 400.0, 12.5e9),
    ("SUNPHARMA.NS", "Sun Pharma", "Health Technology", 1_750.0, 2.4e9),
    ("AZN.L", "AstraZeneca", "Health Technology", 13_600.0, 1.55e9),
    ("HSBA.L", "HSBC Holdings", "Finance", 1_120.0, 17.2e9),
    ("SHEL.L", "Shell", "Energy Minerals", 2_700.0, 5.8e9),
    ("ULVR.L", "Unilever", "Consumer Non-Durables", 4_800.0, 2.2e9),
    ("RIO.L", "Rio Tinto", "Non-Energy Minerals", 5_700.0, 1.3e9),
    ("BP.L", "BP", "Energy Minerals", 430.0, 15.5e9),
    ("SAP.DE", "SAP", "Technology Services", 208.0, 1.17e9),
    ("SIE.DE", "Siemens", "Producer Manufacturing", 236.0, 0.79e9),
    ("ALV.DE", "Allianz", "Finance", 385.0, 0.38e9),
    ("DTE.DE", "Deutsche Telekom", "Communications", 27.0, 4.9e9),
    ("BAS.DE", "BASF", "Process Industries", 44.0, 0.89e9),
    ("BMW.DE", "BMW", "Consumer Durables", 94.0, 0.6e9),
    ("005930.KS", "Samsung Electronics", "Electronic Technology", 110_000.0, 5.9e9),
    ("MC.PA", "LVMH", "Consumer Non-Durables", 630.0, 0.5e9),
    ("ASML.AS", "ASML Holding", "Electronic Technology", 900.0, 0.39e9),
    ("NESN.SW", "Nestlé", "Consumer Non-Durables", 79.0, 2.6e9),
    ("BHP.AX", "BHP Group", "Non-Energy Minerals", 45.0, 5.1e9),
    ("PETR4.SA", "Petrobras", "Energy Minerals", 31.0, 13.0e9),
];

#[rustfmt::skip]
const OTHERS: [(&str, f64); 40] = [
    ("^JKSE", 8_500.0), ("^JKLQ45", 850.0), ("^GSPC", 6_900.0), ("^NDX", 25_500.0), ("^IXIC", 23_500.0), ("^DJI", 48_500.0),
    ("^RUT", 2_500.0), ("^VIX", 16.0), ("DX-Y.NYB", 98.0), ("^N225", 50_500.0), ("^FTSE", 9_850.0), ("^HSI", 25_800.0),
    ("^KS11", 4_100.0), ("^GDAXI", 24_300.0), ("^NSEI", 26_000.0), ("^NSEBANK", 59_000.0), ("^BSESN", 85_000.0),
    ("^TNX", 4.1), ("GC=F", 4_300.0), ("SI=F", 66.0), ("PL=F", 1_900.0), ("PA=F", 1_700.0), ("CL=F", 57.0), ("BZ=F", 61.0),
    ("NG=F", 4.0), ("HG=F", 5.4), ("ES=F", 6_920.0), ("NQ=F", 25_600.0), ("YM=F", 48_600.0), ("RTY=F", 2_510.0),
    ("EURUSD=X", 1.17), ("GBPUSD=X", 1.34), ("USDJPY=X", 156.0), ("USDIDR=X", 16_700.0), ("AUDUSD=X", 0.66),
    ("USDCHF=X", 0.79), ("USDCAD=X", 1.37), ("USDCNY=X", 7.04), ("USDSGD=X", 1.29), ("EURJPY=X", 182.0),
];

/// SplitMix64: evenly spread, the same everywhere.
fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn seed_of(s: &str) -> u64 {
    mix(s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)))
}

/// 0..1, fixed by its arguments.
fn unit(seed: u64, i: i64) -> f64 {
    (mix(seed ^ mix(i as u64)) >> 11) as f64 / (1u64 << 53) as f64
}

/// −1..1, smooth over `period`.
fn noise(seed: u64, t: i64, period: i64) -> f64 {
    let i = t.div_euclid(period);
    let x = t.rem_euclid(period) as f64 / period as f64;
    let x = x * x * (3.0 - 2.0 * x);
    let (a, b) = (unit(seed, i), unit(seed, i + 1));
    (a + (b - a) * x) * 2.0 - 1.0
}

/// How a market moves: around `level`, a share `swing` of a coin's moves.
struct Sim {
    seed: u64,
    level: f64,
    swing: f64,
    tick: f64,
    currency: String,
    /// Traded in a minute, on average.
    volume: f64,
    spec: Option<YahooSpec>,
}

/// Waves of a price: each one's length and height.
const WAVES: [(i64, f64); 10] = [
    (420 * DAY, 0.55), (70 * DAY, 0.16), (12 * DAY, 0.06), (2 * DAY, 0.024), (9 * HOUR, 0.011),
    (100 * MIN, 0.005), (17 * MIN, 0.0022), (3 * MIN, 0.0011), (31_000, 0.0005), (5_000, 0.0002),
];

impl Sim {
    fn of(id: &MarketId) -> Self {
        let Some(spec) = id.yahoo() else {
            let (base, quote) = split_pair(&id.code).unwrap_or((&id.code, "USDT"));
            let usd = |c: &str| COINS.iter().find(|x| x.0 == c).map(|x| x.2);
            let mut level = usd(base).unwrap_or_else(|| 10f64.powf(unit(seed_of(base), 0) * 4.0 - 2.0));
            if let Some(q) = usd(quote) {
                level /= q;
            }
            return Self {
                // Every exchange has the same price for a coin.
                seed: seed_of(&id.code),
                level,
                swing: 1.0,
                tick: coin_tick(level),
                currency: quote.to_string(),
                volume: 2e6 / level * if id.perp { 6.0 } else { 1.0 },
                spec: None,
            };
        };
        let seed = seed_of(&spec.ticker);
        let known = STOCKS
            .iter()
            .find(|s| s.0 == spec.ticker)
            .map(|s| s.3)
            .or_else(|| OTHERS.iter().find(|o| o.0 == spec.ticker).map(|o| o.1));
        let level = known.unwrap_or_else(|| match spec.currency.as_str() {
            "IDR" | "KRW" | "VND" => 100.0 * 10f64.powf(unit(seed, 0) * 2.0),
            "JPY" => 500.0 * 10f64.powf(unit(seed, 0) * 1.5),
            _ if spec.forex() => 0.5 + unit(seed, 0) * 1.5,
            _ => 5.0 * 10f64.powf(unit(seed, 0) * 1.7),
        });
        let (swing, volume) = match spec.kind {
            Kind::Forex => (0.1, 0.0),
            Kind::Index => (0.35, 1e6),
            Kind::Commodity | Kind::Future => (0.45, 900.0),
            _ => (0.6, 5e7 / level),
        };
        let currency = if spec.currency.is_empty() { "USD".to_string() } else { spec.currency.clone() };
        let tick = spec.tick.unwrap_or_else(|| stock_tick(id.ex, &spec.currency, level));
        Self { seed, level, swing, tick, currency, volume, spec: Some(spec) }
    }

    fn raw(&self, t: i64) -> f64 {
        let x: f64 = WAVES
            .iter()
            .enumerate()
            .map(|(i, (period, height))| height * noise(self.seed ^ (i as u64 + 1) << 48, t, *period))
            .sum();
        self.level * (x * self.swing).exp()
    }

    fn round(&self, p: f64) -> f64 {
        tidy_sum((p / self.tick).round().max(1.0) * self.tick)
    }

    fn price(&self, t: i64) -> f64 {
        self.round(self.raw(t))
    }

    /// The bar that opened at `t` and closes, or closed, at `end`.
    fn bar(&self, t: i64, end: i64, now: i64) -> Bar {
        let till = end.min(now).max(t);
        let (o, c) = (self.price(t), self.price(till));
        let (mut h, mut l) = (o.max(c), o.min(c));
        const SAMPLES: i64 = 8;
        for i in 1..SAMPLES {
            let p = self.price(t + (till - t) * i / SAMPLES);
            h = h.max(p);
            l = l.min(p);
        }
        let busy = 0.4 + 1.8 * unit(self.seed ^ 77, t).powi(2) + 60.0 * ((c - o) / o).abs();
        // Days and longer count trading minutes only.
        let minutes = ((till - t) as f64 / MIN as f64).min(match &self.spec {
            Some(s) if end - t >= DAY => (end - t) as f64 / DAY as f64 * s.minutes() as f64 * 5.0 / 7.0,
            _ => f64::MAX,
        });
        let v = self.volume * busy * minutes;
        Bar { t, o, h, l, c, v: if self.volume >= 100.0 { v.round() } else { tidy_sum((v * 1e4).round() / 1e4) } }
    }
}

fn coin_tick(level: f64) -> f64 {
    let e = (level.log10().floor() as i32 - 5).clamp(-10, -1);
    format!("1e{e}").parse().unwrap_or(0.01)
}

/// The session on a day, if it trades: opens and closes.
fn session_on(spec: &YahooSpec, d: NaiveDate) -> Option<(i64, i64)> {
    if matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
        return None;
    }
    let open = if spec.eve { d - Duration::days(1) } else { d };
    Some((at_minute(spec.tz, open, spec.opens), at_minute(spec.tz, d, spec.closes)))
}

/// The newest session that has begun by `t`, and the close of the one before.
fn last_session(spec: &YahooSpec, t: i64) -> ((i64, i64), i64) {
    let mut d = local_date(spec.tz, t) + Duration::days(1);
    let mut found = None;
    for _ in 0..12 {
        if let Some((open, close)) = session_on(spec, d) {
            match found {
                None if open <= t => found = Some((open, close)),
                Some(s) => return (s, close),
                None => {}
            }
        }
        d -= Duration::days(1);
    }
    (found.unwrap_or((t, t)), t)
}

pub fn page(id: &MarketId, base: Interval, session: Session, end: i64, n: usize) -> Page {
    page_at(id, base, session, end, n, now_ms() / 1000 * 1000)
}

fn page_at(id: &MarketId, base: Interval, session: Session, end: i64, n: usize, now: i64) -> Page {
    let mut sim = Sim::of(id);
    sim.spec = sim.spec.map(|s| session.hours(s));
    let before = end.min(now + 1);
    let mut bars = Vec::with_capacity(n);
    let mut ended = false;
    let clock = sim.spec.as_ref().map_or(Clock::Utc, YahooSpec::clock);
    let g = Grouping { iv: base, clock, by_session: false };
    match &sim.spec {
        Some(spec) if base.intraday() || base.unit == Unit::Day => {
            let mut d = local_date(spec.tz, before) + Duration::days(1);
            'days: loop {
                d -= Duration::days(1);
                let Some((open, close)) = session_on(spec, d + Duration::days(i64::from(spec.eve))) else { continue };
                if open < HISTORY {
                    ended = true;
                    break;
                }
                let size = if base.intraday() { base.ms() } else { close - open };
                let last = (before - 1 - open).div_euclid(size).min((close - open - 1) / size);
                for k in (0..=last).rev() {
                    if bars.len() == n {
                        break 'days;
                    }
                    let t = open + k * size;
                    let mut b = sim.bar(t, (t + size).min(close), now);
                    if session == Session::Ext && !session::regular(t) {
                        b.v = 0.0; // as Yahoo has them
                    }
                    bars.push(b);
                }
            }
        }
        _ => {
            // A week's or month's bars are found from half a day on: a day back
            // is surely in the one before.
            let back = if base.intraday() || base.unit == Unit::Day { 1 } else { DAY };
            let mut t = g.key(before - 1);
            while t >= before {
                t = g.key(t - back);
            }
            while bars.len() < n {
                if t < HISTORY {
                    ended = true;
                    break;
                }
                let next = g.key(t + base.longest_ms());
                bars.push(sim.bar(t, next, now));
                t = g.key(t - back);
            }
        }
    }
    bars.reverse();
    let next = bars.first().filter(|_| !ended).map(|b| b.t);
    Page { bars, next }
}

pub fn quote(id: &MarketId, now: i64) -> Result<Quote> {
    let sim = Sim::of(id);
    let (from, at, before) = match &sim.spec {
        None => (now - DAY, now, now - DAY),
        Some(spec) => {
            let ((open, close), before) = last_session(spec, now);
            (open, now.min(close), before)
        }
    };
    let day = sim.bar(from, at, at);
    let mut q = Quote::new(id, day.c, Some(sim.price(before)), &sim.currency, at);
    q.high = Some(day.h);
    q.low = Some(day.l);
    q.volume = Some(day.v);
    q.delay_secs = sim.spec.as_ref().map_or(0, |s| s.delay_secs);
    Ok(q)
}

pub fn depth(id: &MarketId, limit: usize) -> Depth {
    let now = now_ms();
    let sim = Sim::of(id);
    let price = sim.price(now);
    let step = (price * 2e-5 / sim.tick).round().max(1.0);
    let mid = (price / sim.tick).round();
    let beat = now / 700;
    let side = |dir: f64| {
        (1..=limit as i64)
            .map(|i| {
                let at = mid + dir * (i as f64 * step - (step - 1.0));
                // A few prices hold much more, and stay a while.
                let wall = if unit(sim.seed ^ 5, at as i64) > 0.96 { 12.0 } else { 1.0 };
                let qty = sim.volume / 60.0 * (0.1 + unit(sim.seed ^ beat as u64, at as i64)) * wall;
                [tidy_sum(at * sim.tick), tidy_sum((qty * 1e4).round().max(1.0) / 1e4)]
            })
            .filter(|l| l[0] > 0.0)
            .collect()
    };
    Depth { ts: now, bids: side(-1.0), asks: side(1.0) }
}

/// The trades of the half minute before `now`.
pub fn trades(id: &MarketId, now: i64) -> Vec<Trade> {
    let sim = Sim::of(id);
    const SLOT: i64 = 170;
    let last = now.div_euclid(SLOT);
    (last - 30_000 / SLOT..=last)
        .filter(|k| unit(sim.seed ^ 11, *k) > 0.35)
        .map(|k| sim.trade(k * SLOT + (unit(sim.seed ^ 12, k) * SLOT as f64) as i64, k, sim.volume / 220.0))
        .filter(|t| t.t <= now)
        .collect()
}

impl Sim {
    fn trade(&self, t: i64, key: i64, size: f64) -> Trade {
        let rising = self.raw(t) >= self.raw(t - 4_000);
        let buy = unit(self.seed ^ 13, key) < if rising { 0.62 } else { 0.38 };
        let off = (unit(self.seed ^ 14, key) * 3.0).floor() * self.tick;
        let price = self.round(self.raw(t) + if buy { off } else { -off });
        let qty = size * -(1.0 - unit(self.seed ^ 15, key)).ln();
        Trade { t, price, qty: ((qty * 1e4).round() / 1e4).max(1e-4), buy, key }
    }
}

/// The liquidations of the minute before `now`: longs' as the price falls,
/// shorts' as it rises.
pub fn liqs(id: &MarketId, now: i64) -> Vec<Liq> {
    let sim = Sim::of(id);
    const SLOT: i64 = 2_500;
    let last = now.div_euclid(SLOT);
    (last - 60_000 / SLOT..=last)
        .filter(|k| unit(sim.seed ^ 31, *k) > 0.55)
        .map(|k| {
            let t = k * SLOT + (unit(sim.seed ^ 32, k) * SLOT as f64) as i64;
            let falling = sim.raw(t) < sim.raw(t - 60_000);
            let long = unit(sim.seed ^ 33, k) < if falling { 0.85 } else { 0.15 };
            let trade = sim.trade(t, k, sim.volume / 40.0);
            Liq { t, price: trade.price, qty: trade.qty, long }
        })
        .filter(|l| l.t <= now)
        .collect()
}

/// Of a bar's volume, what takers bought.
pub fn taker_share(id: &MarketId, b: &Bar) -> f64 {
    let lean = (b.c - b.o) / (b.h - b.l).max(f64::MIN_POSITIVE);
    0.5 + 0.15 * lean + 0.1 * (unit(seed_of(&id.to_string()) ^ 34, b.t) - 0.5)
}

/// Enough trades in each bar to fill a footprint.
pub fn tape(id: &MarketId, iv: Interval, start: i64, now: i64) -> Vec<Trade> {
    let sim = Sim::of(id);
    let per = 240;
    let step = (iv.ms() / per).max(1);
    (start / step..=now / step)
        .map(|k| sim.trade(k * step, k, sim.volume * step as f64 / MIN as f64))
        .filter(|t| t.t >= start && t.t <= now)
        .collect()
}

pub fn perp(id: &MarketId) -> Perp {
    let now = now_ms();
    let sim = Sim::of(id);
    let price = sim.raw(now);
    let oi = open_interest_at(&sim, now);
    Perp {
        id: id.to_string(),
        mark: Some(sim.round(price)),
        index: Some(sim.round(price * (1.0 - 0.0004 * noise(sim.seed ^ 21, now, HOUR)))),
        funding_rate: Some((0.0001 * (0.5 + noise(sim.seed ^ 22, now, 2 * DAY)) * 1e8).round() / 1e8),
        next_funding: Some((now / (8 * HOUR) + 1) * 8 * HOUR),
        open_interest: Some(oi),
        open_interest_value: Some((oi * price).round()),
    }
}

fn open_interest_at(sim: &Sim, t: i64) -> f64 {
    (sim.volume * 700.0 * (1.0 + 0.3 * noise(sim.seed ^ 23, t, 5 * DAY) + 0.05 * noise(sim.seed ^ 24, t, 3 * HOUR))).round()
}

pub fn open_interest(id: &MarketId, iv: Interval, limit: usize) -> (String, Vec<OiPoint>) {
    let sim = Sim::of(id);
    let step = iv.ms().max(5 * MIN);
    let iv = if iv.ms() < 5 * MIN { "5m".to_string() } else { iv.to_string() };
    let last = now_ms() / step;
    let points = (last - limit as i64 + 1..=last)
        .map(|k| {
            let oi = open_interest_at(&sim, k * step);
            (k * step, Some(oi), Some((oi * sim.raw(k * step)).round()))
        })
        .collect();
    (iv, points)
}

/// Any pair at all, to ask for its book or its tape.
pub fn listing(id: &MarketId) -> Listing {
    let (base, quote) = split_pair(&id.code).unwrap_or((&id.code, "USDT"));
    Listing { native: id.code.clone(), code: id.code.clone(), base: base.into(), quote: quote.into(), tick: Sim::of(id).tick, size: 1.0 }
}

/// A stock's price before the open or after the close, and the close it moves
/// from; none while the regular session runs.
pub fn extended(id: &MarketId, now: i64) -> Option<(&'static str, f64, f64, i64)> {
    let sim = Sim::of(id);
    let spec = sim.spec.as_ref()?;
    let (long, _) = last_session(&Session::Ext.hours(spec.clone()), now);
    let ((open, close), _) = last_session(spec, now);
    if now >= open && now < close {
        return None;
    }
    // Its long session has begun and the regular one hasn't: this morning.
    if long.0 > open {
        return Some(("pre", sim.price(now), sim.price(close), now));
    }
    let at = now.min(long.1 - MIN);
    Some(("post", sim.price(at), sim.price(close), at))
}

/// Headlines that could be of any market: title, publisher, hours ago.
pub fn news(id: &MarketId, now: i64) -> Vec<(String, &'static str, String, i64)> {
    let name = id.label();
    let hour = now.div_euclid(HOUR) * HOUR;
    [
        (format!("{name} steadies as traders wait for the next move"), "Simulated Wire", 1),
        (format!("What to watch in {name} this week"), "Offline Journal", 5),
        (format!("{name}: volume picks up after a quiet session"), "Simulated Wire", 26),
        ("Markets wrap: a calm day across assets".to_string(), "Offline Journal", 49),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (title, publisher, ago))| (title, publisher, format!("https://example.com/news/{}", i + 1), hour - ago * HOUR))
    .collect()
}

pub fn listings(perp: bool) -> Vec<Listing> {
    let quotes: &[&str] = if perp { &["USDT"] } else { &["USDT", "USDC", "BTC"] };
    COINS
        .iter()
        .flat_map(|(base, _, _)| quotes.iter().map(move |q| (*base, *q)))
        .filter(|(b, q)| b != q)
        .map(|(base, quote)| {
            let code = format!("{base}{quote}");
            let id = MarketId { ex: "BINANCE", code: code.clone(), perp };
            Listing { native: code.clone(), code, base: base.into(), quote: quote.into(), tick: Sim::of(&id).tick, size: 1.0 }
        })
        .collect()
}

/// Names of the best known coins, which exchanges list by code only.
pub fn coin_names() -> impl Iterator<Item = (&'static str, &'static str)> {
    COINS.iter().map(|c| (c.0, c.1))
}

/// Every market Yahoo would be searched for: id, name, type.
pub fn stocks() -> impl Iterator<Item = (MarketId, String, Kind)> {
    let us = |t: &str| if t.contains('.') { "" } else { "NMS" };
    let currencies = OTHERS.iter().filter(|o| o.0.ends_with("=X")).map(|o| {
        let id = from_yahoo(o.0, "", "");
        let name = format!("{}/{}", &id.code[..3], &id.code[3..]);
        (id, name, Kind::Forex)
    });
    STOCKS.iter().map(move |s| (from_yahoo(s.0, us(s.0), "EQUITY"), s.1.to_string(), Kind::Stock)).chain(currencies).chain(catalog())
}

pub fn options(currency: &str) -> Vec<Contract> {
    let id = MarketId { ex: "BINANCE", code: format!("{currency}USDT"), perp: false };
    let sim = Sim::of(&id);
    let now = now_ms();
    let spot = sim.raw(now);
    let step = [1000.0, 50.0][usize::from(spot < 10_000.0)];
    let mid = (spot / step).round();
    let mut out = Vec::new();
    for (e, days) in [1i64, 3, 10, 31, 90, 180].into_iter().enumerate() {
        let expiry = (now / DAY + days) * DAY + 8 * HOUR;
        for k in -20i64..=20 {
            let strike = (mid + k as f64) * step;
            for call in [true, false] {
                let i = (strike as i64) * 64 + e as i64 * 2 + i64::from(call);
                // Calls sit above the price and puts below, round strikes most.
                let side = if call == (k > 0) { 1.0 } else { 0.35 };
                let round = if strike % (step * 5.0) == 0.0 { 3.0 } else { 1.0 };
                let oi = (900.0 * side * round * unit(sim.seed ^ 31, i) / (1.0 + e as f64 * 0.4)).round();
                let iv = 0.42 + 0.0006 * (k * k) as f64 + 0.01 * e as f64;
                out.push(Contract { strike, expiry, call, oi, iv, underlying: spot * (1.0 + 0.001 * e as f64), index: Some(spot) });
            }
        }
    }
    out
}

pub fn heatmap(board: &str) -> Value {
    let now = now_ms();
    let first_of_year = midnight(chrono_tz::Tz::UTC, NaiveDate::from_ymd_opt(local_date(chrono_tz::Tz::UTC, now).year(), 1, 1).unwrap_or_default());
    let item = |id: MarketId, code: &str, name: &str, sector: Option<&str>, units: f64| {
        let q = quote(&id, now).expect("simulated quote");
        let sim = Sim::of(&id);
        let ratio = |s: u64, from: f64, to: f64| (from + unit(sim.seed ^ s, 0) * (to - from)).round();
        let stock = sector.is_some();
        json!({
            "id": id.to_string(), "code": code, "name": name, "sector": sector, "price": q.price,
            "change_pct": q.change_pct, "cap": (q.price * units).round(), "value_traded": q.volume.map(|v| (v * q.price).round()),
            "volume": q.volume, "pe": stock.then(|| ratio(41, 6.0, 45.0)), "pb": stock.then(|| ratio(42, 1.0, 12.0)),
            "ytd_pct": stock.then(|| (q.price / sim.price(first_of_year) - 1.0) * 100.0),
        })
    };
    let mut items: Vec<Value> = if board == "crypto" {
        COINS
            .iter()
            .map(|(c, name, price)| {
                let id = MarketId { ex: "BINANCE", code: format!("{c}USDT"), perp: false };
                item(id, c, name, None, 9e11 / price / 10f64.powf(unit(seed_of(c), 3) * 2.5))
            })
            .collect()
    } else {
        let here = |t: &str| match board {
            "us" => !t.contains('.'),
            "idx" => t.ends_with(".JK"),
            "hk" => t.ends_with(".HK"),
            "cn" => t.ends_with(".SS") || t.ends_with(".SZ"),
            "jp" => t.ends_with(".T"),
            "in" => t.ends_with(".NS"),
            "uk" => t.ends_with(".L"),
            _ => t.ends_with(".DE"),
        };
        STOCKS
            .iter()
            .filter(|s| here(s.0))
            .map(|(t, name, sector, _, shares)| {
                let id = from_yahoo(t, if t.contains('.') { "" } else { "NMS" }, "EQUITY");
                let code = id.code.clone();
                item(id, &code, name, Some(sector), *shares)
            })
            .collect()
    };
    items.sort_by(|a, b| b["cap"].as_f64().unwrap_or(0.0).total_cmp(&a["cap"].as_f64().unwrap_or(0.0)));
    json!({ "board": board, "ts": now, "source": "mock", "items": items })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_798_400_000_000; // Sunday 27 December 2026

    fn iv(k: &str) -> Interval {
        Interval::parse(k).unwrap()
    }

    #[test]
    fn every_size_of_bar_agrees() {
        let id = MarketId::parse("BINANCE:BTCUSDT").unwrap();
        let hours = page_at(&id, iv("1h"), Session::Usual, NOW - DAY, 24, NOW).bars;
        let minutes = page_at(&id, iv("1m"), Session::Usual, NOW - DAY, 3000, NOW).bars;
        for h in &hours {
            let first = minutes.iter().find(|m| m.t == h.t).unwrap();
            assert_eq!(first.o, h.o);
        }
        assert_eq!(page_at(&id, iv("1h"), Session::Usual, NOW - DAY, 24, NOW + 9 * DAY).bars, hours, "the past doesn't change");
    }

    #[test]
    fn stocks_keep_their_hours() {
        let id = MarketId::parse("US:AAPL").unwrap();
        let bars = page_at(&id, iv("1h"), Session::Usual, NOW, 14, NOW).bars;
        assert_eq!(bars.len(), 14);
        // Friday's session: 14:30 to 21:00 UTC, seven bars, the last a half.
        assert_eq!(bars[13].t, NOW.div_euclid(DAY) * DAY - 2 * DAY + 20 * HOUR + 30 * MIN);
        assert_eq!(bars[7].t, NOW.div_euclid(DAY) * DAY - 2 * DAY + 14 * HOUR + 30 * MIN);
        let q = quote(&id, NOW).unwrap();
        assert_eq!(q.price, bars[13].c);
        assert_eq!(q.prev_close, Some(bars[6].c));
    }

    #[test]
    fn bars_are_sound_everywhere() {
        for (raw, k) in [
            ("OKX:PEPEUSDT.P", "1m"), ("GATE:NOSUCHUSDT", "5m"), ("IDX:BBCA", "1d"), ("FX:USDIDR", "1h"), ("CME:ES", "1h"),
            ("CME:ES", "1d"), ("TVC:DXY", "1w"), ("YAHOO:^OVX", "1M"), ("TSE:7203", "15m"), ("MEXC:ETHBTC", "1M"),
        ] {
            let id = MarketId::parse(raw).unwrap();
            let bars = page_at(&id, iv(k), Session::Usual, NOW, 60, NOW).bars;
            assert_eq!(bars.len(), 60, "{raw} {k}");
            assert!(bars.windows(2).all(|w| w[0].t < w[1].t), "{raw} {k} out of order");
            for b in &bars {
                assert!(b.sound() && b.l <= b.o.min(b.c) && b.h >= b.o.max(b.c) && b.l > 0.0 && b.t <= NOW, "{raw} {k} {b:?}");
            }
        }
    }

    #[test]
    fn books_do_not_cross() {
        let d = depth(&MarketId::parse("BINANCE:BTCUSDT").unwrap(), 50);
        assert_eq!((d.bids.len(), d.asks.len()), (50, 50));
        assert!(d.bids[0][0] < d.asks[0][0]);
        assert!(d.bids.windows(2).all(|w| w[0][0] > w[1][0]) && d.asks.windows(2).all(|w| w[0][0] < w[1][0]));
    }

    #[test]
    fn liquidations_repeat_for_the_same_moment() {
        let id = MarketId::parse("BINANCE:BTCUSDT.P").unwrap();
        let (a, b) = (liqs(&id, NOW), liqs(&id, NOW + 1000));
        assert!(a.len() > 3 && b.iter().filter(|l| l.t <= NOW).all(|l| a.contains(l)));
        assert!(a.iter().all(|l| l.price > 0.0 && l.qty > 0.0 && l.t <= NOW));
    }

    #[test]
    fn extended_hours_are_around_the_regular_ones() {
        let id = MarketId::parse("US:AAPL").unwrap();
        let day = NOW.div_euclid(DAY) * DAY + DAY; // Monday the 28th; New York is 5 hours behind
        let at = |h: i64, m: i64| extended(&id, day + (h + 5) * HOUR + m * MIN);
        let close = quote(&id, NOW).unwrap().price; // Friday's
        let (session, price, base, ts) = at(8, 0).unwrap();
        assert_eq!((session, base, ts), ("pre", close, day + 13 * HOUR));
        assert_eq!(price, Sim::of(&id).price(ts));
        assert!(at(9, 30).is_none() && at(15, 59).is_none());
        let (session, _, base, ts) = at(17, 0).unwrap();
        assert_eq!((session, ts), ("post", day + 22 * HOUR));
        assert_eq!(base, quote(&id, day + 21 * HOUR).unwrap().price);
        // At night and on a Sunday: the last there was.
        assert_eq!(at(22, 0).unwrap().3, day + 24 * HOUR + 59 * MIN);
        assert_eq!(extended(&id, NOW).unwrap().0, "post");
    }

    #[test]
    fn trades_repeat_for_the_same_moment() {
        let id = MarketId::parse("BINANCE:BTCUSDT").unwrap();
        let (a, b) = (trades(&id, NOW), trades(&id, NOW + 1000));
        let shared: Vec<&Trade> = b.iter().filter(|t| t.t <= NOW).collect();
        assert!(!shared.is_empty() && shared.iter().all(|t| a.contains(t)));
    }
}
