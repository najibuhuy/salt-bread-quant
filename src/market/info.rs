//! What the chart must know of a market before drawing it.

use serde::Serialize;

use super::id::{Kind, MarketId, YahooSpec};
use super::{yahoo, Market, MarketError, Result};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Info {
    pub id: String,
    pub code: String,
    pub name: String,
    pub exchange: &'static str,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub currency: String,
    pub tick: f64,
    pub decimals: usize,
    pub timezone: String,
    /// `24x7`, `24x5` for currencies, else `0930-1600`. One that closes before
    /// it opens (`1800-1700`) began the evening before.
    pub session: String,
    pub delay_secs: u32,
    /// Pushed as it happens; otherwise asked for every few seconds.
    pub live: bool,
    pub depth: bool,
    pub perp: bool,
}

/// The decimals a price step needs: 0.25 needs two.
pub fn decimals(tick: f64) -> usize {
    (0..=12).find(|d| { let x = tick * 10f64.powi(*d); x > 0.5 && (x - x.round()).abs() < 1e-6 * x.max(1.0) }).unwrap_or(12) as usize
}

/// A stock's price step where the exchange has them by price.
pub(super) fn stock_tick(ex: &str, currency: &str, price: f64) -> f64 {
    let ladder = |steps: &[(f64, f64)]| steps.iter().find(|(below, _)| price < *below).map_or(steps[steps.len() - 1].1, |s| s.1);
    match ex {
        "IDX" => ladder(&[(200.0, 1.0), (500.0, 2.0), (2000.0, 5.0), (5000.0, 10.0), (f64::MAX, 25.0)]),
        "KRX" | "KOSDAQ" => ladder(&[(2000.0, 1.0), (5000.0, 5.0), (20_000.0, 10.0), (50_000.0, 50.0), (200_000.0, 100.0), (500_000.0, 500.0), (f64::MAX, 1000.0)]),
        "TSE" => ladder(&[(1000.0, 0.1), (3000.0, 0.5), (10_000.0, 1.0), (30_000.0, 5.0), (f64::MAX, 10.0)]),
        "HKEX" => ladder(&[(0.25, 0.001), (0.5, 0.005), (10.0, 0.01), (20.0, 0.02), (100.0, 0.05), (200.0, 0.1), (500.0, 0.2), (1000.0, 0.5), (f64::MAX, 1.0)]),
        "NSE" | "BSE" => 0.05,
        "HOSE" => 10.0,
        _ if matches!(currency, "IDR" | "KRW" | "VND") => 1.0,
        // Penny stocks trade in ten-thousandths in New York.
        "US" if price > 0.0 && price < 1.0 => 0.0001,
        _ if price > 0.0 && price < 1.0 => 0.001,
        _ => 0.01,
    }
}

fn session(spec: &YahooSpec) -> String {
    if spec.forex() {
        return "24x5".into();
    }
    let hhmm = |m: i64| format!("{:02}{:02}", m / 60, m % 60);
    format!("{}-{}", hhmm(spec.opens), hhmm(spec.closes))
}

impl Market {
    pub async fn info(&self, id: &MarketId) -> Result<Info> {
        if let Some(ex) = id.crypto() {
            let l = self.listing(id).await?;
            let perp = id.perp;
            return Ok(Info {
                id: id.to_string(),
                code: id.label(),
                name: format!("{} / {}{}", l.base, l.quote, if perp { " Perpetual" } else { "" }),
                exchange: id.ex,
                kind: if perp { Kind::Perp } else { Kind::Crypto },
                currency: l.quote,
                tick: l.tick,
                decimals: decimals(l.tick),
                timezone: "UTC".into(),
                session: "24x7".into(),
                delay_secs: 0,
                live: ex.pushes(),
                depth: true,
                perp,
            });
        }
        let spec = self.spec(id).await?;
        // Asked even when the table knows the market: this is where a ticker
        // that doesn't exist is told from one that does.
        let quote = self.quote(id).await?;
        let name = match &spec.name {
            Some(n) => n.clone(),
            None if self.mock => id.code.clone(),
            None => yahoo::name(self, id).await.unwrap_or_else(|| id.code.clone()),
        };
        let kind = if self.mock { spec.kind } else { yahoo::kind(self, id).await.unwrap_or(spec.kind) };
        let tick = spec.tick.unwrap_or_else(|| stock_tick(id.ex, &spec.currency, quote.price));
        Ok(Info {
            id: id.to_string(),
            code: id.code.clone(),
            name,
            exchange: id.ex,
            kind,
            currency: if quote.currency.is_empty() { spec.currency.clone() } else { quote.currency },
            tick,
            decimals: decimals(tick),
            timezone: spec.tz.name().into(),
            session: session(&spec),
            delay_secs: spec.delay_secs,
            live: false,
            depth: false,
            perp: false,
        })
    }

    /// A Yahoo market's hours: from the table, or for one it lacks from
    /// Yahoo's own answer.
    pub(super) async fn spec(&self, id: &MarketId) -> Result<YahooSpec> {
        let spec = id.yahoo().ok_or_else(|| MarketError::Missing(format!("no market {id}")))?;
        if !spec.unknown || self.mock {
            return Ok(spec);
        }
        yahoo::learn(self, id, spec).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_of_a_step() {
        for (tick, want) in [(1.0, 0), (25.0, 0), (0.5, 1), (0.25, 2), (0.01, 2), (0.00001, 5), (0.015625, 6), (1e-8, 8)] {
            assert_eq!(decimals(tick), want, "{tick}");
        }
    }

    #[test]
    fn ladders() {
        assert_eq!(stock_tick("IDX", "IDR", 5975.0), 25.0);
        assert_eq!(stock_tick("IDX", "IDR", 199.0), 1.0);
        assert_eq!(stock_tick("US", "USD", 0.5), 0.0001);
        assert_eq!(stock_tick("US", "USD", 250.0), 0.01);
        assert_eq!(stock_tick("TSE", "JPY", 3012.0), 1.0);
    }

    #[test]
    fn sessions_as_the_api_writes_them() {
        let of = |id: &str| session(&MarketId::parse(id).unwrap().yahoo().unwrap());
        assert_eq!(of("US:AAPL"), "0930-1600");
        assert_eq!(of("FX:EURUSD"), "24x5");
        assert_eq!(of("CME:ES"), "1800-1700");
        assert_eq!(of("IDX:BBCA"), "0900-1615");
    }

    #[tokio::test]
    async fn describes_any_market_offline() {
        let m = Market::new(true).unwrap();
        let info = |id: &str| { let id = MarketId::parse(id).unwrap(); let m = m.clone(); async move { m.info(&id).await.unwrap() } };
        let btc = info("BINANCE:BTCUSDT.P").await;
        assert_eq!((btc.code.as_str(), btc.live, btc.depth, btc.perp), ("BTCUSDT.P", true, true, true));
        let bca = info("IDX:BBCA").await;
        assert_eq!((bca.currency.as_str(), bca.timezone.as_str(), bca.delay_secs), ("IDR", "Asia/Jakarta", 600));
    }
}
