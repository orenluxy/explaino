//! The selection is read only after the blocklist; our own windows are never the target.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use appcore::ports::CapturePrimer;
use appcore::target::{is_own, pick_target, Pick, PrimeBackend, PrimeWindow, SelectionPrimer};
use capture::blocklist::WindowInfo;
use capture::geometry::ZWindow;
use contracts::{BlockAction, BlockRule, Rect, Settings};
use engine::fakes::FakeSettings;

const OWN: u32 = 77;

struct Backend {
    fg: Mutex<Option<PrimeWindow>>,
    reads: AtomicUsize,
}

impl Backend {
    fn new(process: &str, title: &str, url: Option<&str>, pid: u32) -> Arc<Self> {
        let w = PrimeWindow {
            hwnd: 4242,
            pid,
            info: WindowInfo { process_name: process.into(), title: title.into(), url: url.map(String::from) },
        };
        Arc::new(Self { fg: Mutex::new(Some(w)), reads: AtomicUsize::new(0) })
    }
}

impl PrimeBackend for Backend {
    fn foreground(&self) -> Option<PrimeWindow> {
        self.fg.lock().unwrap().clone()
    }
    fn read_selection(&self, _w: &PrimeWindow) -> Option<String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Some("the selected words".into())
    }
}

fn primer(b: &Arc<Backend>, rules: Vec<BlockRule>) -> SelectionPrimer {
    let s = Settings { block_rules: rules, ..Settings::default() };
    SelectionPrimer::new(Arc::new(FakeSettings::new(s)), b.clone(), OWN)
}

fn rule(p: &str, a: BlockAction) -> BlockRule {
    BlockRule { pattern: p.into(), action: a }
}

#[test]
fn allowed_window_is_read_once_and_remembered() {
    let b = Backend::new("notepad.exe", "notes", None, 10);
    let p = primer(&b, vec![]);
    p.prime();
    assert_eq!(b.reads.load(Ordering::SeqCst), 1);
    assert_eq!(p.window().unwrap().hwnd, 4242);
    assert_eq!(p.take_text("NOTEPAD.EXE").as_deref(), Some("the selected words"), "process compared case-insensitively");
    assert_eq!(p.take_text("notepad.exe"), None, "the text is used once");
    assert!(p.window().is_some(), "the window stays remembered");
}

#[test]
fn a_blocked_window_is_never_read_and_the_primer_is_cleared() {
    // A default entry (a password manager) and a user rule.
    for (proc_, title) in [("keepass.exe", "db"), ("notepad.exe", "my secret plans")] {
        let b = Backend::new(proc_, title, None, 10);
        let p = primer(&b, vec![rule("*secret*", BlockAction::Never)]);
        // something allowed was primed before
        *b.fg.lock().unwrap() = Some(PrimeWindow {
            hwnd: 1,
            pid: 10,
            info: WindowInfo { process_name: "notepad.exe".into(), title: "fine".into(), url: None },
        });
        p.prime();
        assert_eq!(b.reads.load(Ordering::SeqCst), 1);
        *b.fg.lock().unwrap() = Some(PrimeWindow {
            hwnd: 2,
            pid: 10,
            info: WindowInfo { process_name: proc_.into(), title: title.into(), url: None },
        });
        p.prime();
        assert_eq!(b.reads.load(Ordering::SeqCst), 1, "{proc_}/{title}: no read for a blocked window");
        assert!(p.window().is_none(), "the earlier window is forgotten");
        assert_eq!(p.take_text(proc_), None);
    }
}

#[test]
fn a_blocked_url_is_never_read() {
    let b = Backend::new("chrome.exe", "tab", Some("https://mybank.example/login"), 10);
    let p = primer(&b, vec![rule("*mybank*", BlockAction::Never)]);
    p.prime();
    assert_eq!(b.reads.load(Ordering::SeqCst), 0);
}

#[test]
fn ask_first_is_remembered_but_not_read() {
    let b = Backend::new("notepad.exe", "notes", None, 10);
    let p = primer(&b, vec![rule("notepad.exe", BlockAction::AskFirst)]);
    p.prime();
    assert_eq!(b.reads.load(Ordering::SeqCst), 0, "not read until the user agrees");
    assert!(p.window().is_some());
    assert_eq!(p.take_text("notepad.exe"), None);
}

#[test]
fn unreadable_settings_or_unknown_process_or_our_own_window_read_nothing() {
    let b = Backend::new("notepad.exe", "n", None, 10);
    let s = FakeSettings::new(Settings::default());
    *s.0.lock().unwrap() = Err(engine::traits::StoreFault);
    let p = SelectionPrimer::new(Arc::new(s), b.clone(), OWN);
    p.prime();
    assert_eq!(b.reads.load(Ordering::SeqCst), 0, "settings unreadable: fail closed");

    let b = Backend::new("", "n", None, 10);
    primer(&b, vec![]).prime();
    assert_eq!(b.reads.load(Ordering::SeqCst), 0, "unknown process");

    let b = Backend::new("ownapp.exe", "popup", None, OWN);
    let p = primer(&b, vec![]);
    p.prime();
    assert_eq!(b.reads.load(Ordering::SeqCst), 0, "our own window");
    assert!(p.window().is_none());
}

#[test]
fn clear_forgets_everything() {
    let b = Backend::new("notepad.exe", "n", None, 10);
    let p = primer(&b, vec![]);
    p.prime();
    p.clear();
    assert!(p.window().is_none());
    assert_eq!(p.take_text("notepad.exe"), None);
}

fn z(pid: u32, hwnd: isize, rect: Rect) -> ZWindow {
    ZWindow {
        info: WindowInfo { process_name: "x.exe".into(), title: String::new(), url: None },
        pid,
        hwnd,
        rect,
        opaque: true,
    }
}
fn rc(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect { x, y, width: w, height: h }
}

#[test]
fn a_foreground_of_ours_is_never_the_target() {
    // another app in front: it is the target
    assert_eq!(pick_target(Some(10), OWN, Some(5), &[]), Pick::Foreground);
    // our popup in front: the remembered window is the target
    assert_eq!(pick_target(Some(OWN), OWN, Some(5), &[]), Pick::Window(5));
    // our popup in front and nothing known at all: refuse
    assert_eq!(pick_target(Some(OWN), OWN, None, &[]), Pick::Refuse);
    assert_eq!(pick_target(None, OWN, None, &[]), Pick::Refuse);
}

#[test]
fn with_nothing_remembered_the_front_most_other_window_is_the_target() {
    let mut translucent = z(10, 6, rc(0, 0, 100, 100));
    translucent.opaque = false;
    let zs = vec![z(OWN, 1, rc(0, 0, 1920, 1080)), translucent, z(10, 2, rc(0, 0, 500, 500)), z(11, 3, rc(0, 0, 800, 800))];
    assert_eq!(pick_target(Some(OWN), OWN, None, &zs), Pick::Window(2), "skips ours and the click-through one");
    assert_eq!(pick_target(Some(OWN), OWN, Some(9), &zs), Pick::Window(9), "the remembered window wins over a guess");
    assert_eq!(pick_target(Some(OWN), OWN, None, &[z(OWN, 1, rc(0, 0, 9, 9))]), Pick::Refuse, "only our windows: refuse");
}

fn win_info(p: &str, url: Option<&str>) -> WindowInfo {
    WindowInfo { process_name: p.into(), title: "t".into(), url: url.map(String::from) }
}

#[test]
fn ask_first_at_capture_time_needs_the_consent_to_have_been_for_the_same_app() {
    use appcore::target::capture_allowed;
    let ask = capture::blocklist::Blocklist::from_rules(&[rule("notepad.exe", BlockAction::AskFirst)]).unwrap();
    let plain = capture::blocklist::Blocklist::from_rules(&[]).unwrap();
    let np = win_info("notepad.exe", None);
    let other = win_info("calc.exe", None);
    assert!(capture_allowed(&plain, &other, &other), "allow passes");
    assert!(capture_allowed(&ask, &np, &np), "consent was given for this ask-first app");
    assert!(!capture_allowed(&ask, &other, &np), "the engine saw an allowed app; the rule turned ask-first since");
    let never = capture::blocklist::Blocklist::from_rules(&[rule("notepad.exe", BlockAction::Never)]).unwrap();
    assert!(!capture_allowed(&never, &np, &np));
}

#[test]
fn own_windows_are_recognised_by_pid_only() {
    assert!(is_own(&z(OWN, 1, rc(0, 0, 1, 1)), OWN));
    assert!(!is_own(&z(10, 1, rc(0, 0, 1, 1)), OWN));
    assert!(!is_own(&z(0, 1, rc(0, 0, 1, 1)), 0), "pid 0 is unknown, not ours");
}

#[test]
fn text_primed_for_one_program_is_never_given_to_another() {
    let b = Backend::new("notepad.exe", "notes", None, 10);
    let p = primer(&b, vec![]);
    p.prime();
    assert_eq!(p.take_text("bank.exe"), None, "another process gets nothing");
    assert_eq!(p.take_text(""), None);
    assert_eq!(p.take_text("notepad.exe").as_deref(), Some("the selected words"), "and the refusal did not use it up");
}

#[test]
fn an_unreadable_window_list_refuses_a_capture() {
    use engine::traits::CaptureFault;
    let ok: Result<Vec<u8>, ()> = Ok(vec![1]);
    assert_eq!(appcore::target::require_window_list(ok).unwrap(), vec![1]);
    let empty: Result<Vec<u8>, ()> = Ok(vec![]);
    assert_eq!(appcore::target::require_window_list(empty).unwrap(), Vec::<u8>::new(), "an empty list is a list");
    let bad: Result<Vec<u8>, &str> = Err("more than 512 windows");
    assert!(matches!(appcore::target::require_window_list(bad), Err(CaptureFault::Unavailable)));
}
