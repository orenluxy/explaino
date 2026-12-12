use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use contracts::{BlockAction, BlockRule, Event, ProviderError, ProviderId};
use engine::fakes::{FakeCapturer, FakeClock, FakeHistory, FakeProviders, FakeSettings, RecordingSink, Rig};
use engine::traits::*;
use engine::{wiped_bytes_on_this_thread, EngineStatus};
use engine::*;
use providers::{ChatRequest, EventStream, Provider};
use secrets::SecretString;

fn rule(p: &str, a: BlockAction) -> BlockRule {
    BlockRule { pattern: p.into(), action: a }
}

// RV1: ask-first consent, then the foreground window changes to a hard-blocked app. Is it re-checked?
#[test]
fn ask_first_consent_rechecks_blocklist() {
    let rig = Rig::new();
    rig.settings.update(|s| {
        s.block_rules = vec![rule("notepad.exe", BlockAction::AskFirst), rule("bank.exe", BlockAction::Never)]
    });
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::AwaitingDecision);
    rig.capturer.set_window("bank.exe", "Account", None);
    let _ = rig.engine.decide("r1", Decision::Send);
    assert_eq!(rig.capturer.captures(), 0, "captured a hard-blocked window after consent");
    assert_eq!(rig.providers.calls(), 0);
}

// RV2: a follow-up that fails late must not put its capture into a newer session.
struct SeqFactory {
    n: AtomicUsize,
    gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
}
struct SeqProvider {
    call: usize,
    f: Arc<SeqFactory>,
}
impl Provider for SeqProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Anthropic
    }
    fn stream(&self, req: &ChatRequest) -> Result<EventStream, ProviderError> {
        self.f.seen.lock().unwrap().push(req.attachments.first().map(|a| a.bytes.clone()).unwrap_or_default());
        if self.call == 1 {
            let g = self.f.gate.lock().unwrap().take().unwrap();
            g.0.send(()).unwrap();
            g.1.recv().unwrap();
            return Err(ProviderError::Network("x".into()));
        }
        Ok(Box::new(vec![Event::Delta { text: "ok".into() }, Event::Done].into_iter()))
    }
}
struct FW(Arc<SeqFactory>);
impl ProviderFactory for FW {
    fn build(&self, _id: ProviderId, _k: &SecretString) -> Result<ProviderHandle, ProviderError> {
        let call = self.0.n.fetch_add(1, Ordering::SeqCst);
        Ok(ProviderHandle { provider: Arc::new(SeqProvider { call, f: self.0.clone() }), model: "m".into() })
    }
}

#[test]
fn late_failed_followup_cannot_touch_a_newer_session() {
    let base = Rig::new();
    let (tx_in, rx_in) = mpsc::channel();
    let (tx_go, rx_go) = mpsc::channel();
    let f = Arc::new(SeqFactory { n: AtomicUsize::new(0), gate: Mutex::new(Some((tx_in, rx_go))), seen: Arc::new(Mutex::new(vec![])) });
    // call 0 = s (ok), call 1 = A (blocks then fails), call 2 = B, call 3 = B follow-up
    let engine = Arc::new(Engine::new(Deps {
        capturer: base.capturer.clone(),
        redactor: Arc::new(NoRedaction),
        settings: base.settings.clone(),
        secrets: base.secrets.clone(),
        providers: Arc::new(FW(f.clone())),
        history: base.history.clone(),
        clock: base.clock.clone(),
        sink: base.sink.clone(),
    }));
    *base.capturer.screenshot.lock().unwrap() = vec![1u8; 64];
    assert_eq!(engine.trigger(Trigger::new("s")).unwrap(), Outcome::Streamed);
    let e2 = engine.clone();
    let h = thread::spawn(move || e2.follow_up("A", FollowUp::Deepen));
    rx_in.recv().unwrap();
    *base.capturer.screenshot.lock().unwrap() = vec![9u8; 64];
    assert_eq!(engine.trigger(Trigger::new("B")).unwrap(), Outcome::Streamed);
    tx_go.send(()).unwrap();
    let _ = h.join().unwrap();
    assert_eq!(engine.follow_up("C", FollowUp::Ask("q".into())).unwrap(), Outcome::Streamed);
    let seen = f.seen.lock().unwrap().clone();
    assert_eq!(seen.last().unwrap()[0], 9u8, "B's follow-up sent A's old screenshot: {:?}", seen.iter().map(|s| s.first().copied()).collect::<Vec<_>>());
}

// RV3: stress. Many threads trigger / decide / cancel with preview on. Invariants per request id.
#[test]
fn stress_no_stream_after_terminal_and_no_double_stream() {
    for round in 0..30 {
        let rig = Rig::new();
        rig.settings.update(|s| s.preview_before_send = round % 2 == 0);
        let eng = rig.engine.clone();
        let mut hs = vec![];
        for t in 0..6 {
            let e = eng.clone();
            hs.push(thread::spawn(move || {
                for i in 0..20 {
                    let id = format!("t{t}-{i}");
                    match (t + i) % 4 {
                        0 | 1 => {
                            let _ = e.trigger(Trigger::new(id));
                        }
                        2 => {
                            let _ = e.decide(&format!("t{}-{}", (t + 1) % 6, i), Decision::Send);
                        }
                        _ => {
                            e.cancel_current();
                        }
                    }
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        check_one_terminal_per_id(&rig.sink.all(), &format!("round {round}"));
        // each request_id reaches the provider at most once
        let calls = rig.providers.calls();
        let accepted = rig.sink.all().iter().filter(|u| matches!(u, Update::Accepted { .. })).count();
        assert!(calls <= accepted, "calls {calls} > accepted {accepted}");
    }
}

// RV4: expiry is only checked on the next call.
#[test]
fn status_sweeps_expiry() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.clock.advance_ms(PREVIEW_TTL_MS + 1000);
    assert!(!rig.engine.status().has_capture, "capture still held after TTL without any call");
}

// RV5: seen memory eviction allows re-use of an old id.
#[test]
fn old_request_id_is_still_a_duplicate_after_300_requests() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("first")).unwrap();
    for i in 0..300 {
        rig.engine.trigger(Trigger::new(format!("x{i}"))).unwrap();
    }
    assert_eq!(rig.engine.trigger(Trigger::new("first")), Err(Rejected::Duplicate));
}

// RV6: cancel of a hung stream gives no update until the provider wakes.
#[test]
fn cancel_hung_stream_emits_cancelled_at_once_and_only_once() {
    let rig = Rig::new();
    let (rtx, rrx) = mpsc::channel::<()>();
    let (gtx, grx) = mpsc::channel::<()>();
    let rtx = Mutex::new(rtx);
    let grx = Mutex::new(grx);
    rig.providers.push(engine::fakes::Script::EventsWithHook(
        vec![Event::Delta { text: "x".into() }, Event::Done],
        Arc::new(move |i| {
            if i == 0 {
                rtx.lock().unwrap().send(()).unwrap();
                grx.lock().unwrap().recv().unwrap();
            }
        }),
    ));
    let e = rig.engine.clone();
    let h = thread::spawn(move || e.trigger(Trigger::new("a")).unwrap());
    rrx.recv().unwrap();
    assert!(rig.engine.cancel("a"));
    let cancelled_now = rig.sink.all().iter().any(|u| matches!(u, Update::Cancelled { .. }));
    assert!(rig.engine.status().open_request.is_none(), "open request cleared by cancel itself");
    gtx.send(()).unwrap();
    h.join().unwrap();
    assert!(cancelled_now, "UI got no Cancelled while the stream was blocked");
    let n = rig.sink.all().iter().filter(|u| matches!(u, Update::Cancelled { .. } | Update::Failed { .. })).count();
    assert_eq!(n, 1, "exactly one terminal update");
}

#[allow(dead_code)]
fn _unused(_: FakeCapturer, _: FakeClock, _: FakeHistory, _: FakeProviders, _: FakeSettings, _: RecordingSink, _: VecDeque<u8>) {}

// ---- added with the fixes

#[test]
fn window_switch_between_check_and_capture_is_refused() {
    let rig = Rig::new();
    *rig.capturer.switch_after_frame.lock().unwrap() = Some(capture::blocklist::WindowInfo {
        process_name: "bank.exe".into(),
        title: "Account".into(),
        url: None,
    });
    let out = rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(out, Outcome::Failed(UserError::CaptureFailed));
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn consent_for_one_app_does_not_cover_another_ask_first_app() {
    let rig = Rig::new();
    rig.settings.update(|s| {
        s.block_rules = vec![rule("notepad.exe", BlockAction::AskFirst), rule("calc.exe", BlockAction::AskFirst)]
    });
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::AwaitingDecision);
    rig.capturer.set_window("calc.exe", "Calc", None);
    assert_eq!(rig.engine.decide("r1", Decision::Send).unwrap(), Outcome::AwaitingDecision, "asks again");
    assert_eq!(rig.capturer.captures(), 0);
    assert_eq!(rig.engine.decide("r1", Decision::Send).unwrap(), Outcome::Streamed);
}

struct CancelOnBuild {
    inner: Arc<FakeProviders>,
    engine: Mutex<Option<Arc<Engine>>>,
}
impl ProviderFactory for CancelOnBuild {
    fn build(&self, id: ProviderId, k: &SecretString) -> Result<ProviderHandle, ProviderError> {
        if let Some(e) = self.engine.lock().unwrap().as_ref() {
            e.cancel_current();
        }
        self.inner.build(id, k)
    }
}

#[test]
fn cancel_during_adapter_build_never_calls_the_provider() {
    let base = Rig::new();
    let f = Arc::new(CancelOnBuild { inner: base.providers.clone(), engine: Mutex::new(None) });
    let engine = Arc::new(Engine::new(Deps {
        capturer: base.capturer.clone(),
        redactor: Arc::new(NoRedaction),
        settings: base.settings.clone(),
        secrets: base.secrets.clone(),
        providers: f.clone(),
        history: base.history.clone(),
        clock: base.clock.clone(),
        sink: base.sink.clone(),
    }));
    *f.engine.lock().unwrap() = Some(engine.clone());
    assert_eq!(engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Cancelled);
    assert_eq!(base.providers.calls(), 0);
    assert_eq!(engine.status(), EngineStatus::default());
}

struct PanicProvider;
impl Provider for PanicProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Anthropic
    }
    fn stream(&self, _r: &ChatRequest) -> Result<EventStream, ProviderError> {
        panic!("adapter bug");
    }
}
struct PanicFactory;
impl ProviderFactory for PanicFactory {
    fn build(&self, _i: ProviderId, _k: &SecretString) -> Result<ProviderHandle, ProviderError> {
        Ok(ProviderHandle { provider: Arc::new(PanicProvider), model: "m".into() })
    }
}

#[test]
fn panicking_adapter_fails_cleanly_and_wipes() {
    let base = Rig::new();
    let engine = Engine::new(Deps {
        capturer: base.capturer.clone(),
        redactor: Arc::new(NoRedaction),
        settings: base.settings.clone(),
        secrets: base.secrets.clone(),
        providers: Arc::new(PanicFactory),
        history: base.history.clone(),
        clock: base.clock.clone(),
        sink: base.sink.clone(),
    });
    let before = wiped_bytes_on_this_thread();
    assert_eq!(engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::Internal));
    assert_eq!(engine.status(), EngineStatus::default());
    assert!(wiped_bytes_on_this_thread() - before >= 128, "request copy and held capture both wiped");
}

#[test]
fn request_copy_and_held_capture_are_wiped() {
    let rig = Rig::new();
    let t0 = wiped_bytes_on_this_thread();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(wiped_bytes_on_this_thread() - t0, 64, "request copy wiped when the stream ends");
    rig.engine.close_session();
    assert_eq!(wiped_bytes_on_this_thread() - t0, 128, "held capture wiped on close");
}

#[test]
fn parked_capture_is_wiped_on_cancel() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    let t0 = wiped_bytes_on_this_thread();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.engine.cancel("r1");
    assert_eq!(wiped_bytes_on_this_thread() - t0, 64);
}

#[test]
fn session_history_is_capped() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r0")).unwrap();
    for i in 0..60 {
        rig.engine.follow_up(&format!("q{i}"), FollowUp::Ask("more?".into())).unwrap();
    }
    let last = rig.providers.request(60);
    assert!(last.turns.len() <= 42, "turns sent: {}", last.turns.len());
}

#[test]
fn long_question_is_cut() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r0")).unwrap();
    rig.engine.follow_up("q", FollowUp::Ask("x".repeat(50_000))).unwrap();
    let sent: usize = rig.providers.request(1).turns.last().unwrap().text.len();
    assert!(sent < 10_000);
}

// ---- terminal ordering (CI flake "stream update after terminal", 06/12)

fn id_of(u: &Update) -> Option<&str> {
    match u {
        Update::Accepted { request_id }
        | Update::AwaitingDecision { request_id, .. }
        | Update::Stream { request_id, .. }
        | Update::Blocked { request_id, .. }
        | Update::Cancelled { request_id, .. }
        | Update::Failed { request_id, .. } => Some(request_id),
        Update::Notice(_) => None,
    }
}

fn is_terminal(u: &Update) -> bool {
    matches!(
        u,
        Update::Blocked { .. } | Update::Cancelled { .. } | Update::Failed { .. } | Update::Stream { event: Event::Done, .. }
    )
}

/// Per request id: at most one terminal update (Done, Cancelled, Failed, Blocked), and nothing
/// after it.
fn check_one_terminal_per_id(all: &[Update], ctx: &str) {
    let mut ended: HashMap<String, String> = HashMap::new();
    for u in all {
        let Some(id) = id_of(u) else { continue };
        if let Some(first) = ended.get(id) {
            panic!("{ctx}: {u:?} after terminal {first} for {id}");
        }
        if is_terminal(u) {
            ended.insert(id.to_string(), format!("{u:?}"));
        }
    }
}

/// Block the worker inside `sink.emit` on the first update that matches `pick` (before the sink
/// stores it). Returns (reached, release).
fn block_sink_on(rig: &Rig, pick: fn(&Update) -> bool) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (in_tx, in_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let once = Arc::new(AtomicUsize::new(0));
    let in_tx = Mutex::new(in_tx);
    let go_rx = Mutex::new(go_rx);
    *rig.sink.hook.lock().unwrap() = Some(Arc::new(move |u: &Update| {
        if pick(u) && once.fetch_add(1, Ordering::SeqCst) == 0 {
            in_tx.lock().unwrap().send(()).unwrap();
            go_rx.lock().unwrap().recv().unwrap();
        }
    }));
    (in_rx, go_tx)
}

fn wait_until(what: impl Fn() -> bool, max_ms: u64) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed().as_millis() < u128::from(max_ms) {
        if what() {
            return true;
        }
        thread::sleep(std::time::Duration::from_millis(2));
    }
    what()
}

// The CI interleaving: the worker passed its token check and is delivering a Delta when a cancel
// on another thread ends the request. The Delta must reach the sink BEFORE Cancelled, never after.
#[test]
fn delta_in_flight_never_lands_after_cancelled() {
    let rig = Rig::new();
    rig.providers.push(engine::fakes::Script::Events(vec![
        Event::Delta { text: "a".into() },
        Event::Delta { text: "b".into() },
        Event::Done,
    ]));
    let (reached, release) = block_sink_on(&rig, |u| matches!(u, Update::Stream { event: Event::Delta { .. }, .. }));
    let e = rig.engine.clone();
    let worker = thread::spawn(move || e.trigger(Trigger::new("r1")).unwrap());
    reached.recv().unwrap();
    let e = rig.engine.clone();
    let canceller = thread::spawn(move || e.cancel("r1"));
    assert!(wait_until(|| rig.engine.status().open_request.is_none(), 5000), "cancel never ran");
    // Old code: the canceller delivers Cancelled at once. Give it the chance to.
    wait_until(|| rig.sink.all().iter().any(|u| matches!(u, Update::Cancelled { .. })), 200);
    release.send(()).unwrap();
    assert!(canceller.join().unwrap(), "cancel hit the open request");
    assert_eq!(worker.join().unwrap(), Outcome::Cancelled);
    let all = rig.sink.all();
    check_one_terminal_per_id(&all, "delta in flight");
    assert_eq!(all.iter().filter(|u| matches!(u, Update::Cancelled { .. })).count(), 1, "{all:?}");
}

// Cancel from the sink at the moment Done arrives: the request already ended with Done, so the
// cancel is a no-op. No Cancelled after Done, and the session (the answer) stays.
#[test]
fn cancel_at_done_from_the_sink_is_a_no_op() {
    let rig = Rig::new();
    let engine = rig.engine.clone();
    let hit = Arc::new(Mutex::new(None));
    let hit2 = hit.clone();
    *rig.sink.hook.lock().unwrap() = Some(Arc::new(move |u: &Update| {
        if matches!(u, Update::Stream { event: Event::Done, .. }) {
            *hit2.lock().unwrap() = Some(engine.cancel("r1"));
        }
    }));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Streamed);
    assert_eq!(*hit.lock().unwrap(), Some(false), "cancel after Done found an open request");
    let all = rig.sink.all();
    check_one_terminal_per_id(&all, "cancel at done (sink)");
    let st = rig.engine.status();
    assert!(st.open_request.is_none());
    assert!(st.has_session, "the answered session was dropped by a no-op cancel");
}

// Cancel on another thread while Done is being delivered: same rule, one terminal only.
#[test]
fn cancel_racing_done_delivery_gives_one_terminal() {
    let rig = Rig::new();
    let (reached, release) = block_sink_on(&rig, |u| matches!(u, Update::Stream { event: Event::Done, .. }));
    let e = rig.engine.clone();
    let worker = thread::spawn(move || e.trigger(Trigger::new("r1")).unwrap());
    reached.recv().unwrap();
    let hit = rig.engine.cancel("r1");
    release.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), Outcome::Streamed);
    assert!(!hit, "cancel after Done found an open request");
    check_one_terminal_per_id(&rig.sink.all(), "cancel racing done");
    assert!(rig.engine.status().has_session);
}

// Cancel after the provider sent Done but before the engine handled it: Cancelled wins, no Done.
#[test]
fn cancel_just_before_done_gives_cancelled_and_no_done() {
    let rig = Rig::new();
    let engine = rig.engine.clone();
    rig.providers.push(engine::fakes::Script::EventsWithHook(
        vec![Event::Delta { text: "a".into() }, Event::Done],
        Arc::new(move |i| {
            if i == 1 {
                engine.cancel("r1");
            }
        }),
    ));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Cancelled);
    let all = rig.sink.all();
    check_one_terminal_per_id(&all, "cancel before done");
    assert!(!all.iter().any(|u| matches!(u, Update::Stream { event: Event::Done, .. })), "{all:?}");
    assert_eq!(all.iter().filter(|u| matches!(u, Update::Cancelled { .. })).count(), 1);
    assert_eq!(rig.engine.status(), EngineStatus::default());
}
