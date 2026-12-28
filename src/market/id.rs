//! Market ids (`EXCHANGE:CODE`) and what each names upstream.

use chrono_tz::Tz;
use serde::Serialize;

use super::interval::Clock;
use super::MarketError;

/// The crypto exchanges, in the order search shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Crypto {
    Binance,
    Bybit,
    Okx,
    Gate,
    Mexc,
    Bitget,
}

pub const CRYPTO: [Crypto; 6] =
    [Crypto::Binance, Crypto::Bybit, Crypto::Okx, Crypto::Gate, Crypto::Mexc, Crypto::Bitget];

impl Crypto {
    pub fn prefix(self) -> &'static str {
        match self {
            Crypto::Binance => "BINANCE",
            Crypto::Bybit => "BYBIT",
            Crypto::Okx => "OKX",
            Crypto::Gate => "GATE",
            Crypto::Mexc => "MEXC",
            Crypto::Bitget => "BITGET",
        }
    }

    pub fn has_perps(self) -> bool {
        self != Crypto::Mexc
    }

    /// Has a WebSocket here; the others are asked every few seconds.
    pub fn pushes(self) -> bool {
        matches!(self, Crypto::Binance | Crypto::Bybit | Crypto::Okx)
    }

    fn of(prefix: &str) -> Option<Self> {
        CRYPTO.into_iter().find(|c| c.prefix() == prefix)
    }
}

/// An exchange Yahoo serves by a suffix on the ticker.
pub struct Venue {
    pub prefix: &'static str,
    pub suffix: &'static str,
    pub tz: Tz,
    /// Minutes after midnight on its clock.
    pub opens: i64,
    pub closes: i64,
    /// How late Yahoo shows it.
    pub delay_secs: u32,
    pub currency: &'static str,
}

const fn hm(h: i64, m: i64) -> i64 {
    h * 60 + m
}

#[allow(clippy::too_many_arguments)] // one line of the table below
const fn venue(
    prefix: &'static str,
    suffix: &'static str,
    tz: Tz,
    opens: i64,
    closes: i64,
    delay_min: u32,
    currency: &'static str,
) -> Venue {
    Venue { prefix, suffix, tz, opens, closes, delay_secs: delay_min * 60, currency }
}

/// Every exchange by suffix. Where two share a name on TradingView (KRX has
/// KOSPI and KOSDAQ), each keeps a prefix of its own, so one id is one market.
#[rustfmt::skip]
pub static VENUES: &[Venue] = &[
    venue("US", "", Tz::America__New_York, hm(9, 30), hm(16, 0), 0, "USD"), // US
    venue("IDX", ".JK", Tz::Asia__Jakarta, hm(9, 0), hm(16, 15), 10, "IDR"), // Indonesia Stock Exchange
    venue("HKEX", ".HK", Tz::Asia__Hong_Kong, hm(9, 30), hm(16, 0), 15, "HKD"), // Hong Kong
    venue("SSE", ".SS", Tz::Asia__Shanghai, hm(9, 30), hm(15, 0), 30, "CNY"), // Shanghai
    venue("SZSE", ".SZ", Tz::Asia__Shanghai, hm(9, 30), hm(15, 0), 30, "CNY"), // Shenzhen
    venue("KRX", ".KS", Tz::Asia__Seoul, hm(9, 0), hm(15, 30), 20, "KRW"), // Korea (KOSPI)
    venue("KOSDAQ", ".KQ", Tz::Asia__Seoul, hm(9, 0), hm(15, 30), 20, "KRW"), // Korea (KOSDAQ)
    venue("TSE", ".T", Tz::Asia__Tokyo, hm(9, 0), hm(15, 30), 20, "JPY"), // Tokyo
    venue("TWSE", ".TW", Tz::Asia__Taipei, hm(9, 0), hm(13, 30), 20, "TWD"), // Taiwan
    venue("TPEX", ".TWO", Tz::Asia__Taipei, hm(9, 0), hm(13, 30), 20, "TWD"), // Taipei Exchange
    venue("NSE", ".NS", Tz::Asia__Kolkata, hm(9, 15), hm(15, 30), 0, "INR"), // India NSE
    venue("BSE", ".BO", Tz::Asia__Kolkata, hm(9, 15), hm(15, 30), 15, "INR"), // India BSE
    venue("SGX", ".SI", Tz::Asia__Singapore, hm(9, 0), hm(17, 0), 10, "SGD"), // Singapore
    venue("MYX", ".KL", Tz::Asia__Kuala_Lumpur, hm(9, 0), hm(17, 0), 15, "MYR"), // Bursa Malaysia
    venue("SET", ".BK", Tz::Asia__Bangkok, hm(10, 0), hm(16, 30), 15, "THB"), // Thailand
    venue("HOSE", ".VN", Tz::Asia__Ho_Chi_Minh, hm(9, 0), hm(15, 0), 15, "VND"), // Vietnam
    venue("ASX", ".AX", Tz::Australia__Sydney, hm(10, 0), hm(16, 0), 20, "AUD"), // Australia
    venue("NZX", ".NZ", Tz::Pacific__Auckland, hm(10, 0), hm(16, 45), 20, "NZD"), // New Zealand
    venue("LSE", ".L", Tz::Europe__London, hm(8, 0), hm(16, 30), 15, "GBp"), // London
    venue("XETR", ".DE", Tz::Europe__Berlin, hm(9, 0), hm(17, 30), 15, "EUR"), // Xetra
    venue("FWB", ".F", Tz::Europe__Berlin, hm(8, 0), hm(22, 0), 15, "EUR"), // Frankfurt
    venue("EURONEXT", ".PA", Tz::Europe__Paris, hm(9, 0), hm(17, 30), 15, "EUR"), // Euronext Paris
    venue("XAMS", ".AS", Tz::Europe__Amsterdam, hm(9, 0), hm(17, 30), 15, "EUR"), // Euronext Amsterdam
    venue("XBRU", ".BR", Tz::Europe__Brussels, hm(9, 0), hm(17, 30), 15, "EUR"), // Euronext Brussels
    venue("XLIS", ".LS", Tz::Europe__Lisbon, hm(8, 0), hm(16, 30), 15, "EUR"), // Euronext Lisbon
    venue("XDUB", ".IR", Tz::Europe__Dublin, hm(8, 0), hm(16, 30), 15, "EUR"), // Euronext Dublin
    venue("XOSL", ".OL", Tz::Europe__Oslo, hm(9, 0), hm(16, 20), 15, "NOK"), // Oslo
    venue("OMXSTO", ".ST", Tz::Europe__Stockholm, hm(9, 0), hm(17, 30), 15, "SEK"), // Stockholm
    venue("OMXCOP", ".CO", Tz::Europe__Copenhagen, hm(9, 0), hm(17, 0), 15, "DKK"), // Copenhagen
    venue("OMXHEX", ".HE", Tz::Europe__Helsinki, hm(10, 0), hm(18, 30), 15, "EUR"), // Helsinki
    venue("SIX", ".SW", Tz::Europe__Zurich, hm(9, 0), hm(17, 30), 15, "CHF"), // SIX Swiss
    venue("MIL", ".MI", Tz::Europe__Rome, hm(9, 0), hm(17, 30), 15, "EUR"), // Borsa Italiana
    venue("BME", ".MC", Tz::Europe__Madrid, hm(9, 0), hm(17, 30), 15, "EUR"), // Madrid
    venue("VIE", ".VI", Tz::Europe__Vienna, hm(9, 0), hm(17, 30), 15, "EUR"), // Vienna
    venue("GPW", ".WA", Tz::Europe__Warsaw, hm(9, 0), hm(17, 5), 15, "PLN"), // Warsaw
    venue("ATHEX", ".AT", Tz::Europe__Athens, hm(10, 30), hm(17, 20), 15, "EUR"), // Athens
    venue("BVB", ".RO", Tz::Europe__Bucharest, hm(10, 0), hm(18, 0), 15, "RON"), // Bucharest
    venue("BIST", ".IS", Tz::Europe__Istanbul, hm(10, 0), hm(18, 0), 15, "TRY"), // Istanbul
    venue("TADAWUL", ".SR", Tz::Asia__Riyadh, hm(10, 0), hm(15, 0), 15, "SAR"), // Saudi Exchange
    venue("TASE", ".TA", Tz::Asia__Jerusalem, hm(9, 59), hm(17, 25), 20, "ILA"), // Tel Aviv
    venue("JSE", ".JO", Tz::Africa__Johannesburg, hm(9, 0), hm(17, 0), 15, "ZAc"), // Johannesburg
    venue("TSX", ".TO", Tz::America__Toronto, hm(9, 30), hm(16, 0), 15, "CAD"), // Toronto
    venue("TSXV", ".V", Tz::America__Toronto, hm(9, 30), hm(16, 0), 15, "CAD"), // TSX Venture
    venue("BMFBOVESPA", ".SA", Tz::America__Sao_Paulo, hm(10, 0), hm(17, 0), 15, "BRL"), // B3 Brazil
    venue("BMV", ".MX", Tz::America__Mexico_City, hm(8, 30), hm(15, 0), 20, "MXN"), // Mexico
];

pub fn venue_of(prefix: &str) -> Option<&'static Venue> {
    VENUES.iter().find(|v| v.prefix == prefix)
}

/// An index: its id, Yahoo's ticker, and the venue whose hours it keeps.
struct Index {
    ex: &'static str,
    code: &'static str,
    ticker: &'static str,
    name: &'static str,
    hours: &'static str,
}

const fn index(
    ex: &'static str,
    code: &'static str,
    ticker: &'static str,
    name: &'static str,
    hours: &'static str,
) -> Index {
    Index { ex, code, ticker, name, hours }
}

/// The first id of a ticker is the one search answers with.
#[rustfmt::skip]
static INDICES: &[Index] = &[
    index("IDX", "COMPOSITE", "^JKSE", "IHSG (Jakarta Composite)", "IDX"),
    index("IDX", "LQ45", "^JKLQ45", "LQ45", "IDX"),
    index("US", "SPX", "^GSPC", "S&P 500", "US"),
    index("US", "NDX", "^NDX", "Nasdaq 100", "US"),
    index("US", "IXIC", "^IXIC", "Nasdaq Composite", "US"),
    index("US", "DJI", "^DJI", "Dow Jones Industrial Average", "US"),
    index("US", "RUT", "^RUT", "Russell 2000", "US"),
    index("CBOE", "VIX", "^VIX", "Volatility Index", "CBOE"),
    index("CBOE", "VVIX", "^VVIX", "VIX of VIX", "CBOE"),
    index("CBOE", "SKEW", "^SKEW", "Skew Index", "US"),
    index("TVC", "DXY", "DX-Y.NYB", "US Dollar Index", "DXY"),
    index("TVC", "NI225", "^N225", "Nikkei 225", "TSE"),
    index("TVC", "UKX", "^FTSE", "FTSE 100", "LSE"),
    index("TVC", "SPX", "^GSPC", "S&P 500", "US"),
    index("TVC", "NDX", "^NDX", "Nasdaq 100", "US"),
    index("TVC", "IXIC", "^IXIC", "Nasdaq Composite", "US"),
    index("TVC", "DJI", "^DJI", "Dow Jones Industrial Average", "US"),
    index("TVC", "RUT", "^RUT", "Russell 2000", "US"),
    index("TVC", "VIX", "^VIX", "Volatility Index", "CBOE"),
    index("TVC", "HSI", "^HSI", "Hang Seng", "HKEX"),
    index("TVC", "KOSPI", "^KS11", "KOSPI", "KRX"),
    index("TVC", "DAX", "^GDAXI", "DAX", "XETR"),
    index("TVC", "SX5E", "^STOXX50E", "Euro Stoxx 50", "XETR"),
    index("TVC", "US03MY", "^IRX", "US 13-week yield", "US"),
    index("TVC", "US05Y", "^FVX", "US 5-year yield", "US"),
    index("TVC", "US10Y", "^TNX", "US 10-year yield", "US"),
    index("TVC", "US30Y", "^TYX", "US 30-year yield", "US"),
    index("HKEX", "HSI", "^HSI", "Hang Seng", "HKEX"),
    index("HKEX", "HSCEI", "^HSCE", "Hang Seng China Enterprises", "HKEX"),
    index("HKEX", "HSTECH", "HSTECH.HK", "Hang Seng Tech", "HKEX"),
    index("KRX", "KOSPI", "^KS11", "KOSPI", "KRX"),
    index("KOSDAQ", "KOSDAQ", "^KQ11", "KOSDAQ Composite", "KOSDAQ"),
    index("TWSE", "TAIEX", "^TWII", "TAIEX", "TWSE"),
    index("NSE", "NIFTY", "^NSEI", "Nifty 50", "NSE"),
    index("NSE", "BANKNIFTY", "^NSEBANK", "Bank Nifty", "NSE"),
    index("BSE", "SENSEX", "^BSESN", "Sensex", "BSE"),
    index("SGX", "STI", "^STI", "Straits Times", "SGX"),
    index("MYX", "KLCI", "^KLSE", "FTSE Bursa Malaysia KLCI", "MYX"),
    index("ASX", "XJO", "^AXJO", "S&P/ASX 200", "ASX"),
    index("XETR", "DAX", "^GDAXI", "DAX", "XETR"),
    index("EURONEXT", "PX1", "^FCHI", "CAC 40", "EURONEXT"),
    index("XAMS", "AEX", "^AEX", "AEX", "XAMS"),
    index("SIX", "SMI", "^SSMI", "Swiss Market Index", "SIX"),
    index("BME", "IBC", "^IBEX", "IBEX 35", "BME"),
    index("MIL", "FTSEMIB", "FTSEMIB.MI", "FTSE MIB", "MIL"),
    index("TADAWUL", "TASI", "^TASI.SR", "Tadawul All Share", "TADAWUL"),
    index("BMFBOVESPA", "IBOV", "^BVSP", "Ibovespa", "BMFBOVESPA"),
    index("TSX", "TSX", "^GSPTSE", "S&P/TSX Composite", "TSX"),
];

/// A future by the name the API gives it, Yahoo's ticker and price step.
struct Future {
    code: &'static str,
    ticker: &'static str,
    name: &'static str,
    tick: f64,
}

const fn future(code: &'static str, ticker: &'static str, name: &'static str, tick: f64) -> Future {
    Future { code, ticker, name, tick }
}

/// Commodities by the logical tickers the Home page uses already. Yahoo has
/// no spot metals: the front month stands in, as in `sources::yahoo`.
#[rustfmt::skip]
static COMMODITIES: &[Future] = &[
    future("XAUUSD", "GC=F", "Gold", 0.1),
    future("XAGUSD", "SI=F", "Silver", 0.005),
    future("XPTUSD", "PL=F", "Platinum", 0.1),
    future("XPDUSD", "PA=F", "Palladium", 0.5),
    future("WTIUSD", "CL=F", "Crude Oil (WTI)", 0.01),
    future("BRENTUSD", "BZ=F", "Brent Crude", 0.01),
    future("NATGAS", "NG=F", "Natural Gas", 0.001),
    future("COPPER", "HG=F", "Copper", 0.0005),
];

#[rustfmt::skip]
static CME: &[Future] = &[
    future("ES", "ES=F", "E-mini S&P 500", 0.25),
    future("NQ", "NQ=F", "E-mini Nasdaq 100", 0.25),
    future("YM", "YM=F", "E-mini Dow", 1.0),
    future("RTY", "RTY=F", "E-mini Russell 2000", 0.1),
    future("MES", "MES=F", "Micro E-mini S&P 500", 0.25),
    future("MNQ", "MNQ=F", "Micro E-mini Nasdaq 100", 0.25),
    future("MYM", "MYM=F", "Micro E-mini Dow", 1.0),
    future("M2K", "M2K=F", "Micro E-mini Russell 2000", 0.1),
    future("GC", "GC=F", "Gold", 0.1),
    future("MGC", "MGC=F", "Micro Gold", 0.1),
    future("SI", "SI=F", "Silver", 0.005),
    future("CL", "CL=F", "Crude Oil (WTI)", 0.01),
    future("MCL", "MCL=F", "Micro Crude Oil", 0.01),
    future("NG", "NG=F", "Natural Gas", 0.001),
    future("HG", "HG=F", "Copper", 0.0005),
    future("ZN", "ZN=F", "10-Year T-Note", 0.015625),
    future("ZB", "ZB=F", "30-Year T-Bond", 0.03125),
    future("6E", "6E=F", "Euro FX", 0.00005),
    future("6J", "6J=F", "Japanese Yen", 0.0000005),
    future("BTC", "BTC=F", "Bitcoin Futures", 5.0),
    future("ETH", "ETH=F", "Ether Futures", 0.5),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Crypto,
    Perp,
    Stock,
    Etf,
    Fund,
    Index,
    Forex,
    Commodity,
    Future,
}

/// One market, checked: its parts are safe to put (encoded) in a URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MarketId {
    pub ex: &'static str,
    /// Without the `.P` of a perpetual.
    pub code: String,
    pub perp: bool,
}

impl std::fmt::Display for MarketId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}{}", self.ex, self.code, if self.perp { ".P" } else { "" })
    }
}

/// What a Yahoo-served id is upstream.
#[derive(Clone, Debug, PartialEq)]
pub struct YahooSpec {
    pub ticker: String,
    pub kind: Kind,
    pub name: Option<String>,
    pub tz: Tz,
    pub opens: i64,
    pub closes: i64,
    /// The session opens the evening before its day (futures).
    pub eve: bool,
    pub delay_secs: u32,
    pub currency: String,
    pub tick: Option<f64>,
    /// Nothing is known of its hours: they are read from Yahoo's answer.
    pub unknown: bool,
}

impl YahooSpec {
    pub fn clock(&self) -> Clock {
        Clock::Session { tz: self.tz, opens: self.opens, eve: self.eve }
    }

    pub fn forex(&self) -> bool {
        self.kind == Kind::Forex
    }

    /// Minutes it trades in a day.
    pub fn minutes(&self) -> i64 {
        let m = self.closes - self.opens;
        if m <= 0 {
            m + 1440
        } else {
            m
        }
    }
}

const YAHOO_ONLY: [&str; 6] = ["FX", "CMD", "CME", "CBOE", "TVC", "YAHOO"];

/// Other sites' names for the same exchange.
fn alias(prefix: &str) -> &str {
    match prefix {
        "NASDAQ" | "NYSE" | "AMEX" | "NYSEARCA" | "ARCA" | "BATS" => "US",
        "GATEIO" => "GATE",
        "OANDA" | "FX_IDC" | "FOREX" => "FX",
        "CME_MINI" | "COMEX" | "NYMEX" | "CBOT" | "CBOT_MINI" => "CME",
        "XPAR" => "EURONEXT",
        "XLON" => "LSE",
        other => other,
    }
}

fn plain(code: &str, extra: &str, most: usize) -> bool {
    !code.is_empty()
        && code.len() <= most
        && code.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || extra.as_bytes().contains(&b))
}

impl MarketId {
    pub fn parse(raw: &str) -> Result<Self, MarketError> {
        let bad = || MarketError::Bad(format!("bad market id {:?}", raw.chars().take(48).collect::<String>()));
        if raw.len() > 64 {
            return Err(bad());
        }
        let upper = raw.trim().to_ascii_uppercase();
        let (prefix, code) = upper.split_once(':').ok_or_else(bad)?;
        let prefix = alias(prefix);
        if let Some(c) = Crypto::of(prefix) {
            let (code, perp) = match code.strip_suffix(".P") {
                Some(c) => (c, true),
                None => (code, false),
            };
            // Gate writes BTC_USDT and OKX BTC-USDT for BTCUSDT.
            let code = code.replace(['_', '-'], "");
            if !plain(&code, "", 32) {
                return Err(bad());
            }
            if perp && !c.has_perps() {
                return Err(MarketError::Unsupported(format!("{prefix} perpetuals are not served")));
            }
            return Ok(Self { ex: c.prefix(), code, perp });
        }
        let known = venue_of(prefix).map(|v| v.prefix).or_else(|| YAHOO_ONLY.into_iter().find(|p| *p == prefix));
        let ex = known.ok_or_else(|| MarketError::Bad(format!("unknown exchange {prefix:?}")))?;
        let code = match ex {
            "YAHOO" => code.to_string(),
            "CME" => code.trim_end_matches("=F").trim_end_matches("1!").to_string(),
            "HKEX" if code.bytes().all(|b| b.is_ascii_digit()) => {
                format!("{:0>4}", code.trim_start_matches('0'))
            }
            "CMD" => code.replace('/', ""),
            "FX" => code.replace(['/', '_'], ""),
            _ => code.replace('.', "-"), // a share class: BRK.B is Yahoo's BRK-B
        };
        let id = Self { ex, code, perp: false };
        let fits = match ex {
            "YAHOO" => plain(&id.code, ".^=&-", 24),
            "FX" => id.code.len() == 6 && id.code.bytes().all(|b| b.is_ascii_uppercase()),
            "CMD" => plain(&id.code, "=", 12),
            "CBOE" | "TVC" | "CME" => plain(&id.code, "", 12),
            _ => plain(&id.code, "&-", 20),
        };
        if !fits {
            return Err(bad());
        }
        if id.crypto().is_none() && id.yahoo().is_none() {
            return Err(MarketError::Missing(format!("no market {id}")));
        }
        Ok(id)
    }

    /// The market a symbol of the first pages and of the paper account names
    /// (`BTCUSDT` in `crypto`, `BBCA.JK` in `idx`). The frontend's
    /// `marketIdOf` has the same rules, and the two must stay the same: an
    /// order set on the chart is judged by the price the chart shows.
    pub fn of_account(symbol: &str, group: &str) -> Result<Self, MarketError> {
        let s = symbol.trim().to_uppercase();
        if s.contains(':') {
            return Self::parse(&s);
        }
        let id = match (s.strip_suffix(".JK"), group) {
            _ if s == "^JKSE" => "IDX:COMPOSITE".to_string(),
            (Some(code), _) => format!("IDX:{code}"),
            (_, "crypto") => format!("BINANCE:{s}"),
            (_, "commodity") => format!("CMD:{s}"),
            (_, "forex") => format!("FX:{}", s.replacen('/', "", 1)),
            _ if s.starts_with('^') || s.contains(['.', '=']) => format!("YAHOO:{s}"),
            _ => format!("US:{s}"),
        };
        Self::parse(&id)
    }

    pub fn crypto(&self) -> Option<Crypto> {
        Crypto::of(self.ex)
    }

    /// The code as it reads: `BTCUSDT.P`.
    pub fn label(&self) -> String {
        format!("{}{}", self.code, if self.perp { ".P" } else { "" })
    }

    /// What Yahoo calls this market and when it trades; none for crypto.
    pub fn yahoo(&self) -> Option<YahooSpec> {
        if self.crypto().is_some() {
            return None;
        }
        if let Some(i) = INDICES.iter().find(|i| i.ex == self.ex && i.code == self.code) {
            return Some(index_spec(i));
        }
        match self.ex {
            "FX" => {
                let quote = &self.code[3..];
                let tick = match quote {
                    "JPY" | "HUF" | "THB" => 0.001,
                    "IDR" | "KRW" | "VND" => 0.1,
                    _ => 0.00001,
                };
                Some(YahooSpec {
                    ticker: format!("{}=X", self.code),
                    kind: Kind::Forex,
                    name: Some(format!("{}/{}", &self.code[..3], quote)),
                    tz: Tz::Europe__London,
                    opens: 0,
                    closes: 1440,
                    eve: false,
                    delay_secs: 0,
                    currency: quote.to_string(),
                    tick: Some(tick),
                    unknown: false,
                })
            }
            "CMD" => {
                if let Some(f) = COMMODITIES.iter().find(|f| f.code == self.code) {
                    return Some(future_spec(f.ticker, Some(f.name), Some(f.tick), Kind::Commodity));
                }
                let root = self.code.strip_suffix("=F")?;
                plain(root, "", 6).then(|| future_spec(&self.code, None, None, Kind::Commodity))
            }
            "CME" => {
                let f = CME.iter().find(|f| f.code == self.code);
                plain(&self.code, "", 4).then(|| {
                    future_spec(&format!("{}=F", self.code), f.map(|f| f.name), f.map(|f| f.tick), Kind::Future)
                })
            }
            // Any other index of Cboe's by its own ticker (^OVX, ^GVZ).
            "CBOE" => Some(YahooSpec {
                ticker: format!("^{}", self.code),
                kind: Kind::Index,
                ..venue_spec(venue_of("US")?, "")
            }),
            "TVC" => None,
            "YAHOO" => {
                // A raw ticker of a market with an id of its own keeps its hours.
                let known = from_yahoo(&self.code, "", "");
                if known.ex != "YAHOO" {
                    return known.yahoo().map(|s| YahooSpec { ticker: self.code.clone(), ..s });
                }
                Some(YahooSpec {
                    ticker: self.code.clone(),
                    kind: if self.code.starts_with('^') { Kind::Index } else { Kind::Stock },
                    delay_secs: 900,
                    currency: String::new(),
                    tick: None,
                    unknown: true,
                    ..venue_spec(venue_of("US")?, "")
                })
            }
            _ => Some(venue_spec(venue_of(self.ex)?, &self.code)),
        }
    }
}

fn venue_spec(v: &Venue, code: &str) -> YahooSpec {
    YahooSpec {
        ticker: format!("{code}{}", v.suffix),
        kind: Kind::Stock,
        name: None,
        tz: v.tz,
        opens: v.opens,
        closes: v.closes,
        eve: false,
        delay_secs: v.delay_secs,
        currency: v.currency.to_string(),
        tick: None,
        unknown: false,
    }
}

fn index_spec(i: &Index) -> YahooSpec {
    let ny = |opens, closes, delay_secs| YahooSpec {
        opens,
        closes,
        delay_secs,
        ..venue_spec(venue_of("US").expect("US venue"), "")
    };
    let base = match i.hours {
        // The VIX is computed from 3:00 in New York, the dollar index all day.
        "CBOE" => ny(hm(3, 0), hm(16, 15), 900),
        "DXY" => ny(0, 1440, 1800),
        v => venue_spec(venue_of(v).expect("index venue"), ""),
    };
    YahooSpec {
        ticker: i.ticker.to_string(),
        kind: Kind::Index,
        name: Some(i.name.to_string()),
        tick: Some(0.01),
        ..base
    }
}

/// CME, CBOT, NYMEX and COMEX: 18:00 to 17:00 in New York, ten minutes late.
fn future_spec(ticker: &str, name: Option<&str>, tick: Option<f64>, kind: Kind) -> YahooSpec {
    YahooSpec {
        ticker: ticker.to_string(),
        kind,
        name: name.map(str::to_string),
        tz: Tz::America__New_York,
        opens: hm(18, 0),
        closes: hm(17, 0),
        eve: true,
        delay_secs: 600,
        currency: "USD".into(),
        tick,
        unknown: false,
    }
}

/// Yahoo's codes for the exchanges in New York.
const US_EXCHANGES: [&str; 7] = ["NMS", "NGM", "NCM", "NYQ", "ASE", "PCX", "BTS"];

/// The id of a Yahoo ticker, given the exchange and type Yahoo's search says
/// (empty when unknown). One no exchange here covers is `YAHOO:<ticker>`.
pub fn from_yahoo(ticker: &str, exchange: &str, quote_type: &str) -> MarketId {
    let make = |ex: &'static str, code: &str| MarketId { ex, code: code.to_string(), perp: false };
    let raw = make("YAHOO", ticker);
    if let Some(i) = INDICES.iter().find(|i| i.ticker == ticker) {
        return make(i.ex, i.code);
    }
    if let Some(f) = COMMODITIES.iter().find(|f| f.ticker == ticker) {
        return make("CMD", f.code);
    }
    if let Some(root) = ticker.strip_suffix("=F") {
        if let Some(f) = CME.iter().find(|f| f.ticker == ticker) {
            return make("CME", f.code);
        }
        return if plain(root, "", 6) { make("CMD", ticker) } else { raw };
    }
    if let Some(pair) = ticker.strip_suffix("=X") {
        return match pair.len() {
            6 if plain(pair, "", 6) => make("FX", pair),
            3 if plain(pair, "", 3) => make("FX", &format!("USD{pair}")),
            _ => raw,
        };
    }
    if ticker.starts_with('^') {
        return raw;
    }
    if let Some((code, suffix)) = ticker.rsplit_once('.') {
        let suffix = format!(".{suffix}");
        return match VENUES.iter().find(|v| v.suffix == suffix) {
            Some(v) if plain(code, "&-", 20) => make(v.prefix, code),
            _ => raw,
        };
    }
    let listed = US_EXCHANGES.contains(&exchange) && matches!(quote_type, "EQUITY" | "ETF" | "");
    if listed && plain(ticker, "-", 20) {
        return make("US", ticker);
    }
    raw
}

/// The indices, futures and commodities search finds without asking anyone.
pub fn catalog() -> impl Iterator<Item = (MarketId, String, Kind)> {
    let id = |ex: &'static str, code: &str| MarketId { ex, code: code.to_string(), perp: false };
    INDICES
        .iter()
        .map(move |i| (id(i.ex, i.code), i.name.to_string(), Kind::Index))
        .chain(COMMODITIES.iter().map(move |f| (id("CMD", f.code), f.name.to_string(), Kind::Commodity)))
        .chain(CME.iter().map(move |f| (id("CME", f.code), f.name.to_string(), Kind::Future)))
}

/// The quote coins codes end in, longest match first where one ends another.
const QUOTES: [&str; 22] = [
    "FDUSD", "RLUSD", "USDT", "USDC", "TUSD", "GUSD", "USD1", "USDE", "USDD", "USDG", "BUSD", "USD", "BTC",
    "ETH", "BNB", "EUR", "TRY", "BRL", "JPY", "IDR", "DAI", "XRP",
];

/// Splits `BTCUSDT` into base and quote.
pub fn split_pair(code: &str) -> Option<(&str, &str)> {
    QUOTES.iter().find_map(|q| code.strip_suffix(q).filter(|b| !b.is_empty()).map(|b| (b, *q)))
}

/// How early search shows a pair of this quote coin.
pub fn quote_rank(quote: &str) -> usize {
    ["USDT", "USDC", "USD", "FDUSD", "BTC", "ETH", "EUR"].iter().position(|q| *q == quote).unwrap_or(9)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> MarketId {
        MarketId::parse(raw).unwrap_or_else(|e| panic!("{raw}: {e}"))
    }

    fn ticker(raw: &str) -> String {
        id(raw).yahoo().unwrap().ticker
    }

    #[test]
    fn reads_every_documented_id() {
        for raw in [
            "BINANCE:BTCUSDT", "BINANCE:BTCUSDT.P", "BYBIT:ETHUSDT.P", "OKX:BTCUSDT", "GATE:BTCUSDT.P",
            "MEXC:SOLUSDT", "BITGET:BTCUSDT", "US:AAPL", "US:BRK-B", "US:SPX", "IDX:BBCA", "IDX:COMPOSITE",
            "FX:EURUSD", "CMD:XAUUSD", "CMD:ZW=F", "CME:ES", "TSE:7203", "HKEX:0700", "CBOE:VIX", "TVC:DXY",
            "TVC:NI225", "YAHOO:^FTSE",
        ] {
            assert_eq!(id(raw).to_string(), raw);
        }
    }

    #[test]
    fn maps_to_yahoo() {
        for (raw, want) in [
            ("US:AAPL", "AAPL"), ("US:BRK-B", "BRK-B"), ("US:SPX", "^GSPC"), ("IDX:BBCA", "BBCA.JK"),
            ("IDX:COMPOSITE", "^JKSE"), ("FX:USDIDR", "USDIDR=X"), ("CMD:XAUUSD", "GC=F"),
            ("CMD:WTIUSD", "CL=F"), ("CMD:ZW=F", "ZW=F"), ("CME:NQ", "NQ=F"), ("HKEX:0700", "0700.HK"),
            ("SSE:600519", "600519.SS"), ("SZSE:000001", "000001.SZ"), ("KRX:005930", "005930.KS"),
            ("TSE:7203", "7203.T"), ("NSE:M&M", "M&M.NS"), ("NSE:NIFTY", "^NSEI"), ("BSE:SENSEX", "^BSESN"),
            ("LSE:BT-A", "BT-A.L"), ("XETR:SAP", "SAP.DE"), ("EURONEXT:MC", "MC.PA"), ("XAMS:ASML", "ASML.AS"),
            ("SIX:NESN", "NESN.SW"), ("MIL:ENI", "ENI.MI"), ("BME:SAN", "SAN.MC"), ("GPW:PKO", "PKO.WA"),
            ("ASX:BHP", "BHP.AX"), ("SGX:D05", "D05.SI"), ("TADAWUL:2222", "2222.SR"),
            ("BMFBOVESPA:PETR4", "PETR4.SA"), ("CBOE:VIX", "^VIX"), ("CBOE:OVX", "^OVX"),
            ("TVC:DXY", "DX-Y.NYB"), ("TVC:NI225", "^N225"), ("YAHOO:^FTSE", "^FTSE"),
        ] {
            assert_eq!(ticker(raw), want, "{raw}");
        }
    }

    #[test]
    fn normalizes_other_spellings() {
        for (raw, want) in [
            ("binance:btcusdt", "BINANCE:BTCUSDT"), ("NASDAQ:AAPL", "US:AAPL"), ("US:BRK.B", "US:BRK-B"),
            ("GATE:BTC_USDT.P", "GATE:BTCUSDT.P"), ("OKX:BTC-USDT", "OKX:BTCUSDT"), ("HKEX:700", "HKEX:0700"),
            ("HKEX:00700", "HKEX:0700"), ("FX:EUR/USD", "FX:EURUSD"), ("CME_MINI:ES1!", "CME:ES"),
        ] {
            assert_eq!(id(raw).to_string(), want);
        }
    }

    #[test]
    fn account_symbols_are_the_markets_the_chart_shows() {
        for (symbol, group, want) in [
            ("BTCUSDT", "crypto", "BINANCE:BTCUSDT"), ("ethusdt", "crypto", "BINANCE:ETHUSDT"),
            ("AAPL", "us", "US:AAPL"), ("AAPL", "stock", "US:AAPL"), ("BRK-B", "us", "US:BRK-B"),
            ("BBCA.JK", "idx", "IDX:BBCA"), ("BBCA.JK", "stock", "IDX:BBCA"), ("^JKSE", "index", "IDX:COMPOSITE"),
            ("XAUUSD", "commodity", "CMD:XAUUSD"), ("ZW=F", "commodity", "CMD:ZW=F"),
            ("USD/IDR", "forex", "FX:USDIDR"), ("EURUSD", "forex", "FX:EURUSD"),
            ("^GSPC", "index", "YAHOO:^GSPC"), ("7203.T", "stock", "YAHOO:7203.T"), ("GC=F", "us", "YAHOO:GC=F"),
            ("GATE:BTCUSDT.P", "crypto", "GATE:BTCUSDT.P"), ("IDX:BBCA", "", "IDX:BBCA"), (" AAPL ", "", "US:AAPL"),
        ] {
            assert_eq!(MarketId::of_account(symbol, group).unwrap().to_string(), want, "{symbol} in {group}");
        }
        for (symbol, group) in [("", "us"), ("RICE", "commodity"), ("USD", "forex"), ("A/B", "us"), ("NOPE:X", "us")] {
            assert!(MarketId::of_account(symbol, group).is_err(), "{symbol} in {group}");
        }
    }

    #[test]
    fn refuses_what_could_break_a_url() {
        for raw in [
            "", "BTCUSDT", "BINANCE:", "BINANCE:BTC USDT", "BINANCE:../../x", "US:AAPL?x=1", "US:A/B", "NOPE:X",
            "YAHOO:http://evil", "YAHOO:A%2FB", "FX:EUR", "FX:EURUSDX", "CMD:NOPE", "TVC:NOPE", "MEXC:BTCUSDT.P",
            "IDX:BBCA\n", "BINANCE:BTC&symbol=X", "BINANCE:比特币",
        ] {
            let got = MarketId::parse(raw);
            // Surrounding whitespace is trimmed, nothing else is forgiven.
            if raw.trim() == "IDX:BBCA" {
                assert_eq!(got.unwrap().to_string(), "IDX:BBCA");
            } else {
                assert!(got.is_err(), "{raw:?} taken");
            }
        }
        assert!(MarketId::parse(&format!("BINANCE:{}", "A".repeat(80))).is_err());
    }

    #[test]
    fn yahoo_tickers_come_back_as_ids() {
        for (t, ex, kind, want) in [
            ("BBCA.JK", "JKT", "EQUITY", "IDX:BBCA"), ("^JKSE", "JKT", "INDEX", "IDX:COMPOSITE"),
            ("AAPL", "NMS", "EQUITY", "US:AAPL"), ("PBCRY", "PNK", "EQUITY", "YAHOO:PBCRY"),
            ("GC=F", "CMX", "FUTURE", "CMD:XAUUSD"), ("ES=F", "CME", "FUTURE", "CME:ES"),
            ("ZW=F", "CBT", "FUTURE", "CMD:ZW=F"), ("EURUSD=X", "CCY", "CURRENCY", "FX:EURUSD"),
            ("IDR=X", "CCY", "CURRENCY", "FX:USDIDR"), ("7203.T", "JPX", "EQUITY", "TSE:7203"),
            ("BZG2.SG", "STU", "EQUITY", "YAHOO:BZG2.SG"), ("^FTSE", "FGI", "INDEX", "TVC:UKX"),
            ("^OVX", "CXI", "INDEX", "YAHOO:^OVX"),
        ] {
            assert_eq!(from_yahoo(t, ex, kind).to_string(), want, "{t}");
        }
    }

    #[test]
    fn a_raw_ticker_keeps_its_market_hours() {
        let raw = id("YAHOO:BBCA.JK").yahoo().unwrap();
        assert_eq!((raw.ticker.as_str(), raw.opens, raw.unknown), ("BBCA.JK", 540, false));
        assert!(id("YAHOO:^OVX").yahoo().unwrap().unknown);
    }

    #[test]
    fn tables_name_each_market_once() {
        let mut seen = std::collections::HashSet::new();
        for v in VENUES {
            assert!(seen.insert(v.prefix), "{} twice", v.prefix);
            assert!(v.opens < v.closes);
        }
        let mut ids = std::collections::HashSet::new();
        for (id, _, _) in catalog() {
            assert_eq!(MarketId::parse(&id.to_string()).unwrap(), id);
            assert!(ids.insert(id.clone()), "{id} twice");
        }
    }

    #[test]
    fn splits_pairs() {
        assert_eq!(split_pair("BTCUSDT"), Some(("BTC", "USDT")));
        assert_eq!(split_pair("ETHBTC"), Some(("ETH", "BTC")));
        assert_eq!(split_pair("BTCFDUSD"), Some(("BTC", "FDUSD")));
        assert_eq!(split_pair("USDT"), None);
        assert_eq!(split_pair("NOPE"), None);
    }
}
