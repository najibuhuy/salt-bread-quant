//! Bars of any size, a page at a time back to the start of history.

use std::sync::Arc;
use std::time::Duration;

use super::id::{Crypto, MarketId};
use super::interval::{base_of, merge_older, tidy, Clock, Grouping, Interval};
use super::session::Session;
use super::{binance, bitget, bybit, gate, mexc, okx, yahoo, Bar, Market, MarketError, Page, Result};
use crate::model::now_ms;

pub const MOST: usize = 5000;
/// The most base bars one answer is built from.
const MOST_BASE: usize = 15_000;
/// The most pages one answer is built from: an exchange's pages can be small.
const MOST_PAGES: usize = 60;

#[derive(Debug, Default)]
pub struct BarsPage {
    pub bars: Vec<Bar>,
    /// Older bars exist.
    pub more: bool,
}

/// How a market's bars of one size are made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub base: Interval,
    /// Base bars in one.
    pub per: i64,
    pub grouping: Option<Grouping>,
    /// The part of the day the base bars are of.
    pub session: Session,
}

impl Market {
    pub async fn plan(&self, id: &MarketId, iv: Interval, session: Session) -> Result<Plan> {
        let session = session.on(id, iv);
        let (natives, clock) = match id.crypto() {
            Some(Crypto::Binance) => (binance::natives(id.perp), Clock::Utc),
            Some(Crypto::Bybit) => (bybit::NATIVES, Clock::Utc),
            Some(Crypto::Okx) => (okx::NATIVES, Clock::Utc),
            Some(Crypto::Gate) => (gate::NATIVES, Clock::Utc),
            Some(Crypto::Mexc) => (mexc::NATIVES, Clock::Utc),
            Some(Crypto::Bitget) => (bitget::NATIVES, Clock::Utc),
            None => (session.natives(yahoo::NATIVES), session.hours(self.spec(id).await?).clock()),
        };
        let (base, per) = base_of(iv, natives)
            .ok_or_else(|| MarketError::Unsupported(format!("{} has no {iv} bars", id.ex)))?;
        let grouping = (per > 1).then_some(Grouping { iv, clock, by_session: false });
        Ok(Plan { base, per, grouping, session })
    }

    /// The usual bars, as `bars_of` has them.
    pub async fn bars(&self, id: &MarketId, iv: Interval, end: Option<i64>, limit: usize) -> Result<Arc<BarsPage>> {
        self.bars_of(id, iv, Session::Usual, end, limit).await
    }

    /// Up to `limit` bars that open before `end` (now, when none), oldest
    /// first.
    pub async fn bars_of(
        &self,
        id: &MarketId,
        iv: Interval,
        session: Session,
        end: Option<i64>,
        limit: usize,
    ) -> Result<Arc<BarsPage>> {
        let plan = self.plan(id, iv, session).await?;
        let limit = limit.clamp(1, MOST);
        let now = now_ms();
        // A page that ended long ago can't change; the newest one always does.
        let end = end.filter(|e| *e <= now);
        let ttl = match end {
            Some(e) if e < now - iv.longest_ms() - 86_400_000 => Duration::from_secs(600),
            _ => self.fresh(id),
        };
        let key = format!("{id}|{iv}|{:?}|{}|{limit}", plan.session, end.unwrap_or(0));
        self.bars.get(&key, ttl, || self.build(id, plan, end, limit)).await
    }

    /// How long the newest bars of a market stay worth repeating.
    pub(super) fn fresh(&self, id: &MarketId) -> Duration {
        Duration::from_millis(if self.mock {
            200
        } else if id.crypto().is_some() {
            1000
        } else {
            4000
        })
    }

    async fn build(&self, id: &MarketId, plan: Plan, end: Option<i64>, limit: usize) -> Result<Arc<BarsPage>> {
        let far = i64::MAX / 4;
        let Some(g) = plan.grouping else {
            let (mut bars, more) = self.base_bars(id, plan.base, plan.session, end.unwrap_or(far), limit).await?;
            let cut = bars.len().saturating_sub(limit);
            bars.drain(..cut);
            return Ok(Arc::new(BarsPage { bars, more: more || cut > 0 }));
        };
        let per = plan.per as usize;
        // One group more than asked, as the oldest may lack its beginning, and
        // one for what follows `end`.
        let want = ((limit + 1 + usize::from(end.is_some())) * per).min(MOST_BASE).max(per * 2 + 1);
        // The group an `end` falls into opens before it, so it is due whole.
        let to = end.map_or(far, |e| e + g.iv.longest_ms());
        let (base, more) = self.base_bars(id, plan.base, plan.session, to, want).await?;
        let (bars, more) = group_page(&g, &base, more, end, limit);
        Ok(Arc::new(BarsPage { bars, more }))
    }

    /// At least `want` base bars before `end` unless history is shorter, and
    /// whether there are older ones.
    pub(super) async fn base_bars(
        &self,
        id: &MarketId,
        base: Interval,
        session: Session,
        end: i64,
        want: usize,
    ) -> Result<(Vec<Bar>, bool)> {
        // Some clocks run ahead of ours: a bar just begun is not left out.
        let mut end = end.min(now_ms() + 2 * 86_400_000);
        let mut all: Vec<Bar> = Vec::new();
        let mut empty = 0;
        for _ in 0..MOST_PAGES {
            let page = match self.kept_page(id, base, session, end, want - all.len()).await {
                Ok(p) => p,
                // What came so far is whole: the caller can ask for the rest.
                Err(e) if !all.is_empty() => {
                    tracing::debug!("market: {id} {base}: older page: {e}");
                    return Ok((all, true));
                }
                Err(e) => return Err(e),
            };
            empty = if page.bars.is_empty() { empty + 1 } else { 0 };
            all = merge_older(tidy(page.bars.clone()), all);
            match page.next {
                // Three empty windows in a row: nothing traded before them.
                Some(next) if next < end && empty < 3 => {
                    if all.len() >= want {
                        return Ok((all, true));
                    }
                    end = next;
                }
                _ => return Ok((all, false)),
            }
        }
        Ok((all, true))
    }

    /// A page as remembered, so that sizes built from the same base share it.
    async fn kept_page(&self, id: &MarketId, base: Interval, session: Session, end: i64, n: usize) -> Result<Arc<Page>> {
        let now = now_ms();
        let live = end > now;
        let ttl = if live { self.fresh(id) } else { Duration::from_secs(120) };
        let at = if live { 0 } else { end };
        self.pages
            .get(&format!("{id}|{base}|{session:?}|{at}|{n}"), ttl, || async {
                Ok(Arc::new(self.page(id, base, session, end, n).await?))
            })
            .await
    }
}

/// Groups base bars and keeps up to `limit` whole groups opening before `end`.
fn group_page(g: &Grouping, base: &[Bar], more: bool, end: Option<i64>, limit: usize) -> (Vec<Bar>, bool) {
    let mut bars = g.group(base);
    if more && !bars.is_empty() {
        bars.remove(0); // may lack its beginning; the page before has it whole
    }
    if let Some(end) = end {
        bars.retain(|b| b.t < end);
    }
    let cut = bars.len().saturating_sub(limit);
    bars.drain(..cut);
    (bars, more || cut > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iv(k: &str) -> Interval {
        Interval::parse(k).unwrap()
    }

    #[tokio::test]
    async fn plans_use_each_markets_clock() {
        let m = Market::new(true).unwrap();
        let plan = async |id: &str, k: &str| m.plan(&MarketId::parse(id).unwrap(), iv(k), Session::Usual).await;
        let p = plan("IDX:BBCA", "2h").await.unwrap();
        assert_eq!((p.base, p.per), (iv("1h"), 2));
        assert!(matches!(p.grouping.unwrap().clock, Clock::Session { opens: 540, .. }));
        let p = plan("BINANCE:BTCUSDT", "7m").await.unwrap();
        assert_eq!((p.base, p.per, p.grouping.unwrap().clock), (iv("1m"), 7, Clock::Utc));
        assert_eq!(plan("BINANCE:BTCUSDT", "15s").await.unwrap().base, iv("1s"));
        for id in ["BINANCE:BTCUSDT.P", "BYBIT:BTCUSDT", "US:AAPL"] {
            assert!(plan(id, "5s").await.is_err(), "{id}");
        }
    }

    #[tokio::test]
    async fn pages_join_at_any_size() {
        // Against the simulated source: paging back gives what one page would.
        let m = Market::new(true).unwrap();
        for (id, k, session) in [
            ("CME:ES", "1h", Session::Rth),
            ("CME:ES", "45m", Session::Rth),
            ("US:AAPL", "1h", Session::Ext),
            ("US:AAPL", "4h", Session::Ext),
            ("BINANCE:BTCUSDT", "7m", Session::Usual),
            ("BINANCE:BTCUSDT", "1h", Session::Usual),
            ("BINANCE:BTCUSDT", "2d", Session::Usual),
            ("BINANCE:BTCUSDT", "3M", Session::Usual),
            ("IDX:BBCA", "10m", Session::Usual),
            ("IDX:BBCA", "3d", Session::Usual),
            ("US:AAPL", "2h", Session::Usual),
            ("US:AAPL", "2w", Session::Usual),
            ("CMD:XAUUSD", "4h", Session::Usual),
            ("FX:EURUSD", "1d", Session::Usual),
        ] {
            let id = MarketId::parse(id).unwrap();
            let start = now_ms() - 40 * 86_400_000 * if k.ends_with(['w', 'M']) { 40 } else { 1 };
            let s = session;
            let whole = m.bars_of(&id, iv(k), s, Some(start), 90).await.unwrap();
            assert_eq!(whole.bars.len(), if k == "3M" { whole.bars.len() } else { 90 }, "{id} {k}");
            let mut paged: Vec<Bar> = Vec::new();
            let mut end = start;
            while paged.len() < whole.bars.len() {
                let page = m.bars_of(&id, iv(k), s, Some(end), 13).await.unwrap();
                assert!(page.bars.iter().all(|b| b.t < end), "{id} {k}: a bar at or after end");
                assert!(!page.bars.is_empty(), "{id} {k}: page before {end} is empty");
                end = page.bars[0].t;
                paged = [page.bars.clone(), paged].concat();
            }
            let cut = paged.len() - whole.bars.len();
            assert_eq!(&paged[cut..], &whole.bars[..], "{id} {k}");
        }
    }

    #[tokio::test]
    async fn sessions_have_bars_of_their_own() {
        let m = Market::new(true).unwrap();
        let id = |s: &str| MarketId::parse(s).unwrap();
        let (es, aapl) = (id("CME:ES"), id("US:AAPL"));
        let end = Some(now_ms() - 3 * 86_400_000);
        let page = async |id: &MarketId, k: &str, s| m.bars_of(id, iv(k), s, end, 60).await.unwrap().bars.clone();
        let p = m.plan(&es, iv("1h"), Session::Rth).await.unwrap();
        assert_eq!((p.base, p.per, p.session), (iv("30m"), 2, Session::Rth));
        assert_eq!(m.plan(&aapl, iv("4h"), Session::Ext).await.unwrap().base, iv("30m"));
        // Asked for one after the other, neither gets what is remembered of
        // the other.
        for (id, k, s) in [(&es, "1h", Session::Rth), (&es, "30m", Session::Rth), (&aapl, "30m", Session::Ext), (&aapl, "1h", Session::Ext)] {
            let (usual, own) = (page(id, k, Session::Usual).await, page(id, k, s).await);
            assert_eq!((usual.len(), own.len()), (60, 60), "{id} {k}");
            assert_ne!(usual, own, "{id} {k}");
            assert_eq!(page(id, k, Session::Usual).await, usual);
        }
        // And where a session means nothing it changes nothing.
        for (id, k, s) in [(&es, "1h", Session::Ext), (&aapl, "1h", Session::Rth), (&es, "1d", Session::Rth), (&aapl, "24h", Session::Ext)] {
            assert_eq!(page(id, k, s).await, page(id, k, Session::Usual).await, "{id} {k}");
        }
    }

    #[tokio::test]
    async fn history_ends() {
        let m = Market::new(true).unwrap();
        let id = MarketId::parse("BINANCE:BTCUSDT").unwrap();
        let page = m.bars(&id, iv("1w"), None, 5000).await.unwrap();
        assert!(!page.more);
        let first = page.bars[0].t;
        let before = m.bars(&id, iv("1w"), Some(first), 100).await.unwrap();
        assert!(before.bars.is_empty() && !before.more);
    }
}
