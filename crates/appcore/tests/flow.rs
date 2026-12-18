//! Full flows over the engine fakes: hotkey -> menu -> trigger -> updates reach the emitter in
//! order; cancel; close; gates; one-answer switches; the stream-after-terminal filter.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use appcore::testkit::Rig;
use appcore::wire::*;
use contracts::{Event, Level};
use engine::fakes::{answer, Script};
use engine::{CancelReason, Update};
use serde_json::{json, Value};
use shell::menu::MenuAction;
use shell::tray::TrayAction;
use shell::{HotkeyKind, ShellEvent, ShellEvents};

fn stream_events(rig: &Rig) -> Vec<StreamPush> {
    rig.emitter.named("popup://stream").into_iter().map(|v| serde_json::from_value(v).unwrap()).collect()
}

fn kinds(rig: &Rig) -> Vec<String> {
    rig.emitter
        .all()
        .into_iter()
        .map(|(_, n, j)| {
            if n == "popup://stream" {
                let v: Value = serde_json::from_str(&j).unwrap();
                format!("stream:{}", v["event"]["type"].as_str().unwrap())
            } else {
                n
            }
        })
        .collect()
}

fn menu_explain(rig: &Rig) {
    rig.app.on_event(ShellEvent::HotkeyPressed(HotkeyKind::Main));
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    rig.settle();
}

#[test]
fn hotkey_menu_trigger_updates_reach_the_emitter_in_order() {
    let rig = Rig::new();
    rig.providers.push(answer(&["שלום ", "עולם", "😀x"]));
    menu_explain(&rig);
    // shell side: selection primed BEFORE the menu opened, menu closed on choice
    assert_eq!(rig.primer.primed.load(std::sync::atomic::Ordering::SeqCst), 1);
    let calls = rig.host.calls();
    let pos = |s: &str| calls.iter().position(|c| c == s).unwrap_or_else(|| panic!("{s} missing in {calls:?}"));
    assert!(pos("show_menu") < pos("hide_menu") && pos("hide_menu") < pos("show_popup"), "{calls:?}");
    // UI side: context, then turn, then deltas, then done, then sent
    assert_eq!(
        kinds(&rig),
        ["popup://context", "popup://turn", "stream:delta", "stream:delta", "stream:delta", "stream:done", "popup://sent"]
    );
    let ev = stream_events(&rig);
    let turn = rig.emitter.named("popup://turn")[0].clone();
    assert_eq!(turn["stage"], "one");
    assert!(ev.iter().all(|e| e.turn_id == turn["turn_id"].as_str().unwrap()));
    // offsets are UTF-16 units: "שלום " = 5, "עולם" = 4 (not UTF-8 bytes 9 and 8)
    assert_eq!(ev[0].offset, Some(0));
    assert_eq!(ev[1].offset, Some(5));
    assert_eq!(ev[2].offset, Some(9));
    assert_eq!(ev[3].offset, None);
    let ctx = &rig.emitter.named("popup://context")[0];
    assert_eq!(ctx["source_text"], "selected words");
    assert_eq!(ctx["window_title"], "Notes");
    assert_eq!(ctx["level"], "highschool");
    assert_eq!(ctx["start_stage"], "one");
    let sent = &rig.emitter.named("popup://sent")[0];
    assert_eq!(sent["text"], "selected words");
    assert_eq!(sent["attachments"][0]["origin"], "screenshot");
    // all popup events went to the popup window
    assert!(rig.emitter.all().iter().all(|(w, _, _)| w == "popup"));
    assert_eq!(rig.providers.calls(), 1);
}

#[test]
fn context_on_first_paint_and_sent_image() {
    let rig = Rig::new();
    assert!(rig.app.popup_get_context().is_none(), "no session yet");
    rig.providers.push(answer(&["ok"]));
    menu_explain(&rig);
    let c = rig.app.popup_get_context().expect("session");
    assert_eq!(c.source_text.as_deref(), Some("selected words"));
    assert!(c.turn_id.is_none(), "turn is finished");
    let id = c.attachments[0].id.clone();
    let url = rig.app.popup_get_sent_image(&id).expect("image");
    assert!(url.starts_with("data:image/png;base64,") || url.starts_with("data:image/"), "{url}");
    assert!(rig.app.popup_get_sent_image("att-999").is_none());
}

/// A provider script that parks after event `at` until the test lets it go.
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

#[test]
fn buffered_text_for_a_turn_already_running() {
    let rig = Rig::new();
    let (script, reached, go) = parked_stream(1);
    rig.providers.push(script);
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    reached.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let c = rig.app.popup_get_context().expect("context while streaming");
    assert!(c.turn_id.is_some());
    // the hook of event 1 runs while the engine reads it, so only event 0 was emitted so far
    assert_eq!(c.buffered_text.as_deref(), Some("one "));
    go.send(()).unwrap();
    rig.settle();
}

#[test]
fn stop_cancels_once_and_nothing_follows() {
    let rig = Rig::new();
    let (script, reached, go) = parked_stream(1);
    rig.providers.push(script);
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    reached.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    rig.settle_emitter();
    rig.app.popup_stop();
    go.send(()).unwrap();
    rig.settle();
    let ev = stream_events(&rig);
    let last = ev.last().unwrap();
    assert_eq!(serde_json::to_value(&last.event).unwrap(), json!({"type": "error", "error": "cancelled"}));
    let n_terminal = ev.iter().filter(|e| !matches!(e.event, Event::Delta { .. })).count();
    assert_eq!(n_terminal, 1, "exactly one terminal event: {ev:?}");
    assert!(!kinds(&rig).contains(&"popup://sent".to_string()));
}

#[test]
fn stream_after_a_terminal_update_is_dropped() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    let before = rig.emitter.all().len();
    let id = rig.emitter.named("popup://turn")[0]["turn_id"].as_str().unwrap().to_string();
    // the late events the engine docs warn about
    rig.app.inject_update(Update::Stream { request_id: id.clone(), stage: contracts::Stage::One, event: Event::Delta { text: "late".into() } });
    rig.app.inject_update(Update::Cancelled { request_id: id.clone(), reason: CancelReason::User });
    rig.settle();
    assert_eq!(rig.emitter.all().len(), before, "nothing may follow done");
    assert_eq!(rig.app.dropped_after_terminal(), 1);
}

#[test]
fn stream_after_cancelled_is_dropped() {
    let rig = Rig::new();
    // a session exists with an open turn
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    rig.providers.push(answer(&["x"]));
    // a second request that is cancelled, then a stray stream update for it
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    rig.settle();
    let id = rig.emitter.named("popup://turn").last().unwrap()["turn_id"].as_str().unwrap().to_string();
    let other = "r-ghost";
    rig.app.inject_update(Update::Cancelled { request_id: other.into(), reason: CancelReason::User });
    rig.settle();
    let n = rig.emitter.all().len();
    rig.app.inject_update(Update::Stream { request_id: other.into(), stage: contracts::Stage::One, event: Event::Delta { text: "stray".into() } });
    rig.settle();
    assert_eq!(rig.emitter.all().len(), n);
    assert_eq!(rig.app.dropped_after_terminal(), 1);
    let _ = id;
}

#[test]
fn close_ends_the_session_and_hides_the_popup() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    assert!(rig.app.engine_status().has_session);
    rig.app.popup_close();
    assert!(!rig.app.engine_status().has_session);
    assert!(!rig.app.engine_status().has_capture);
    assert!(rig.app.popup_get_context().is_none());
    assert!(rig.host.calls().contains(&"hide_popup".to_string()));
    // nothing to deepen any more
    assert_eq!(rig.app.popup_more().unwrap_err().code, "no_session");
}

#[test]
fn more_and_follow_up_open_new_turns() {
    let rig = Rig::new();
    rig.providers.push(answer(&["first"]));
    rig.providers.push(answer(&["second"]));
    rig.providers.push(answer(&["third"]));
    menu_explain(&rig);
    rig.app.popup_more().unwrap();
    rig.settle();
    rig.app.popup_follow_up("why?".into(), vec![]).unwrap();
    rig.settle();
    let turns = rig.emitter.named("popup://turn");
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[1]["stage"], "more");
    assert_ne!(turns[0]["turn_id"], turns[1]["turn_id"]);
    assert_eq!(rig.providers.calls(), 3);
    // contract: follow-up with files is refused, empty text is refused
    assert_eq!(rig.app.popup_follow_up("x".into(), vec!["f1".into()]).unwrap_err().code, "followup_attachments_unsupported");
    assert_eq!(rig.app.popup_follow_up("  ".into(), vec![]).unwrap_err().code, "empty_question");
}

#[test]
fn level_switch_is_one_answer_and_never_saved() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    rig.providers.push(answer(&["b"]));
    menu_explain(&rig);
    rig.app.popup_set_level(Level::Professional).unwrap();
    rig.settle();
    // The held capture is answered again: same session, no second context, a second turn.
    assert_eq!(rig.emitter.named("popup://context").len(), 1);
    assert_eq!(rig.emitter.named("popup://turn").len(), 2);
    assert_eq!(rig.app.popup_get_context().unwrap().level, Level::Professional);
    let saved = settings::load(rig.dir.path()).unwrap().settings;
    assert_eq!(saved.level, Level::HighSchool, "the switch must not touch the file");
    // the next ordinary trigger is back on the saved level
    rig.providers.push(answer(&["c"]));
    menu_explain(&rig);
    assert_eq!(rig.emitter.named("popup://context")[1]["level"], "highschool");
}

#[test]
fn ask_each_time_language_flow() {
    let rig = Rig::new();
    let mut s = settings::load(rig.dir.path()).unwrap().settings;
    s.language_mode = contracts::LanguageMode::AskEachTime;
    settings::save(rig.dir.path(), &s).unwrap();
    menu_explain(&rig);
    let ctx = &rig.emitter.named("popup://context")[0];
    assert_eq!(ctx["awaiting_language"], true);
    assert_eq!(ctx["language_mode"], "ask_each_time");
    assert!(rig.emitter.named("popup://stream").is_empty(), "no error for a missing choice");
    assert_eq!(rig.providers.calls(), 0);
    assert_eq!(rig.app.popup_set_language("zz".into()).unwrap_err().code, "unknown_language");
    rig.providers.push(answer(&["שלום"]));
    rig.app.popup_set_language("he".into()).unwrap();
    rig.settle();
    assert_eq!(rig.providers.calls(), 1);
    assert!(rig.emitter.named("popup://stream").iter().any(|e| e["event"]["type"] == "done"));
}

#[test]
fn blocked_window_stops_before_capture() {
    let rig = Rig::new();
    rig.capturer.set_window("keepass.exe", "Vault", None);
    menu_explain(&rig);
    assert_eq!(rig.capturer.captures(), 0, "nothing may be read from a blocked window");
    let ev = stream_events(&rig);
    let e = serde_json::to_value(&ev[0].event).unwrap();
    assert_eq!(e["type"], "error");
    assert!(e["error"]["other"].as_str().unwrap().starts_with("blocked"));
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn failure_reaches_the_popup_as_a_typed_error() {
    let rig = Rig::new();
    rig.providers.push(Script::Fail(contracts::ProviderError::Auth));
    menu_explain(&rig);
    let ev = stream_events(&rig);
    assert_eq!(serde_json::to_value(&ev[0].event).unwrap(), json!({"type": "error", "error": "auth"}));
    // the error names the provider the request went to (the default settings use Anthropic)
    assert_eq!(ev[0].provider_name.as_deref(), Some("Claude (Anthropic)"));
    // no key at all: a fixed message in the UI language, never a provider body
    use secrets::SecretStore;
    rig.secrets.delete_all_for_app().unwrap();
    menu_explain(&rig);
    let ev = stream_events(&rig);
    let e = serde_json::to_value(&ev.last().unwrap().event).unwrap();
    assert!(e["error"]["other"].is_string(), "{e}");
}

#[test]
fn preview_gate_show_decide_and_expiry() {
    let rig = Rig::new();
    let mut s = settings::load(rig.dir.path()).unwrap().settings;
    s.preview_before_send = true;
    settings::save(rig.dir.path(), &s).unwrap();
    *rig.capturer.text.lock().unwrap() = Some("pay with card 4111 1111 1111 1111 now".into());
    rig.providers.push(answer(&["done"]));
    menu_explain(&rig);
    assert_eq!(rig.providers.calls(), 0, "nothing is sent before the user decides");
    assert!(rig.host.calls().contains(&"show_preview".to_string()));
    let shown = rig.emitter.named("preview_show");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["provider"]["id"], "anthropic");
    assert_eq!(shown[0]["image"]["origin"], "screenshot");
    let p = rig.app.preview_get().unwrap();
    assert_eq!(p.window_title, "Notes");
    assert!(rig.emitter.all().iter().all(|(w, n, _)| !(n.starts_with("popup://") && w != "popup")));
    assert!(rig.emitter.named("popup://context").is_empty(), "popup stays hidden while the preview waits");
    // a wrong id is refused, the right one sends
    assert_eq!(rig.app.preview_decide("nope".into(), PreviewDecision::Send, "a".into()).unwrap_err().code, "not_pending");
    rig.app.preview_decide(p.request_id.clone(), PreviewDecision::Send, "a".into()).unwrap();
    rig.settle();
    assert_eq!(rig.providers.calls(), 1);
    assert!(rig.host.calls().contains(&"hide_preview".to_string()));
    assert!(rig.app.preview_get().is_err());
    assert_eq!(rig.emitter.named("popup://sent").len(), 1);
}

#[test]
fn preview_cancel_and_expiry_send_nothing() {
    let rig = Rig::new();
    let mut s = settings::load(rig.dir.path()).unwrap().settings;
    s.preview_before_send = true;
    settings::save(rig.dir.path(), &s).unwrap();
    menu_explain(&rig);
    let p = rig.app.preview_get().unwrap();
    rig.app.preview_decide(p.request_id, PreviewDecision::Cancel, "a".into()).unwrap();
    rig.settle();
    assert_eq!(rig.providers.calls(), 0);
    // second request expires after the TTL; `tick` runs the sweep
    menu_explain(&rig);
    assert!(rig.app.preview_get().is_ok());
    rig.clock.advance_ms(engine::PREVIEW_TTL_MS + 1);
    rig.app.tick();
    rig.settle();
    assert!(rig.app.preview_get().is_err(), "expired request must clear the preview");
    assert!(rig.host.calls().iter().filter(|c| *c == "hide_preview").count() >= 2);
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn preview_set_always_writes_the_setting() {
    let rig = Rig::new();
    rig.app.preview_set_always(true).unwrap();
    assert!(settings::load(rig.dir.path()).unwrap().settings.preview_before_send);
    assert_eq!(rig.app.invoke("preview_set_always", json!({"value": false})).unwrap(), Value::Null);
    assert!(!settings::load(rig.dir.path()).unwrap().settings.preview_before_send);
}

#[test]
fn pause_blocks_triggers_and_tray_actions_route() {
    let rig = Rig::new();
    rig.app.on_event(ShellEvent::TrayAction(TrayAction::TogglePause));
    rig.settle();
    assert!(rig.app.capture_paused_get());
    rig.app.on_event(ShellEvent::HotkeyPressed(HotkeyKind::Main));
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    rig.settle();
    assert_eq!(rig.providers.calls(), 0);
    assert!(!rig.host.calls().contains(&"show_menu".to_string()));
    rig.app.on_event(ShellEvent::TrayAction(TrayAction::TogglePause));
    rig.app.on_event(ShellEvent::TrayAction(TrayAction::OpenSettings));
    rig.app.on_event(ShellEvent::TrayAction(TrayAction::Quit));
    rig.app.on_event(ShellEvent::HotkeyThreadDied);
    rig.app.on_event(ShellEvent::HotkeyPressed(HotkeyKind::Region));
    rig.app.on_event(ShellEvent::MenuDismissed);
    rig.settle();
    let c = rig.host.calls();
    for want in ["paused", "resumed", "open_settings", "quit", "hotkeys_died", "start_region_marking", "hide_menu"] {
        assert!(c.contains(&want.to_string()), "{want} missing in {c:?}");
    }
    assert!(rig.primer.cleared.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[test]
fn mark_region_then_region_selected_triggers() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    rig.app.menu_choose("mark_region").unwrap();
    rig.settle();
    assert!(rig.host.calls().contains(&"start_region_marking".to_string()));
    assert_eq!(rig.providers.calls(), 0);
    rig.app.region_selected(None);
    rig.settle();
    assert_eq!(rig.providers.calls(), 0, "a cancelled overlay triggers nothing");
    rig.app.region_selected(Some(contracts::Rect { x: 1, y: 2, width: 30, height: 40 }));
    rig.settle();
    assert_eq!(rig.providers.calls(), 1);
}

#[test]
fn quick_actions_reach_the_prompt() {
    let rig = Rig::new();
    for (wire, a) in [("translate", MenuAction::Translate), ("summarize", MenuAction::Summarize), ("draft_reply", MenuAction::DraftReply)] {
        rig.providers.push(answer(&["x"]));
        assert_eq!(MenuAction::from_wire(wire), Some(a));
        rig.app.menu_choose(wire).unwrap();
        rig.settle();
    }
    assert_eq!(rig.providers.calls(), 3);
    let s = rig.providers.request(0).turns[0].text.clone();
    let s2 = rig.providers.request(1).turns[0].text.clone();
    assert_ne!(s, s2, "translate and summarize must not share a prompt");
}

#[test]
fn no_debug_output_of_attachments_in_updates() {
    // The router never formats captured content: the emitted JSON holds no raw bytes of the screenshot.
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    menu_explain(&rig);
    for (_, n, j) in rig.emitter.all() {
        assert!(!j.contains("\"bytes\""), "{n}: {j}");
    }
}
