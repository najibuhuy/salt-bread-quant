//! The one way out to the exchanges: a shared client, few requests at a time
//! to each host, and a real rest when a host says "too many".

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use reqwest::{Client, Method, Url};
use serde_json::Value;
use tokio::sync::Semaphore;

use super::proxy::Proxy;
use super::MarketError;

/// Browsers' own; it says nothing of who runs this server.
const UA: &str = "Mozilla/5.0";
const PER_HOST: usize = 6;
/// Binance's list of symbols is 3 MB; nothing asked for here is near this.
const MAX_BODY: usize = 32 << 20;
const REST: Duration = Duration::from_secs(60);
const LONGEST_REST: Duration = Duration::from_secs(30 * 60);
/// After a host could not be reached: long enough not to pile up connection
/// attempts, short enough to notice it is back.
const UNREACHABLE_REST: Duration = Duration::from_secs(15);

pub struct Upstream {
    http: Client,
    proxy: Option<Proxy>,
    hosts: DashMap<&'static str, Arc<Host>>,
}

struct Host {
    gate: Semaphore,
    state: Mutex<HostState>,
}

#[derive(Default)]
struct HostState {
    resting: Option<(Instant, MarketError)>,
    /// Throttles in a row; each doubles the next rest.
    strikes: u32,
    /// When the next request of each paced kind may go.
    paces: std::collections::HashMap<&'static str, Instant>,
}

/// An answer the caller has to judge: 2xx, or a 4xx that is about the request.
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// How long to rest after a throttle. A server's own word wins when longer.
fn rest_for(status: u16, retry_after: Option<u64>, strikes: u32) -> Duration {
    // 418 is Binance's ban for not listening to its 429s.
    let base = if status == 418 { REST * 5 } else { REST };
    let grown = (base * 2u32.pow(strikes.min(5))).min(LONGEST_REST);
    match retry_after {
        // A day at most: a nonsense header must not switch a market off.
        Some(s) => grown.max(Duration::from_secs(s.min(86_400))),
        None => grown,
    }
}

impl Upstream {
    pub fn new(proxy: Option<Proxy>) -> reqwest::Result<Self> {
        let mut http = Client::builder()
            .user_agent(UA)
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(6))
            // Only the hosts named in this code are ever asked.
            .redirect(reqwest::redirect::Policy::none())
            .pool_idle_timeout(Duration::from_secs(60));
        if let Some(p) = &proxy {
            http = http.proxy(p.for_client()?);
        }
        Ok(Self { http: http.build()?, proxy, hosts: DashMap::new() })
    }

    /// The proxy a connection to `host` takes, if any.
    pub fn proxy(&self, host: &str) -> Option<&Proxy> {
        Proxy::on_the_way(self.proxy.as_ref(), host)
    }

    fn host(&self, host: &'static str) -> Arc<Host> {
        self.hosts
            .entry(host)
            .or_insert_with(|| {
                Arc::new(Host { gate: Semaphore::new(PER_HOST), state: Mutex::default() })
            })
            .clone()
    }

    /// Makes `host` rest, as when an answer's body says "too many requests".
    pub fn throttled(&self, host: &'static str, status: u16, retry_after: Option<u64>) -> MarketError {
        let h = self.host(host);
        let mut st = h.state.lock().expect("host lock");
        // Requests already under way when the first was refused count as one.
        if let Some((until, e)) = &st.resting {
            if *until > Instant::now() && retry_after.is_none() {
                return e.clone();
            }
        }
        let rest = rest_for(status, retry_after, st.strikes);
        st.strikes += 1;
        let e = MarketError::Resting {
            message: format!("{host} asked us to slow down (HTTP {status}); it is left alone for {}s", rest.as_secs()),
            until: Instant::now() + rest,
        };
        tracing::warn!("market: {e}");
        st.resting = Some((Instant::now() + rest, e.clone()));
        e
    }

    fn unreachable(&self, host: &'static str, e: &reqwest::Error) -> MarketError {
        let words = words_of(e);
        let why = connect_why(&words);
        let e = MarketError::Upstream(match self.proxy(host) {
            Some(p) => p.trouble(host, &words, why),
            None => format!("{host} can't be reached from this server ({why}); it may be blocked on this network"),
        });
        let h = self.host(host);
        h.state.lock().expect("host lock").resting = Some((Instant::now() + UNREACHABLE_REST, e.clone()));
        e
    }

    /// Waits for this kind of request's turn, `every` apart.
    pub async fn pace(&self, host: &'static str, kind: &'static str, every: Duration) {
        let h = self.host(host);
        let at = {
            let mut st = h.state.lock().expect("host lock");
            let now = Instant::now();
            let at = st.paces.get(kind).copied().unwrap_or(now).max(now);
            st.paces.insert(kind, at + every);
            at
        };
        tokio::time::sleep_until(at.into()).await;
    }

    pub async fn get(
        &self,
        host: &'static str,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Reply, MarketError> {
        self.send(Method::GET, host, path, query, None).await
    }

    pub async fn send(
        &self,
        method: Method,
        host: &'static str,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Reply, MarketError> {
        let (status, bytes) = self.raw(method, host, path, query, body).await?;
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if body.is_null() && (200..300).contains(&status) {
            return Err(MarketError::Upstream(format!("{host} sent something that isn't JSON")));
        }
        Ok(Reply { status, body })
    }

    /// The same for an answer in another form: its status and its bytes.
    pub async fn raw(
        &self,
        method: Method,
        host: &'static str,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<(u16, Vec<u8>), MarketError> {
        let mut url = Url::parse(&format!("https://{host}{path}"))
            .map_err(|_| MarketError::Bad("bad symbol".into()))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str())));
        }
        let h = self.host(host);
        let _turn = h.gate.acquire().await.map_err(|_| MarketError::Upstream("shutting down".into()))?;
        // After the wait: whoever was ahead may have been told to stop.
        if let Some((until, e)) = &h.state.lock().expect("host lock").resting {
            if *until > Instant::now() {
                return Err(e.clone());
            }
        }

        let accept = if host == "feeds.finance.yahoo.com" { "application/rss+xml, application/xml" } else { "application/json" };
        let request = || {
            let mut r = self.http.request(method.clone(), url.clone()).header("Accept", accept);
            if host == "api.gateio.ws" {
                // Sizes with their decimals, not cut to whole contracts.
                r = r.header("X-Gate-Size-Decimal", "1");
            }
            if host == "scanner.tradingview.com" {
                r = r.header("Origin", "https://www.tradingview.com");
            }
            match body {
                Some(b) => r.json(b),
                None => r,
            }
        };
        let mut sent = request().send().await;
        if matches!(&sent, Err(e) if e.is_connect()) {
            tokio::time::sleep(Duration::from_millis(300)).await;
            sent = request().send().await;
        }
        let mut res = match sent {
            Ok(r) => r,
            Err(e) if e.is_connect() => return Err(self.unreachable(host, &e)),
            Err(e) if e.is_timeout() => {
                return Err(MarketError::Timeout(format!("{host} didn't answer in time")))
            }
            Err(e) => {
                tracing::debug!("market: {host}: {:#}", e.without_url());
                return Err(MarketError::Upstream(format!("{host} hung up")));
            }
        };

        let status = res.status().as_u16();
        if matches!(status, 429 | 418 | 403) {
            let after = res
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                // Bybit's 403 is a ban of ten minutes and says so only in prose.
                .or((host == "api.bybit.com" && status == 403).then_some(600));
            return Err(self.throttled(host, status, after));
        }
        if status == 451 {
            return Err(MarketError::Upstream(format!("{host} refuses this server's country (HTTP 451)")));
        }

        let mut bytes = Vec::new();
        loop {
            match res.chunk().await {
                Ok(Some(c)) if bytes.len() + c.len() > MAX_BODY => {
                    return Err(MarketError::Upstream(format!("{host} sent too much")));
                }
                Ok(Some(c)) => bytes.extend_from_slice(&c),
                Ok(None) => break,
                Err(_) => return Err(MarketError::Upstream(format!("{host} broke off its answer"))),
            }
        }
        if status >= 500 {
            return Err(MarketError::Upstream(format!("{host} is having trouble (HTTP {status})")));
        }
        {
            let mut st = h.state.lock().expect("host lock");
            if st.resting.as_ref().is_none_or(|(until, _)| *until <= Instant::now()) {
                st.resting = None;
                st.strikes = 0;
            }
        }
        Ok((status, bytes))
    }
}

/// All an error says of itself and of what caused it.
fn words_of(e: &reqwest::Error) -> String {
    let mut text = String::new();
    let mut at: Option<&dyn std::error::Error> = Some(e);
    while let Some(err) = at {
        text += &err.to_string().to_lowercase();
        text.push('\n');
        at = err.source();
    }
    text
}

/// The part of a connection error a reader can act on.
fn connect_why(text: &str) -> &'static str {
    if text.contains("dns") {
        "its name doesn't resolve"
    } else if text.contains("refused") {
        "connection refused"
    } else if text.contains("certificate") {
        "its certificate is not valid"
    } else if text.contains("timed out") {
        "connection timed out"
    } else {
        "no connection"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rests_grow_and_honour_retry_after() {
        assert_eq!(rest_for(429, None, 0), REST);
        assert_eq!(rest_for(429, None, 2), REST * 4);
        assert_eq!(rest_for(429, None, 40), LONGEST_REST);
        assert_eq!(rest_for(429, Some(7), 0), REST, "a short Retry-After is no licence to hurry");
        assert_eq!(rest_for(418, Some(7200), 0), Duration::from_secs(7200));
        assert_eq!(rest_for(429, Some(u64::MAX), 0), Duration::from_secs(86_400));
    }

    #[tokio::test]
    async fn a_resting_host_is_not_asked() {
        let up = Upstream::new(None).unwrap();
        up.throttled("example.invalid", 429, Some(120));
        let e = up.get("example.invalid", "/", &[]).await.err().unwrap();
        assert!(matches!(e, MarketError::Resting { .. }), "{e}");
        // One throttle seen by many requests under way is one strike.
        for _ in 0..5 {
            up.throttled("example.invalid", 429, None);
        }
        assert_eq!(up.host("example.invalid").state.lock().unwrap().strikes, 1);
    }

    #[tokio::test]
    async fn requests_take_the_proxy() {
        use crate::market::proxy::{tests::listener, Proxy};
        // Its name doesn't resolve: only a proxy can be asked for it.
        let ask = async |address: String| {
            let up = Upstream::new(Some(Proxy::parse(&address).unwrap())).unwrap();
            up.get("exchange.invalid", "/x", &[]).await.err().unwrap().to_string()
        };
        let (port, asked) = listener("HTTP/1.1 200 OK\r\n\r\n", None).await;
        ask(format!("http://me:p%40ss@127.0.0.1:{port}")).await;
        let head = asked.lock().unwrap()[0].to_lowercase();
        assert!(head.starts_with("connect exchange.invalid:443 http/1.1\r\n"), "{head}");
        assert!(head.contains("proxy-authorization: basic bwu6cebzcw==\r\n"), "{head}");

        for (reply, login, want) in [
            ("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", "", "asks for a login"),
            ("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", "me:s3cret@", "doesn't accept its login"),
            ("HTTP/1.1 403 Forbidden\r\n\r\n", "", "didn't connect to exchange.invalid"),
        ] {
            let (port, _) = listener(reply, None).await;
            assert_eq!(ask(format!("http://{login}127.0.0.1:{port}")).await, format!("the proxy 127.0.0.1:{port} {want}"));
        }
        let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        assert_eq!(ask(format!("http://{gone}")).await, format!("the proxy {gone} can't be reached (connection refused)"));
    }

    #[tokio::test]
    async fn paced_requests_are_spread() {
        let up = Upstream::new(None).unwrap();
        let start = Instant::now();
        for _ in 0..3 {
            up.pace("h", "trades", Duration::from_millis(20)).await;
        }
        assert!(start.elapsed() >= Duration::from_millis(40));
    }
}
