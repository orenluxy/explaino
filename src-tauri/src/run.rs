//! The Windows entry: single instance, watchdog, Tauri builder, setup, run loop. Wiring only.
//!
//! The ORDER is `lifecycle::launch` (tested on Linux); this file supplies the real calls:
//! 1. one instance per user (`os::primary_instance`, retried for a few seconds because a quit-then-relaunch
//!    finds the old process still holding the name); a second instance returns and touches nothing. Right after it, still before any webview exists,
//!    `appcore::finish_pending_wipe` finishes a "delete everything" that waited for this launch (the WebView2 profile);
//! 2. `Hook::on_start` (watchdog), BEFORE the windows and webviews are built: Tauri builds the config
//!    windows before the `setup` hook, so a crash while building them is a counted failed start;
//! 3. `Hook::after_start`: `track` then `mark_installed` on the first launch of an update;
//! 4. build the app; `setup` makes the `App` and the host and starts the timers (tick, health, update loop).
//!
//! Exit: `mark_clean_exit` only from `RunEvent::Exit`, and `Hook` refuses it unless a page rendered and
//! the user asked for the exit (`Lifecycle`). A panic never reaches it.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Arc;

use appcore::adapters::FileSettingsStore;
use appcore::win_capturer::WinCapturer;
use appcore::wire::PreviewDecision;
use appcore::{App, Services};
use tauri::{Manager, RunEvent, WindowEvent};

use crate::contract::TICK_INTERVAL;
use crate::host::{Host, HostState, SelftestState, TauriEmitter, TauriOpener, TauriProbe};
use crate::lifecycle::{
    acquire_with_retry, close_action, data_dir_from, launch, single_instance_name, CloseAction, LaunchPorts, Lifecycle,
    INSTANCE_STEP, INSTANCE_WAIT,
};
use crate::probe::{self, V};
use crate::updater::{self, Hook, StartAction};
use crate::{commands, os};

type SetupResult = Result<(), Box<dyn std::error::Error>>;

/// The real calls behind `lifecycle::launch`.
struct Ports {
    context: Option<tauri::Context>,
    app: Option<tauri::App>,
    instance: Option<os::InstanceGuard>,
    life: Arc<Lifecycle>,
    hook: Option<Arc<Hook>>,
    identifier: String,
    version: String,
    /// `%LOCALAPPDATA%\<identifier>`, decided once here and handed to `setup`.
    data_dir: Option<PathBuf>,
}

impl LaunchPorts for Ports {
    fn acquire_instance(&mut self) -> bool {
        let name = single_instance_name(&self.identifier);
        self.instance = acquire_with_retry(|| os::primary_instance(&name), std::thread::sleep, INSTANCE_WAIT, INSTANCE_STEP);
        probe::emit("instance", &[("primary", V::B(self.instance.is_some()))]);
        self.instance.is_some()
    }

    fn watchdog_start(&mut self) -> StartAction {
        // No data folder, no watchdog (the app then fails in `setup`, which needs the same folder).
        let Some(dir) = self.data_dir.clone() else { return StartAction::Continue };
        if std::fs::create_dir_all(&dir).is_err() {
            return StartAction::Continue;
        }
        // A "delete everything" from the last run could not remove the WebView2 profile (locked while the
        // app ran). Finish it now, before the watchdog reads its state and before any webview exists.
        // Primary instance only (we are past `acquire_instance`). Never blocks the launch for long.
        let _ = appcore::finish_pending_wipe(&dir);
        self.hook = Hook::open(dir, &self.version).map(Arc::new);
        // A revert that ran: do not start (and never a clean-exit mark).
        self.hook.as_ref().map_or(StartAction::Continue, |h| h.on_start())
    }

    fn after_start(&mut self) {
        if let Some(h) = &self.hook {
            h.after_start(updater::unix_now());
        }
    }

    fn build_app(&mut self) {
        let Some(context) = self.context.take() else { return };
        let (life, hook, data_dir) = (self.life.clone(), self.hook.clone(), self.data_dir.clone());
        // `Lifecycle` is managed here, before any window exists: a page may call `ui_ready` before `setup` ends.
        let builder = tauri::Builder::default()
            .manage(life.clone())
            .manage(Arc::new(crate::lifecycle::WizardGate::default()))
            // The config windows exist before `setup`: their pages may call a core command first. They wait here.
            .manage(Arc::new(crate::lifecycle::CoreSlot::<Arc<App>>::default()))
            .invoke_handler(commands::handler())
            .on_window_event(|window, event| {
                // The app lives in the tray: closing a window hides it. The windows are reused.
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    probe::emit("close_requested", &[("label", V::S(window.label()))]);
                    // Alt+F4 on the popup must end the session like `popup_close` does (appcore decides what that means).
                    if close_action(window.label()) == CloseAction::ClosePopupSessionThenHide {
                        if let Some(core) = window.try_state::<Arc<App>>() {
                            let core = Arc::clone(core.inner());
                            let _ = std::thread::Builder::new().name("popup-close".into()).spawn(move || core.popup_close());
                        }
                    }
                    // Alt+F4 on the preview must cancel the pending request like the page's Cancel does, else the
                    // engine keeps the captured image and waits. `preview_decide` ignores a request id that is no
                    // longer pending, so a decision made at the same moment wins and this call is a no-op.
                    if close_action(window.label()) == CloseAction::ClosePreviewThenHide {
                        if let Some(core) = window.try_state::<Arc<App>>() {
                            let core = Arc::clone(core.inner());
                            let _ = std::thread::Builder::new().name("preview-close".into()).spawn(move || {
                                if let Ok(pending) = core.preview_get() {
                                    let _ = core.preview_decide(pending.request_id, PreviewDecision::Cancel, String::new());
                                }
                            });
                        }
                    }
                    let _ = window.hide();
                }
            })
            .setup(move |app| setup(app, life, hook, data_dir));
        // `build` fails only when the app cannot start at all (a bad config, no WebView2). The panic is
        // deliberate and is the one allowed `expect`: it is a crash AFTER `on_start` counted this launch.
        self.app = Some(builder.build(context).expect("error while building the application"));
        probe::emit("app_built", &[]);
    }

    fn run_app(&mut self) {
        let Some(app) = self.app.take() else { return };
        let (hook, life) = (self.hook.clone(), self.life.clone());
        app.run(move |_handle, event| match event {
            RunEvent::ExitRequested { api, code, .. } => {
                // All windows closed without a request to quit: the tray keeps the app alive.
                probe::emit("exit_requested", &[("quit", V::B(code.is_some()))]);
                if code.is_none() {
                    api.prevent_exit();
                }
            }
            RunEvent::Exit => {
                // Probe: what the exit rule saw, then what the mark answered (a bool, or an error).
                probe::emit("exit", &[("clean_allowed", V::B(life.clean_exit_allowed()))]);
                if let Some(h) = &hook {
                    let marked = h.mark_clean_exit(&life);
                    probe::emit("clean_exit_marked", &[("ok", V::B(marked.is_ok())), ("did", V::B(matches!(marked, Ok(true))))]);
                }
            }
            _ => {}
        });
    }
}

pub fn run() {
    // Test probe: reads its environment variable once, here, before anything else happens.
    probe::init();
    let context = tauri::generate_context!();
    let identifier = context.config().identifier.clone();
    let version = context.package_info().version.to_string();
    probe::emit("launch", &[("version", V::S(&version)), ("pid", V::N(u64::from(std::process::id())))]);
    let data_dir = std::env::var_os("LOCALAPPDATA").map(|l| data_dir_from(&l, &identifier));
    let mut ports = Ports {
        context: Some(context),
        app: None,
        instance: None,
        life: Arc::new(Lifecycle::new()),
        hook: None,
        identifier,
        version,
        data_dir,
    };
    launch(&mut ports);
}

fn setup(app: &mut tauri::App, life: Arc<Lifecycle>, hook: Option<Arc<Hook>>, data_dir: Option<PathBuf>) -> SetupResult {
    // The watchdog already ran in `launch` (before the build). The folder is the one it used.
    let data_dir = data_dir.ok_or("no local data folder")?;
    std::fs::create_dir_all(&data_dir)?;
    let version = app.package_info().version.to_string();

    // 3: the app.
    let handle = app.handle().clone();
    let state = Arc::new(HostState::new(life.clone()));
    let host = Arc::new(Host::new(handle.clone(), data_dir.clone(), state.clone()));
    let capturer = Arc::new(WinCapturer::new(Arc::new(FileSettingsStore::new(data_dir.clone()))));
    let services = Services::real(
        data_dir,
        Arc::new(secrets::WindowsCredentialStore::new()),
        Arc::new(history::DpapiCipher::new()),
        capturer.clone(),
        capturer,
        Arc::new(TauriProbe(state.clone())),
        Arc::new(TauriOpener),
        host.clone(),
        Arc::new(TauriEmitter(handle)),
    );
    let core = Arc::new(App::new(services));
    host.attach(core.clone());
    // First run: nothing configured and the wizard not finished. The window opens when its page rendered too.
    let wizard_wanted = core.wizard_needed();
    probe::emit("wizard_decision", &[("needed", V::B(wizard_wanted))]);
    if wizard_wanted && app.state::<Arc<crate::lifecycle::WizardGate>>().want() {
        host.show_wizard();
    }
    app.manage(core.clone());
    app.manage(host);
    app.manage(Arc::new(SelftestState { version, state }));
    // Last: every core command that waited (a page that loaded before `setup` ended) runs now.
    app.state::<Arc<crate::lifecycle::CoreSlot<Arc<App>>>>().set(core.clone());
    probe::emit("core_ready", &[]);

    // 4: timers.
    std::thread::Builder::new().name("tick".into()).spawn(move || loop {
        std::thread::sleep(TICK_INTERVAL);
        // A panic in one tick must not end the timer.
        let _ = catch_unwind(AssertUnwindSafe(|| core.tick()));
    })?;
    if let Some(h) = hook {
        updater::spawn_background(h, life)?;
    }
    probe::emit("setup_done", &[]);
    Ok(())
}
