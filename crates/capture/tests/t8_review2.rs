//! Review round 2: the reviewer's r4-r6 (ported to the handover API) plus the fixes' tests.
//! All three reviewer tests failed on 03bbd84 in their original form.
mod t8_support;

use std::sync::atomic::AtomicBool;

use capture::selection_core::clipboard::{
    copy_dance, copy_dance_with, watch_late_copy, ClipboardReport, LateOutcome, LateWatch, SavedData, CF_TEXT,
};
use capture::selection_core::flow::{Clock, Target, WaitPolicy};
use t8_support::*;

fn original() -> Content {
    vec![text_item("ORIGINAL"), (CF_TEXT, SavedData::Global(b"ORIGINAL\0".to_vec()))]
}

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

/// Runs a watcher to its end (nobody stops it).
fn watch_to_end(f: &Fakes, late: Option<LateWatch>) {
    if let Some(l) = late {
        let (_, _, mut clip, clock) = f.parts();
        let _ = watch_late_copy(l, &mut clip, &clock, &WaitPolicy::default(), &|| false);
    }
}

/// Read 1 on a slow app, watcher stopped by a second hotkey at `second_at`, read 2 starts
/// 150 ms later on `t2` (which answers after `t2_answer`, or never), then everything settles.
fn two_reads(late_at: u64, second_at: u64, t2: &Target, t2_answer: Option<u64>) -> Fakes {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(late_at), vec![text_item("selection 1")]);
    let wait = WaitPolicy::default();
    let (_, mut keys, mut clip, clock) = f.parts();
    let r1 = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &wait, &no());
    let w1 = f.world.clone();
    let stop = move || w1.borrow().now >= ms(second_at);
    let handed = match r1.late.map(|l| watch_late_copy(l, &mut clip, &clock, &wait, &stop)) {
        Some(LateOutcome::Stopped(state)) => Some(state),
        _ => None,
    };
    clock.sleep(ms(150));
    f.w().copy = match t2_answer {
        Some(d) => CopyBehavior::WriteAfter(ms(d), vec![text_item("selection 2")]),
        None => CopyBehavior::Ignore,
    };
    let r2 = copy_dance_with(&mut clip, &mut keys, &clock, t2, 1000, &wait, &no(), handed);
    drop((keys, clip, clock));
    watch_to_end(&f, r2.late);
    let (_, _, _, clock) = f.parts();
    clock.sleep(ms(5000)); // anything still scheduled lands
    f
}

/// R4 (reviewer), ported: the stopped watcher hands its guard to read 2.
#[test]
fn r4_second_read_stops_watcher_before_late_copy_lands() {
    let f = two_reads(700, 600, &target(), Some(20));
    assert_eq!(text_of(&f.w().content).as_deref(), Some("ORIGINAL"), "user's original lost across two reads");
    assert_eq!(f.w().content, original());
}

/// Invariant: the original survives any timing of two overlapping reads, same app or another.
#[test]
fn t8_original_survives_overlapping_reads() {
    let other = Target { pid: 43, ..target() };
    for t2 in [target(), other] {
        for late_at in [600, 700, 900, 1500, 2500] {
            for second_at in [520, 650, 800, 1200, 2000] {
                for answer in [Some(20), None] {
                    let f = two_reads(late_at, second_at, &t2, answer);
                    assert_eq!(
                        f.w().content,
                        original(),
                        "pid {} late {late_at} second {second_at} answer {answer:?}",
                        t2.pid
                    );
                }
            }
        }
    }
}

/// R5 (reviewer), case "no owner" (OpenClipboard(NULL) apps): the first change after our
/// keystroke is ours; the original is restored.
#[test]
fn r5_copy_without_owner_is_ours_and_restored() {
    let f = Fakes::new(original());
    f.w().owned_scheduled.push((ms(20), vec![text_item("selected secret")], None));
    let r = copy_dance(&mut f.parts().2, &mut f.parts().1, &f.parts().3, &target(), 1000, &WaitPolicy::default(), &no());
    assert_eq!(r.text.as_ref().map(|t| t.as_str()), Some("selected secret"));
    watch_to_end(&f, r.late);
    assert_eq!(text_of(&f.w().content).as_deref(), Some("ORIGINAL"), "report {:?}", r.report);
}

/// R5 (reviewer), case UWP: the copy is owned by the app process, the window by
/// ApplicationFrameHost. Resolved content pid, and unresolved (first change only).
#[test]
fn r5_uwp_copy_owned_by_content_process_is_ours() {
    let host = Target { process_name: "applicationframehost.exe".into(), ..target() };
    for (t, owner) in [(Target { app_pid: Some(77), ..host.clone() }, 77), (host.clone(), 99)] {
        let f = Fakes::new(original());
        f.w().owned_scheduled.push((ms(20), vec![text_item("uwp selection")], Some(owner)));
        let (_, mut keys, mut clip, clock) = f.parts();
        let r = copy_dance(&mut clip, &mut keys, &clock, &t, 1000, &WaitPolicy::default(), &no());
        assert_eq!(r.text.as_ref().map(|x| x.as_str()), Some("uwp selection"), "owner {owner}");
        assert_eq!(f.w().content, original());
    }
}

/// The reviewer's literal r5 (an ordinary target, a copy owned by another process 20 ms after
/// the keystroke) is the same input as r2 (a foreign copy during the wait), which must survive.
/// They cannot both hold; for a non-UWP target with a known owner we keep r2: foreign stays.
#[test]
fn r5_literal_conflicts_with_r2_and_foreign_wins_for_ordinary_targets() {
    let f = Fakes::new(original());
    f.w().scheduled.push((ms(20), vec![text_item("other process")]));
    let (_, mut keys, mut clip, clock) = f.parts();
    let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &WaitPolicy::default(), &no());
    assert_eq!(r.text, None);
    drop((keys, clip, clock));
    watch_to_end(&f, r.late);
    assert_eq!(text_of(&f.w().content).as_deref(), Some("other process"));
}

#[test]
fn t8_no_owner_clear_after_our_copy_is_not_undone() {
    // Password manager clears with OpenClipboard(NULL): owner unknown, but not the first change.
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("sel")]);
        w.after_read_write_owned = Some((vec![], None));
    }
    let (_, mut keys, mut clip, clock) = f.parts();
    let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &WaitPolicy::default(), &no());
    assert_eq!(r.report, ClipboardReport::SkippedForeign);
    assert!(f.w().content.is_empty());
}

/// R6 (reviewer), case elevated target: UIPI dropped our keystroke; no watcher, so the user's
/// own copy 1.5 s later survives.
#[test]
fn r6_no_watcher_for_higher_integrity_target() {
    let f = Fakes::new(original());
    let t = Target { higher_integrity: true, ..target() };
    let (_, mut keys, mut clip, clock) = f.parts();
    let r = copy_dance(&mut clip, &mut keys, &clock, &t, 1000, &WaitPolicy::default(), &no());
    assert!(r.late.is_none(), "no watcher for an elevated target");
    f.w().app_scheduled.push((ms(1500), vec![text_item("user's own Ctrl+C")]));
    clock.sleep(ms(3000));
    assert_eq!(text_of(&f.w().content).as_deref(), Some("user's own Ctrl+C"));
}

/// R6 (reviewer), same-integrity case: the user's input (Ctrl down at 1.4 s) stops the watcher,
/// so the manual copy at 1.5 s survives. The literal r6 (no input signal at all) is the same
/// input as r1 (a late copy) and cannot be told apart from it.
#[test]
fn r6_user_input_stops_the_watcher() {
    let f = Fakes::new(original());
    let (_, mut keys, mut clip, clock) = f.parts();
    let wait = WaitPolicy::default();
    let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &wait, &no());
    f.w().app_scheduled.push((ms(1500), vec![text_item("user's own Ctrl+C")]));
    let w = f.world.clone();
    let user_acting = move || w.borrow().now >= ms(1400);
    let out = watch_late_copy(r.late.unwrap(), &mut clip, &clock, &wait, &user_acting);
    assert!(matches!(out, LateOutcome::Stopped(_)));
    clock.sleep(ms(500));
    assert_eq!(text_of(&f.w().content).as_deref(), Some("user's own Ctrl+C"));
}

/// The watcher's inner re-check: a foreign copy, and the late copy lands between the
/// "foreign" decision and the new snapshot. The late copy must not become the baseline.
#[test]
fn t8_watcher_recheck_when_late_copy_lands_during_rebaseline() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::Ignore;
    let (_, mut keys, mut clip, clock) = f.parts();
    let wait = WaitPolicy::default();
    let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &wait, &no());
    {
        let mut w = f.w();
        let at = w.now + ms(100);
        w.scheduled.push((at, vec![text_item("foreign")]));
        w.after_restore_if_write = Some((vec![text_item("late selection")], Some(TARGET_PID)));
    }
    let out = watch_late_copy(r.late.unwrap(), &mut clip, &clock, &wait, &|| false);
    assert_eq!(out, LateOutcome::Ended { restored: true });
    // The foreign content was overwritten by the app before we could save it; the best we can
    // do is the earlier baseline. The late copy must not stay.
    assert_eq!(f.w().content, original());
}
