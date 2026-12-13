//! Thin hook over `crates/updater`: check on schedule, install, and the U3 revert watchdog.
//! No update logic lives here. Every decision (what to download, what is newer, when a revert
//! runs) is in the `updater` crate; this file only calls it in the order its docs require
//! (`crates/updater/src/revert.rs`, "How the Tauri layer calls this").
//!
//! Channels: the beta build (feature `beta`) has the client; the Store build (feature `store`, no
//! `beta`) has none and every method here is a no-op ([`ENABLED`] is false). The Store delivers updates.
//!
//! # What is wired
//! 1. [`Hook::on_start`], first thing at every launch of the primary instance: `Watchdog::on_start`.
//! 2. [`Hook::after_start`], right after: on the first launch of an update (the pending marker names
//!    the running version) `Watchdog::track` runs BEFORE `pending::mark_installed`. A `track` error
//!    leaves the marker in place, so the next launch tries again.
//! 3. [`Hook::mark_healthy`] once the pages rendered and `HEALTHY_AFTER_SECS` passed.
//! 4. [`Hook::mark_clean_exit`] only when [`Lifecycle::clean_exit_allowed`] (a rendered page and an
//!    exit the user asked for). Nothing else calls it: not a panic hook, not an error path.
//! 5. [`Hook::check_once`] and [`spawn_background`]: `Updater::check` at launch and then after every
//!    `schedule::next_check_in` (about 12 h).
//!
//! # TODO: needs a product decision, deliberately NOT invented here
//! * **Public key.** No compiled-in update key exists in the repo ([`UPDATE_PUBLIC_KEY`] is `None`).
//!   With no key the client is inert: no check, no install, no network.
//! * **Setting "automatic updates".** DONE: `Settings::auto_update` (default ON, an old file loads ON).
//!   [`Hook`] reads it from the settings file before every check and every install
//!   (`appcore::auto_update_enabled`, read-only). OFF: no check, no download, no install, and a
//!   pending downloaded installer waits; the watchdog and `after_start` (tracking a just-installed
//!   update) still run, they are not updates. The key is a second, independent switch.
//! * **Previous version.** `Watchdog::track(version, previous)` needs the version the update replaced.
//!   Nothing records it: `Pending` has no such field and the marker refuses unknown fields. This hook
//!   passes `None`, so a failed update is pinned (never offered again) but never rolled back.
//!   Options: the old process records its own version before it starts the installer, or the
//!   marker gains a field (a change in `crates/updater`).
//! * **Running the installer.** [`UnwiredLauncher`] returns `Err("not wired yet")`. Whether the app
//!   exits, who restarts the new version and what the user sees is a product decision.
//! * **Real `Reverter`.** [`UnwiredReverter`] returns `Err("not wired yet")`. It must verify the
//!   signature of the kept installer (like `Pending::verify`) before it runs it, and it must close the
//!   check-to-run gap noted in `revert.rs` (hash then run are separate steps).
//! * **Files.** The updater writes `updater-state.json`, `revert-watchdog.json`, `pending-update.json`
//!   and `updates/` in the data folder. They are in `appcore::EXTRA_OWNED_FILES` / `EXTRA_OWNED_DIRS`
//!   (a test pins the names to `crates/updater`), so "delete everything" removes them at once.
//!   After a delete the watchdog has no state: `on_start` says `NotTracked`, so the next launch is
//!   an ordinary launch, never a failed start and never a revert; `mark_healthy` and `mark_clean_exit`
//!   do nothing without state. The update thread may write `updater-state.json` again at its next check
//!   (about 12 h); that is a fresh state, not old data.

/// The base64 line of the minisign public key compiled into the app. `None` until the key exists
/// (docs/UPDATE-KEYS.md says it is compiled in; the build step that supplies it is not written).
pub const UPDATE_PUBLIC_KEY: Option<&str> = None;

/// True when this build contains the update client (the beta channel).
pub const ENABLED: bool = cfg!(all(feature = "beta", not(feature = "store")));

/// What the launch code does after `Hook::on_start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAction {
    /// Start the app.
    Continue,
    /// A revert ran: do not start the app.
    Stop,
}

impl StartAction {
    /// Only a revert that ran stops the launch; every other outcome (and an error) starts the app.
    pub fn from_outcome<E>(r: &Result<bool, E>) -> StartAction {
        match r {
            Ok(true) => StartAction::Stop,
            _ => StartAction::Continue,
        }
    }
}

/// Unix seconds of the last completed update (Settings > About). `None` in the Store build.
pub fn updated_unix(data_dir: &std::path::Path) -> Option<u64> {
    #[cfg(all(feature = "beta", not(feature = "store")))]
    {
        use ::updater::{FileStorage, Storage};
        FileStorage::new(data_dir).load().ok().and_then(|s| s.last_updated)
    }
    #[cfg(not(all(feature = "beta", not(feature = "store"))))]
    {
        let _ = data_dir;
        None
    }
}

/// Seconds since 1970 (0 if the clock is before it; the callers only compare differences).
pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(all(feature = "beta", not(feature = "store")))]
mod real {
    use super::{unix_now, StartAction, UPDATE_PUBLIC_KEY};
    use crate::lifecycle::Lifecycle;
    use semver::Version;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;
    use updater::endpoint::Endpoint;
    use updater::fetch::Fetch;
    use updater::pending::{self, Pending};
    use updater::{
        CheckOutcome, FileStorage, NetguardPolicy, OsRng, PublicKey, RevertPlan, Reverter, StartOutcome, Storage,
        UpdateError, UrlPolicy, UreqFetch, Watchdog, WatchdogError,
    };

    /// TODO (product): verify the signature of `plan.previous_installer`, then run it. Until then the
    /// watchdog pins the failed version and the revert reports failure (it retries at most 3 launches).
    pub struct UnwiredReverter;

    impl Reverter for UnwiredReverter {
        fn revert(&self, _plan: &RevertPlan) -> Result<(), String> {
            Err("not wired yet".to_string())
        }
    }

    /// Runs a verified installer. TODO (product): exit, restart and what the user sees.
    pub trait InstallLauncher: Send + Sync {
        fn launch(&self, installer: &Pending) -> Result<(), String>;
    }

    pub struct UnwiredLauncher;

    impl InstallLauncher for UnwiredLauncher {
        fn launch(&self, _installer: &Pending) -> Result<(), String> {
            Err("not wired yet".to_string())
        }
    }

    /// Result of the first launch after an update.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum AfterStart {
        /// No pending marker for the running version: an ordinary launch.
        NotAnUpdate,
        /// Tracked, then the marker was removed.
        Tracked,
        /// `track` failed; the marker stays and the next launch retries.
        TrackFailed(String),
        /// Tracked, but the marker could not be removed (the next launch tracks again: harmless).
        MarkFailed(String),
    }

    /// Result of `try_install`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum InstallStep {
        NothingPending,
        /// The user switched automatic updates off: nothing was checked, nothing runs.
        Off,
        /// The installer did not verify with the compiled-in key. Nothing runs.
        NotVerified,
        /// The marker vanished between verify and launch (a later check cancelled it).
        Cancelled,
        Launched,
        LaunchFailed(String),
    }

    pub struct Hook {
        data_dir: PathBuf,
        running: Version,
        key: Option<PublicKey>,
        reverter: Box<dyn Reverter + Send + Sync>,
        launcher: Box<dyn InstallLauncher>,
        /// The user's "automatic updates" switch, asked before every check and install.
        auto_update: Box<dyn Fn() -> bool + Send + Sync>,
    }

    impl Hook {
        /// The production hook. `None` when `version_text` is not a version.
        pub fn open(data_dir: PathBuf, version_text: &str) -> Option<Hook> {
            let key = UPDATE_PUBLIC_KEY.and_then(|k| PublicKey::parse(k).ok());
            let switch_dir = data_dir.clone();
            Some(
                Hook::with_parts(data_dir, version_text, key, Box::new(UnwiredReverter), Box::new(UnwiredLauncher))?
                    .with_auto_update(Box::new(move || appcore::auto_update_enabled(&switch_dir))),
            )
        }

        /// Replace the switch (the default is always ON). `open` installs the settings-file reader.
        pub fn with_auto_update(mut self, f: Box<dyn Fn() -> bool + Send + Sync>) -> Hook {
            self.auto_update = f;
            self
        }

        pub fn with_parts(
            data_dir: PathBuf,
            version_text: &str,
            key: Option<PublicKey>,
            reverter: Box<dyn Reverter + Send + Sync>,
            launcher: Box<dyn InstallLauncher>,
        ) -> Option<Hook> {
            let running = crate::lifecycle::running_version(version_text)?.version;
            Some(Hook { data_dir, running, key, reverter, launcher, auto_update: Box::new(|| true) })
        }

        /// With a key the client runs; without one it is inert.
        pub fn enabled(&self) -> bool {
            self.key.is_some()
        }

        pub fn data_dir(&self) -> &Path {
            &self.data_dir
        }

        fn with_watchdog<T>(&self, f: impl FnOnce(&Watchdog<'_>) -> T) -> T {
            let storage = FileStorage::new(&self.data_dir);
            f(&Watchdog { data_dir: &self.data_dir, storage: &storage, reverter: self.reverter.as_ref() })
        }

        /// First thing at every launch of the PRIMARY instance. A second instance must not call it.
        /// An `Err` means the state could not be written: start normally.
        pub fn on_start(&self) -> StartAction {
            let reverted = self.with_watchdog(|w| w.on_start(&self.running)).map(|o| matches!(o, StartOutcome::Reverted(_)));
            StartAction::from_outcome(&reverted)
        }

        #[cfg(test)]
        fn on_start_outcome(&self) -> Result<StartOutcome, WatchdogError> {
            self.with_watchdog(|w| w.on_start(&self.running))
        }

        /// The first launch of an update: `track` BEFORE `pending::mark_installed`.
        pub fn after_start(&self, now: u64) -> AfterStart {
            let Some(p) = pending::pending(&self.data_dir) else { return AfterStart::NotAnUpdate };
            if !same_version(&p.version, &self.running) {
                return AfterStart::NotAnUpdate;
            }
            // TODO (product): `previous` is unknown, see the module doc.
            if let Err(e) = self.with_watchdog(|w| w.track(&self.running, None)) {
                return AfterStart::TrackFailed(e.to_string());
            }
            // What `Updater::mark_installed` does, without building a full `Updater` (it needs the
            // network parts): remove the marker, then record the update time.
            match pending::mark_installed(&self.data_dir) {
                Ok(_) => {
                    let _ = FileStorage::new(&self.data_dir).update(&mut |s| s.last_updated = Some(now));
                    AfterStart::Tracked
                }
                Err(e) => AfterStart::MarkFailed(e.to_string()),
            }
        }

        /// The pages rendered and the app ran long enough.
        pub fn mark_healthy(&self) -> Result<(), WatchdogError> {
            self.with_watchdog(|w| w.mark_healthy(&self.running))
        }

        /// Only for an exit the user asked for, after a page rendered. Call it BEFORE spawning anything.
        pub fn mark_clean_exit(&self, life: &Lifecycle) -> Result<bool, WatchdogError> {
            if !life.clean_exit_allowed() {
                return Ok(false);
            }
            self.with_watchdog(|w| w.mark_clean_exit(&self.running))?;
            Ok(true)
        }

        /// One `Updater::check` against the production endpoint. `Ok(None)` = inert (no key).
        pub fn check_once(&self, now: u64) -> Result<Option<CheckOutcome>, UpdateError> {
            let fetch = UreqFetch::new();
            self.check_with(&fetch, &NetguardPolicy, &Endpoint::production(), now)
        }

        pub fn check_with(
            &self,
            fetch: &dyn Fetch,
            policy: &dyn UrlPolicy,
            endpoint: &Endpoint,
            now: u64,
        ) -> Result<Option<CheckOutcome>, UpdateError> {
            let Some(key) = &self.key else { return Ok(None) };
            // The one gate for every network use of the client: OFF means no request at all.
            if !(self.auto_update)() {
                return Ok(None);
            }
            let storage = FileStorage::new(&self.data_dir);
            let u = updater::Updater {
                installed: self.running.clone(),
                channel: updater::Channel::Beta,
                data_dir: &self.data_dir,
                key,
                endpoint,
                policy,
                fetch,
                storage: &storage,
            };
            u.check(&mut OsRng, now).map(Some)
        }

        /// updater lib.rs step 3: check once more, then run a verified pending installer.
        pub fn try_install(&self, now: u64) -> InstallStep {
            let Some(key) = &self.key else { return InstallStep::NothingPending };
            if !(self.auto_update)() {
                return InstallStep::Off;
            }
            let _ = self.check_once(now); // offline: the marker stays and is verified below
            self.install_pending(key)
        }

        pub(crate) fn install_pending(&self, key: &PublicKey) -> InstallStep {
            // A pending installer that was downloaded before the switch went OFF must not run.
            if !(self.auto_update)() {
                return InstallStep::Off;
            }
            let Some(p) = pending::pending(&self.data_dir) else { return InstallStep::NothingPending };
            if p.version <= self.running || !p.verify(key) {
                return InstallStep::NotVerified;
            }
            // Right before spawning the installer the marker must still be there.
            if pending::pending(&self.data_dir).is_none() {
                return InstallStep::Cancelled;
            }
            match self.launcher.launch(&p) {
                Ok(()) => InstallStep::Launched,
                Err(e) => InstallStep::LaunchFailed(e),
            }
        }
    }

    fn same_version(a: &Version, b: &Version) -> bool {
        (a.major, a.minor, a.patch, &a.pre) == (b.major, b.minor, b.patch, &b.pre)
    }

    /// Two detached threads: the health timer (always), and the update loop (only with a key).
    /// They are never joined; the process exit ends them.
    pub fn spawn_background(hook: Arc<Hook>, life: Arc<Lifecycle>) -> std::io::Result<()> {
        let started = unix_now();
        {
            let (hook, life) = (hook.clone(), life.clone());
            std::thread::Builder::new().name("health-timer".into()).spawn(move || {
                // Poll: the pages may render after the first minute.
                let mut due_seen = false;
                for _ in 0..(24 * 3600 / 5) {
                    std::thread::sleep(Duration::from_secs(5));
                    let due = updater::healthy_due(started, unix_now());
                    if due && !due_seen {
                        due_seen = true;
                        crate::probe::emit("healthy_due", &[("ui_ready", crate::probe::V::B(life.ui_ready()))]);
                    }
                    if life.healthy_allowed(due) {
                        crate::probe::emit("healthy_allowed", &[]);
                        // A transient write error (a virus scanner holding the file) must not leave the launch unconfirmed.
                        let r = crate::lifecycle::retry_ok(
                            || hook.mark_healthy(),
                            std::thread::sleep,
                            crate::lifecycle::HEALTHY_TRIES,
                            crate::lifecycle::HEALTHY_RETRY_STEP,
                        );
                        crate::probe::emit("healthy_marked", &[("ok", crate::probe::V::B(r.is_ok()))]);
                        return;
                    }
                }
            })?;
        }
        if hook.enabled() {
            std::thread::Builder::new().name("update-check".into()).spawn(move || {
                let _ = hook.try_install(unix_now());
                loop {
                    let delay = updater::schedule::next_check_in(&mut OsRng)
                        .unwrap_or(Duration::from_secs(updater::schedule::CHECK_INTERVAL_SECS));
                    std::thread::sleep(delay);
                    let _ = hook.check_once(unix_now());
                }
            })?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::Mutex;

        /// The sample key of the minisign-verify documentation: valid text, no private half needed.
        const SAMPLE_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";

        struct CountingReverter(Arc<AtomicU32>);
        impl Reverter for CountingReverter {
            fn revert(&self, _plan: &RevertPlan) -> Result<(), String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err("not wired yet".into())
            }
        }

        struct Launcher(Arc<Mutex<Vec<String>>>);
        impl InstallLauncher for Launcher {
            fn launch(&self, p: &Pending) -> Result<(), String> {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).push(p.version.to_string());
                Ok(())
            }
        }

        fn hook(dir: &Path, version: &str, key: bool) -> (Hook, Arc<AtomicU32>) {
            let calls = Arc::new(AtomicU32::new(0));
            let h = Hook::with_parts(
                dir.to_path_buf(),
                version,
                key.then(|| PublicKey::parse(SAMPLE_KEY).expect("sample key parses")),
                Box::new(CountingReverter(calls.clone())),
                Box::new(UnwiredLauncher),
            )
            .expect("version parses");
            (h, calls)
        }

        /// Write a pending marker the way the updater crate does, for `version`.
        fn write_pending(dir: &Path, version: &str) {
            let v = Version::parse(version).expect("version");
            std::fs::create_dir_all(dir.join(pending::UPDATES_DIR)).expect("updates dir");
            std::fs::write(pending::installer_path(dir, &v), b"installer bytes").expect("installer");
            pending::write_pending(
                dir,
                &Pending {
                    version: v.clone(),
                    path: pending::installer_path(dir, &v),
                    sha256: "0".repeat(64),
                    signature: "sig".into(),
                },
            )
            .expect("marker");
        }

        fn watchdog_file(dir: &Path) -> Option<String> {
            std::fs::read_to_string(dir.join(updater::revert::WATCHDOG_FILE)).ok()
        }

        #[test]
        fn the_stub_reverter_and_launcher_say_not_wired() {
            let plan = RevertPlan {
                failed: Version::new(1, 1, 0),
                previous: Version::new(1, 0, 0),
                previous_installer: PathBuf::from("x"),
            };
            assert_eq!(UnwiredReverter.revert(&plan), Err("not wired yet".to_string()));
            let p = Pending { version: Version::new(1, 1, 0), path: PathBuf::from("x"), sha256: String::new(), signature: String::new() };
            assert_eq!(UnwiredLauncher.launch(&p), Err("not wired yet".to_string()));
        }

        #[test]
        fn first_launch_of_an_update_tracks_before_it_removes_the_marker() {
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.1.0");
            let (h, _) = hook(d.path(), "1.1.0", false);
            assert_eq!(h.after_start(1_000), AfterStart::Tracked);
            // Both effects are visible: the watchdog tracks launch 1, the marker is gone, the time is stored.
            let tracked = watchdog_file(d.path()).expect("watchdog state written");
            assert!(tracked.contains("1.1.0") && tracked.contains("\"unconfirmed\":1"), "{tracked}");
            assert!(pending::pending(d.path()).is_none());
            assert_eq!(FileStorage::new(d.path()).load().expect("state").last_updated, Some(1_000));
        }

        #[test]
        fn a_failing_track_keeps_the_marker_for_the_next_launch() {
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.1.0");
            // The watchdog file path is taken by a directory: `track` cannot write it.
            std::fs::create_dir(d.path().join(updater::revert::WATCHDOG_FILE)).expect("block the file");
            let (h, _) = hook(d.path(), "1.1.0", false);
            assert!(matches!(h.after_start(1_000), AfterStart::TrackFailed(_)));
            assert!(pending::pending(d.path()).is_some(), "marker must survive so the next launch retries");
            assert_eq!(FileStorage::new(d.path()).load().expect("state").last_updated, None);
        }

        #[test]
        fn an_ordinary_launch_tracks_nothing() {
            let d = tempfile::tempdir().expect("tmp");
            let (h, _) = hook(d.path(), "1.1.0", false);
            assert_eq!(h.after_start(1), AfterStart::NotAnUpdate);
            write_pending(d.path(), "1.2.0"); // a newer update is waiting; this launch is not it
            assert_eq!(h.after_start(1), AfterStart::NotAnUpdate);
            assert!(watchdog_file(d.path()).is_none());
            assert!(pending::pending(d.path()).is_some());
        }

        #[test]
        fn only_a_ran_revert_stops_the_launch() {
            assert_eq!(StartAction::from_outcome::<()>(&Ok(true)), StartAction::Stop);
            assert_eq!(StartAction::from_outcome::<()>(&Ok(false)), StartAction::Continue);
            assert_eq!(StartAction::from_outcome(&Err(())), StartAction::Continue);
        }

        #[test]
        fn three_failed_starts_pin_the_version_and_no_revert_runs_without_a_previous_version() {
            // `track` gets `None` for the previous version (TODO in the module doc), so launch 4 pins the
            // failed version, ends tracking and reports NoPreviousInstaller; the reverter is never called.
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.1.0");
            let (h, calls) = hook(d.path(), "1.1.0", false);
            assert_eq!(h.on_start(), StartAction::Continue); // launch 1: not tracked yet
            assert_eq!(h.after_start(5), AfterStart::Tracked); // tracked, count 1
            assert!(matches!(h.on_start_outcome(), Ok(StartOutcome::Counted { failed: 1 }))); // launch 2
            assert!(matches!(h.on_start_outcome(), Ok(StartOutcome::Counted { failed: 2 }))); // launch 3
            assert!(matches!(h.on_start_outcome(), Ok(StartOutcome::NoPreviousInstaller))); // launch 4
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            let st = FileStorage::new(d.path()).load().expect("state");
            assert_eq!(st.blocked_up_to.as_deref(), Some("1.1.0"));
            assert!(watchdog_file(d.path()).is_none(), "tracking ended");
        }

        #[test]
        fn clean_exit_is_refused_without_a_rendered_page_or_without_the_user() {
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.1.0");
            let (h, _) = hook(d.path(), "1.1.0", false);
            h.after_start(1);
            let before = watchdog_file(d.path());
            let life = Lifecycle::new();
            assert!(!h.mark_clean_exit(&life).expect("ok"));
            life.mark_user_exit();
            assert!(!h.mark_clean_exit(&life).expect("ok"));
            let life = Lifecycle::new();
            life.mark_ui_ready();
            assert!(!h.mark_clean_exit(&life).expect("ok"));
            assert_eq!(watchdog_file(d.path()), before, "state must be untouched by refused exits");
            life.mark_user_exit();
            assert!(h.mark_clean_exit(&life).expect("ok"));
            assert!(watchdog_file(d.path()).is_none(), "tracking ends on a clean exit");
        }

        #[test]
        fn mark_healthy_ends_tracking() {
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.1.0");
            let (h, _) = hook(d.path(), "1.1.0", false);
            h.after_start(1);
            assert!(watchdog_file(d.path()).is_some());
            h.mark_healthy().expect("ok");
            assert!(watchdog_file(d.path()).is_none());
        }

        #[test]
        fn without_a_key_the_client_is_inert() {
            let d = tempfile::tempdir().expect("tmp");
            let (h, _) = hook(d.path(), "1.0.0", false);
            assert!(!h.enabled());
            assert!(matches!(h.check_once(1), Ok(None)));
            assert_eq!(h.try_install(1), InstallStep::NothingPending);
            assert!(!super::super::UPDATE_PUBLIC_KEY.is_some(), "a real key must be a deliberate change");
        }

        #[test]
        fn with_a_key_the_placeholder_host_refuses_every_request() {
            // `Endpoint::production()` has a `TBD-` host until the domain is decided: netguard refuses it.
            let d = tempfile::tempdir().expect("tmp");
            let (h, _) = hook(d.path(), "1.0.0", true);
            assert!(h.enabled());
            let r = h.check_once(1);
            assert!(matches!(r, Err(UpdateError::Netguard(_))), "{r:?}");
        }

        #[test]
        fn an_unverifiable_installer_is_never_launched() {
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.2.0");
            let launched = Arc::new(Mutex::new(Vec::new()));
            let h = Hook::with_parts(
                d.path().to_path_buf(),
                "1.1.0",
                Some(PublicKey::parse(SAMPLE_KEY).expect("key")),
                Box::new(UnwiredReverter),
                Box::new(Launcher(launched.clone())),
            )
            .expect("hook");
            // The marker's signature is junk: `Pending::verify` must fail, so the launcher stays unused.
            assert_eq!(h.install_pending(h.key.as_ref().expect("key")), InstallStep::NotVerified);
            assert!(launched.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
        }

        /// A network that counts its requests and always fails.
        struct CountingFetch(std::cell::Cell<u32>);
        impl Fetch for CountingFetch {
            fn get(
                &self,
                _url: &updater::CheckedUrl,
                _start: u64,
                _max: u64,
                _sink: &mut dyn updater::Sink,
            ) -> Result<updater::fetch::FetchInfo, updater::fetch::FetchError> {
                self.0.set(self.0.get() + 1);
                Err(updater::fetch::FetchError::Transport("test".into()))
            }
        }

        fn hook_with_switch(dir: &Path, on: Arc<std::sync::atomic::AtomicBool>) -> Hook {
            hook(dir, "1.0.0", true).0.with_auto_update(Box::new(move || on.load(Ordering::SeqCst)))
        }

        #[test]
        fn switched_off_the_client_makes_no_request_and_switched_on_it_does() {
            let d = tempfile::tempdir().expect("tmp");
            let on = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let h = hook_with_switch(d.path(), on.clone());
            let fetch = CountingFetch(std::cell::Cell::new(0));
            let ep = Endpoint::with_base("https://updates.example.org/");
            assert!(matches!(h.check_with(&fetch, &NetguardPolicy, &ep, 1), Ok(None)));
            assert_eq!(fetch.0.get(), 0, "OFF: no request at all");
            assert!(!d.path().join(updater::storage::STATE_FILE).exists(), "OFF: nothing written either");
            // The same hook, switch flipped ON: the check goes on to the URL guard, which refuses this
            // undeclared host (a real request needs the declared update host; see the placeholder test below).
            on.store(true, Ordering::SeqCst);
            let r = h.check_with(&fetch, &NetguardPolicy, &ep, 1);
            assert!(matches!(r, Err(UpdateError::Netguard(_))), "ON: the check ran and stopped at netguard: {r:?}");
            assert_eq!(fetch.0.get(), 0, "netguard refuses before any request");
        }

        #[test]
        fn switched_off_nothing_is_checked_and_a_pending_installer_is_not_run() {
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.2.0");
            let launched = Arc::new(Mutex::new(Vec::new()));
            let h = Hook::with_parts(
                d.path().to_path_buf(),
                "1.1.0",
                Some(PublicKey::parse(SAMPLE_KEY).expect("key")),
                Box::new(UnwiredReverter),
                Box::new(Launcher(launched.clone())),
            )
            .expect("hook")
            .with_auto_update(Box::new(|| false));
            assert_eq!(h.try_install(1), InstallStep::Off);
            assert_eq!(h.install_pending(h.key.as_ref().expect("key")), InstallStep::Off);
            assert!(launched.lock().unwrap_or_else(|e| e.into_inner()).is_empty());
            assert!(pending::pending(d.path()).is_some(), "the downloaded installer waits, untouched");
            // Tracking an installed update is not an update action: it still runs.
            write_pending(d.path(), "1.1.0");
            assert_eq!(h.after_start(7), AfterStart::Tracked);
        }

        #[test]
        fn the_open_hook_reads_the_switch_from_the_settings_file() {
            let d = tempfile::tempdir().expect("tmp");
            // Open needs a key to be enabled; the key is `None` in this build, so test the reader it installs.
            let h = Hook::open(d.path().to_path_buf(), "1.0.0").expect("hook");
            assert!((h.auto_update)(), "no settings file: ON");
            std::fs::write(d.path().join("settings.json"), r#"{"schema_version":1,"auto_update":false}"#).expect("write");
            assert!(!(h.auto_update)(), "the file says OFF");
            std::fs::write(d.path().join("settings.json"), r#"{"schema_version":1}"#).expect("write");
            assert!((h.auto_update)(), "an old file without the field: ON");
        }

        #[test]
        fn the_delete_everything_names_match_the_files_the_updater_writes() {
            use appcore::{EXTRA_OWNED_DIRS, EXTRA_OWNED_FILES};
            for n in [updater::storage::STATE_FILE, pending::PENDING_FILE, updater::revert::WATCHDOG_FILE] {
                assert!(EXTRA_OWNED_FILES.contains(&n), "{n} is written by the updater but not deleted by delete-everything");
            }
            assert!(EXTRA_OWNED_DIRS.contains(&pending::UPDATES_DIR));
        }

        #[test]
        fn a_delete_everything_leaves_no_state_for_the_watchdog_to_count() {
            // A tracked fresh update, then the user deletes everything: the next launch is an ordinary one.
            let d = tempfile::tempdir().expect("tmp");
            write_pending(d.path(), "1.1.0");
            let (h, calls) = hook(d.path(), "1.1.0", false);
            assert_eq!(h.after_start(5), AfterStart::Tracked);
            assert!(watchdog_file(d.path()).is_some());
            // What delete-everything does to the updater's names (its own tests prove it does exactly this).
            for n in appcore::EXTRA_OWNED_FILES {
                let _ = std::fs::remove_file(d.path().join(n));
            }
            for n in appcore::EXTRA_OWNED_DIRS {
                let _ = std::fs::remove_dir_all(d.path().join(n));
            }
            assert!(watchdog_file(d.path()).is_none());
            for _ in 0..5 {
                assert!(matches!(h.on_start_outcome(), Ok(StartOutcome::NotTracked)));
            }
            assert_eq!(calls.load(Ordering::SeqCst), 0, "no revert");
            assert!(h.mark_healthy().is_ok());
            assert!(watchdog_file(d.path()).is_none(), "mark_healthy does not re-create the state");
            assert!(FileStorage::new(d.path()).load().expect("state").blocked_up_to.is_none(), "no pin");
        }

        #[test]
        fn a_bad_version_text_gives_no_hook() {
            let d = tempfile::tempdir().expect("tmp");
            assert!(Hook::open(d.path().to_path_buf(), "not a version").is_none());
        }
    }
}

#[cfg(all(feature = "beta", not(feature = "store")))]
pub use real::*;

/// The Store build: the same names, all no-ops. The Store delivers updates.
#[cfg(not(all(feature = "beta", not(feature = "store"))))]
mod absent {
    use super::StartAction;
    use crate::lifecycle::Lifecycle;
    use std::path::PathBuf;
    use std::sync::Arc;

    pub struct Hook;

    impl Hook {
        pub fn open(_data_dir: PathBuf, _version_text: &str) -> Option<Hook> {
            None
        }
        pub fn enabled(&self) -> bool {
            false
        }
        pub fn on_start(&self) -> StartAction {
            StartAction::Continue
        }
        pub fn after_start(&self, _now: u64) {}
        pub fn mark_clean_exit(&self, _life: &Lifecycle) -> Result<bool, std::convert::Infallible> {
            Ok(false)
        }
    }

    pub fn spawn_background(_hook: Arc<Hook>, _life: Arc<Lifecycle>) -> std::io::Result<()> {
        Ok(())
    }

    const _: () = assert!(!super::ENABLED);

    #[cfg(test)]
    mod tests {
        use super::Hook;

        #[test]
        fn the_store_build_has_no_client() {
            assert!(Hook::open(std::path::PathBuf::new(), "1.0.0").is_none());
        }
    }
}

#[cfg(not(all(feature = "beta", not(feature = "store"))))]
pub use absent::*;
