//! The real HTTP client (`ureq`, rustls; the same stack as `crates/providers`). Thin on purpose:
//! it sends a plain GET with an optional `Range`, no cookies, no identifiers, follows no redirects
//! (a redirect could leave the netguard allowlist) and enforces the byte cap while reading.

use crate::fetch::{Fetch, FetchError, FetchInfo, Sink};
use crate::policy::CheckedUrl;
use std::io::Read;
use std::time::Duration;

pub struct UreqFetch {
    agent: ureq::Agent,
}

impl Default for UreqFetch {
    fn default() -> Self {
        Self::new()
    }
}

/// Total time budget of one request, body included. A resumable download that hits it continues next run.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(30 * 60);

impl UreqFetch {
    pub fn new() -> UreqFetch {
        Self::with_deadline(DEFAULT_DEADLINE)
    }

    /// `deadline` bounds the whole request: connect, headers and the full body (a slow-drip server cannot
    /// hold the thread open for ever).
    pub fn with_deadline(deadline: Duration) -> UreqFetch {
        let agent = ureq::AgentBuilder::new()
            .timeout(deadline)
            .redirects(0)
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(30))
            .timeout_write(Duration::from_secs(30))
            .user_agent("updater/1")
            .build();
        UreqFetch { agent }
    }
}

/// `bytes 100-199/200` -> `(100, 199)`.
fn parse_content_range(v: &str) -> Option<(u64, u64)> {
    let rest = v.trim().strip_prefix("bytes ")?;
    let (range, _total) = rest.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

impl Fetch for UreqFetch {
    fn get(&self, url: &CheckedUrl, start: u64, max_bytes: u64, sink: &mut dyn Sink) -> Result<FetchInfo, FetchError> {
        let mut req = self.agent.get(&url.url).set("Accept-Encoding", "identity");
        if start > 0 {
            req = req.set("Range", &format!("bytes={start}-"));
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(code, _)) => return Err(FetchError::Status(code)),
            Err(ureq::Error::Transport(t)) => return Err(FetchError::Transport(t.to_string())),
        };
        let status = resp.status();
        if (300..400).contains(&status) {
            return Err(FetchError::Redirect);
        }
        let resumed = match status {
            200 => {
                if start > 0 {
                    sink.restart().map_err(|e| FetchError::Sink(e.to_string()))?;
                }
                false
            }
            206 if start > 0 => {
                let ok = resp.header("Content-Range").and_then(parse_content_range).is_some_and(|(a, _)| a == start);
                if !ok {
                    return Err(FetchError::BadRange);
                }
                true
            }
            206 => return Err(FetchError::BadRange),
            other => return Err(FetchError::Status(other)),
        };
        let max_bytes = if resumed { max_bytes.saturating_sub(start) } else { max_bytes };
        let declared = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|n| n > max_bytes) {
            return Err(FetchError::TooLarge(max_bytes));
        }
        let mut reader = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            let n = reader.read(&mut buf).map_err(|e| FetchError::Transport(e.to_string()))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > max_bytes {
                return Err(FetchError::TooLarge(max_bytes));
            }
            sink.write_all(&buf[..n]).map_err(|e| FetchError::Sink(e.to_string()))?;
        }
        if declared.is_some_and(|n| n != total) {
            return Err(FetchError::Truncated);
        }
        Ok(FetchInfo { resumed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netguard::{Scheme, ValidUrl};
    use std::io::Write as _;
    use std::net::TcpListener;

    /// A one-request local HTTP server. Loopback only: no real network. It answers with `reply(request_text)`.
    fn serve(reply: impl Fn(&str) -> Vec<u8> + Send + 'static) -> (CheckedUrl, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut b).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&b[..n]);
            }
            let text = String::from_utf8_lossy(&req).to_string();
            s.write_all(&reply(&text)).unwrap();
            text
        });
        // Built by hand because netguard (rightly) refuses loopback; the constructor is crate-private.
        let v = CheckedUrl::new(ValidUrl {
            url: format!("http://127.0.0.1:{port}/f"),
            scheme: Scheme::Http,
            host: "127.0.0.1".into(),
            port,
            path_and_query: "/f".into(),
            entry_id: "test".into(),
        });
        (v, h)
    }

    fn resp(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut v = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn plain_get_has_no_identifying_headers() {
        let (u, h) = serve(|_| resp("200 OK", "", b"hello"));
        let mut out = Vec::new();
        let info = UreqFetch::new().get(&u, 0, 100, &mut out).unwrap();
        assert_eq!(out, b"hello");
        assert!(!info.resumed);
        let req = h.join().unwrap().to_ascii_lowercase();
        assert!(req.starts_with("get /f http/1.1"));
        assert!(!req.contains("range:"));
        assert!(!req.contains("cookie"));
        assert!(!req.contains("authorization"));
    }

    #[test]
    fn range_request_and_206() {
        let (u, h) = serve(|_| resp("206 Partial Content", "Content-Range: bytes 3-4/5\r\n", b"lo"));
        let mut out = b"hel".to_vec();
        let info = UreqFetch::new().get(&u, 3, 100, &mut out).unwrap();
        assert!(info.resumed);
        assert_eq!(out, b"hello");
        assert!(h.join().unwrap().to_ascii_lowercase().contains("range: bytes=3-"));
    }

    #[test]
    fn server_ignoring_range_restarts_the_sink() {
        let (u, _h) = serve(|_| resp("200 OK", "", b"hello"));
        let mut out = b"junk".to_vec();
        let info = UreqFetch::new().get(&u, 4, 100, &mut out).unwrap();
        assert!(!info.resumed);
        assert_eq!(out, b"hello");
    }

    #[test]
    fn wrong_content_range_rejected() {
        let (u, _h) = serve(|_| resp("206 Partial Content", "Content-Range: bytes 0-1/5\r\n", b"he"));
        let mut out = Vec::new();
        assert_eq!(UreqFetch::new().get(&u, 3, 100, &mut out), Err(FetchError::BadRange));
    }

    #[test]
    fn redirect_is_not_followed() {
        let (u, _h) = serve(|_| resp("302 Found", "Location: https://evil.example/x\r\n", b""));
        let mut out = Vec::new();
        assert_eq!(UreqFetch::new().get(&u, 0, 100, &mut out), Err(FetchError::Redirect));
    }

    #[test]
    fn size_cap_enforced_by_header_and_by_stream() {
        let (u, _h) = serve(|_| resp("200 OK", "", &[b'x'; 50]));
        let mut out = Vec::new();
        assert_eq!(UreqFetch::new().get(&u, 0, 10, &mut out), Err(FetchError::TooLarge(10)));
        assert!(out.is_empty());
        // No Content-Length (close-delimited): the stream counter must catch it.
        let (u, _h) = serve(|_| b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nxxxxxxxxxxxxxxxxxxxxxxxxx".to_vec());
        let mut out = Vec::new();
        assert_eq!(UreqFetch::new().get(&u, 0, 10, &mut out), Err(FetchError::TooLarge(10)));
    }

    #[test]
    fn http_errors_are_typed() {
        let (u, _h) = serve(|_| resp("404 Not Found", "", b""));
        let mut out = Vec::new();
        assert_eq!(UreqFetch::new().get(&u, 0, 10, &mut out), Err(FetchError::Status(404)));
    }

    #[test]
    fn overall_deadline_cuts_a_slow_drip_server() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 1024];
            let _ = s.read(&mut b);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n");
            for _ in 0..30 {
                if s.write_all(b"x").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let u = CheckedUrl::new(ValidUrl {
            url: format!("http://127.0.0.1:{port}/f"),
            scheme: Scheme::Http,
            host: "127.0.0.1".into(),
            port,
            path_and_query: "/f".into(),
            entry_id: "test".into(),
        });
        let t = std::time::Instant::now();
        let mut out = Vec::new();
        let r = UreqFetch::with_deadline(Duration::from_millis(600)).get(&u, 0, 10_000, &mut out);
        assert!(matches!(r, Err(FetchError::Transport(_))), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(2), "took {:?}", t.elapsed());
        drop(h);
    }

    #[test]
    fn content_range_parser() {
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((100, 199)));
        assert_eq!(parse_content_range("bytes */200"), None);
        assert_eq!(parse_content_range("items 1-2/3"), None);
        assert_eq!(parse_content_range(""), None);
    }
}
