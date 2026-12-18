//! The window layer behind `appcore::ports::HostActions`, plus the event emitter, the URL opener
//! and the hotkey probe. Windows only.
//!
//! Rules kept here:
//! - appcore calls these from its worker threads. Nothing here waits for the UI thread: every
//!   window operation is posted with `run_on_main_thread` and returns at once (the engine
//!   deadlock note in the handoff: the host must never wait on the UI thread).
//! - Blocking calls (clipboard, hotkey registration) run on the calling worker thread, never on the UI thread.
//! - Placement and flags come from `shell` (`place_near_cursor`, `PopupFlags`); sizes from `contract`.
//! - No file is written here. The data folder belongs to appcore, settings and the updater.
//!
//! TODO (product, not invented): a notice when a hotkey is taken by another program or the hotkey
//! thread died (`hotkeys_died`: the service is restarted, the user is not told); remembered window
//! positions (`window-state.json` is reserved in `EXTRA_OWNED_FILES`, nothing writes it).
//!
//! First-run wizard: `run.rs` asks `App::wizard_needed` once after `attach`; the window opens when its page
//! rendered too (`lifecycle::WizardGate`, shown by `show_wizard` or by `ui_ready`, whichever is second).
//!
//! Region overlay (V6): `start_region_marking` covers the monitor under the cursor; `finish_region` (called
//! only from the `region_done` / `region_cancel` commands, on the blocking pool) is the ONE place that waits
//! for the UI thread: it must, because the overlay has to be hidden before the screen is read.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use appcore::ports::{EventEmitter, HostActions, HotkeyProbe, PortError, ProbeResult, UrlOpener};
use appcore::wire::HotkeySlot;
use appcore::{App, IpcError};
use contracts::{Settings, UiLanguage};
use shell::hotkey::{parse_settings, Hotkey, HotkeyConfig, HotkeyService};
use shell::menu::place_near_cursor;
use shell::popup::PopupFlags;
use shell::tray::{tray_menu, TrayAction, TrayEntry};
use shell::{ShellEvent, ShellEvents};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, EventTarget, Manager, PhysicalPosition, PhysicalSize, Wry};

use crate::contract::{self, menu_open_payload, parse_payload, EV_MENU_OPEN, MENU, MENU_SIZE, POPUP, POPUP_SIZE, PREVIEW, REGION};
use crate::hotkeys::{is_own_combo, RestartBackoff};
use crate::lifecycle::Lifecycle;
use crate::os;
use crate::probe::{self, Request, V};

const TRAY_ID: &str = "main";

/// How long `finish_region` waits for the UI thread to hide the overlay. Past it, nothing is captured.
const REGION_HIDE_WAIT: Duration = Duration::from_secs(1);
/// After the hide: time for the compositor to present a frame without the overlay (transitions are off,
/// see `attach`; this covers the frame in flight). UNVERIFIED on Windows: the value is a guess of 3 frames at 60 Hz.
const REGION_HIDE_SETTLE: Duration = Duration::from_millis(50);

/// What the hotkey service and the probe share.
pub struct HostState {
    pub life: Arc<Lifecycle>,
    /// What the running hotkey service holds (empty when paused, unset or refused).
    registered: Mutex<HotkeyConfig>,
    service: Mutex<Option<HotkeyService>>,
    paused: AtomicBool,
    /// A window handle of this process: the clipboard owner.
    owner: AtomicIsize,
    /// The last settings that were read or saved without error. A transient read failure
    /// (a file held by a scanner for a moment) must not re-register DEFAULT hotkeys.
    last_settings: Mutex<Option<Settings>>,
    backoff: Mutex<RestartBackoff>,
    /// A region overlay is open (see `RegionGate`).
    pub region: crate::lifecycle::RegionGate,
}

impl HostState {
    pub fn new(life: Arc<Lifecycle>) -> Self {
        Self {
            life,
            registered: Mutex::new(HotkeyConfig::default()),
            service: Mutex::new(None),
            paused: AtomicBool::new(false),
            owner: AtomicIsize::new(0),
            last_settings: Mutex::new(None),
            backoff: Mutex::new(RestartBackoff::default()),
            region: crate::lifecycle::RegionGate::default(),
        }
    }

    pub fn registered(&self) -> HotkeyConfig {
        *self.registered.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Host {
    app: AppHandle,
    data_dir: PathBuf,
    pub state: Arc<HostState>,
    events: OnceLock<Arc<dyn ShellEvents>>,
    me: OnceLock<Weak<Host>>,
}

impl Host {
    pub fn new(app: AppHandle, data_dir: PathBuf, state: Arc<HostState>) -> Self {
        Self { app, data_dir, state, events: OnceLock::new(), me: OnceLock::new() }
    }

    /// Post `f` to the UI thread and return at once.
    fn on_ui(&self, f: impl FnOnce(&AppHandle) + Send + 'static) {
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || f(&app));
    }

    /// The current settings. On a read error: the last good ones, and defaults only if there never were any.
    fn settings(&self) -> Settings {
        let mut last = self.state.last_settings.lock().unwrap_or_else(|e| e.into_inner());
        match settings::load(&self.data_dir) {
            Ok(l) => {
                *last = Some(l.settings.clone());
                l.settings
            }
            Err(_) => last.clone().unwrap_or_default(),
        }
    }

    /// Called once from `setup` (the UI thread), after the `App` exists.
    pub fn attach(self: &Arc<Self>, events: Arc<dyn ShellEvents>) {
        let _ = self.events.set(Arc::new(ProbeEvents(events)));
        let _ = self.me.set(Arc::downgrade(self));
        // Re-apply the window flags the shell crate documents (the config sets most of them already).
        for (label, flags) in [(POPUP, PopupFlags::POPUP), (MENU, PopupFlags::MENU)] {
            if let Some(w) = self.app.get_webview_window(label) {
                if let Ok(h) = w.hwnd() {
                    shell::popup::win::apply(h.0 as isize, &flags);
                }
            }
        }
        if let Some(w) = self.app.get_webview_window(contract::SETTINGS) {
            if let Ok(h) = w.hwnd() {
                self.state.owner.store(h.0 as isize, Ordering::SeqCst);
            }
        }
        // No fade on hide: the overlay must be gone from the screen when the capture reads it.
        if let Some(w) = self.app.get_webview_window(REGION) {
            if let Ok(h) = w.hwnd() {
                os::disable_transitions(h.0 as isize);
            }
        }
        let s = self.settings();
        let tray = self.build_tray(s.ui_language);
        probe::emit("tray", &[("ok", V::B(tray.is_ok()))]);
        self.restart_hotkeys(&s);
        self.start_probe_requests();
    }

    /// Test probe only (see `probe.rs`): when the launch environment turned it on, a watcher runs the one word
    /// found in `<probe file>.req`. Nothing starts when the probe is off. Every request goes through the same
    /// code the user's action goes through; nothing here is a second way to do the work.
    fn start_probe_requests(&self) {
        let (Some(p), Some(me)) = (probe::active(), self.me.get().and_then(Weak::upgrade)) else { return };
        let req = p.request_path();
        let _ = std::thread::Builder::new().name("probe-requests".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let Ok(text) = std::fs::read_to_string(&req) else { continue };
            let _ = std::fs::remove_file(&req);
            match probe::parse_request(&text) {
                // The tray "Quit" item: its menu event is `ShellEvent::TrayAction(Quit)` into appcore, which calls `Host::quit`.
                Some(Request::Quit) => {
                    if let Some(events) = me.events.get() {
                        events.on_event(ShellEvent::TrayAction(TrayAction::Quit));
                    }
                }
                Some(Request::PreviewClose) => me.probe_preview_close(),
                None => probe::emit("request_ignored", &[]),
            }
        });
    }

    /// Show the preview window, close it as Alt+F4 does (`CloseRequested`; the window handler hides it), and
    /// report whether it is hidden afterwards and whether the process still runs (this line is its proof).
    fn probe_preview_close(&self) {
        self.on_ui(|app| {
            let Some(w) = app.get_webview_window(PREVIEW) else {
                probe::emit("preview_close", &[("found", V::B(false))]);
                return;
            };
            let _ = w.show();
            let shown = w.is_visible().unwrap_or(false);
            let closed = w.close().is_ok();
            let app = app.clone();
            let _ = std::thread::Builder::new().name("probe-preview".into()).spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(700));
                let _ = app.clone().run_on_main_thread(move || {
                    let visible = app.get_webview_window(PREVIEW).and_then(|w| w.is_visible().ok());
                    probe::emit(
                        "preview_close",
                        &[("found", V::B(true)), ("shown", V::B(shown)), ("close_ok", V::B(closed)), ("hidden_after", V::B(visible == Some(false)))],
                    );
                });
            });
        });
    }

    fn build_tray(&self, lang: UiLanguage) -> tauri::Result<()> {
        let menu = tray_menu_for(&self.app, lang)?;
        let events = self.events.get().cloned();
        let mut b = TrayIconBuilder::with_id(TRAY_ID).menu(&menu).on_menu_event(move |_app, ev| {
            if let (Some(a), Some(events)) = (TrayAction::from_id(ev.id().as_ref()), events.as_ref()) {
                events.on_event(ShellEvent::TrayAction(a));
            }
        });
        // The tooltip is the product name from the config, never a string in Rust source.
        if let Some(name) = self.app.config().product_name.clone() {
            b = b.tooltip(name);
        }
        if let Some(icon) = self.app.default_window_icon() {
            b = b.icon(icon.clone());
        }
        b.build(&self.app).map(|_| ())
    }

    /// Drop the service, then start one for `s` (unless paused or nothing is set).
    /// Never called from the hotkey thread (the service must not be dropped there).
    fn restart_hotkeys(&self, s: &Settings) {
        let mut service = self.state.service.lock().unwrap_or_else(|e| e.into_inner());
        *service = None; // unregisters and joins
        *self.state.registered.lock().unwrap_or_else(|e| e.into_inner()) = HotkeyConfig::default();
        if self.state.paused.load(Ordering::SeqCst) {
            probe::emit("hotkeys", &[("result", V::S("paused"))]);
            return;
        }
        let Ok(cfg) = parse_settings(&s.hotkey, s.region_hotkey.as_deref()) else {
            probe::emit("hotkeys", &[("result", V::S("parse_error"))]);
            return;
        };
        let (Some(events), false) = (self.events.get().cloned(), cfg.bindings().is_empty()) else {
            probe::emit("hotkeys", &[("result", V::S("none_set"))]);
            return;
        };
        // A conflict or an OS error leaves no hotkeys (all-or-nothing). TODO (product): tell the user.
        match HotkeyService::start(&cfg, events) {
            Ok(svc) => {
                probe::emit("hotkeys", &[("result", V::S("registered")), ("main", V::B(cfg.main.is_some())), ("region", V::B(cfg.region.is_some()))]);
                *service = Some(svc);
                *self.state.registered.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
            }
            // Only the count of refused combinations: never the combinations or the OS text.
            Err(errs) => probe::emit("hotkeys", &[("result", V::S("start_error")), ("errors", V::N(errs.len() as u64))]),
        }
    }

    /// Show a window near the cursor, without taking focus unless `focus`.
    fn show_near_cursor(&self, label: &'static str, size: (u32, u32), focus: bool, menu_event: bool) {
        self.on_ui(move |app| {
            let Some(w) = app.get_webview_window(label) else { return };
            let cursor = shell::menu::win::cursor_pos().unwrap_or((0, 0));
            if let Some(p) = place_near_cursor(cursor, size, &shell::menu::win::monitors()) {
                // Position first, then size: a window moved with the old monitor's size is rescaled.
                let _ = w.set_position(PhysicalPosition::new(p.rect.x, p.rect.y));
                let _ = w.set_size(PhysicalSize::new(p.rect.width, p.rect.height));
            }
            if menu_event {
                let _ = app.emit_to(label, EV_MENU_OPEN, menu_open_payload(cursor));
            }
            let _ = w.show();
            if focus {
                let _ = w.set_focus();
            }
        });
    }

    /// Open the first-run wizard (centred, focused). Called from `run.rs` when the page was ready first.
    pub fn show_wizard(&self) {
        probe::emit("wizard_shown", &[]);
        self.on_ui(open_wizard_now);
    }

    fn show_window(&self, label: &'static str, center: bool) {
        self.on_ui(move |app| {
            let Some(w) = app.get_webview_window(label) else { return };
            if center {
                let _ = w.center();
            }
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        });
    }

    /// Hide the overlay and WAIT until the UI thread did it. Returns the client area it had (physical pixels),
    /// or `None` when the window is missing, its geometry could not be read, it is still visible, or the UI
    /// thread did not answer in `REGION_HIDE_WAIT`. Never call it on the UI thread or an appcore worker.
    fn hide_region_and_wait(&self) -> Option<shell::region::OverlayGeometry> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.on_ui(move |app| {
            let out = app.get_webview_window(REGION).map(|w| {
                let geo = match (w.inner_position(), w.inner_size()) {
                    (Ok(p), Ok(s)) => Some(shell::region::OverlayGeometry { x: p.x, y: p.y, width: s.width, height: s.height }),
                    _ => None,
                };
                let _ = w.hide();
                (geo, w.is_visible().unwrap_or(true))
            });
            let _ = tx.send(out);
        });
        match rx.recv_timeout(REGION_HIDE_WAIT) {
            Ok(Some((geo, false))) => geo,
            _ => None,
        }
    }

    /// End of the region overlay (`region_done` with the rectangle, `region_cancel` with `None`).
    /// Order: hide and wait, let the compositor drop the overlay, map to physical pixels, then appcore.
    /// A cancel, a hide that did not happen in time or a rectangle too small all end as `region_selected(None)`.
    pub fn finish_region(
        &self,
        selection: Option<(shell::region::CssRect, shell::region::CssSize)>,
        app: &App,
    ) -> Result<(), IpcError> {
        // Only an open overlay can end: a command with no session behind it changes nothing.
        if !self.state.region.take() {
            return Err(IpcError::new("region_not_open"));
        }
        let geo = self.hide_region_and_wait();
        let region = match (selection, geo) {
            (Some((rect, viewport)), Some(g)) => {
                std::thread::sleep(REGION_HIDE_SETTLE);
                shell::region::to_physical(&rect, &viewport, &g)
            }
            _ => None,
        };
        probe::emit("region", &[("selected", V::B(region.is_some())), ("hidden", V::B(geo.is_some()))]);
        app.region_selected(region);
        match (selection.is_some(), geo.is_some()) {
            // The page shows its dim again on this error: the user can draw again or press Escape.
            (true, false) => {
                // The window is still on screen and the page offers a new try: keep the session open.
                self.state.region.arm();
                Err(IpcError::new("region_not_hidden"))
            }
            _ => Ok(()),
        }
    }

    fn hide_window(&self, label: &'static str) {
        self.on_ui(move |app| {
            if let Some(w) = app.get_webview_window(label) {
                let _ = w.hide();
            }
        });
    }
}

/// Forwards every shell event unchanged and, when the probe is on, writes one fact for a hotkey press.
/// Only the kind is written, never the key combination. Owner-PC diagnosis: did the press reach the app?
struct ProbeEvents(Arc<dyn ShellEvents>);

impl ShellEvents for ProbeEvents {
    fn on_event(&self, event: ShellEvent) {
        if let ShellEvent::HotkeyPressed(kind) = &event {
            let which = match kind {
                shell::HotkeyKind::Main => "main",
                _ => "region",
            };
            probe::emit("hotkey_pressed", &[("which", V::S(which))]);
        }
        self.0.on_event(event);
    }
}

fn tray_menu_for(app: &AppHandle, lang: UiLanguage) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    for entry in tray_menu(lang) {
        match entry {
            TrayEntry::Item { action, label, enabled } => {
                menu.append(&MenuItem::with_id(app, action.id(), label, enabled, None::<&str>)?)?;
            }
            TrayEntry::Separator => menu.append(&PredefinedMenuItem::separator(app)?)?,
        }
    }
    Ok(menu)
}

impl HostActions for Host {
    fn show_popup(&self) {
        // The popup must not take focus from the app the user reads (PopupFlags::POPUP).
        self.show_near_cursor(POPUP, POPUP_SIZE, false, false);
    }
    fn hide_popup(&self) {
        self.hide_window(POPUP);
    }
    fn show_menu(&self) {
        probe::emit("menu_shown", &[]);
        self.show_near_cursor(MENU, MENU_SIZE, true, true);
    }
    fn hide_menu(&self) {
        probe::emit("menu_hidden", &[]);
        self.hide_window(MENU);
    }
    fn show_preview(&self) {
        self.show_window(PREVIEW, true);
    }
    fn hide_preview(&self) {
        self.hide_window(PREVIEW);
    }
    fn open_settings(&self) {
        self.show_window(contract::SETTINGS, false);
    }
    fn open_selftest(&self) {
        self.show_window(contract::SELFTEST, true);
    }
    fn hide_wizard(&self) {
        self.hide_window(contract::WIZARD);
    }
    fn start_region_marking(&self) {
        probe::emit("region_requested", &[]);
        let state = Arc::clone(&self.state);
        self.on_ui(move |app| {
            let Some(w) = app.get_webview_window(REGION) else { return };
            let cursor = shell::menu::win::cursor_pos().unwrap_or((0, 0));
            let Some(r) = shell::region::overlay_rect(cursor, &shell::menu::win::monitors()) else { return };
            // Physical units; position first, then size (a window moved with the old monitor's size is rescaled).
            // The page reports CSS pixels and `finish_region` reads the real client area, so a rescale cannot shift the result.
            let _ = w.set_position(PhysicalPosition::new(r.x, r.y));
            let _ = w.set_size(PhysicalSize::new(r.width, r.height));
            // No event to the page: the region window has no event permission (it could listen to other windows'
            // events). The page notices the show through its own focus / visibility change (ui/region/main.ts).
            state.region.arm();
            let _ = w.show();
            // Focus: Escape must reach the page.
            let _ = w.set_focus();
        });
    }
    fn open_url(&self, url: &str) -> Result<(), PortError> {
        os::open_url(url)
    }
    fn copy_text(&self, text: &str) -> Result<(), PortError> {
        os::copy_text(self.state.owner.load(Ordering::SeqCst), text)
    }
    fn set_paused(&self, paused: bool) {
        self.state.paused.store(paused, Ordering::SeqCst);
        let s = self.settings();
        self.restart_hotkeys(&s);
    }
    fn settings_saved(&self, settings: &Settings) {
        *self.state.last_settings.lock().unwrap_or_else(|e| e.into_inner()) = Some(settings.clone());
        self.restart_hotkeys(settings);
        let lang = settings.ui_language;
        let app = self.app.clone();
        self.on_ui(move |_| {
            if let (Some(tray), Ok(menu)) = (app.tray_by_id(TRAY_ID), tray_menu_for(&app, lang)) {
                let _ = tray.set_menu(Some(menu));
            }
        });
    }
    fn hotkeys_died(&self) {
        // Start again from the saved settings, after a pause that grows while the thread keeps dying.
        // The pause runs on its own thread: this is called on appcore's shell queue, which must not stall.
        // TODO (product): tell the user.
        let delay = self.state.backoff.lock().unwrap_or_else(|e| e.into_inner()).on_death(crate::updater::unix_now());
        let Some(host) = self.me.get().and_then(Weak::upgrade) else { return };
        let _ = std::thread::Builder::new().name("hotkey-restart".into()).spawn(move || {
            std::thread::sleep(delay);
            let s = host.settings();
            host.restart_hotkeys(&s);
        });
    }
    fn quit(&self) {
        // The only writer of the user-exit fact: a panic or an error path never gets here.
        self.state.life.mark_user_exit();
        probe::emit("user_exit", &[]);
        self.app.exit(0);
    }
    fn app_version(&self) -> String {
        self.app.package_info().version.to_string()
    }
    fn updated_date(&self) -> Option<String> {
        crate::updater::updated_unix(&self.data_dir).map(contract::date_from_unix)
    }
    fn updates_available(&self) -> bool {
        crate::updater::ENABLED
    }
}

/// Open the wizard from its own `ui_ready` call (the page was ready after the startup decision). Posted to the
/// UI thread like every window operation here; returns at once.
pub fn show_wizard_window(window: &tauri::WebviewWindow) {
    probe::emit("wizard_shown", &[]);
    let app = window.app_handle().clone();
    let _ = window.app_handle().run_on_main_thread(move || open_wizard_now(&app));
}

/// The one place that opens the wizard: centred, un-minimised, focused. Runs on the UI thread.
fn open_wizard_now(app: &AppHandle) {
    let Some(w) = app.get_webview_window(contract::WIZARD) else { return };
    let _ = w.center();
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
}

/// `popup://*` and `preview_show` leave appcore as JSON text; they go to the named window.
pub struct TauriEmitter(pub AppHandle);

impl EventEmitter for TauriEmitter {
    fn emit(&self, window_label: &str, event_name: &str, payload_json: &str) {
        if let Some(v) = parse_payload(payload_json) {
            let _ = self.0.emit_to(EventTarget::webview(window_label), event_name, v);
        }
    }
}

pub struct TauriOpener;

impl UrlOpener for TauriOpener {
    fn open(&self, url: &str) -> Result<(), PortError> {
        os::open_url(url)
    }
}

/// The combination this app holds is free (it is ours); anything else is tried for real.
pub struct TauriProbe(pub Arc<HostState>);

impl HotkeyProbe for TauriProbe {
    fn probe(&self, slot: HotkeySlot, hotkey: &Hotkey) -> ProbeResult {
        if is_own_combo(&self.0.registered(), slot, hotkey) {
            ProbeResult::Free
        } else {
            os::probe_hotkey(hotkey)
        }
    }
}

/// What `selftest_run` needs: the version text and the one hook only this crate can answer.
/// The `uia` and `capture` hooks stay `None` (the report says `unknown`): they need a real screen read.
pub struct SelftestState {
    pub version: String,
    pub state: Arc<HostState>,
}

impl SelftestState {
    pub fn env(&self) -> selftest::HostEnv {
        let st = self.state.clone();
        let hotkey: Arc<dyn Fn() -> selftest::Outcome + Send + Sync> = Arc::new(move || {
            let r = st.registered();
            if r.main.is_some() || r.region.is_some() {
                selftest::Outcome::ok("registered")
            } else {
                selftest::Outcome::unknown("no hotkey registered (not set, paused or refused)")
            }
        });
        let hooks = selftest::AppHooks { hotkey: Some(hotkey), ..Default::default() };
        selftest::HostEnv::windows(self.version.clone(), hooks)
    }
}
