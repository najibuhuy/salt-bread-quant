//! What is being watched, and by whom. Each topic has one feeder however many
//! watch it: it follows the exchange's WebSocket, asks over REST while that is
//! down or where there is none, and ends soon after the last watcher left.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio::time::{sleep, sleep_until, Instant};

use super::bars::Plan;
use super::book::{Applied, Book, Change, Shared};
use super::id::{Crypto, MarketId};
use super::interval::{tidy, Assembler, Interval};
use super::liqs::{Liq, Seen};
use super::mux::{Endpoint, Line, Muxes, Signal, BACKLOG};
use super::session::Session;
use super::{binance, bybit, gate, mock, okx, Bar, Depth, Market, MarketError, Quote, Result, Trade};
use crate::model::now_ms;

/// Levels a side the book is pushed with, and how often at most.
const LEVELS: usize = 200;
const BOOK_EVERY: Duration = Duration::from_millis(200);
/// Levels a side asked for where the whole book is watched: more than any
/// exchange gives.
const WHOLE: usize = 5000;
/// Trades a new watcher begins with.
const RECENT: usize = 200;
const LINGER: Duration = Duration::from_secs(3);
/// A WebSocket not up by now has its topic asked for over REST.
const PATIENCE: Duration = Duration::from_millis(2500);
const MOST_TOPICS: usize = 3000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    /// With the session asked for, also where it changes nothing: each is a
    /// subscription of its own.
    Bars(MarketId, Interval, Session),
    Depth(MarketId),
    /// The whole book, once a second.
    Book(MarketId),
    Trades(MarketId),
    Liqs(MarketId),
    Quote(MarketId),
}

#[derive(Clone, Debug)]
pub enum Event {
    Bar { bar: Bar, closed: bool },
    /// The book, or the whole of it, as the message itself: the same for all
    /// who watch.
    Text(Arc<str>),
    Trades(Arc<Vec<Trade>>),
    Liqs(Arc<Vec<Liq>>),
    Quote(Arc<Quote>),
    /// `ended` when asking again won't help and nothing more will come.
    Error { message: String, ended: bool },
}

/// A watcher. `push` is called with the list of topics locked: it must only
/// put the event aside, never wait nor call back.
pub trait Sink: Send + Sync {
    fn push(&self, topic: &Topic, event: &Event);
}

struct Entry {
    sinks: Vec<(u64, Arc<dyn Sink>)>,
    last: Option<Event>,
    recent: VecDeque<Trade>,
    /// The book a `Depth` topic keeps.
    book: Arc<Shared>,
    /// None for quotes, which a feeder for all of their exchange has.
    feeder: Option<AbortHandle>,
    empty_since: Option<Instant>,
}

type Group = (&'static str, bool);

pub struct Streams {
    pub market: Arc<Market>,
    muxes: Muxes,
    topics: Mutex<HashMap<Topic, Entry>>,
    groups: Mutex<HashMap<Group, mpsc::UnboundedSender<(MarketId, bool)>>>,
    next: std::sync::atomic::AtomicU64,
}

/// One watcher's interest in a topic; dropping it ends that.
pub struct Watch {
    streams: Arc<Streams>,
    topic: Topic,
    key: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.streams.leave(&self.topic, self.key);
    }
}

fn group_of(id: &MarketId) -> Group {
    (if id.crypto().is_some() { id.ex } else { "YAHOO" }, id.perp)
}

impl Streams {
    pub fn new(market: Arc<Market>, binance_ws_base: &str) -> Arc<Self> {
        Arc::new(Self {
            muxes: Muxes::new(binance_ws_base, market.clone()),
            market,
            topics: Mutex::default(),
            groups: Mutex::default(),
            next: Default::default(),
        })
    }

    /// Watches a topic: the last thing known of it comes at once.
    pub fn watch(self: &Arc<Self>, topic: Topic, sink: Arc<dyn Sink>) -> Result<Watch> {
        let key = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut topics = self.topics.lock().expect("topics lock");
        if topics.len() >= MOST_TOPICS && !topics.contains_key(&topic) {
            return Err(MarketError::Upstream("this server is following as many markets as it can".into()));
        }
        let entry = topics.entry(topic.clone()).or_insert_with(|| {
            let book = Arc::<Shared>::default();
            let feeder = match &topic {
                Topic::Quote(id) => {
                    self.group(id, true);
                    None
                }
                Topic::Book(id) => Some(tokio::spawn(feed_whole_book(self.clone(), id.clone())).abort_handle()),
                _ => Some(tokio::spawn(feed(self.clone(), topic.clone(), book.clone())).abort_handle()),
            };
            Entry { sinks: Vec::new(), last: None, recent: VecDeque::new(), book, feeder, empty_since: None }
        });
        entry.empty_since = None;
        if !entry.recent.is_empty() {
            sink.push(&topic, &Event::Trades(Arc::new(entry.recent.iter().copied().collect())));
        } else if let Some(e) = &entry.last {
            sink.push(&topic, e);
        }
        entry.sinks.push((key, sink));
        Ok(Watch { streams: self.clone(), topic: topic.clone(), key })
    }

    fn leave(self: &Arc<Self>, topic: &Topic, key: u64) {
        let mut topics = self.topics.lock().expect("topics lock");
        let Some(e) = topics.get_mut(topic) else { return };
        e.sinks.retain(|(k, _)| *k != key);
        if !e.sinks.is_empty() {
            return;
        }
        e.empty_since = Some(Instant::now());
        // Not at once: a chart that changes its interval and back, or a page
        // reloaded, finds it still going.
        let (streams, topic) = (Arc::downgrade(self), topic.clone());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                sleep(LINGER).await;
                let Some(s) = streams.upgrade() else { return };
                let mut topics = s.topics.lock().expect("topics lock");
                if topics.get(&topic).is_some_and(|e| e.empty_since.is_some_and(|t| t.elapsed() >= LINGER)) {
                    s.close(&mut topics, &topic);
                }
            });
        }
    }

    fn close(&self, topics: &mut HashMap<Topic, Entry>, topic: &Topic) {
        let Some(e) = topics.remove(topic) else { return };
        if let Some(f) = e.feeder {
            f.abort();
        }
        if let Topic::Quote(id) = topic {
            self.tell_group(id, false);
        }
    }

    fn publish(&self, topic: &Topic, event: Event) {
        let mut topics = self.topics.lock().expect("topics lock");
        let Some(e) = topics.get_mut(topic) else { return };
        for (_, s) in &e.sinks {
            s.push(topic, &event);
        }
        match &event {
            Event::Trades(t) => {
                e.recent.extend(t.iter().copied());
                let over = e.recent.len().saturating_sub(RECENT);
                e.recent.drain(..over);
            }
            // Told as they happen; a newcomer gets the next.
            Event::Liqs(_) => return,
            Event::Error { ended, .. } => {
                if *ended {
                    // Nobody is left on it; asking anew starts it again.
                    self.close(&mut topics, topic);
                }
                return;
            }
            _ => {}
        }
        e.last = Some(event);
    }

    /// Whether a topic still has its feeder: an error can have ended it.
    pub fn follows(&self, topic: &Topic) -> bool {
        self.topics.lock().expect("topics lock").contains_key(topic)
    }

    /// The book a market's `Depth` topic keeps, while it is watched.
    fn book(&self, id: &MarketId) -> Option<Arc<Shared>> {
        self.topics.lock().expect("topics lock").get(&Topic::Depth(id.clone())).map(|e| e.book.clone())
    }

    /// How many topics are followed.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.topics.lock().expect("topics lock").len()
    }

    /// Hands a quote's market to the feeder of its exchange, begun if need be.
    fn group(self: &Arc<Self>, id: &MarketId, on: bool) {
        let g = group_of(id);
        self.groups.lock().expect("groups lock").entry(g).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            tokio::spawn(feed_quotes(Arc::downgrade(self), g, rx));
            tx
        });
        self.tell_group(id, on);
    }

    fn tell_group(&self, id: &MarketId, on: bool) {
        if let Some(tx) = self.groups.lock().expect("groups lock").get(&group_of(id)) {
            let _ = tx.send((id.clone(), on));
        }
    }

    /// The exchange's channel for a topic, where it has a WebSocket.
    fn channel(&self, id: &MarketId, native: &str, kind: &Channel) -> Option<(Endpoint, String)> {
        if self.market.mock {
            return None;
        }
        match id.crypto()? {
            Crypto::Binance => Some(binance::channel(id.perp, native, kind)),
            Crypto::Bybit => Some(bybit::channel(id.perp, native, kind)),
            Crypto::Okx => okx::channel(native, kind),
            _ => None,
        }
    }
}

/// What of a market a WebSocket channel carries.
pub(super) enum Channel {
    Bars(Interval),
    Depth,
    Trades,
    Quote,
    Liqs,
}

/// How often a market without a WebSocket is asked.
fn period(m: &Market, topic: &Topic) -> Duration {
    let (Topic::Bars(id, ..) | Topic::Depth(id) | Topic::Book(id) | Topic::Trades(id) | Topic::Liqs(id) | Topic::Quote(id)) = topic;
    Duration::from_millis(match topic {
        _ if m.mock => 1000,
        _ if id.crypto().is_none() => 6000,
        Topic::Depth(_) => 1500,
        Topic::Liqs(_) => 5000,
        _ => 2000,
    })
}

/// Says why a feeder can't begin. Waits and returns true when trying again may
/// help, as when the exchange's list couldn't be read.
async fn try_again(s: &Streams, topic: &Topic, e: MarketError, told: &mut bool) -> bool {
    let ended = e.permanent();
    if ended || !*told {
        s.publish(topic, Event::Error { message: e.to_string(), ended });
    }
    *told = true;
    if !ended {
        sleep(Duration::from_secs(10)).await;
    }
    !ended
}

async fn feed(s: Arc<Streams>, topic: Topic, book: Arc<Shared>) {
    let m = s.market.clone();
    let mut told = false;
    let mut feeder = loop {
        match Feeder::new(&m, &topic, &book).await {
            Ok(f) => break f,
            Err(e) => {
                if !try_again(&s, &topic, e, &mut told).await {
                    return;
                }
            }
        }
    };

    let (tx, mut rx) = mpsc::channel(BACKLOG);
    let line: Option<Line> = s
        .channel(&feeder.id, &feeder.native, &feeder.channel())
        .map(|(at, arg)| s.muxes.follow(at, &arg, tx));
    let every = period(&m, &topic);
    let mut up = false;
    let mut trouble = false;
    let mut quiet = 0u32;
    let far = Duration::from_secs(86_400);
    let mut ask = Instant::now() + if line.is_some() { PATIENCE } else { Duration::ZERO };
    let mut flush = Instant::now() + far;
    loop {
        tokio::select! {
            signal = rx.recv(), if line.is_some() => match signal {
                Some(Signal::Up(_)) => {
                    up = true;
                    feeder.restart();
                    ask = Instant::now();
                }
                Some(Signal::Down(_)) => {
                    // What is missed meanwhile is asked for at once, unless
                    // this repeats what was said before.
                    if up || ask > Instant::now() + every {
                        ask = Instant::now();
                    }
                    if up {
                        feeder.restart();
                    }
                    up = false;
                }
                Some(Signal::Message(_, v)) => {
                    if !up {
                        continue; // from before a break; asked for instead
                    }
                    match feeder.take(&v) {
                        Taken::Events(events) => for e in events { s.publish(&topic, e) },
                        Taken::Later => flush = flush.min(feeder.flushed + BOOK_EVERY),
                        Taken::Gap => {
                            if feeder.seeds_itself() {
                                if let Some(l) = &line { l.renew() }
                            } else {
                                ask = ask.min(Instant::now() + Duration::from_millis(300));
                            }
                        }
                    }
                }
                None => {}
            },
            _ = sleep_until(flush) => {
                flush = Instant::now() + far;
                if let Some(e) = feeder.book_event() { s.publish(&topic, e) }
            }
            // The whole book is wanted now, where only asking gets it.
            _ = book.wake.notified() => {
                if !(up && feeder.seeds_itself()) { ask = Instant::now() }
            }
            _ = sleep_until(ask) => {
                ask = Instant::now() + far;
                match feeder.ask(&m, line.is_some(), up).await {
                    Ok(events) => {
                        trouble = false;
                        quiet = if events.is_empty() { quiet + 1 } else { 0 };
                        for e in events { s.publish(&topic, e) }
                    }
                    Err(e) => {
                        let ended = e.permanent();
                        // Once, not at every try.
                        if !trouble {
                            s.publish(&topic, Event::Error { message: e.to_string(), ended });
                        }
                        if ended { return }
                        if !up { feeder.restart() }
                        trouble = true;
                        quiet += 1;
                    }
                }
                if !up {
                    // A closed market is asked less and less, up to a minute.
                    // Liquidations are rare, and no sign of one.
                    let slow = if quiet > 4 && !matches!(topic, Topic::Liqs(_)) { (quiet - 3).min(10) } else { 1 };
                    ask = Instant::now() + every * slow;
                } else if trouble {
                    ask = Instant::now() + Duration::from_secs(5);
                }
            }
        }
    }
}

/// Tells the whole book of a market every second, out of what its `Depth` topic
/// keeps: watched here too, so that both have one line upstream.
async fn feed_whole_book(s: Arc<Streams>, id: MarketId) {
    /// Passes on only what goes wrong.
    struct Trouble(mpsc::UnboundedSender<Event>);
    impl Sink for Trouble {
        fn push(&self, _: &Topic, event: &Event) {
            if matches!(event, Event::Error { .. }) {
                let _ = self.0.send(event.clone());
            }
        }
    }

    let topic = Topic::Book(id.clone());
    let m = s.market.clone();
    let mut told = false;
    let listing = loop {
        let listed = match id.crypto() {
            Some(_) => m.listing(&id).await,
            None => Err(MarketError::Unsupported(format!("there is no order book for {id}"))),
        };
        match listed {
            Ok(l) => break l,
            Err(e) => {
                if !try_again(&s, &topic, e, &mut told).await {
                    return;
                }
            }
        }
    };
    let (tx, mut trouble) = mpsc::unbounded_channel();
    let depth = Topic::Depth(id.clone());
    let _watch = match s.watch(depth, Arc::new(Trouble(tx))) {
        Ok(w) => w,
        Err(e) => return s.publish(&topic, Event::Error { message: e.to_string(), ended: true }),
    };
    let Some(book) = s.book(&id) else { return };
    let _reader = book.read_whole();
    let mut step = None;
    loop {
        // On the second of the clock, so that all books are cut alike.
        let now = now_ms();
        tokio::select! {
            e = trouble.recv() => {
                let Some(e) = e else { return };
                let ended = matches!(e, Event::Error { ended: true, .. });
                s.publish(&topic, e);
                if ended { return }
            }
            _ = sleep(Duration::from_millis((1000 - now.rem_euclid(1000)) as u64)) => {
                let Some(b) = book.second(listing.tick, step) else { continue };
                step = Some(b.step);
                let ts = (now_ms() + 500).div_euclid(1000) * 1000 - 1000;
                let text = json!({ "ch": "book", "id": id.to_string(), "ts": ts, "mid": b.mid, "step": b.step, "rows": b.rows,
                                   "obi": (b.obi * 1e4).round() / 1e4 });
                s.publish(&topic, Event::Text(text.to_string().into()));
            }
        }
    }
}

enum Taken {
    Events(Vec<Event>),
    /// The book changed; it is pushed when its time comes.
    Later,
    Gap,
}

/// The state of one topic between messages.
struct Feeder {
    id: MarketId,
    native: String,
    /// Coins in a contract, for sizes sent in contracts.
    size: f64,
    kind: Kind,
    flushed: Instant,
}

enum Kind {
    Bars { plan: Plan, asm: Assembler, sent: Option<(Bar, bool)> },
    /// `waiting` are changes that came before the snapshot they follow.
    Depth { book: Arc<Shared>, waiting: Vec<Change>, sent: Option<Depth>, renewed: Option<Instant> },
    /// The number of the last trade told, and of the last the REST answer had.
    Trades { last: i64, seed: i64 },
    Liqs { seen: Seen },
}

impl Feeder {
    async fn new(m: &Market, topic: &Topic, book: &Arc<Shared>) -> Result<Self> {
        let (id, kind) = match topic {
            Topic::Bars(id, iv, session) => {
                let plan = m.plan(id, *iv, *session).await?;
                (id, Kind::Bars { plan, asm: Assembler::new(plan.base, plan.grouping), sent: None })
            }
            Topic::Depth(id) => (id, Kind::Depth { book: book.clone(), waiting: Vec::new(), sent: None, renewed: None }),
            Topic::Trades(id) => (id, Kind::Trades { last: 0, seed: 0 }),
            Topic::Liqs(id) => {
                if m.perp_of(id)? == Crypto::Bitget && !m.mock {
                    return Err(MarketError::Unsupported("Bitget doesn't tell its liquidations".into()));
                }
                (id, Kind::Liqs { seen: Seen::default() })
            }
            Topic::Quote(_) | Topic::Book(_) => return Err(MarketError::Unsupported("fed by others".into())),
        };
        let (native, size) = match id.crypto() {
            Some(_) => {
                let l = m.listing(id).await?;
                (l.native, l.size)
            }
            None => (String::new(), 1.0),
        };
        Ok(Self { id: id.clone(), native, size, kind, flushed: Instant::now() })
    }

    fn channel(&self) -> Channel {
        match &self.kind {
            Kind::Bars { plan, .. } => Channel::Bars(plan.base),
            Kind::Depth { .. } => Channel::Depth,
            Kind::Trades { .. } => Channel::Trades,
            Kind::Liqs { .. } => Channel::Liqs,
        }
    }

    /// The channel's first message is a whole book.
    fn seeds_itself(&self) -> bool {
        matches!(self.kind, Kind::Depth { .. }) && self.id.crypto() != Some(Crypto::Binance)
    }

    /// The line begins or breaks: a book kept until now misses changes.
    fn restart(&mut self) {
        if let Kind::Depth { book, waiting, .. } = &mut self.kind {
            book.forget();
            waiting.clear();
        }
    }

    /// Asks over REST: all that happened since the last thing told. `live`
    /// when messages may wait that must continue from the answer, `up` when
    /// they come.
    async fn ask(&mut self, m: &Market, live: bool, up: bool) -> Result<Vec<Event>> {
        let id = self.id.clone();
        match &mut self.kind {
            Kind::Bars { plan, asm, sent, .. } => {
                let got = newest_bars(m, &id, plan, asm.newest(), live).await?;
                Ok(added(asm, sent, got.into_iter().map(|b| (b, false))))
            }
            Kind::Depth { book, waiting, sent, .. } => {
                if live && id.crypto() == Some(Crypto::Binance) {
                    // The deep one costs much: once, for changes to go on, and
                    // not at every asking while the line is down.
                    let (d, last) = binance::snapshot(m, &id, up && book.deep()).await?;
                    let mut b = Book::new(&d, last);
                    let mut ts = d.ts;
                    for c in waiting.drain(..) {
                        // The snapshot is older than the changes: the next
                        // message finds the gap and another is asked for.
                        if b.apply(&c).is_err() {
                            break;
                        }
                        ts = c.ts;
                    }
                    book.set(b, ts);
                    return Ok(self.book_event().into_iter().collect());
                }
                let mut d = m.depth(&id, if book.deep() { WHOLE } else { LEVELS }).await?;
                // While the line is up its own snapshot is the book.
                if !up {
                    book.set(Book::new(&d, 0), d.ts);
                }
                d.bids.truncate(LEVELS);
                d.asks.truncate(LEVELS);
                if sent.as_ref().is_some_and(|s| s.bids == d.bids && s.asks == d.asks) {
                    return Ok(Vec::new());
                }
                let e = depth_event(&id, &d);
                *sent = Some(d);
                Ok(vec![e])
            }
            Kind::Trades { last, seed } => {
                let mut got = m.trades(&id).await?;
                got.retain(|t| t.key > *last);
                if let Some(newest) = got.iter().map(|t| t.key).max() {
                    *last = newest;
                }
                *seed = *last;
                let over = got.len().saturating_sub(RECENT * 5);
                got.drain(..over);
                Ok(if got.is_empty() { Vec::new() } else { vec![Event::Trades(Arc::new(got))] })
            }
            Kind::Liqs { seen } => {
                let got = match id.crypto() {
                    _ if m.mock => mock::liqs(&id, now_ms()),
                    Some(Crypto::Gate) => gate::liqs(m, &id).await?,
                    Some(Crypto::Okx) => okx::liqs(m, &id).await?,
                    _ if up => Vec::new(),
                    _ => {
                        let why = m.stuck.get(id.ex).map_or("which can't be reached".to_string(), |w| format!("and {}", *w));
                        return Err(MarketError::Upstream(format!("{} tells liquidations over its WebSocket only, {why}", id.ex)));
                    }
                };
                Ok(told(seen, got))
            }
        }
    }

    /// Takes a message of the exchange's.
    fn take(&mut self, v: &Value) -> Taken {
        let Some(ex) = self.id.crypto() else { return Taken::Events(Vec::new()) };
        match &mut self.kind {
            Kind::Bars { asm, sent, .. } => {
                let got = match ex {
                    Crypto::Binance => binance::take_bars(v),
                    Crypto::Bybit => bybit::take_bars(v),
                    _ => okx::take_bars(v, self.id.perp),
                };
                Taken::Events(added(asm, sent, got.into_iter()))
            }
            Kind::Depth { book, waiting, renewed, .. } => {
                let change = match ex {
                    Crypto::Binance => binance::take_book(v, self.id.perp),
                    Crypto::Bybit => bybit::take_book(v),
                    _ => okx::take_book(v, self.size),
                };
                let Some(change) = change else { return Taken::Events(Vec::new()) };
                match (book.apply(&change), ex) {
                    (Applied::Yes, _) => Taken::Later,
                    (Applied::Gap, Crypto::Binance) => {
                        waiting.clear();
                        waiting.push(change);
                        Taken::Gap
                    }
                    (Applied::Early, Crypto::Binance) => {
                        if waiting.len() < 2000 {
                            waiting.push(change);
                        }
                        Taken::Events(Vec::new())
                    }
                    // The snapshot asked for is on its way, behind changes that
                    // were sent before.
                    _ if renewed.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) => Taken::Events(Vec::new()),
                    _ => {
                        *renewed = Some(Instant::now());
                        Taken::Gap
                    }
                }
            }
            Kind::Trades { last, seed } => {
                let mut got = match ex {
                    Crypto::Binance => binance::take_trades(v),
                    Crypto::Bybit => bybit::take_trades(v),
                    _ => okx::take_trades(v, self.size),
                };
                got.retain(|t| t.key > *seed);
                if let Some(newest) = got.iter().map(|t| t.key).max() {
                    *last = (*last).max(newest);
                }
                Taken::Events(if got.is_empty() { Vec::new() } else { vec![Event::Trades(Arc::new(got))] })
            }
            Kind::Liqs { seen } => Taken::Events(told(
                seen,
                match ex {
                    Crypto::Binance => binance::take_liqs(v),
                    _ => bybit::take_liqs(v),
                },
            )),
        }
    }

    fn book_event(&mut self) -> Option<Event> {
        let Kind::Depth { book, .. } = &self.kind else { return None };
        let d = book.top(LEVELS)?;
        self.flushed = Instant::now();
        Some(depth_event(&self.id, &d))
    }
}

fn told(seen: &mut Seen, got: Vec<Liq>) -> Vec<Event> {
    let news = seen.news(got, now_ms());
    if news.is_empty() {
        return Vec::new();
    }
    vec![Event::Liqs(Arc::new(news))]
}

fn depth_event(id: &MarketId, d: &Depth) -> Event {
    let text = json!({ "ch": "depth", "id": id.to_string(), "ts": d.ts, "bids": d.bids, "asks": d.asks }).to_string();
    Event::Text(text.into())
}

/// Base bars since `known`, enough to have the newest bar whole.
async fn newest_bars(m: &Market, id: &MarketId, plan: &Plan, known: Option<i64>, live: bool) -> Result<Vec<Bar>> {
    let whole = plan.per as usize + 1;
    let far = i64::MAX / 4;
    let few = async |n: usize| -> Result<Vec<Bar>> {
        if live && n <= 1000 {
            // Not one remembered from before the channel was up.
            return Ok(tidy(m.page(id, plan.base, plan.session, now_ms() + 86_400_000, n).await?.bars));
        }
        Ok(m.base_bars(id, plan.base, plan.session, far, n).await?.0)
    };
    let Some(known) = known else { return few(whole.max(2)).await };
    let got = few(3).await?;
    if got.first().is_none_or(|b| b.t <= known) {
        return Ok(got);
    }
    // More came since than the last three.
    let missed = (now_ms() - known) / plan.base.ms() + 2;
    few((missed.clamp(3, 1000) as usize).max(whole)).await
}

/// What base bars change of the bars told: the last state of each.
fn added(asm: &mut Assembler, sent: &mut Option<(Bar, bool)>, bars: impl Iterator<Item = (Bar, bool)>) -> Vec<Event> {
    let first = sent.is_none();
    let mut changed: BTreeMap<i64, (Bar, bool)> = BTreeMap::new();
    for (b, closed) in bars {
        for (bar, closed) in asm.add(b, closed) {
            changed.insert(bar.t, (bar, closed));
        }
    }
    let mut out: Vec<(Bar, bool)> = changed.into_values().filter(|b| *sent != Some(*b)).collect();
    if first {
        // The group before the newest may lack its beginning.
        out.drain(..out.len().saturating_sub(1));
    }
    if let Some(b) = out.last() {
        *sent = Some(*b);
    }
    out.into_iter().map(|(bar, closed)| Event::Bar { bar, closed }).collect()
}

/// Quotes of every watched market of one exchange: pushed where it has a
/// WebSocket, else asked for all at once.
async fn feed_quotes(s: std::sync::Weak<Streams>, g: Group, mut rx: mpsc::UnboundedReceiver<(MarketId, bool)>) {
    struct Watched {
        line: Option<Line>,
        up: bool,
        asked: bool,
        last: Option<Quote>,
        trouble: bool,
    }
    let mut by: HashMap<MarketId, Watched> = HashMap::new();
    let mut args: HashMap<Arc<str>, MarketId> = HashMap::new();
    let (tx, mut signals) = mpsc::channel::<Signal>(BACKLOG);
    let mut ask = Instant::now();
    let mut quiet = 0u32;
    loop {
        tokio::select! {
            c = rx.recv() => {
                let Some((id, on)) = c else { return };
                let Some(s) = s.upgrade() else { return };
                if !on {
                    by.remove(&id);
                    args.retain(|_, i| *i != id);
                    continue;
                }
                let native = match id.crypto() {
                    // Only what the exchange lists; what it doesn't is said so
                    // by the first asking.
                    Some(_) if !s.market.mock => s.market.listing(&id).await.map(|l| l.native).ok(),
                    _ => None,
                };
                let line = native.and_then(|n| s.channel(&id, &n, &Channel::Quote)).map(|(at, arg)| {
                    args.insert(arg.as_str().into(), id.clone());
                    s.muxes.follow(at, &arg, tx.clone())
                });
                by.insert(id, Watched { line, up: false, asked: false, last: None, trouble: false });
                // A watchlist comes one by one: wait for the rest of it.
                ask = Instant::now() + Duration::from_millis(60);
                quiet = 0;
            }
            Some(signal) = signals.recv() => match signal {
                Signal::Up(a) => { if let Some(w) = args.get(&a).and_then(|id| by.get_mut(id)) { w.up = true } }
                Signal::Down(a) => {
                    if let Some(w) = args.get(&a).and_then(|id| by.get_mut(id)) {
                        w.up = false;
                        ask = ask.min(Instant::now() + Duration::from_secs(2));
                    }
                }
                Signal::Message(a, v) => {
                    let Some(id) = args.get(&a) else { continue };
                    let Some(w) = by.get_mut(id) else { continue };
                    let quote = match id.crypto() {
                        Some(Crypto::Binance) => binance::take_quote(&v, id),
                        Some(Crypto::Bybit) => bybit::take_quote(&v, id, w.last.as_ref()),
                        Some(Crypto::Okx) => okx::take_quote(&v, id),
                        _ => None,
                    };
                    let Some(q) = quote else { continue };
                    if w.last.as_ref().is_some_and(|l| Quote { ts: l.ts, ..q.clone() } == *l) { continue }
                    let Some(s) = s.upgrade() else { return };
                    s.publish(&Topic::Quote(id.clone()), Event::Quote(Arc::new(q.clone())));
                    w.last = Some(q);
                }
            },
            _ = sleep_until(ask), if !by.is_empty() => {
                let Some(s) = s.upgrade() else { return };
                let ids: Vec<MarketId> = by.iter().filter(|(_, w)| !w.up || !w.asked).map(|(id, _)| id.clone()).collect();
                // Yahoo answers twenty at a time: a long list is asked less often.
                let every = period(&s.market, &Topic::Quote(by.keys().next().expect("not empty").clone()));
                let every = every.max(Duration::from_secs(if g.0 == "YAHOO" && !s.market.mock { by.len() as u64 / 20 * 3 } else { 0 }));
                let mut fresh = false;
                let mut ended = HashSet::new();
                for (id, got) in ids.iter().zip(s.market.quotes(&ids).await) {
                    let Some(w) = by.get_mut(id) else { continue };
                    match got {
                        Ok(q) => {
                            w.asked = true;
                            w.trouble = false;
                            if w.last.as_ref().is_some_and(|l| l.price == q.price && l.volume == q.volume && l.prev_close == q.prev_close) {
                                continue;
                            }
                            fresh = true;
                            s.publish(&Topic::Quote(id.clone()), Event::Quote(Arc::new(q.clone())));
                            w.last = Some(q);
                        }
                        Err(e) => {
                            if !w.trouble {
                                s.publish(&Topic::Quote(id.clone()), Event::Error { message: e.to_string(), ended: e.permanent() });
                            }
                            w.trouble = true;
                            if e.permanent() { ended.insert(id.clone()); }
                        }
                    }
                }
                by.retain(|id, _| !ended.contains(id));
                args.retain(|_, id| !ended.contains(id));
                quiet = if fresh { 0 } else { quiet + 1 };
                let slow = if quiet > 4 { (quiet - 3).min(6) } else { 1 };
                let waiting = by.values().any(|w| !w.up || !w.asked);
                ask = Instant::now() + if waiting { every * slow } else { Duration::from_secs(3600) };
            }
        }
        // Lines are held for as long as their markets are watched.
        debug_assert!(by.values().filter(|w| w.line.is_some()).count() >= args.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::interval::{Clock, Grouping};

    #[derive(Default)]
    struct Heard(Mutex<Vec<(Topic, Event)>>);

    impl Sink for Heard {
        fn push(&self, topic: &Topic, event: &Event) {
            self.0.lock().unwrap().push((topic.clone(), event.clone()));
        }
    }

    impl Heard {
        async fn wait(&self, n: usize) -> Vec<Event> {
            for _ in 0..400 {
                if self.0.lock().unwrap().len() >= n {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            self.0.lock().unwrap().iter().map(|e| e.1.clone()).collect()
        }
    }

    fn id(s: &str) -> MarketId {
        MarketId::parse(s).unwrap()
    }

    fn streams() -> Arc<Streams> {
        Streams::new(Market::new(true).unwrap(), "wss://unused.invalid")
    }

    #[tokio::test]
    async fn watchers_share_a_feeder_which_ends_after_the_last() {
        let s = streams();
        let topic = Topic::Bars(id("BINANCE:BTCUSDT"), Interval::parse("1m").unwrap(), Session::Usual);
        let (a, b) = (Arc::new(Heard::default()), Arc::new(Heard::default()));
        let wa = s.watch(topic.clone(), a.clone()).unwrap();
        assert!(matches!(a.wait(1).await[0], Event::Bar { closed: false, .. }));
        let wb = s.watch(topic.clone(), b.clone()).unwrap();
        // The second begins with what is known, without waiting.
        assert_eq!(b.0.lock().unwrap().len(), 1);
        assert_eq!(s.count(), 1);
        drop(wa);
        sleep(Duration::from_millis(50)).await;
        assert_eq!(s.count(), 1, "one still watches");
        drop(wb);
        assert_eq!(s.count(), 1, "it lingers");
        sleep(LINGER + Duration::from_millis(200)).await;
        assert_eq!(s.count(), 0);
    }

    #[tokio::test]
    async fn quotes_depth_and_trades_come_offline() {
        let s = streams();
        let h = Arc::new(Heard::default());
        let _w: Vec<Watch> = [
            Topic::Quote(id("BINANCE:BTCUSDT")),
            Topic::Quote(id("US:AAPL")),
            Topic::Depth(id("GATE:BTCUSDT")),
            Topic::Trades(id("OKX:ETHUSDT.P")),
        ]
        .into_iter()
        .map(|t| s.watch(t, h.clone()).unwrap())
        .collect();
        h.wait(4).await;
        let heard = h.0.lock().unwrap();
        for want in ["Quote", "Text", "Trades"] {
            assert!(heard.iter().any(|(_, e)| format!("{e:?}").starts_with(want)), "no {want}");
        }
        assert_eq!(heard.iter().filter(|(_, e)| matches!(e, Event::Quote(_))).map(|(t, _)| t.clone()).collect::<HashSet<_>>().len(), 2);
    }

    #[tokio::test]
    async fn a_whole_book_shares_the_depths_feeder() {
        let s = streams();
        let h = Arc::new(Heard::default());
        let topic = Topic::Book(id("BINANCE:BTCUSDT"));
        let w = s.watch(topic.clone(), h.clone()).unwrap();
        let heard = h.wait(2).await;
        assert_eq!(s.count(), 2, "its own and the depth's");
        let _d = s.watch(Topic::Depth(id("BINANCE:BTCUSDT")), Arc::new(Heard::default())).unwrap();
        assert_eq!(s.count(), 2);
        let read = |e: &Event| match e {
            Event::Text(t) => serde_json::from_str::<Value>(t).unwrap(),
            e => panic!("{e:?}"),
        };
        let (a, b) = (read(&heard[0]), read(&heard[1]));
        assert_eq!((&a["ch"], &a["id"]), (&json!("book"), &json!("BINANCE:BTCUSDT")));
        assert_eq!(a["step"], b["step"]);
        // Whole seconds, one after the other; a busy machine may miss one.
        let apart = b["ts"].as_i64().unwrap() - a["ts"].as_i64().unwrap();
        assert!(apart > 0 && apart % 1000 == 0, "{apart}");
        let (mid, step) = (a["mid"].as_f64().unwrap(), a["step"].as_f64().unwrap());
        let rows = a["rows"].as_array().unwrap();
        assert!((200..=601).contains(&rows.len()), "{}", rows.len());
        assert!(rows.iter().all(|r| (r[0].as_f64().unwrap() * step / mid - 1.0).abs() < 0.031 && r[1].as_f64().unwrap() > 0.0));
        assert!(a["obi"].as_f64().unwrap().abs() <= 1.0);
        drop(w);
    }

    #[tokio::test]
    async fn liquidations_are_told_once() {
        let s = streams();
        let h = Arc::new(Heard::default());
        let _w = s.watch(Topic::Liqs(id("BYBIT:BTCUSDT.P")), h.clone()).unwrap();
        h.wait(1).await;
        sleep(Duration::from_millis(2500)).await;
        let heard: Vec<Liq> = h.0.lock().unwrap().iter().flat_map(|(_, e)| match e {
            Event::Liqs(l) => (**l).clone(),
            e => panic!("{e:?}"),
        }).collect();
        assert!(heard.len() > 3);
        assert!(heard.iter().enumerate().all(|(i, l)| !heard[..i].contains(l)), "{heard:?}");
        let _x = s.watch(Topic::Liqs(id("BYBIT:BTCUSDT")), h.clone()).unwrap();
        sleep(Duration::from_millis(100)).await;
        assert!(h.0.lock().unwrap().iter().any(|(_, e)| matches!(e, Event::Error { ended: true, .. })), "of perpetuals only");
    }

    #[tokio::test]
    async fn sessions_are_topics_of_their_own() {
        let s = streams();
        let bars = |session| Topic::Bars(id("CME:ES"), Interval::parse("1h").unwrap(), session);
        let (usual, rth) = (Arc::new(Heard::default()), Arc::new(Heard::default()));
        let _a = s.watch(bars(Session::Usual), usual.clone()).unwrap();
        let _b = s.watch(bars(Session::Rth), rth.clone()).unwrap();
        assert_eq!(s.count(), 2);
        let first = async |h: &Heard| match h.wait(1).await[0] {
            Event::Bar { bar, .. } => bar.t,
            ref e => panic!("{e:?}"),
        };
        assert_eq!(first(&usual).await % 3_600_000, 0);
        assert_eq!(first(&rth).await % 3_600_000, 1_800_000, "from half past");
    }

    #[tokio::test]
    async fn what_cannot_be_is_said_and_ends() {
        let s = streams();
        let h = Arc::new(Heard::default());
        let _a = s.watch(Topic::Depth(id("US:AAPL")), h.clone()).unwrap();
        let _b = s.watch(Topic::Bars(id("US:AAPL"), Interval::parse("5s").unwrap(), Session::Usual), h.clone()).unwrap();
        let heard = h.wait(2).await;
        assert!(heard.iter().all(|e| matches!(e, Event::Error { ended: true, .. })), "{heard:?}");
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn a_first_answer_tells_the_newest_bar_only() {
        let minute = Interval::parse("1m").unwrap();
        let g = Grouping { iv: Interval::parse("3m").unwrap(), clock: Clock::Utc, by_session: false };
        let bar = |i: i64| Bar { t: i * 60_000, o: 1.0, h: 1.0, l: 1.0, c: 1.0, v: 1.0 };
        let (mut asm, mut sent) = (Assembler::new(minute, Some(g)), None);
        // From the middle of the group before: that one is not whole.
        let got = added(&mut asm, &mut sent, (2..=4).map(|i| (bar(i), false)));
        assert!(matches!(&got[..], [Event::Bar { bar: b, closed: false }] if b.t == 180_000 && b.v == 2.0), "{got:?}");
        // The same again changes nothing.
        assert!(added(&mut asm, &mut sent, (3..=4).map(|i| (bar(i), false))).is_empty());
        // After a while away: every bar since, the finished ones closed.
        let got = added(&mut asm, &mut sent, (5..=9).map(|i| (bar(i), false)));
        let told: Vec<(i64, f64, bool)> = got.iter().map(|e| match e {
            Event::Bar { bar, closed } => (bar.t / 60_000, bar.v, *closed),
            _ => panic!(),
        }).collect();
        assert_eq!(told, [(3, 3.0, true), (6, 3.0, true), (9, 1.0, false)]);
    }
}
