//! Review round 2: Stop keeps the session, Retry and the one-answer switches never capture again,
//! the context tap follows the engine, delete wipes everything, pause is honoured everywhere.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use appcore::testkit::Rig;
use contracts::Event;
use engine::fakes::{answer, Script};
use serde_json::{json, Value};
use shell::menu::MenuAction;
use shell::{ShellEvent, ShellEvents};

fn ok(rig: &Rig, cmd: &str, args: Value) -> Value {
    rig.app.invoke(cmd, args).unwrap_or_else(|e| panic!("{cmd} failed: {e:?}"))
}
fn menu_explain(rig: &Rig) {
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    rig.settle();
}
/// A stream of three words that parks at word `at` until `go` is sent.
fn parked_stream(at: usize) -> (Script, Receiver<()>, Sender<()>) {
    let (reached_tx, reached_rx) = channel::<()>();
    let (go_tx, go_rx) = channel::<()>();
    let go = Arc::new(Mutex::new(go_rx));
    let reached = Mutex::new(reached_tx);
    let hook: Arc<dyn Fn(usize) + Send + Sync> = Arc::new(move |i| {
        if i == at {
            let _ = reached.lock().unwrap().send(());
            let _ = go.lock().unwrap().recv_timeout(std::time::Duration::from_secs(10));
        }
    });
    let events = vec![
        Event::Delta { text: "one ".into() },
        Event::Delta { text: "two ".into() },
        Event::Delta { text: "three".into() },
        Event::Done,
    ];
    (Script::EventsWithHook(events, hook), reached_rx, go_tx)
}
fn last_stream_type(rig: &Rig) -> String {
    let evs = rig.emitter.named("popup://stream");
    evs.last().map(|e| e["event"]["type"].as_str().unwrap_or("?").to_string()).unwrap_or_default()
}
fn start_parked(rig: &Rig, at: usize) -> Sender<()> {
    let (script, reached, go) = parked_stream(at);
    rig.providers.push(script);
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    reached.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    rig.settle_emitter();
    go
}

// ---------------------------------------------------------------- HIGH 4: Stop keeps the session

#[test]
fn stop_then_more_and_follow_up_work() {
    let rig = Rig::new();
    let go = start_parked(&rig, 1);
    rig.providers.push(answer(&["next"]));
    rig.providers.push(answer(&["next2"]));
    rig.app.popup_stop();
    go.send(()).unwrap();
    rig.settle();
    assert_eq!(last_stream_type(&rig), "error", "the stopped turn ends with the cancelled error");
    ok(&rig, "popup_more", Value::Null);
    rig.settle();
    assert_eq!(last_stream_type(&rig), "done", "More after Stop answers");
    ok(&rig, "popup_follow_up", json!({"text": "why", "attachment_ids": []}));
    rig.settle();
    assert_eq!(last_stream_type(&rig), "done", "a question after Stop answers");
    assert_eq!(rig.capturer.captures(), 1);
}

#[test]
fn more_while_streaming_deepens_the_answer() {
    let rig = Rig::new();
    let go = start_parked(&rig, 1);
    rig.providers.push(answer(&["next"]));
    ok(&rig, "popup_more", Value::Null);
    go.send(()).unwrap();
    rig.settle();
    assert_eq!(last_stream_type(&rig), "done", "{:?}", rig.emitter.named("popup://stream"));
    let turns = rig.emitter.named("popup://turn");
    assert_eq!(turns.last().unwrap()["stage"], "more");
    assert_eq!(rig.capturer.captures(), 1);
}

#[test]
fn stop_emits_one_terminal_per_turn() {
    let rig = Rig::new();
    let go = start_parked(&rig, 1);
    rig.app.popup_stop();
    go.send(()).unwrap();
    rig.settle();
    let terminals = rig
        .emitter
        .named("popup://stream")
        .iter()
        .filter(|e| matches!(e["event"]["type"].as_str(), Some("done") | Some("error")))
        .count();
    assert_eq!(terminals, 1);
}

// ---------------------------------------------------------------- HIGH 3: no recapture of our own popup

#[test]
fn retry_does_not_capture_the_foreground_window_again() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    rig.providers.push(answer(&["b"]));
    menu_explain(&rig);
    assert_eq!(rig.capturer.captures(), 1);
    // The popup has focus now: the foreground window is the app itself.
    rig.capturer.set_window("ownapp.exe", "popup", None);
    ok(&rig, "popup_retry", Value::Null);
    rig.settle();
    assert_eq!(rig.capturer.captures(), 1, "retry reuses the held capture");
    assert_eq!(rig.providers.calls(), 2);
    assert_eq!(last_stream_type(&rig), "done");
    // Same text went out both times.
    assert_eq!(rig.providers.request(0).turns[0].text, rig.providers.request(1).turns[0].text);
}

#[test]
fn set_language_and_set_level_do_not_capture_again() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    rig.providers.push(answer(&["b"]));
    rig.providers.push(answer(&["c"]));
    menu_explain(&rig);
    rig.capturer.set_window("ownapp.exe", "popup", None);
    ok(&rig, "popup_set_language", json!({"code": "he"}));
    rig.settle();
    ok(&rig, "popup_set_level", json!({"level": "university"}));
    rig.settle();
    assert_eq!(rig.capturer.captures(), 1);
    assert_eq!(rig.providers.calls(), 3);
    assert_ne!(rig.providers.request(0).system, rig.providers.request(1).system, "language reached the prompt");
    assert_ne!(rig.providers.request(1).system, rig.providers.request(2).system, "level reached the prompt");
    // The settings file is untouched by a one-answer switch.
    let s = settings::load(rig.dir.path()).unwrap().settings;
    assert_eq!(s.level, contracts::Settings::default().level);
}

#[test]
fn level_switch_is_per_request_not_a_global_flag() {
    // A level armed for one request must not leak into the next trigger.
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    rig.providers.push(answer(&["b"]));
    rig.providers.push(answer(&["c"]));
    menu_explain(&rig);
    ok(&rig, "popup_set_level", json!({"level": "university"}));
    rig.settle();
    menu_explain(&rig);
    assert_eq!(rig.providers.request(0).system, rig.providers.request(2).system, "the next trigger uses the saved level");
}

#[test]
fn retry_after_a_failed_first_request_with_nothing_held_recaptures_the_old_way() {
    // No capture is held after a failure of the first request; retry then triggers again.
    let rig = Rig::new();
    rig.providers.push(Script::Fail(contracts::ProviderError::Server { status: 500 }));
    rig.providers.push(answer(&["ok"]));
    menu_explain(&rig);
    assert_eq!(last_stream_type(&rig), "error");
    ok(&rig, "popup_retry", Value::Null);
    rig.settle();
    assert_eq!(last_stream_type(&rig), "done");
}

// ---------------------------------------------------------------- MEDIUM 7: pause

#[test]
fn paused_retry_with_a_held_capture_still_answers_and_never_hangs() {
    // Retry from the held capture reads no screen, so pause does not matter; what must not happen
    // is a stopped stream with no new answer (the UI would wait forever).
    let rig = Rig::new();
    let go = start_parked(&rig, 1);
    rig.providers.push(answer(&["again"]));
    ok(&rig, "capture_paused_set", json!({"paused": true}));
    ok(&rig, "popup_retry", Value::Null);
    go.send(()).unwrap();
    rig.settle();
    assert_eq!(last_stream_type(&rig), "done");
    assert_eq!(rig.capturer.captures(), 1);
}

#[test]
fn paused_retry_without_a_held_capture_is_refused_and_stops_nothing() {
    // No key: the request fails before any capture, so there is no session. Retry would have to
    // capture again, and the app is paused.
    let rig = Rig::new();
    {
        use secrets::{SecretKey, SecretStore};
        rig.secrets.delete(&SecretKey::new(contracts::ProviderId::Anthropic, "api_key").unwrap()).unwrap();
    }
    menu_explain(&rig);
    ok(&rig, "capture_paused_set", json!({"paused": true}));
    let before = rig.emitter.all().len();
    let e = rig.app.popup_retry().unwrap_err();
    assert_eq!(e.code, "capture_paused");
    rig.settle();
    assert_eq!(rig.emitter.all().len(), before, "refusing is silent: nothing cancelled, nothing emitted");
    assert_eq!(rig.capturer.captures(), 0);
}

// ---------------------------------------------------------------- MEDIUM 5: the tap

#[test]
fn cancelled_preview_leaves_nothing_in_the_tap() {
    let rig = Rig::new();
    let mut s = settings::load(rig.dir.path()).unwrap().settings;
    s.preview_before_send = true;
    settings::save(rig.dir.path(), &s).unwrap();
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    rig.settle();
    let p = ok(&rig, "preview_get", Value::Null);
    let rid = p["request_id"].as_str().unwrap().to_string();
    ok(&rig, "preview_decide", json!({"request_id": rid, "decision": "cancel", "variant": "A"}));
    rig.settle();
    assert!(rig.app.popup_get_sent_image("att-1").is_none());
}

#[test]
fn failed_first_request_leaves_nothing_in_the_tap() {
    let rig = Rig::new();
    rig.providers.push(Script::Fail(contracts::ProviderError::Auth));
    menu_explain(&rig);
    assert!(rig.app.popup_get_sent_image("att-1").is_none());
}

#[test]
fn popup_close_clears_the_tap() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    assert!(rig.app.popup_get_sent_image("att-1").is_some(), "visible while the popup is open");
    ok(&rig, "popup_close", Value::Null);
    assert!(rig.app.popup_get_sent_image("att-1").is_none());
}

#[test]
fn stopped_answer_keeps_its_screenshot_for_more() {
    let rig = Rig::new();
    let go = start_parked(&rig, 1);
    rig.app.popup_stop();
    go.send(()).unwrap();
    rig.settle();
    assert!(rig.app.popup_get_sent_image("att-1").is_some(), "the session is alive, so is its view");
}

#[test]
fn a_late_capture_of_an_old_request_does_not_overwrite_the_new_one() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    let before = rig.app.popup_get_sent_image("att-1");
    assert!(before.is_some());
    // A new trigger: its own capture replaces the view; ids move on.
    rig.providers.push(answer(&["b"]));
    menu_explain(&rig);
    assert!(rig.app.popup_get_sent_image("att-1").is_none(), "old id is gone");
    assert!(rig.app.popup_get_sent_image("att-2").is_some());
}

// ---------------------------------------------------------------- MEDIUM 6: delete everything

#[test]
fn delete_everything_hides_windows_clears_the_primer_and_removes_leftovers() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    std::fs::write(rig.dir.path().join("window-state.json"), b"{}").unwrap();
    std::fs::write(rig.dir.path().join("last-update"), b"2026-12-01").unwrap();
    let cleared = rig.primer.cleared.load(Ordering::SeqCst);
    ok(&rig, "delete_everything", Value::Null);
    let calls = rig.host.calls();
    assert!(calls.iter().filter(|c| *c == "hide_popup").count() >= 1, "{calls:?}");
    assert!(calls.iter().filter(|c| *c == "hide_preview").count() >= 1, "{calls:?}");
    assert!(rig.primer.cleared.load(Ordering::SeqCst) > cleared, "the primed selection is dropped");
    let left: Vec<String> =
        std::fs::read_dir(rig.dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|n| n == "window-state.json" || n == "last-update"), "left: {left:?}");
    assert!(rig.app.popup_get_context().is_none());
    assert!(rig.app.popup_get_sent_image("att-1").is_none());
}

#[test]
fn delete_everything_removes_the_updater_files_and_defers_the_webview_profile() {
    let rig = Rig::new();
    let d = rig.dir.path();
    for f in ["updater-state.json", "pending-update.json", "revert-watchdog.json", "revert-watchdog.json.7.tmp"] {
        std::fs::write(d.join(f), b"{}").unwrap();
    }
    std::fs::create_dir_all(d.join("updates")).unwrap();
    std::fs::write(d.join("updates").join("update-1.2.0.exe"), vec![1u8; 128]).unwrap();
    std::fs::create_dir_all(d.join("EBWebView").join("Default")).unwrap();
    std::fs::write(d.join("EBWebView").join("Default").join("Cookies"), b"c").unwrap();
    std::fs::write(d.join("foreign.txt"), b"not ours").unwrap();
    ok(&rig, "delete_everything", Value::Null);
    let mut left: Vec<String> =
        std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["EBWebView", "foreign.txt", "wipe-pending.json"], "updater files gone, profile marked");
    // The next launch, before the webview: the profile goes, the foreign file stays, the marker is spent.
    let o = settings::run_pending_wipe(d, &appcore::owned_names(), std::time::Duration::ZERO, std::time::Duration::ZERO);
    assert_eq!(o.removed, vec!["EBWebView".to_string()]);
    let mut left: Vec<String> =
        std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["foreign.txt"]);
}

// ---------------------------------------------------------------- LOW items

#[test]
fn settings_save_pushes_the_theme_to_the_popup() {
    let rig = Rig::new();
    let mut s = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    s["appearance"] = json!("dark");
    s["glass"] = json!("off");
    ok(&rig, "settings_save", json!({"settings": s}));
    rig.settle();
    let pushes = rig.emitter.named("popup://appearance");
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0], json!({"appearance": "dark", "glass": "off", "no_glass": true}));
}

#[test]
fn a_worker_panic_stops_the_request_and_tells_the_popup() {
    let rig = Rig::new();
    *rig.capturer.on_capture.lock().unwrap() = Some(Box::new(|| panic!("capturer exploded")));
    menu_explain(&rig);
    assert!(rig.app.engine_status().open_request.is_none(), "no request left open");
    let evs = rig.emitter.named("popup://stream");
    assert_eq!(evs.last().unwrap()["event"]["type"], "error");
    // The app still works afterwards.
    *rig.capturer.on_capture.lock().unwrap_or_else(|p| p.into_inner()) = None;
    rig.providers.push(answer(&["fine"]));
    menu_explain(&rig);
    assert_eq!(last_stream_type(&rig), "done");
}

#[test]
fn many_triggers_never_evict_a_live_spec() {
    // 40 triggers in a row: each still gets its own session (the cap drops only the oldest spec).
    let rig = Rig::new();
    for _ in 0..40 {
        rig.providers.push(answer(&["x"]));
        menu_explain(&rig);
    }
    assert_eq!(rig.emitter.named("popup://context").len(), 40);
}

#[test]
fn open_link_accepts_only_plain_web_addresses() {
    let rig = Rig::new();
    for bad in [
        "file://host/x",
        "file:///etc/passwd",
        "ftp://example.com/a",
        "javascript:alert(1)",
        "data:text/html,hi",
        "mailto:a@b.c",
        "//example.com",
        "https:/example.com",
        "https://",
        "https://user:pw@example.com",
        "https://example.com/a b",
        "HTTP://example.com\u{0}",
    ] {
        assert!(rig.app.popup_open_link(bad).is_err(), "{bad:?} must be refused");
    }
    assert!(rig.app.popup_open_link("https://example.com/a?b=c#d").is_ok());
    assert!(rig.app.popup_open_link("http://example.com").is_ok());
    assert_eq!(rig.host.opened.lock().unwrap().len(), 2);
}

#[test]
fn stop_retry_stop_retry_never_stacks_the_old_answer() {
    use contracts::Role;
    let rig = Rig::new();
    rig.providers.push(answer(&["A1"]));
    menu_explain(&rig);
    // a retry of the finished answer, stopped midway
    let (script, reached, go) = parked_stream(1);
    rig.providers.push(script);
    ok(&rig, "popup_retry", Value::Null);
    reached.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    rig.settle_emitter();
    rig.app.popup_stop();
    go.send(()).unwrap();
    rig.settle();
    // and again
    rig.providers.push(answer(&["A2"]));
    ok(&rig, "popup_retry", Value::Null);
    rig.settle();
    assert_eq!(rig.capturer.captures(), 1, "no new capture");
    let n = rig.providers.calls();
    assert_eq!(n, 3);
    let assistants = |i: usize| rig.providers.request(i).turns.iter().filter(|t| t.role == Role::Assistant).count();
    assert_eq!(assistants(0), 0);
    assert_eq!(assistants(1), 0, "a retry replaces the answer, it does not quote it");
    assert_eq!(assistants(2), 0, "the second retry does not carry the first answer either");
    assert_eq!(rig.providers.request(1).turns.len(), rig.providers.request(2).turns.len());
}
