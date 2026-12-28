//! Short memory for answers. Those who ask for the same thing at once share
//! one fetch: the first makes it, the others wait for its answer.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tokio::sync::Mutex;

use super::MarketError;

type Kept<V> = Option<(Instant, Result<V, MarketError>)>;

pub struct Cache<V> {
    slots: DashMap<String, Arc<Mutex<Kept<V>>>>,
    most: usize,
}

/// How long an error is remembered: a wrong symbol stays wrong, trouble passes.
fn error_ttl(e: &MarketError) -> Duration {
    match e {
        MarketError::Missing(_) | MarketError::Unsupported(_) => Duration::from_secs(60),
        _ => Duration::from_secs(2),
    }
}

impl<V: Clone> Cache<V> {
    pub fn new(most: usize) -> Self {
        Self { slots: DashMap::new(), most }
    }

    /// The remembered value, or `make`'s.
    pub async fn get<F, Fut>(&self, key: &str, ttl: Duration, make: F) -> Result<V, MarketError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, MarketError>>,
    {
        let slot = match self.slots.get(key) {
            Some(s) => s.clone(),
            None => {
                self.make_room();
                self.slots.entry(key.to_string()).or_default().clone()
            }
        };
        // Held while fetching. A caller who gives up drops it, and the next
        // in line fetches instead.
        let mut kept = slot.lock().await;
        if let Some((until, value)) = kept.as_ref() {
            if *until > Instant::now() {
                return value.clone();
            }
        }
        let value = make().await;
        let ttl = value.as_ref().map_or_else(error_ttl, |_| ttl);
        *kept = Some((Instant::now() + ttl, value.clone()));
        value
    }

    /// What is remembered, if it still holds: never waits, never fetches.
    pub fn peek(&self, key: &str) -> Option<V> {
        let slot = self.slots.get(key)?.clone();
        let kept = slot.try_lock().ok()?;
        let (until, value) = kept.as_ref()?;
        (*until > Instant::now()).then(|| value.clone().ok()).flatten()
    }

    fn make_room(&self) {
        if self.slots.len() < self.most {
            return;
        }
        let now = Instant::now();
        let stale = |s: &Arc<Mutex<Kept<V>>>| match s.try_lock() {
            Ok(k) => k.as_ref().is_none_or(|(until, _)| *until <= now),
            Err(_) => false, // being fetched
        };
        self.slots.retain(|_, s| !stale(s));
        let mut over = self.slots.len().saturating_sub(self.most * 3 / 4);
        if self.slots.len() >= self.most {
            self.slots.retain(|_, s| {
                let drop = over > 0 && s.try_lock().is_ok();
                over -= usize::from(drop);
                !drop
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn asks_at_once_share_one_fetch() {
        let cache = Cache::new(8);
        let made = AtomicUsize::new(0);
        let ask = || {
            cache.get("k", Duration::from_secs(5), || async {
                made.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(7)
            })
        };
        let (a, b, c) = tokio::join!(ask(), ask(), ask());
        assert_eq!((a.unwrap(), b.unwrap(), c.unwrap()), (7, 7, 7));
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn forgets_when_due_and_stays_small() {
        let cache = Cache::new(8);
        let get = |k: String, ttl, v: i32| {
            let cache = &cache;
            async move { cache.get(&k, ttl, || async move { Ok(v) }).await.unwrap() }
        };
        assert_eq!(get("a".into(), Duration::ZERO, 1).await, 1);
        assert_eq!(get("a".into(), Duration::from_secs(9), 2).await, 2);
        assert_eq!(get("a".into(), Duration::from_secs(9), 3).await, 2);
        for i in 0..100 {
            get(format!("k{i}"), Duration::from_secs(9), i).await;
        }
        assert!(cache.slots.len() <= 8);
    }

    #[tokio::test]
    async fn a_dropped_fetch_does_not_block_the_next() {
        let cache = Cache::new(8);
        let slow = cache.get("k", Duration::from_secs(5), || async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(1)
        });
        assert!(tokio::time::timeout(Duration::from_millis(10), slow).await.is_err());
        assert_eq!(cache.get("k", Duration::from_secs(5), || async { Ok(2) }).await.unwrap(), 2);
    }
}
