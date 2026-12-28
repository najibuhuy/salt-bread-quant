//! `/ws/market`: a client says what it watches, the server pushes it. Each
//! client has a box of its own where what is not sent yet is replaced by what
//! is newer, so a slow one falls behind alone and never by much.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::id::MarketId;
use super::interval::Interval;
use super::liqs::Liq;
use super::session::Session;
use super::stream::{Event, Sink, Streams, Topic, Watch};
use super::{Bar, MarketError, Quote, Trade};
use crate::api::AppState;

const MOST_CLIENTS: usize = 500;
/// Charts, books and tapes of one client; its quote list has its own limit.
const MOST_WATCHES: usize = 100;
const MOST_QUOTES: usize = 300;
/// What waits for a slow client at most.
const MOST_BARS: usize = 1000;
const MOST_TRADES: usize = 1000;
const MOST_ERRORS: usize = 100;
/// Sends are this far apart, so that a busy minute is a few messages.
const PACE: Duration = Duration::from_millis(80);
/// A client that takes nothing for this long is gone.
const STUCK: Duration = Duration::from_secs(20);

static CLIENTS: AtomicUsize = AtomicUsize::new(0);

pub async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    if CLIENTS.load(Ordering::Relaxed) >= MOST_CLIENTS {
        return MarketError::Upstream("too many clients".into()).into_response();
    }
    ws.max_message_size(64 * 1024).on_upgrade(move |socket| async move {
        CLIENTS.fetch_add(1, Ordering::Relaxed);
        client(socket, state.streams.clone()).await;
        CLIENTS.fetch_sub(1, Ordering::Relaxed);
    })
}

#[derive(Default)]
struct Waiting {
    /// By market, interval and session: the bars that changed, each as it is now.
    bars: HashMap<Topic, VecDeque<(Bar, bool)>>,
    /// The newest message of each book.
    books: HashMap<Topic, Arc<str>>,
    trades: HashMap<Topic, VecDeque<Trade>>,
    liqs: HashMap<Topic, VecDeque<Liq>>,
    quotes: BTreeMap<String, Arc<Quote>>,
    errors: VecDeque<String>,
    /// The request each topic came with, for its errors.
    asked: HashMap<Topic, Value>,
}

#[derive(Default)]
struct Outbox {
    waiting: Mutex<Waiting>,
    wake: Notify,
}

fn keep<T>(q: &mut VecDeque<T>, most: usize) {
    let over = q.len().saturating_sub(most);
    q.drain(..over);
}

impl Sink for Outbox {
    fn push(&self, topic: &Topic, event: &Event) {
        let mut w = self.waiting.lock().expect("outbox lock");
        match event {
            Event::Bar { bar, closed } => {
                let q = w.bars.entry(topic.clone()).or_default();
                match q.back_mut() {
                    Some(last) if last.0.t == bar.t => *last = (*bar, *closed),
                    _ => q.push_back((*bar, *closed)),
                }
                keep(q, MOST_BARS);
            }
            Event::Text(text) => {
                w.books.insert(topic.clone(), text.clone());
            }
            Event::Trades(t) => {
                let q = w.trades.entry(topic.clone()).or_default();
                q.extend(t.iter().copied());
                keep(q, MOST_TRADES);
            }
            Event::Liqs(l) => {
                let q = w.liqs.entry(topic.clone()).or_default();
                q.extend(l.iter().copied());
                keep(q, MOST_TRADES);
            }
            Event::Quote(q) => {
                w.quotes.insert(q.id.clone(), q.clone());
            }
            Event::Error { message, .. } => {
                let asked = w.asked.get(topic).cloned().unwrap_or(Value::Null);
                w.errors.push_back(json!({ "ch": "error", "for": asked, "error": message }).to_string());
                keep(&mut w.errors, MOST_ERRORS);
            }
        }
        drop(w);
        self.wake.notify_one();
    }
}

impl Outbox {
    /// Everything that waits, as messages.
    fn take(&self) -> Vec<String> {
        let mut w = self.waiting.lock().expect("outbox lock");
        let mut out: Vec<String> = w.errors.drain(..).collect();
        for (topic, bars) in w.bars.drain() {
            let Topic::Bars(id, iv, session) = &topic else { continue };
            let (id, iv) = (id.to_string(), iv.to_string());
            out.extend(bars.into_iter().map(|(bar, closed)| {
                let mut m = json!({ "ch": "bars", "id": id, "interval": iv, "bar": bar, "closed": closed });
                if let Some(s) = session.name() {
                    m["session"] = s.into();
                }
                m.to_string()
            }));
        }
        out.extend(w.books.drain().map(|(_, text)| text.to_string()));
        for (topic, trades) in w.trades.drain() {
            let Topic::Trades(id) = &topic else { continue };
            out.push(json!({ "ch": "trades", "id": id.to_string(), "trades": trades }).to_string());
        }
        for (topic, liqs) in w.liqs.drain() {
            let Topic::Liqs(id) = &topic else { continue };
            out.push(json!({ "ch": "liqs", "id": id.to_string(), "liqs": liqs }).to_string());
        }
        if !w.quotes.is_empty() {
            let quotes: Vec<Arc<Quote>> = std::mem::take(&mut w.quotes).into_values().collect();
            let quotes: Vec<&Quote> = quotes.iter().map(|q| &**q).collect();
            out.push(json!({ "ch": "quotes", "quotes": quotes }).to_string());
        }
        out
    }

    fn error(&self, asked: &Value, message: &str) {
        let mut w = self.waiting.lock().expect("outbox lock");
        w.errors.push_back(json!({ "ch": "error", "for": asked, "error": message }).to_string());
        keep(&mut w.errors, MOST_ERRORS);
        drop(w);
        self.wake.notify_one();
    }

    /// Drops what still waits of a topic no longer watched.
    fn forget(&self, topic: &Topic) {
        let mut w = self.waiting.lock().expect("outbox lock");
        w.bars.remove(topic);
        w.books.remove(topic);
        w.trades.remove(topic);
        w.liqs.remove(topic);
        w.asked.remove(topic);
        if let Topic::Quote(id) = topic {
            w.quotes.remove(&id.to_string());
        }
    }
}

/// What a request asks to begin or end watching.
#[derive(Debug, PartialEq)]
enum Request {
    One(bool, Topic),
    /// The whole new quote list, with what is wrong with some of it.
    Quotes(bool, Vec<Result<MarketId, (String, String)>>),
}

fn parse(v: &Value) -> Result<Request, String> {
    let on = match v["op"].as_str() {
        Some("sub") => true,
        Some("unsub") => false,
        _ => return Err("op must be sub or unsub".into()),
    };
    let id = || MarketId::parse(v["id"].as_str().unwrap_or("")).map_err(|e| e.to_string());
    Ok(match v["ch"].as_str() {
        Some("bars") => {
            let key = v["interval"].as_str().unwrap_or("");
            let iv = Interval::parse(key).ok_or_else(|| format!("bad interval {:?}", key.chars().take(12).collect::<String>()))?;
            let session = match &v["session"] {
                Value::Null => Session::Usual,
                s => Session::parse(Some(s.as_str().unwrap_or("?"))).map_err(|e| e.to_string())?,
            };
            Request::One(on, Topic::Bars(id()?, iv, session))
        }
        Some("depth") => Request::One(on, Topic::Depth(id()?)),
        Some("book") => Request::One(on, Topic::Book(id()?)),
        Some("trades") => Request::One(on, Topic::Trades(id()?)),
        Some("liqs") => Request::One(on, Topic::Liqs(id()?)),
        Some("quotes") => {
            let ids = v["ids"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            if ids.len() > MOST_QUOTES {
                return Err(format!("at most {MOST_QUOTES} quotes"));
            }
            Request::Quotes(on, ids.iter().map(|i| {
                let raw = i.as_str().unwrap_or("");
                MarketId::parse(raw).map_err(|e| (raw.chars().take(64).collect(), e.to_string()))
            }).collect())
        }
        _ => return Err("ch must be bars, depth, book, trades, liqs or quotes".into()),
    })
}

async fn client(socket: WebSocket, streams: Arc<Streams>) {
    let (mut tx, mut rx) = socket.split();
    let outbox = Arc::new(Outbox::default());
    let box_ = outbox.clone();
    // Sends on its own, so that reading what the client asks never waits.
    let mut sender = tokio::spawn(async move {
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        loop {
            let messages = tokio::select! {
                _ = box_.wake.notified() => box_.take().into_iter().map(|t| Message::Text(t.into())).collect(),
                _ = ping.tick() => vec![Message::Ping(Vec::new().into())],
            };
            let sending = async {
                for m in messages {
                    tx.feed(m).await?;
                }
                tx.flush().await
            };
            match tokio::time::timeout(STUCK, sending).await {
                Ok(Ok(())) => {}
                _ => return,
            }
            tokio::time::sleep(PACE).await;
        }
    });

    let mut watches: HashMap<Topic, Watch> = HashMap::new();
    let mut quotes: HashMap<Topic, Watch> = HashMap::new();
    loop {
        let m = tokio::select! {
            m = rx.next() => m,
            _ = &mut sender => break,
        };
        let text = match m {
            Some(Ok(Message::Text(t))) => t,
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
            _ => continue,
        };
        let Ok(asked) = serde_json::from_str::<Value>(&text) else {
            outbox.error(&Value::Null, "not JSON");
            continue;
        };
        match parse(&asked) {
            Err(e) => outbox.error(&asked, &e),
            Ok(Request::One(false, topic)) => {
                watches.remove(&topic);
                outbox.forget(&topic);
            }
            Ok(Request::One(true, topic)) => {
                if watches.len() >= MOST_WATCHES && !watches.contains_key(&topic) {
                    outbox.error(&asked, &format!("at most {MOST_WATCHES} subscriptions a connection"));
                    continue;
                }
                watch(&streams, &outbox, &mut watches, topic, asked);
            }
            Ok(Request::Quotes(on, ids)) => {
                let mut wanted = Vec::new();
                for id in ids {
                    match id {
                        Ok(id) => wanted.push(Topic::Quote(id)),
                        Err((raw, e)) => outbox.error(&json!({ "op": "sub", "ch": "quotes", "ids": [raw] }), &e),
                    }
                }
                // A new list replaces the old: only the difference is touched.
                // Without ids, unsubscribing ends them all.
                let gone: Vec<Topic> = match on {
                    true => quotes.keys().filter(|t| !wanted.contains(t)).cloned().collect(),
                    false if wanted.is_empty() => quotes.keys().cloned().collect(),
                    false => wanted.clone(),
                };
                for t in gone {
                    quotes.remove(&t);
                    outbox.forget(&t);
                }
                if on {
                    for t in wanted {
                        let Topic::Quote(id) = &t else { continue };
                        let one = json!({ "op": "sub", "ch": "quotes", "ids": [id.to_string()] });
                        watch(&streams, &outbox, &mut quotes, t, one);
                    }
                }
            }
        }
    }
    sender.abort();
}

fn watch(streams: &Arc<Streams>, outbox: &Arc<Outbox>, watches: &mut HashMap<Topic, Watch>, topic: Topic, asked: Value) {
    // Asked for again after an error, it is begun again.
    if watches.contains_key(&topic) && streams.follows(&topic) {
        return;
    }
    outbox.waiting.lock().expect("outbox lock").asked.insert(topic.clone(), asked.clone());
    match streams.watch(topic.clone(), outbox.clone()) {
        Ok(w) => {
            watches.insert(topic, w);
        }
        Err(e) => outbox.error(&asked, &e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> MarketId {
        MarketId::parse(s).unwrap()
    }

    #[test]
    fn reads_requests() {
        let iv = Interval::parse("1m").unwrap();
        let ok = |v: Value| parse(&v).unwrap();
        assert_eq!(ok(json!({"op":"sub","ch":"bars","id":"BINANCE:BTCUSDT","interval":"1m"})),
            Request::One(true, Topic::Bars(id("BINANCE:BTCUSDT"), iv, Session::Usual)));
        // As asked, though it means nothing there: its messages say so too.
        assert_eq!(ok(json!({"op":"sub","ch":"bars","id":"BINANCE:BTCUSDT","interval":"1m","session":"rth"})),
            Request::One(true, Topic::Bars(id("BINANCE:BTCUSDT"), iv, Session::Rth)));
        assert_eq!(ok(json!({"op":"sub","ch":"liqs","id":"BINANCE:BTCUSDT.P"})), Request::One(true, Topic::Liqs(id("BINANCE:BTCUSDT.P"))));
        assert_eq!(ok(json!({"op":"unsub","ch":"depth","id":"BINANCE:BTCUSDT"})), Request::One(false, Topic::Depth(id("BINANCE:BTCUSDT"))));
        let Request::Quotes(true, ids) = ok(json!({"op":"sub","ch":"quotes","ids":["US:AAPL","nope"]})) else { panic!() };
        assert!(ids[0].is_ok() && ids[1].is_err());
        for bad in [json!({"op":"sub"}), json!({"ch":"bars"}), json!({"op":"sub","ch":"bars","id":"BINANCE:BTCUSDT"}),
                    json!({"op":"sub","ch":"bars","id":"CME:ES","interval":"1h","session":"eth"}),
                    json!({"op":"sub","ch":"bars","id":"CME:ES","interval":"1h","session":7}),
                    json!({"op":"sub","ch":"depth","id":"x"}), json!(7)] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_slow_client_gets_the_newest() {
        let o = Outbox::default();
        let bars = Topic::Bars(id("BINANCE:BTCUSDT"), Interval::parse("1m").unwrap(), Session::Usual);
        let bar = |t: i64, c: f64| Bar { t, o: 1.0, h: 9.0, l: 1.0, c, v: 1.0 };
        for i in 0..50 {
            o.push(&bars, &Event::Bar { bar: bar(60_000, i as f64), closed: false });
        }
        o.push(&bars, &Event::Bar { bar: bar(60_000, 50.0), closed: true });
        o.push(&bars, &Event::Bar { bar: bar(120_000, 51.0), closed: false });
        let depth = Topic::Depth(id("BINANCE:BTCUSDT"));
        o.push(&depth, &Event::Text("old".into()));
        o.push(&depth, &Event::Text("new".into()));
        let got = o.take();
        assert_eq!(got.len(), 3, "{got:?}");
        let first: Value = serde_json::from_str(&got[0]).unwrap();
        assert_eq!((first["bar"][4].as_f64(), first["closed"].as_bool()), (Some(50.0), Some(true)), "a close is never skipped");
        assert_eq!(got[2], "new");
        assert!(o.take().is_empty());
        // Nothing of what was given up comes after.
        o.push(&depth, &Event::Text("late".into()));
        o.forget(&depth);
        assert!(o.take().is_empty());
    }

    #[test]
    fn bars_of_a_session_say_so() {
        let o = Outbox::default();
        let bar = Bar { t: 0, o: 1.0, h: 1.0, l: 1.0, c: 1.0, v: 1.0 };
        let topic = |s| Topic::Bars(id("CME:ES"), Interval::parse("1h").unwrap(), s);
        for s in [Session::Usual, Session::Rth] {
            o.push(&topic(s), &Event::Bar { bar, closed: false });
        }
        let got: Vec<Value> = o.take().iter().map(|t| serde_json::from_str(t).unwrap()).collect();
        assert_eq!(got.len(), 2, "one doesn't replace the other");
        assert!(got.iter().any(|m| m["session"] == "rth") && got.iter().any(|m| m.get("session").is_none()));
    }

    #[test]
    fn what_waits_is_bounded() {
        let o = Outbox::default();
        let topic = Topic::Trades(id("BINANCE:BTCUSDT"));
        let trades: Vec<Trade> = (0..700).map(|k| Trade { t: k, price: 1.0, qty: 1.0, buy: true, key: k }).collect();
        for _ in 0..5 {
            o.push(&topic, &Event::Trades(Arc::new(trades.clone())));
            o.push(&topic, &Event::Error { message: "x".into(), ended: false });
        }
        assert_eq!(o.waiting.lock().unwrap().trades[&topic].len(), MOST_TRADES);
    }
}
