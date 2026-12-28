use std::collections::VecDeque;
use std::sync::{Arc, RwLock};

use dashmap::DashMap;
use tokio::sync::broadcast;

use crate::model::Envelope;

const NEWS_BUFFER: usize = 200;

/// Central fan-out: sources publish, client connections subscribe.
/// A snapshot cache keeps the latest envelope per (kind, symbol) so a client
/// connecting at any moment gets full state immediately, then live deltas.
pub struct Hub {
    tx: broadcast::Sender<Arc<Envelope>>,
    cache: DashMap<String, Arc<Envelope>>,
    news: RwLock<VecDeque<Arc<Envelope>>>,
}

impl Hub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(2048);
        Self {
            tx,
            cache: DashMap::new(),
            news: RwLock::new(VecDeque::with_capacity(NEWS_BUFFER)),
        }
    }

    pub fn publish(&self, env: Envelope) {
        let env = Arc::new(env);
        if env.kind == "news" {
            let mut news = self.news.write().expect("news lock");
            news.push_front(env.clone());
            news.truncate(NEWS_BUFFER);
        } else if env.kind != "alert" {
            // An alert is news once: replayed, every reload would ring again.
            self.cache
                .insert(format!("{}:{}", env.kind, env.symbol), env.clone());
        }
        // Err just means no subscribers right now — that's fine.
        let _ = self.tx.send(env);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Envelope>> {
        self.tx.subscribe()
    }

    /// Latest state of everything: all live instruments + buffered news.
    pub fn snapshot(&self) -> Vec<Arc<Envelope>> {
        let mut out: Vec<Arc<Envelope>> =
            self.cache.iter().map(|e| e.value().clone()).collect();
        out.sort_by(|a, b| (a.kind, &a.symbol).cmp(&(b.kind, &b.symbol)));
        let news = self.news.read().expect("news lock");
        out.extend(news.iter().rev().cloned()); // oldest → newest so client ordering is natural
        out
    }

    pub fn news_items(&self) -> Vec<Arc<Envelope>> {
        self.news.read().expect("news lock").iter().cloned().collect()
    }
}
