//! Last prices of many markets at once, whole exchanges in one request.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;

use super::id::{Crypto, MarketId};
use super::{binance, bitget, bybit, gate, mexc, missing, mock, okx, yahoo, Market, Quote, Result};

/// Beyond this many markets of one exchange, its whole list is one request.
pub(super) const ONE_BY_ONE: usize = 3;

impl Market {
    pub async fn quote(&self, id: &MarketId) -> Result<Quote> {
        self.quotes(std::slice::from_ref(id)).await.remove(0)
    }

    /// A quote or an error for each id, in their order.
    pub async fn quotes(&self, ids: &[MarketId]) -> Vec<Result<Quote>> {
        let mut groups: BTreeMap<(&str, bool), Vec<MarketId>> = BTreeMap::new();
        for id in ids {
            let source = if id.crypto().is_some() { id.ex } else { "" };
            let g = groups.entry((source, id.perp)).or_default();
            if !g.contains(id) {
                g.push(id.clone());
            }
        }
        let found: HashMap<MarketId, Result<Quote>> = join_all(groups.into_values().map(|g| self.group_quotes(g)))
            .await
            .into_iter()
            .flatten()
            .collect();
        ids.iter().map(|id| found.get(id).cloned().unwrap_or_else(|| Err(missing(id)))).collect()
    }

    /// Quotes of markets one source serves.
    async fn group_quotes(&self, mut ids: Vec<MarketId>) -> Vec<(MarketId, Result<Quote>)> {
        ids.sort_by(|a, b| a.code.cmp(&b.code).then(a.ex.cmp(b.ex)));
        let ttl = Duration::from_millis(match ids[0].crypto() {
            _ if self.mock => 200,
            Some(_) => 1000,
            None => 3000,
        });
        let key: Vec<String> = ids.iter().map(MarketId::to_string).collect();
        let got = self.quotes.get(&key.join(","), ttl, || async { Ok(Arc::new(self.fetch_quotes(&ids).await)) }).await;
        match got {
            Ok(q) => ids.into_iter().map(|id| { let r = q.get(&id).cloned().unwrap_or_else(|| Err(missing(&id))); (id, r) }).collect(),
            Err(e) => ids.into_iter().map(|id| (id, Err(e.clone()))).collect(),
        }
    }

    async fn fetch_quotes(&self, ids: &[MarketId]) -> HashMap<MarketId, Result<Quote>> {
        if self.mock {
            return ids.iter().map(|id| (id.clone(), mock::quote(id, crate::model::now_ms()))).collect();
        }
        let Some(ex) = ids[0].crypto() else { return yahoo::quotes(self, ids).await };
        // One unknown symbol makes Binance refuse all: the list weeds them out.
        // Without the list (its request failed) they are asked for as they are.
        let list = self.listings(ex, ids[0].perp).await.ok();
        let known: Vec<MarketId> =
            ids.iter().filter(|id| list.as_ref().is_none_or(|l| l.contains_key(&id.code))).cloned().collect();
        if known.is_empty() {
            return HashMap::new();
        }
        let got = match ex {
            Crypto::Binance => binance::tickers(self, &known).await,
            Crypto::Bybit => bybit::tickers(self, &known).await,
            Crypto::Okx => okx::tickers(self, &known).await,
            Crypto::Gate => gate::tickers(self, &known).await,
            Crypto::Mexc => mexc::tickers(self, &known).await,
            Crypto::Bitget => bitget::tickers(self, &known).await,
        };
        match got {
            Ok(quotes) => {
                let mut by: HashMap<String, Quote> = quotes.into_iter().map(|q| (q.id.clone(), q)).collect();
                known.iter().filter_map(|id| by.remove(&id.to_string()).map(|q| (id.clone(), Ok(q)))).collect()
            }
            Err(e) => known.into_iter().map(|id| (id, Err(e.clone()))).collect(),
        }
    }
}
