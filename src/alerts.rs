//! Alerts on prices and indicators, checked here so that they fire with no
//! page open. One engine follows each market once, however many alerts are on
//! it, by the same streams the charts use.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::api::AppState;
use crate::hub::Hub;
use crate::indicators::{closes, ema, macd_hist, relative_volume, rsi, sma};
use crate::market::id::MarketId;
use crate::market::interval::{merge_older, Interval};
use crate::market::routes::{Body, Query};
use crate::market::session::Session;
use crate::market::stream::{Event, Sink, Streams, Topic, Watch};
use crate::market::{Bar, MarketError};
use crate::model::{now_ms, Envelope};
use crate::workspace::{fault, Fault, Store};

const MOST_ALERTS: usize = 500;
const MOST_CONDITIONS: usize = 4;
const MOST_MARKETS: usize = 50;
/// How long an alert that stays on waits before it can fire again.
const COOLDOWN: i64 = 60_000;
/// Bars an indicator is worked out from: the longest period, settled.
const BARS: usize = 600;
const MOST_PERIOD: usize = 300;
/// A line's anchor is moved on once it is further back than this.
const MOST_SINCE: f64 = 200.0;
/// The engine looks at most this often.
const PACE: Duration = Duration::from_millis(400);
/// A market that couldn't be followed or read is tried again after this.
const RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Price,
    ChangePct,
    Rsi,
    Ema,
    Sma,
    MacdHist,
    Volume,
    Rvol,
}

/// A number read off a market.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Term {
    kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    period: Option<usize>,
}

impl Term {
    fn takes_period(self) -> Option<usize> {
        match self.kind {
            Kind::Rsi => Some(14),
            Kind::Ema | Kind::Sma | Kind::Rvol => Some(20),
            _ => None,
        }
    }

    fn period(self) -> usize {
        self.period.or(self.takes_period()).unwrap_or(1)
    }

    /// Its value at the newest bar; NaN until there are enough.
    fn at(self, bars: &[Bar]) -> f64 {
        let Some(last) = bars.last() else { return f64::NAN };
        let newest = |x: Vec<f64>| x.last().copied().unwrap_or(f64::NAN);
        match self.kind {
            Kind::Price => last.c,
            Kind::Volume => last.v,
            Kind::ChangePct => match bars {
                [.., before, last] if before.c != 0.0 => (last.c / before.c - 1.0) * 100.0,
                _ => f64::NAN,
            },
            Kind::Rsi => newest(rsi(&closes(bars), self.period())),
            Kind::Ema => newest(ema(&closes(bars), self.period())),
            Kind::Sma => newest(sma(&closes(bars), self.period())),
            Kind::MacdHist => newest(macd_hist(&closes(bars), 12, 26, 9)),
            Kind::Rvol => relative_volume(bars, bars.len() - 1, self.period()),
        }
    }

    fn name(self) -> String {
        let p = self.period();
        match self.kind {
            Kind::Price => "price".into(),
            Kind::ChangePct => "change %".into(),
            Kind::Rsi => format!("RSI({p})"),
            Kind::Ema => format!("EMA({p})"),
            Kind::Sma => format!("SMA({p})"),
            Kind::MacdHist => "MACD histogram".into(),
            Kind::Volume => "volume".into(),
            Kind::Rvol => format!("relative volume({p})"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Cross,
    CrossUp,
    CrossDown,
    Above,
    Below,
}

impl Op {
    fn crossing(self) -> bool {
        matches!(self, Op::Cross | Op::CrossUp | Op::CrossDown)
    }

    /// Whether going from `before` to `now`, both over the level, crosses it.
    /// Touching it counts; leaving it doesn't, or one touch would fire twice.
    fn crossed(self, before: f64, now: f64) -> bool {
        let up = before < 0.0 && now >= 0.0;
        let down = before > 0.0 && now <= 0.0;
        match self {
            Op::Cross => up || down,
            Op::CrossUp => up,
            Op::CrossDown => down,
            _ => false,
        }
    }

    fn holds(self, over: f64) -> bool {
        match self {
            Op::Above => over > 0.0,
            Op::Below => over < 0.0,
            _ => false,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Op::Cross => "crossed",
            Op::CrossUp => "crossed above",
            Op::CrossDown => "crossed below",
            Op::Above => "above",
            Op::Below => "below",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LineKind {
    Line,
}

/// A line drawn on the chart, sloping on bar by bar: its price at the bar that
/// opened at `t`, and what each bar after it adds (with `log`, times).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Line {
    kind: LineKind,
    t: i64,
    p: f64,
    step: f64,
    #[serde(default)]
    log: bool,
    /// The line ends here.
    #[serde(default)]
    until: Option<i64>,
    /// Read only to be refused.
    #[serde(default, skip_serializing)]
    period: Option<Value>,
}

impl Line {
    /// Bars from its anchor to the newest. Of an anchor older than the bars
    /// kept, those between are reckoned from how far apart the kept ones are:
    /// a share has no bars at night, so the clock alone would count too many.
    fn bars_since(&self, bars: &[Bar], size: i64) -> f64 {
        let (Some(first), Some(last)) = (bars.first(), bars.last()) else { return f64::NAN };
        if self.t >= first.t {
            return bars.iter().rev().take_while(|b| b.t > self.t).count() as f64;
        }
        let rest = bars.len() - 1;
        let apart = if rest > 0 { (last.t - first.t) as f64 / rest as f64 } else { 0.0 };
        ((first.t - self.t) as f64 / apart.max(size.max(1) as f64)).round().max(1.0) + rest as f64
    }

    /// Its price on the newest bar; NaN once it has ended.
    fn at(&self, bars: &[Bar], size: i64) -> f64 {
        if bars.last().is_none_or(|b| self.until.is_some_and(|u| b.t > u)) {
            return f64::NAN;
        }
        let n = self.bars_since(bars, size);
        if self.log {
            self.p * self.step.powf(n)
        } else {
            self.p + self.step * n
        }
    }

    /// Moves the anchor along the line to the newest bar once it is far back,
    /// so that it stays among the bars kept. Whether it moved.
    fn follow(&mut self, bars: &[Bar], size: i64) -> bool {
        let p = self.at(bars, size);
        // A log line that has shrunk to nothing keeps its anchor: at 0 it
        // could not be read again.
        let sound = p.is_finite() && (!self.log || p > 0.0);
        let Some(last) = bars.last().filter(|_| sound && self.bars_since(bars, size) > MOST_SINCE) else { return false };
        (self.t, self.p) = (last.t, p);
        true
    }
}

/// What a condition compares with, when not a number.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Right {
    Line(Line),
    Term(Term),
}

/// Digits enough to tell a price: six, and none that say nothing.
fn plain(x: f64) -> String {
    if x == 0.0 || !x.is_finite() {
        return "0".into();
    }
    let decimals = (5 - x.abs().log10().floor() as i32).clamp(0, 12) as usize;
    let s = format!("{x:.decimals$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Condition {
    left: Term,
    op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    right: Option<Right>,
}

impl Condition {
    /// How far the left side is over the right one, on bars `size` ms long.
    fn over(&self, bars: &[Bar], size: i64) -> f64 {
        let level = match &self.right {
            Some(Right::Line(l)) => l.at(bars, size),
            Some(Right::Term(t)) => t.at(bars),
            None => self.value.unwrap_or(f64::NAN),
        };
        self.left.at(bars) - level
    }

    fn text(&self, bars: &[Bar], size: i64) -> String {
        let level = match &self.right {
            Some(Right::Line(l)) => format!("the line at {}", plain(l.at(bars, size))),
            Some(Right::Term(t)) => t.name(),
            None => self.value.map_or(String::new(), |v| v.to_string()),
        };
        format!("{} {} {level}", self.left.name(), self.op.words())
    }

    fn terms(&self) -> impl Iterator<Item = Term> {
        let right = match &self.right {
            Some(Right::Term(t)) => Some(*t),
            _ => None,
        };
        std::iter::once(self.left).chain(right)
    }

    fn line(&mut self) -> Option<&mut Line> {
        match &mut self.right {
            Some(Right::Line(l)) => Some(l),
            _ => None,
        }
    }
}

fn yes() -> bool {
    true
}

fn hour() -> String {
    "1h".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Alert {
    #[serde(default)]
    id: i64,
    market: String,
    #[serde(default = "hour")]
    interval: String,
    conditions: Vec<Condition>,
    #[serde(default = "yes")]
    once: bool,
    #[serde(default = "yes")]
    active: bool,
    #[serde(default)]
    note: String,
    /// The drawing it is on: the page's to understand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drawing: Option<String>,
    #[serde(default)]
    expires_at: Option<i64>,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    triggered_at: Option<i64>,
    /// Its lasting conditions held already when last looked at: they fire as
    /// they come to hold, not while they do. Kept, so that a restart doesn't
    /// fire them again.
    #[serde(default)]
    met: bool,
}

impl Alert {
    /// As the API shows it.
    fn shown(&self) -> Value {
        let mut v = json!(self);
        if let Some(o) = v.as_object_mut() {
            o.remove("met");
        }
        v
    }

    /// Only the price: its last trade is enough, no bars are needed.
    fn on_price(&self) -> bool {
        self.conditions.iter().all(|c| !matches!(c.right, Some(Right::Line(_))) && c.terms().all(|t| t.kind == Kind::Price))
    }

    /// How long its bars are.
    fn size(&self) -> i64 {
        Interval::parse(&self.interval).map_or(0, |iv| iv.ms())
    }

    fn topic(&self) -> Option<Topic> {
        let id = MarketId::parse(&self.market).ok()?;
        Some(if self.on_price() { Topic::Quote(id) } else { Topic::Bars(id, Interval::parse(&self.interval)?, Session::Usual) })
    }

    fn check(&mut self) -> Result<(), String> {
        self.market = MarketId::parse(&self.market).map_err(|e| e.to_string())?.to_string();
        Interval::parse(&self.interval).ok_or("bad interval")?;
        if self.conditions.is_empty() || self.conditions.len() > MOST_CONDITIONS {
            return Err(format!("an alert has 1 to {MOST_CONDITIONS} conditions"));
        }
        if self.conditions.iter().skip(1).any(|c| c.op.crossing()) {
            return Err("only the first condition can be a crossing".into());
        }
        for c in &self.conditions {
            match (c.value, &c.right) {
                (Some(v), None) if v.is_finite() => {}
                (None, Some(Right::Term(r))) if *r != c.left => {}
                (None, Some(Right::Line(l))) => {
                    if l.period.is_some() {
                        return Err("a line takes no period".into());
                    }
                    if !l.p.is_finite() || !l.step.is_finite() || (l.log && (l.p <= 0.0 || l.step <= 0.0)) {
                        return Err("a line's p and step are numbers, with log above 0".into());
                    }
                }
                _ => return Err("a condition compares with either a value or a different right side".into()),
            }
            for t in c.terms() {
                match (t.period, t.takes_period()) {
                    (Some(_), None) => return Err(format!("{} takes no period", t.name())),
                    (Some(p), _) if !(1..=MOST_PERIOD).contains(&p) || (p < 2 && t.kind == Kind::Rsi) => {
                        return Err(format!("a period is 1 to {MOST_PERIOD}, for the RSI at least 2"))
                    }
                    _ => {}
                }
            }
        }
        if self.note.chars().count() > 500 {
            return Err("a note is 500 characters at most".into());
        }
        if self.drawing.as_ref().is_some_and(|d| d.chars().count() > 64) {
            return Err("drawing is 64 characters at most".into());
        }
        if self.active && self.expires_at.is_some_and(|t| t <= now_ms()) {
            return Err("expires_at has passed".into());
        }
        Ok(())
    }

    /// Looks at the market at `now`: `before` is how far over its level the
    /// first condition was the last time. Whether the alert fires.
    ///
    /// A crossing fires as it happens if the others hold then. Without one it
    /// fires as the last of them comes to hold, and again only after one
    /// stopped holding.
    fn fires(&mut self, before: &mut Option<f64>, bars: &[Bar], now: i64) -> bool {
        let size = self.size();
        let Some(first) = self.conditions.first() else { return false };
        let quiet = !self.once && self.triggered_at.is_some_and(|t| now - t < COOLDOWN);
        if first.op.crossing() {
            let over = first.over(bars, size);
            if over.is_nan() {
                return false;
            }
            // The first look only finds the place.
            let crossed = before.replace(over).is_some_and(|b| first.op.crossed(b, over));
            return crossed && !quiet && self.conditions[1..].iter().all(|c| c.op.holds(c.over(bars, size)));
        }
        let all = self.conditions.iter().all(|c| c.op.holds(c.over(bars, size)));
        if !all {
            self.met = false;
            return false;
        }
        if self.met || quiet {
            return false;
        }
        self.met = true;
        true
    }

    /// Moves the anchors of its lines on; whether any did.
    fn follow_lines(&mut self, bars: &[Bar]) -> bool {
        let size = self.size();
        let mut moved = false;
        for l in self.conditions.iter_mut().filter_map(Condition::line) {
            moved |= l.follow(bars, size);
        }
        moved
    }

    /// What it says as it fires, on these bars.
    fn message(&self, bars: &[Bar]) -> String {
        let conditions: Vec<String> = self.conditions.iter().map(|c| c.text(bars, self.size())).collect();
        let at = if self.on_price() { String::new() } else { format!(" {}", self.interval) };
        let note = if self.note.is_empty() { String::new() } else { format!(" — {}", self.note) };
        format!("{}{at}: {}{note}", self.market, conditions.join(" and "))
    }
}

/// What the streams told that the engine hasn't looked at yet.
#[derive(Default)]
struct Inbox {
    news: Mutex<HashMap<Topic, News>>,
    /// Alerts were made or changed: all are looked at, not only those whose
    /// market moved. One that is closed doesn't for days.
    asked: AtomicBool,
    wake: Notify,
}

#[derive(Default)]
struct News {
    price: Option<f64>,
    /// Bars that changed, each as it is now.
    bars: VecDeque<Bar>,
    /// The bars before, once read.
    history: Option<Vec<Bar>>,
    failed: bool,
}

impl Inbox {
    fn ask(&self) {
        self.asked.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }

    fn tell(&self, topic: &Topic, f: impl FnOnce(&mut News)) {
        f(self.news.lock().expect("alerts inbox lock").entry(topic.clone()).or_default());
        self.wake.notify_one();
    }
}

impl Sink for Inbox {
    fn push(&self, topic: &Topic, event: &Event) {
        self.tell(topic, |n| match event {
            Event::Quote(q) => n.price = Some(q.price),
            Event::Bar { bar, .. } => {
                match n.bars.back_mut() {
                    Some(last) if last.t == bar.t => *last = *bar,
                    _ => n.bars.push_back(*bar),
                }
                if n.bars.len() > BARS {
                    n.bars.pop_front();
                }
            }
            Event::Error { ended, .. } => n.failed |= *ended,
            _ => {}
        });
    }
}

/// A market being followed for the alerts on it.
struct Followed {
    _watch: Watch,
    /// Oldest first; for a price alone one bar that is its last trade.
    bars: Vec<Bar>,
    /// The bars before the first one told have been read.
    whole: bool,
}

pub struct Engine {
    store: Store,
    hub: Arc<Hub>,
    streams: Arc<Streams>,
    inbox: Arc<Inbox>,
    alerts: tokio::sync::Mutex<Book>,
}

#[derive(Default)]
struct Book {
    by: BTreeMap<i64, Alert>,
    /// How far over its level each alert's first condition was last.
    before: HashMap<i64, Option<f64>>,
    /// They couldn't be read yet.
    unread: bool,
}

impl Engine {
    pub fn new(store: Store, hub: Arc<Hub>, streams: Arc<Streams>) -> Arc<Self> {
        let alerts = tokio::sync::Mutex::new(Book { unread: true, ..Default::default() });
        Arc::new(Self { store, hub, streams, inbox: Arc::default(), alerts })
    }

    /// Reads the alerts once the store can be: nothing is lost meanwhile, as
    /// none can be written either.
    async fn load(&self, book: &mut Book) -> Result<(), Fault> {
        if !book.unread {
            return Ok(());
        }
        for (id, v) in self.store.alerts().await? {
            match serde_json::from_value::<Alert>(v) {
                Ok(a) => {
                    book.by.insert(id, Alert { id, ..a });
                }
                Err(e) => tracing::warn!("alert {id} can't be read: {e}"),
            }
        }
        book.unread = false;
        Ok(())
    }

    pub async fn run(self: Arc<Self>) {
        let mut followed: HashMap<Topic, Followed> = HashMap::new();
        let mut later: HashMap<Topic, Instant> = HashMap::new();
        loop {
            self.follow(&mut followed, &mut later).await;
            tokio::select! {
                _ = self.inbox.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            let news = std::mem::take(&mut *self.inbox.news.lock().expect("alerts inbox lock"));
            let asked = self.inbox.asked.swap(false, Ordering::Relaxed);
            let mut changed: HashSet<Topic> = match asked {
                true => followed.iter().filter(|(_, f)| f.whole).map(|(t, _)| t.clone()).collect(),
                false => HashSet::new(),
            };
            for (topic, n) in news {
                if n.failed {
                    followed.remove(&topic);
                    later.insert(topic, Instant::now() + RETRY);
                    continue;
                }
                let Some(f) = followed.get_mut(&topic) else { continue };
                take_in(f, n);
                if f.whole {
                    changed.insert(topic);
                }
            }
            self.look(&followed, &changed).await;
            tokio::time::sleep(PACE).await;
        }
    }

    /// Follows the markets active alerts are on, and no others.
    async fn follow(&self, followed: &mut HashMap<Topic, Followed>, later: &mut HashMap<Topic, Instant>) {
        let mut wanted: HashSet<Topic> = HashSet::new();
        {
            let mut book = self.alerts.lock().await;
            if let Err((_, e)) = self.load(&mut book).await {
                tracing::debug!("alerts: {}", e.0["error"]);
                return;
            }
            wanted.extend(book.by.values().filter(|a| a.active).filter_map(Alert::topic));
        }
        followed.retain(|t, _| wanted.contains(t));
        later.retain(|_, at| *at > Instant::now());
        for topic in wanted {
            if followed.contains_key(&topic) || later.contains_key(&topic) {
                continue;
            }
            let Ok(watch) = self.streams.watch(topic.clone(), self.inbox.clone()) else {
                later.insert(topic, Instant::now() + RETRY);
                continue;
            };
            let whole = matches!(topic, Topic::Quote(_));
            followed.insert(topic.clone(), Followed { _watch: watch, bars: Vec::new(), whole });
            if let Topic::Bars(id, iv, _) = topic.clone() {
                let (market, inbox) = (self.streams.market.clone(), self.inbox.clone());
                tokio::spawn(async move {
                    match market.bars(&id, iv, None, BARS).await {
                        Ok(page) => inbox.tell(&topic, |n| n.history = Some(page.bars.clone())),
                        Err(e) => {
                            tracing::debug!("alerts: {topic:?}: {e}");
                            inbox.tell(&topic, |n| n.failed = true);
                        }
                    }
                });
            }
        }
    }

    /// Looks at the alerts on markets that changed, and ends those past their
    /// time.
    async fn look(&self, followed: &HashMap<Topic, Followed>, changed: &HashSet<Topic>) {
        let now = now_ms();
        let mut book = self.alerts.lock().await;
        let Book { by, before, .. } = &mut *book;
        for (id, a) in by.iter_mut().filter(|(_, a)| a.active) {
            if a.expires_at.is_some_and(|t| t <= now) {
                a.active = false;
                self.keep(*id, a).await;
                continue;
            }
            let Some(topic) = a.topic().filter(|t| changed.contains(t)) else { continue };
            let Some(f) = followed.get(&topic) else { continue };
            let Some(price) = f.bars.last().map(|b| b.c) else { continue };
            let met = a.met;
            let fires = a.fires(before.entry(*id).or_default(), &f.bars, now);
            let message = a.message(&f.bars);
            // The level is the same from the new anchor: what was seen of the
            // crossing still holds.
            let moved = a.follow_lines(&f.bars);
            if !fires {
                if met != a.met || moved {
                    self.keep(*id, a).await;
                }
                continue;
            }
            a.triggered_at = Some(now);
            a.active = !a.once;
            self.keep(*id, a).await;
            self.announce(a, &message, price, now).await;
        }
    }

    async fn keep(&self, id: i64, a: &Alert) {
        if let Err(e) = self.store.set_alert(id, json!(a)).await {
            tracing::warn!("alert {id} could not be kept: {e:?}");
        }
    }

    async fn announce(&self, a: &Alert, message: &str, price: f64, now: i64) {
        tracing::info!("alert {}: {message} (at {price})", a.id);
        let entry = json!({ "alert_id": a.id, "market": a.market, "message": message, "price": price, "ts": now });
        let log_id = self.store.log_alert(entry).await.map_err(|e| tracing::warn!("alert log: {e:?}")).ok();
        self.hub.publish(Envelope {
            group: "ALERT_SOURCE",
            source: "alerts",
            kind: "alert",
            symbol: a.market.clone(),
            ts: now,
            data: json!({ "alert_id": a.id, "message": message, "price": price, "log_id": log_id }),
        });
    }

    async fn add(&self, mut new: Alert) -> Result<Value, Fault> {
        let mut book = self.alerts.lock().await;
        self.load(&mut book).await?;
        if book.by.len() >= MOST_ALERTS {
            return Err(fault(StatusCode::INSUFFICIENT_STORAGE, format!("there can be {MOST_ALERTS} alerts at most")));
        }
        new.id = self.store.add_alert(json!(new)).await?;
        let shown = new.shown();
        book.by.insert(new.id, new);
        self.inbox.ask();
        Ok(shown)
    }

    /// Puts `now` in the place of the alert it was made from. `moved` when
    /// its market, bars or conditions changed, `switched` when it says itself
    /// whether it is active. None when the alert is gone.
    async fn amend(&self, mut now: Alert, moved: bool, switched: bool) -> Result<Option<Value>, Fault> {
        let mut book = self.alerts.lock().await;
        let id = now.id;
        let Some(a) = book.by.get_mut(&id) else { return Ok(None) };
        // It may have fired since it was read.
        now.triggered_at = a.triggered_at;
        if !moved {
            now.conditions = a.conditions.clone(); // a line may have been moved on
        }
        if !switched {
            now.active = a.active;
        }
        // A new question, or the same asked anew, starts from where the market
        // is: a line dragged over the price has not been crossed by it.
        let anew = moved || (now.active && !a.active);
        now.met = !anew && a.met;
        self.store.set_alert(id, json!(now)).await?;
        let shown = now.shown();
        *a = now;
        if anew {
            book.before.remove(&id);
        }
        self.inbox.ask();
        Ok(Some(shown))
    }
}

fn take_in(f: &mut Followed, n: News) {
    if let Some(p) = n.price {
        f.bars = vec![Bar { t: 0, o: p, h: p, l: p, c: p, v: 0.0 }];
        return;
    }
    if let Some(h) = n.history {
        f.bars = merge_older(h, std::mem::take(&mut f.bars));
        f.whole = true;
    }
    for b in n.bars {
        match f.bars.last().map(|l| l.t) {
            Some(t) if t == b.t => *f.bars.last_mut().expect("has a last") = b,
            Some(t) if t > b.t => {}
            _ => f.bars.push(b),
        }
    }
    let over = f.bars.len().saturating_sub(BARS);
    f.bars.drain(..over);
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/alerts", get(list).post(create))
        .route("/api/alerts/log", get(log))
        .route("/api/alerts/{id}", put(change).delete(remove))
}

async fn list(State(s): State<AppState>) -> Result<Json<Value>, Fault> {
    let mut book = s.alerts.alerts.lock().await;
    s.alerts.load(&mut book).await?;
    Ok(Json(json!({ "alerts": book.by.values().map(Alert::shown).collect::<Vec<_>>() })))
}

fn bad(m: impl std::fmt::Display) -> Fault {
    fault(StatusCode::BAD_REQUEST, m)
}

fn market_fault(e: MarketError) -> Fault {
    let status = axum::response::IntoResponse::into_response(e.clone()).status();
    fault(status, e)
}

/// Refuses a market that doesn't exist, or a bar size it hasn't: such an
/// alert would wait for ever. One that can't be asked just now is let be.
async fn exists(s: &AppState, a: &Alert) -> Result<(), Fault> {
    let id = MarketId::parse(&a.market).map_err(market_fault)?;
    if !a.on_price() {
        let iv = Interval::parse(&a.interval).ok_or_else(|| bad("bad interval"))?;
        match s.market.plan(&id, iv, Session::Usual).await {
            Err(e) if e.permanent() => return Err(market_fault(e)),
            _ => {}
        }
    }
    match s.market.quote(&id).await {
        Err(e) if e.permanent() => Err(market_fault(e)),
        _ => Ok(()),
    }
}

async fn create(State(s): State<AppState>, body: Result<Body<Value>, MarketError>) -> Result<Json<Value>, Fault> {
    let Body(mut v) = body.map_err(market_fault)?;
    let Some(o) = v.as_object_mut() else { return Err(bad("an alert is an object")) };
    // These are the server's to say.
    for k in ["id", "created_at", "triggered_at", "met"] {
        o.remove(k);
    }
    let many = o.remove("markets");
    let markets: Vec<String> = match &many {
        None => vec![o.get("market").and_then(Value::as_str).unwrap_or("").to_string()],
        Some(m) => serde_json::from_value(m.clone()).map_err(|_| bad("markets is a list of market ids"))?,
    };
    if markets.is_empty() || markets.len() > MOST_MARKETS {
        return Err(bad(format!("markets names 1 to {MOST_MARKETS}")));
    }
    // All are checked before any is made.
    let mut new = Vec::new();
    for m in markets {
        v["market"] = m.into();
        let mut a: Alert = serde_json::from_value(v.clone()).map_err(|e| bad(format!("not an alert: {e}")))?;
        a.check().map_err(bad)?;
        a.created_at = now_ms();
        if !new.iter().any(|n: &Alert| n.market == a.market) {
            new.push(a);
        }
    }
    for checked in futures_util::future::join_all(new.iter().map(|a| exists(&s, a))).await {
        checked?;
    }
    let mut made = Vec::new();
    for a in new {
        made.push(s.alerts.add(a).await?);
    }
    Ok(Json(if many.is_some() { json!({ "alerts": made }) } else { made.remove(0) }))
}

async fn change(State(s): State<AppState>, Path(id): Path<i64>, body: Result<Body<Value>, MarketError>) -> Result<Json<Value>, Fault> {
    let Body(v) = body.map_err(market_fault)?;
    let Some(o) = v.as_object() else { return Err(bad("the changed fields are an object")) };
    let none = || fault(StatusCode::NOT_FOUND, format!("no alert {id}"));
    let was = {
        let mut book = s.alerts.alerts.lock().await;
        s.alerts.load(&mut book).await?;
        book.by.get(&id).cloned().ok_or_else(none)?
    };
    let mut merged = json!(was);
    for k in ["market", "interval", "conditions", "once", "active", "note", "drawing", "expires_at"] {
        if let Some(x) = o.get(k) {
            merged[k] = x.clone();
        }
    }
    let mut now: Alert = serde_json::from_value(merged).map_err(|e| bad(format!("not an alert: {e}")))?;
    now.check().map_err(bad)?;
    let moved = now.market != was.market || now.interval != was.interval || now.conditions != was.conditions;
    if moved {
        exists(&s, &now).await?;
    }
    let shown = s.alerts.amend(now, moved, o.get("active").is_some()).await?;
    shown.map(Json).ok_or_else(none)
}

async fn remove(State(s): State<AppState>, Path(id): Path<i64>) -> Result<Json<Value>, Fault> {
    let mut book = s.alerts.alerts.lock().await;
    s.alerts.load(&mut book).await?;
    let deleted = s.alerts.store.delete_alert(id).await?;
    book.by.remove(&id);
    book.before.remove(&id);
    Ok(Json(json!({ "deleted": deleted })))
}

#[derive(Deserialize)]
struct LogQuery {
    limit: Option<usize>,
}

async fn log(State(s): State<AppState>, q: Result<Query<LogQuery>, MarketError>) -> Result<Json<Value>, Fault> {
    let Query(q) = q.map_err(market_fault)?;
    Ok(Json(json!({ "items": s.alerts.store.alert_log(q.limit.unwrap_or(100).clamp(1, 1000)).await? })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::Market;
    use crate::workspace::tests::Temp;

    fn alert(v: Value) -> Alert {
        let mut a: Alert = serde_json::from_value(v).unwrap();
        a.check().unwrap();
        a
    }

    fn price(ops: &[(&str, f64)], once: bool) -> Alert {
        let conditions: Vec<Value> = ops.iter().map(|(op, v)| json!({"left": {"kind": "price"}, "op": op, "value": v})).collect();
        alert(json!({"market": "BINANCE:BTCUSDT", "conditions": conditions, "once": once}))
    }

    fn at(p: f64) -> Vec<Bar> {
        vec![Bar { t: 0, o: p, h: p, l: p, c: p, v: 1.0 }]
    }

    /// The moments, by index, at which `a` fires over these prices.
    fn moments(a: &mut Alert, prices: &[f64], apart: i64) -> Vec<usize> {
        let mut before = None;
        let mut out = Vec::new();
        for (i, p) in prices.iter().enumerate() {
            let now = 1_000_000 + i as i64 * apart;
            if a.active && a.fires(&mut before, &at(*p), now) {
                a.triggered_at = Some(now);
                a.active = !a.once;
                out.push(i);
            }
        }
        out
    }

    #[test]
    fn a_crossing_fires_as_it_happens() {
        let up = |once| price(&[("cross_up", 105.0)], once);
        assert_eq!(moments(&mut up(true), &[99.0, 101.0, 106.0, 99.0, 107.0], 1000), [2]);
        // The first price only finds the place, on either side.
        assert_eq!(moments(&mut up(true), &[106.0, 107.0], 1000), Vec::<usize>::new());
        // Touching is crossing; going on from the touch is not another.
        assert_eq!(moments(&mut up(false), &[104.0, 105.0, 106.0], 100_000), [1]);
        assert_eq!(moments(&mut price(&[("cross_down", 105.0)], true), &[104.0, 106.0, 105.0], 1000), [2]);
        assert_eq!(moments(&mut price(&[("cross", 105.0)], false), &[104.0, 106.0, 104.0, 106.0], 100_000), [1, 2, 3]);
    }

    #[test]
    fn one_that_stays_waits_a_minute() {
        let mut a = price(&[("cross", 105.0)], false);
        assert_eq!(moments(&mut a, &[104.0, 106.0, 104.0, 106.0, 104.0], 25_000), [1, 4]);
    }

    #[test]
    fn lasting_conditions_fire_as_they_come_to_hold() {
        let mut a = price(&[("above", 100.0), ("below", 110.0)], false);
        // Held from 105 on: once. Left at 111, held again at 109: again.
        assert_eq!(moments(&mut a, &[99.0, 111.0, 105.0, 106.0, 104.0, 111.0, 109.0, 108.0], 30_000), [2, 6]);
        // It holds already when it is made: that counts as coming to.
        assert_eq!(moments(&mut price(&[("above", 100.0)], true), &[105.0], 1000), [0]);
    }

    #[test]
    fn having_held_survives_a_restart() {
        let mut a = price(&[("above", 100.0)], false);
        assert_eq!(moments(&mut a, &[105.0], 1000), [0]);
        a.triggered_at = Some(0);
        let mut again: Alert = serde_json::from_value(json!(a)).unwrap();
        assert_eq!(moments(&mut again, &[106.0, 107.0], 100_000), Vec::<usize>::new());
        assert!(again.shown().get("met").is_none(), "the API doesn't show it");
    }

    #[test]
    fn a_crossing_needs_the_others_to_hold() {
        let mut a = price(&[("cross_up", 105.0), ("below", 107.0)], false);
        assert_eq!(moments(&mut a, &[104.0, 108.0, 104.0, 106.0], 100_000), [3]);
    }

    #[test]
    fn reads_indicators_and_another_side() {
        let bars = |c: &[f64]| -> Vec<Bar> { c.iter().enumerate().map(|(i, c)| Bar { t: i as i64, o: *c, h: *c, l: *c, c: *c, v: (i + 1) as f64 }).collect() };
        let b = bars(&[2.0, 4.0, 6.0, 8.0, 12.0]);
        let term = |v: Value| serde_json::from_value::<Term>(v).unwrap().at(&b);
        assert_eq!(term(json!({"kind": "price"})), 12.0);
        assert_eq!(term(json!({"kind": "change_pct"})), 50.0);
        assert_eq!(term(json!({"kind": "ema", "period": 3})), 9.0);
        assert_eq!(term(json!({"kind": "sma", "period": 2})), 10.0);
        assert_eq!(term(json!({"kind": "rsi", "period": 3})), 100.0);
        assert_eq!(term(json!({"kind": "volume"})), 5.0);
        assert_eq!(term(json!({"kind": "rvol", "period": 4})), 2.0);
        assert!(term(json!({"kind": "macd_hist"})).is_nan() && term(json!({"kind": "ema"})).is_nan());

        // The price crossing its average: 12 over 9 after 5 under 5.67.
        let mut a = alert(json!({"market": "US:AAPL", "interval": "1h", "conditions": [
            {"left": {"kind": "price"}, "op": "cross_up", "right": {"kind": "sma", "period": 3}}]}));
        let mut before = None;
        assert!(!a.fires(&mut before, &bars(&[6.0, 6.0, 5.0]), 1));
        assert!(a.fires(&mut before, &bars(&[6.0, 6.0, 5.0, 12.0]), 2));
        assert_eq!(a.message(&b), "US:AAPL 1h: price crossed above SMA(3)");
        // Too few bars: nothing to say, and no place found.
        assert!(!a.fires(&mut None, &bars(&[6.0]), 3));
    }

    const M: i64 = 60_000;

    /// Closes a minute apart, the first at the minute `from`.
    fn minutes(from: i64, closes: &[f64]) -> Vec<Bar> {
        closes.iter().enumerate().map(|(i, c)| Bar { t: (from + i as i64) * M, o: *c, h: *c, l: *c, c: *c, v: 1.0 }).collect()
    }

    fn on_line(op: &str, line: Value) -> Alert {
        let mut line = line;
        line["kind"] = "line".into();
        alert(json!({"market": "BINANCE:BTCUSDT", "interval": "1m", "once": false, "drawing": "d-1",
            "conditions": [{"left": {"kind": "price"}, "op": op, "right": line}]}))
    }

    fn level(a: &Alert, bars: &[Bar]) -> f64 {
        bars.last().unwrap().c - a.conditions[0].over(bars, M)
    }

    #[test]
    fn a_rising_line_meets_a_flat_price() {
        // 100 at minute 10, one more each minute: over 105.5 at minute 16.
        let mut a = on_line("cross_down", json!({"t": 10 * M, "p": 100.0, "step": 1.0}));
        assert!(!a.on_price() && matches!(a.topic(), Some(Topic::Bars(..))));
        let mut before = None;
        let fired: Vec<i64> = (10..20)
            .filter(|m| {
                let b = minutes(5, &vec![105.5; (m - 4) as usize]);
                a.fires(&mut before, &b, m * 100 * M)
            })
            .collect();
        assert_eq!(fired, [16]);
        assert_eq!(a.message(&minutes(5, &[105.5; 12])), "BINANCE:BTCUSDT 1m: price crossed below the line at 106");
        // On its anchor and before it, the line is at its own price.
        assert_eq!(level(&a, &minutes(5, &[1.0; 6])), 100.0);
        assert_eq!(level(&a, &minutes(5, &[1.0; 3])), 100.0);
    }

    #[test]
    fn a_line_ends() {
        let mut a = on_line("cross", json!({"t": 0, "p": 100.0, "step": 0.0, "until": 3 * M}));
        let mut before = None;
        assert!(!a.fires(&mut before, &minutes(0, &[99.0, 99.0, 99.0]), 1));
        assert!(a.fires(&mut before, &minutes(0, &[99.0, 99.0, 99.0, 101.0]), 2), "on its last bar");
        assert!(!a.fires(&mut before, &minutes(0, &[99.0, 99.0, 99.0, 101.0, 99.0]), 100 * M));
        assert!(level(&a, &minutes(0, &[1.0; 5])).is_nan());
    }

    #[test]
    fn a_line_on_a_log_scale_multiplies() {
        let a = on_line("above", json!({"t": 0, "p": 100.0, "step": 1.1, "log": true}));
        assert!((level(&a, &minutes(0, &[1.0; 3])) - 121.0).abs() < 1e-9);
    }

    #[test]
    fn an_anchor_older_than_the_bars_is_reckoned() {
        let a = on_line("above", json!({"t": 0, "p": 0.0, "step": 1.0}));
        // Minutes 50 to 59 are kept: 59 since the anchor.
        assert_eq!(level(&a, &minutes(50, &[1.0; 10])), 59.0);
        // Ten bars a day, a day apart: two days before are twenty bars.
        const DAY: i64 = 1440;
        let mut bars = Vec::new();
        for d in 2..42 {
            bars.extend(minutes(d * DAY, &[1.0; 10]));
        }
        let got = level(&a, &bars);
        assert!((got - 419.0).abs() < 2.0, "{got}");
    }

    #[test]
    fn an_anchor_moves_on_without_a_trace() {
        // The same line and prices, one of them moved on as the engine does.
        for (line, wave) in [
            (json!({"t": 0, "p": 100.0, "step": 0.01}), 5.0),
            (json!({"t": 0, "p": 100.0, "step": 1.0001, "log": true}), 5.0),
        ] {
            let (mut still, mut moving) = (on_line("cross", line.clone()), on_line("cross", line));
            let (mut b1, mut b2) = (None, None);
            let prices: Vec<f64> = (0..900).map(|i| 104.0 + wave * (i as f64 / 40.0).sin()).collect();
            let (mut fired, mut moves) = (0, 0);
            for i in 1..prices.len() {
                let all = minutes(0, &prices[..i]);
                let kept = &all[i.saturating_sub(BARS)..];
                let now = i as i64 * 10 * M;
                let (x, y) = (still.fires(&mut b1, &all, now), moving.fires(&mut b2, kept, now));
                assert_eq!(x, y, "bar {i}");
                let was = level(&moving, kept);
                if moving.follow_lines(kept) {
                    moves += 1;
                    assert!((level(&moving, kept) - was).abs() < 1e-9);
                }
                fired += usize::from(x);
            }
            assert!(fired >= 3 && moves == 4, "fired {fired}, moved {moves}");
        }
    }

    #[test]
    fn levels_are_told_in_few_digits() {
        for (x, want) in [(48123.456789, "48123.5"), (106.0, "106"), (0.000012345678, "0.0000123457"), (1234567.89, "1234568"), (-2.5, "-2.5")] {
            assert_eq!(plain(x), want);
        }
    }

    #[test]
    fn refuses_a_line_that_is_none() {
        let read = |v: Value| -> Result<(), String> {
            let c = json!([v]);
            let mut a: Alert = serde_json::from_value(json!({"market": "US:AAPL", "conditions": c})).map_err(|e| e.to_string())?;
            a.check()
        };
        let right = |l: Value| read(json!({"left": {"kind": "price"}, "op": "cross", "right": l}));
        assert!(right(json!({"kind": "line", "t": 1, "p": -1.0, "step": 0})).is_ok());
        for bad in [
            json!({"kind": "line"}),
            json!({"kind": "line", "t": 1, "p": 1}),
            json!({"kind": "line", "t": 1, "p": null, "step": 1}),
            json!({"kind": "line", "t": 1, "p": 1, "step": 1, "period": 5}),
            json!({"kind": "line", "t": 1, "p": 0, "step": 1, "log": true}),
            json!({"kind": "line", "t": 1, "p": 1, "step": -1, "log": true}),
        ] {
            assert!(right(bad.clone()).is_err(), "{bad}");
        }
        assert!(read(json!({"left": {"kind": "line", "t": 1, "p": 1, "step": 1}, "op": "cross", "value": 1})).is_err());
        let mut a = on_line("cross", json!({"t": 0, "p": 1.0, "step": 0.0}));
        assert_eq!(a.shown()["drawing"], "d-1");
        assert_eq!(a.shown()["conditions"][0]["right"], json!({"kind": "line", "t": 0, "p": 1.0, "step": 0.0, "log": false, "until": null}));
        a.drawing = Some("x".repeat(65));
        assert!(a.check().is_err());
    }

    #[test]
    fn refuses_what_could_never_fire() {
        let c = |op: &str| json!({"left": {"kind": "price"}, "op": op, "value": 1});
        for (v, why) in [
            (json!([]), "none"),
            (json!([c("above"), c("above"), c("above"), c("above"), c("above")]), "five"),
            (json!([c("above"), c("cross")]), "a crossing second"),
            (json!([{"left": {"kind": "price"}, "op": "above"}]), "no level"),
            (json!([{"left": {"kind": "price"}, "op": "above", "value": 1, "right": {"kind": "ema"}}]), "two levels"),
            (json!([{"left": {"kind": "ema"}, "op": "above", "right": {"kind": "ema"}}]), "itself"),
            (json!([{"left": {"kind": "ema", "period": 0}, "op": "above", "value": 1}]), "period 0"),
            (json!([{"left": {"kind": "price", "period": 5}, "op": "above", "value": 1}]), "a price's period"),
        ] {
            let mut a: Alert = serde_json::from_value(json!({"market": "US:AAPL", "conditions": v})).unwrap();
            assert!(a.check().is_err(), "{why} taken");
        }
        assert!(serde_json::from_value::<Alert>(json!({"market": "US:AAPL", "conditions": [{"left": {"kind": "moon"}, "op": "above", "value": 1}]})).is_err());
    }

    #[test]
    fn bars_told_join_those_read() {
        let bar = |t: i64, c: f64| Bar { t, o: c, h: c, l: c, c, v: 1.0 };
        let s = Streams::new(Market::new(true).unwrap(), "wss://unused.invalid");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in = rt.enter();
        let watch = s.watch(Topic::Quote(MarketId::parse("US:AAPL").unwrap()), Arc::new(Inbox::default())).unwrap();
        let mut f = Followed { _watch: watch, bars: Vec::new(), whole: false };
        take_in(&mut f, News { bars: [bar(30, 3.5)].into(), ..Default::default() });
        assert!(!f.whole);
        take_in(&mut f, News { history: Some(vec![bar(10, 1.0), bar(20, 2.0), bar(30, 3.0)]), ..Default::default() });
        take_in(&mut f, News { bars: [bar(20, 9.0), bar(30, 4.0), bar(40, 5.0)].into(), ..Default::default() });
        assert!(f.whole);
        assert_eq!(f.bars, [bar(10, 1.0), bar(20, 2.0), bar(30, 4.0), bar(40, 5.0)]);
    }

    #[tokio::test]
    async fn dragging_a_line_over_the_price_is_no_crossing() {
        let t = Temp::new("drag");
        let store = t.store().await;
        let streams = Streams::new(Market::new(true).unwrap(), "wss://unused.invalid");
        let e = Engine::new(store.clone(), Arc::new(Hub::new()), streams.clone());
        let id = e.add(on_line("cross", json!({"t": 0, "p": 110.0, "step": 0.0}))).await.unwrap()["id"].as_i64().unwrap();
        let topic = e.alerts.lock().await.by[&id].topic().unwrap();
        let watch = streams.watch(topic.clone(), Arc::new(Inbox::default())).unwrap();
        let mut followed = HashMap::from([(topic.clone(), Followed { _watch: watch, bars: minutes(0, &[100.0; 3]), whole: true })]);
        let changed = HashSet::from([topic.clone()]);
        let fired = async || store.alert_log(9).await.unwrap().len();
        e.look(&followed, &changed).await;
        assert_eq!(e.alerts.lock().await.before[&id], Some(-10.0));

        // From over the price to under it.
        let mut now = e.alerts.lock().await.by[&id].clone();
        now.conditions[0].line().unwrap().p = 90.0;
        let shown = e.amend(now, true, false).await.unwrap().unwrap();
        assert_eq!(shown["conditions"][0]["right"]["p"], 90.0);
        e.look(&followed, &changed).await;
        assert_eq!(fired().await, 0);
        // A new note forgets nothing: the price falling through still counts.
        let mut now = e.alerts.lock().await.by[&id].clone();
        now.note = "n".into();
        e.amend(now, false, false).await.unwrap();
        followed.get_mut(&topic).unwrap().bars = minutes(0, &[100.0, 100.0, 89.0]);
        e.look(&followed, &changed).await;
        assert_eq!(fired().await, 1);
        let log = store.alert_log(1).await.unwrap();
        assert_eq!(log[0]["message"], "BINANCE:BTCUSDT 1m: price crossed the line at 90 — n");
    }

    #[tokio::test]
    async fn the_engine_fires_logs_and_tells() {
        let t = Temp::new("engine");
        let store = t.store().await;
        let hub = Arc::new(Hub::new());
        let mut told = hub.subscribe();
        let e = Engine::new(store.clone(), hub.clone(), Streams::new(Market::new(true).unwrap(), "wss://unused.invalid"));
        e.add(price(&[("above", 0.5)], true)).await.unwrap();
        e.add(alert(json!({"market": "BINANCE:ETHUSDT", "interval": "5m", "conditions": [
            {"left": {"kind": "rsi"}, "op": "above", "value": 0}]}))).await.unwrap();
        e.add(price(&[("above", 1e12)], true)).await.unwrap();
        let running = tokio::spawn(e.clone().run());
        let mut heard = HashSet::new();
        while heard.len() < 2 {
            let env = tokio::time::timeout(Duration::from_secs(10), told.recv()).await.expect("in time").unwrap();
            assert_eq!((env.group, env.kind), ("ALERT_SOURCE", "alert"));
            heard.insert(env.data["alert_id"].as_i64().unwrap());
        }
        running.abort();
        assert_eq!(heard, HashSet::from([1, 2]));
        // Those who connect later are not told of what is past.
        assert!(hub.snapshot().is_empty());
        assert_eq!(store.alert_log(10).await.unwrap().len(), 2);
        let kept = store.alerts().await.unwrap();
        let active: Vec<bool> = kept.iter().map(|(_, a)| a["active"].as_bool().unwrap()).collect();
        assert_eq!(active, [false, false, true]);
    }
}
