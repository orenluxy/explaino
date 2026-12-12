//! Provider trait, adapters and privacy profiles.
//!
//! The shared contract (this block) is owned by T3 and consumed by T4/T5/S3 and the engine.
//! Adapters own their own modules. Design: blocking, async-free. An adapter builds an
//! HTTP body, hands it to an [`HttpTransport`], and turns the streamed reply into
//! contract [`Event`]s. Tests inject a mock transport that records the exact request.

use std::fmt;
use std::io::Read;

use contracts::{Attachment, Event, ProviderError, ProviderId, Turn};

pub mod openai_compat;
pub mod anthropic;
pub mod gemini;
pub mod openrouter_auth;
pub mod privacy;

// ------------------------------------------------------------------ request

/// Per-request switches that are not part of the conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestFlags {
    /// OpenRouter only: add `zdr:true` (zero-retention endpoints only; fewer models).
    pub strict_zdr: bool,
}

/// Provider-neutral request. Attachments belong to the LAST user turn.
#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub turns: Vec<Turn>,
    pub attachments: Vec<Attachment>,
    pub max_tokens: u32,
    pub flags: RequestFlags,
}

/// Stream of contract events. Dropping it cancels the request (the connection closes).
/// The stream ends with exactly one `Done` or one `Error`.
pub type EventStream = Box<dyn Iterator<Item = Event> + Send>;

pub trait Provider: Send + Sync {
    fn id(&self) -> ProviderId;
    /// Start a streaming request. `Err` = failed before any event (bad config, HTTP error status).
    fn stream(&self, req: &ChatRequest) -> Result<EventStream, ProviderError>;
}

// --------------------------------------------------------------------- secret

/// An API key or token. Never printed: `Debug` is redacted, there is no `Display`.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }
    /// Only for building an auth header. Never log the result.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

// ------------------------------------------------------------------ transport

/// One POST request. Header values may carry secrets, so `Debug` prints names only.
#[derive(Clone)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("HttpRequest")
            .field("url", &self.url)
            .field("header_names", &names)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// Reply: status, selected headers (lower-case names) and a streaming body.
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read + Send>,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse").field("status", &self.status).finish()
    }
}

/// Blocking HTTP. Non-2xx statuses are returned as `Ok` with the status; only
/// transport failures (DNS, TLS, connect) are `Err`. Error strings must not carry
/// header values or bodies.
pub trait HttpTransport: Send + Sync {
    fn post(&self, req: HttpRequest) -> Result<HttpResponse, ProviderError>;
}

/// Real transport on ureq + rustls. Not used in tests.
pub struct UreqTransport {
    agent: ureq::Agent,
    overall: std::time::Duration,
}

/// Fails a read with `TimedOut` once the overall deadline has passed. A blocked read can
/// overshoot by at most the per-read timeout.
struct Deadline<R> {
    inner: R,
    at: std::time::Instant,
}

impl<R: Read> Read for Deadline<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if std::time::Instant::now() >= self.at {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "overall deadline"));
        }
        self.inner.read(out)
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

/// Time limits of the real transport.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: std::time::Duration,
    pub write: std::time::Duration,
    /// Idle time allowed between two reads.
    pub read: std::time::Duration,
    /// Whole request including the streamed body.
    pub overall: std::time::Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        use std::time::Duration;
        Timeouts {
            connect: Duration::from_secs(15),
            write: Duration::from_secs(30),
            read: Duration::from_secs(60),
            overall: Duration::from_secs(300),
        }
    }
}

impl UreqTransport {
    /// Production transport: https only, no redirects, default limits.
    pub fn new() -> Self {
        Self::build(Timeouts::default(), true)
    }

    pub fn with_timeouts(t: Timeouts) -> Self {
        Self::build(t, true)
    }

    /// Unit tests talk to a local plain-http server.
    #[cfg(test)]
    pub(crate) fn for_tests(t: Timeouts) -> Self {
        Self::build(t, false)
    }

    fn build(t: Timeouts, https_only: bool) -> Self {
        let agent = ureq::AgentBuilder::new()
            .https_only(https_only)
            // The key and the screenshot go to the endpoint we chose, never to a redirect target.
            .redirects(0)
            .timeout_connect(t.connect)
            .timeout_write(t.write)
            // ureq's own overall timeout would override the per-read one, so the overall
            // deadline is enforced by `Deadline` around the body instead.
            .timeout_read(t.read)
            .build();
        Self { agent, overall: t.overall }
    }
}

impl HttpTransport for UreqTransport {
    fn post(&self, req: HttpRequest) -> Result<HttpResponse, ProviderError> {
        let at = std::time::Instant::now() + self.overall;
        let mut r = self.agent.post(&req.url);
        for (k, v) in &req.headers {
            r = r.set(k, v);
        }
        let resp = match r.send_bytes(&req.body) {
            Ok(resp) => resp,
            Err(ureq::Error::Status(_, resp)) => resp,
            // ureq transport errors may echo the URL, never headers; keep only the kind.
            Err(ureq::Error::Transport(t)) => {
                return Err(ProviderError::Network(format!("{:?}", t.kind())));
            }
        };
        let status = resp.status();
        let headers = ["retry-after", "content-type"]
            .iter()
            .filter_map(|n| resp.header(n).map(|v| (n.to_string(), v.to_string())))
            .collect();
        Ok(HttpResponse { status, headers, body: Box::new(Deadline { inner: resp.into_reader(), at }) })
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Duration;

    /// Read one HTTP request (headers + content-length body) and return all bytes.
    pub fn read_request(s: &mut TcpStream) -> Vec<u8> {
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            if let Some(h) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..h]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if buf.len() >= h + 4 + len {
                    return buf;
                }
            }
            match s.read(&mut tmp) {
                Ok(0) | Err(_) => return buf,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
    }

    pub fn bind() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        (l, p)
    }

    /// Run `f` on a thread; None if it did not finish within `secs`.
    pub fn within<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(secs)).ok()
    }

    pub fn write_all(s: &mut TcpStream, b: &[u8]) {
        let _ = s.write_all(b);
        let _ = s.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;
    use std::net::TcpStream;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const TOKEN: &str = "Bearer SECRET-TOKEN-XYZ";

    fn long() -> Timeouts {
        let d = Duration::from_secs(30);
        Timeouts { connect: d, write: d, read: d, overall: d }
    }

    fn req(port: u16) -> HttpRequest {
        HttpRequest {
            url: format!("http://127.0.0.1:{port}/v1"),
            headers: vec![("Authorization".into(), TOKEN.into())],
            body: b"SCREENSHOT-BYTES".to_vec(),
        }
    }

    #[test]
    fn redirect_is_not_followed_and_nothing_reaches_second_host() {
        let (b, bport) = bind();
        let (tx_b, rx_b) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = b.accept() {
                let got = read_request(&mut s);
                let _ = tx_b.send(got);
                write_all(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let (a, aport) = bind();
        let (tx_a, rx_a) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = a.accept() {
                let got = read_request(&mut s);
                let _ = tx_a.send(got);
                let r = format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{bport}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                write_all(&mut s, r.as_bytes());
            }
        });
        let t = UreqTransport::for_tests(long());
        let out = within(5, move || t.post(req(aport)).map(|r| r.status));
        // the first host did get the request (with the key: it is the endpoint we chose)
        let first = rx_a.recv_timeout(Duration::from_secs(2)).expect("first host saw the request");
        assert!(String::from_utf8_lossy(&first).contains("SECRET-TOKEN-XYZ"));
        assert_eq!(out, Some(Ok(307)), "307 is returned, not followed");
        let leaked = rx_b.recv_timeout(Duration::from_millis(700));
        assert!(leaked.is_err(), "second host received a request: {:?}", leaked.map(|v| String::from_utf8_lossy(&v).into_owned()));
    }

    #[test]
    fn plain_http_is_refused_before_connecting() {
        let (l, port) = bind();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let got = read_request(&mut s);
                let _ = tx.send(got);
                write_all(&mut s, b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let t = UreqTransport::new(); // production constructor
        let out = within(5, move || t.post(req(port)).map(|r| r.status));
        assert!(matches!(out, Some(Err(ProviderError::Network(_)))), "got {out:?}");
        let seen = rx.recv_timeout(Duration::from_millis(500));
        assert!(seen.is_err(), "bytes (incl. key) reached a plain-http server");
    }

    #[test]
    fn read_timeout_fires_on_silent_server() {
        let (l, port) = bind();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let _ = read_request(&mut s);
                std::thread::sleep(Duration::from_secs(8));
            }
        });
        let d = Duration::from_secs(30);
        let t = UreqTransport::for_tests(Timeouts { connect: d, write: d, read: Duration::from_millis(300), overall: d });
        let start = Instant::now();
        let out = within(4, move || t.post(req(port)).map(|r| r.status));
        assert!(matches!(out, Some(Err(ProviderError::Network(_)))), "got {out:?}");
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn overall_deadline_cuts_a_slow_drip_body() {
        let (l, port) = bind();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let _ = read_request(&mut s);
                write_all(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                for _ in 0..100 {
                    write_all(&mut s, b": drip\n");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        let d = Duration::from_secs(30);
        let t = UreqTransport::for_tests(Timeouts { connect: d, write: d, read: d, overall: Duration::from_millis(700) });
        let start = Instant::now();
        let out = within(4, move || {
            let mut r = t.post(req(port)).unwrap();
            let mut sink = Vec::new();
            r.body.read_to_end(&mut sink).is_err()
        });
        assert_eq!(out, Some(true), "body read must fail at the deadline");
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn dropping_the_body_closes_the_connection() {
        let (l, port) = bind();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let _ = read_request(&mut s);
                write_all(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: first\n\n");
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut b = [0u8; 16];
                let closed = matches!(std::io::Read::read(&mut s, &mut b), Ok(0) | Err(_));
                let _ = tx.send(closed);
            }
        });
        let t = UreqTransport::for_tests(long());
        let mut r = t.post(req(port)).unwrap();
        let mut first = [0u8; 4];
        std::io::Read::read(&mut r.body, &mut first).unwrap();
        drop(r);
        let _unused: Option<TcpStream> = None;
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)), Ok(true));
    }
}
