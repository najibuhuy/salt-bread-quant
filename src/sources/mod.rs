pub mod binance;
pub mod finnhub;
pub mod forex;
pub mod mock;
pub mod rss;
pub mod yahoo;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::config::Config;
use crate::hub::Hub;

/// Run a source forever: if it returns or errors, restart with exponential
/// backoff. A dead upstream never takes the process down.
pub fn supervise<F, Fut>(name: &'static str, f: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send,
{
    tokio::spawn(async move {
        let mut backoff = 1u64;
        loop {
            tracing::info!(source = name, "starting source");
            match f().await {
                Ok(()) => {
                    tracing::warn!(source = name, "source ended, restarting");
                    backoff = 1;
                }
                Err(e) => {
                    tracing::warn!(source = name, error = %format!("{e:#}"), "source error");
                }
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
        }
    });
}

pub fn spawn_all(cfg: Arc<Config>, hub: Arc<Hub>) {
    if cfg.mock {
        tracing::warn!("MOCK_SOURCES=1 — running simulated sources only");
        let (c, h) = (cfg, hub);
        supervise("mock", move || mock::run(c.clone(), h.clone()));
        return;
    }

    // MARKET_SOURCE — crypto, exchange-direct streaming
    if !cfg.crypto_symbols.is_empty() {
        let (c, h) = (cfg.clone(), hub.clone());
        supervise("binance", move || binance::run(c.clone(), h.clone()));
    }

    // FINANCIAL_SOURCE — stocks
    if !cfg.stock_symbols.is_empty() {
        if cfg.finnhub_key.is_some() {
            let (c, h) = (cfg.clone(), hub.clone());
            supervise("finnhub-ws", move || finnhub::run_ws(c.clone(), h.clone()));
            let (c, h) = (cfg.clone(), hub.clone());
            supervise("finnhub-quotes", move || finnhub::run_quotes(c.clone(), h.clone()));
        } else {
            tracing::warn!("FINNHUB_API_KEY not set — using delayed stooq quotes for stocks");
            let (c, h) = (cfg.clone(), hub.clone());
            supervise("stooq", move || finnhub::run_stooq(c.clone(), h.clone()));
        }
    }

    // FINANCIAL_SOURCE — IDX / IHSG + commodities via Yahoo (keyless, delayed)
    if !cfg.idx_symbols.is_empty() || !cfg.commodity_symbols.is_empty() {
        let (c, h) = (cfg.clone(), hub.clone());
        supervise("yahoo", move || yahoo::run(c.clone(), h.clone()));
    }

    // FINANCIAL_SOURCE — forex
    if !cfg.forex_pairs.is_empty() {
        let (c, h) = (cfg.clone(), hub.clone());
        supervise("forex", move || forex::run(c.clone(), h.clone()));
    }

    // NEWS_SOURCE — RSS
    if !cfg.news_feeds.is_empty() {
        let (c, h) = (cfg.clone(), hub.clone());
        supervise("rss", move || rss::run(c.clone(), h.clone()));
    }
}
