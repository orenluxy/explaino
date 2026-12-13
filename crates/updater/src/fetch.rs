//! The network behind a trait. Real implementation: `http::UreqFetch`. Tests: `FakeFetch`.
//! `get` takes a `ValidUrl`, the value only `netguard` produces.

use crate::policy::CheckedUrl;
use std::io::Write;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("server answered HTTP {0}")]
    Status(u16),
    #[error("the server redirected to an address that is not allowed (or too many redirects)")]
    Redirect,
    #[error("response is larger than the allowed {0} bytes")]
    TooLarge(u64),
    #[error("connection ended before the response was complete")]
    Truncated,
    #[error("server sent a range that does not match the request")]
    BadRange,
    #[error("transport error: {0}")]
    Transport(String),
    #[error("could not write the downloaded bytes: {0}")]
    Sink(String),
}

/// Where downloaded bytes go. `restart` is called (before any byte) when the server ignored a
/// range request and sends the whole body: the sink must drop what it already holds.
pub trait Sink: Write {
    fn restart(&mut self) -> std::io::Result<()>;
}

impl Sink for Vec<u8> {
    fn restart(&mut self) -> std::io::Result<()> {
        self.clear();
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchInfo {
    /// The server honoured the range (HTTP 206). False for a plain 200.
    pub resumed: bool,
}

pub trait Fetch {
    /// GET `url`, starting at byte `start` (0 = whole body), writing to `sink`.
    /// `max_bytes` caps the WHOLE resource: a resumed (206) body may carry `max_bytes - start`, a full (200)
    /// body `max_bytes`. More is `TooLarge`.
    fn get(&self, url: &CheckedUrl, start: u64, max_bytes: u64, sink: &mut dyn Sink) -> Result<FetchInfo, FetchError>;
}

/// Fetch a small document (manifest, signature) into memory.
pub fn get_small(fetch: &dyn Fetch, url: &CheckedUrl, max_bytes: u64) -> Result<Vec<u8>, FetchError> {
    let mut buf: Vec<u8> = Vec::new();
    fetch.get(url, 0, max_bytes, &mut buf)?;
    Ok(buf)
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// Serves fixed bodies by URL text. Records every request `(url, start)`.
    #[derive(Default)]
    pub struct FakeFetch {
        pub routes: RefCell<HashMap<String, Vec<u8>>>,
        pub honor_range: bool,
        /// Serve only this many bytes of the next call, then fail with `Truncated` (a dropped connection).
        pub cut_next_after: RefCell<Option<usize>>,
        pub log: RefCell<Vec<(String, u64)>>,
        /// URLs that answer with this HTTP status instead.
        pub status: RefCell<HashMap<String, u16>>,
    }

    impl FakeFetch {
        pub fn new() -> FakeFetch {
            FakeFetch { honor_range: true, ..Default::default() }
        }
        pub fn put(&self, url: &str, body: &[u8]) {
            self.routes.borrow_mut().insert(url.to_string(), body.to_vec());
        }
        pub fn requests(&self) -> Vec<(String, u64)> {
            self.log.borrow().clone()
        }
    }

    impl Fetch for FakeFetch {
        fn get(&self, url: &CheckedUrl, start: u64, max_bytes: u64, sink: &mut dyn Sink) -> Result<FetchInfo, FetchError> {
            self.log.borrow_mut().push((url.url.clone(), start));
            if let Some(s) = self.status.borrow().get(&url.url) {
                return Err(FetchError::Status(*s));
            }
            let routes = self.routes.borrow();
            let body = routes.get(&url.url).ok_or(FetchError::Status(404))?;
            let (slice, resumed) = if start > 0 && self.honor_range {
                if start as usize > body.len() {
                    return Err(FetchError::Status(416));
                }
                (&body[start as usize..], true)
            } else {
                if start > 0 {
                    sink.restart().map_err(|e| FetchError::Sink(e.to_string()))?;
                }
                (&body[..], false)
            };
            let limit = if resumed { max_bytes.saturating_sub(start) } else { max_bytes };
            if slice.len() as u64 > limit {
                return Err(FetchError::TooLarge(max_bytes));
            }
            if let Some(n) = self.cut_next_after.borrow_mut().take() {
                let n = n.min(slice.len());
                sink.write_all(&slice[..n]).map_err(|e| FetchError::Sink(e.to_string()))?;
                return Err(FetchError::Truncated);
            }
            sink.write_all(slice).map_err(|e| FetchError::Sink(e.to_string()))?;
            Ok(FetchInfo { resumed })
        }
    }
}
