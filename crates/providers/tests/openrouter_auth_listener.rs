//! T5 listener tests over real loopback sockets.
use providers::openrouter_auth::{start, AuthError, AuthSession};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

fn s_state(url: &str) -> String {
    url.rsplit("state=").next().unwrap().to_string()
}

type Waiter = JoinHandle<Result<providers::openrouter_auth::AuthCallback, AuthError>>;

fn begin(timeout: Duration) -> (u16, String, String, Waiter) {
    let s: AuthSession = start().unwrap();
    let port = s.port;
    let cb = s.callback_url().to_string();
    let url = s.authorize_url.clone();
    let state = s_state(&url);
    let h = thread::spawn(move || s.wait_for_callback(timeout));
    (port, state, cb, h)
}

fn send(port: u16, raw: &[u8]) -> String {
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c.write_all(raw).unwrap();
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn get(port: u16, target: &str) -> String {
    send(port, format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())
}

#[test]
fn bound_to_loopback_on_ephemeral_port() {
    let s = start().unwrap();
    let a = s.local_addr().unwrap();
    assert_eq!(a, SocketAddr::from((Ipv4Addr::LOCALHOST, s.port)));
    assert!(a.ip().is_loopback() && !a.ip().is_unspecified());
    assert_ne!(s.port, 0);
    // Two sessions get two different ports (not a fixed port).
    let s2 = start().unwrap();
    assert_ne!(s.port, s2.port);
    assert!(s.authorize_url.starts_with("https://openrouter.ai/auth?"));
    assert!(s.authorize_url.contains("code_challenge_method=S256"));
    assert!(s.authorize_url.contains(&format!("127.0.0.1%3A{}%2Fcallback", s.port)));
    assert!(s.authorize_url.contains("&state="));
    assert!(!s.callback_url().contains("state"));
}

#[test]
fn valid_callback_returns_code_and_closes_listener() {
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    let resp = get(port, &format!("/callback?state={state}&code=abc123"));
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
    assert!(resp.contains("You can close this window"));
    let cb = h.join().unwrap().unwrap();
    assert_eq!(cb.code.expose(), "abc123");
    // Second valid-looking callback: port is closed.
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}

#[test]
fn wrong_state_rejected_and_does_not_consume_flow() {
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    let bad = get(port, "/callback?state=WRONGSTATEWRONGSTATEWRONGSTATEWRONGSTATE000&code=evil");
    assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
    assert!(!bad.contains("evil"));
    let good = get(port, &format!("/callback?state={state}&code=good1"));
    assert!(good.starts_with("HTTP/1.1 200"), "{good}");
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "good1");
}

#[test]
fn second_callback_after_success_refused() {
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    assert!(get(port, &format!("/callback?state={state}&code=first")).starts_with("HTTP/1.1 200"));
    let cb = h.join().unwrap().unwrap();
    assert_eq!(cb.code.expose(), "first");
    let second = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    assert!(second.is_err(), "listener must be closed after first valid callback");
}

#[test]
fn timeout_returns_timeout_and_closes() {
    let s = start().unwrap();
    let port = s.port;
    let t = Instant::now();
    let r = s.wait_for_callback(Duration::from_millis(300));
    assert_eq!(r.err(), Some(AuthError::Timeout));
    assert!(t.elapsed() < Duration::from_secs(3));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}

#[test]
fn silent_client_does_not_hang_past_deadline() {
    let s = start().unwrap();
    let port = s.port;
    let _silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap(); // sends nothing
    let t = Instant::now();
    let r = s.wait_for_callback(Duration::from_millis(800));
    assert_eq!(r.err(), Some(AuthError::Timeout));
    assert!(t.elapsed() < Duration::from_secs(2), "took {:?}", t.elapsed());
}

#[test]
fn oversize_request_line_rejected() {
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    let big = "A".repeat(20_000);
    let r = get(port, &format!("/callback?state={state}&code=x&pad={big}"));
    assert!(r.starts_with("HTTP/1.1 400") || r.is_empty(), "{}", &r[..r.len().min(80)]);
    // Flow still alive, finish it.
    assert!(get(port, &format!("/callback?state={state}&code=ok")).starts_with("HTTP/1.1 200"));
    h.join().unwrap().unwrap();
}

fn assert_rejected_then_ok(raw: impl Fn(u16, &str) -> Vec<u8>) {
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    let r = send(port, &raw(port, &state));
    assert!(r.starts_with("HTTP/1.1 400"), "{r}");
    assert!(get(port, &format!("/callback?state={state}&code=ok")).starts_with("HTTP/1.1 200"));
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "ok");
}

#[test]
fn smuggling_absolute_form_target() {
    assert_rejected_then_ok(|p, s| {
        format!("GET http://evil.example/callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n").into_bytes()
    });
}

#[test]
fn smuggling_extra_host_header() {
    assert_rejected_then_ok(|p, s| {
        format!("GET /callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nHost: evil.example\r\n\r\n").into_bytes()
    });
}

#[test]
fn wrong_host_header_rebinding() {
    assert_rejected_then_ok(|_p, s| {
        format!("GET /callback?state={s}&code=x HTTP/1.1\r\nHost: attacker.example\r\n\r\n").into_bytes()
    });
}

#[test]
fn smuggling_pipelined_second_request() {
    assert_rejected_then_ok(|p, s| {
        format!(
            "GET /callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\nGET /callback?state={s}&code=y HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n"
        )
        .into_bytes()
    });
}

#[test]
fn smuggling_body_headers_and_other_methods() {
    assert_rejected_then_ok(|p, s| {
        format!("GET /callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Length: 5\r\n\r\nhello").into_bytes()
    });
    assert_rejected_then_ok(|p, s| {
        format!("POST /callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n").into_bytes()
    });
}

#[test]
fn missing_and_duplicate_code_rejected() {
    for q in ["", "&other=1", "&code=", "&code=a&code=b", "&code=a&x=1&x=2", "&code=a%20b", "&code=<script>", "&state=again&code=a"] {
        let (port, state, _cb, h) = begin(Duration::from_secs(10));
        let r = get(port, &format!("/callback?state={state}{q}"));
        assert!(r.starts_with("HTTP/1.1 400"), "query {q:?}: {r}");
        assert!(get(port, &format!("/callback?state={state}&code=ok")).starts_with("HTTP/1.1 200"));
        h.join().unwrap().unwrap();
    }
}

#[test]
fn page_reflects_no_input() {
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    // Rejected path: attacker-chosen strings in path, query key, query value, header.
    let bad = send(
        port,
        format!(
            "GET /cb/REFLECTME_PATH?code=REFLECTME_CODE&REFLECTME_KEY=REFLECTME_VAL HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-H: REFLECTME_HDR\r\n\r\n"
        )
        .as_bytes(),
    );
    assert!(bad.starts_with("HTTP/1.1 400"));
    assert!(!bad.contains("REFLECTME"), "{bad}");
    // Accepted path.
    let good = get(port, &format!("/callback?state={state}&code=REFLECTME_CODE&REFLECTME_KEY=REFLECTME_VAL"));
    assert!(good.starts_with("HTTP/1.1 200"));
    assert!(!good.contains("REFLECTME"), "{good}");
    assert!(!good.contains(&state));
    h.join().unwrap().unwrap();
}

#[test]
fn no_secret_in_debug_output() {
    let s = start().unwrap();
    let state = s_state(&s.authorize_url);
    let dbg = format!("{s:?}");
    assert!(!dbg.contains(&state) && !dbg.contains("code_challenge"), "{dbg}");
    let port = s.port;
    let h = thread::spawn(move || s.wait_for_callback(Duration::from_secs(10)));
    get(port, &format!("/callback?state={state}&code=SECRETCODE"));
    let cb = h.join().unwrap().unwrap();
    let dbg = format!("{cb:?} {:?}", cb.code);
    assert!(!dbg.contains("SECRETCODE"), "{dbg}");
}

#[test]
fn state_must_match_exactly() {
    // prefix, extra chars, trailing char / slash, empty, case change
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    let mutants = [
        state[..state.len() - 1].to_string(),
        state[..10].to_string(),
        format!("{state}X"),
        format!("{state}/"),
        format!("X{state}"),
        String::new(),
        "A".repeat(state.len()),
    ];
    for bad in &mutants {
        assert_ne!(bad, &state);
        let r = get(port, &format!("/callback?state={bad}&code=x"));
        assert!(r.starts_with("HTTP/1.1 400"), "state {bad:?}: {r}");
    }
    assert!(get(port, &format!("/callback?state={state}&code=ok")).starts_with("HTTP/1.1 200"));
    h.join().unwrap().unwrap();
}

#[test]
fn two_identical_host_headers_rejected() {
    assert_rejected_then_ok(|p, s| {
        format!("GET /callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nHost: 127.0.0.1:{p}\r\n\r\n")
            .into_bytes()
    });
}

#[test]
fn wrong_path_rejected() {
    assert_rejected_then_ok(|p, s| {
        format!("GET /callback/?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n").into_bytes()
    });
    assert_rejected_then_ok(|p, s| {
        format!("GET /cb/{s}?code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n").into_bytes()
    });
}

#[test]
fn many_silent_connections_do_not_starve_real_callback() {
    let (port, state, _cb, h) = begin(Duration::from_secs(2));
    let _silent: Vec<TcpStream> =
        (0..12).map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()).collect();
    let t = Instant::now();
    assert!(get(port, &format!("/callback?state={state}&code=real")).starts_with("HTTP/1.1 200"));
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "real");
    assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
}

#[test]
fn bare_callback_never_ends_the_flow() {
    // Any web page can send these. They must not abort or consume the sign-in.
    for target in ["/callback", "/callback?error=access_denied"] {
        let (port, state, _cb, h) = begin(Duration::from_secs(10));
        let r = get(port, target);
        assert!(r.starts_with("HTTP/1.1 200") && r.contains("not completed"), "{r}");
        assert!(!r.contains("access_denied"));
        assert!(!h.is_finished(), "flow ended after {target}");
        assert!(get(port, &format!("/callback?state={state}&code=real")).starts_with("HTTP/1.1 200"));
        assert_eq!(h.join().unwrap().unwrap().code.expose(), "real");
    }
}

fn silent(port: u16, n: usize) -> Vec<TcpStream> {
    (0..n).map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap()).collect()
}

#[test]
fn real_callback_survives_16_17_60_silent_connections() {
    for n in [16usize, 17, 60] {
        let (port, state, _cb, h) = begin(Duration::from_secs(4));
        let _held = silent(port, n);
        thread::sleep(Duration::from_millis(100));
        let r = get(port, &format!("/callback?state={state}&code=real{n}"));
        assert!(r.starts_with("HTTP/1.1 200"), "n={n}: {r}");
        assert_eq!(h.join().unwrap().unwrap().code.expose(), format!("real{n}"));
    }
}

#[test]
fn real_callback_survives_sustained_silent_flood() {
    let _g = heavy();
    let (port, state, _cb, h) = begin(Duration::from_secs(8));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let flood = thread::spawn(move || {
        let mut held: Vec<TcpStream> = Vec::new();
        while !s2.load(std::sync::atomic::Ordering::SeqCst) {
            // The listener closes as soon as the real callback is served: a connect after that is refused. Not an error here.
            held.extend((0..20).filter_map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()));
            if held.len() > 200 {
                held.drain(..100);
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(200));
    }
    let r = get(port, &format!("/callback?state={state}&code=real"));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    flood.join().unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "real");
}

#[test]
fn two_valid_callbacks_at_once_exactly_one_wins() {
    for round in 0..20 {
        let (port, state, _cb, h) = begin(Duration::from_secs(10));
        let mk = |code: &'static str| {
            let st = state.clone();
            thread::spawn(move || {
                let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()?;
                c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let req = format!("GET /callback?state={st}&code={code} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
                c.write_all(req.as_bytes()).ok()?;
                let mut out = Vec::new();
                let _ = c.read_to_end(&mut out);
                Some(String::from_utf8_lossy(&out).into_owned())
            })
        };
        let (a, b) = (mk("AAA"), mk("BBB"));
        let (ra, rb) = (a.join().unwrap(), b.join().unwrap());
        let won = h.join().unwrap().unwrap().code.expose().to_string();
        let ok = |r: &Option<String>| r.as_deref().is_some_and(|t| t.starts_with("HTTP/1.1 200"));
        // The loser gets 400, or an empty answer / reset when the listener closed under it.
        // (The deterministic claim check is the unit test `second_valid_request_cannot_claim`.)
        let refused = |r: &Option<String>| r.as_deref().is_none_or(|t| t.is_empty() || t.starts_with("HTTP/1.1 400"));
        let (w, l) = if won == "AAA" { (&ra, &rb) } else { (&rb, &ra) };
        assert!(ok(w), "round {round}: winner got {w:?}");
        assert!(refused(l), "round {round}: loser got {l:?}");
    }
}

#[test]
fn body_headers_rejected_even_when_body_is_empty() {
    for h in ["Content-Length: 0", "Transfer-Encoding: chunked", "Expect: 100-continue", "Upgrade: websocket"] {
        assert_rejected_then_ok(|p, s| {
            format!("GET /callback?state={s}&code=x HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{h}\r\n\r\n").into_bytes()
        });
    }
}

#[test]
fn denied_needs_well_formed_request() {
    // Malformed shapes of the deny request stay 400 and do not end the flow.
    assert_rejected_then_ok(|p, _s| {
        format!("GET /callback HTTP/1.1\r\nHost: evil.example:{p}\r\n\r\n").into_bytes()
    });
    assert_rejected_then_ok(|p, _s| {
        format!("GET /callback?x=1&x=2 HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n").into_bytes()
    });
    assert_rejected_then_ok(|p, _s| {
        format!("POST /callback HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n").into_bytes()
    });
    assert_rejected_then_ok(|p, _s| {
        format!("GET /callback HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\nGET /callback HTTP/1.1\r\n\r\n")
            .into_bytes()
    });
}

/// Hold `n` connections that each sent ONE byte and then stall; reopen the batch every
/// 2.9 s (just before the 3 s budget would free the slots). Real callback sent meanwhile.
fn one_byte_stall(n: usize) {
    let _g = heavy();
    let (port, state, _cb, h) = begin(Duration::from_secs(10));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s2 = stop.clone();
    let flood = thread::spawn(move || {
        let mut held: Vec<TcpStream> = Vec::new();
        while !s2.load(std::sync::atomic::Ordering::SeqCst) {
            held.clear();
            for _ in 0..n {
                if let Ok(mut c) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
                    let _ = c.write_all(b"G");
                    held.push(c);
                }
            }
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(2900) && !s2.load(std::sync::atomic::Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(50));
            }
        }
    });
    thread::sleep(Duration::from_millis(1000));
    let t = Instant::now();
    let mut got = None;
    // Must succeed in 1.5 s, i.e. before the stalled slots would free by the 3 s budget.
    while t.elapsed() < Duration::from_millis(1500) && got.is_none() {
        let r = get(port, &format!("/callback?state={state}&code=real"));
        if r.starts_with("HTTP/1.1 200") {
            got = Some(r);
        } else {
            thread::sleep(Duration::from_millis(200));
        }
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    flood.join().unwrap();
    assert!(got.is_some(), "real callback never accepted with {n} one-byte stalls");
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "real");
}

#[test]
fn one_byte_stall_16() {
    one_byte_stall(16);
}

#[test]
fn one_byte_stall_40() {
    one_byte_stall(40);
}

#[test]
fn silent_connection_closed_well_before_full_budget() {
    // Guards "first-byte timeout == full 3 s budget": a client that sends nothing is cut
    // after ~500 ms while slots are free.
    let (port, _state, _cb, h) = begin(Duration::from_secs(5));
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    let t = Instant::now();
    let mut buf = Vec::new();
    let _ = c.read_to_end(&mut buf);
    let e = t.elapsed();
    assert!(e >= Duration::from_millis(300) && e < Duration::from_millis(1500), "closed after {e:?}");
    drop(h);
}

#[test]
fn started_request_gets_full_budget_while_slots_are_free() {
    let (port, state, _cb, h) = begin(Duration::from_secs(8));
    let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
    c.write_all(format!("GET /callback?state={state}&code=slow HTTP/1.1\r\n").as_bytes()).unwrap();
    thread::sleep(Duration::from_millis(1500)); // well past 500 ms and past any 400 ms rule
    c.write_all(format!("Host: 127.0.0.1:{port}\r\n\r\n").as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 200"), "{}", String::from_utf8_lossy(&out));
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "slow");
}

/// Attacker workers: connect (optionally send one byte) as fast as possible, keep `keep`.
fn flood_workers(
    port: u16,
    workers: usize,
    onebyte: bool,
    keep: usize,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Vec<JoinHandle<()>> {
    (0..workers)
        .map(|_| {
            let stop = stop.clone();
            thread::spawn(move || {
                let mut v: std::collections::VecDeque<TcpStream> = Default::default();
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    let a = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                    if let Ok(mut c) = TcpStream::connect_timeout(&a, Duration::from_millis(200)) {
                        if onebyte {
                            let _ = c.write_all(b"G");
                        }
                        v.push_back(c);
                        if v.len() > keep {
                            v.pop_front();
                        }
                    }
                }
            })
        })
        .collect()
}

/// One real callback under a flood: the BROWSER must see 200 (not a reset / empty reply)
/// and the app must get Ok. An eviction must never kill the legitimate connection.
/// Heavy flood tests run one at a time: they are CPU hungry and must not starve each other.
static HEAVY: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn heavy() -> std::sync::MutexGuard<'static, ()> {
    HEAVY.lock().unwrap_or_else(|e| e.into_inner())
}

fn flood_round_25(workers: usize, onebyte: bool, keep: usize) {
    let _g = heavy();
    let mut bad = Vec::new();
    for round in 0..25 {
        let (port, state, _cb, h) = begin(Duration::from_secs(8));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fl = flood_workers(port, workers, onebyte, keep, stop.clone());
        thread::sleep(Duration::from_millis(200));
        let r = get(port, &format!("/callback?state={state}&code=real"));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        for f in fl {
            f.join().unwrap();
        }
        let app = h.join().unwrap();
        if !r.starts_with("HTTP/1.1 200") || app.is_err() {
            bad.push(format!("round {round}: browser {:?} app_ok {}", r.lines().next(), app.is_ok()));
        }
    }
    assert!(bad.is_empty(), "{} of 25 rounds failed: {bad:?}", bad.len());
}

#[test]
fn flood_one_byte_16_workers_browser_always_gets_200() {
    flood_round_25(16, true, 16);
}

#[test]
fn flood_silent_16_workers_browser_always_gets_200() {
    flood_round_25(16, false, 16);
}

#[test]
fn flood_one_byte_32_workers_browser_always_gets_200() {
    flood_round_25(32, true, 4);
}

#[test]
fn evicted_stalled_connection_is_really_closed() {
    // Guards "eviction without shutdown": the evicted stalled client must see EOF / reset
    // right away, not wait for the 3 s budget.
    let (port, _state, _cb, h) = begin(Duration::from_secs(6));
    let mut stalled: Vec<TcpStream> = Vec::new();
    for _ in 0..16 {
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.write_all(b"G").unwrap();
        stalled.push(c);
    }
    thread::sleep(Duration::from_millis(500)); // all older than the 400 ms eviction age
    let _newcomer = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    thread::sleep(Duration::from_millis(100));
    let first = &mut stalled[0];
    first.set_read_timeout(Some(Duration::from_millis(1000))).unwrap();
    let mut buf = [0u8; 16];
    let t = Instant::now();
    let r = first.read(&mut buf);
    let timed_out = matches!(&r, Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut));
    assert!(!timed_out && t.elapsed() < Duration::from_millis(900), "not closed: {r:?} after {:?}", t.elapsed());
    drop(h);
}

#[test]
fn held_newcomer_is_served_later_not_dropped() {
    // 16 fresh one-byte stallers (too young to evict) fill the slots. A real request that
    // arrives meanwhile must be kept pending and served once a staller turns 400 ms old.
    let (port, state, _cb, h) = begin(Duration::from_secs(6));
    let mut stalled = Vec::new();
    for _ in 0..16 {
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.write_all(b"G").unwrap();
        stalled.push(c);
    }
    thread::sleep(Duration::from_millis(50));
    let r = get(port, &format!("/callback?state={state}&code=held"));
    assert!(r.starts_with("HTTP/1.1 200"), "held connection was not served: {r:?}");
    assert_eq!(h.join().unwrap().unwrap().code.expose(), "held");
}

/// 64 workers each connect and send a COMPLETE head with a wrong state as fast as possible.
#[test]
fn flood_of_complete_wrong_heads_real_callback_still_wins() {
    let _g = heavy();
    let mut bad = Vec::new();
    for round in 0..15 {
        let (port, state, _cb, h) = begin(Duration::from_secs(8));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let workers: Vec<JoinHandle<()>> = (0..64)
            .map(|_| {
                let stop = stop.clone();
                thread::spawn(move || {
                    let a = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                    let head = format!("GET /callback?state=bad&code=x HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
                    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        if let Ok(mut c) = TcpStream::connect_timeout(&a, Duration::from_millis(200)) {
                            let _ = c.write_all(head.as_bytes());
                        }
                    }
                })
            })
            .collect();
        thread::sleep(Duration::from_millis(200));
        let r = get(port, &format!("/callback?state={state}&code=real"));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        for w in workers {
            w.join().unwrap();
        }
        let app = h.join().unwrap();
        if !r.starts_with("HTTP/1.1 200") || app.is_err() {
            bad.push(format!("round {round}: browser {:?} app_ok {}", r.lines().next(), app.is_ok()));
        }
    }
    assert!(bad.is_empty(), "{} of 15 rounds failed: {bad:?}", bad.len());
}
