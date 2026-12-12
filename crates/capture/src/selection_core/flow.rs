//! The selection reader as a trait-driven function (`read_selection`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use super::clipboard::{copy_dance_with, Clipboard, ClipboardReport, DanceFailure, LateWatch};
use super::hygiene::{clean_text, CapturedText, MAX_SELECTION_CHARS};
use super::password::{password_verdict, PasswordSignals, PasswordVerdict};

/// The window that was foreground when the hotkey fired. Captured by the hotkey handler
/// BEFORE any window of ours can appear. `hwnd` is the raw `HWND` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub hwnd: isize,
    pub pid: u32,
    /// Window class of the top-level window (e.g. `Chrome_WidgetWin_1`).
    pub class_name: String,
    /// Executable file name, lower case (e.g. `chrome.exe`).
    pub process_name: String,
    /// UWP: the process of the app content (CoreWindow child) when the top-level window belongs
    /// to `ApplicationFrameHost.exe`. Its clipboard writes count as the target's.
    pub app_pid: Option<u32>,
    /// The target runs at a higher integrity level than we do, or its level could not be read.
    /// UIPI then drops our keystroke silently; no late-copy watch is started.
    pub higher_integrity: bool,
}

impl Target {
    /// Top-level window owned by the UWP frame host.
    pub fn is_uwp_host(&self) -> bool {
        self.process_name.eq_ignore_ascii_case("applicationframehost.exe")
    }

    fn owns(&self, pid: u32) -> bool {
        pid == self.pid || self.app_pid == Some(pid)
    }
}

/// Facts about focus at read time. `None` = could not be determined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FocusInfo {
    /// `GetForegroundWindow()` now.
    pub foreground_hwnd: Option<isize>,
    /// Top-level (root) window of the focused UIA element; `None` = the walk found none.
    pub focused_root_hwnd: Option<isize>,
    /// UIA `ProcessId` of the focused element: the proof used when the root is unknown.
    pub focused_pid: Option<u32>,
    pub password: PasswordSignals,
}

/// Result of the UI Automation TextPattern probe. The raw text is not cleaned yet.
#[derive(Clone, PartialEq, Eq)]
pub enum UiaSelection {
    /// Selected text (all ranges joined with a line break).
    Text(String),
    /// TextPattern is supported and the selection is empty.
    Empty,
    /// The focused element has no TextPattern (or no selection support).
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// The foreground window is no longer the target: the keystroke was NOT sent.
    ForegroundChanged,
    /// `SendInput` was blocked (UIPI: the target runs elevated) or failed.
    Blocked,
}

/// UI Automation, as the reader needs it.
pub trait UiaProvider {
    fn focus_info(&mut self, target: &Target) -> FocusInfo;
    /// TextPattern selection of the focused element, at most `max_chars` characters per range.
    fn text_selection(&mut self, max_chars: usize) -> Result<UiaSelection, ProbeError>;
}

/// Keyboard, as the reader needs it.
pub trait KeySender {
    /// Any of Ctrl, Shift, Alt, Win is physically held now.
    fn modifiers_held(&mut self) -> bool;
    /// Sends Ctrl+C to the foreground window, but only if it is still `target`
    /// (checked immediately before the input).
    fn send_copy(&mut self, target: &Target) -> Result<(), KeyError>;
}

/// Time source. Real: `Instant` + `thread::sleep`; tests: virtual time.
pub trait Clock {
    fn now(&self) -> Duration;
    fn sleep(&self, d: Duration);
}

/// Timeouts and caps of the clipboard fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitPolicy {
    /// How long we wait for the user to release the hotkey's modifiers before Ctrl+C.
    pub modifier_release_timeout: Duration,
    /// How long we wait for the app to put the copy on the clipboard.
    pub copy_timeout: Duration,
    pub poll_interval: Duration,
    /// How long we retry when another window holds the clipboard open.
    pub open_retry_budget: Duration,
    /// Larger clipboard contents are not touched (fallback skipped).
    pub max_snapshot_bytes: usize,
    /// How long, after the answer, we keep watching for a late copy (clipboard module docs).
    pub late_watch: Duration,
}

impl Default for WaitPolicy {
    fn default() -> Self {
        Self {
            modifier_release_timeout: Duration::from_millis(600),
            copy_timeout: Duration::from_millis(500),
            poll_interval: Duration::from_millis(10),
            open_retry_budget: Duration::from_millis(400),
            max_snapshot_bytes: 64 * 1024 * 1024,
            late_watch: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionPolicy {
    pub max_chars: usize,
    /// Try UI Automation first (off only in tests that force the clipboard path).
    pub use_uia: bool,
    pub clipboard_fallback: bool,
    /// TextPattern supported + empty selection = nothing selected; no clipboard fallback
    /// (avoids side effects such as editors that copy the whole line on Ctrl+C).
    pub trust_empty_uia: bool,
    pub wait: WaitPolicy,
    /// The caller waits at most this long for an answer (Windows `read_selection`); after it the
    /// worker is cancelled and can no longer send a keystroke. Worst case: a slow UIA provider
    /// plus a slow copy can pass this deadline although a valid answer was on its way; that
    /// answer is thrown away (the clipboard is still restored by the worker).
    pub overall_timeout: Duration,
}

impl Default for SelectionPolicy {
    fn default() -> Self {
        Self {
            max_chars: MAX_SELECTION_CHARS,
            use_uia: true,
            clipboard_fallback: true,
            trust_empty_uia: true,
            wait: WaitPolicy::default(),
            overall_timeout: Duration::from_millis(2_500),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Uia,
    Clipboard,
}

/// Why no text came back. Contains no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoText {
    /// The hotkey's window is no longer foreground (or focus moved to another window).
    FocusChanged,
    /// Password field, or focus could not be identified (fail closed).
    Password,
    /// TextPattern says nothing is selected.
    NothingSelected,
    /// UIA gave nothing and the clipboard fallback is switched off.
    FallbackOff,
    /// Terminal window: Ctrl+C would interrupt the running program, so no fallback.
    Terminal,
    /// The hotkey's modifiers stayed held; Ctrl+C would have become another shortcut.
    ModifiersHeld,
    Clipboard(DanceFailure),
    /// The reader thread failed (Windows: COM or thread error). No keystroke was sent after it.
    Internal,
    /// No answer within `overall_timeout`; the worker was cancelled (no keystroke after that).
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionOutcome {
    pub text: Option<CapturedText>,
    pub source: Option<Source>,
    pub reason: Option<NoText>,
    pub clipboard: ClipboardReport,
}

impl SelectionOutcome {
    pub(crate) fn none(reason: NoText) -> Self {
        Self { text: None, source: None, reason: Some(reason), clipboard: ClipboardReport::Untouched }
    }
}

/// Window classes and processes where Ctrl+C means "interrupt" when nothing is selected.
pub fn is_terminal(class_name: &str, process_name: &str) -> bool {
    const CLASSES: &[&str] =
        &["consolewindowclass", "cascadia_hosting_window_class", "mintty", "putty", "virtualconsoleclass"];
    const PROCESSES: &[&str] = &[
        "windowsterminal.exe",
        "openconsole.exe",
        "conhost.exe",
        "putty.exe",
        "kitty.exe",
        "mintty.exe",
        "alacritty.exe",
        "wezterm-gui.exe",
        "conemu.exe",
        "conemu64.exe",
        "tabby.exe",
        "hyper.exe",
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "wsl.exe",
        "bash.exe",
        "ssh.exe",
        // Editors and IDEs with built-in terminals (Ctrl+C there interrupts; in the editor
        // without a selection it copies the whole line). UIA still reads their selection.
        "code.exe",
        "code - insiders.exe",
        "cursor.exe",
        "idea64.exe",
        "pycharm64.exe",
        "webstorm64.exe",
        "rider64.exe",
        "clion64.exe",
        "goland64.exe",
        "phpstorm64.exe",
        "rubymine64.exe",
        "datagrip64.exe",
        "studio64.exe",
        "warp.exe",
        "mobaxterm.exe",
        "termius.exe",
        "securecrt.exe",
    ];
    let c = class_name.to_ascii_lowercase();
    let p = process_name.to_ascii_lowercase();
    CLASSES.contains(&c.as_str()) || PROCESSES.contains(&p.as_str())
}

/// Focus rule: the foreground window must still be the hotkey's window, and the focused
/// element must be known to belong to it: its root window is the target, or (root unknown)
/// its process is the target's. Anything unknown = changed (fail closed).
pub fn focus_ok(target: &Target, f: &FocusInfo) -> bool {
    if f.foreground_hwnd != Some(target.hwnd) {
        return false;
    }
    match f.focused_root_hwnd {
        Some(r) => r == target.hwnd,
        None => f.focused_pid.is_some_and(|p| target.owns(p)),
    }
}

/// Runs `work` on its own thread and waits at most `timeout` for the answer it sends.
/// On timeout `cancel` is set and `None` returned; the thread is left to finish on its own
/// (it must check `cancel` before any side effect). After sending its answer the worker may go
/// on (the late-copy watcher) without holding up the caller.
pub fn run_with_deadline<R, F>(timeout: Duration, cancel: Arc<AtomicBool>, work: F) -> Option<R>
where
    R: Send + 'static,
    F: FnOnce(Arc<AtomicBool>, mpsc::Sender<R>) + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let c = cancel.clone();
    if std::thread::Builder::new().name("selection".into()).spawn(move || work(c, tx)).is_err() {
        return None;
    }
    match rx.recv_timeout(timeout) {
        Ok(r) => Some(r),
        Err(_) => {
            cancel.store(true, Ordering::SeqCst);
            None
        }
    }
}

/// Reads the user's selection in `target`. Never moves focus. The second value, when present,
/// must be run with `clipboard::watch_late_copy` after the answer is delivered. `inherited` is
/// the state of a stopped earlier watcher; it is returned again on every early return.
#[allow(clippy::too_many_arguments)]
pub fn read_selection<U, K, C, T>(
    target: &Target,
    uia: &mut U,
    keys: &mut K,
    clip: &mut C,
    clock: &T,
    policy: &SelectionPolicy,
    cancel: &AtomicBool,
    inherited: Option<LateWatch>,
) -> (SelectionOutcome, Option<LateWatch>)
where
    U: UiaProvider,
    K: KeySender,
    C: Clipboard,
    T: Clock,
{
    let focus = uia.focus_info(target);
    if !focus_ok(target, &focus) {
        return none_with(inherited.clone(), NoText::FocusChanged);
    }
    if password_verdict(focus.password) == PasswordVerdict::Password {
        return none_with(inherited.clone(), NoText::Password);
    }

    if policy.use_uia {
        match uia.text_selection(policy.max_chars) {
            Ok(UiaSelection::Text(raw)) => match clean_text(&raw, policy.max_chars) {
                Some(text) => {
                    let o = SelectionOutcome {
                        text: Some(text),
                        source: Some(Source::Uia),
                        reason: None,
                        clipboard: ClipboardReport::Untouched,
                    };
                    return (o, inherited);
                }
                None if policy.trust_empty_uia => return none_with(inherited.clone(), NoText::NothingSelected),
                None => {}
            },
            Ok(UiaSelection::Empty) if policy.trust_empty_uia => {
                return none_with(inherited.clone(), NoText::NothingSelected)
            }
            Ok(_) | Err(ProbeError) => {}
        }
    }

    if !policy.clipboard_fallback {
        return none_with(inherited.clone(), NoText::FallbackOff);
    }
    if is_terminal(&target.class_name, &target.process_name) {
        return none_with(inherited.clone(), NoText::Terminal);
    }

    // The hotkey's own modifiers may still be down: Ctrl+C would arrive as Ctrl+Shift+C or
    // Ctrl+Alt+C (AltGr on some layouts types a character). Wait, bounded; never inject key-ups.
    let start = clock.now();
    while keys.modifiers_held() {
        if clock.now().saturating_sub(start) >= policy.wait.modifier_release_timeout {
            return none_with(inherited.clone(), NoText::ModifiersHeld);
        }
        clock.sleep(policy.wait.poll_interval);
    }

    let r = copy_dance_with(clip, keys, clock, target, policy.max_chars, &policy.wait, cancel, inherited);
    let outcome = SelectionOutcome {
        source: r.text.as_ref().map(|_| Source::Clipboard),
        text: r.text,
        reason: r.failure.map(NoText::Clipboard),
        clipboard: r.report,
    };
    (outcome, r.late)
}

fn none_with(late: Option<LateWatch>, reason: NoText) -> (SelectionOutcome, Option<LateWatch>) {
    (SelectionOutcome::none(reason), late)
}
