//! Revert watchdog (task U3): a freshly installed version that fails to start three times is rolled
//! back to the previous installer, and the failed version is pinned so the updater never offers it
//! (or anything below it) again.
//!
//! # The failed-start rule
//! Every launch of the tracked version is recorded as "unconfirmed" BEFORE the app starts, because a
//! process cannot know in-process that it is about to crash. A launch becomes confirmed (and tracking
//! ends) in exactly two ways: [`Watchdog::mark_healthy`] after [`HEALTHY_AFTER_SECS`] of normal running
//! ([`healthy_due`] is the pure timing test), or [`Watchdog::mark_clean_exit`] on every normal exit
//! (a user who opens and closes the app quickly is not a failure). A crash or a kill reaches neither,
//! so that launch stays unconfirmed and counts as failed.
//!
//! Real call order, launch by launch (`track` records launch 1 itself):
//! launch 1: `on_start` (not tracked yet), install finishes, `track` (count 1);
//! launches 2 and 3: `on_start` (count 2, 3); launch 4: `on_start` sees three unconfirmed launches
//! and reverts instead of starting. Launches 1, 2 and 3 failed; two failed launches never revert.
//!
//! # How the Tauri layer calls this
//! 0. Order at the first launch of an update: [`Watchdog::track`] BEFORE `pending::mark_installed`.
//!    `mark_installed` deletes the pending marker; a crash between the two, in the other order, would
//!    leave the version untracked for good. Tracked twice is harmless (`track` resets the count). An
//!    `Err` from `track` must be handled: retry at the next launch. `on_start` for a version that was
//!    never tracked returns `NotTracked`.
//! 1. At every launch, first thing, in the PRIMARY instance only: [`Watchdog::on_start`] with the
//!    running version. A second instance that forwards its arguments to the first must NOT call it:
//!    each call counts one launch (two calls in one launch count twice). A per-process guard was not
//!    added: a pid does not identify a launch safely (pids are reused), so the caller owns this rule.
//!    On [`StartOutcome::Reverted`] stop starting; the injected [`Reverter`] has already run.
//! 2. Right after `pending::mark_installed` (the new version's first launch): [`Watchdog::track`] with
//!    the new version and the version it replaced. It records launch 1 and the SHA-256 of the kept
//!    installer `updates/update-<prev>.exe`.
//! 3. After [`HEALTHY_AFTER_SECS`] of normal running call [`Watchdog::mark_healthy`]. Call
//!    [`Watchdog::mark_clean_exit`] ONLY after the main window was shown AND only for an exit the user
//!    asked for. NEVER from a panic hook, a signal handler, a startup failure, an error path or an early
//!    `exit(0)`: that would hide a crash loop and the revert would never fire.
//! 4. A restart that starts the new process before the old one exits can race `mark_clean_exit`
//!    against `on_start` (both read, then write). Impact is low; call `mark_clean_exit` BEFORE spawning.
//!
//! # Known limits
//! * Hashing the kept installer (up to 1 GiB) runs synchronously in `track` and at launch 4. Run `track`
//!   off the UI thread, or accept a startup delay.
//! * The kept installer exists only if the previous version was itself installed by the updater. A first
//!   update from a hand-installed build always ends in `NoPreviousInstaller`.
//! * Shutdown or power loss within [`HEALTHY_AFTER_SECS`] of a launch counts as a failed start.
//! * A healthy run after `RevertFailed` ends tracking and leaves a healthy version pinned. The pin only
//!   blocks versions at or below it, so the effect is small.
//!
//! # Safety
//! * Corrupt, missing or oversized watchdog state means "no failed starts yet". It never reverts.
//! * Version text is compared as semver without build metadata (`1.1.0+b2` equals `1.1.0+b3`).
//! * A revert runs only for the tracked version, only to an older version, and only when the kept
//!   installer is a regular file (not a symlink) whose SHA-256 equals the one recorded by `track`.
//!   A state without a hash never reverts. Otherwise: pin written, tracking ends, outcome
//!   [`StartOutcome::NoPreviousInstaller`] (absent) or [`StartOutcome::InstallerChanged`] (present but
//!   not trusted). The check and the run are separate steps; the reverter should verify the signature
//!   too (see `Pending::verify`).
//! * A "revert started" marker is written before the reverter runs, and `revert_attempts` is counted.
//!   If the reverter returns an error the marker is cleared and the next launch retries, at most
//!   [`MAX_REVERT_ATTEMPTS`] times, then [`StartOutcome::RevertGivenUp`]. If the reverter succeeded but
//!   cleanup failed, the marker stays: the outcome is still `Reverted`, later launches never run the
//!   reverter again and only retry the cleanup.
//! * Trade-off, on purpose: the installer must never run twice. A crash inside or just before the
//!   reverter (marker set, outcome unknown) abandons the revert silently; so does a failed marker clear
//!   after a reverter error. The next launch then reports `RevertAlreadyStarted`.
//! * Each write is atomic (temp file, fsync, rename): a crash while recording loses or adds one start.
//! * The pin goes through `Storage::update` (fresh read, then write), so fields written meanwhile by
//!   other parts (bucket, last check, replay watermark) are kept. The pin only rises. A stored pin that
//!   cannot be read (including `""`) is left untouched: the client treats it as "block everything".
//! * Clearing the pin writes `None` (JSON `null`), never an empty string.

use crate::pending::{atomic_write, installer_path};
use crate::storage::{Storage, StorageError};
use semver::{BuildMetadata, Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const WATCHDOG_FILE: &str = "revert-watchdog.json";
/// Failed starts that trigger the revert.
pub const MAX_FAILED_STARTS: u32 = 3;
/// A start is healthy after the app ran this long without dying.
pub const HEALTHY_AFTER_SECS: u64 = 60;
const MAX_STATE_BYTES: u64 = 1024;
/// Reverter calls allowed per tracking when it keeps failing.
pub const MAX_REVERT_ATTEMPTS: u32 = 3;
/// Upper bound when hashing the kept installer.
#[cfg(not(test))]
const MAX_INSTALLER_BYTES: u64 = 1 << 30;
/// Small in tests, so the size-cap test stays fast.
#[cfg(test)]
const MAX_INSTALLER_BYTES: u64 = 1 << 22;

/// True when a start at `started_at` has run long enough to be called healthy (unix seconds).
pub fn healthy_due(started_at: u64, now: u64) -> bool {
    now.saturating_sub(started_at) >= HEALTHY_AFTER_SECS
}

/// What the injected reverter must do: run `previous_installer` (the kept installer of `previous`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertPlan {
    pub failed: Version,
    pub previous: Version,
    pub previous_installer: PathBuf,
}

/// Runs the old installer. Injected, so tests count the calls and no installer runs here.
pub trait Reverter {
    fn revert(&self, plan: &RevertPlan) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    /// Not the tracked version, or nothing tracked, or the state was unreadable. Start normally.
    NotTracked,
    /// Launch recorded; `failed` earlier launches never reached healthy. Start normally.
    Counted { failed: u32 },
    /// Three failed starts: the version is pinned and the reverter ran once. Do not start the app.
    Reverted(RevertPlan),
    /// Three failed starts and the version is pinned, but no previous installer exists.
    /// Tracking ends. Start normally.
    NoPreviousInstaller,
    /// Three failed starts and the version is pinned, but the kept installer is not trusted: a symlink,
    /// not a regular file, too large, changed since `track`, or tracked without a hash. Tracking ends.
    InstallerChanged,
    /// A revert was already started for this tracking (it finished, or crashed or was abandoned: the
    /// outcome is unknown). The reverter is NOT called again. The pin is set and tracking is removed, so
    /// this version is running with no watchdog. The caller may call `track` again only if it has a new
    /// previous installer for it.
    RevertAlreadyStarted,
    /// Pinned, but the reverter returned an error (the text; it also says when the state could not be
    /// cleared, in which case the revert is abandoned as above). Otherwise the next launch tries again.
    RevertFailed(String),
    /// The reverter failed [`MAX_REVERT_ATTEMPTS`] times. Pin kept, tracking ends. Start normally.
    RevertGivenUp,
}

#[derive(Debug, thiserror::Error)]
pub enum WatchdogError {
    #[error("watchdog state io: {0}")]
    Io(String),
    #[error("{0}")]
    Storage(#[from] StorageError),
}

#[derive(Clone, Serialize, Deserialize)]
struct Tracked {
    /// The version under watch.
    version: String,
    /// The version it replaced, if its installer was kept.
    previous: Option<String>,
    /// SHA-256 (lowercase hex) of the kept installer, taken by `track`.
    #[serde(default)]
    prev_sha256: Option<String>,
    /// Launches recorded as started but never confirmed.
    unconfirmed: u32,
    /// The reverter was called (or is running). It must not run again.
    #[serde(default)]
    revert_started: bool,
    /// How many times the reverter was called for this tracking.
    #[serde(default)]
    revert_attempts: u32,
}

#[cfg(test)]
thread_local! {
    /// Test hook: the next `end()` calls fail while this is above zero.
    static FAIL_END: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn no_build(v: &Version) -> Version {
    Version { build: BuildMetadata::EMPTY, ..v.clone() }
}

fn same_version(text: &str, running: &Version) -> bool {
    Version::parse(text).is_ok_and(|t| no_build(&t) == no_build(running))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hash of a regular, non-symlink file of bounded size. `None` for anything else.
fn hash_regular_file(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_INSTALLER_BYTES {
        return None;
    }
    // `take` repeats the size cap: defence in depth if the file grows after the check above.
    let mut f = std::fs::File::open(path).ok()?.take(MAX_INSTALLER_BYTES);
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex(&h.finalize()))
}

pub struct Watchdog<'a> {
    pub data_dir: &'a Path,
    pub storage: &'a dyn Storage,
    pub reverter: &'a dyn Reverter,
}

impl Watchdog<'_> {
    fn read(&self) -> Option<Tracked> {
        let path = self.data_dir.join(WATCHDOG_FILE);
        if std::fs::metadata(&path).ok()?.len() > MAX_STATE_BYTES {
            return None;
        }
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    fn write(&self, t: &Tracked) -> Result<(), WatchdogError> {
        let bytes = serde_json::to_vec(t).map_err(|e| WatchdogError::Io(e.to_string()))?;
        atomic_write(self.data_dir, WATCHDOG_FILE, &bytes).map_err(|e| WatchdogError::Io(e.to_string()))
    }

    fn end(&self) -> Result<(), WatchdogError> {
        #[cfg(test)]
        if FAIL_END.with(|c| c.get()) > 0 {
            FAIL_END.with(|c| c.set(c.get() - 1));
            return Err(WatchdogError::Io("injected".into()));
        }
        match std::fs::remove_file(self.data_dir.join(WATCHDOG_FILE)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(WatchdogError::Io(e.to_string())),
        }
    }

    /// Start watching `version` and record its launch 1 (call it after `on_start` of that launch).
    /// Resets any earlier count and stores the hash of the kept installer of `previous`.
    pub fn track(&self, version: &Version, previous: Option<&Version>) -> Result<(), WatchdogError> {
        let prev_sha256 = previous.and_then(|p| hash_regular_file(&installer_path(self.data_dir, p)));
        self.write(&Tracked {
            version: version.to_string(),
            previous: previous.map(|p| p.to_string()),
            prev_sha256,
            unconfirmed: 1,
            revert_started: false,
            revert_attempts: 0,
        })
    }

    /// The app ran healthy: stop watching `running`. Another version is ignored.
    pub fn mark_healthy(&self, running: &Version) -> Result<(), WatchdogError> {
        match self.read() {
            Some(t) if same_version(&t.version, running) => self.end(),
            _ => Ok(()),
        }
    }

    /// Call on every normal exit. A quick open and close is not a failed start. Same effect as
    /// [`Watchdog::mark_healthy`]; a crash or kill never reaches it, so it still counts as failed.
    pub fn mark_clean_exit(&self, running: &Version) -> Result<(), WatchdogError> {
        self.mark_healthy(running)
    }

    /// Call at every launch of the primary instance, before anything else. An `Err` means the state
    /// could not be written before any revert ran: the caller starts normally. Once the reverter has
    /// run, the result is always `Ok(Reverted)`, whatever happens to the cleanup.
    pub fn on_start(&self, running: &Version) -> Result<StartOutcome, WatchdogError> {
        let Some(t) = self.read() else { return Ok(StartOutcome::NotTracked) };
        if !same_version(&t.version, running) {
            return Ok(StartOutcome::NotTracked);
        }
        if t.revert_started {
            self.end()?;
            return Ok(StartOutcome::RevertAlreadyStarted);
        }
        if t.unconfirmed < MAX_FAILED_STARTS {
            let failed = t.unconfirmed;
            self.write(&Tracked { unconfirmed: failed + 1, ..t })?;
            return Ok(StartOutcome::Counted { failed });
        }
        // Three earlier launches never got confirmed. Pin first, so the updater cannot offer it again.
        pin(self.storage, running)?;
        let previous = t.previous.as_deref().and_then(|p| Version::parse(p).ok()).filter(|p| no_build(p) < no_build(running));
        let Some(previous) = previous else {
            self.end()?;
            return Ok(StartOutcome::NoPreviousInstaller);
        };
        let path = installer_path(self.data_dir, &previous);
        if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            self.end()?;
            return Ok(StartOutcome::NoPreviousInstaller);
        }
        let trusted = match (&t.prev_sha256, hash_regular_file(&path)) {
            (Some(want), Some(got)) => *want == got,
            _ => false,
        };
        if !trusted {
            self.end()?;
            return Ok(StartOutcome::InstallerChanged);
        }
        if t.revert_attempts >= MAX_REVERT_ATTEMPTS {
            self.end()?;
            return Ok(StartOutcome::RevertGivenUp);
        }
        let plan = RevertPlan { failed: running.clone(), previous, previous_installer: path };
        // Marker first: from here the reverter must never run a second time for this tracking.
        let attempts = t.revert_attempts + 1;
        self.write(&Tracked { revert_started: true, revert_attempts: attempts, ..t.clone() })?;
        match self.reverter.revert(&plan) {
            Ok(()) => {
                // The reverter ran. A cleanup error must not hide that: the marker stays set, so no
                // second run is possible, and the next launch retries the cleanup.
                let _ = self.end();
                Ok(StartOutcome::Reverted(plan))
            }
            Err(e) => match self.write(&Tracked { revert_started: false, revert_attempts: attempts, ..t }) {
                Ok(()) => Ok(StartOutcome::RevertFailed(e)),
                Err(w) => Ok(StartOutcome::RevertFailed(format!("{e}; state not cleared, revert abandoned: {w}"))),
            },
        }
    }
}

/// Pin `failed` (the updater then never offers it or anything below). Written through
/// `Storage::update`. Only raises the pin; an unreadable stored pin stays as it is (it blocks all).
fn pin(storage: &dyn Storage, failed: &Version) -> Result<(), StorageError> {
    let failed = no_build(failed);
    storage.update(&mut |s| {
        let keep = match s.blocked_up_to.as_deref().map(Version::parse) {
            None => false,
            Some(Ok(old)) => no_build(&old) >= failed,
            Some(Err(_)) => true,
        };
        if !keep {
            s.blocked_up_to = Some(failed.to_string());
        }
    })?;
    Ok(())
}

/// Remove the pin: sets `blocked_up_to` to `None` (JSON `null`), never `""`.
pub fn clear_pin(storage: &dyn Storage) -> Result<(), StorageError> {
    storage.update(&mut |s| s.blocked_up_to = None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{FileStorage, LocalState, MemStorage, STATE_FILE};
    use std::cell::{Cell, RefCell};

    struct Fake {
        calls: Cell<u32>,
        plans: RefCell<Vec<RevertPlan>>,
        fail: bool,
        /// Test sabotage: create this directory when called (makes a later atomic write fail).
        mkdir: RefCell<Option<PathBuf>>,
    }
    impl Fake {
        fn new(fail: bool) -> Fake {
            Fake { calls: Cell::new(0), plans: RefCell::new(vec![]), fail, mkdir: RefCell::new(None) }
        }
    }
    impl Reverter for Fake {
        fn revert(&self, plan: &RevertPlan) -> Result<(), String> {
            self.calls.set(self.calls.get() + 1);
            self.plans.borrow_mut().push(plan.clone());
            if let Some(d) = self.mkdir.borrow().as_ref() {
                std::fs::create_dir(d).unwrap();
            }
            if self.fail { Err("boom".into()) } else { Ok(()) }
        }
    }

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    /// Data dir with the kept installer of 1.0.0.
    fn setup() -> (tempfile::TempDir, MemStorage, Fake) {
        let d = tempfile::tempdir().unwrap();
        let p = installer_path(d.path(), &v("1.0.0"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"old installer").unwrap();
        (d, MemStorage::new(), Fake::new(false))
    }

    fn wd<'a>(d: &'a tempfile::TempDir, s: &'a MemStorage, r: &'a Fake) -> Watchdog<'a> {
        Watchdog { data_dir: d.path(), storage: s, reverter: r }
    }

    /// The real first launch of 1.1.0: `on_start` finds nothing, then the update is tracked.
    fn first_launch(w: &Watchdog) {
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
        w.track(&v("1.1.0"), Some(&v("1.0.0"))).unwrap();
    }

    /// Launches 1, 2 and 3 fail (never confirmed). Leaves the state ready for launch 4.
    fn three_failures(w: &Watchdog) {
        first_launch(w);
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 1 });
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 2 });
    }

    #[test]
    fn real_call_order_reverts_exactly_at_launch_four() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        three_failures(&w);
        assert_eq!(r.calls.get(), 0, "launches 1-3 never revert");
        assert_eq!(s.0.borrow().blocked_up_to, None);
        let out = w.on_start(&v("1.1.0")).unwrap();
        let StartOutcome::Reverted(plan) = out else { panic!("{out:?}") };
        assert_eq!((plan.failed, plan.previous), (v("1.1.0"), v("1.0.0")));
        assert_eq!(plan.previous_installer, installer_path(d.path(), &v("1.0.0")));
        assert_eq!(r.calls.get(), 1);
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"));
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
        assert_eq!(r.calls.get(), 1);
    }

    #[test]
    fn healthy_start_resets_the_counter() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        first_launch(&w);
        w.on_start(&v("1.1.0")).unwrap();
        w.mark_healthy(&v("1.1.0")).unwrap();
        for _ in 0..5 {
            assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
        }
        assert_eq!((r.calls.get(), s.0.borrow().blocked_up_to.clone()), (0, None));
    }

    #[test]
    fn clean_exit_of_short_sessions_never_reverts() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        first_launch(&w);
        w.mark_clean_exit(&v("1.1.0")).unwrap();
        for _ in 0..6 {
            assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
            w.mark_clean_exit(&v("1.1.0")).unwrap();
        }
        assert_eq!(r.calls.get(), 0);
    }

    #[test]
    fn two_on_start_calls_in_one_launch_count_twice() {
        // Why a forwarded second instance must not call on_start: each call is one launch.
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        first_launch(&w);
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 1 });
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 2 });
        assert!(matches!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Reverted(_)));
    }

    #[test]
    fn track_again_resets_the_count() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        three_failures(&w);
        w.track(&v("1.1.0"), Some(&v("1.0.0"))).unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 1 });
    }

    #[test]
    fn healthy_timing_rule() {
        assert!(!healthy_due(100, 100 + HEALTHY_AFTER_SECS - 1));
        assert!(healthy_due(100, 100 + HEALTHY_AFTER_SECS));
        assert!(!healthy_due(100, 50), "a clock that went back is not healthy");
    }

    #[test]
    fn pin_keeps_other_fields_and_goes_through_update() {
        let (d, _, r) = setup();
        let s = MemStorage::new();
        *s.0.borrow_mut() = LocalState {
            bucket: Some(7),
            last_check: Some(11),
            last_updated: Some(12),
            last_signed_at: [("stable".to_string(), 99u64)].into(),
            ..Default::default()
        };
        let w = wd(&d, &s, &r);
        three_failures(&w);
        w.on_start(&v("1.1.0")).unwrap();
        let got = s.0.borrow().clone();
        assert_eq!((got.bucket, got.last_check, got.last_updated), (Some(7), Some(11), Some(12)));
        assert_eq!(got.last_signed_at.get("stable"), Some(&99));
        assert_eq!(got.blocked_up_to.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn pin_is_a_fresh_read_modify_write() {
        let d = tempfile::tempdir().unwrap();
        let fs = FileStorage::new(d.path());
        let stale = fs.load().unwrap();
        fs.update(&mut |s| s.bucket = Some(42)).unwrap();
        pin(&fs, &v("2.0.0")).unwrap();
        let got = fs.load().unwrap();
        assert_eq!(got.bucket, Some(42));
        assert_eq!(got.blocked_up_to.as_deref(), Some("2.0.0"));
        assert_eq!(stale.bucket, None);
    }

    #[test]
    fn pin_only_rises() {
        let s = MemStorage::new();
        s.0.borrow_mut().blocked_up_to = Some("3.0.0".into());
        pin(&s, &v("2.0.0")).unwrap();
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("3.0.0"));
        pin(&s, &v("4.0.0")).unwrap();
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("4.0.0"));
        // equal version: the stored text is kept as it is (not rewritten)
        s.0.borrow_mut().blocked_up_to = Some("5.0.0+keep".into());
        pin(&s, &v("5.0.0")).unwrap();
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("5.0.0+keep"));
    }

    #[test]
    fn unreadable_stored_pin_is_never_loosened() {
        for bad in ["", "not a version"] {
            let s = MemStorage::new();
            s.0.borrow_mut().blocked_up_to = Some(bad.into());
            pin(&s, &v("2.0.0")).unwrap();
            assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some(bad));
        }
    }

    #[test]
    fn clearing_writes_none_never_an_empty_string() {
        let d = tempfile::tempdir().unwrap();
        let fs = FileStorage::new(d.path());
        pin(&fs, &v("2.0.0")).unwrap();
        clear_pin(&fs).unwrap();
        let raw = std::fs::read_to_string(d.path().join(STATE_FILE)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(json["blocked_up_to"].is_null(), "{raw}");
        assert!(!raw.contains(r#""blocked_up_to": """#));
        assert_eq!(fs.load().unwrap().blocked_up_to, None);
        let m = MemStorage::new();
        pin(&m, &v("2.0.0")).unwrap();
        clear_pin(&m).unwrap();
        assert_eq!(m.0.borrow().blocked_up_to, None);
    }

    #[test]
    fn corrupt_missing_or_oversized_state_is_safe() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
        // a VALID state that would revert, padded over the size limit: only the size check refuses it
        three_failures(&w);
        let path = d.path().join(WATCHDOG_FILE);
        let mut good = std::fs::read(&path).unwrap();
        good.extend(std::iter::repeat_n(b' ', 2000));
        let padded = good;
        for bytes in [b"{not json".to_vec(), b"[]".to_vec(), br#"{"version":"1.1.0","unconfirmed":"x"}"#.to_vec(), padded] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
            w.mark_healthy(&v("1.1.0")).unwrap();
        }
        assert_eq!((r.calls.get(), s.0.borrow().blocked_up_to.clone()), (0, None));
    }

    #[test]
    fn other_version_never_reverts_or_counts() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        first_launch(&w);
        for _ in 0..10 {
            assert_eq!(w.on_start(&v("1.0.0")).unwrap(), StartOutcome::NotTracked);
            assert_eq!(w.on_start(&v("1.2.0")).unwrap(), StartOutcome::NotTracked);
        }
        w.mark_healthy(&v("1.0.0")).unwrap();
        assert_eq!(r.calls.get(), 0);
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 1 });
    }

    #[test]
    fn build_metadata_is_ignored_when_matching_the_tracked_version() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        w.track(&v("1.1.0+b2"), Some(&v("1.0.0"))).unwrap();
        assert_eq!(w.on_start(&v("1.1.0+b3")).unwrap(), StartOutcome::Counted { failed: 1 });
        w.on_start(&v("1.1.0")).unwrap();
        assert!(matches!(w.on_start(&v("1.1.0+x")).unwrap(), StartOutcome::Reverted(_)));
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn missing_installer_or_bad_previous_pins_but_does_not_revert() {
        // The installer file exists for 1.1.0 and 2.0.0: only the `previous < running` guard refuses.
        for prev in [Some("0.9.0"), Some("1.1.0"), Some("2.0.0"), None] {
            let (d, s, r) = setup();
            for name in ["1.1.0", "2.0.0"] {
                std::fs::write(installer_path(d.path(), &v(name)), b"new installer").unwrap();
            }
            let w = wd(&d, &s, &r);
            w.on_start(&v("1.1.0")).unwrap();
            w.track(&v("1.1.0"), prev.map(v).as_ref()).unwrap();
            w.on_start(&v("1.1.0")).unwrap();
            w.on_start(&v("1.1.0")).unwrap();
            assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NoPreviousInstaller, "{prev:?}");
            assert_eq!(r.calls.get(), 0, "{prev:?}");
            assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_installer_is_refused() {
        let (d, s, r) = setup();
        let target = d.path().join("elsewhere.bin");
        std::fs::write(&target, b"old installer").unwrap(); // same bytes: only the symlink check can refuse
        let link = installer_path(d.path(), &v("1.0.0"));
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let w = wd(&d, &s, &r);
        w.on_start(&v("1.1.0")).unwrap();
        // hash recorded by hand, as if the file had been a regular file at track time
        let mut h = Sha256::new();
        h.update(b"old installer");
        w.write(&Tracked {
            version: "1.1.0".into(),
            previous: Some("1.0.0".into()),
            prev_sha256: Some(hex(&h.finalize())),
            unconfirmed: 3,
            revert_started: false,
            revert_attempts: 0,
        })
        .unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::InstallerChanged);
        assert_eq!(r.calls.get(), 0);
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn changed_installer_content_is_refused() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        three_failures(&w);
        std::fs::write(installer_path(d.path(), &v("1.0.0")), b"evil installer").unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::InstallerChanged);
        assert_eq!(r.calls.get(), 0);
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn hand_written_state_without_hash_does_not_revert() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        std::fs::write(
            d.path().join(WATCHDOG_FILE),
            r#"{"version":"1.1.0","previous":"1.0.0","unconfirmed":3}"#,
        )
        .unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::InstallerChanged);
        assert_eq!(r.calls.get(), 0);
    }

    #[test]
    fn failed_reverter_clears_marker_and_retries() {
        let (d, s, _) = setup();
        let r = Fake::new(true);
        let w = wd(&d, &s, &r);
        three_failures(&w);
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::RevertFailed("boom".into()));
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"));
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::RevertFailed("boom".into()));
        assert_eq!(r.calls.get(), 2);
    }

    #[test]
    fn reverter_never_runs_twice_when_cleanup_fails() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        three_failures(&w);
        FAIL_END.with(|c| c.set(1));
        let out = w.on_start(&v("1.1.0")).unwrap();
        assert!(matches!(out, StartOutcome::Reverted(_)), "cleanup failure must not hide the revert: {out:?}");
        assert_eq!(r.calls.get(), 1);
        // the marker stayed: the next launch only retries the cleanup
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::RevertAlreadyStarted);
        assert_eq!(r.calls.get(), 1, "reverter must not run again");
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
        // a cleanup that keeps failing never lets the reverter run either
        let (d2, s2, r2) = setup();
        let w2 = wd(&d2, &s2, &r2);
        three_failures(&w2);
        FAIL_END.with(|c| c.set(3));
        assert!(matches!(w2.on_start(&v("1.1.0")).unwrap(), StartOutcome::Reverted(_)));
        for _ in 0..2 {
            assert!(w2.on_start(&v("1.1.0")).is_err());
        }
        assert_eq!(r2.calls.get(), 1);
    }

    #[test]
    fn failing_reverter_is_called_at_most_three_times() {
        let (d, s, _) = setup();
        let r = Fake::new(true);
        let w = wd(&d, &s, &r);
        three_failures(&w);
        let mut given_up = 0;
        for _ in 0..25 {
            match w.on_start(&v("1.1.0")).unwrap() {
                StartOutcome::RevertGivenUp => given_up += 1,
                StartOutcome::RevertFailed(_) | StartOutcome::NotTracked => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!((r.calls.get(), given_up), (MAX_REVERT_ATTEMPTS, 1));
        assert_eq!(s.0.borrow().blocked_up_to.as_deref(), Some("1.1.0"), "pin kept");
    }

    #[test]
    fn failed_marker_clear_after_reverter_error_keeps_both_facts_and_abandons() {
        let (d, s, _) = setup();
        let r = Fake::new(true);
        let w = wd(&d, &s, &r);
        three_failures(&w);
        // make the clearing write fail: a directory sits where the temp file would go
        *r.mkdir.borrow_mut() = Some(d.path().join(format!("{WATCHDOG_FILE}.{}.tmp", std::process::id())));
        let StartOutcome::RevertFailed(msg) = w.on_start(&v("1.1.0")).unwrap() else { panic!() };
        assert!(msg.contains("boom") && msg.contains("abandoned"), "{msg}");
        assert_eq!(r.calls.get(), 1);
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::RevertAlreadyStarted);
        assert_eq!(r.calls.get(), 1);
    }

    #[test]
    fn track_before_mark_installed_is_counted_after_a_crash_between_them() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        // launch 1 tracked, then the process dies before pending::mark_installed ran
        w.track(&v("1.1.0"), Some(&v("1.0.0"))).unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 1 });
        w.on_start(&v("1.1.0")).unwrap();
        assert!(matches!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Reverted(_)));
        // a version that was never tracked is not counted
        let (d2, s2, r2) = setup();
        assert_eq!(wd(&d2, &s2, &r2).on_start(&v("1.1.0")).unwrap(), StartOutcome::NotTracked);
    }

    #[test]
    fn oversized_installer_is_refused_even_if_the_capped_hash_matches() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        let path = installer_path(d.path(), &v("1.0.0"));
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(MAX_INSTALLER_BYTES + 1).unwrap();
        // hash of exactly the first MAX bytes (what `take` reads): only the length check can refuse
        let mut h = Sha256::new();
        let mut left = MAX_INSTALLER_BYTES;
        let mut rd = std::fs::File::open(&path).unwrap();
        let mut chunk = vec![0u8; 1 << 20];
        while left > 0 {
            let n = rd.read(&mut chunk[..(left.min(1 << 20)) as usize]).unwrap();
            h.update(&chunk[..n]);
            left -= n as u64;
        }
        w.write(&Tracked {
            version: "1.1.0".into(),
            previous: Some("1.0.0".into()),
            prev_sha256: Some(hex(&h.finalize())),
            unconfirmed: 3,
            revert_started: false,
            revert_attempts: 0,
        })
        .unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::InstallerChanged);
        assert_eq!(r.calls.get(), 0);
    }

    #[test]
    fn recording_a_start_is_atomic_and_leaves_no_temp_file() {
        let (d, s, r) = setup();
        let w = wd(&d, &s, &r);
        first_launch(&w);
        w.on_start(&v("1.1.0")).unwrap();
        let t: Tracked = serde_json::from_slice(&std::fs::read(d.path().join(WATCHDOG_FILE)).unwrap()).unwrap();
        assert_eq!(t.unconfirmed, 2);
        let tmp = std::fs::read_dir(d.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count();
        assert_eq!(tmp, 0);
        std::fs::write(d.path().join(format!("{WATCHDOG_FILE}.999.tmp")), b"{garb").unwrap();
        assert_eq!(w.on_start(&v("1.1.0")).unwrap(), StartOutcome::Counted { failed: 2 });
    }
}
