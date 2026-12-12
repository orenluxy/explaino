// Owner: T5
//! OpenRouter sign-in: OAuth PKCE (S256) with a one-shot loopback listener.
//! PLAN.md section 4 item 7 and section 5 row 6.
//!
//! Flow: [`start`] binds `127.0.0.1:0`, makes a verifier and a `state`, and builds the
//! authorize URL. The caller opens that URL in the browser, then calls
//! [`AuthSession::wait_for_callback`], then [`AuthCallback::exchange`].
//!
//! # Rules of the listener (written down, tested)
//! 1. Bound to `127.0.0.1` only, ephemeral port. Never `0.0.0.0`, never `::`.
//! 2. Every connection is served on its own short-lived thread. A browser sends its request
//!    line at once, so a connection that sent no byte within 500 ms is closed; a started
//!    request has 3 s in total and an 8 KiB cap. At most 16 connections are served at once;
//!    at the cap the OLDEST connection that has sent no byte is dropped to make room for
//!    the newcomer (the real browser connection is always a newcomer). A connection that sent
//!    a few bytes but no complete head is evicted once older than 400 ms (a browser sends
//!    the whole head in its first packet). A complete head is never evicted; if all 16 are
//!    complete the newcomer is refused. Known limit: a flood of 200+ one-byte connections
//!    per second keeps every slot younger than 400 ms and delays the real callback. The
//!    overall deadline (default 3 min) is checked by the accept loop.
//!    Eviction and the handler race on one atomic per slot (READING -> COMPLETE or
//!    READING -> EVICTED, compare-and-swap); the loser backs off. A silent connection is
//!    spared for 75 ms so a request already in the socket buffer is read first. Accepted
//!    connections wait in a bounded in-memory queue (256); one that already holds a complete
//!    head is served first and is the last to be dropped on overflow.
//! 3. A connection that is not a valid callback (wrong/missing state, missing or duplicate
//!    `code`, oversize, smuggling shape, silence) gets `400` and is closed. It does NOT
//!    consume the flow: the listener keeps waiting until the deadline.
//! 4. The FIRST valid callback wins (atomic claim). The listener is closed (dropped)
//!    BEFORE the page is written, so a second valid-looking callback finds a closed port.
//! 5. An unauthenticated request never takes the claim and never closes the listener. A
//!    well-formed `GET /callback` with neither `code` nor `state` (any web page can send
//!    one) gets a static "not completed" page with 200 and the listener keeps waiting. A
//!    denial or cancel reaches the caller only through [`AuthSession::cancel_handle`],
//!    which the UI calls from its "cancel / try again" button; the user can also wait for
//!    the timeout.
//! 6. The page is static. No byte of the request is ever reflected.
//!
//! # State transport
//! `state` is sent as the standard `state` query parameter. OpenRouter returns it on the
//! callback (docs). It is compared in constant time against the exact value, no decoding.
//!
//! # OpenRouter facts confirmed in the docs (https://openrouter.ai/docs, PKCE guide)
//! - authorize `https://openrouter.ai/auth` with `callback_url`, `code_challenge`,
//!   `code_challenge_method=S256`, optional `state` (returned as a `state` query param);
//! - localhost callbacks are supported on any port (example `http://localhost:51423/callback`);
//! - exchange `POST https://openrouter.ai/api/v1/auth/keys`, JSON
//!   `{code, code_verifier, code_challenge_method}` -> `{"key": "..."}`; codes are single
//!   use and live 10 minutes.
//!
//! # UNVERIFIED (confirm in the owner test / St2)
//! - OpenRouter accepting `http://127.0.0.1:<port>`: the docs only show `localhost`.
//!   If the owner test fails, set `HOST_IN_URL` to `"localhost"` and also bind `[::1]`
//!   best-effort (browsers may resolve localhost to IPv6 first); if that bind fails,
//!   continue IPv4-only.
//! - The exact alphabet of authorization codes (we accept `[A-Za-z0-9._~-]`, max 512).
//! - What OpenRouter sends when the user clicks Deny. Whatever it is, the app treats it as
//!   "not completed" and keeps waiting; the UI offers cancel / try again.

use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use contracts::ProviderError;
use sha2::{Digest, Sha256};

use crate::{HttpRequest, HttpTransport, Secret};

pub const AUTHORIZE_ENDPOINT: &str = "https://openrouter.ai/auth";
pub const EXCHANGE_ENDPOINT: &str = "https://openrouter.ai/api/v1/auth/keys";
/// Overall wait for the browser round trip (PLAN: 3 minutes).
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(180);
/// Hard cap on one request head.
pub const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// Total read budget per connection.
const CONN_BUDGET: Duration = Duration::from_secs(3);
const MAX_CODE_LEN: usize = 512;
const MAX_REPLY_BYTES: u64 = 64 * 1024;
/// Host name used in the callback URL (the socket is always 127.0.0.1).
/// UNVERIFIED that OpenRouter accepts it; see module docs for the `localhost` fallback.
const HOST_IN_URL: &str = "127.0.0.1";
const CALLBACK_PATH: &str = "/callback";
const MAX_CONNS: usize = 16;
/// Accepted but not yet admitted connections kept in memory.
const MAX_PENDING: usize = 256;
/// While draining a flood, re-judge the incomplete queued connections this often.
const RECLASSIFY_EVERY: u32 = 32;
/// A browser sends the request line immediately; silence longer than this is dropped.
const FIRST_BYTE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// No valid callback before the deadline.
    Timeout,
    /// Socket / OS failure. Fixed text, no OS message.
    Io(&'static str),
    /// A URL that must be https is not.
    NotHttps,
    /// The UI cancelled the sign-in through [`CancelHandle::cancel`].
    Cancelled,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthError::Timeout => f.write_str("sign-in timed out"),
            AuthError::Io(m) => write!(f, "sign-in listener failed: {m}"),
            AuthError::NotHttps => f.write_str("refusing a non-https URL"),
            AuthError::Cancelled => f.write_str("sign-in was cancelled"),
        }
    }
}
impl std::error::Error for AuthError {}

/// Tiny local https-only check (the real `netguard` crate is built in parallel).
/// Accepts only `https://<host>[:port][/...]` with a non-empty host and no userinfo.
pub fn https_only(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty()
        && !authority.contains('@')
        && !authority.starts_with(':')
        && authority.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':')
}

/// RFC 7636 S256: BASE64URL-NO-PAD(SHA256(ASCII(verifier))).
pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn random_b64(n: usize) -> Result<String, AuthError> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).map_err(|_| AuthError::Io("no random source"))?;
    Ok(URL_SAFE_NO_PAD.encode(&buf))
}

/// Constant-time equality (length is public: both sides are fixed-size tokens).
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Percent-encode everything but RFC 3986 unreserved characters.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One sign-in attempt. Holds the listener, so dropping it closes the port.
pub struct AuthSession {
    pub authorize_url: String,
    pub port: u16,
    callback_url: String,
    state: String,
    verifier: Secret,
    listener: TcpListener,
    cancelled: Arc<AtomicBool>,
}

impl fmt::Debug for AuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthSession").field("port", &self.port).finish_non_exhaustive()
    }
}

/// Result of the one valid callback. Both fields are secrets.
pub struct AuthCallback {
    pub code: Secret,
    pub verifier: Secret,
}

impl fmt::Debug for AuthCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthCallback").finish_non_exhaustive()
    }
}

impl AuthCallback {
    pub fn exchange(&self, transport: &dyn HttpTransport) -> Result<Secret, ProviderError> {
        exchange(&self.code, &self.verifier, transport)
    }
}

/// Lets the UI end a pending [`AuthSession::wait_for_callback`] from another thread.
#[derive(Clone, Debug)]
pub struct CancelHandle(Arc<AtomicBool>);

impl CancelHandle {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Bind the loopback listener and build the authorize URL.
pub fn start() -> Result<AuthSession, AuthError> {
    let verifier = random_b64(64)?; // 64 bytes -> 86 chars, inside RFC 7636's 43..128
    let state = random_b64(32)?;
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|_| AuthError::Io("bind failed"))?;
    listener.set_nonblocking(true).map_err(|_| AuthError::Io("nonblocking failed"))?;
    let port = listener.local_addr().map_err(|_| AuthError::Io("no local address"))?.port();
    let callback_url = format!("http://{HOST_IN_URL}:{port}{CALLBACK_PATH}");
    let authorize_url = format!(
        "{AUTHORIZE_ENDPOINT}?callback_url={}&code_challenge={}&code_challenge_method=S256&state={state}",
        pct(&callback_url),
        s256_challenge(&verifier)
    );
    if !https_only(&authorize_url) {
        return Err(AuthError::NotHttps);
    }
    Ok(AuthSession { authorize_url, port, callback_url, state, verifier: Secret::new(verifier), listener, cancelled: Arc::new(AtomicBool::new(false)) })
}

impl AuthSession {
    /// The callback URL given to the provider (no secrets in it).
    pub fn callback_url(&self) -> &str {
        &self.callback_url
    }

    /// A handle the UI keeps to cancel the wait ("cancel / try again").
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle(self.cancelled.clone())
    }

    /// The address the listener is bound to (always 127.0.0.1:<port>).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.listener.local_addr().ok()
    }

    /// Wait for the first valid callback, up to `timeout`. Consumes the session: the
    /// listener is closed on return, whatever the result.
    pub fn wait_for_callback(self, timeout: Duration) -> Result<AuthCallback, AuthError> {
        let deadline = Instant::now() + timeout;
        let (tx, rx) = mpsc::channel::<Outcome>();
        let conns: Arc<Mutex<Vec<Slot>>> = Arc::new(Mutex::new(Vec::new()));
        let mut next_id = 0u64;
        let mut pending: PendingQueue<TcpStream> = PendingQueue::new(MAX_PENDING);
        let claimed = Arc::new(AtomicBool::new(false));
        let state: Arc<str> = Arc::from(self.state.as_str());
        loop {
            match rx.try_recv() {
                Ok(Outcome::Code(code, mut stream)) => {
                    let verifier = self.verifier;
                    // Close the listener BEFORE answering: no second valid callback.
                    drop(self.listener);
                    let _ = stream.write_all(&response(200, OK_PAGE));
                    let _ = stream.flush();
                    return Ok(AuthCallback { code: Secret::new(code), verifier });
                }
                Err(_) => {}
            }
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(AuthError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(AuthError::Timeout);
            }
            // Take every waiting connection off the kernel queue so a flood cannot hide the
            // real one behind it. A complete head is judged at once: a request that is not a
            // valid-looking callback gets its answer and is closed, with no slot, no thread
            // and no queue entry. Only a possible callback or an unfinished head is queued.
            let mut accepted = 0u32;
            while let Ok((s, _)) = self.listener.accept() {
                let _ = s.set_nonblocking(true);
                match classify(&s, self.port, &state) {
                    Verdict::Keep(class) => pending.push(class, s),
                    Verdict::Drop => {}
                }
                // A head that arrived just after its connection must be seen before an
                // overflow can drop that connection as "incomplete": re-judge regularly.
                accepted += 1;
                if accepted % RECLASSIFY_EVERY == 0 {
                    pending.reclassify(|s| classify(s, self.port, &state));
                }
            }
            pending.reclassify(|s| classify(s, self.port, &state));
            let Some((idx, class, stream)) = pending.take() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let got_byte = Arc::new(AtomicBool::new(false));
            let state_cell = Arc::new(AtomicU8::new(initial_state(class)));
            let Ok(clone) = stream.try_clone() else { continue };
            {
                let mut slots = lock(&conns);
                match admit(&mut slots, Instant::now()) {
                    Admit::Refuse => continue, // all slots hold complete requests
                    Admit::Hold => {
                        // Incomplete but too young to evict: keep the newcomer, retry soon.
                        drop(slots);
                        pending.put_back(idx, class, stream);
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Admit::Free | Admit::Evicted => {}
                }
                next_id += 1;
                slots.push(Slot {
                    id: next_id,
                    state: state_cell.clone(),
                    got_byte: got_byte.clone(),
                    since: Instant::now(),
                    stream: clone,
                });
            }
            let (tx, conns2, claimed, state, port, id) =
                (tx.clone(), conns.clone(), claimed.clone(), state.clone(), self.port, next_id);
            let spawned = std::thread::Builder::new().spawn(move || {
                let _guard = ConnGuard(conns2, id);
                serve(stream, port, &state, deadline, &claimed, &tx, &got_byte, &state_cell);
            });
            if spawned.is_err() {
                lock(&conns).retain(|c| c.id != next_id);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    /// No complete request head yet.
    Incomplete,
    /// A complete head that looks like a valid callback.
    Full,
}

enum Verdict {
    Keep(Class),
    Drop,
}

/// Slot state at admission: a request that already sits complete in the socket is COMPLETE
/// from the start, so a starved handler thread can never be evicted before it reads it.
fn initial_state(class: Class) -> u8 {
    match class {
        Class::Full => COMPLETE,
        Class::Incomplete => READING,
    }
}

/// Accepted connections waiting for a slot. Bounded. A `Full` connection is served first;
/// on overflow the oldest `Incomplete` one is dropped (a full one only if none is incomplete).
struct PendingQueue<T> {
    items: VecDeque<(Class, T)>,
    cap: usize,
}

impl<T> PendingQueue<T> {
    fn new(cap: usize) -> Self {
        PendingQueue { items: VecDeque::new(), cap }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.items.len()
    }

    fn push(&mut self, class: Class, item: T) {
        self.items.push_back((class, item));
        if self.items.len() > self.cap {
            let victim = self.items.iter().position(|(c, _)| *c == Class::Incomplete).unwrap_or(0);
            self.items.remove(victim);
        }
    }

    /// Next to serve: the first `Full`, else the oldest.
    fn take(&mut self) -> Option<(usize, Class, T)> {
        let idx = self.items.iter().position(|(c, _)| *c == Class::Full).unwrap_or(0);
        self.items.remove(idx).map(|(c, t)| (idx, c, t))
    }

    /// A held newcomer returns to its own place, not the back.
    fn put_back(&mut self, idx: usize, class: Class, item: T) {
        self.items.insert(idx.min(self.items.len()), (class, item));
    }

    /// Re-judge the `Incomplete` ones (their head may have arrived). `Full` ones stay.
    fn reclassify(&mut self, mut f: impl FnMut(&mut T) -> Verdict) {
        let mut kept = VecDeque::with_capacity(self.items.len());
        for (class, mut item) in self.items.drain(..) {
            if class == Class::Full {
                kept.push_back((class, item));
                continue;
            }
            match f(&mut item) {
                Verdict::Keep(c) => kept.push_back((c, item)),
                Verdict::Drop => {}
            }
        }
        self.items = kept;
    }
}

/// End a connection after our reply so the client can still read it. Closing a socket that still holds
/// unread request bytes makes Windows send RST, which throws the reply away (found by Windows CI:
/// the 400 page never arrived). So: send FIN after the data, then drain what the client sent (bounded).
fn close_gracefully(stream: &TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_nonblocking(true);
    let mut r = stream;
    let mut buf = [0u8; 4096];
    let mut left = 64 * 1024usize;
    while left > 0 {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => left = left.saturating_sub(n),
        }
    }
}

/// Judge a (nonblocking) socket by peeking, never consuming. A complete head that is not a
/// valid-looking callback is answered 400 (or the static page) and closed right here.
fn classify(stream: &TcpStream, port: u16, state: &str) -> Verdict {
    let mut buf = [0u8; 2048];
    let n = match stream.peek(&mut buf) {
        Ok(0) => return Verdict::Drop, // closed by the client
        Ok(n) => n,
        Err(_) => return Verdict::Keep(Class::Incomplete), // nothing yet
    };
    if find_terminator(&buf[..n]).is_none() {
        return Verdict::Keep(Class::Incomplete);
    }
    let reply = match parse_callback(&buf[..n], port, state) {
        Parsed::Code(_) => return Verdict::Keep(Class::Full),
        Parsed::NotDone => response(200, NOT_DONE_PAGE),
        Parsed::Reject => response(400, BAD_PAGE),
    };
    let mut w = stream;
    let _ = w.write_all(&reply);
    close_gracefully(stream);
    Verdict::Drop
}

struct Slot {
    id: u64,
    /// READING -> COMPLETE (handler won) or READING -> EVICTED (admit won), by compare-and-swap.
    /// Whoever loses backs off. Nothing leaves COMPLETE or EVICTED.
    state: Arc<AtomicU8>,
    /// At least one byte has arrived.
    got_byte: Arc<AtomicBool>,
    since: Instant,
    stream: TcpStream,
}

#[derive(Debug, PartialEq, Eq)]
enum Admit {
    Free,
    Evicted,
    /// Cap reached, incomplete connections exist but all have sent bytes and are too young: retry shortly.
    Hold,
    /// Cap reached and every slot holds a complete request: refuse the newcomer.
    Refuse,
}

const READING: u8 = 0;
const COMPLETE: u8 = 1;
const EVICTED: u8 = 2;

/// A connection with no byte yet is spared this long, so a request already sitting in the
/// socket buffer is read before anyone can evict it.
const SILENT_GRACE: Duration = Duration::from_millis(75);

/// A real browser sends the whole head in its first packet.
const EVICT_AGE: Duration = Duration::from_millis(400);

/// Decide whether a newcomer fits. At the cap, evict the oldest READING connection that
/// either sent no byte and is older than [`SILENT_GRACE`], or is older than [`EVICT_AGE`]
/// (a one-byte staller). The slot is claimed by compare-and-swap READING -> EVICTED; if the
/// handler won the race (COMPLETE) the slot is left alone and the next candidate is tried.
/// A complete head is never evicted.
fn admit(slots: &mut Vec<Slot>, now: Instant) -> Admit {
    if slots.len() < MAX_CONNS {
        return Admit::Free;
    }
    for pos in 0..slots.len() {
        let c = &slots[pos];
        let age = now.duration_since(c.since);
        let eligible = if c.got_byte.load(Ordering::SeqCst) { age >= EVICT_AGE } else { age >= SILENT_GRACE };
        if eligible && c.state.compare_exchange(READING, EVICTED, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            let old = slots.remove(pos);
            let _ = old.stream.shutdown(std::net::Shutdown::Both);
            return Admit::Evicted;
        }
    }
    if slots.iter().any(|c| c.state.load(Ordering::SeqCst) == READING) {
        Admit::Hold
    } else {
        Admit::Refuse
    }
}

fn lock(m: &Mutex<Vec<Slot>>) -> std::sync::MutexGuard<'_, Vec<Slot>> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

enum Outcome {
    Code(String, TcpStream),
}

struct ConnGuard(Arc<Mutex<Vec<Slot>>>, u64);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        lock(&self.0).retain(|c| c.id != self.1);
    }
}

#[allow(clippy::too_many_arguments)] // internal: per-connection plumbing, one call site
fn serve(
    mut stream: TcpStream,
    port: u16,
    state: &str,
    deadline: Instant,
    claimed: &AtomicBool,
    tx: &mpsc::Sender<Outcome>,
    got_byte: &AtomicBool,
    complete: &AtomicU8,
) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let budget = CONN_BUDGET.min(deadline.saturating_duration_since(Instant::now()));
    let parsed = match read_head(&mut stream, budget, got_byte, complete) {
        Some(head) => parse_callback(&head, port, state),
        None => Parsed::Reject,
    };
    let first = |c: &AtomicBool| c.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok();
    match parsed {
        Parsed::Code(code) if first(claimed) => {
            let _ = tx.send(Outcome::Code(code, stream));
        }
        Parsed::NotDone => {
            // Static page, no claim, listener keeps waiting.
            let _ = stream.write_all(&response(200, NOT_DONE_PAGE));
            close_gracefully(&stream);
        }
        _ => reject(&mut stream),
    }
}

fn reject(stream: &mut TcpStream) {
    let _ = stream.write_all(&response(400, BAD_PAGE));
    close_gracefully(stream);
}

const OK_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Sign-in</title><p>Signed in. You can close this window.</p>";
const NOT_DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Sign-in</title><p>Sign-in was not completed. You can close this window and try again.</p>";
const BAD_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Sign-in</title><p>This request was not accepted.</p>";

fn response(status: u16, body: &str) -> Vec<u8> {
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Read until the end of the header block. `None` = oversize, silence, or error.
/// Returns everything read (so bytes after the terminator can be detected).
fn read_head(
    stream: &mut TcpStream,
    budget: Duration,
    got_byte: &AtomicBool,
    state: &AtomicU8,
) -> Option<Vec<u8>> {
    let start = Instant::now();
    let mut end = start + FIRST_BYTE.min(budget);
    let mut buf: Vec<u8> = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    loop {
        if find_terminator(&buf).is_some() {
            // The handler claims the slot; if admit() evicted it first, back off.
            if let Err(now) = state.compare_exchange(READING, COMPLETE, Ordering::SeqCst, Ordering::SeqCst) {
                if now != COMPLETE {
                    return None; // EVICTED first
                }
            }
            return Some(buf);
        }
        if buf.len() >= MAX_REQUEST_BYTES {
            return None;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => {
                if !got_byte.swap(true, Ordering::SeqCst) {
                    end = start + budget; // a started request gets the full budget
                }
                buf.extend_from_slice(&chunk[..n]); // bounded: loop stops at the cap
            }
        }
    }
}

fn find_terminator(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

enum Parsed {
    Code(String),
    NotDone,
    Reject,
}

/// Strict parse. `Code` only for a plain `GET /callback?state=<state>&code=<code> HTTP/1.x`
/// with exactly one correct Host header. `NotDone` only for a well-formed `GET /callback`
/// with no `code` and no `state` is `NotDone` (static page only). Everything else is `Reject`.
fn parse_callback(raw: &[u8], port: u16, state: &str) -> Parsed {
    parse_inner(raw, port, state).unwrap_or(Parsed::Reject)
}

fn parse_inner(raw: &[u8], port: u16, state: &str) -> Option<Parsed> {
    let end = find_terminator(raw)?;
    if raw.len() > end + 4 || end + 4 > MAX_REQUEST_BYTES {
        return None; // pipelined bytes after the head, or oversize
    }
    let head = &raw[..end];
    if !head.iter().all(|&b| (0x20..0x7f).contains(&b) || b == b'\r' || b == b'\n') {
        return None;
    }
    let head = std::str::from_utf8(head).ok()?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || method != "GET" || !(version == "HTTP/1.1" || version == "HTTP/1.0") {
        return None;
    }
    // Origin-form only: rejects absolute-form (`http://evil/...`), `*`, authority-form.
    if !target.starts_with('/') || target.starts_with("//") || target.contains('#') {
        return None;
    }

    let want_host = format!("{HOST_IN_URL}:{port}");
    let mut hosts = 0;
    for line in lines {
        if line.contains('\r') || line.contains('\n') || line.starts_with([' ', '\t']) {
            return None;
        }
        let (name, value) = line.split_once(':')?;
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "host" => {
                hosts += 1;
                if value.trim() != want_host {
                    return None; // also stops DNS rebinding
                }
            }
            // A GET with a body or chunking is a smuggling shape.
            "content-length" | "transfer-encoding" | "expect" | "upgrade" => return None,
            _ => {}
        }
    }
    if hosts != 1 {
        return None;
    }

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != CALLBACK_PATH {
        return None;
    }

    let mut code: Option<&str> = None;
    let mut got_state: Option<&str> = None;
    let mut seen: Vec<&str> = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k.is_empty() || seen.contains(&k) {
            return None; // duplicate parameter (any name)
        }
        seen.push(k);
        match k {
            "code" => code = Some(v),
            "state" => got_state = Some(v),
            _ => {}
        }
    }
    if query.contains("&&") || query.starts_with('&') {
        return None;
    }
    if code.is_none() && got_state.is_none() {
        return Some(Parsed::NotDone);
    }
    if !ct_eq(got_state?.as_bytes(), state.as_bytes()) {
        return None;
    }
    let code = code?;
    // Authorization codes are url-safe tokens. Anything else is refused, never decoded.
    let ok = !code.is_empty()
        && code.len() <= MAX_CODE_LEN
        && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'));
    ok.then(|| Parsed::Code(code.to_string()))
}

/// Swap the code for the API key. Error text is fixed; provider messages are never copied.
pub fn exchange(
    code: &Secret,
    verifier: &Secret,
    transport: &dyn HttpTransport,
) -> Result<Secret, ProviderError> {
    exchange_at(EXCHANGE_ENDPOINT, code, verifier, transport)
}

/// Host of an https URL (no userinfo, no port games): text between `https://` and the first
/// `/`, `?`, `#` or `:`.
fn https_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1; // scheme is checked separately by `https_only`
    rest.split(['/', '?', '#', ':']).next().filter(|h| !h.is_empty())
}

/// Same as [`exchange`] with an explicit endpoint. The endpoint must be https AND on
/// `openrouter.ai`: the code and verifier must never go anywhere else.
// TODO: call `netguard::check_url(endpoint)` here once lane s10 (netguard) is merged.
pub fn exchange_at(
    endpoint: &str,
    code: &Secret,
    verifier: &Secret,
    transport: &dyn HttpTransport,
) -> Result<Secret, ProviderError> {
    if !https_only(endpoint) || https_host(endpoint) != Some("openrouter.ai") {
        return Err(ProviderError::Other("exchange endpoint refused".into()));
    }
    let body = serde_json::json!({
        "code": code.expose(),
        "code_verifier": verifier.expose(),
        "code_challenge_method": "S256",
    });
    let req = HttpRequest {
        url: endpoint.to_string(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: serde_json::to_vec(&body).map_err(|_| ProviderError::Other("encode failed".into()))?,
    };
    let resp = transport.post(req)?;
    match resp.status {
        200..=299 => {}
        401 | 403 => return Err(ProviderError::Auth),
        429 => return Err(ProviderError::RateLimited { retry_after_secs: None }),
        400 | 404 | 409 | 422 => return Err(ProviderError::BadRequest("sign-in code rejected".into())),
        s if s >= 500 => return Err(ProviderError::Server { status: s }),
        _ => return Err(ProviderError::Other("unexpected sign-in reply".into())),
    }
    let mut bytes = Vec::new();
    resp.body
        .take(MAX_REPLY_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| ProviderError::Network("read failed".into()))?;
    let v: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| ProviderError::Other("malformed sign-in reply".into()))?;
    match v.get("key").and_then(|k| k.as_str()) {
        Some(k) if !k.is_empty() => Ok(Secret::new(k)),
        _ => Err(ProviderError::Other("sign-in reply had no key".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_appendix_b_vector() {
        assert_eq!(
            s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn https_only_cases() {
        assert!(https_only("https://openrouter.ai/auth"));
        assert!(!https_only("http://openrouter.ai/auth"));
        assert!(!https_only("https://u:p@evil.com/"));
        assert!(!https_only("https:///x"));
        assert!(!https_only("ftp://x"));
    }

    #[test]
    fn second_valid_request_cannot_claim() {
        // Deterministic: the claim is already taken, so a perfectly valid request must get
        // 400 and must NOT reach the caller.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (server, _) = l.accept().unwrap();
        let req = format!("GET /callback?state=S&code=C HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        client.write_all(req.as_bytes()).unwrap();
        let (tx, rx) = mpsc::channel();
        let claimed = AtomicBool::new(true);
        serve(server, port, "S", Instant::now() + Duration::from_secs(5), &claimed, &tx, &AtomicBool::new(false), &AtomicU8::new(READING));
        let mut out = String::new();
        let _ = client.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 400"), "{out}");
        assert!(rx.try_recv().is_err());
        // And with the claim free, the same request wins exactly once.
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (server, _) = l.accept().unwrap();
        client.write_all(req.as_bytes()).unwrap();
        let claimed = AtomicBool::new(false);
        serve(server, port, "S", Instant::now() + Duration::from_secs(5), &claimed, &tx, &AtomicBool::new(false), &AtomicU8::new(READING));
        assert!(matches!(rx.try_recv(), Ok(Outcome::Code(c, _)) if c == "C"));
        assert!(claimed.load(Ordering::SeqCst));
    }

    fn slot(id: u64, complete: bool, age_ms: u64) -> Slot {
        slot_b(id, complete, age_ms, true)
    }

    fn slot_b(id: u64, complete: bool, age_ms: u64, got_byte: bool) -> Slot {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        std::mem::forget(l.accept().unwrap()); // keep the peer end alive for the test
        Slot {
            id,
            state: Arc::new(AtomicU8::new(if complete { COMPLETE } else { READING })),
            got_byte: Arc::new(AtomicBool::new(got_byte)),
            since: Instant::now() - Duration::from_millis(age_ms),
            stream: c,
        }
    }

    #[test]
    fn admit_free_below_cap() {
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64 - 1).map(|i| slot(i, true, 0)).collect();
        assert_eq!(admit(&mut v, Instant::now()), Admit::Free);
    }

    #[test]
    fn admit_refuses_when_all_requests_are_complete() {
        // 16 complete heads whose handlers are still running: nothing may be evicted.
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64).map(|i| slot(i, true, 60_000)).collect();
        assert_eq!(admit(&mut v, Instant::now()), Admit::Refuse);
        assert_eq!(v.len(), MAX_CONNS);
    }

    #[test]
    fn admit_holds_when_incomplete_are_too_young() {
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64).map(|i| slot(i, false, 100)).collect();
        assert_eq!(admit(&mut v, Instant::now()), Admit::Hold);
        assert_eq!(v.len(), MAX_CONNS);
    }

    #[test]
    fn admit_evicts_silent_connection_at_any_age() {
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64).map(|i| slot(i, false, 50)).collect();
        v[3] = slot_b(100, false, 100, false);
        assert_eq!(admit(&mut v, Instant::now()), Admit::Evicted);
        assert!(!v.iter().any(|c| c.id == 100));
    }

    #[test]
    fn admit_evicts_oldest_old_incomplete_never_a_complete_one() {
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64).map(|i| slot(i, true, 60_000)).collect();
        v[5] = slot(100, false, 500);
        v[9] = slot(101, false, 900);
        assert_eq!(admit(&mut v, Instant::now()), Admit::Evicted);
        assert_eq!(v.len(), MAX_CONNS - 1);
        assert!(!v.iter().any(|c| c.id == 100), "oldest-in-order incomplete goes first");
        assert!(v.iter().any(|c| c.id == 101));
        assert_eq!(v.iter().filter(|c| c.state.load(Ordering::SeqCst) == COMPLETE).count(), MAX_CONNS - 2);
    }

    #[test]
    fn admit_spares_silent_connection_inside_grace() {
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64).map(|i| slot_b(i, false, 10, false)).collect();
        assert_eq!(admit(&mut v, Instant::now()), Admit::Hold);
        assert_eq!(v.len(), MAX_CONNS);
    }

    #[test]
    fn admit_backs_off_when_handler_already_won() {
        // The only old candidate flips to COMPLETE first: it must stay, newcomer is held.
        let mut v: Vec<Slot> = (0..MAX_CONNS as u64).map(|i| slot_b(i, false, 20, true)).collect();
        v[0] = slot_b(100, false, 900, true);
        v[0].state.store(COMPLETE, Ordering::SeqCst);
        assert_eq!(admit(&mut v, Instant::now()), Admit::Hold);
        assert!(v.iter().any(|c| c.id == 100));
    }

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    }

    #[test]
    fn read_head_marks_complete() {
        let (mut client, mut server) = pair();
        client.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let state = AtomicU8::new(READING);
        let got = read_head(&mut server, Duration::from_secs(2), &AtomicBool::new(false), &state);
        assert!(got.is_some());
        assert_eq!(state.load(Ordering::SeqCst), COMPLETE);
    }

    #[test]
    fn read_head_backs_off_when_evicted_first() {
        let (mut client, mut server) = pair();
        client.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let state = AtomicU8::new(EVICTED);
        let got = read_head(&mut server, Duration::from_secs(2), &AtomicBool::new(false), &state);
        assert!(got.is_none(), "an evicted connection must not be handled");
        assert_eq!(state.load(Ordering::SeqCst), EVICTED);
    }

    #[test]
    fn pending_queue_never_exceeds_cap() {
        assert_eq!(MAX_PENDING, 256);
        let mut q = PendingQueue::new(MAX_PENDING);
        for i in 0..1000u32 {
            q.push(Class::Incomplete, i);
        }
        assert_eq!(q.len(), 256);
    }

    #[test]
    fn pending_overflow_drops_oldest_incomplete_and_keeps_full() {
        let mut q = PendingQueue::new(MAX_PENDING);
        q.push(Class::Full, 0u32); // the oldest of all, but complete
        for i in 1..=255u32 {
            q.push(Class::Incomplete, i);
        }
        q.push(Class::Incomplete, 256); // 257th: overflow
        assert_eq!(q.len(), 256);
        let all: Vec<u32> = q.items.iter().map(|(_, t)| *t).collect();
        assert!(all.contains(&0), "full-head connection must survive");
        assert!(!all.contains(&1), "oldest incomplete is the victim");
        assert!(all.contains(&2) && all.contains(&256));
    }

    #[test]
    fn pending_overflow_with_only_full_drops_the_oldest() {
        let mut q = PendingQueue::new(3);
        for i in 0..4u32 {
            q.push(Class::Full, i);
        }
        let all: Vec<u32> = q.items.iter().map(|(_, t)| *t).collect();
        assert_eq!(all, vec![1, 2, 3]);
    }

    #[test]
    fn pending_serves_full_head_first_then_fifo() {
        let mut q = PendingQueue::new(MAX_PENDING);
        q.push(Class::Incomplete, 1u32);
        q.push(Class::Incomplete, 2);
        q.push(Class::Full, 3);
        q.push(Class::Full, 4);
        assert_eq!(q.take().map(|(i, _, t)| (i, t)), Some((2, 3)));
        assert_eq!(q.take().map(|(i, _, t)| (i, t)), Some((2, 4)));
        assert_eq!(q.take().map(|(i, _, t)| (i, t)), Some((0, 1)));
        assert_eq!(q.take().map(|(i, _, t)| (i, t)), Some((0, 2)));
        assert!(q.take().is_none());
    }

    #[test]
    fn held_newcomer_returns_to_its_own_place() {
        let mut q = PendingQueue::new(MAX_PENDING);
        for i in 1..=4u32 {
            q.push(Class::Incomplete, i);
        }
        let (idx, class, item) = q.take().unwrap(); // 1
        assert_eq!((idx, item), (0, 1));
        q.put_back(idx, class, item);
        let order: Vec<u32> = q.items.iter().map(|(_, t)| *t).collect();
        assert_eq!(order, vec![1, 2, 3, 4], "not moved to the back");
        // A Full one returns to its own index as well.
        let mut q = PendingQueue::new(MAX_PENDING);
        q.push(Class::Incomplete, 1u32);
        q.push(Class::Incomplete, 2);
        q.push(Class::Full, 3);
        let (idx, class, item) = q.take().unwrap();
        assert_eq!((idx, item), (2, 3));
        q.put_back(idx, class, item);
        assert_eq!(q.take().map(|(i, _, t)| (i, t)), Some((2, 3)));
    }

    #[test]
    fn admission_state_follows_class() {
        assert_eq!(initial_state(Class::Full), COMPLETE);
        assert_eq!(initial_state(Class::Incomplete), READING);
    }

    #[test]
    fn classify_answers_bad_heads_inline_and_queues_candidates() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let host = format!("Host: 127.0.0.1:{port}");
        let run = |req: &str| -> (&'static str, String) {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let (srv, _) = l.accept().unwrap();
            srv.set_nonblocking(true).unwrap();
            c.write_all(req.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            let v = match classify(&srv, port, "S") {
                Verdict::Keep(Class::Full) => "full",
                Verdict::Keep(Class::Incomplete) => "incomplete",
                Verdict::Drop => "drop",
            };
            drop(srv);
            let mut out = String::new();
            let _ = c.read_to_string(&mut out);
            (v, out)
        };
        let (v, out) = run(&format!("GET /callback?state=bad&code=x HTTP/1.1\r\n{host}\r\n\r\n"));
        assert_eq!(v, "drop");
        assert!(out.starts_with("HTTP/1.1 400"), "{out}");
        let (v, out) = run("GET /callback?state=S&code=x HTTP/1.1\r\nHost: evil\r\n\r\n");
        assert_eq!((v, out.starts_with("HTTP/1.1 400")), ("drop", true));
        let (v, out) = run(&format!("GET /callback HTTP/1.1\r\n{host}\r\n\r\n"));
        assert_eq!((v, out.starts_with("HTTP/1.1 200")), ("drop", true));
        let (v, out) = run(&format!("GET /callback?state=S&code=x HTTP/1.1\r\n{host}\r\n\r\n"));
        assert_eq!(v, "full");
        assert!(out.is_empty(), "a possible callback is not answered here: {out}");
        let (v, _) = run("GET /callback?state=S");
        assert_eq!(v, "incomplete");
    }

    #[test]
    fn ct_eq_basic() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }
}
