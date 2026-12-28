//! Headlines about one market, from the search behind Yahoo Finance's pages
//! and, where that has few or none (coins, futures), from its RSS feed.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use reqwest::{Method, Url};
use serde::Serialize;
use serde_json::{json, Value};

use super::id::{split_pair, MarketId};
use super::{int, mock, rows, text, Market, MarketError, Result};
use crate::model::now_ms;

const MOST: usize = 30;
/// With fewer the feed is asked as well.
const FEW: usize = 3;

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Item {
    title: String,
    publisher: String,
    link: String,
    ts: i64,
}

/// What Yahoo knows a market by: its own ticker, or for a coin its price in
/// dollars, without the count some contracts have in front (`1000PEPE`).
fn query_of(id: &MarketId) -> String {
    if let Some(spec) = id.yahoo() {
        return spec.ticker;
    }
    let base = split_pair(&id.code).map_or(id.code.as_str(), |p| p.0);
    let coin = base.trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{}-USD", if coin.is_empty() { base } else { coin })
}

/// An item worth showing, if it is one.
fn item(title: &str, publisher: &str, link: &str, ts: i64) -> Option<Item> {
    let (title, link) = (title.trim(), link.trim());
    // It ends up in a page to be clicked on: nothing but a web address.
    let web = Url::parse(link).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
    (!title.is_empty() && web)
        .then(|| Item { title: title.into(), publisher: publisher.trim().into(), link: link.into(), ts })
}

fn read_search(v: &Value) -> Vec<Item> {
    rows(&v["news"])
        .iter()
        .filter_map(|n| {
            item(text(&n["title"]), text(&n["publisher"]), text(&n["link"]), int(&n["providerPublishTime"])? * 1000)
        })
        .collect()
}

/// The same from the feed; none when it isn't one.
fn read_feed(xml: &[u8]) -> Option<Vec<Item>> {
    let feed = rss::Channel::read_from(xml).ok()?;
    let read = |i: &rss::Item| {
        let ts = chrono::DateTime::parse_from_rfc2822(i.pub_date()?.trim()).ok()?.timestamp_millis();
        // Where the reader came from, not part of the address: the search has
        // the same article without it.
        let link = i.link()?;
        let link = ["?.tsrc=rss", "&.tsrc=rss"].iter().find_map(|t| link.strip_suffix(t)).unwrap_or(link);
        let publisher = i.source().and_then(|s| s.title()).filter(|t| !t.trim().is_empty());
        item(i.title()?, publisher.unwrap_or("Yahoo Finance"), link, ts)
    };
    Some(feed.items().iter().filter_map(read).collect())
}

/// Both together, each article once, newest first.
fn merged(search: Vec<Item>, feed: Vec<Item>) -> Vec<Item> {
    let mut seen = HashSet::new();
    let mut items: Vec<Item> = search.into_iter().chain(feed).filter(|i| seen.insert(i.link.clone())).collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.ts));
    items.truncate(MOST);
    items
}

/// What there is of the two. One that failed is made up for by the other's
/// items, but with nothing at all it is told: "no news" would not be true.
fn either(search: Result<Vec<Item>>, feed: Result<Vec<Item>>) -> Result<Vec<Item>> {
    let failed = search.as_ref().err().or(feed.as_ref().err()).cloned();
    let items = merged(search.unwrap_or_default(), feed.unwrap_or_default());
    match failed {
        Some(e) if items.is_empty() => Err(e),
        _ => Ok(items),
    }
}

impl Market {
    async fn news_found(&self, q: &str) -> Result<Vec<Item>> {
        let query = [
            ("q", q.to_string()),
            ("quotesCount", "0".into()),
            ("newsCount", "20".into()),
            ("enableFuzzyQuery", "false".into()),
        ];
        let r = self.ask("query2.finance.yahoo.com", "/v1/finance/search", &query).await?;
        if !r.ok() {
            return Err(MarketError::Upstream(format!("Yahoo's news failed (HTTP {})", r.status)));
        }
        Ok(read_search(&r.body))
    }

    async fn news_fed(&self, q: &str) -> Result<Vec<Item>> {
        let query = [("s", q.to_string()), ("region", "US".into()), ("lang", "en-US".into())];
        let (status, xml) =
            self.up.raw(Method::GET, "feeds.finance.yahoo.com", "/rss/2.0/headline", &query, None).await?;
        if !(200..300).contains(&status) {
            return Err(MarketError::Upstream(format!("Yahoo's news feed failed (HTTP {status})")));
        }
        read_feed(&xml).ok_or_else(|| MarketError::Upstream("Yahoo's news feed can't be read".into()))
    }

    pub async fn news(&self, id: &MarketId) -> Result<Value> {
        let items = if self.mock {
            let one = |(title, publisher, link, ts)| json!({ "title": title, "publisher": publisher, "link": link, "ts": ts });
            Arc::new(json!(mock::news(id, now_ms()).into_iter().map(one).collect::<Vec<Value>>()))
        } else {
            let q = query_of(id);
            self.values
                .get(&format!("news|{q}"), Duration::from_secs(300), || async {
                    let found = self.news_found(&q).await;
                    let enough = found.as_ref().is_ok_and(|f| f.len() >= FEW);
                    let fed = if enough { Ok(Vec::new()) } else { self.news_fed(&q).await };
                    Ok(Arc::new(json!(either(found, fed)?)))
                })
                .await?
        };
        Ok(json!({ "id": id.to_string(), "items": *items }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_each_market_by_yahoos_name() {
        for (id, want) in [
            ("BINANCE:BTCUSDT", "BTC-USD"),
            ("BINANCE:1000PEPEUSDT.P", "PEPE-USD"),
            ("OKX:ETHBTC", "ETH-USD"),
            ("US:BRK-B", "BRK-B"),
            ("IDX:BBCA", "BBCA.JK"),
            ("IDX:COMPOSITE", "^JKSE"),
            ("FX:EURUSD", "EURUSD=X"),
            ("CME:ES", "ES=F"),
        ] {
            assert_eq!(query_of(&MarketId::parse(id).unwrap()), want, "{id}");
        }
    }

    #[test]
    fn keeps_only_titled_web_links() {
        let item = |title: &str, link: &str, t: i64| json!({"title": title, "publisher": " Reuters ", "link": link, "providerPublishTime": t});
        let v = json!({"news": [
            item("Older", "http://a.example/1", 100),
            item("Newer", "https://a.example/2", 200),
            item("  ", "https://a.example/3", 300),
            item("Script", "javascript:alert(1)", 300),
            item("Data", "data:text/html,x", 300),
            item("Path", "/quote/AAPL", 300),
            item("None", "", 300),
        ]});
        let read = |v: &Value| json!(merged(read_search(v), Vec::new()));
        let got = read(&v);
        assert_eq!(got.as_array().unwrap().len(), 2);
        assert_eq!(got[0], json!({"title": "Newer", "publisher": "Reuters", "link": "https://a.example/2", "ts": 200_000}));
        assert_eq!(got[1]["title"], "Older");
        assert_eq!(read(&json!({})), json!([]));
        let many: Vec<Value> = (0..50).map(|i| item("T", &format!("https://a.example/{i}"), i)).collect();
        assert_eq!(read(&json!({ "news": many })).as_array().unwrap().len(), MOST);
    }

    /// In the form of Yahoo's feed, with what may go wrong in one.
    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<rss version="2.0"><channel>
  <title>Yahoo! Finance: BTC-USD News</title><link>http://finance.yahoo.com/q/h?s=BTC-USD</link>
  <description>Latest Financial News for BTC-USD</description>
  <item><guid isPermaLink="false">1</guid><title>AT&amp;amp;T &amp; Bitcoin: what&#8217;s next &lt;now&gt;</title>
    <link>https://a.example/btc/?utm_source=yahoo&amp;utm_medium=x&amp;.tsrc=rss</link><pubDate>Mon, 28 Dec 2026 09:04:46 +0000</pubDate></item>
  <item><title><![CDATA[Older & quoted]]></title><link>https://a.example/old?.tsrc=rss</link>
    <pubDate>Mon, 28 Dec 2026 06:00:00 -0500</pubDate><source url="https://wire.example/">The Wire</source></item>
  <item><title>Script</title><link>javascript:alert(1)</link><pubDate>Mon, 28 Dec 2026 09:00:00 +0000</pubDate></item>
  <item><title> </title><link>https://a.example/untitled</link><pubDate>Mon, 28 Dec 2026 09:00:00 +0000</pubDate></item>
  <item><title>No date</title><link>https://a.example/undated</link></item>
  <item><title>No link</title><pubDate>Mon, 28 Dec 2026 09:00:00 +0000</pubDate></item>
</channel></rss>"#;

    #[test]
    fn reads_the_feed() {
        let got = read_feed(FEED.as_bytes()).unwrap();
        assert_eq!(json!(got), json!([
            {"title": "AT&amp;T & Bitcoin: what’s next <now>", "publisher": "Yahoo Finance",
             "link": "https://a.example/btc/?utm_source=yahoo&utm_medium=x", "ts": 1_798_448_686_000i64},
            {"title": "Older & quoted", "publisher": "The Wire", "link": "https://a.example/old", "ts": 1_798_455_600_000i64},
        ]));
        let none = r#"<rss version="2.0"><channel><title>x</title><link>x</link><description>x</description></channel></rss>"#;
        assert_eq!(read_feed(none.as_bytes()), Some(Vec::new()));
        assert_eq!(read_feed(b"<html><body>Sorry</body></html>"), None);
    }

    #[test]
    fn joins_both_sources() {
        let at = |link: &str, publisher: &str, ts| item("T", publisher, link, ts).unwrap();
        let search = vec![at("https://a.example/1", "Reuters", 5)];
        let feed = vec![at("https://a.example/2", "Yahoo Finance", 9), at("https://a.example/1", "Yahoo Finance", 5)];
        let got = either(Ok(search.clone()), Ok(feed.clone())).unwrap();
        let brief: Vec<_> = got.iter().map(|i| (i.link.as_str(), i.publisher.as_str())).collect();
        assert_eq!(brief, [("https://a.example/2", "Yahoo Finance"), ("https://a.example/1", "Reuters")]);
        // One is enough; with neither the reader is told why.
        let down = || Err(MarketError::Upstream("down".into()));
        assert_eq!(either(down(), Ok(feed.clone())).unwrap().len(), 2);
        assert_eq!(either(Ok(search), down()).unwrap().len(), 1);
        assert!(either(Ok(Vec::new()), down()).is_err() && either(down(), Ok(Vec::new())).is_err());
        assert_eq!(either(Ok(Vec::new()), Ok(Vec::new())).unwrap(), []);
    }

    #[tokio::test]
    async fn has_items_offline() {
        let m = Market::new(true).unwrap();
        let v = m.news(&MarketId::parse("US:AAPL").unwrap()).await.unwrap();
        assert_eq!((v["id"].as_str(), v["items"].as_array().unwrap().len()), (Some("US:AAPL"), 4));
    }
}
