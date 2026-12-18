//! Fakes for every port, plus a ready-made rig. Used by this crate's tests and by the glue
//! tests of the next lane. Engine fakes (`engine::fakes`) cover capturer, providers, history.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use contracts::{ProviderError, ProviderId, Settings};
use engine::fakes::{FakeCapturer, FakeClock, FakeHistory, FakeProviders};
use engine::traits::NoRedaction;
use secrets::{MemorySecretStore, SecretString};
use shell::hotkey::Hotkey;

use crate::ports::*;
use crate::wire::HotkeySlot;
use crate::{App, Services};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Default)]
pub struct FakeEmitter {
    pub events: Mutex<Vec<(String, String, String)>>,
}

impl FakeEmitter {
    pub fn all(&self) -> Vec<(String, String, String)> {
        lock(&self.events).clone()
    }
    /// Events of one name, payloads parsed.
    pub fn named(&self, name: &str) -> Vec<serde_json::Value> {
        lock(&self.events)
            .iter()
            .filter(|(_, n, _)| n == name)
            .map(|(_, _, j)| serde_json::from_str(j).unwrap_or(serde_json::Value::Null))
            .collect()
    }
    pub fn names(&self) -> Vec<String> {
        lock(&self.events).iter().map(|(_, n, _)| n.clone()).collect()
    }
}

impl EventEmitter for FakeEmitter {
    fn emit(&self, window_label: &str, event_name: &str, payload_json: &str) {
        lock(&self.events).push((window_label.into(), event_name.into(), payload_json.into()));
    }
}

#[derive(Default)]
pub struct FakeHost {
    pub calls: Mutex<Vec<String>>,
    pub copied: Mutex<Vec<String>>,
    pub opened: Mutex<Vec<String>>,
    pub fail_open: AtomicBool,
}

impl FakeHost {
    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }
    fn rec(&self, s: &str) {
        lock(&self.calls).push(s.to_string());
    }
}

impl HostActions for FakeHost {
    fn show_popup(&self) {
        self.rec("show_popup")
    }
    fn hide_popup(&self) {
        self.rec("hide_popup")
    }
    fn show_menu(&self) {
        self.rec("show_menu")
    }
    fn hide_menu(&self) {
        self.rec("hide_menu")
    }
    fn show_preview(&self) {
        self.rec("show_preview")
    }
    fn hide_preview(&self) {
        self.rec("hide_preview")
    }
    fn open_settings(&self) {
        self.rec("open_settings")
    }
    fn open_selftest(&self) {
        self.rec("open_selftest")
    }
    fn hide_wizard(&self) {
        self.rec("hide_wizard")
    }
    fn start_region_marking(&self) {
        self.rec("start_region_marking")
    }
    fn open_url(&self, url: &str) -> Result<(), PortError> {
        if self.fail_open.load(Ordering::SeqCst) {
            return Err(PortError);
        }
        lock(&self.opened).push(url.to_string());
        Ok(())
    }
    fn copy_text(&self, text: &str) -> Result<(), PortError> {
        lock(&self.copied).push(text.to_string());
        Ok(())
    }
    fn set_paused(&self, paused: bool) {
        self.rec(if paused { "paused" } else { "resumed" })
    }
    fn settings_saved(&self, _s: &Settings) {
        self.rec("settings_saved")
    }
    fn hotkeys_died(&self) {
        self.rec("hotkeys_died")
    }
    fn quit(&self) {
        self.rec("quit")
    }
    fn app_version(&self) -> String {
        "1.2.3".into()
    }
    fn updated_date(&self) -> Option<String> {
        Some("2026-12-01".into())
    }
}

pub struct FakeProbe(pub Mutex<ProbeResult>);

impl Default for FakeProbe {
    fn default() -> Self {
        Self(Mutex::new(ProbeResult::Free))
    }
}

impl HotkeyProbe for FakeProbe {
    fn probe(&self, _slot: HotkeySlot, _hotkey: &Hotkey) -> ProbeResult {
        *lock(&self.0)
    }
}

pub struct FakeKeyTester {
    pub result: Mutex<Result<(), ProviderError>>,
    pub seen: Mutex<Vec<(ProviderId, String)>>,
}

impl Default for FakeKeyTester {
    fn default() -> Self {
        Self { result: Mutex::new(Ok(())), seen: Mutex::new(Vec::new()) }
    }
}

impl KeyTester for FakeKeyTester {
    fn test(&self, provider: ProviderId, key: &SecretString) -> Result<(), ProviderError> {
        lock(&self.seen).push((provider, key.expose().to_string()));
        lock(&self.result).clone()
    }
}

pub struct FakeSignIn {
    pub result: Mutex<Result<String, SignInError>>,
    /// While true, `sign_in` waits (like the browser flow) until `cancel` is called.
    pub block: std::sync::atomic::AtomicBool,
    pub started: std::sync::atomic::AtomicBool,
    pub cancelled: std::sync::atomic::AtomicBool,
}

impl Default for FakeSignIn {
    fn default() -> Self {
        Self {
            result: Mutex::new(Ok("or-key-from-signin".into())),
            block: Default::default(),
            started: Default::default(),
            cancelled: Default::default(),
        }
    }
}

impl OpenRouterSignIn for FakeSignIn {
    fn sign_in(&self) -> Result<SecretString, SignInError> {
        use std::sync::atomic::Ordering::SeqCst;
        self.started.store(true, SeqCst);
        if self.block.load(SeqCst) {
            for _ in 0..1000 {
                if self.cancelled.swap(false, SeqCst) {
                    return Err(SignInError::Cancelled);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            return Err(SignInError::Timeout);
        }
        lock(&self.result).clone().map(SecretString::new)
    }
    fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Writes an `alive-id` file into the data dir so the delete scan has something to find.
pub struct FakeAlive {
    pub dir: PathBuf,
    pub deleted: AtomicUsize,
}

impl FakeAlive {
    pub fn new(dir: &Path) -> Self {
        let _ = std::fs::write(dir.join("alive-id"), b"0123456789abcdef");
        Self { dir: dir.to_path_buf(), deleted: AtomicUsize::new(0) }
    }
}

impl AliveService for FakeAlive {
    fn preview_json(&self) -> Result<String, PortError> {
        Ok(r#"{"install_id":"0123456789abcdef","app_version":"1.2.3"}"#.into())
    }
    fn delete_id(&self) -> Result<(), PortError> {
        self.deleted.fetch_add(1, Ordering::SeqCst);
        match std::fs::remove_file(self.dir.join("alive-id")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(PortError),
        }
    }
}

#[derive(Default)]
pub struct FakePrimer {
    pub primed: AtomicUsize,
    pub cleared: AtomicUsize,
}

impl CapturePrimer for FakePrimer {
    fn prime(&self) {
        self.primed.fetch_add(1, Ordering::SeqCst);
    }
    fn clear(&self) {
        self.cleared.fetch_add(1, Ordering::SeqCst);
    }
}

/// An `App` over fakes, with a temp data dir and Anthropic chosen and keyed.
pub struct Rig {
    pub app: App,
    pub dir: tempfile_dir::Dir,
    pub emitter: Arc<FakeEmitter>,
    pub host: Arc<FakeHost>,
    pub capturer: Arc<FakeCapturer>,
    pub providers: Arc<FakeProviders>,
    pub secrets: Arc<MemorySecretStore>,
    pub history: Arc<FakeHistory>,
    pub clock: Arc<FakeClock>,
    pub probe: Arc<FakeProbe>,
    pub key_tester: Arc<FakeKeyTester>,
    pub signin: Arc<FakeSignIn>,
    pub alive: Arc<FakeAlive>,
    pub primer: Arc<FakePrimer>,
}

/// Minimal self-removing temp dir (the crate has no runtime `tempfile` dependency).
pub mod tempfile_dir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static N: AtomicU64 = AtomicU64::new(0);

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Dir {
            let p = std::env::temp_dir().join(format!("appcore-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
            std::fs::create_dir_all(&p).expect("temp dir");
            Dir(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Default for Dir {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

impl Rig {
    pub fn new() -> Rig {
        use secrets::{SecretKey, SecretStore};
        let dir = tempfile_dir::Dir::new();
        let s = Settings { provider: Some(ProviderId::Anthropic), ..Settings::default() };
        settings::save(dir.path(), &s).expect("seed settings");
        let secrets = Arc::new(MemorySecretStore::new());
        secrets
            .set(&SecretKey::new(ProviderId::Anthropic, "api_key").unwrap(), &SecretString::new("sk-test-key"))
            .unwrap();
        let emitter = Arc::new(FakeEmitter::default());
        let host = Arc::new(FakeHost::default());
        let capturer = Arc::new(FakeCapturer::new());
        let providers = FakeProviders::new();
        let history = Arc::new(FakeHistory::default());
        let clock = Arc::new(FakeClock::default());
        let probe = Arc::new(FakeProbe::default());
        let key_tester = Arc::new(FakeKeyTester::default());
        let signin = Arc::new(FakeSignIn::default());
        let alive = Arc::new(FakeAlive::new(dir.path()));
        let primer = Arc::new(FakePrimer::default());
        let app = App::new(Services {
            data_dir: dir.path().to_path_buf(),
            secrets: secrets.clone(),
            capturer: capturer.clone(),
            redactor: Arc::new(NoRedaction),
            providers: Arc::new(providers.clone()),
            key_tester: key_tester.clone(),
            signin: signin.clone(),
            history: history.clone(),
            clock: clock.clone(),
            probe: probe.clone(),
            alive: alive.clone(),
            host: host.clone(),
            emitter: emitter.clone(),
            primer: primer.clone(),
        });
        Rig { app, dir, emitter, host, capturer, providers, secrets, history, clock, probe, key_tester, signin, alive, primer }
    }

    /// Wait for the emitter queue only (a parked stream keeps `settle` from finishing).
    pub fn settle_emitter(&self) {
        let t = std::time::Instant::now();
        let mut last = 0;
        let mut stable = 0;
        while t.elapsed() < std::time::Duration::from_secs(5) && stable < 5 {
            let n = self.emitter.all().len();
            stable = if n == last { stable + 1 } else { 0 };
            last = n;
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Wait for all queues; panics after 10 s so a hang fails the test instead of the run.
    pub fn settle(&self) {
        assert!(self.app.wait_idle(std::time::Duration::from_secs(10)), "app did not become idle");
    }
}

impl Default for Rig {
    fn default() -> Self {
        Self::new()
    }
}
