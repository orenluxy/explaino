use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use contracts::{
    Attachment, AttachmentKind, AttachmentOrigin, BlockAction, BlockRule, Event, HistoryMode, ProviderError,
    ProviderId, Role, Stage, UiLanguage,
};
use engine::fakes::{answer, Rig, Script};
use engine::*;

fn rule(p: &str, a: BlockAction) -> BlockRule {
    BlockRule { pattern: p.into(), action: a }
}

fn streams(rig: &Rig) -> Vec<(Stage, Event)> {
    rig.sink
        .all()
        .into_iter()
        .filter_map(|u| match u {
            Update::Stream { stage, event, .. } => Some((stage, event)),
            _ => None,
        })
        .collect()
}

fn text_of(events: &[(Stage, Event)], stage: Stage) -> String {
    events
        .iter()
        .filter(|(s, _)| *s == stage)
        .filter_map(|(_, e)| match e {
            Event::Delta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

// ------------------------------------------------------------ stages

#[test]
fn stage_1_2_3_then_follow_up_question() {
    let rig = Rig::new();
    rig.providers.push(answer(&["One ", "sentence."]));
    rig.providers.push(answer(&["More ", "detail."]));
    rig.providers.push(answer(&["Full ", "story."]));
    rig.providers.push(answer(&["Because."]));

    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Streamed);
    assert_eq!(rig.engine.follow_up("r2", FollowUp::Deepen).unwrap(), Outcome::Streamed);
    assert_eq!(rig.engine.follow_up("r3", FollowUp::Deepen).unwrap(), Outcome::Streamed);
    // Already at the last stage: rejected, no provider call.
    assert_eq!(rig.engine.follow_up("r4", FollowUp::Deepen), Err(Rejected::AlreadyFull));
    assert_eq!(rig.providers.calls(), 3);
    assert_eq!(rig.engine.follow_up("r5", FollowUp::Ask("why?".into())).unwrap(), Outcome::Streamed);

    let ev = streams(&rig);
    assert_eq!(text_of(&ev, Stage::One), "One sentence.");
    assert_eq!(text_of(&ev, Stage::More), "More detail.");
    // The typed question is answered at the current (last) stage.
    assert_eq!(text_of(&ev, Stage::Full), "Full story.Because.");
    // Each stage ends with Done, in order.
    let dones: Vec<Stage> = ev.iter().filter(|(_, e)| *e == Event::Done).map(|(s, _)| *s).collect();
    assert_eq!(dones, vec![Stage::One, Stage::More, Stage::Full, Stage::Full]);

    // Request 2 replays the first answer (previous = answers only), then asks to continue.
    let r2 = rig.providers.request(1);
    let roles: Vec<Role> = r2.turns.iter().map(|t| t.role).collect();
    assert_eq!(roles, vec![Role::User, Role::Assistant, Role::User]);
    assert!(r2.turns[1].text.contains("One sentence."));
    // Request 4 (the typed question) carries both earlier answers and the question last.
    let r4 = rig.providers.request(3);
    assert_eq!(r4.turns.last().unwrap().role, Role::User);
    assert!(r4.turns.last().unwrap().text.contains("why?"));
    assert!(r4.turns.iter().filter(|t| t.role == Role::Assistant).count() == 3);
    // The screenshot travels with every request (stateless rebuild) and is the last-turn attachment.
    assert_eq!(r4.attachments.len(), 1);
    assert_eq!(r4.attachments[0].bytes.len(), 64);
    // Strict alternation holds for every request.
    for i in 0..4 {
        let r = rig.providers.request(i);
        for w in r.turns.windows(2) {
            assert_ne!(w[0].role, w[1].role, "request {i} breaks alternation");
        }
    }
}

#[test]
fn depth_start_more_begins_at_stage_two() {
    let rig = Rig::new();
    rig.settings.update(|s| s.depth_start = Stage::More);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Streamed);
    assert!(streams(&rig).iter().all(|(s, _)| *s == Stage::More));
    assert_eq!(rig.engine.follow_up("r2", FollowUp::Deepen).unwrap(), Outcome::Streamed);
    assert_eq!(rig.engine.follow_up("r3", FollowUp::Deepen), Err(Rejected::AlreadyFull));
}

#[test]
fn initial_question_is_kept_for_follow_ups() {
    let rig = Rig::new();
    let mut t = Trigger::new("r1");
    t.question = Some("is this a scam?".into());
    rig.engine.trigger(t).unwrap();
    rig.engine.follow_up("r2", FollowUp::Deepen).unwrap();
    let r2 = rig.providers.request(1);
    let joined: String = r2.turns.iter().map(|t| t.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(joined.contains("is this a scam?"), "the first question must survive into follow-ups");
}

// ------------------------------------------------------------ blocked window

#[test]
fn blocked_window_sends_nothing() {
    let rig = Rig::new();
    rig.settings.update(|s| s.block_rules = vec![rule("notepad.exe", BlockAction::Never)]);
    let out = rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(out, Outcome::Blocked);
    assert_eq!(rig.providers.calls(), 0, "provider must get zero calls");
    assert_eq!(rig.providers.build_calls.load(Ordering::SeqCst), 0);
    assert_eq!(rig.capturer.captures(), 0, "no pixel or text may be read");
    assert!(rig.sink.all().iter().any(|u| matches!(u, Update::Blocked { .. })));
    assert!(!rig.engine.status().has_capture);
    assert!(rig.engine.status().open_request.is_none());
}

#[test]
fn default_blocklist_blocks_a_password_manager() {
    let rig = Rig::new();
    rig.capturer.set_window("KeePass.exe", "Database", None);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Blocked);
    assert_eq!(rig.providers.calls(), 0);
    assert_eq!(rig.capturer.captures(), 0);
}

#[test]
fn ask_first_reads_nothing_until_the_user_agrees() {
    let rig = Rig::new();
    rig.settings.update(|s| s.block_rules = vec![rule("notepad.exe", BlockAction::AskFirst)]);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::AwaitingDecision);
    assert_eq!(rig.capturer.captures(), 0, "nothing captured before consent");
    assert!(rig.sink.all().iter().any(|u| matches!(
        u,
        Update::AwaitingDecision { gate: Gate::AskFirst, content: None, .. }
    )));
    assert_eq!(rig.engine.decide("r1", Decision::Send).unwrap(), Outcome::Streamed);
    assert_eq!(rig.capturer.captures(), 1);
    assert_eq!(rig.providers.calls(), 1);
}

#[test]
fn ask_first_declined_captures_nothing() {
    let rig = Rig::new();
    rig.settings.update(|s| s.block_rules = vec![rule("notepad.exe", BlockAction::AskFirst)]);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(rig.engine.decide("r1", Decision::Cancel).unwrap(), Outcome::Cancelled);
    assert_eq!(rig.capturer.captures(), 0);
    assert_eq!(rig.providers.calls(), 0);
}

// ------------------------------------------------------------ cancel

#[test]
fn cancel_mid_stream_drops_the_stream_and_the_capture() {
    let rig = Rig::new();
    let engine = rig.engine.clone();
    let hook: Arc<dyn Fn(usize) + Send + Sync> = Arc::new(move |i| {
        if i == 1 {
            engine.cancel("r1");
        }
    });
    rig.providers.push(Script::EventsWithHook(
        vec![
            Event::Delta { text: "a".into() },
            Event::Delta { text: "b".into() },
            Event::Delta { text: "c".into() },
            Event::Done,
        ],
        hook,
    ));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Cancelled);
    assert_eq!(rig.providers.streams_dropped.load(Ordering::SeqCst), 1, "stream dropped = connection closed");
    let ev = streams(&rig);
    assert!(!ev.iter().any(|(_, e)| *e == Event::Done), "no Done after a cancel");
    assert!(ev.len() <= 1, "no delta after the cancel point");
    let st = rig.engine.status();
    assert!(!st.has_capture && !st.has_session && st.open_request.is_none());
    assert!(rig.sink.all().iter().any(|u| matches!(u, Update::Cancelled { reason: CancelReason::User, .. })));
    assert!(rig.history.saved.lock().unwrap().is_empty());
}

#[test]
fn cancel_during_capture_never_reaches_the_provider() {
    let rig = Rig::new();
    let engine = rig.engine.clone();
    *rig.capturer.on_capture.lock().unwrap() = Some(Box::new(move || {
        engine.cancel_current();
    }));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Cancelled);
    assert_eq!(rig.providers.calls(), 0);
    assert!(!rig.engine.status().has_capture);
}

#[test]
fn cancel_while_parked_wipes_and_emits_once() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert!(rig.engine.status().has_capture);
    assert!(rig.engine.cancel("r1"));
    assert!(!rig.engine.status().has_capture);
    let n = rig.sink.all().iter().filter(|u| matches!(u, Update::Cancelled { .. })).count();
    assert_eq!(n, 1);
    assert_eq!(rig.engine.decide("r1", Decision::Send), Err(Rejected::NotPending));
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn cancel_of_an_unknown_id_does_nothing() {
    let rig = Rig::new();
    assert!(!rig.engine.cancel("nope"));
}

// ------------------------------------------------------------ preview gate

#[test]
fn preview_gate_cancel_sends_nothing() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::AwaitingDecision);
    assert_eq!(rig.providers.calls(), 0, "nothing sent while waiting");
    assert_eq!(rig.engine.decide("r1", Decision::Cancel).unwrap(), Outcome::Cancelled);
    assert_eq!(rig.providers.calls(), 0);
    assert!(!rig.engine.status().has_capture);
}

#[test]
fn preview_gate_shows_exact_content_then_sends() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    let shown = rig.sink.all().into_iter().find_map(|u| match u {
        Update::AwaitingDecision { content: Some(c), gate: Gate::Preview, .. } => Some(c),
        _ => None,
    });
    let shown = shown.expect("preview content");
    assert_eq!(shown.bundle.text.as_deref(), Some("selected words"));
    assert_eq!(shown.bundle.attachments.len(), 1);
    assert_eq!(rig.engine.pending_attachment("r1", 0).unwrap().len(), 64);
    assert_eq!(rig.engine.decide("r1", Decision::Send).unwrap(), Outcome::Streamed);
    assert_eq!(rig.providers.calls(), 1);
    // What was previewed is what was sent.
    assert_eq!(rig.providers.request(0).attachments[0].bytes, vec![7u8; 64]);
}

#[test]
fn preview_off_by_default_streams_without_a_gate() {
    let rig = Rig::new();
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Streamed);
    assert!(!rig.sink.all().iter().any(|u| matches!(u, Update::AwaitingDecision { .. })));
}

#[test]
fn replaced_request_gets_cancelled_and_cannot_be_sent() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    assert_eq!(rig.engine.trigger(Trigger::new("a")).unwrap(), Outcome::AwaitingDecision);
    assert_eq!(rig.engine.trigger(Trigger::new("b")).unwrap(), Outcome::AwaitingDecision);
    assert!(rig
        .sink
        .all()
        .iter()
        .any(|u| matches!(u, Update::Cancelled { request_id, reason: CancelReason::Replaced } if request_id == "a")));
    let st = rig.engine.status();
    assert_eq!(st.awaiting_decision.as_deref(), Some("b"), "exactly one open preview");
    assert_eq!(rig.engine.decide("a", Decision::Send), Err(Rejected::NotPending));
    assert_eq!(rig.providers.calls(), 0);
    assert_eq!(rig.engine.decide("b", Decision::Send).unwrap(), Outcome::Streamed);
    assert_eq!(rig.providers.calls(), 1);
}

#[test]
fn a_new_trigger_cancels_a_running_stream() {
    let rig = Rig::new();
    let (reached_tx, reached_rx) = mpsc::channel::<()>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let reached_tx = Mutex::new(reached_tx);
    let go_rx = Mutex::new(go_rx);
    let hook: Arc<dyn Fn(usize) + Send + Sync> = Arc::new(move |i| {
        if i == 0 {
            reached_tx.lock().unwrap().send(()).unwrap();
            go_rx.lock().unwrap().recv().unwrap();
        }
    });
    rig.providers.push(Script::EventsWithHook(
        vec![Event::Delta { text: "x".into() }, Event::Delta { text: "y".into() }, Event::Done],
        hook,
    ));
    let engine = rig.engine.clone();
    let h = thread::spawn(move || engine.trigger(Trigger::new("a")).unwrap());
    reached_rx.recv().unwrap();
    // "a" is blocked inside its stream. A newer trigger takes over.
    assert_eq!(rig.engine.trigger(Trigger::new("b")).unwrap(), Outcome::Streamed);
    go_tx.send(()).unwrap();
    assert_eq!(h.join().unwrap(), Outcome::Cancelled);
    assert!(rig
        .sink
        .all()
        .iter()
        .any(|u| matches!(u, Update::Cancelled { request_id, reason: CancelReason::Replaced } if request_id == "a")));
    // The session now belongs to "b" only.
    assert_eq!(rig.engine.status().open_request, None);
    assert!(rig.engine.status().has_session);
}

// ------------------------------------------------------------ no double send

#[test]
fn deciding_send_twice_sends_once() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(rig.engine.decide("r1", Decision::Send).unwrap(), Outcome::Streamed);
    assert_eq!(rig.engine.decide("r1", Decision::Send), Err(Rejected::NotPending));
    assert_eq!(rig.providers.calls(), 1);
}

#[test]
fn send_after_a_declined_request_is_rejected() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.engine.decide("r1", Decision::Cancel).unwrap();
    assert_eq!(rig.engine.decide("r1", Decision::Send), Err(Rejected::NotPending));
    // A retried trigger with the same id is a duplicate, not a second send.
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).err(), Some(Rejected::Duplicate));
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn a_failed_send_cannot_be_retried_under_the_same_id() {
    let rig = Rig::new();
    rig.providers.push(Script::Fail(ProviderError::Server { status: 503 }));
    assert_eq!(
        rig.engine.trigger(Trigger::new("r1")).unwrap(),
        Outcome::Failed(UserError::ProviderDown { status: 503 })
    );
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).err(), Some(Rejected::Duplicate));
    assert_eq!(rig.providers.calls(), 1);
    // A new id works.
    assert_eq!(rig.engine.trigger(Trigger::new("r2")).unwrap(), Outcome::Streamed);
}

// ------------------------------------------------------------ keep nothing

fn full_conversation(rig: &Rig) {
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.engine.follow_up("r2", FollowUp::Deepen).unwrap();
}

#[test]
fn history_off_persists_nothing() {
    for mode in [HistoryMode::Off, HistoryMode::KeepNothing] {
        let rig = Rig::new();
        rig.settings.update(|s| s.history_mode = mode);
        full_conversation(&rig);
        rig.engine.close_session();
        assert!(rig.history.saved.lock().unwrap().is_empty(), "{mode:?} must not persist");
        assert!(!rig.engine.status().has_capture, "capture dropped on close");
    }
}

#[test]
fn encrypted_history_saves_turns_only_when_the_conversation_ends() {
    let rig = Rig::new();
    rig.settings.update(|s| s.history_mode = HistoryMode::Encrypted);
    rig.providers.push(answer(&["first"]));
    rig.providers.push(answer(&["second"]));
    full_conversation(&rig);
    assert!(rig.history.saved.lock().unwrap().is_empty(), "not saved mid-conversation");
    rig.engine.close_session();
    let saved = rig.history.saved.lock().unwrap();
    assert_eq!(saved.len(), 1);
    let texts: Vec<&str> = saved[0].turns.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(texts, vec!["first", "second"]);
    assert!(!format!("{:?}", saved[0]).contains("first"), "Debug of a record shows no text");
}

#[test]
fn history_mode_is_read_at_save_time() {
    let rig = Rig::new();
    rig.settings.update(|s| s.history_mode = HistoryMode::Encrypted);
    full_conversation(&rig);
    rig.settings.update(|s| s.history_mode = HistoryMode::Off);
    rig.engine.close_session();
    assert!(rig.history.saved.lock().unwrap().is_empty());
}

#[test]
fn history_failure_is_a_notice_not_a_crash() {
    let rig = Rig::new();
    rig.settings.update(|s| s.history_mode = HistoryMode::Encrypted);
    *rig.history.fail.lock().unwrap() = true;
    full_conversation(&rig);
    rig.engine.close_session();
    assert!(rig.sink.all().contains(&Update::Notice(Notice::HistorySaveFailed)));
}

#[test]
fn cancel_ends_the_session_and_drops_the_capture() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert!(rig.engine.status().has_capture, "kept for follow-ups after a good stream");
    rig.engine.close_session();
    let st = rig.engine.status();
    assert!(!st.has_capture && !st.has_session);
    assert_eq!(rig.engine.follow_up("r2", FollowUp::Deepen), Err(Rejected::NoSession));
}

#[test]
fn failed_first_request_drops_the_capture() {
    let rig = Rig::new();
    rig.providers.push(Script::Events(vec![Event::Error { error: ProviderError::Network("x".into()) }]));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::Offline));
    assert!(!rig.engine.status().has_capture);
}

#[test]
fn failed_follow_up_keeps_the_session_for_a_retry() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.providers.push(Script::Fail(ProviderError::Server { status: 500 }));
    assert!(matches!(rig.engine.follow_up("r2", FollowUp::Deepen).unwrap(), Outcome::Failed(_)));
    assert!(rig.engine.status().has_capture);
    assert_eq!(rig.engine.follow_up("r3", FollowUp::Deepen).unwrap(), Outcome::Streamed);
    // The failed deepen did not advance the stage: r3 is stage two again.
    assert_eq!(rig.providers.request(2).turns.len(), rig.providers.request(1).turns.len());
}

#[test]
fn idle_session_expires_and_wipes() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.clock.advance_ms(SESSION_IDLE_MS + 1);
    rig.engine.sweep_now();
    assert!(!rig.engine.status().has_capture);
}

#[test]
fn unanswered_gate_expires() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.clock.advance_ms(PREVIEW_TTL_MS + 1);
    assert_eq!(rig.engine.decide("r1", Decision::Send), Err(Rejected::NotPending));
    assert!(rig
        .sink
        .all()
        .iter()
        .any(|u| matches!(u, Update::Cancelled { reason: CancelReason::Expired, .. })));
    assert_eq!(rig.providers.calls(), 0);
}

// ------------------------------------------------------------ privacy gate (D14)

#[test]
fn low_privacy_provider_asks_once_per_session() {
    let rig = Rig::new();
    rig.settings.update(|s| s.provider = Some(ProviderId::DeepSeek));
    {
        use secrets::{SecretKey, SecretStore};
        rig.secrets
            .set(&SecretKey::new(ProviderId::DeepSeek, "api_key").unwrap(), &secrets::SecretString::new("k"))
            .unwrap();
    }
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::AwaitingDecision);
    assert!(rig.sink.all().iter().any(|u| matches!(
        u,
        Update::AwaitingDecision { gate: Gate::LowPrivacy, low_privacy: true, .. }
    )));
    assert_eq!(rig.providers.calls(), 0);
    assert_eq!(rig.engine.decide("r1", Decision::Send).unwrap(), Outcome::Streamed);
    // Second request in the same app session: no gate.
    assert_eq!(rig.engine.trigger(Trigger::new("r2")).unwrap(), Outcome::Streamed);
}

#[test]
fn low_privacy_confirmation_can_be_switched_off() {
    let rig = Rig::new();
    rig.settings.update(|s| {
        s.provider = Some(ProviderId::DeepSeek);
        s.confirm_low_privacy = false;
    });
    {
        use secrets::{SecretKey, SecretStore};
        rig.secrets
            .set(&SecretKey::new(ProviderId::DeepSeek, "api_key").unwrap(), &secrets::SecretString::new("k"))
            .unwrap();
    }
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Streamed);
}

// ------------------------------------------------------------ errors

#[test]
fn no_key_fails_before_any_capture() {
    let rig = Rig::new();
    rig.settings.update(|s| s.provider = Some(ProviderId::OpenAI));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::NoKey));
    assert_eq!(rig.capturer.captures(), 0);
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn no_provider_chosen() {
    let rig = Rig::new();
    rig.settings.update(|s| s.provider = None);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::NoProvider));
    assert_eq!(rig.capturer.captures(), 0);
}

#[test]
fn ask_each_time_without_a_choice_fails_before_capture() {
    let rig = Rig::new();
    rig.settings.update(|s| s.language_mode = contracts::LanguageMode::AskEachTime);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::LanguageChoiceNeeded));
    assert_eq!(rig.capturer.captures(), 0);
    // With the chooser's answer under a NEW id it goes through.
    let mut t = Trigger::new("r2");
    t.language_choice = Some("he".into());
    assert_eq!(rig.engine.trigger(t).unwrap(), Outcome::Streamed);
}

#[test]
fn offline_maps_to_offline() {
    let rig = Rig::new();
    rig.providers.push(Script::Fail(ProviderError::Network("dns".into())));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::Offline));
}

#[test]
fn pdf_page_limit_gives_a_simple_message_not_the_body() {
    let rig = Rig::new();
    rig.providers.push(Script::Fail(ProviderError::BadRequest(
        "A maximum of 100 PDF pages may be provided, SECRETBODY".into(),
    )));
    let mut t = Trigger::new("r1");
    t.files.push(Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, vec![1, 2, 3]));
    let out = rig.engine.trigger(t).unwrap();
    assert_eq!(out, Outcome::Failed(UserError::PdfTooManyPages));
    for lang in [UiLanguage::He, UiLanguage::En] {
        let m = UserError::PdfTooManyPages.message(lang);
        assert!(!m.contains("SECRETBODY") && !m.contains("100"));
    }
    assert!(UserError::PdfTooManyPages.message(UiLanguage::He).contains("PDF"));
    assert!(UserError::PdfTooManyPages.message(UiLanguage::En).contains("pages"));
    let all = format!("{:?}", rig.sink.all());
    assert!(!all.contains("SECRETBODY"), "the provider body never reaches an update");
}

#[test]
fn bad_request_without_a_pdf_is_a_generic_rejection() {
    let rig = Rig::new();
    rig.providers.push(Script::Fail(ProviderError::BadRequest("page size".into())));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::ProviderRejected));
}

#[test]
fn stream_error_event_maps_and_never_forwards_the_raw_error() {
    let rig = Rig::new();
    rig.providers.push(Script::Events(vec![
        Event::Delta { text: "part".into() },
        Event::Error { error: ProviderError::Auth },
    ]));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::Auth));
    assert!(!streams(&rig).iter().any(|(_, e)| matches!(e, Event::Error { .. })));
}

#[test]
fn stream_that_ends_without_done_is_a_failure() {
    let rig = Rig::new();
    rig.providers.push(Script::Events(vec![Event::Delta { text: "part".into() }]));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::ProviderOther));
}

#[test]
fn error_texts_exist_in_both_languages_for_every_variant() {
    let all = [
        UserError::NoProvider,
        UserError::NoKey,
        UserError::LanguageChoiceNeeded,
        UserError::NothingToExplain,
        UserError::BlocklistInvalid,
        UserError::CaptureFailed,
        UserError::SettingsUnreadable,
        UserError::Offline,
        UserError::Auth,
        UserError::RateLimited { retry_after_secs: Some(3) },
        UserError::PdfTooManyPages,
        UserError::Unsupported,
        UserError::ProviderRejected,
        UserError::ProviderDown { status: 500 },
        UserError::ProviderOther,
        UserError::Internal,
    ];
    for e in all {
        let (he, en) = (e.message(UiLanguage::He), e.message(UiLanguage::En));
        assert!(!he.is_empty() && !en.is_empty() && he != en, "{}", e.code());
        assert!(he.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c)), "{} Hebrew text", e.code());
    }
}

#[test]
fn capture_failure_is_typed_and_sends_nothing() {
    let rig = Rig::new();
    *rig.capturer.fail_capture.lock().unwrap() = true;
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::CaptureFailed));
    assert_eq!(rig.providers.calls(), 0);
}

// ------------------------------------------------------------ redaction and files

struct MaskRedactor;
impl engine::traits::Redactor for MaskRedactor {
    fn redact(&self, mut c: engine::traits::Captured, _r: &[contracts::Rect]) -> engine::traits::Captured {
        c.bundle.text = c.bundle.text.map(|t| t.replace("selected", "[masked]"));
        c
    }
}

#[test]
fn redaction_runs_on_capture_but_not_on_dropped_files() {
    let rig = Rig::new();
    let engine = Arc::new(Engine::new(Deps {
        capturer: rig.capturer.clone(),
        redactor: Arc::new(MaskRedactor),
        settings: rig.settings.clone(),
        secrets: rig.secrets.clone(),
        providers: Arc::new(rig.providers.clone()),
        history: rig.history.clone(),
        clock: rig.clock.clone(),
        sink: rig.sink.clone(),
    }));
    let mut t = Trigger::new("r1");
    t.files.push(Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::File, vec![9; 5]));
    assert_eq!(engine.trigger(t).unwrap(), Outcome::Streamed);
    let req = rig.providers.request(0);
    let first = &req.turns[0].text;
    assert!(first.contains("[masked] words") && !first.contains("selected words"));
    assert_eq!(req.attachments.len(), 2);
    assert_eq!(req.attachments[1].bytes, vec![9; 5], "files are untouched");
}

#[test]
fn redaction_off_leaves_text_alone() {
    let rig = Rig::new();
    rig.settings.update(|s| s.redaction = false);
    let engine = Engine::new(Deps {
        capturer: rig.capturer.clone(),
        redactor: Arc::new(MaskRedactor),
        settings: rig.settings.clone(),
        secrets: rig.secrets.clone(),
        providers: Arc::new(rig.providers.clone()),
        history: rig.history.clone(),
        clock: rig.clock.clone(),
        sink: rig.sink.clone(),
    });
    engine.trigger(Trigger::new("r1")).unwrap();
    assert!(rig.providers.request(0).turns[0].text.contains("selected words"));
}

#[test]
fn nothing_to_explain_is_typed() {
    let rig = Rig::new();
    *rig.capturer.text.lock().unwrap() = None;
    // The fake always adds a screenshot, so remove it with a capturer that returns nothing.
    struct Empty;
    impl engine::traits::Capturer for Empty {
        fn active_window(&self) -> Result<capture::blocklist::WindowInfo, engine::traits::CaptureFault> {
            Ok(capture::blocklist::WindowInfo { process_name: "a.exe".into(), title: "t".into(), url: None })
        }
        fn frame(&self) -> Result<Vec<capture::blocklist::WindowInfoWithRect>, engine::traits::CaptureFault> {
            Ok(vec![])
        }
        fn capture(&self, _r: &engine::traits::CaptureRequest) -> Result<engine::traits::Captured, engine::traits::CaptureFault> {
            Ok(engine::traits::Captured {
                bundle: contracts::CaptureBundle {
                    text: None,
                    window_title: "t".into(),
                    process_name: "a.exe".into(),
                    url: None,
                    attachments: vec![],
                },
                attachments: vec![],
            })
        }
    }
    let engine = Engine::new(Deps {
        capturer: Arc::new(Empty),
        redactor: Arc::new(engine::traits::NoRedaction),
        settings: rig.settings.clone(),
        secrets: rig.secrets.clone(),
        providers: Arc::new(rig.providers.clone()),
        history: rig.history.clone(),
        clock: rig.clock.clone(),
        sink: rig.sink.clone(),
    });
    assert_eq!(engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::NothingToExplain));
    assert_eq!(rig.providers.calls(), 0);
}

#[test]
fn updates_never_print_captured_text() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    let dbg = format!("{:?}", rig.sink.all());
    assert!(!dbg.contains("selected words"), "Debug of an update must not show captured text");
}

#[test]
fn unreadable_settings_refuse_to_send() {
    let rig = Rig::new();
    *rig.settings.0.lock().unwrap() = Err(engine::traits::StoreFault);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::SettingsUnreadable));
    assert_eq!(rig.capturer.captures(), 0);
}

#[test]
fn decide_on_a_running_request_is_rejected() {
    let rig = Rig::new();
    let engine = rig.engine.clone();
    let seen = Arc::new(Mutex::new(None));
    let seen2 = seen.clone();
    let hook: Arc<dyn Fn(usize) + Send + Sync> = Arc::new(move |i| {
        if i == 0 {
            *seen2.lock().unwrap() = Some(engine.decide("r1", Decision::Send));
        }
    });
    rig.providers.push(Script::EventsWithHook(vec![Event::Delta { text: "a".into() }, Event::Done], hook));
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Streamed);
    assert_eq!(*seen.lock().unwrap(), Some(Err(Rejected::NotPending)));
    assert_eq!(rig.providers.calls(), 1);
}

// ------------------------------------------------------------ stop keeps the session, retry

fn stop_at(rig: &Rig, i: usize) {
    let engine = rig.engine.clone();
    let hook: Arc<dyn Fn(usize) + Send + Sync> = Arc::new(move |n| {
        if n == i {
            engine.stop_current();
        }
    });
    rig.providers.push(Script::EventsWithHook(
        vec![Event::Delta { text: "a".into() }, Event::Delta { text: "b".into() }, Event::Delta { text: "c".into() }, Event::Done],
        hook,
    ));
}

fn cancelled_count(rig: &Rig) -> usize {
    rig.sink.all().iter().filter(|u| matches!(u, Update::Cancelled { .. })).count()
}

#[test]
fn stop_keeps_the_session_so_more_and_a_question_still_work() {
    let rig = Rig::new();
    stop_at(&rig, 1);
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Cancelled);
    let st = rig.engine.status();
    assert!(st.has_session && st.has_capture && st.open_request.is_none());
    assert_eq!(cancelled_count(&rig), 1, "exactly one terminal update");
    assert!(!streams(&rig).iter().any(|(_, e)| *e == Event::Done), "no Done after a stop");
    assert_eq!(rig.engine.follow_up("r2", FollowUp::Deepen).unwrap(), Outcome::Streamed);
    assert_eq!(rig.engine.follow_up("r3", FollowUp::Ask("why?".into())).unwrap(), Outcome::Streamed);
    assert_eq!(rig.capturer.captures(), 1, "nothing was captured again");
}

#[test]
fn stop_of_a_follow_up_keeps_the_earlier_turns() {
    let rig = Rig::new();
    rig.providers.push(answer(&["first"]));
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    stop_at(&rig, 1);
    assert_eq!(rig.engine.follow_up("r2", FollowUp::Ask("q?".into())).unwrap(), Outcome::Cancelled);
    assert_eq!(rig.engine.follow_up("r3", FollowUp::Ask("again?".into())).unwrap(), Outcome::Streamed);
    // The stopped question left no turn behind: first answer + the new question only.
    let texts: Vec<String> = rig.providers.request(2).turns.iter().map(|t| t.text.clone()).collect();
    assert!(texts.iter().any(|t| t == "first") && texts.iter().any(|t| t.contains("again?")), "{texts:?}");
    assert!(!texts.iter().any(|t| t.contains("q?")), "{texts:?}");
}

#[test]
fn stop_while_parked_still_wipes_the_capture() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert!(rig.engine.stop_current());
    let st = rig.engine.status();
    assert!(!st.has_capture && !st.has_session);
    assert_eq!(cancelled_count(&rig), 1);
}

#[test]
fn stop_with_nothing_open_does_nothing() {
    let rig = Rig::new();
    assert!(!rig.engine.stop_current());
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert!(!rig.engine.stop_current());
    assert!(rig.engine.status().has_session);
}

#[test]
fn stopped_session_is_wiped_on_close() {
    let rig = Rig::new();
    stop_at(&rig, 1);
    let t0 = wiped_bytes_on_this_thread();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.engine.close_session();
    assert!(wiped_bytes_on_this_thread() - t0 >= 64, "capture wiped once the session closed");
    assert!(!rig.engine.status().has_capture);
}

#[test]
fn retry_redoes_the_last_request_without_a_new_capture() {
    let rig = Rig::new();
    rig.providers.push(answer(&["one"]));
    rig.providers.push(answer(&["again"]));
    rig.providers.push(answer(&["next"]));
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(rig.engine.retry("r2", RetryOpts::default()).unwrap(), Outcome::Streamed);
    assert_eq!(rig.capturer.captures(), 1, "no new capture");
    assert_eq!(rig.providers.calls(), 2);
    // The answer was replaced, not stacked: the next request sees ONE assistant turn.
    rig.engine.follow_up("r3", FollowUp::Deepen).unwrap();
    let sent = rig.providers.request(2);
    let assistants = sent.turns.iter().filter(|t| t.role == Role::Assistant).count();
    assert_eq!(assistants, 1, "{:?}", sent.turns.iter().map(|t| t.text.clone()).collect::<Vec<_>>());
    assert!(sent.turns.iter().any(|t| t.text == "again"));
}

#[test]
fn retry_after_a_stop_and_after_a_failed_follow_up() {
    let rig = Rig::new();
    stop_at(&rig, 1);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(rig.engine.retry("r2", RetryOpts::default()).unwrap(), Outcome::Streamed);
    rig.providers.push(Script::Fail(ProviderError::Server { status: 500 }));
    assert!(matches!(rig.engine.follow_up("r3", FollowUp::Deepen).unwrap(), Outcome::Failed(_)));
    assert!(matches!(rig.engine.retry("r4", RetryOpts::default()).unwrap(), Outcome::Streamed));
    assert_eq!(rig.capturer.captures(), 1);
}

#[test]
fn retry_of_a_question_asks_the_same_question() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    rig.engine.follow_up("r2", FollowUp::Ask("why?".into())).unwrap();
    rig.engine.retry("r3", RetryOpts::default()).unwrap();
    let last = rig.providers.request(2);
    assert!(last.turns.last().unwrap().text.contains("why?"), "same question");
    assert_eq!(last.turns.iter().filter(|t| t.text.contains("why?")).count(), 1, "asked once, not twice");
}

#[test]
fn retry_can_switch_language_and_level_for_the_session() {
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    let opts = RetryOpts { language_choice: Some("he".into()), level: Some(contracts::Level::University) };
    rig.engine.retry("r2", opts).unwrap();
    let r1 = rig.providers.request(0).system;
    let r2 = rig.providers.request(1).system;
    assert_ne!(r1, r2, "language and level changed the instructions");
    // It sticks for the next request of the session.
    rig.engine.follow_up("r3", FollowUp::Deepen).unwrap();
    assert_eq!(rig.providers.request(2).system, r2, "the switch sticks for the session");
    assert_eq!(
        rig.engine.retry("r4", RetryOpts { language_choice: Some("zz".into()), level: None }),
        Err(Rejected::BadLanguage)
    );
}

#[test]
fn retry_is_refused_without_a_session_or_while_busy_or_twice() {
    let rig = Rig::new();
    assert_eq!(rig.engine.retry("x", RetryOpts::default()), Err(Rejected::NoSession));
    rig.settings.update(|s| s.preview_before_send = true);
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert_eq!(rig.engine.retry("x2", RetryOpts::default()), Err(Rejected::Busy));
    rig.engine.decide("r1", Decision::Send).unwrap();
    assert_eq!(rig.engine.retry("r1", RetryOpts::default()), Err(Rejected::Duplicate));
}

#[test]
fn trigger_level_override_applies_to_that_request_only() {
    let rig = Rig::new();
    let mut t = Trigger::new("r1");
    t.level_override = Some(contracts::Level::University);
    rig.engine.trigger(t).unwrap();
    rig.engine.trigger(Trigger::new("r2")).unwrap();
    assert_ne!(rig.providers.request(0).system, rig.providers.request(1).system);
}

#[test]
fn a_follow_up_that_fails_before_streaming_keeps_the_session() {
    use secrets::{SecretKey, SecretStore};
    let rig = Rig::new();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    // the key vanishes between the first answer and the follow-up
    let k = SecretKey::new(ProviderId::Anthropic, "api_key").unwrap();
    rig.secrets.delete(&k).unwrap();
    assert_eq!(rig.engine.follow_up("r2", FollowUp::Deepen).unwrap(), Outcome::Failed(UserError::NoKey));
    let st = rig.engine.status();
    assert!(st.has_session && st.has_capture, "a failed follow-up keeps the capture for a retry");
}

#[test]
fn a_first_request_that_fails_before_streaming_ends_the_session() {
    use secrets::{SecretKey, SecretStore};
    let rig = Rig::new();
    rig.secrets.delete(&SecretKey::new(ProviderId::Anthropic, "api_key").unwrap()).unwrap();
    assert_eq!(rig.engine.trigger(Trigger::new("r1")).unwrap(), Outcome::Failed(UserError::NoKey));
    assert_eq!(rig.engine.status(), EngineStatus::default());
}

#[test]
fn stop_while_parked_wipes_the_held_bytes() {
    let rig = Rig::new();
    rig.settings.update(|s| s.preview_before_send = true);
    let t0 = wiped_bytes_on_this_thread();
    rig.engine.trigger(Trigger::new("r1")).unwrap();
    assert!(rig.engine.stop_current());
    assert_eq!(wiped_bytes_on_this_thread() - t0, 64, "the parked capture is wiped by the stop itself");
}
