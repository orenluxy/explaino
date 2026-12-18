//! Launch and exit rules as plain data and functions (the revert watchdog contract of
//! `crates/updater/src/revert.rs`, "How the Tauri layer calls this"). Pure: tested on Linux.
//!
//! The rules, in one place:
//! - `on_start` runs first, in the primary instance only ([`single_instance_name`] decides who is primary);
//! - the app counts as started when a page mounted and called the `ui_ready` command ([`Lifecycle::ui_ready`]);
//!   `PageLoadEvent::Finished` is NOT used (wry fires it on error pages too). This app has no
//!   visible main window at launch (every window starts hidden, the user meets the tray), so "the main
//!   window was shown" is replaced by "a page of the app rendered once". DECISION FOR THE PRODUCT OWNER:
//!   if "shown" must mean a visible window, change only [`Lifecycle::mark_ui_ready`]'s caller;
//! - `mark_clean_exit` only when the page rendered AND the user asked for the exit ([`Lifecycle::user_exit`]).
//!   Never on a panic, an error path or an early exit: those code paths never touch [`Lifecycle`].

use std::sync::atomic::{AtomicBool, Ordering};

/// Name of the per-user single-instance mutex. `identifier` comes from `tauri.conf.json`
/// (no product name in Rust source). `Local\` = this login session only.
pub fn single_instance_name(identifier: &str) -> String {
    let clean: String = identifier.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
    format!("Local\\{clean}.single-instance")
}

/// True when the version text of the running build can be used by the watchdog.
/// (`updater::about::about` is the parser; this only exists so a bad config is a typed `None`.)
pub fn running_version(text: &str) -> Option<updater::about::AboutInfo> {
    updater::about::about(text, None).ok()
}

/// The data folder: `<LOCALAPPDATA>\<identifier>`, the same place Tauri's `app_local_data_dir()` names
/// (and the folder the installer's "delete data" step removes). ONE function, used before the app is
/// built (watchdog) and by `setup` (the app itself), so the two can never disagree.
pub fn data_dir_from(local_app_data: &std::ffi::OsStr, identifier: &str) -> std::path::PathBuf {
    std::path::Path::new(local_app_data).join(identifier)
}

/// Try `try_once` again and again while the old process may still hold the single-instance name
/// (quit then relaunch within a second). `budget / step` attempts, `sleep(step)` between them.
/// `None` = still taken after the whole budget: this really is a second instance.
pub fn acquire_with_retry<T>(
    mut try_once: impl FnMut() -> Option<T>,
    mut sleep: impl FnMut(std::time::Duration),
    budget: std::time::Duration,
    step: std::time::Duration,
) -> Option<T> {
    let attempts = if step.is_zero() { 1 } else { (budget.as_millis() / step.as_millis().max(1)) as u64 + 1 };
    for i in 0..attempts {
        if let Some(v) = try_once() {
            return Some(v);
        }
        if i + 1 < attempts {
            sleep(step);
        }
    }
    None
}

/// Run `op` up to `tries` times, `sleep(step)` between failures; the first `Ok` wins, else the last error.
/// For the one-shot "healthy" mark: a transient write error (a virus scanner holding the file) must not
/// leave the launch unconfirmed for the whole run.
pub fn retry_ok<E>(
    mut op: impl FnMut() -> Result<(), E>,
    mut sleep: impl FnMut(std::time::Duration),
    tries: u32,
    step: std::time::Duration,
) -> Result<(), E> {
    let tries = tries.max(1);
    let mut last = op();
    for _ in 1..tries {
        if last.is_ok() {
            break;
        }
        sleep(step);
        last = op();
    }
    last
}

pub const HEALTHY_TRIES: u32 = 5;
pub const HEALTHY_RETRY_STEP: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a second instance waits for the name before it gives up, and the pause between tries.
pub const INSTANCE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
pub const INSTANCE_STEP: std::time::Duration = std::time::Duration::from_millis(250);

/// The first-run wizard opens when two things are both true: startup decided it is wanted
/// (`App::wizard_needed`) and the wizard page rendered (`ui_ready` from the `wizard` window). They happen
/// in either order (a page may call `ui_ready` before `setup` ends), so each side records itself and the
/// SECOND one gets `true`, exactly once: the wizard is never shown blank and never twice.
#[derive(Debug, Default)]
pub struct WizardGate(std::sync::atomic::AtomicU8);

impl WizardGate {
    const WANTED: u8 = 1;
    const PAGE: u8 = 2;

    /// Startup says the wizard is wanted. `true` = the page was ready first: show it now.
    pub fn want(&self) -> bool {
        self.set(Self::WANTED, Self::PAGE)
    }

    /// The wizard page rendered. `true` = startup wanted it first: show it now.
    pub fn page_ready(&self) -> bool {
        self.set(Self::PAGE, Self::WANTED)
    }

    fn set(&self, mine: u8, other: u8) -> bool {
        let before = self.0.fetch_or(mine, Ordering::SeqCst);
        before & mine == 0 && before & other != 0
    }
}

/// "A region overlay is open". `start_region_marking` arms it before the window shows; `region_done` and
/// `region_cancel` take it, exactly once. A command that finds it unarmed is stale or forged (a page that
/// is not in a region session) and does nothing: no hide, no capture request.
#[derive(Debug, Default)]
pub struct RegionGate(std::sync::atomic::AtomicBool);

impl RegionGate {
    pub fn arm(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// `true` once per `arm`.
    pub fn take(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

/// What a launch needs from the outside. `run.rs` implements it with the real Tauri and Win32 calls;
/// the tests implement it with a recorder, so the ORDER is checked on Linux.
pub trait LaunchPorts {
    /// Take the single-instance name. `false` = another instance runs.
    fn acquire_instance(&mut self) -> bool;
    /// `Watchdog::on_start`. Counts this launch; must come before anything that can crash.
    fn watchdog_start(&mut self) -> crate::updater::StartAction;
    /// `Watchdog::track` then `mark_installed` (first launch of an update).
    fn after_start(&mut self);
    /// Build the windows and the webviews (the step that can crash on a bad WebView2).
    fn build_app(&mut self);
    /// The event loop. Returns when the app exits.
    fn run_app(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchEnd {
    /// Another instance holds the name: nothing was counted, nothing was built.
    SecondInstance,
    /// A revert ran: the app was not built.
    Reverted,
    Ran,
}

/// The launch order, in one place. A second instance touches nothing; the watchdog counts the
/// launch BEFORE the app is built, so a build crash is a counted failed start.
pub fn launch(p: &mut dyn LaunchPorts) -> LaunchEnd {
    if !p.acquire_instance() {
        return LaunchEnd::SecondInstance;
    }
    if p.watchdog_start() == crate::updater::StartAction::Stop {
        return LaunchEnd::Reverted;
    }
    p.after_start();
    p.build_app();
    p.run_app();
    LaunchEnd::Ran
}

/// What closing a window (Alt+F4, taskbar) does. Windows are hidden, never destroyed (the app lives in
/// the tray); the popup also ends its appcore session, as the `popup_close` command does, and the preview
/// cancels its pending request, as the page's Cancel button does (else the engine waits for a decision forever).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Hide,
    ClosePopupSessionThenHide,
    ClosePreviewThenHide,
}

pub fn close_action(label: &str) -> CloseAction {
    if label == appcore::wire::names::POPUP {
        CloseAction::ClosePopupSessionThenHide
    } else if label == appcore::wire::names::PREVIEW {
        CloseAction::ClosePreviewThenHide
    } else {
        CloseAction::Hide
    }
}

/// The three facts the exit rule needs. All writes are one-way (false to true).
#[derive(Debug, Default)]
pub struct Lifecycle {
    ui_ready: AtomicBool,
    user_exit: AtomicBool,
}

impl Lifecycle {
    pub const fn new() -> Self {
        Self { ui_ready: AtomicBool::new(false), user_exit: AtomicBool::new(false) }
    }
    /// A page of the app mounted and said so (the `ui_ready` command). Not set by a page load event.
    pub fn mark_ui_ready(&self) {
        self.ui_ready.store(true, Ordering::SeqCst);
    }
    /// The user asked to quit (tray "Quit"). This is the ONLY writer; a panic hook never calls it.
    pub fn mark_user_exit(&self) {
        self.user_exit.store(true, Ordering::SeqCst);
    }
    pub fn ui_ready(&self) -> bool {
        self.ui_ready.load(Ordering::SeqCst)
    }
    pub fn user_exit(&self) -> bool {
        self.user_exit.load(Ordering::SeqCst)
    }
    /// `mark_clean_exit` is allowed.
    pub fn clean_exit_allowed(&self) -> bool {
        self.ui_ready() && self.user_exit()
    }
    /// `mark_healthy` is allowed: the pages rendered AND the time rule (`updater::healthy_due`) says due.
    pub fn healthy_allowed(&self, time_due: bool) -> bool {
        self.ui_ready() && time_due
    }
}

/// The app core, filled once at the end of `setup`. Tauri builds the config windows BEFORE `setup`, so a
/// hidden page (settings, wizard, popup...) can call a command before `App` exists. A plain
/// `State<Arc<App>>` then fails with "state not managed" and the page shows its load error the first time
/// the user opens it (owner's Windows test, settings window). Every core command waits here instead.
/// Managed before `build`, so the slot itself is always there.
pub struct CoreSlot<T> {
    value: std::sync::Mutex<Option<T>>,
    ready: std::sync::Condvar,
}

impl<T: Clone> Default for CoreSlot<T> {
    fn default() -> Self {
        Self { value: std::sync::Mutex::new(None), ready: std::sync::Condvar::new() }
    }
}

impl<T: Clone> CoreSlot<T> {
    /// Fill the slot. A second call is ignored (the first core wins). Wakes every waiter.
    pub fn set(&self, v: T) {
        let mut g = self.value.lock().unwrap_or_else(|p| p.into_inner());
        if g.is_none() {
            *g = Some(v);
        }
        drop(g);
        self.ready.notify_all();
    }

    /// The value now, without waiting.
    pub fn get(&self) -> Option<T> {
        self.value.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Wait up to `limit` for the value. Blocks: call it on the blocking pool, never on the UI thread.
    /// `None` only when `setup` did not finish in time (the command then fails with `not_ready`).
    pub fn wait(&self, limit: std::time::Duration) -> Option<T> {
        let deadline = std::time::Instant::now() + limit;
        let mut g = self.value.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(v) = g.as_ref() {
                return Some(v.clone());
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return None;
            }
            g = self.ready.wait_timeout(g, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_slot_a_command_before_setup_waits_and_gets_the_core() {
        // The race of the owner's first Settings open: the page asks before `setup` filled the slot.
        let slot = std::sync::Arc::new(CoreSlot::<u32>::default());
        assert_eq!(slot.get(), None);
        let s2 = slot.clone();
        let waiter = std::thread::spawn(move || s2.wait(std::time::Duration::from_secs(10)));
        std::thread::sleep(std::time::Duration::from_millis(50));
        slot.set(7);
        assert_eq!(waiter.join().unwrap(), Some(7), "an early command gets the core, not an error");
        slot.set(8);
        assert_eq!(slot.get(), Some(7), "the first core wins");
        assert_eq!(slot.wait(std::time::Duration::ZERO), Some(7));
    }

    #[test]
    fn core_slot_times_out_when_setup_never_finishes() {
        let slot = CoreSlot::<u32>::default();
        let t = std::time::Instant::now();
        assert_eq!(slot.wait(std::time::Duration::from_millis(30)), None);
        assert!(t.elapsed() >= std::time::Duration::from_millis(30));
    }

    #[derive(Default)]
    struct Rec {
        log: Vec<&'static str>,
        taken: bool,
        stop: bool,
    }
    impl LaunchPorts for Rec {
        fn acquire_instance(&mut self) -> bool {
            self.log.push("acquire");
            !self.taken
        }
        fn watchdog_start(&mut self) -> crate::updater::StartAction {
            self.log.push("on_start");
            if self.stop { crate::updater::StartAction::Stop } else { crate::updater::StartAction::Continue }
        }
        fn after_start(&mut self) {
            self.log.push("after_start");
        }
        fn build_app(&mut self) {
            self.log.push("build");
        }
        fn run_app(&mut self) {
            self.log.push("run");
        }
    }

    #[test]
    fn the_watchdog_counts_the_launch_before_the_app_is_built() {
        let mut r = Rec::default();
        assert_eq!(launch(&mut r), LaunchEnd::Ran);
        assert_eq!(r.log, ["acquire", "on_start", "after_start", "build", "run"]);
    }

    #[test]
    fn a_second_instance_touches_nothing() {
        let mut r = Rec { taken: true, ..Default::default() };
        assert_eq!(launch(&mut r), LaunchEnd::SecondInstance);
        assert_eq!(r.log, ["acquire"]);
    }

    #[test]
    fn a_revert_stops_before_the_build() {
        let mut r = Rec { stop: true, ..Default::default() };
        assert_eq!(launch(&mut r), LaunchEnd::Reverted);
        assert_eq!(r.log, ["acquire", "on_start"]);
    }

    #[test]
    fn the_data_dir_is_local_app_data_plus_identifier() {
        let d = data_dir_from(std::ffi::OsStr::new("C:\\Users\\u\\AppData\\Local"), "app.example.desktop");
        assert!(d.ends_with("app.example.desktop"));
        assert!(d.starts_with("C:\\Users\\u\\AppData\\Local"));
    }

    #[test]
    fn the_instance_name_is_retried_for_the_whole_budget_and_no_longer() {
        use std::time::Duration;
        let (mut tries, mut slept) = (0u32, Duration::ZERO);
        // Free on the 4th try: found, three pauses.
        let got = acquire_with_retry(
            || {
                tries += 1;
                (tries == 4).then_some(7)
            },
            |d| slept += d,
            INSTANCE_WAIT,
            INSTANCE_STEP,
        );
        assert_eq!((got, tries, slept), (Some(7), 4, INSTANCE_STEP * 3));
        // Never free: gives up after exactly the budget of pauses.
        let (mut tries, mut slept) = (0u32, Duration::ZERO);
        let got: Option<u8> = acquire_with_retry(
            || {
                tries += 1;
                None
            },
            |d| slept += d,
            INSTANCE_WAIT,
            INSTANCE_STEP,
        );
        assert_eq!(got, None);
        assert_eq!(slept, INSTANCE_WAIT);
        assert_eq!(tries, 21);
    }

    #[test]
    fn the_wizard_opens_once_when_both_the_decision_and_the_page_are_in_either_order() {
        let g = WizardGate::default();
        assert!(!g.want(), "page not ready yet: nothing to show");
        assert!(g.page_ready(), "the second side shows it");
        assert!(!g.page_ready() && !g.want(), "never twice (a page reload calls ui_ready again)");

        let g = WizardGate::default();
        assert!(!g.page_ready());
        assert!(g.want());
        assert!(!g.want());
    }

    #[test]
    fn a_region_command_is_accepted_once_per_arming_and_never_without_one() {
        let g = RegionGate::default();
        assert!(!g.take(), "no overlay open: region_done / region_cancel are refused");
        g.arm();
        assert!(g.take());
        assert!(!g.take(), "a second command for the same overlay is refused");
        g.arm();
        g.arm();
        assert!(g.take() && !g.take(), "arming twice still allows one");
    }

    #[test]
    fn a_page_that_renders_without_the_decision_never_opens_the_wizard() {
        let g = WizardGate::default();
        assert!(!g.page_ready(), "an already configured user: the wizard page loads hidden and stays hidden");
        assert!(!g.page_ready());
    }

    #[test]
    fn only_the_popup_ends_its_session_on_close() {
        assert_eq!(close_action("popup"), CloseAction::ClosePopupSessionThenHide);
        for l in ["menu", "settings", "region", "wizard", "selftest"] {
            assert_eq!(close_action(l), CloseAction::Hide);
        }
    }

    #[test]
    fn closing_the_preview_cancels_its_pending_request() {
        assert_eq!(close_action("preview"), CloseAction::ClosePreviewThenHide);
    }


    #[test]
    fn instance_name_has_no_product_text_and_no_path_chars() {
        let n = single_instance_name("app.example.desktop");
        assert_eq!(n, "Local\\app.example.desktop.single-instance");
        // Anything outside the safe set is dropped, so a odd identifier cannot make a path.
        assert_eq!(single_instance_name("a b\\c/d"), "Local\\abcd.single-instance");
    }

    #[test]
    fn clean_exit_needs_both_the_rendered_page_and_the_user() {
        let l = Lifecycle::new();
        assert!(!l.clean_exit_allowed());
        l.mark_user_exit(); // user quit before any page rendered: an early exit, not a clean one
        assert!(!l.clean_exit_allowed());
        let l = Lifecycle::new();
        l.mark_ui_ready(); // rendered, but no user request (a crash or an error path): never clean
        assert!(!l.clean_exit_allowed());
        l.mark_user_exit();
        assert!(l.clean_exit_allowed());
    }

    #[test]
    fn healthy_needs_the_rendered_page_and_the_time() {
        let l = Lifecycle::new();
        assert!(!l.healthy_allowed(true)); // time alone is not enough
        l.mark_ui_ready();
        assert!(!l.healthy_allowed(false));
        assert!(l.healthy_allowed(true));
    }

    #[test]
    fn running_version_parses_semver_and_rejects_text() {
        assert_eq!(running_version("1.2.3+b4").map(|a| a.version.to_string()), Some("1.2.3".to_string()));
        assert!(running_version("not a version").is_none());
    }

    #[test]
    fn a_transient_error_is_retried_and_the_last_error_is_kept() {
        use std::time::Duration;
        let mut n = 0;
        let mut slept = Vec::new();
        let r: Result<(), &str> = retry_ok(
            || {
                n += 1;
                if n < 3 { Err("locked") } else { Ok(()) }
            },
            |d| slept.push(d),
            5,
            Duration::from_secs(2),
        );
        assert!(r.is_ok());
        assert_eq!((n, slept.len()), (3, 2));
        let mut m = 0;
        let r: Result<(), String> = retry_ok(|| { m += 1; Err(format!("e{m}")) }, |_| {}, 4, Duration::ZERO);
        assert_eq!((m, r), (4, Err("e4".to_string())));
        let mut k = 0;
        let _: Result<(), ()> = retry_ok(|| { k += 1; Ok(()) }, |_| panic!("no sleep after success"), 5, Duration::ZERO);
        assert_eq!(k, 1);
    }
}
