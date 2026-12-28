//! One WebSocket to each exchange, shared by everything followed there:
//! opened when the first thing is, closed when the last one isn't any more.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::time::{sleep, sleep_until, timeout, Instant};
use tokio_tungstenite::{client_async_tls, connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

use super::proxy::Proxy;
use super::{int, text, Market};

/// Where a channel is served. Binance has perpetuals' books on an address of
/// their own, OKX its candles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Endpoint {
    BinanceSpot,
    BinancePerp,
    BinancePerpBook,
    BybitSpot,
    BybitLinear,
    OkxPublic,
    OkxBusiness,
}

/// What a follower is told of its channel.
#[derive(Clone, Debug)]
pub enum Signal {
    /// It is live: what comes next continues from now.
    Up(Arc<str>),
    /// It is not, for now; ask over REST meanwhile.
    Down(Arc<str>),
    Message(Arc<str>, Arc<Value>),
}

/// Messages a follower may be behind by.
pub const BACKLOG: usize = 4096;
/// Enough to notice the last follower was only changing its mind.
const LINGER: Duration = Duration::from_secs(3);

enum Command {
    Follow { arg: Arc<str>, key: u64, tx: mpsc::Sender<Signal> },
    Leave { arg: Arc<str>, key: u64 },
    /// Subscribes again, for a fresh snapshot of a book.
    Renew(Arc<str>),
}

impl Endpoint {
    fn urls(self, binance: &str) -> Vec<String> {
        let one = |u: &str| vec![u.to_string()];
        match self {
            Endpoint::BinanceSpot => {
                let mut urls = vec![format!("{binance}/stream")];
                let open = "wss://data-stream.binance.vision/stream".to_string();
                if !urls.contains(&open) {
                    urls.push(open); // market data only, and not geo-blocked
                }
                urls
            }
            Endpoint::BinancePerp => one("wss://fstream.binance.com/market/stream"),
            Endpoint::BinancePerpBook => one("wss://fstream.binance.com/public/stream"),
            Endpoint::BybitSpot => one("wss://stream.bybit.com/v5/public/spot"),
            Endpoint::BybitLinear => one("wss://stream.bybit.com/v5/public/linear"),
            Endpoint::OkxPublic => one("wss://ws.okx.com:8443/ws/v5/public"),
            Endpoint::OkxBusiness => one("wss://ws.okx.com:8443/ws/v5/business"),
        }
    }

    /// The `ex` of its markets.
    fn exchange(self) -> &'static str {
        match self {
            Endpoint::BinanceSpot | Endpoint::BinancePerp | Endpoint::BinancePerpBook => "BINANCE",
            Endpoint::BybitSpot | Endpoint::BybitLinear => "BYBIT",
            Endpoint::OkxPublic | Endpoint::OkxBusiness => "OKX",
        }
    }

    fn binance(self) -> bool {
        matches!(self, Endpoint::BinanceSpot | Endpoint::BinancePerp | Endpoint::BinancePerpBook)
    }

    fn okx(self) -> bool {
        matches!(self, Endpoint::OkxPublic | Endpoint::OkxBusiness)
    }

    /// The frames that begin or end following `args`; `id` numbers them.
    fn frames(self, args: &[Arc<str>], on: bool, id: &mut u64) -> Vec<(u64, Vec<Arc<str>>, String)> {
        // Binance takes few messages a second and many streams in one; the
        // others say which was wrong only when asked one at a time.
        let per = if self.binance() { 100 } else { 1 };
        args.chunks(per)
            .map(|chunk| {
                *id += 1;
                let frame = if self.binance() {
                    json!({ "method": if on { "SUBSCRIBE" } else { "UNSUBSCRIBE" }, "params": chunk, "id": *id })
                } else if self.okx() {
                    let (channel, inst) = chunk[0].split_once('|').unwrap_or((&*chunk[0], ""));
                    json!({ "id": id.to_string(), "op": if on { "subscribe" } else { "unsubscribe" },
                            "args": [{ "channel": channel, "instId": inst }] })
                } else {
                    json!({ "req_id": id.to_string(), "op": if on { "subscribe" } else { "unsubscribe" }, "args": chunk })
                };
                (*id, chunk.to_vec(), frame.to_string())
            })
            .collect()
    }

    /// The channel a message belongs to.
    fn arg_of(self, v: &Value) -> Option<String> {
        if self.binance() {
            v["stream"].as_str().map(str::to_string)
        } else if self.okx() {
            if !v["event"].is_null() || v["data"].is_null() {
                return None;
            }
            Some(format!("{}|{}", text(&v["arg"]["channel"]), text(&v["arg"]["instId"])))
        } else {
            v["topic"].as_str().map(str::to_string)
        }
    }

    /// An answer to one of our frames: its number, and what was wrong.
    fn reply(self, v: &Value) -> Option<(u64, Option<String>)> {
        if self.binance() {
            let id = v["id"].as_u64()?;
            let wrong = (!v["error"].is_null()).then(|| text(&v["error"]["msg"]).to_string());
            Some((id, wrong))
        } else if self.okx() {
            let id = int(&v["id"])? as u64;
            match text(&v["event"]) {
                "subscribe" | "unsubscribe" => Some((id, None)),
                "error" => Some((id, Some(text(&v["msg"]).to_string()))),
                _ => None,
            }
        } else {
            let id = int(&v["req_id"])? as u64;
            let ok = v["success"].as_bool()?;
            Some((id, (!ok).then(|| text(&v["ret_msg"]).to_string())))
        }
    }

    /// What keeps the line open, and how often. Binance pings us instead.
    fn ping(self) -> Option<&'static str> {
        if self.binance() {
            None
        } else if self.okx() {
            Some("ping")
        } else {
            Some(r#"{"op":"ping"}"#)
        }
    }

    /// Without a word for this long, not even a ping, the line is dead.
    fn silence(self) -> Duration {
        Duration::from_secs(match self {
            Endpoint::BinancePerp | Endpoint::BinancePerpBook => 240, // pinged every 3 minutes
            Endpoint::BinanceSpot => 60,                              // every 20 seconds
            _ => 45,                                                  // answers ours, every 20
        })
    }
}

/// The lines to every exchange.
pub struct Muxes {
    binance: String,
    market: Arc<Market>,
    lines: Mutex<HashMap<Endpoint, mpsc::UnboundedSender<Command>>>,
    next: std::sync::atomic::AtomicU64,
}

/// A followed channel; dropping it ends that.
pub struct Line {
    arg: Arc<str>,
    key: u64,
    tx: mpsc::UnboundedSender<Command>,
}

impl Line {
    pub fn renew(&self) {
        let _ = self.tx.send(Command::Renew(self.arg.clone()));
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Leave { arg: self.arg.clone(), key: self.key });
    }
}

impl Muxes {
    pub fn new(binance_ws_base: &str, market: Arc<Market>) -> Self {
        Self { binance: binance_ws_base.to_string(), market, lines: Mutex::default(), next: Default::default() }
    }

    /// Follows a channel, its messages sent to `tx`.
    pub fn follow(&self, at: Endpoint, arg: &str, tx: mpsc::Sender<Signal>) -> Line {
        let line = self
            .lines
            .lock()
            .expect("mux lock")
            .entry(at)
            .or_insert_with(|| {
                let (tx, rx) = mpsc::unbounded_channel();
                tokio::spawn(run(at, at.urls(&self.binance), self.market.clone(), rx));
                tx
            })
            .clone();
        let key = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let arg: Arc<str> = arg.into();
        let _ = line.send(Command::Follow { arg: arg.clone(), key, tx });
        Line { arg, key, tx: line }
    }
}

struct Follower {
    key: u64,
    tx: mpsc::Sender<Signal>,
    /// Fell behind and missed messages: it is told to start afresh.
    lost: bool,
}

impl Follower {
    fn tell(&mut self, s: Signal) {
        let arg = match &s {
            Signal::Up(a) | Signal::Down(a) | Signal::Message(a, _) => a.clone(),
        };
        if self.lost {
            if self.tx.capacity() < BACKLOG / 2 || self.tx.try_send(Signal::Up(arg)).is_err() {
                return;
            }
            self.lost = false;
        }
        if let Err(TrySendError::Full(_)) = self.tx.try_send(s) {
            self.lost = true;
        }
    }
}

/// A channel and who follows it: bars of 1 and of 7 minutes are both made of
/// the exchange's 1.
#[derive(Default)]
struct Channel {
    followers: Vec<Follower>,
    up: bool,
}

impl Channel {
    fn tell(&mut self, s: &Signal) {
        for f in &mut self.followers {
            f.tell(s.clone());
        }
    }
}

#[derive(Default)]
struct Followed {
    by: HashMap<Arc<str>, Channel>,
}

impl Followed {
    /// What a command changes on the line: channels to begin and to end.
    fn apply(&mut self, c: Command, begin: &mut Vec<Arc<str>>, end: &mut Vec<Arc<str>>) {
        match c {
            Command::Follow { arg, key, tx } => {
                let mut f = Follower { key, tx, lost: false };
                if let Some(c) = self.by.get_mut(&arg) {
                    if c.up {
                        f.tell(Signal::Up(arg));
                    }
                    c.followers.push(f);
                    return;
                }
                self.by.insert(arg.clone(), Channel { followers: vec![f], up: false });
                end.retain(|a| *a != arg);
                begin.push(arg);
            }
            Command::Leave { arg, key } => {
                let Some(c) = self.by.get_mut(&arg) else { return };
                c.followers.retain(|f| f.key != key);
                if c.followers.is_empty() {
                    self.by.remove(&arg);
                    begin.retain(|a| *a != arg);
                    end.push(arg);
                }
            }
            Command::Renew(arg) => {
                if let Some(c) = self.by.get_mut(&arg) {
                    c.up = false;
                    end.push(arg.clone());
                    begin.push(arg);
                }
            }
        }
    }

    fn up(&mut self, arg: &str) {
        if let Some(c) = self.by.get_mut(arg).filter(|c| !c.up) {
            c.up = true;
            c.tell(&Signal::Up(arg.into()));
        }
    }

    fn down(&mut self, arg: &str) {
        if let Some(c) = self.by.get_mut(arg) {
            c.up = false;
            c.tell(&Signal::Down(arg.into()));
        }
    }

    fn all_down(&mut self) {
        for (a, c) in &mut self.by {
            c.up = false;
            c.tell(&Signal::Down(a.clone()));
        }
    }
}

async fn run(at: Endpoint, urls: Vec<String>, market: Arc<Market>, mut rx: mpsc::UnboundedReceiver<Command>) {
    let mut followed = Followed::default();
    let mut failures = 0u32;
    let mut host = 0usize;
    let (mut b, mut e) = (Vec::new(), Vec::new());
    loop {
        while followed.by.is_empty() {
            let Some(c) = rx.recv().await else { return };
            followed.apply(c, &mut b, &mut e);
        }
        let url = &urls[host % urls.len()];
        let began = Instant::now();
        // Another address is worth trying soon: a blocked one never answers.
        let patience = Duration::from_secs(if urls.len() > 1 { 4 } else { 10 });
        let ended = connection(at, url, patience, &market, &mut followed, &mut rx).await;
        match ended {
            Ended::Idle => {
                tracing::debug!("market: {at:?}: closed, nobody follows");
                failures = 0;
                continue;
            }
            Ended::Shut => return,
            Ended::Lost(why) => {
                tracing::debug!("market: {at:?} at {url}: {why}");
                host += 1;
                if began.elapsed() > Duration::from_secs(60) {
                    failures = 0;
                }
            }
        }
        followed.all_down();
        // 1, 2, 4… 60 seconds, a little apart from others doing the same.
        let wait = Duration::from_millis((1000u64 << failures.min(6)).min(60_000) + began.elapsed().subsec_millis() as u64 % 500);
        failures += 1;
        let until = Instant::now() + wait;
        loop {
            tokio::select! {
                _ = sleep_until(until) => break,
                c = rx.recv() => {
                    let Some(c) = c else { return };
                    let newcomer = match &c { Command::Follow { arg, .. } => Some(arg.clone()), _ => None };
                    followed.apply(c, &mut b, &mut e);
                    // It must not wait for a line that isn't there.
                    if let Some(a) = newcomer { followed.down(&a) }
                }
            }
        }
    }
}

enum Ended {
    Idle,
    Shut,
    Lost(String),
}

/// Connects, through the proxy where one is on the way.
async fn open(url: &str, proxy: Option<&Proxy>) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let Some(p) = proxy else {
        return connect_async(url).await.map(|c| c.0).map_err(|e| format!("no connection: {e}"));
    };
    let to = Url::parse(url).map_err(|_| "not an address".to_string())?;
    let (host, port) = (to.host_str().unwrap_or_default(), to.port_or_known_default().unwrap_or(443));
    let tcp = p.tunnel(host, port).await?;
    client_async_tls(url, tcp).await.map(|c| c.0).map_err(|e| format!("{host} can't be reached through {p} ({e})"))
}

async fn connection(
    at: Endpoint,
    url: &str,
    patience: Duration,
    market: &Market,
    followed: &mut Followed,
    rx: &mut mpsc::UnboundedReceiver<Command>,
) -> Ended {
    let (mut begin, mut end): (Vec<Arc<str>>, Vec<Arc<str>>) = (Vec::new(), Vec::new());
    let host = Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    let proxy = market.up.proxy(&host);
    let connecting = timeout(patience, open(url, proxy));
    tokio::pin!(connecting);
    let ws = loop {
        tokio::select! {
            r = &mut connecting => {
                let why = match (r, proxy) {
                    (Ok(Ok(ws)), _) => break ws,
                    (Ok(Err(e)), _) => e,
                    (Err(_), Some(p)) => format!("{p} didn't connect to {host} in time"),
                    (Err(_), None) => format!("no connection in {}s", patience.as_secs()),
                };
                if proxy.is_some() {
                    market.stuck.insert(at.exchange(), why.clone());
                }
                return Ended::Lost(why);
            }
            c = rx.recv() => match c {
                Some(c) => followed.apply(c, &mut begin, &mut end),
                None => return Ended::Shut,
            },
        }
    };
    market.stuck.remove(at.exchange());
    tracing::debug!("market: {at:?} connected to {url}");
    let (mut tx, mut messages) = ws.split();
    begin = followed.by.keys().cloned().collect();
    end.clear();

    let mut id = 0u64;
    let mut asked: HashMap<u64, Vec<Arc<str>>> = HashMap::new();
    let mut heard = Instant::now();
    let mut idle: Option<Instant> = None;
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    // Changes are sent together, a few times a second at most.
    let mut flush = Instant::now();
    loop {
        tokio::select! {
            m = messages.next() => {
                heard = Instant::now();
                let text = match m {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(c))) => return Ended::Lost(format!("closed: {c:?}")),
                    Some(Ok(_)) => continue, // pings are answered by the library
                    Some(Err(e)) => return Ended::Lost(e.to_string()),
                    None => return Ended::Lost("closed".into()),
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(arg) = at.arg_of(&v) {
                    followed.up(&arg);
                    if let Some(c) = followed.by.get_mut(arg.as_str()) {
                        c.tell(&Signal::Message(arg.into(), Arc::new(v)));
                    }
                } else if let Some((n, wrong)) = at.reply(&v) {
                    for arg in asked.remove(&n).unwrap_or_default() {
                        match &wrong {
                            None => followed.up(&arg),
                            Some(w) => {
                                tracing::debug!("market: {at:?} refused {arg}: {w}");
                                followed.down(&arg);
                            }
                        }
                    }
                }
            }
            c = rx.recv() => {
                let Some(c) = c else { return Ended::Shut };
                if begin.is_empty() && end.is_empty() {
                    flush = flush.max(Instant::now() + Duration::from_millis(30));
                }
                followed.apply(c, &mut begin, &mut end);
                idle = followed.by.is_empty().then(|| idle.unwrap_or(Instant::now() + LINGER));
            }
            _ = sleep_until(flush), if !(begin.is_empty() && end.is_empty()) => {
                let ends = at.frames(&std::mem::take(&mut end), false, &mut id);
                let begins = at.frames(&std::mem::take(&mut begin), true, &mut id);
                for (n, args, frame) in ends.into_iter().map(|f| (f, false)).chain(begins.into_iter().map(|f| (f, true)))
                    .map(|((n, args, frame), on)| (n, if on { args } else { Vec::new() }, frame)) {
                    asked.insert(n, args);
                    if let Err(e) = tx.send(Message::Text(frame.into())).await {
                        return Ended::Lost(e.to_string());
                    }
                    if at.binance() {
                        sleep(Duration::from_millis(210)).await; // five a second is the limit
                    }
                }
                flush = Instant::now() + Duration::from_millis(250);
            }
            _ = ping.tick() => {
                if heard.elapsed() > at.silence() {
                    return Ended::Lost("went silent".into());
                }
                if let Some(p) = at.ping() {
                    if let Err(e) = tx.send(Message::Text(p.into())).await {
                        return Ended::Lost(e.to_string());
                    }
                }
            }
            _ = sleep_until(idle.unwrap_or_else(Instant::now)), if idle.is_some() => {
                let _ = tx.send(Message::Close(None)).await;
                return Ended::Idle;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<Arc<str>> {
        a.iter().map(|s| Arc::from(*s)).collect()
    }

    #[test]
    fn asks_each_exchange_its_way() {
        let mut id = 0;
        let f = Endpoint::BinanceSpot.frames(&args(&["btcusdt@trade", "ethusdt@trade"]), true, &mut id);
        assert_eq!(f.len(), 1);
        assert_eq!(serde_json::from_str::<Value>(&f[0].2).unwrap(),
            json!({"method": "SUBSCRIBE", "params": ["btcusdt@trade", "ethusdt@trade"], "id": 1}));
        let f = Endpoint::BybitLinear.frames(&args(&["kline.1.BTCUSDT", "tickers.BTCUSDT"]), true, &mut id);
        assert_eq!((f.len(), f[1].0), (2, 3));
        let f = Endpoint::OkxPublic.frames(&args(&["trades|BTC-USDT-SWAP"]), false, &mut id);
        assert_eq!(serde_json::from_str::<Value>(&f[0].2).unwrap(),
            json!({"id": "4", "op": "unsubscribe", "args": [{"channel": "trades", "instId": "BTC-USDT-SWAP"}]}));
    }

    #[test]
    fn knows_whose_a_message_is() {
        assert_eq!(Endpoint::BinanceSpot.arg_of(&json!({"stream": "btcusdt@trade", "data": {}})).as_deref(), Some("btcusdt@trade"));
        assert_eq!(Endpoint::BybitSpot.arg_of(&json!({"topic": "kline.1.BTCUSDT", "data": []})).as_deref(), Some("kline.1.BTCUSDT"));
        let okx = json!({"arg": {"channel": "candle1m", "instId": "BTC-USDT"}, "data": []});
        assert_eq!(Endpoint::OkxBusiness.arg_of(&okx).as_deref(), Some("candle1m|BTC-USDT"));
        assert_eq!(Endpoint::OkxPublic.arg_of(&json!({"event": "subscribe", "arg": {"channel": "trades"}})), None);
    }

    #[test]
    fn reads_the_answers() {
        assert_eq!(Endpoint::BinanceSpot.reply(&json!({"result": null, "id": 3})), Some((3, None)));
        assert_eq!(Endpoint::BinanceSpot.reply(&json!({"error": {"code": 2, "msg": "bad"}, "id": 3})), Some((3, Some("bad".into()))));
        assert_eq!(Endpoint::BybitSpot.reply(&json!({"success": false, "ret_msg": "no", "req_id": "7", "op": "subscribe"})), Some((7, Some("no".into()))));
        assert_eq!(Endpoint::OkxPublic.reply(&json!({"id": "9", "event": "error", "msg": "doesn't exist"})), Some((9, Some("doesn't exist".into()))));
    }

    #[tokio::test]
    async fn sockets_take_the_proxy() {
        use crate::market::proxy::tests::listener;
        let follow = |address: String| {
            let m = Market::through(Some(Proxy::parse(&address).unwrap()), false).unwrap();
            let (tx, rx) = mpsc::channel(BACKLOG);
            // Its name doesn't resolve: only the proxy knows where it is.
            let muxes = Muxes::new("ws://stream.exchange.invalid", m.clone());
            let line = muxes.follow(Endpoint::BinanceSpot, "btcusdt@trade", tx);
            (m, rx, muxes, line)
        };
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let exchange = l.local_addr().unwrap();
        tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(l.accept().await.unwrap().0).await.unwrap();
            let asked = ws.next().await.unwrap().unwrap().into_text().unwrap();
            assert!(asked.contains("btcusdt@trade"), "{asked}");
            let m = json!({"stream": "btcusdt@trade", "data": {"p": "1"}}).to_string();
            ws.send(Message::Text(m.into())).await.unwrap();
            ws.next().await;
        });
        let (port, asked) = listener("HTTP/1.1 200 Connection established\r\n\r\n", Some(exchange)).await;
        let (m, mut rx, _muxes, _line) = follow(format!("http://me:x@127.0.0.1:{port}"));
        assert!(matches!(rx.recv().await, Some(Signal::Up(_))));
        assert!(matches!(rx.recv().await, Some(Signal::Message(_, v)) if v["data"]["p"] == "1"));
        assert!(asked.lock().unwrap()[0].starts_with("CONNECT stream.exchange.invalid:80 HTTP/1.1\r\n"));
        assert!(m.stuck.is_empty());

        let (port, _) = listener("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", None).await;
        let (m, mut rx, _muxes, _line) = follow(format!("http://127.0.0.1:{port}"));
        assert!(matches!(rx.recv().await, Some(Signal::Down(_))));
        assert_eq!(*m.stuck.get("BINANCE").unwrap(), format!("the proxy 127.0.0.1:{port} asks for a login"));
    }

    #[test]
    fn followers_come_and_go() {
        let mut f = Followed::default();
        let (mut begin, mut end) = (Vec::new(), Vec::new());
        let (tx, mut rx) = mpsc::channel(BACKLOG);
        f.apply(Command::Follow { arg: "a".into(), key: 1, tx: tx.clone() }, &mut begin, &mut end);
        assert_eq!((begin.len(), end.len()), (1, 0));
        f.up("a");
        f.up("a");
        assert!(matches!(rx.try_recv(), Ok(Signal::Up(_))) && rx.try_recv().is_err(), "told once");
        // A second shares the channel, is told at once that it is up, and both
        // hear what comes.
        let (tx2, mut rx2) = mpsc::channel(BACKLOG);
        f.apply(Command::Follow { arg: "a".into(), key: 2, tx: tx2 }, &mut begin, &mut end);
        assert_eq!((begin.len(), end.len()), (1, 0), "not subscribed twice");
        assert!(matches!(rx2.try_recv(), Ok(Signal::Up(_))));
        f.by.get_mut("a").unwrap().tell(&Signal::Message("a".into(), Arc::new(Value::Null)));
        assert!(matches!(rx.try_recv(), Ok(Signal::Message(..))) && matches!(rx2.try_recv(), Ok(Signal::Message(..))));
        // It ends with the last of them.
        begin.clear();
        f.apply(Command::Leave { arg: "a".into(), key: 1 }, &mut begin, &mut end);
        assert!(f.by.len() == 1 && end.is_empty());
        f.apply(Command::Leave { arg: "a".into(), key: 2 }, &mut begin, &mut end);
        assert!(f.by.is_empty() && end.len() == 1);
    }

    #[test]
    fn one_who_falls_behind_starts_afresh() {
        let (tx, mut rx) = mpsc::channel(BACKLOG);
        let mut f = Follower { key: 1, tx, lost: false };
        let msg = || Signal::Message("a".into(), Arc::new(Value::Null));
        for _ in 0..BACKLOG + 10 {
            f.tell(msg());
        }
        assert!(f.lost);
        while rx.try_recv().is_ok() {}
        f.tell(msg());
        assert!(matches!(rx.try_recv(), Ok(Signal::Up(_))), "to be seeded again");
        assert!(matches!(rx.try_recv(), Ok(Signal::Message(..))));
    }
}
