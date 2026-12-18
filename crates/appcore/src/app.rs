//! `App`: the container the Tauri layer builds once. Every UI command is a method here.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use zeroize::Zeroize;
use contracts::{Attachment, AttachmentKind, AttachmentOrigin, Level, ProviderId, Rect, Settings};
use engine::traits::{Capturer, Clock, History, ProviderFactory, Redactor, SettingsStore};
use engine::{Decision, Deps, Engine, FollowUp, RetryOpts, Trigger, Update, UserError};
use prompt::QuickAction;
use secrets::{SecretStore, SecretString};
use settings::{LoadStatus, SettingsError};
use shell::hotkey::{parse, HotkeyError};
use shell::menu::MenuAction;
use shell::tray::TrayAction;
use shell::{HotkeyKind, ShellEvent, ShellEvents};

use crate::adapters::{
    has_secret, read_key, secret_key, FileSettingsStore, PURPOSE_API_KEY, PURPOSE_OAUTH,
};
use crate::error::{IpcError, IpcResult};
use crate::ports::*;
use crate::router::{lock, data_url, Activity, Emit, Router, Shared, State, TriggerSpec};
use crate::tap::{as_owner, ContextTap, TappedCapturer, TappedRedactor};
use crate::wire::*;

const MAX_FILE_BYTES: usize = 40 * 1024 * 1024;
/// Largest text the clipboard commands accept (also used by the shell glue for `selftest_copy`).
pub const MAX_COPY_BYTES: usize = 2 * 1024 * 1024;
const MAX_QUESTION_BYTES: usize = 16 * 1024;
/// The exact names, inside the data folder, of the files the thin (Tauri) layer and the updater
/// write and the settings crate does not know. "Delete everything" removes them at once. The thin
/// layer MUST keep its own files to these names and to this folder; a new file there is added here first.
/// - `window-state.json`: the remembered window positions;
/// - `last-update`: the note of the last update check;
/// - `updater-state.json`, `pending-update.json`, `revert-watchdog.json`: the updater's state, its
///   pending-install marker and the revert watchdog (names pinned to `crates/updater` by a test in
///   `src-tauri/src/updater.rs`; the updater's `<name>.<pid>.tmp` temp files go with them).
pub const EXTRA_OWNED_FILES: [&str; 5] =
    ["window-state.json", "last-update", "updater-state.json", "pending-update.json", "revert-watchdog.json"];
/// Folders removed at once: `updates` holds the downloaded and kept installers (up to 1 GiB).
pub const EXTRA_OWNED_DIRS: [&str; 1] = ["updates"];
/// The WebView2 profile. Tauri puts it in the data folder (`app_local_data_dir()/EBWebView`, tauri 2.13
/// `manager/webview.rs` + `tauri-runtime-wry` `webview2_profile.rs`). WebView2 keeps it locked while the
/// app runs, so "delete everything" marks it and `settings::run_pending_wipe` removes it at the next
/// launch, before the webview exists.
pub const WEBVIEW_PROFILE_DIR: &str = "EBWebView";
const DEFERRED_DIRS: [&str; 1] = [WEBVIEW_PROFILE_DIR];

/// The first-run rule, pure: not done yet and nothing configured.
fn wizard_decision(done: bool, statuses: &[ProviderStatus]) -> bool {
    !done && !statuses.iter().any(|p| p.has_key || p.signed_in)
}

/// The names `delete_everything` and the launch-time wipe act on (see the three constants above).
pub fn owned_names() -> settings::Owned<'static> {
    settings::Owned { files: &EXTRA_OWNED_FILES, dirs: &EXTRA_OWNED_DIRS, deferred_dirs: &DEFERRED_DIRS }
}

/// The very first thing of a launch, BEFORE the webview is created: finish a "delete everything" that
/// had to wait (the WebView2 profile, a locked file). Removes only the names the marker lists AND this
/// app owns. Waits up to 3 s IN TOTAL (all names together) for the previous run's WebView2 processes to let go of the folder.
/// Returns `false` when something is still locked (the marker stays; the next launch tries again).
/// Never fails the launch.
pub fn finish_pending_wipe(data_dir: &std::path::Path) -> bool {
    settings::run_pending_wipe(data_dir, &owned_names(), std::time::Duration::from_secs(3), std::time::Duration::from_millis(300)).still_locked.is_empty()
}

/// All outside pieces. Build it with [`Services::real`] and then replace what a test or the
/// Windows layer must replace.
pub struct Services {
    pub data_dir: PathBuf,
    pub secrets: Arc<dyn SecretStore>,
    pub capturer: Arc<dyn Capturer>,
    pub redactor: Arc<dyn Redactor>,
    pub providers: Arc<dyn ProviderFactory>,
    pub key_tester: Arc<dyn KeyTester>,
    pub signin: Arc<dyn OpenRouterSignIn>,
    pub history: Arc<dyn History>,
    pub clock: Arc<dyn Clock>,
    pub probe: Arc<dyn HotkeyProbe>,
    pub alive: Arc<dyn AliveService>,
    pub host: Arc<dyn HostActions>,
    pub emitter: Arc<dyn EventEmitter>,
    pub primer: Arc<dyn CapturePrimer>,
}

impl Services {
    /// Real adapters for everything that can be real on Linux and Windows alike. The caller
    /// supplies what only the Windows layer can: the secret store, the history cipher, the
    /// capturer (+primer), the hotkey probe, the URL opener, the host and the emitter.
    #[allow(clippy::too_many_arguments)]
    pub fn real(
        data_dir: PathBuf,
        secrets: Arc<dyn SecretStore>,
        cipher: Arc<dyn history::Cipher>,
        capturer: Arc<dyn Capturer>,
        primer: Arc<dyn CapturePrimer>,
        probe: Arc<dyn HotkeyProbe>,
        opener: Arc<dyn UrlOpener>,
        host: Arc<dyn HostActions>,
        emitter: Arc<dyn EventEmitter>,
    ) -> Services {
        let providers: Arc<dyn ProviderFactory> = Arc::new(crate::adapters::RealProviderFactory::new());
        Services {
            history: Arc::new(crate::adapters::HistoryAdapter::new(&data_dir, cipher)),
            key_tester: Arc::new(crate::adapters::ProviderKeyTester::real()),
            signin: Arc::new(crate::adapters::BrowserSignIn::new(opener)),
            redactor: Arc::new(crate::adapters::RedactorAdapter::default()),
            clock: Arc::new(engine::traits::SystemClock),
            alive: Arc::new(NoAlive),
            providers,
            data_dir,
            secrets,
            capturer,
            probe,
            host,
            emitter,
            primer,
        }
    }
}

struct Core {
    data_dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
    engine: Arc<Engine>,
    router: Router,
    sh: Arc<Shared>,
    key_tester: Arc<dyn KeyTester>,
    signin: Arc<dyn OpenRouterSignIn>,
    /// One sign-in at a time: a second click while the browser flow waits must not start another listener.
    signin_busy: std::sync::atomic::AtomicBool,
    clock: Arc<dyn Clock>,
    probe: Arc<dyn HotkeyProbe>,
    alive: Arc<dyn AliveService>,
    primer: Arc<dyn CapturePrimer>,
}

pub struct App {
    core: Arc<Core>,
    shell_tx: Sender<ShellEvent>,
}

fn map_settings_err(e: SettingsError) -> IpcError {
    match e {
        SettingsError::ValueTooLarge(field) => IpcError::with_field("value_too_large", field),
        SettingsError::DeleteIncomplete(_) => {
            IpcError::with_message("delete_incomplete", "some data could not be deleted")
        }
        SettingsError::FileTooLarge { .. } => IpcError::with_message("settings_too_large", "the settings file is too large"),
        _ => IpcError::with_message("settings_io", "the settings file could not be read or written"),
    }
}

fn status_name(s: &LoadStatus) -> &'static str {
    match s {
        LoadStatus::NoFile => "no_file",
        LoadStatus::Loaded => "loaded",
        LoadStatus::Migrated { .. } => "migrated",
        LoadStatus::FromNewerVersion { .. } => "from_newer_version",
        LoadStatus::RecoveredFromCorrupt { .. } => "recovered_from_corrupt",
    }
}

/// http or https with a host, no spaces, no credentials.
pub fn validate_http_url(url: &str) -> bool {
    let rest = match url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) {
        Some(r) => r,
        None => return false,
    };
    if url.len() > 4096 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@')
}

impl Core {
    fn next_id(&self) -> String {
        let n = {
            let mut st = lock(&self.sh.state);
            st.counter += 1;
            st.counter
        };
        format!("r{n}-{}", self.clock.now_ms())
    }

    fn load_snap(&self) -> Settings {
        settings::load(&self.data_dir).map(|l| l.settings).unwrap_or_default()
    }

    /// Run `f` on its own thread. A panic becomes a `Failed` update for `id`, never a dead app.
    fn spawn(self: &Arc<Self>, id: String, f: impl FnOnce(&Core) + Send + 'static) {
        self.sh.activity.begin();
        let core = self.clone();
        let spawned = std::thread::Builder::new().name("appcore-worker".into()).spawn({
            let core = core.clone();
            move || {
                let generation = core.sh.tap.generation();
                let sync_id = id.clone();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| as_owner(&id, || f(&core))));
                if r.is_err() {
                    // A panic must not leave a request open. The popup hears the error first (it
                    // is the terminal update of this id); the engine's own `Cancelled` that follows
                    // is then dropped as a late update. The capture goes with the session.
                    core.router.handle(Update::Failed { request_id: id, error: UserError::Internal });
                    core.engine.cancel_current();
                }
                core.sync_tap(generation, &sync_id);
                core.sh.activity.end();
            }
        });
        if spawned.is_err() {
            self.sh.activity.end();
        }
    }

    /// The tap shows what the engine holds. When the engine holds nothing and nothing is in
    /// flight, whatever the tap still has is an orphan (a declined preview, a failed first request,
    /// an expired session): wipe it. `generation` guards against wiping a newer request's view.
    fn sync_tap(&self, generation: u64, owner: &str) {
        let st = self.engine.status();
        if !st.has_capture && st.open_request.is_none() {
            self.sh.tap.clear_if_stale(generation, owner);
        }
    }

    fn start(self: &Arc<Self>, spec: TriggerSpec) {
        if lock(&self.sh.state).paused {
            return;
        }
        let id = self.next_id();
        let mut snap = self.load_snap();
        if let Some(l) = spec.level_override {
            snap.level = l;
        }
        {
            let mut st = lock(&self.sh.state);
            st.put_spec(id.clone(), (spec.clone(), snap));
            st.preview = None;
        }
        let spec2 = spec.clone();
        let id2 = id.clone();
        self.spawn(id, move |core| {
            let mut t = Trigger::new(id2.clone());
            t.action = spec2.action;
            t.region = spec2.region;
            t.question = spec2.question.clone();
            t.language_choice = spec2.language_choice.clone();
            t.level_override = spec2.level_override;
            let r = core.engine.trigger(t);
            if r.is_err() {
                let _ = lock(&core.sh.state).take_spec(&id2);
            }
        });
    }

    fn follow(self: &Arc<Self>, kind: FollowUp) -> IpcResult<()> {
        if lock(&self.sh.state).session.is_none() {
            return Err(IpcError::new("no_session"));
        }
        // More and a follow-up MUST stop a running stream (ui/popup/ipc.ts), but the session
        // (held capture and turns) stays: the new request builds on it.
        self.engine.stop_current();
        let id = self.next_id();
        let id2 = id.clone();
        self.spawn(id, move |core| {
            if core.engine.follow_up(&id2, kind).is_err() {
                // The engine refused (session gone, already full). Tell the popup.
                core.router.handle(Update::Failed { request_id: id2, error: UserError::Internal });
            }
        });
        Ok(())
    }

    /// Retry, and the one-answer language and level switches. With a held capture the engine
    /// redoes the last request from it: the foreground window is NOT read again (the popup is in
    /// front by now). Without one (the first request never got a capture) it is a new trigger,
    /// which needs capture, so a paused app refuses it BEFORE anything running is stopped.
    fn redo(self: &Arc<Self>, opts: RetryOpts, edit: impl FnOnce(&mut TriggerSpec)) -> IpcResult<()> {
        let held = self.engine.status().has_session;
        let spec = {
            let mut st = lock(&self.sh.state);
            let paused = st.paused;
            let sess = st.session.as_mut().ok_or_else(|| IpcError::new("no_session"))?;
            if !held && paused {
                return Err(IpcError::new("capture_paused"));
            }
            edit(&mut sess.spec);
            sess.spec.clone()
        };
        if held {
            self.engine.stop_current();
            let id = self.next_id();
            let id2 = id.clone();
            self.spawn(id, move |core| {
                if core.engine.retry(&id2, opts).is_err() {
                    core.router.handle(Update::Failed { request_id: id2, error: UserError::Internal });
                }
            });
        } else {
            self.engine.cancel_current();
            self.start(spec);
        }
        Ok(())
    }
}

impl App {
    pub fn new(s: Services) -> App {
        let (emit_tx, emit_rx) = channel::<Emit>();
        let activity = Arc::new(Activity::default());
        let tap = Arc::new(ContextTap::default());
        let sh = Arc::new(Shared {
            state: Mutex::new(State::default()),
            tap: tap.clone(),
            emit_tx,
            host: s.host.clone(),
            activity: activity.clone(),
        });
        // One emitter thread: events leave in the order they were produced.
        {
            let emitter = s.emitter.clone();
            let act = activity.clone();
            let _ = std::thread::Builder::new().name("appcore-emitter".into()).spawn(move || {
                while let Ok(e) = emit_rx.recv() {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| emitter.emit(e.window, e.name, &e.json)));
                    drop(r);
                    act.end();
                }
            });
        }
        let engine = Arc::new(Engine::new(Deps {
            capturer: Arc::new(TappedCapturer { inner: s.capturer, tap: tap.clone() }),
            redactor: Arc::new(TappedRedactor { inner: s.redactor, tap: tap.clone() }),
            settings: Arc::new(FileSettingsStore::new(s.data_dir.clone())) as Arc<dyn SettingsStore>,
            secrets: s.secrets.clone(),
            providers: s.providers,
            history: s.history,
            clock: s.clock.clone(),
            sink: Arc::new(Router::new(sh.clone())),
        }));
        let core = Arc::new(Core {
            data_dir: s.data_dir,
            secrets: s.secrets,
            engine,
            router: Router::new(sh.clone()),
            sh: sh.clone(),
            key_tester: s.key_tester,
            signin: s.signin,
            signin_busy: std::sync::atomic::AtomicBool::new(false),
            clock: s.clock,
            probe: s.probe,
            alive: s.alive,
            primer: s.primer,
        });
        let (shell_tx, shell_rx) = channel::<ShellEvent>();
        {
            let core = core.clone();
            let _ = std::thread::Builder::new().name("appcore-shell".into()).spawn(move || {
                while let Ok(ev) = shell_rx.recv() {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle_shell_event(&core, ev)));
                    drop(r);
                    core.sh.activity.end();
                }
            });
        }
        App { core, shell_tx }
    }

    // ------------------------------------------------------------------ glue entry points

    /// Call from a timer (about every 30 s): runs the engine's expiry checks.
    pub fn tick(&self) {
        let generation = self.core.sh.tap.generation();
        self.core.engine.sweep_now();
        self.core.sync_tap(generation, "");
    }

    /// The region overlay finished. `None` = the user cancelled it.
    pub fn region_selected(&self, region: Option<Rect>) {
        if let Some(r) = region {
            self.core.start(TriggerSpec::new(QuickAction::Explain, Some(r)));
        }
    }

    /// Wait until the shell queue, the workers and the emitter queue are empty.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        self.core.sh.activity.wait_idle(timeout)
    }

    /// Updates dropped because their request already had a terminal update (for tests).
    pub fn dropped_after_terminal(&self) -> usize {
        lock(&self.core.sh.state).dropped_after_terminal
    }

    /// Feed an engine update as if it came from the engine (tests of the emitter layer).
    pub fn inject_update(&self, u: Update) {
        self.core.router.handle(u);
    }

    pub fn engine_status(&self) -> engine::EngineStatus {
        self.core.engine.status()
    }

    // ------------------------------------------------------------------ settings screen

    pub fn settings_load(&self) -> IpcResult<LoadedSettings> {
        let l = settings::load(&self.core.data_dir).map_err(map_settings_err)?;
        Ok(LoadedSettings {
            status: status_name(&l.status).to_string(),
            dropped_secret_fields: l.dropped_secret_fields,
            settings: l.settings,
        })
    }

    pub fn settings_save(&self, s: Settings) -> IpcResult<()> {
        settings::save(&self.core.data_dir, &s).map_err(map_settings_err)?;
        self.core.sh.host.settings_saved(&s);
        self.core.router.push_appearance(&s);
        Ok(())
    }

    pub fn languages_list(&self) -> Vec<prompt::Language> {
        prompt::Languages::builtin().all().to_vec()
    }

    pub fn hotkey_check(&self, a: HotkeyCheckArgs) -> HotkeyReport {
        let mut conflicts = Vec::new();
        let mut add = |kind: &str, detail: Option<String>| conflicts.push(HotkeyConflict { kind: kind.to_string(), detail });
        if a.hotkey.trim().is_empty() {
            if a.slot == HotkeySlot::Main {
                add("invalid", Some(HotkeyError::Empty.to_string()));
            }
            return HotkeyReport { ok: conflicts.is_empty(), conflicts };
        }
        match parse(&a.hotkey) {
            Err(e) => add(e.kind().as_str(), Some(e.to_string())),
            Ok(hk) => {
                let same = a.other.as_deref().filter(|o| !o.trim().is_empty()).and_then(|o| parse(o).ok()).is_some_and(|o| o == hk);
                if same {
                    add("same_as_other_hotkey", None);
                } else {
                    match self.core.probe.probe(a.slot, &hk) {
                        ProbeResult::Free => {}
                        ProbeResult::InUse => add("in_use_by_other_app", Some(hk.to_string())),
                        ProbeResult::Os(code) => add("invalid", Some(format!("os error {code}"))),
                    }
                }
            }
        }
        HotkeyReport { ok: conflicts.is_empty(), conflicts }
    }

    pub fn providers_status(&self) -> Vec<ProviderStatus> {
        let store = self.core.secrets.as_ref();
        [ProviderId::Anthropic, ProviderId::OpenAI, ProviderId::Google, ProviderId::DeepSeek, ProviderId::OpenRouter]
            .into_iter()
            .map(|p| ProviderStatus {
                provider: p,
                has_key: has_secret(store, p, PURPOSE_API_KEY),
                signed_in: p == ProviderId::OpenRouter && has_secret(store, p, PURPOSE_OAUTH),
                tier: (p == ProviderId::Google).then(|| "unknown".to_string()),
            })
            .collect()
    }

    pub fn provider_key_save(&self, provider: ProviderId, key: String) -> IpcResult<()> {
        let key = SecretString::new(key.trim());
        if key.is_empty() {
            return Err(IpcError::with_field("empty_key", "key"));
        }
        // A sign-in token or an admin key never works as an API key: refuse it before it is stored.
        if crate::adapters::key_kind_problem(provider, key.expose()).is_some() {
            return Err(IpcError::with_field("wrong_key_kind", "key"));
        }
        let k = secret_key(provider, PURPOSE_API_KEY).ok_or_else(IpcError::internal)?;
        self.core.secrets.set(&k, &key).map_err(|_| IpcError::with_message("secret_store", "the key could not be stored"))
    }

    /// The result carries the HTTP status of the provider's answer (`http_status`, test probe only; it is
    /// never serialised to the page). Never the key, never the body.
    pub fn provider_key_test(&self, provider: ProviderId, key: Option<String>) -> KeyTestResult {
        let key = match key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
            Some(k) => SecretString::new(k),
            None => match read_key(self.core.secrets.as_ref(), provider) {
                Some(k) => k,
                // Nothing typed, nothing saved: say so. This used to read "the provider rejected the key".
                None => return KeyTestResult::fail(KeyTestError::NoKey),
            },
        };
        if let Some(e) = crate::adapters::key_kind_problem(provider, key.expose()) {
            return KeyTestResult::fail(e);
        }
        let check = self.core.key_tester.test_detailed(provider, &key);
        crate::adapters::classify_key_check(&check).with_status(check.http_status)
    }

    pub fn provider_key_delete(&self, provider: ProviderId) -> IpcResult<()> {
        for purpose in [PURPOSE_API_KEY, PURPOSE_OAUTH] {
            if let Some(k) = secret_key(provider, purpose) {
                self.core.secrets.delete(&k).map_err(|_| IpcError::with_message("secret_store", "the key could not be deleted"))?;
            }
        }
        Ok(())
    }

    /// Blocks up to ~3 minutes. Run it on a thread or as an async Tauri command.
    pub fn openrouter_sign_in(&self) -> IpcResult<()> {
        use std::sync::atomic::Ordering;
        // Single flight: a second call while one waits is refused, not queued.
        if self.core.signin_busy.swap(true, Ordering::SeqCst) {
            return Err(IpcError::new("sign_in_busy"));
        }
        struct Release<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _release = Release(&self.core.signin_busy);
        match self.core.signin.sign_in() {
            Ok(key) => {
                let k = secret_key(ProviderId::OpenRouter, PURPOSE_OAUTH).ok_or_else(IpcError::internal)?;
                self.core.secrets.set(&k, &key).map_err(|_| IpcError::with_message("secret_store", "the key could not be stored"))?;
                self.make_openrouter_active();
                Ok(())
            }
            Err(SignInError::Cancelled) => Err(IpcError::new("sign_in_cancelled")),
            Err(SignInError::Timeout) => Err(IpcError::new("sign_in_timeout")),
            Err(SignInError::Failed) => Err(IpcError::new("sign_in_failed")),
        }
    }

    /// A signed-in user expects the requests to go to OpenRouter. Store that choice now, keeping every other
    /// setting. Best effort: the key is already stored, a settings file that cannot be read stays untouched.
    fn make_openrouter_active(&self) {
        let Ok(l) = settings::load(&self.core.data_dir) else { return };
        let mut s = l.settings;
        if s.provider == Some(ProviderId::OpenRouter) {
            return;
        }
        s.provider = Some(ProviderId::OpenRouter);
        if settings::save(&self.core.data_dir, &s).is_ok() {
            self.core.sh.host.settings_saved(&s);
        }
    }

    pub fn capture_paused_get(&self) -> bool {
        lock(&self.core.sh.state).paused
    }

    pub fn capture_paused_set(&self, paused: bool) {
        lock(&self.core.sh.state).paused = paused;
        self.core.sh.host.set_paused(paused);
    }

    pub fn alive_ping_preview(&self) -> IpcResult<String> {
        self.core.alive.preview_json().map_err(|_| IpcError::new("alive_unavailable"))
    }

    pub fn delete_everything(&self) -> IpcResult<()> {
        // Stop anything running first: a stream must not write history after the wipe.
        self.core.engine.cancel_current();
        self.core.engine.close_session();
        {
            let mut st = lock(&self.core.sh.state);
            st.session = None;
            st.preview = None;
            st.pending_specs.clear();
        }
        self.core.sh.tap.clear();
        self.core.primer.clear();
        // Nothing of the old session may stay on screen.
        self.core.sh.host.hide_preview();
        self.core.sh.host.hide_menu();
        self.core.sh.host.hide_popup();
        // Core files, the updater's files, the shell's files: removed now. The WebView2 profile and any
        // owned file that is locked are marked and removed at the next launch (`settings::run_pending_wipe`).
        let settings_result = settings::delete_all_owned(&self.core.data_dir, self.core.secrets.as_ref(), &owned_names());
        let alive_result = self.core.alive.delete_id();
        settings_result.map_err(map_settings_err)?;
        alive_result.map_err(|_| IpcError::with_message("delete_incomplete", "the install id could not be deleted"))?;
        Ok(())
    }

    pub fn app_info(&self) -> AppInfo {
        AppInfo {
            version: self.core.sh.host.app_version(),
            updated_date: self.core.sh.host.updated_date(),
            updates_available: self.core.sh.host.updates_available(),
        }
    }

    pub fn open_selftest(&self) {
        self.core.sh.host.open_selftest();
    }

    /// First-run decision (the shell asks once at startup): show the setup wizard only when the user has
    /// not finished or skipped it AND no provider is set up yet (no key for a direct provider, not signed in
    /// to OpenRouter). A settings file that cannot be read means "no": a wizard must never block a user whose
    /// file is merely locked for a moment.
    pub fn wizard_needed(&self) -> bool {
        let Ok(l) = settings::load(&self.core.data_dir) else { return false };
        wizard_decision(l.settings.wizard_done, &self.providers_status())
    }

    /// The wizard was finished or skipped: remember it and hide the window. The window is hidden even when
    /// the file cannot be written (the user must never be trapped); the error is still returned.
    pub fn wizard_close(&self) -> IpcResult<()> {
        let saved = settings::load(&self.core.data_dir).map_err(map_settings_err).and_then(|l| {
            let mut s = l.settings;
            s.wizard_done = true;
            self.settings_save(s)
        });
        // A sign-in still waiting for the browser ends with the window that started it.
        self.core.signin.cancel();
        self.core.sh.host.hide_wizard();
        saved
    }

    // ------------------------------------------------------------------ popup

    pub fn popup_get_context(&self) -> Option<PopupContext> {
        self.core.router.current_context()
    }

    pub fn popup_more(&self) -> IpcResult<()> {
        self.core.follow(FollowUp::Deepen)
    }

    pub fn popup_follow_up(&self, text: String, attachment_ids: Vec<String>) -> IpcResult<()> {
        let text: String = text.trim().to_string();
        if text.is_empty() {
            return Err(IpcError::with_field("empty_question", "text"));
        }
        if text.len() > MAX_QUESTION_BYTES {
            return Err(IpcError::with_field("value_too_large", "text"));
        }
        if !attachment_ids.is_empty() {
            // The engine's follow-up takes no files (contract gap, see the report).
            return Err(IpcError::new("followup_attachments_unsupported"));
        }
        self.core.follow(FollowUp::Ask(text))
    }

    pub fn popup_stop(&self) {
        let generation = self.core.sh.tap.generation();
        self.core.engine.stop_current();
        self.core.sync_tap(generation, "");
    }

    pub fn popup_retry(&self) -> IpcResult<()> {
        self.core.redo(RetryOpts::default(), |_| {})
    }

    pub fn popup_set_language(&self, code: String) -> IpcResult<()> {
        if prompt::Languages::builtin().get(&code).is_none() {
            return Err(IpcError::with_field("unknown_language", "code"));
        }
        let opts = RetryOpts { language_choice: Some(code.clone()), level: None };
        self.core.redo(opts, move |s| s.language_choice = Some(code))
    }

    pub fn popup_set_level(&self, level: Level) -> IpcResult<()> {
        let opts = RetryOpts { language_choice: None, level: Some(level) };
        self.core.redo(opts, move |s| s.level_override = Some(level))
    }

    pub fn popup_attach_files(&self, files: Vec<FilePayload>) -> Vec<AttachResult> {
        use base64::Engine as _;
        static CAPS: OnceLock<Option<attach::caps::CapsTable>> = OnceLock::new();
        let caps = CAPS.get_or_init(|| attach::caps::CapsTable::builtin().ok());
        let provider = self.core.load_snap().provider;
        let mut out = Vec::new();
        for f in files {
            let name: String = f.name.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(120).collect();
            let fail = |r: AttachRejection| AttachResult { name: name.clone(), ok: false, attachment: None, rejection: Some(r) };
            if f.data_base64.len() > MAX_FILE_BYTES * 4 / 3 + 8 {
                out.push(fail(AttachRejection::TooLarge));
                continue;
            }
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(f.data_base64.as_bytes()) else {
                out.push(fail(AttachRejection::Other));
                continue;
            };
            if bytes.len() > MAX_FILE_BYTES {
                out.push(fail(AttachRejection::TooLarge));
                continue;
            }
            let sniffed = match attach::sniff::sniff(&bytes) {
                Ok(s) => s,
                Err(_) => {
                    out.push(fail(AttachRejection::Unsupported));
                    continue;
                }
            };
            let att = Attachment::new(sniffed.kind(), sniffed.mime(), AttachmentOrigin::File, bytes);
            if let (Some(p), Some(Some(caps))) = (provider, Some(caps)) {
                if let Err(e) = attach::guards::check(std::slice::from_ref(&att), caps.get(p)) {
                    use attach::guards::{GuardError, Unsupported};
                    let r = match e {
                        GuardError::Unsupported { reason: Unsupported::PdfNotNative, .. } => AttachRejection::ProviderNoPdf,
                        GuardError::Unsupported { .. } | GuardError::Sniff { .. } | GuardError::KindMismatch { .. } => AttachRejection::Unsupported,
                        GuardError::TooLarge { .. } | GuardError::TotalTooLarge { .. } | GuardError::TooManyPages { .. } | GuardError::TooManyImages { .. } | GuardError::PdfTooLargeToVerify { .. } => AttachRejection::TooLarge,
                    };
                    out.push(fail(r));
                    continue;
                }
            }
            // A file that passed every check is still refused: the engine's follow-up takes no
            // files, so accepting one would show it as attached and then never send it. The bytes
            // are dropped here (and wiped); nothing is kept. Remove this refusal together with
            // engine support for files in a follow-up.
            let mut att = att;
            att.bytes.zeroize();
            out.push(fail(AttachRejection::Other));
        }
        out
    }

    /// Nothing is ever attached (see `popup_attach_files`), so there is nothing to remove.
    pub fn popup_remove_attachment(&self, _id: &str) {}

    pub fn popup_get_sent_image(&self, id: &str) -> Option<String> {
        let v = self.core.sh.tap.final_view()?;
        let (_, a) = v.attachments.iter().find(|(i, _)| i == id)?;
        (a.kind == AttachmentKind::Image).then(|| data_url(&a.mime, &a.bytes))
    }

    pub fn popup_copy_text(&self, text: &str) -> IpcResult<()> {
        if text.len() > MAX_COPY_BYTES {
            return Err(IpcError::with_field("value_too_large", "text"));
        }
        self.core.sh.host.copy_text(text).map_err(|_| IpcError::new("clipboard_failed"))
    }

    pub fn popup_open_link(&self, url: &str) -> IpcResult<()> {
        if !validate_http_url(url) {
            return Err(IpcError::with_field("invalid_url", "url"));
        }
        self.core.sh.host.open_url(url).map_err(|_| IpcError::new("open_failed"))
    }

    pub fn popup_open_settings(&self) {
        self.core.sh.host.open_settings();
    }

    pub fn popup_close(&self) {
        self.core.engine.close_session();
        {
            let mut st = lock(&self.core.sh.state);
            st.session = None;
        }
        self.core.sh.tap.clear();
        self.core.primer.clear();
        self.core.sh.host.hide_popup();
    }

    // ------------------------------------------------------------------ menu

    pub fn menu_choose(&self, action: &str) -> IpcResult<()> {
        let a = MenuAction::from_wire(action).ok_or_else(|| IpcError::with_field("unknown_action", "action"))?;
        self.on_event(ShellEvent::MenuAction(a));
        Ok(())
    }

    pub fn menu_dismiss(&self) {
        self.on_event(ShellEvent::MenuDismissed);
    }

    // ------------------------------------------------------------------ preview

    pub fn preview_get(&self) -> IpcResult<PreviewPayload> {
        lock(&self.core.sh.state).preview.clone().ok_or_else(|| IpcError::new("not_pending"))
    }

    pub fn preview_decide(&self, request_id: String, decision: PreviewDecision, _variant: String) -> IpcResult<()> {
        {
            let mut st = lock(&self.core.sh.state);
            match &st.preview {
                Some(p) if p.request_id == request_id => st.preview = None,
                _ => return Err(IpcError::new("not_pending")),
            }
        }
        self.core.sh.host.hide_preview();
        let d = if decision == PreviewDecision::Send { Decision::Send } else { Decision::Cancel };
        let id = request_id.clone();
        self.core.spawn(request_id, move |core| {
            let _ = core.engine.decide(&id, d);
        });
        Ok(())
    }

    pub fn preview_set_always(&self, value: bool) -> IpcResult<()> {
        let mut s = settings::load(&self.core.data_dir).map_err(map_settings_err)?.settings;
        s.preview_before_send = value;
        settings::save(&self.core.data_dir, &s).map_err(map_settings_err)?;
        self.core.sh.host.settings_saved(&s);
        Ok(())
    }

    // ------------------------------------------------------------------ one entry for all commands

    /// Run a command by name with JSON arguments; the result is JSON. Unknown name or bad
    /// arguments give a typed error, never a panic and never an echo of the arguments.
    pub fn invoke(&self, cmd: &str, args: serde_json::Value) -> IpcResult<serde_json::Value> {
        use serde::de::DeserializeOwned;
        use serde_json::{to_value, Value};
        fn parse<T: DeserializeOwned>(cmd: &str, args: Value) -> IpcResult<T> {
            let args = if args.is_null() { Value::Object(Default::default()) } else { args };
            serde_json::from_value(args).map_err(|_| IpcError::bad_args(cmd))
        }
        fn out<T: serde::Serialize>(v: T) -> IpcResult<Value> {
            to_value(v).map_err(|_| IpcError::internal())
        }
        let unit = || Ok(Value::Null);
        match cmd {
            "settings_load" => out(self.settings_load()?),
            "settings_save" => {
                let a: SettingsSaveArgs = parse(cmd, args)?;
                self.settings_save(a.settings)?;
                unit()
            }
            "languages_list" => out(self.languages_list()),
            "hotkey_check" => out(self.hotkey_check(parse(cmd, args)?)),
            "providers_status" => out(self.providers_status()),
            "provider_key_save" => {
                let a: ProviderKeySaveArgs = parse(cmd, args)?;
                self.provider_key_save(a.provider, a.key)?;
                unit()
            }
            "provider_key_test" => {
                let a: ProviderKeyTestArgs = parse(cmd, args)?;
                out(self.provider_key_test(a.provider, a.key))
            }
            "provider_key_delete" => {
                let a: ProviderArgs = parse(cmd, args)?;
                self.provider_key_delete(a.provider)?;
                unit()
            }
            "openrouter_sign_in" => {
                self.openrouter_sign_in()?;
                unit()
            }
            "capture_paused_get" => out(self.capture_paused_get()),
            "capture_paused_set" => {
                let a: PausedArgs = parse(cmd, args)?;
                self.capture_paused_set(a.paused);
                unit()
            }
            "alive_ping_preview" => out(self.alive_ping_preview()?),
            "delete_everything" => {
                self.delete_everything()?;
                unit()
            }
            "app_info" => out(self.app_info()),
            "open_selftest" => {
                self.open_selftest();
                unit()
            }
            "wizard_close" => {
                self.wizard_close()?;
                unit()
            }
            "popup_get_context" => out(self.popup_get_context()),
            "popup_more" => {
                self.popup_more()?;
                unit()
            }
            "popup_follow_up" => {
                let a: FollowUpArgs = parse(cmd, args)?;
                self.popup_follow_up(a.text, a.attachment_ids)?;
                unit()
            }
            "popup_stop" => {
                self.popup_stop();
                unit()
            }
            "popup_retry" => {
                self.popup_retry()?;
                unit()
            }
            "popup_set_language" => {
                let a: CodeArgs = parse(cmd, args)?;
                self.popup_set_language(a.code)?;
                unit()
            }
            "popup_set_level" => {
                let a: LevelArgs = parse(cmd, args)?;
                self.popup_set_level(a.level)?;
                unit()
            }
            "popup_attach_files" => {
                let a: FilesArgs = parse(cmd, args)?;
                out(self.popup_attach_files(a.files))
            }
            "popup_remove_attachment" => {
                let a: IdArgs = parse(cmd, args)?;
                self.popup_remove_attachment(&a.id);
                unit()
            }
            "popup_get_sent_image" => {
                let a: IdArgs = parse(cmd, args)?;
                out(self.popup_get_sent_image(&a.id))
            }
            "popup_copy_text" => {
                let a: TextArgs = parse(cmd, args)?;
                self.popup_copy_text(&a.text)?;
                unit()
            }
            "popup_open_link" => {
                let a: UrlArgs = parse(cmd, args)?;
                self.popup_open_link(&a.url)?;
                unit()
            }
            "popup_open_settings" => {
                self.popup_open_settings();
                unit()
            }
            "popup_close" => {
                self.popup_close();
                unit()
            }
            "menu_choose" => {
                let a: MenuChooseArgs = parse(cmd, args)?;
                self.menu_choose(&a.action)?;
                unit()
            }
            "menu_dismiss" => {
                self.menu_dismiss();
                unit()
            }
            "preview_get" => out(self.preview_get()?),
            "preview_decide" => {
                let a: PreviewDecideArgs = parse(cmd, args)?;
                self.preview_decide(a.request_id, a.decision, a.variant)?;
                unit()
            }
            "preview_set_always" => {
                let a: SetAlwaysArgs = parse(cmd, args)?;
                self.preview_set_always(a.value)?;
                unit()
            }
            _ => Err(IpcError::unknown_command(cmd)),
        }
    }
}

impl ShellEvents for App {
    /// Quick and non-blocking: the event goes to an ordered queue (shell T9 rule).
    fn on_event(&self, event: ShellEvent) {
        self.core.sh.activity.begin();
        if self.shell_tx.send(event).is_err() {
            self.core.sh.activity.end();
        }
    }
}

fn handle_shell_event(core: &Arc<Core>, ev: ShellEvent) {
    let host = &core.sh.host;
    let open_menu = |core: &Arc<Core>| {
        if lock(&core.sh.state).paused {
            return;
        }
        // The menu takes focus, so read the selection first (shell T9 rule).
        core.primer.prime();
        core.sh.host.show_menu();
    };
    match ev {
        ShellEvent::HotkeyPressed(HotkeyKind::Main) | ShellEvent::TrayAction(TrayAction::OpenMenu) => open_menu(core),
        ShellEvent::HotkeyPressed(HotkeyKind::Region) | ShellEvent::TrayAction(TrayAction::MarkRegion) => {
            if !lock(&core.sh.state).paused {
                host.start_region_marking();
            }
        }
        ShellEvent::MenuAction(a) => {
            host.hide_menu();
            let action = match a {
                MenuAction::Explain => Some(QuickAction::Explain),
                MenuAction::Translate => Some(QuickAction::Translate),
                MenuAction::Summarize => Some(QuickAction::Summarize),
                MenuAction::DraftReply => Some(QuickAction::DraftReply),
                MenuAction::MarkRegion => None,
            };
            match action {
                Some(q) => {
                    core.start(TriggerSpec::new(q, None));
                }
                None => {
                    core.primer.clear();
                    host.start_region_marking();
                }
            }
        }
        ShellEvent::MenuDismissed => {
            host.hide_menu();
            core.primer.clear();
        }
        ShellEvent::TrayAction(TrayAction::OpenSettings) => host.open_settings(),
        ShellEvent::TrayAction(TrayAction::TogglePause) => {
            let now = {
                let mut st = lock(&core.sh.state);
                st.paused = !st.paused;
                st.paused
            };
            host.set_paused(now);
        }
        ShellEvent::TrayAction(TrayAction::Quit) => host.quit(),
        ShellEvent::HotkeyThreadDied => host.hotkeys_died(),
    }
}
