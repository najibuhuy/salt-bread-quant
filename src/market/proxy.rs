//! The way out through an HTTP proxy, for networks that block an exchange:
//! every request and socket of the market module takes it. The old sources
//! don't.

use std::fmt;

use reqwest::Url;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// More than any proxy has to say before it connects.
const LONGEST_HEAD: usize = 8 << 10;

#[derive(Clone, PartialEq)]
pub struct Proxy {
    host: String,
    port: u16,
    login: Option<(String, String)>,
    /// Hosts reached without it (`NO_PROXY`).
    spared: Vec<String>,
}

/// Its address: all that is ever shown of it, in answers and in the log.
impl fmt::Display for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the proxy {}:{}", self.host, self.port)
    }
}

/// The same: the settings are logged at start, the login must not be.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// `%40` is `@`: how a password holds what would end it.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex.filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Proxy {
    /// Reads `http://[user:pass@]host:port`. What is wrong is said without
    /// repeating the address: there may be a password in it.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let scheme = raw.split_once("://").map(|s| s.0.to_ascii_lowercase());
        match scheme.as_deref() {
            None | Some("http") => {}
            Some(s @ ("https" | "socks4" | "socks4a" | "socks5" | "socks5h")) => {
                return Err(format!("is a {s}:// proxy, and only http:// ones can be used"));
            }
            Some(_) => return Err("is not an http:// address".into()),
        }
        let shape = || {
            "is not an address like http://user:password@host:port (the login may be left out; \
             signs like @ : / # in it are written as %40 %3A %2F %23)"
                .to_string()
        };
        let whole = if scheme.is_some() { raw.to_string() } else { format!("http://{raw}") };
        let url = Url::parse(&whole).map_err(|_| shape())?;
        let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(shape)?;
        if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
            return Err(shape());
        }
        let login = (!url.username().is_empty() || url.password().is_some())
            .then(|| (unescape(url.username()), unescape(url.password().unwrap_or_default())));
        Ok(Self {
            host: host.to_string(),
            port: url.port().filter(|p| *p > 0).or((url.port().is_none()).then_some(80)).ok_or_else(shape)?,
            login,
            spared: Vec::new(),
        })
    }

    /// `MARKET_PROXY`, else the proxy this machine names for everything.
    pub fn from_env() -> Result<Option<Self>, String> {
        let one = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let any = |ks: &[&str]| ks.iter().find_map(|k| one(k));
        Self::choose(
            one("MARKET_PROXY"),
            any(&["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]),
            any(&["NO_PROXY", "no_proxy"]),
        )
    }

    fn choose(own: Option<String>, shared: Option<String>, spared: Option<String>) -> Result<Option<Self>, String> {
        if let Some(raw) = own {
            return Self::parse(&raw).map(Some).map_err(|e| format!("MARKET_PROXY {e}"));
        }
        let Some(raw) = shared else { return Ok(None) };
        match Self::parse(&raw) {
            Ok(mut p) => {
                p.spared = spared
                    .unwrap_or_default()
                    .split(',')
                    .map(|s| s.trim().trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                Ok(Some(p))
            }
            // It wasn't set for us, and the server ran with it so far.
            Err(e) => {
                tracing::warn!("market: HTTPS_PROXY {e}: requests follow it as before, WebSockets connect without it");
                Ok(None)
            }
        }
    }

    fn covers(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        !self.spared.iter().any(|s| s == "*" || host == *s || host.strip_suffix(s.as_str()).is_some_and(|h| h.ends_with('.')))
    }

    /// The same proxy for the client of the REST requests.
    pub fn for_client(&self) -> reqwest::Result<reqwest::Proxy> {
        let at = Url::parse(&format!("http://{}:{}", self.host, self.port)).expect("read from an address");
        let me = self.clone();
        let p = reqwest::Proxy::custom(move |u| u.host_str().is_some_and(|h| me.covers(h)).then(|| at.clone()));
        Ok(match &self.login {
            Some((user, pass)) => p.basic_auth(user, pass),
            None => p,
        })
    }

    /// The proxy a connection to `host` has to take.
    pub fn on_the_way<'a>(this: Option<&'a Self>, host: &str) -> Option<&'a Self> {
        this.filter(|p| p.covers(host))
    }

    fn wants_login(&self) -> String {
        match self.login {
            None => format!("{self} asks for a login"),
            Some(_) => format!("{self} doesn't accept its login"),
        }
    }

    /// Opens a connection to `host` through it, for a WebSocket. The caller
    /// limits the time.
    pub async fn tunnel(&self, host: &str, port: u16) -> Result<TcpStream, String> {
        let at = (self.host.trim_matches(['[', ']']), self.port);
        let mut tcp = TcpStream::connect(at).await.map_err(|e| {
            let refused = e.kind() == std::io::ErrorKind::ConnectionRefused;
            format!("{self} can't be reached ({})", if refused { "connection refused" } else { "no connection" })
        })?;
        let mut ask = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
        if let Some((user, pass)) = &self.login {
            ask += &format!("Proxy-Authorization: Basic {}\r\n", super::liqmap::base64(format!("{user}:{pass}").as_bytes()));
        }
        ask += "\r\n";
        let hung_up = || format!("{self} hung up before it connected to {host}:{port}");
        tcp.write_all(ask.as_bytes()).await.map_err(|_| hung_up())?;

        let (mut head, mut part) = (Vec::new(), [0u8; 1024]);
        let end = loop {
            if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if head.len() > LONGEST_HEAD {
                return Err(format!("{self} answered with something that isn't a proxy's"));
            }
            match tcp.read(&mut part).await {
                Ok(n) if n > 0 => head.extend_from_slice(&part[..n]),
                _ => return Err(hung_up()),
            }
        };
        let first = String::from_utf8_lossy(&head[..end]);
        let mut words = first.split_ascii_whitespace();
        match (words.next().unwrap_or_default().starts_with("HTTP/1."), words.next().and_then(|s| s.parse::<u16>().ok())) {
            // The exchange speaks second: anything here already isn't its.
            (true, Some(200)) if end == head.len() => Ok(tcp),
            (true, Some(407)) => Err(self.wants_login()),
            (true, Some(s)) if s != 200 => Err(format!("{self} didn't connect to {host}:{port} (HTTP {s})")),
            _ => Err(format!("{self} answered with something that isn't a proxy's")),
        }
    }

    /// What went wrong when a request to `host` found no connection, from the
    /// client's words for it: whether it is the proxy's trouble or beyond.
    pub fn trouble(&self, host: &str, words: &str, why: &str) -> String {
        if words.contains("authorization required") {
            self.wants_login()
        } else if words.contains("tunnel error: failed") {
            format!("{self} can't be reached ({why})")
        } else if words.contains("tunnel error: unsuccessful") {
            format!("{self} didn't connect to {host}")
        } else if words.contains("tunnel error") {
            format!("{self} hung up before it connected to {host}")
        } else if words.contains("timed out") {
            format!("{self} didn't connect to {host} in time")
        } else {
            format!("{host} can't be reached through {self} ({why})")
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::net::TcpListener;

    use super::*;

    /// A proxy in this process: remembers what it was asked and answers
    /// `reply`; after a 200 it joins the caller to `to`.
    pub async fn listener(reply: &'static str, to: Option<std::net::SocketAddr>) -> (u16, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        match c.read_u8().await {
                            Ok(b) => head.push(b),
                            Err(_) => return,
                        }
                    }
                    log.lock().unwrap().push(String::from_utf8(head).unwrap());
                    // In two parts: a header may come so.
                    let (a, b) = reply.split_at(reply.len() / 2);
                    let _ = c.write_all(a.as_bytes()).await;
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    let _ = c.write_all(b.as_bytes()).await;
                    if let Some(to) = to {
                        let mut on = TcpStream::connect(to).await.unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut c, &mut on).await;
                    }
                });
            }
        });
        (port, asked)
    }

    #[test]
    fn reads_addresses() {
        let p = Proxy::parse(" http://127.0.0.1:7890/ ").unwrap();
        assert_eq!((p.host.as_str(), p.port, &p.login), ("127.0.0.1", 7890, &None));
        let p = Proxy::parse("http://me:p%40ss%3A%2F@proxy.example:3128").unwrap();
        assert_eq!((p.host.as_str(), p.port), ("proxy.example", 3128));
        assert_eq!(p.login, Some(("me".into(), "p@ss:/".into())));
        assert_eq!(Proxy::parse("me:x@proxy:3128").unwrap().port, 3128, "as curl takes it");
        assert_eq!(Proxy::parse("http://[::1]:81").unwrap().host, "[::1]");
        assert_eq!(unescape("50%"), "50%");
    }

    #[test]
    fn what_is_wrong_is_said_without_the_password() {
        for raw in [
            "socks5://me:s3cret@host:1080", "https://me:s3cret@host:443", "ftp://me:s3cret@host", "http://me:s3cret@",
            "http://me:s3cret#@host:1", "http://me:s3cret@host:99999", "http://me:s3cret@host:0",
            "http://me:s3cret@host:80/path", "s3cret://x", "http://", "http://me:s3cret@host:80?s3cret",
        ] {
            let e = Proxy::choose(Some(raw.into()), None, None).unwrap_err();
            assert!(e.starts_with("MARKET_PROXY is ") && !e.contains("s3cret"), "{raw}: {e}");
        }
        let p = Proxy::parse("http://me:s3cret@host:3128").unwrap();
        assert_eq!(format!("{p} {p:?} {:?}", Some(&p)), "the proxy host:3128 host:3128 Some(host:3128)");
    }

    #[test]
    fn its_own_setting_comes_before_the_machines() {
        let s = |v: &str| Some(v.to_string());
        let port = |own, shared| Proxy::choose(own, shared, None).unwrap().map(|p| p.port);
        assert_eq!(port(s("http://a:1"), s("http://b:2")), Some(1));
        assert_eq!(port(None, s("http://b:2")), Some(2));
        assert_eq!(port(None, None), None);
        assert_eq!(port(None, s("socks5://b:2")), None, "not set for us: no reason to stop");
        let p = Proxy::choose(None, s("http://b:2"), s("localhost, .binance.vision,yahoo.com")).unwrap().unwrap();
        for (host, covered) in [
            ("data-api.binance.vision", false), ("query1.finance.yahoo.com", false), ("yahoo.com", false),
            ("notyahoo.com", true), ("api.bybit.com", true),
        ] {
            assert_eq!(p.covers(host), covered, "{host}");
        }
    }

    #[tokio::test]
    async fn sockets_ask_it_to_connect() {
        let (port, asked) = listener("HTTP/1.1 200 OK\r\nVia: x\r\n\r\n", None).await;
        let p = Proxy::parse(&format!("http://me:p%40ss@127.0.0.1:{port}")).unwrap();
        p.tunnel("stream.exchange.invalid", 443).await.unwrap();
        assert_eq!(
            asked.lock().unwrap()[0],
            "CONNECT stream.exchange.invalid:443 HTTP/1.1\r\nHost: stream.exchange.invalid:443\r\n\
             Proxy-Authorization: Basic bWU6cEBzcw==\r\n\r\n"
        );
        for (reply, login, want) in [
            ("HTTP/1.1 407 Proxy Authentication Required\r\n\r\nbody", "", "asks for a login"),
            ("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", "me:s3cret@", "doesn't accept its login"),
            ("HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\n\r\nno", "", "didn't connect to x.invalid:443 (HTTP 403)"),
            ("SSH-2.0-OpenSSH\r\n\r\n", "", "isn't a proxy's"),
        ] {
            let (port, _) = listener(reply, None).await;
            let e = Proxy::parse(&format!("http://{login}127.0.0.1:{port}")).unwrap().tunnel("x.invalid", 443).await.unwrap_err();
            assert!(e.starts_with(&format!("the proxy 127.0.0.1:{port} ")) && e.ends_with(want), "{e}");
        }
    }

    #[tokio::test]
    async fn an_endless_answer_is_cut_off() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let p = Proxy::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            while c.write_all(&[b'x'; 1024]).await.is_ok() {}
        });
        assert!(p.tunnel("x.invalid", 443).await.unwrap_err().ends_with("isn't a proxy's"));
    }

    #[tokio::test]
    async fn one_that_is_down_is_said_to_be() {
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let e = Proxy::parse(&format!("http://127.0.0.1:{port}")).unwrap().tunnel("x.invalid", 443).await.unwrap_err();
        assert_eq!(e, format!("the proxy 127.0.0.1:{port} can't be reached (connection refused)"));
    }
}
