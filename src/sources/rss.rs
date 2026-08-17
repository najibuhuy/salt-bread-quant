use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::Config;
use crate::hub::Hub;
use crate::model::{now_ms, Envelope};

const UA: &str = "Mozilla/5.0 (compatible; quant-dashboard/0.1)";
const MAX_SEEN: usize = 2000;
const FIRST_LOAD_PER_FEED: usize = 10;

/// NEWS_SOURCE / rss — poll feeds, dedup by guid/link, publish new items.
pub async fn run(cfg: Arc<Config>, hub: Arc<Hub>) -> anyhow::Result<()> {
    let http = reqwest::Client::builder()
        .user_agent(UA)
        .timeout(Duration::from_secs(15))
        .build()?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut first_pass = true;

    loop {
        for feed_url in &cfg.news_feeds {
            let bytes = match http.get(feed_url).send().await {
                Ok(r) => match r.bytes().await {
                    Ok(b) => b,
                    Err(e) => {
                        tracing::warn!("rss body {feed_url}: {e}");
                        continue;
                    }
                },
                Err(e) => {
                    tracing::warn!("rss fetch {feed_url}: {e}");
                    continue;
                }
            };
            let channel = match rss::Channel::read_from(&bytes[..]) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("rss parse {feed_url}: {e}");
                    continue;
                }
            };
            let source_name = host_of(feed_url);
            let limit = if first_pass { FIRST_LOAD_PER_FEED } else { usize::MAX };

            // Feeds list newest-first; publish oldest-first so the hub's
            // newest-first buffer ends up correctly ordered.
            let items: Vec<&rss::Item> = channel.items().iter().take(limit).collect();
            for item in items.into_iter().rev() {
                let id = item
                    .guid()
                    .map(|g| g.value().to_string())
                    .or_else(|| item.link().map(str::to_string))
                    .or_else(|| item.title().map(str::to_string));
                let Some(id) = id else { continue };
                if !seen.insert(id) {
                    continue;
                }
                let published_ms = item
                    .pub_date()
                    .and_then(|d| chrono::DateTime::parse_from_rfc2822(d).ok())
                    .map(|d| d.timestamp_millis())
                    .unwrap_or_else(now_ms);
                hub.publish(Envelope {
                    group: "NEWS_SOURCE",
                    source: "rss",
                    kind: "news",
                    symbol: source_name.clone(),
                    ts: now_ms(),
                    data: json!({
                        "title": item.title().unwrap_or("(untitled)"),
                        "link": item.link(),
                        "source": source_name,
                        "published": published_ms,
                    }),
                });
            }
        }
        first_pass = false;
        if seen.len() > MAX_SEEN {
            // Cheap cap: reset occasionally; hub buffer still dedups visually.
            seen.clear();
        }
        tokio::time::sleep(Duration::from_secs(cfg.news_poll_secs)).await;
    }
}

fn host_of(url: &str) -> String {
    url.split("//")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .map(|h| h.trim_start_matches("www.").trim_start_matches("feeds.").to_string())
        .unwrap_or_else(|| url.to_string())
}
