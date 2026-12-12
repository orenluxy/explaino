//! Review round 1: the reviewer's tests r1-r3 (ported), plus the fixes' own tests:
//! late copy watcher, foreign content, partial restore, cancel and caller deadline.
mod t8_support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use capture::selection_core::clipboard::{
    copy_dance, watch_late_copy, ClipboardReport, DanceFailure, DanceResult, LateOutcome, SavedData, CF_TEXT,
};
use capture::selection_core::flow::{run_with_deadline, Clock, WaitPolicy};
use t8_support::*;

fn original() -> Content {
    vec![text_item("ORIGINAL"), (CF_TEXT, SavedData::Global(b"ORIGINAL\0".to_vec()))]
}

fn dance(f: &Fakes) -> DanceResult {
    let (_, mut keys, mut clip, clock) = f.parts();
    copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &WaitPolicy::default(), &AtomicBool::new(false))
}

/// What the Windows worker does after it delivered the answer.
fn run_watch(f: &Fakes, r: &DanceResult) -> Option<LateOutcome> {
    let (_, _, mut clip, clock) = f.parts();
    r.late.clone().map(|late| watch_late_copy(late, &mut clip, &clock, &WaitPolicy::default(), &|| false))
}

/// R1 (reviewer): a slow app answers Ctrl+C after the copy timeout (700 ms). Ported: the
/// answer still comes back at the timeout; the watcher, which the Windows worker runs after
/// the answer, puts the user's clipboard back when the late copy lands.
#[test]
fn r1_late_copy_after_timeout_must_not_destroy_user_clipboard() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(700), vec![text_item("selected secret")]);
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::TimedOut));
    assert!(f.w().now < ms(700), "the caller is not held until the late copy");
    assert_eq!(run_watch(&f, &r), Some(LateOutcome::Ended { restored: true }));
    let (_, _, _, clock) = f.parts();
    clock.sleep(ms(2000));
    let w = f.w();
    assert_eq!(text_of(&w.content).as_deref(), Some("ORIGINAL"), "user's clipboard lost, selection left behind");
    assert_eq!(w.content, original());
}

/// R2 (reviewer): the app ignores Ctrl+C; another app copies during the wait. That content is
/// not our selection: it is not returned and it survives (also through the watcher).
#[test]
fn r2_foreign_copy_during_wait_is_neither_returned_nor_erased() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::Ignore;
    f.w().scheduled.push((ms(100), vec![text_item("user copied this elsewhere")]));
    let r = dance(&f);
    assert_eq!(r.text, None, "foreign content returned as the selection");
    assert_eq!(r.report, ClipboardReport::SkippedForeign);
    assert_eq!(run_watch(&f, &r), Some(LateOutcome::Ended { restored: false }));
    let w = f.w();
    assert_eq!(
        text_of(&w.content).as_deref(),
        Some("user copied this elsewhere"),
        "foreign newer content was overwritten (report {:?})",
        r.report
    );
}

/// R3 (reviewer): clipboard held open briefly at snapshot time; retry, copy, restore exactly.
/// (Passed before the fix as well.)
#[test]
fn r3_transient_busy_at_snapshot_then_full_restore() {
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.busy = vec![(ms(0), ms(150))];
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
    }
    let r = dance(&f);
    assert_eq!(r.text.as_ref().map(|t| t.as_str()), Some("sel"));
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_late_copy_after_foreign_copy_restores_the_foreign_content() {
    // Original, then a foreign copy at 100 ms, then our late copy at 900 ms:
    // the late copy must give way to the foreign content (the newest the user made).
    let f = Fakes::new(original());
    f.w().scheduled.push((ms(100), vec![text_item("foreign")]));
    f.w().copy = CopyBehavior::WriteAfter(ms(900), vec![text_item("late selection")]);
    let r = dance(&f);
    assert_eq!(r.text, None);
    assert_eq!(run_watch(&f, &r), Some(LateOutcome::Ended { restored: true }));
    assert_eq!(text_of(&f.w().content).as_deref(), Some("foreign"));
}

#[test]
fn t8_late_watch_is_bounded_and_stoppable() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::Ignore;
    let r = dance(&f);
    let t0 = f.w().now;
    assert_eq!(run_watch(&f, &r), Some(LateOutcome::Ended { restored: false }));
    let took = f.w().now - t0;
    assert!(took >= ms(3000) && took < ms(3100), "watch window {took:?}");
    assert_eq!(f.w().restore_writes, 0);

    let f = Fakes::new(original());
    let r = dance(&f);
    let (_, _, mut clip, clock) = f.parts();
    let out = watch_late_copy(r.late.unwrap(), &mut clip, &clock, &WaitPolicy::default(), &|| true);
    assert!(matches!(out, LateOutcome::Stopped(_)));
}

#[test]
fn t8_no_late_watch_when_our_copy_was_seen_or_nothing_was_sent() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
    assert!(dance(&f).late.is_none());

    let f = Fakes::new(original());
    f.w().foreground = Some(0x9999);
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::KeyFailed));
    assert!(r.late.is_none(), "no keystroke went out");
}

#[test]
fn t8_password_manager_auto_clear_is_not_undone() {
    // Our copy is read; then a password manager empties the clipboard before our restore.
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
        w.after_read_write = Some(vec![]);
    }
    let r = dance(&f);
    assert_eq!(r.report, ClipboardReport::SkippedForeign);
    assert!(f.w().content.is_empty(), "third-party clear must stay");
}

#[test]
fn t8_unrenderable_format_gives_partial_restore_never_exact() {
    let reg = 0xC222;
    let mut c = original();
    c.push((reg, SavedData::Global(vec![1, 2])));
    let f = Fakes::new(c);
    {
        let mut w = f.w();
        w.unrenderable = vec![reg];
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
    }
    let r = dance(&f);
    assert_eq!(r.text.unwrap().as_str(), "sel");
    assert_eq!(r.report, ClipboardReport::RestoredPartial);
    assert_eq!(f.w().content, original(), "every renderable format is back");
}

#[test]
fn t8_cancelled_before_keystroke_sends_nothing() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
    let (_, mut keys, mut clip, clock) = f.parts();
    let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &WaitPolicy::default(), &AtomicBool::new(true));
    assert_eq!(r.failure, Some(DanceFailure::Cancelled));
    assert_eq!(r.report, ClipboardReport::Untouched);
    assert!(r.late.is_none());
    assert_eq!(f.w().keystrokes, 0);
}

/// HIGH 2: a hanging clipboard owner (delayed rendering) must not hold the caller, and the
/// worker, once released after the caller gave up, must never send Ctrl+C.
#[test]
fn t8_caller_deadline_with_hanging_snapshot_cancels_the_keystroke() {
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<(u32, Option<DanceFailure>)>();
    let start = Instant::now();
    let answer: Option<u8> = run_with_deadline(Duration::from_millis(200), Arc::new(AtomicBool::new(false)), {
        move |cancel, tx: mpsc::Sender<u8>| {
            let f = Fakes::new(original());
            {
                let mut w = f.w();
                w.hang_snapshot = Some(release_rx);
                w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
            }
            let (_, mut keys, mut clip, clock) = f.parts();
            let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &WaitPolicy::default(), &cancel);
            let _ = tx.send(1);
            let _ = done_tx.send((f.w().keystrokes, r.failure));
        }
    });
    let waited = start.elapsed();
    assert_eq!(answer, None, "caller must give up");
    assert!(waited < Duration::from_millis(1000), "caller held for {waited:?}");
    release_tx.send(()).unwrap();
    let (keystrokes, failure) = done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(keystrokes, 0, "a detached worker sent Ctrl+C after the caller gave up");
    assert_eq!(failure, Some(DanceFailure::Cancelled));
}

#[test]
fn t8_run_with_deadline_returns_a_fast_answer() {
    let cancel = Arc::new(AtomicBool::new(false));
    let r = run_with_deadline(Duration::from_secs(5), cancel.clone(), |_, tx| {
        let _ = tx.send(7u8);
    });
    assert_eq!(r, Some(7));
    assert!(!cancel.load(Ordering::SeqCst));
}
