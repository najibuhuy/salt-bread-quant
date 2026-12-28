//! Against the exchanges themselves: `LIVE_TESTS=1 cargo test live_ -- --nocapture`.
//! Without it these pass untried. An exchange that can't be reached from here
//! is said so and left out, as some networks block them.

use super::*;
use crate::model::now_ms;

/// The answer, or none where the exchange is out of reach.
fn reached<T>(id: &MarketId, r: Result<T>) -> Option<T> {
    match r {
        Ok(v) => Some(v),
        Err(MarketError::Upstream(e)) if e.contains("can't be reached") => {
            eprintln!("skipped {id}: {e}");
            None
        }
        Err(e) => panic!("{id}: {e}"),
    }
}

fn market() -> Option<Arc<Market>> {
    std::env::var("LIVE_TESTS").ok().map(|_| Market::through(super::proxy::Proxy::from_env().unwrap(), false).unwrap())
}

/// Pages back and compares with one long answer.
async fn pages_join(m: &Market, id: &str, k: &str, session: Session) -> Option<()> {
    let (id, iv) = (MarketId::parse(id).unwrap(), Interval::parse(k).unwrap());
    let mut end = now_ms() - 3 * iv.longest_ms();
    let whole = reached(&id, m.bars_of(&id, iv, session, Some(end), 1500).await)?.bars.clone();
    let mut paged: Vec<Bar> = Vec::new();
    while paged.len() < whole.len() {
        let page = reached(&id, m.bars_of(&id, iv, session, Some(end), 400).await)?;
        assert!(!page.bars.is_empty(), "{id} {k}: an empty page");
        end = page.bars[0].t;
        paged.splice(0..0, page.bars.iter().copied());
    }
    assert!(paged.windows(2).all(|w| w[0].t < w[1].t), "{id} {k}: out of order");
    assert_eq!(&paged[paged.len() - whole.len()..], &whole[..], "{id} {k}");
    if id.crypto().is_some() && 86_400_000 % iv.ms() == 0 {
        assert!(whole.windows(2).all(|w| w[1].t - w[0].t == iv.ms()), "{id} {k}: a gap");
    }
    eprintln!("{id} {k}: {} bars join", whole.len());
    Some(())
}

#[tokio::test]
async fn live_crypto() {
    let Some(m) = market() else { return };
    let ids = [
        "BINANCE:BTCUSDT", "BINANCE:ETHUSDT.P", "BYBIT:ETHUSDT", "BYBIT:ETHUSDT.P", "OKX:BTCUSDT", "OKX:BTCUSDT.P",
        "GATE:BTCUSDT", "GATE:ETHUSDT.P", "MEXC:SOLUSDT", "BITGET:BTCUSDT", "BITGET:BTCUSDT.P",
    ];
    futures_util::future::join_all(ids.map(async |raw| {
        for k in ["1h", "1m", "10m"] {
            pages_join(&m, raw, k, Session::Usual).await?;
        }
        let id = MarketId::parse(raw).unwrap();
        let d = reached(&id, m.depth(&id, 100).await)?;
        assert!(d.bids[0][0] < d.asks[0][0] && d.bids.len() >= 50, "{id}: {d:?}");
        let price = reached(&id, m.quote(&id).await)?.price;
        assert!((price / d.bids[0][0] - 1.0).abs() < 0.01, "{id}: {price}");
        if id.perp {
            let p = reached(&id, m.perp(&id).await)?;
            assert!((num(&p["mark"]).unwrap() / price - 1.0).abs() < 0.01 && num(&p["open_interest"]).unwrap() > 0.0, "{id}: {p}");
        }
        eprintln!("{id}: book, quote{} are sound", if id.perp { ", perp" } else { "" });
        Some(())
    }))
    .await;
}

#[tokio::test]
async fn live_yahoo() {
    let Some(m) = market() else { return };
    for (id, k, session) in [
        ("US:AAPL", "1d", Session::Usual),
        ("US:AAPL", "2h", Session::Usual),
        ("US:AAPL", "1h", Session::Ext),
        ("IDX:BBCA", "1h", Session::Usual),
        ("CME:ES", "1h", Session::Rth),
        ("FX:EURUSD", "1d", Session::Usual),
        ("TSE:7203", "1w", Session::Usual),
    ] {
        pages_join(&m, id, k, session).await;
    }
}
