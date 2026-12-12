//! T8: the whole reader with fakes: focus, password, UIA first, clipboard fallback gates.

mod t8_support;

use capture::selection_core::clipboard::{ClipboardReport, DanceFailure};
use capture::selection_core::flow::{
    focus_ok, is_terminal, read_selection, FocusInfo, NoText, ProbeError, SelectionOutcome, SelectionPolicy,
    Source, Target, UiaSelection,
};
use capture::selection_core::password::{
    edit_style_applies, password_verdict, EditSignal, PasswordSignals, PasswordVerdict,
};
use std::sync::atomic::AtomicBool;
use t8_support::*;

fn run(f: &Fakes, t: &Target, p: &SelectionPolicy) -> SelectionOutcome {
    let (mut uia, mut keys, mut clip, clock) = f.parts();
    read_selection(t, &mut uia, &mut keys, &mut clip, &clock, p, &AtomicBool::new(false), None).0
}

fn fake_with_copy(text: &str) -> Fakes {
    let f = Fakes::new(vec![text_item("ORIGINAL")]);
    f.w().copy = CopyBehavior::WriteAfter(ms(15), vec![text_item(text)]);
    f
}

fn assert_never_touched(f: &Fakes) {
    let w = f.w();
    assert_eq!(w.clipboard_calls, 0, "clipboard must not be opened");
    assert_eq!(w.keystrokes, 0, "no keystroke");
    assert_eq!(text_of(&w.content).as_deref(), Some("ORIGINAL"));
}

#[test]
fn t8_password_field_returns_none_and_never_touches_clipboard() {
    use EditSignal::*;
    let signal_sets = [
        PasswordSignals { uia_is_password: Some(true), edit: NotAnEdit },
        PasswordSignals { uia_is_password: Some(true), edit: Unknown },
        PasswordSignals { uia_is_password: None, edit: Password },
        PasswordSignals { uia_is_password: Some(false), edit: Password },
        PasswordSignals { uia_is_password: None, edit: Unknown },
        // Fail closed: IsPassword unreadable and Win32 cannot tell (not an edit control).
        PasswordSignals { uia_is_password: None, edit: NotAnEdit },
    ];
    for s in signal_sets {
        let f = fake_with_copy("hunter2");
        {
            let mut w = f.w();
            w.password = s;
            w.uia = Ok(UiaSelection::Text("hunter2".into()));
        }
        let o = run(&f, &target(), &SelectionPolicy::default());
        assert_eq!(o.text, None, "{s:?}");
        assert_eq!(o.reason, Some(NoText::Password), "{s:?}");
        assert_eq!(o.clipboard, ClipboardReport::Untouched);
        assert_eq!(f.w().uia_text_calls, 0, "TextPattern of a password field is never read");
        assert_never_touched(&f);
    }
}

#[test]
fn t8_password_decision_table() {
    use EditSignal::*;
    use PasswordVerdict::*;
    for u in [Some(true), Some(false), None] {
        for e in [EditSignal::Password, EditNotPassword, NotAnEdit, Unknown] {
            let want = match (u, e) {
                (Some(true), _) | (_, EditSignal::Password) => PasswordVerdict::Password,
                (Some(false), _) => NotPassword,
                // The only pass without a readable IsPassword: a positively read plain edit.
                (None, EditNotPassword) => NotPassword,
                (None, _) => PasswordVerdict::Password,
            };
            let got = password_verdict(PasswordSignals { uia_is_password: u, edit: e });
            assert_eq!(got, want, "uia {u:?} edit {e:?}");
        }
    }
    // Explicit fail-closed rows.
    let p = |u, e| password_verdict(PasswordSignals { uia_is_password: u, edit: e });
    assert_eq!(p(None, NotAnEdit), PasswordVerdict::Password);
    assert_eq!(p(None, Unknown), PasswordVerdict::Password);
}

#[test]
fn t8_edit_style_applies_only_to_edit_classes() {
    for c in ["Edit", "EDIT", "WindowsForms10.EDIT.app.0.141b42a_r9_ad1", "RichEdit20W", "RICHEDIT50W", "TEdit"] {
        assert!(edit_style_applies(c), "{c}");
    }
    for c in ["Button", "Chrome_RenderWidgetHostHWND", "RichEditD2DPT_x", "Static", ""] {
        // RichEditD2DPT (Win11 Notepad) starts with "richedit": it IS a RichEdit, accepted.
        if c.to_ascii_lowercase().starts_with("richedit") {
            continue;
        }
        assert!(!edit_style_applies(c), "{c}");
    }
}

#[test]
fn t8_focus_change_returns_none_without_side_effects() {
    let f = fake_with_copy("x");
    f.w().foreground = Some(0x7777);
    let o = run(&f, &target(), &SelectionPolicy::default());
    assert_eq!(o.reason, Some(NoText::FocusChanged));
    assert_never_touched(&f);

    let f = fake_with_copy("x");
    f.w().foreground = None;
    assert_eq!(run(&f, &target(), &SelectionPolicy::default()).reason, Some(NoText::FocusChanged));

    // Root walk exhausted: the focused element's process is the proof.
    for pid in [None, Some(FOREIGN_PID)] {
        let f = fake_with_copy("x");
        f.w().focused_root = None;
        f.w().focused_pid = pid;
        assert_eq!(run(&f, &target(), &SelectionPolicy::default()).reason, Some(NoText::FocusChanged));
        assert_never_touched(&f);
    }
    let f = fake_with_copy("x");
    f.w().focused_root = None;
    f.w().uia = Ok(UiaSelection::Text("ok".into()));
    assert_eq!(run(&f, &target(), &SelectionPolicy::default()).source, Some(Source::Uia));

    let f = fake_with_copy("x");
    f.w().focused_root = Some(0x7777);
    assert_eq!(run(&f, &target(), &SelectionPolicy::default()).reason, Some(NoText::FocusChanged));
    assert_never_touched(&f);
}

#[test]
fn t8_focus_rule_table() {
    let t = target();
    let fi = |fg, root| FocusInfo { foreground_hwnd: fg, focused_root_hwnd: root, focused_pid: None, password: Default::default() };
    assert!(focus_ok(&t, &fi(Some(TARGET_HWND), Some(TARGET_HWND))));
    assert!(!focus_ok(&t, &fi(Some(TARGET_HWND), None)), "unknown focused element fails closed");
    assert!(!focus_ok(&t, &fi(Some(TARGET_HWND), Some(1))));
    assert!(!focus_ok(&t, &fi(Some(1), Some(TARGET_HWND))));
    assert!(!focus_ok(&t, &fi(None, None)));
    let with_pid = |pid| FocusInfo { foreground_hwnd: Some(TARGET_HWND), focused_root_hwnd: None, focused_pid: pid, password: Default::default() };
    assert!(focus_ok(&t, &with_pid(Some(TARGET_PID))));
    assert!(!focus_ok(&t, &with_pid(Some(FOREIGN_PID))));
    let uwp = Target { app_pid: Some(77), ..target() };
    assert!(focus_ok(&uwp, &with_pid(Some(77))), "UWP content process counts");
}

#[test]
fn t8_uia_text_wins_and_clipboard_untouched() {
    let f = fake_with_copy("from clipboard");
    f.w().uia = Ok(UiaSelection::Text("from\0 UIA".into()));
    let o = run(&f, &target(), &SelectionPolicy::default());
    assert_eq!(o.text.unwrap().as_str(), "from UIA", "NUL stripped");
    assert_eq!(o.source, Some(Source::Uia));
    assert_never_touched(&f);
}

#[test]
fn t8_uia_text_is_capped() {
    let f = fake_with_copy("x");
    f.w().uia = Ok(UiaSelection::Text("é".repeat(50)));
    let p = SelectionPolicy { max_chars: 10, ..SelectionPolicy::default() };
    let t = run(&f, &target(), &p).text.unwrap();
    assert_eq!(t.as_str(), "é".repeat(10));
    assert!(t.truncated());
}

#[test]
fn t8_uia_empty_selection_is_trusted() {
    let f = fake_with_copy("whole line copied by editor");
    f.w().uia = Ok(UiaSelection::Empty);
    let o = run(&f, &target(), &SelectionPolicy::default());
    assert_eq!(o.reason, Some(NoText::NothingSelected));
    assert_never_touched(&f);
}

#[test]
fn t8_uia_unsupported_falls_back_to_clipboard_and_restores() {
    for uia in [Ok(UiaSelection::Unsupported), Err(ProbeError)] {
        let f = fake_with_copy("copied text");
        f.w().uia = uia;
        let o = run(&f, &target(), &SelectionPolicy::default());
        assert_eq!(o.text.unwrap().as_str(), "copied text");
        assert_eq!(o.source, Some(Source::Clipboard));
        assert_eq!(o.clipboard, ClipboardReport::Restored);
        assert_eq!(text_of(&f.w().content).as_deref(), Some("ORIGINAL"));
    }
}

#[test]
fn t8_empty_uia_not_trusted_falls_back() {
    let f = fake_with_copy("copied");
    f.w().uia = Ok(UiaSelection::Empty);
    let p = SelectionPolicy { trust_empty_uia: false, ..SelectionPolicy::default() };
    assert_eq!(run(&f, &target(), &p).source, Some(Source::Clipboard));
}

#[test]
fn t8_fallback_off() {
    let f = fake_with_copy("x");
    let p = SelectionPolicy { clipboard_fallback: false, ..SelectionPolicy::default() };
    assert_eq!(run(&f, &target(), &p).reason, Some(NoText::FallbackOff));
    assert_never_touched(&f);
}

#[test]
fn t8_terminal_gets_no_ctrl_c() {
    let terminals = [
        ("ConsoleWindowClass", "cmd.exe"),
        ("CASCADIA_HOSTING_WINDOW_CLASS", "WindowsTerminal.exe"),
        ("PuTTY", "putty.exe"),
        ("Whatever", "wezterm-gui.exe"),
        ("Chrome_WidgetWin_1", "Code.exe"),
        ("SunAwtFrame", "idea64.exe"),
        ("x", "MobaXterm.exe"),
    ];
    for (class, proc_) in terminals {
        assert!(is_terminal(class, proc_));
        let f = fake_with_copy("x");
        let t = Target { class_name: class.into(), process_name: proc_.into(), ..target() };
        assert_eq!(run(&f, &t, &SelectionPolicy::default()).reason, Some(NoText::Terminal));
        assert_never_touched(&f);
    }
    assert!(!is_terminal("Notepad", "notepad.exe"));
    assert!(!is_terminal("Chrome_WidgetWin_1", "chrome.exe"));
}

#[test]
fn t8_held_modifiers_block_the_keystroke() {
    let f = fake_with_copy("x");
    f.w().modifiers_until = ms(10_000);
    let o = run(&f, &target(), &SelectionPolicy::default());
    assert_eq!(o.reason, Some(NoText::ModifiersHeld));
    assert_never_touched(&f);
    assert!(f.w().now <= ms(650), "bounded wait");
}

#[test]
fn t8_released_modifiers_then_copy() {
    let f = fake_with_copy("after release");
    f.w().modifiers_until = ms(120);
    let o = run(&f, &target(), &SelectionPolicy::default());
    assert_eq!(o.text.unwrap().as_str(), "after release");
    assert_eq!(o.clipboard, ClipboardReport::Restored);
}

#[test]
fn t8_clipboard_failure_reason_is_reported() {
    let f = Fakes::new(vec![text_item("ORIGINAL")]);
    let o = run(&f, &target(), &SelectionPolicy::default());
    assert_eq!(o.reason, Some(NoText::Clipboard(DanceFailure::TimedOut)));
    assert_eq!(o.clipboard, ClipboardReport::NotChanged);
}

#[test]
fn t8_outcome_debug_never_shows_text() {
    let f = fake_with_copy("x");
    f.w().uia = Ok(UiaSelection::Text("TOPSECRET-VALUE".into()));
    let o = run(&f, &target(), &SelectionPolicy::default());
    let dbg = format!("{o:?}");
    assert!(!dbg.contains("TOPSECRET"), "{dbg}");
    assert!(dbg.contains("chars"));
}
