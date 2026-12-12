//! T8: the clipboard dance with a fake clipboard. Every path must leave the user's clipboard
//! exactly as it was (or, by the documented rule, leave newer foreign content alone).

mod t8_support;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::AtomicBool;

use capture::selection_core::clipboard::{
    copy_dance, plan_snapshot, restore_decision, ClipError, ClipboardReport, CurrentView, DanceFailure, Observed,
    RestoreDecision, SaveAs, Start, SavedData, Unrestorable, CF_BITMAP, CF_DIB, CF_ENHMETAFILE, CF_HDROP, CF_METAFILEPICT,
    CF_OWNERDISPLAY, CF_PALETTE, CF_TEXT, CF_UNICODETEXT,
};
use capture::selection_core::flow::WaitPolicy;
use t8_support::*;

const REGISTERED: u32 = 0xC123; // e.g. "HTML Format"

fn original() -> Content {
    vec![
        text_item("ORIGINAL user clipboard"),
        (CF_TEXT, SavedData::Global(b"ORIGINAL user clipboard\0".to_vec())),
        (REGISTERED, SavedData::Global(vec![1, 2, 3, 0, 255])),
        (CF_DIB, SavedData::Global(vec![9; 64])),
        (CF_ENHMETAFILE, SavedData::EnhMetafile(vec![7; 32])),
    ]
}

fn dance(f: &Fakes) -> capture::selection_core::clipboard::DanceResult {
    let (_, mut keys, mut clip, clock) = f.parts();
    copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &WaitPolicy::default(), &AtomicBool::new(false))
}

#[test]
fn t8_restored_exactly_on_success() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("selected words")]);
    let r = dance(&f);
    assert_eq!(r.text.as_ref().map(|t| t.as_str()), Some("selected words"));
    assert_eq!(r.failure, None);
    assert_eq!(r.report, ClipboardReport::Restored);
    let w = f.w();
    assert_eq!(w.content, original(), "every format, bytes and order restored");
    assert_eq!(w.keystrokes, 1);
    assert_eq!(w.restore_writes, 1);
}

#[test]
fn t8_empty_clipboard_restored_as_empty() {
    let f = Fakes::new(vec![]);
    f.w().copy = CopyBehavior::WriteAfter(ms(5), vec![text_item("abc")]);
    let r = dance(&f);
    assert_eq!(r.text.unwrap().as_str(), "abc");
    assert_eq!(r.report, ClipboardReport::Restored);
    assert!(f.w().content.is_empty(), "our copied text must not stay behind");
}

#[test]
fn t8_timeout_leaves_clipboard_untouched() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::Ignore;
    let r = dance(&f);
    assert_eq!(r.text, None);
    assert_eq!(r.failure, Some(DanceFailure::TimedOut));
    assert_eq!(r.report, ClipboardReport::NotChanged);
    let w = f.w();
    assert_eq!(w.content, original());
    assert_eq!(w.restore_writes, 0, "nothing changed, nothing written");
    assert!(w.now >= ms(500) && w.now < ms(700), "bounded wait, took {:?}", w.now);
}

#[test]
fn t8_restored_on_read_error() {
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("secret selection")]);
        w.read_error = Some(ClipError::Os(1418));
    }
    let r = dance(&f);
    assert_eq!(r.text, None);
    assert_eq!(r.failure, Some(DanceFailure::Os));
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_restored_when_clipboard_stays_busy_during_read() {
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("x")]);
        // held open by the app from 10 ms to 800 ms: past the copy timeout, inside the restore budget
        w.busy = vec![(ms(10), ms(800))];
    }
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::Busy));
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_restored_on_panic_inside_the_dance() {
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("selected")]);
        w.panic_on_read = true;
    }
    let res = catch_unwind(AssertUnwindSafe(|| dance(&f)));
    assert!(res.is_err(), "the fake panics");
    let w = f.w();
    assert_eq!(w.content, original(), "drop guard restored during unwind");
    assert_eq!(w.restore_writes, 1);
}

#[test]
fn t8_restored_on_early_return_no_text() {
    // The app copies an image (no text): early return without text, still restored.
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(10), vec![(CF_DIB, SavedData::Global(vec![1; 8]))]);
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::NoText));
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_restored_on_whitespace_only_selection() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(10), vec![text_item(" \r\n\t ")]);
    let r = dance(&f);
    assert_eq!(r.text, None);
    assert_eq!(r.failure, Some(DanceFailure::NoText));
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_app_that_empties_first_then_writes_is_read() {
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::EmptyThenWrite(ms(5), ms(60), vec![text_item("late text")]);
    let r = dance(&f);
    assert_eq!(r.text.unwrap().as_str(), "late text");
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_foreign_write_after_our_copy_is_not_overwritten() {
    // Rule 4: someone else wrote different content after our copy -> keep theirs.
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("selected")]);
        w.after_read_write = Some(vec![text_item("user copied something new")]);
    }
    let r = dance(&f);
    assert_eq!(r.text.unwrap().as_str(), "selected");
    assert_eq!(r.report, ClipboardReport::SkippedForeign);
    let w = f.w();
    assert_eq!(text_of(&w.content).as_deref(), Some("user copied something new"));
    assert_eq!(w.restore_writes, 0);
}

#[test]
fn t8_manager_rewrite_of_our_copy_is_still_restored() {
    // Rule 3: a clipboard manager re-wrote the same text -> still our copy -> restore.
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(20), vec![text_item("selected")]);
        w.after_read_write = Some(vec![text_item("selected"), (REGISTERED, SavedData::Global(vec![0]))]);
    }
    let r = dance(&f);
    assert_eq!(r.report, ClipboardReport::Restored);
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_unrestorable_clipboard_is_never_touched() {
    let mut c = original();
    c.push((CF_OWNERDISPLAY, SavedData::Global(vec![])));
    let f = Fakes::new(c.clone());
    f.w().copy = CopyBehavior::WriteAfter(ms(5), vec![text_item("x")]);
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::Unsafe));
    assert_eq!(r.report, ClipboardReport::Untouched);
    let w = f.w();
    assert_eq!(w.keystrokes, 0, "no Ctrl+C when we could not restore");
    assert_eq!(w.content, c);
}

#[test]
fn t8_too_big_clipboard_is_never_touched() {
    let f = Fakes::new(vec![(CF_DIB, SavedData::Global(vec![0; 2048]))]);
    f.w().copy = CopyBehavior::WriteAfter(ms(5), vec![text_item("x")]);
    let (_, mut keys, mut clip, clock) = f.parts();
    let wait = WaitPolicy { max_snapshot_bytes: 1024, ..WaitPolicy::default() };
    let r = copy_dance(&mut clip, &mut keys, &clock, &target(), 1000, &wait, &AtomicBool::new(false));
    assert_eq!(r.failure, Some(DanceFailure::Unsafe));
    assert_eq!(r.report, ClipboardReport::Untouched);
    assert_eq!(f.w().keystrokes, 0);
}

#[test]
fn t8_busy_at_snapshot_gives_up_without_keystroke() {
    let f = Fakes::new(original());
    f.w().busy = vec![(ms(0), ms(10_000))];
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::Busy));
    assert_eq!(r.report, ClipboardReport::Untouched);
    let w = f.w();
    assert_eq!(w.keystrokes, 0);
    assert!(w.now <= ms(450), "open-retry budget is bounded, took {:?}", w.now);
}

#[test]
fn t8_foreground_change_before_keystroke_sends_nothing() {
    let f = Fakes::new(original());
    f.w().foreground = Some(0x9999);
    let r = dance(&f);
    assert_eq!(r.failure, Some(DanceFailure::KeyFailed));
    assert_eq!(r.report, ClipboardReport::NotChanged);
    let w = f.w();
    assert_eq!(w.keystrokes, 0);
    assert_eq!(w.content, original());
}

#[test]
fn t8_restore_retries_transient_errors_then_reports_failure() {
    let f = Fakes::new(original());
    {
        let mut w = f.w();
        w.copy = CopyBehavior::WriteAfter(ms(5), vec![text_item("x")]);
        w.restore_os_errors = 1;
    }
    let r = dance(&f);
    assert_eq!(r.report, ClipboardReport::RestoreFailed, "an OS error is reported, not hidden");
}

#[test]
fn t8_text_after_nul_is_ignored_and_long_text_is_capped() {
    let f = Fakes::new(original());
    let mut raw = utf16z("visible");
    raw.extend_from_slice(&utf16z("garbage after terminator"));
    f.w().copy = CopyBehavior::WriteAfter(ms(5), vec![(CF_UNICODETEXT, SavedData::Global(raw))]);
    assert_eq!(dance(&f).text.unwrap().as_str(), "visible");

    let long = "a".repeat(5000);
    let f = Fakes::new(original());
    f.w().copy = CopyBehavior::WriteAfter(ms(5), vec![text_item(&long)]);
    let t = dance(&f).text.unwrap();
    assert_eq!(t.char_count(), 1000);
    assert!(t.truncated());
    assert_eq!(f.w().content, original());
}

#[test]
fn t8_restore_decision_table() {
    let ours = Observed { seq: Some(110), text: Some("sel".encode_utf16().collect()) };
    let view = |seq: u32, t: Option<&str>, owner: Option<u32>| CurrentView {
        seq,
        text: t.map(|s| s.encode_utf16().collect()),
        owner_pid: owner,
    };
    let (app, other) = (Some(TARGET_PID), Some(FOREIGN_PID));
    let start = Start { seq: 100, dirty: false };
    let cases = [
        (100, Some("orig"), other, RestoreDecision::NotChanged),
        (110, Some("sel"), app, RestoreDecision::Write),
        (110, None, app, RestoreDecision::Write),
        (112, Some("later app write"), app, RestoreDecision::Write),
        (112, None, app, RestoreDecision::Write),
        (112, Some("sel"), other, RestoreDecision::Write),
        (112, Some("other"), other, RestoreDecision::Foreign),
        (112, None, other, RestoreDecision::Foreign),
        (112, None, None, RestoreDecision::Foreign),
    ];
    for (seq, t, owner, want) in cases {
        assert_eq!(restore_decision(start, &[TARGET_PID], &ours, &view(seq, t, owner)), want, "seq {seq} {t:?} {owner:?}");
    }
    // Nothing of ours observed and a foreign change: foreign.
    let d = restore_decision(start, &[TARGET_PID], &Observed::default(), &view(105, Some("x"), other));
    assert_eq!(d, RestoreDecision::Foreign);
    // Unchanged since the start, but the start state was an earlier read's late copy: write.
    let dirty = Start { seq: 100, dirty: true };
    assert_eq!(restore_decision(dirty, &[TARGET_PID], &Observed::default(), &view(100, None, app)), RestoreDecision::Write);
}

#[test]
fn t8_snapshot_plan_table() {
    use SaveAs::*;
    assert_eq!(plan_snapshot(&[]), Ok(vec![]));
    assert_eq!(
        plan_snapshot(&[CF_UNICODETEXT, CF_HDROP, REGISTERED]),
        Ok(vec![(CF_UNICODETEXT, Global), (CF_HDROP, Global), (REGISTERED, Global)])
    );
    assert_eq!(
        plan_snapshot(&[CF_BITMAP, CF_DIB, CF_PALETTE]),
        Ok(vec![(CF_BITMAP, Synthesized), (CF_DIB, Global), (CF_PALETTE, Synthesized)])
    );
    assert_eq!(
        plan_snapshot(&[CF_ENHMETAFILE, CF_METAFILEPICT]),
        Ok(vec![(CF_ENHMETAFILE, EnhMetafile), (CF_METAFILEPICT, Synthesized)])
    );
    for bad in [CF_BITMAP, CF_PALETTE, CF_METAFILEPICT, CF_OWNERDISPLAY, 0x0250, 0x0300] {
        assert_eq!(plan_snapshot(&[bad]), Err(Unrestorable { format: bad }), "format {bad:#x}");
    }
}

#[test]
fn t8_snapshot_debug_shows_no_bytes() {
    let f = Fakes::new(vec![text_item("TOPSECRET")]);
    let (_, _, mut clip, _) = f.parts();
    use capture::selection_core::clipboard::Clipboard;
    let s = clip.snapshot(1 << 20).unwrap();
    let dbg = format!("{s:?}");
    assert!(!dbg.contains("84, 0, 79"), "no raw bytes: {dbg}");
    assert!(dbg.contains("bytes"));
}
