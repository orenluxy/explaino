//! Settings file load/save, schema migration and "delete everything". Owner: T2.
//!
//! Decisions (documented because tests pin them):
//! - File: `<data_dir>/settings.json`, pretty JSON. Written atomically: temp file, fsync, rename.
//! - Unknown fields are DROPPED on load. `Settings` is a closed, frozen type; round-tripping
//!   unknown keys would also round-trip a stray secret that an old build wrote. Safer to drop.
//! - Backups (`.corrupt-<n>`, `.newer-<n>`) are SCRUBBED before they are written: key-like field
//!   names (at any depth) are removed and key-shaped string values replaced. A file that is not
//!   JSON is kept byte for byte only if it holds no key-like text; otherwise only its length and a
//!   hash are stored. The same damaged content is backed up once, not on every load.
//! - Free text such as `about_me` is NOT policed: a key the user types there is kept in settings.
//! - A file over 16 MiB is not ours (`save` limits every free-text field so it cannot write one):
//!   `load` returns an error and leaves it untouched, with no backup and no replacement.
//! - A file from a NEWER app (schema_version > current) is loaded best effort, and the original is
//!   first copied to `settings.json.newer-<n>` so a downgrade never destroys the newer data.
//! - A corrupt file is copied to `settings.json.corrupt-<n>`, then replaced by defaults. Never a crash.
//! - Secrets never go in this file. They live in the `secrets` crate's store.
//! - `delete_all` removes only files this crate and the history crate own (see `OWNED_*`), and
//!   REPORTS anything else it finds in the folder instead of deleting it. A wrong `data_dir`
//!   argument therefore cannot wipe unrelated files.
//! - `delete_all_owned` also removes the names a thin layer declares in an [`Owned`] set (the
//!   updater's files, the WebView2 profile). A name in `Owned::deferred_dirs` is never touched while
//!   the app runs (WebView2 keeps it locked): it is written to `wipe-pending.json` and removed by
//!   `run_pending_wipe` at the very start of the next launch, before the webview exists. An owned name
//!   that fails to delete (a locked file) is deferred the same way. The marker holds names only, and
//!   `run_pending_wipe` re-checks each name against the known set, so a hand-edited marker cannot
//!   delete a foreign file. A symlink is never followed and never deleted: it is reported.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use contracts::{Settings, SETTINGS_SCHEMA_VERSION};
use secrets::SecretStore;
use serde_json::{Map, Value};
use thiserror::Error;

pub const SETTINGS_FILE: &str = "settings.json";
const TMP_SUFFIX: &str = ".tmp";
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Save limits. Worst case (every char a 6-byte JSON escape) stays under 4 MiB, far below the
/// read cap, so `save` can never write a file that `load` refuses.
pub const MAX_ABOUT_ME_CHARS: usize = 20_000;
pub const MAX_BLOCK_RULES: usize = 1000;
pub const MAX_BLOCK_PATTERN_CHARS: usize = 500;
pub const MAX_HOTKEY_CHARS: usize = 100;
pub const MAX_LANGUAGE_CHARS: usize = 64;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const CORRUPT_PREFIX: &str = "settings.json.corrupt-";
const NEWER_PREFIX: &str = "settings.json.newer-";
/// Placeholder: the history crate (S1) keeps its encrypted files here. `delete_all` wipes it whole.
pub const HISTORY_DIR: &str = "history";
/// Names, inside the data folder, of the marker for deletions that wait for the next launch.
pub const WIPE_MARKER: &str = "wipe-pending.json";
const WIPE_MARKER_TMP: &str = "wipe-pending.json.tmp";
const MAX_MARKER_BYTES: u64 = 64 * 1024;
const MAX_MARKER_NAMES: usize = 64;

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("settings file I/O failed ({context}): {source}")]
    Io {
        context: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("settings.json is {len} bytes, over the {max} byte limit; left untouched")]
    FileTooLarge { len: u64, max: u64 },
    #[error("settings value too large: {0}")]
    ValueTooLarge(&'static str),
    #[error("could not serialise settings: {0}")]
    Serialise(String),
    #[error("delete everything did not finish: {} step(s) failed: {}", .0.len(), .0.join("; "))]
    DeleteIncomplete(Vec<String>),
}

fn io_err(context: &'static str) -> impl FnOnce(io::Error) -> SettingsError {
    move |source| SettingsError::Io { context, source }
}

/// What `load` found. The UI may show a notice for the last two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadStatus {
    /// No file yet: defaults, nothing written.
    NoFile,
    /// File read as is (current schema).
    Loaded,
    /// File was older; migrated in memory. Call `save` to persist.
    Migrated { from: u32 },
    /// File was from a newer app version. Copy kept at `backup`.
    FromNewerVersion { found: u32, backup: Option<PathBuf> },
    /// File was unreadable as settings. Original copied to `backup` (None if the copy failed, then
    /// the original is left untouched), defaults returned.
    RecoveredFromCorrupt { backup: Option<PathBuf> },
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub settings: Settings,
    pub status: LoadStatus,
    /// NAMES (dotted paths, never values) of key-like fields that were dropped. Non-empty means
    /// the user must enter that key again.
    pub dropped_secret_fields: Vec<String>,
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SETTINGS_FILE)
}

// ------------------------------------------------------------------ migration

type Step = fn(&mut Map<String, Value>, &mut Vec<String>);

/// Entry `i` migrates version `i` to `i + 1`. Its length must equal `SETTINGS_SCHEMA_VERSION`
/// (a test enforces it: bumping the contract without adding a step fails the build's tests).
const MIGRATIONS: &[Step] = &[migrate_0_to_1];

/// Version 0 = a file without `schema_version`. Older builds may have kept key-like fields in the
/// settings file; keys belong only in the secret store, so any such field (at any depth) is
/// dropped and its NAME reported. We cannot know which provider it belonged to, so no auto-move.
fn migrate_0_to_1(obj: &mut Map<String, Value>, dropped: &mut Vec<String>) {
    let mut v = Value::Object(std::mem::take(obj));
    scrub(&mut v, "", false, dropped);
    if let Value::Object(m) = v {
        *obj = m;
    }
    obj.insert("schema_version".into(), Value::from(1u32));
}

fn looks_like_secret_field(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["api_key", "apikey", "api-key", "secret", "token", "password", "passwd", "bearer"].iter().any(|w| n.contains(w))
}

/// Key shapes: `sk-` or `AIza` at a word start, followed by a run of key characters.
fn looks_like_secret_value(text: &str) -> bool {
    fn shape(text: &str, prefix: &str, min_run: usize) -> bool {
        text.match_indices(prefix).any(|(i, _)| {
            let before_ok = text[..i].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
            let run = text[i + prefix.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .count();
            before_ok && run >= min_run
        })
    }
    shape(text, "sk-", 6) || shape(text, "AIza", 8) || text.to_ascii_lowercase().contains("bearer ")
}

/// Remove key-like fields at any depth, push their dotted names. With `values`, also replace
/// key-shaped strings (used for backups only).
fn scrub(v: &mut Value, path: &str, values: bool, dropped: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            let keys: Vec<String> = m.keys().cloned().collect();
            for k in keys {
                let child = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
                if looks_like_secret_field(&k) {
                    m.remove(&k);
                    dropped.push(child);
                } else if let Some(c) = m.get_mut(&k) {
                    scrub(c, &child, values, dropped);
                }
            }
        }
        Value::Array(a) => {
            for c in a.iter_mut() {
                scrub(c, &format!("{path}[]"), values, dropped);
            }
        }
        Value::String(t) if values && looks_like_secret_value(t) => {
            *t = "[removed]".into();
            dropped.push(path.to_owned());
        }
        _ => {}
    }
}

/// Migrate a parsed file to the current schema. Returns the version it started from.
fn migrate(value: &mut Value, dropped: &mut Vec<String>) -> Option<u32> {
    let obj = value.as_object_mut()?;
    let from = match obj.get("schema_version") {
        None => 0,
        Some(v) => u32::try_from(v.as_u64()?).ok()?,
    };
    let mut v = from;
    while (v as usize) < MIGRATIONS.len() && v < SETTINGS_SCHEMA_VERSION {
        MIGRATIONS[v as usize](obj, dropped);
        v += 1;
    }
    Some(from)
}

// ------------------------------------------------------------------ load / save

/// Open for reading. On Windows a concurrent `save` (rename over the file) makes `open` fail for a
/// few milliseconds with PermissionDenied (os error 5). Retry briefly; a real permission problem still
/// surfaces after ~200 ms. Found by Windows CI (`concurrent_saves_never_produce_an_invalid_file`).
fn open_retrying(path: &Path) -> io::Result<fs::File> {
    let mut tries = 0;
    loop {
        match fs::File::open(path) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

/// Load settings. Never panics; a damaged file yields defaults and a backup copy.
/// Only a failure to read an existing file (permissions, disk) is an `Err`.
pub fn load(data_dir: &Path) -> Result<Loaded, SettingsError> {
    let path = settings_path(data_dir);
    let file = match open_retrying(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Loaded {
                settings: Settings::default(),
                status: LoadStatus::NoFile,
                dropped_secret_fields: Vec::new(),
            });
        }
        Err(e) => return Err(io_err("read settings.json")(e)),
    };
    let total_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if total_len > MAX_FILE_BYTES {
        return Err(SettingsError::FileTooLarge { len: total_len, max: MAX_FILE_BYTES });
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).map_err(io_err("read settings.json"))?;
    let total_len = total_len.max(bytes.len() as u64);
    if total_len > MAX_FILE_BYTES {
        // Grew while we read it: still not ours to judge.
        return Err(SettingsError::FileTooLarge { len: total_len, max: MAX_FILE_BYTES });
    }

    let parsed = serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object);
    let Some(mut value) = parsed else {
        return Ok(recover_corrupt(data_dir, &bytes, total_len));
    };
    let mut dropped = Vec::new();
    let Some(from) = migrate(&mut value, &mut dropped) else {
        return Ok(recover_corrupt(data_dir, &bytes, total_len));
    };

    // Unknown fields are dropped here (no `deny_unknown_fields`, no catch-all).
    let mut settings: Settings = match serde_json::from_value(value) {
        Ok(s) => s,
        Err(_) => return Ok(recover_corrupt(data_dir, &bytes, total_len)),
    };
    settings.schema_version = SETTINGS_SCHEMA_VERSION;
    dropped.sort();
    dropped.dedup();

    if from > SETTINGS_SCHEMA_VERSION {
        let (content, _) = sanitize_for_backup(&bytes, total_len);
        let backup = write_backup(data_dir, NEWER_PREFIX, &content).ok();
        return Ok(Loaded {
            settings,
            status: LoadStatus::FromNewerVersion { found: from, backup },
            dropped_secret_fields: dropped,
        });
    }
    let status = if from < SETTINGS_SCHEMA_VERSION { LoadStatus::Migrated { from } } else { LoadStatus::Loaded };
    Ok(Loaded { settings, status, dropped_secret_fields: dropped })
}

fn recover_corrupt(data_dir: &Path, bytes: &[u8], total_len: u64) -> Loaded {
    let (content, dropped) = sanitize_for_backup(bytes, total_len);
    let backup = write_backup(data_dir, CORRUPT_PREFIX, &content).ok();
    let settings = Settings::default();
    if backup.is_some() {
        // Original is safe in the backup; put a valid file in its place. Failure here is not fatal.
        let _ = save(data_dir, &settings);
    }
    Loaded { settings, status: LoadStatus::RecoveredFromCorrupt { backup }, dropped_secret_fields: dropped }
}

/// What may be written to a backup: scrubbed JSON, the raw bytes if they hold nothing key-like,
/// or a short note with length and hash. Also returns the names of removed fields.
fn sanitize_for_backup(bytes: &[u8], total_len: u64) -> (Vec<u8>, Vec<String>) {
    let withheld = |reason: &str| {
        let note = format!("settings.json content withheld by the app ({reason}); length={total_len}\n");
        (note.into_bytes(), Vec::new())
    };
    if let Ok(mut v) = serde_json::from_slice::<Value>(bytes) {
        let mut dropped = Vec::new();
        scrub(&mut v, "", true, &mut dropped);
        dropped.sort();
        dropped.dedup();
        return match serde_json::to_vec_pretty(&v) {
            Ok(out) => (out, dropped),
            Err(_) => withheld("cannot re-encode"),
        };
    }
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_ascii_lowercase();
    let keyish = looks_like_secret_value(&text)
        || ["api_key", "apikey", "api-key", "secret", "password", "token"].iter().any(|w| lower.contains(w));
    if keyish {
        withheld("not valid JSON and may hold a key")
    } else {
        (bytes.to_vec(), Vec::new())
    }
}

/// Write `content` to `<data_dir>/<prefix><n>`. If a regular backup with identical content exists,
/// reuse it (at most one backup per distinct content). The target is opened with `create_new`:
/// it never follows or overwrites an existing name, including a dangling symlink; on
/// AlreadyExists the next number is tried.
fn write_backup(data_dir: &Path, prefix: &str, content: &[u8]) -> io::Result<PathBuf> {
    for entry in fs::read_dir(data_dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_numbered(&name, prefix)
            && fs::symlink_metadata(entry.path()).map(|m| m.is_file()).unwrap_or(false)
            && fs::read(entry.path()).is_ok_and(|b| b == content)
        {
            return Ok(entry.path());
        }
    }
    for n in 1u32..10_000 {
        let target = data_dir.join(format!("{prefix}{n}"));
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut f) => {
                let res = f.write_all(content).and_then(|_| f.sync_all());
                if let Err(e) = res {
                    drop(f);
                    let _ = fs::remove_file(&target);
                    return Err(e);
                }
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many backup copies"))
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Exactly `<prefix><digits>`.
fn is_numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(all_digits)
}

/// Exactly `settings.json.<pid>-<counter>.tmp`, the pattern `save` creates.
fn is_own_temp(name: &str) -> bool {
    name.strip_prefix("settings.json.")
        .and_then(|r| r.strip_suffix(TMP_SUFFIX))
        .and_then(|r| r.split_once('-'))
        .is_some_and(|(a, b)| all_digits(a) && all_digits(b))
}

fn check_limits(s: &Settings) -> Result<(), SettingsError> {
    use contracts::LanguageMode;
    let too_long = |t: &str, max: usize| t.chars().count() > max;
    if too_long(&s.about_me, MAX_ABOUT_ME_CHARS) {
        return Err(SettingsError::ValueTooLarge("about_me"));
    }
    if too_long(&s.hotkey, MAX_HOTKEY_CHARS) || s.region_hotkey.as_deref().is_some_and(|h| too_long(h, MAX_HOTKEY_CHARS)) {
        return Err(SettingsError::ValueTooLarge("hotkey"));
    }
    if matches!(&s.language_mode, LanguageMode::Always(l) if too_long(l, MAX_LANGUAGE_CHARS)) {
        return Err(SettingsError::ValueTooLarge("language_mode"));
    }
    if s.block_rules.len() > MAX_BLOCK_RULES {
        return Err(SettingsError::ValueTooLarge("block_rules count"));
    }
    if s.block_rules.iter().any(|r| too_long(&r.pattern, MAX_BLOCK_PATTERN_CHARS)) {
        return Err(SettingsError::ValueTooLarge("block_rules pattern"));
    }
    Ok(())
}

/// Save atomically: write a uniquely named temp file (`create_new`), fsync, rename over
/// `settings.json`. Concurrent savers never share a temp file; a crash leaves the old file or the
/// new file, never a partial one. The temp file is removed on any error.
pub fn save(data_dir: &Path, settings: &Settings) -> Result<(), SettingsError> {
    check_limits(settings)?;
    fs::create_dir_all(data_dir).map_err(io_err("create data folder"))?;
    let mut to_write = settings.clone();
    to_write.schema_version = SETTINGS_SCHEMA_VERSION;
    let json = serde_json::to_vec_pretty(&to_write).map_err(|e| SettingsError::Serialise(e.to_string()))?;

    let final_path = settings_path(data_dir);
    let mut tmp_path = None;
    for _ in 0..100 {
        let name = format!(
            "{SETTINGS_FILE}.{}-{}{TMP_SUFFIX}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let candidate = data_dir.join(name);
        match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(mut f) => {
                let res = f.write_all(&json).and_then(|_| f.sync_all());
                if let Err(e) = res {
                    drop(f);
                    let _ = fs::remove_file(&candidate);
                    return Err(io_err("write temp settings file")(e));
                }
                tmp_path = Some(candidate);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err("create temp settings file")(e)),
        }
    }
    let Some(tmp_path) = tmp_path else {
        return Err(io_err("create temp settings file")(io::Error::other("no free temp name")));
    };
    if let Err(e) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(io_err("replace settings.json")(e));
    }
    Ok(())
}

// ------------------------------------------------------------------ auto-update switch

/// The "automatic updates" switch, read straight from the file. Read-only on purpose: unlike `load`
/// it writes nothing (no backup, no migration), so a background thread can call it every few hours
/// next to the app's own load and save. No file, an unreadable or oversized file, a missing field or
/// a field that is not a boolean mean ON: the same as `load`, which turns a bad file into defaults.
pub fn auto_update_enabled(data_dir: &Path) -> bool {
    let path = settings_path(data_dir);
    let Ok(meta) = fs::symlink_metadata(&path) else { return true };
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return true;
    }
    fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("auto_update").and_then(Value::as_bool))
        .unwrap_or(true)
}

// ------------------------------------------------------------------ delete everything

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteReport {
    /// Files and folders removed.
    pub removed: Vec<PathBuf>,
    /// Secret-store entries removed.
    pub secrets_removed: usize,
    /// Things in the folder that this app does not own. NOT deleted. The UI shows them.
    pub leftovers: Vec<PathBuf>,
    /// Owned things that could not be removed now (the WebView2 profile, a locked file). They are
    /// listed in `wipe-pending.json` and removed at the start of the next launch.
    pub deferred: Vec<PathBuf>,
}

/// Names a thin layer owns inside the data folder. Each name is one path component (no separator).
#[derive(Debug, Clone, Copy, Default)]
pub struct Owned<'a> {
    /// Files removed at once. Their atomic-write temp files (`<file>.<pid>.tmp`) go too.
    pub files: &'a [&'a str],
    /// Folders removed at once, whole.
    pub dirs: &'a [&'a str],
    /// Folders a running app keeps locked: never touched now, removed at the next launch.
    pub deferred_dirs: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    CoreFile,
    /// The history folder: deleted by `delete_all`, never through the marker.
    CoreDir,
    File,
    Dir,
    DeferredDir,
}

fn is_owned_file(name: &str) -> bool {
    name == SETTINGS_FILE
        || name == WIPE_MARKER
        || name == WIPE_MARKER_TMP
        || is_numbered(name, CORRUPT_PREFIX)
        || is_numbered(name, NEWER_PREFIX)
        || is_own_temp(name)
}

fn plain_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\\', ':', '\0'])
}

/// `<base>.<pid>.tmp` or `<base>.<pid>-<n>.tmp`.
fn is_temp_of(name: &str, base: &str) -> bool {
    name.strip_prefix(base)
        .and_then(|r| r.strip_prefix('.'))
        .and_then(|r| r.strip_suffix(TMP_SUFFIX))
        .is_some_and(|r| match r.split_once('-') {
            Some((a, b)) => all_digits(a) && all_digits(b),
            None => all_digits(r),
        })
}

/// What a name in the data folder is, or `None` when this app does not own it.
fn classify(name: &str, owned: &Owned<'_>) -> Option<Kind> {
    if !plain_name(name) {
        return None;
    }
    if name == HISTORY_DIR {
        return Some(Kind::CoreDir);
    }
    if is_owned_file(name) {
        return Some(Kind::CoreFile);
    }
    if owned.dirs.contains(&name) {
        return Some(Kind::Dir);
    }
    if owned.deferred_dirs.contains(&name) {
        return Some(Kind::DeferredDir);
    }
    if owned.files.iter().any(|f| *f == name || is_temp_of(name, f)) {
        return Some(Kind::File);
    }
    None
}

/// Wipe settings, backups, temp files, the history folder and every secret-store entry of the app.
/// Tries every step even if one fails; then returns `Err(DeleteIncomplete)` listing the failures.
pub fn delete_all(data_dir: &Path, store: &dyn SecretStore) -> Result<DeleteReport, SettingsError> {
    delete_all_owned(data_dir, store, &Owned::default())
}

/// [`delete_all`] plus the names in `owned`. A failure on an `owned` name is not an error: the name
/// goes to the marker and `report.deferred`. A failure on a core name stays an error.
pub fn delete_all_owned(data_dir: &Path, store: &dyn SecretStore, owned: &Owned<'_>) -> Result<DeleteReport, SettingsError> {
    let mut report = DeleteReport::default();
    let mut failures: Vec<String> = Vec::new();
    let mut later: Vec<String> = Vec::new();

    match fs::read_dir(data_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                // `DirEntry::file_type` does not follow a symlink: a link reads as neither dir nor file.
                let ft = entry.file_type().ok();
                let is_dir = ft.is_some_and(|t| t.is_dir());
                let is_file = ft.is_some_and(|t| t.is_file());
                let kind = classify(&name, owned);
                match kind {
                    Some(Kind::CoreDir) if is_dir => match fs::remove_dir_all(&path) {
                        Ok(()) => report.removed.push(path),
                        Err(e) => failures.push(format!("{name}: {}", e.kind())),
                    },
                    Some(Kind::Dir) if is_dir => match fs::remove_dir_all(&path) {
                        Ok(()) => report.removed.push(path),
                        Err(_) => {
                            later.push(name);
                            report.deferred.push(path);
                        }
                    },
                    Some(Kind::DeferredDir) if is_dir => {
                        later.push(name);
                        report.deferred.push(path);
                    }
                    Some(Kind::CoreFile) if !is_dir => match fs::remove_file(&path) {
                        Ok(()) => report.removed.push(path),
                        Err(e) => failures.push(format!("{name}: {}", e.kind())),
                    },
                    Some(Kind::File) if is_file => match fs::remove_file(&path) {
                        Ok(()) => report.removed.push(path),
                        Err(_) => {
                            later.push(name);
                            report.deferred.push(path);
                        }
                    },
                    _ => report.leftovers.push(path),
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => failures.push(format!("read data folder: {}", e.kind())),
    }

    if !later.is_empty() {
        later.sort();
        later.dedup();
        if let Err(e) = write_marker(data_dir, &later) {
            failures.push(format!("{WIPE_MARKER}: {e}"));
        }
    }

    match store.delete_all_for_app() {
        Ok(n) => report.secrets_removed = n,
        Err(e) => failures.push(format!("secret store: {e}")),
    }

    report.removed.sort();
    report.leftovers.sort();
    report.deferred.sort();
    if failures.is_empty() {
        Ok(report)
    } else {
        Err(SettingsError::DeleteIncomplete(failures))
    }
}

fn write_marker(data_dir: &Path, names: &[String]) -> io::Result<()> {
    let body = serde_json::to_vec(&serde_json::json!({ "names": names })).map_err(io::Error::other)?;
    let tmp = data_dir.join(WIPE_MARKER_TMP);
    let res = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, data_dir.join(WIPE_MARKER))
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.map_err(|e| io::Error::from(e.kind()))
}

/// What `run_pending_wipe` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WipeOutcome {
    /// Names removed now.
    pub removed: Vec<String>,
    /// Names still locked after every attempt; they stay in the marker for the next launch.
    pub still_locked: Vec<String>,
}

/// Finish a deletion that `delete_all_owned` could not complete while the app ran. Call it at the
/// very start of a launch, BEFORE the webview is created. Removes only the names in the marker that
/// are also in the known set `owned` (`owned.files`, `dirs`, `deferred_dirs` and their temp forms):
/// never the history folder, never a core file, never anything else. Names are de-duplicated. Never
/// follows a symlink. Every name gets one try; while `budget` (for the WHOLE wipe) lasts, a name that
/// is still locked is tried again after `step` (the old WebView2 processes may take a moment to exit).
/// No marker: does nothing. Never panics, never errors: a launch must not fail because of it.
pub fn run_pending_wipe(data_dir: &Path, owned: &Owned<'_>, budget: std::time::Duration, step: std::time::Duration) -> WipeOutcome {
    run_pending_wipe_with(data_dir, owned, budget, step, &mut |path, is_dir| {
        if is_dir {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
    })
}

fn run_pending_wipe_with(
    data_dir: &Path,
    owned: &Owned<'_>,
    budget: std::time::Duration,
    step: std::time::Duration,
    remove: &mut dyn FnMut(&Path, bool) -> io::Result<()>,
) -> WipeOutcome {
    let mut out = WipeOutcome::default();
    let marker = data_dir.join(WIPE_MARKER);
    let Ok(meta) = fs::symlink_metadata(&marker) else { return out };
    if !meta.is_file() {
        return out;
    }
    let mut names: Vec<String> = if meta.len() > MAX_MARKER_BYTES {
        Vec::new()
    } else {
        fs::read(&marker)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("names").and_then(|n| n.as_array()).cloned())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).take(MAX_MARKER_NAMES).collect())
            .unwrap_or_default()
    };
    names.sort();
    names.dedup();
    let deadline = std::time::Instant::now() + budget;
    for name in names {
        let kind = match classify(&name, owned) {
            Some(k @ (Kind::File | Kind::Dir | Kind::DeferredDir)) => k,
            _ => continue, // not ours, a core name or the history folder: ignore, never delete
        };
        let path = data_dir.join(&name);
        let mut done = false;
        let mut skipped = false;
        loop {
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    done = true;
                    break;
                }
                Err(_) => {}
                // A link is not ours to follow or delete.
                Ok(m) if m.file_type().is_symlink() => {
                    skipped = true;
                    break;
                }
                Ok(m) => {
                    let ours = matches!((kind, m.is_dir()), (Kind::Dir | Kind::DeferredDir, true) | (Kind::File, false));
                    if !ours {
                        skipped = true; // the kind on disk is not the kind we own
                        break;
                    }
                    if remove(&path, m.is_dir()).is_ok() {
                        done = true;
                        break;
                    }
                }
            }
            if std::time::Instant::now() + step >= deadline {
                break;
            }
            if !step.is_zero() {
                std::thread::sleep(step);
            }
        }
        if skipped {
            continue;
        }
        if done {
            out.removed.push(name);
        } else {
            out.still_locked.push(name);
        }
    }
    if out.still_locked.is_empty() {
        let _ = fs::remove_file(&marker);
    } else {
        let _ = write_marker(data_dir, &out.still_locked);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use contracts::{Appearance, ProviderId};
    use secrets::{MemorySecretStore, SecretKey, SecretString};
    use tempfile::tempdir;

    fn read(dir: &Path) -> String {
        fs::read_to_string(settings_path(dir)).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn migration_table_covers_every_version() {
        assert_eq!(MIGRATIONS.len() as u32, SETTINGS_SCHEMA_VERSION, "add a migration step for the new version");
    }

    #[test]
    fn no_file_gives_defaults_and_writes_nothing() {
        let d = tempdir().unwrap();
        let l = load(d.path()).unwrap();
        assert_eq!(l.status, LoadStatus::NoFile);
        assert_eq!(l.settings, Settings::default());
        assert!(names(d.path()).is_empty());
    }

    #[test]
    fn missing_data_folder_is_fine_and_save_creates_it() {
        let d = tempdir().unwrap();
        let sub = d.path().join("a").join("b");
        assert_eq!(load(&sub).unwrap().status, LoadStatus::NoFile);
        save(&sub, &Settings::default()).unwrap();
        assert!(settings_path(&sub).exists());
    }

    #[test]
    fn save_load_round_trip() {
        let d = tempdir().unwrap();
        let s = Settings {
            about_me: "student, physics".into(),
            appearance: Appearance::Dark,
            provider: Some(ProviderId::OpenRouter),
            hotkey: "Ctrl+Shift+E".into(),
            ..Settings::default()
        };
        save(d.path(), &s).unwrap();
        let l = load(d.path()).unwrap();
        assert_eq!(l.status, LoadStatus::Loaded);
        assert_eq!(l.settings, s);
    }

    #[test]
    fn save_leaves_no_temp_file_and_overwrites() {
        let d = tempdir().unwrap();
        save(d.path(), &Settings::default()).unwrap();
        let s2 = Settings { about_me: "second".into(), ..Settings::default() };
        save(d.path(), &s2).unwrap();
        assert_eq!(names(d.path()), vec!["settings.json"]);
        assert_eq!(load(d.path()).unwrap().settings, s2);
    }

    #[test]
    fn failed_save_keeps_old_file_intact() {
        let d = tempdir().unwrap();
        let s1 = Settings { about_me: "keep me".into(), ..Settings::default() };
        save(d.path(), &s1).unwrap();
        // Make the final rename fail: a non-empty directory sits where settings.json is.
        let moved = d.path().join("moved.json");
        fs::rename(settings_path(d.path()), &moved).unwrap();
        fs::create_dir(settings_path(d.path())).unwrap();
        fs::write(settings_path(d.path()).join("x"), "x").unwrap();
        let s2 = Settings { about_me: "new".into(), ..Settings::default() };
        assert!(save(d.path(), &s2).is_err());
        assert_eq!(names(d.path()), vec!["moved.json", "settings.json"], "temp file left behind");
        fs::remove_dir_all(settings_path(d.path())).unwrap();
        fs::rename(&moved, settings_path(d.path())).unwrap();
        assert_eq!(load(d.path()).unwrap().settings, s1);
    }

    #[test]
    fn legacy_version_zero_migrates_to_current() {
        let d = tempdir().unwrap();
        // No schema_version at all = legacy 0. Includes a key an old build kept by mistake.
        fs::write(
            settings_path(d.path()),
            r#"{"level":"university","about_me":"hi","api_key":"sk-OLD-LEAK","openai_token":"t"}"#,
        )
        .unwrap();
        let l = load(d.path()).unwrap();
        assert_eq!(l.status, LoadStatus::Migrated { from: 0 });
        assert_eq!(l.settings.schema_version, SETTINGS_SCHEMA_VERSION);
        assert_eq!(l.settings.about_me, "hi");
        // Persisting the migrated settings leaves no key in the file.
        save(d.path(), &l.settings).unwrap();
        let text = read(d.path());
        assert!(!text.contains("sk-OLD-LEAK"));
        assert!(!text.contains("api_key"));
        assert!(text.contains("\"schema_version\": 1"));
        assert_eq!(load(d.path()).unwrap().status, LoadStatus::Loaded);
    }

    #[test]
    fn empty_object_is_legacy_zero_with_defaults() {
        let d = tempdir().unwrap();
        fs::write(settings_path(d.path()), "{}").unwrap();
        let l = load(d.path()).unwrap();
        assert_eq!(l.status, LoadStatus::Migrated { from: 0 });
        assert_eq!(l.settings, Settings::default());
    }

    #[test]
    fn unknown_fields_are_dropped() {
        let d = tempdir().unwrap();
        fs::write(settings_path(d.path()), r#"{"schema_version":1,"future_toggle":true,"about_me":"x"}"#).unwrap();
        let l = load(d.path()).unwrap();
        assert_eq!(l.status, LoadStatus::Loaded);
        save(d.path(), &l.settings).unwrap();
        assert!(!read(d.path()).contains("future_toggle"));
        assert_eq!(load(d.path()).unwrap().settings.about_me, "x");
    }

    #[test]
    fn newer_version_is_backed_up_then_loaded_best_effort() {
        let d = tempdir().unwrap();
        let original = r#"{"schema_version":99,"about_me":"from the future","new_thing":1}"#;
        fs::write(settings_path(d.path()), original).unwrap();
        let l = load(d.path()).unwrap();
        match l.status {
            LoadStatus::FromNewerVersion { found: 99, backup: Some(b) } => {
                // Scrubbed JSON is re-encoded; it holds the same data when there is no key in it.
                let got: Value = serde_json::from_slice(&fs::read(b).unwrap()).unwrap();
                assert_eq!(got, serde_json::from_str::<Value>(original).unwrap());
            }
            other => panic!("unexpected status {other:?}"),
        }
        assert_eq!(l.settings.about_me, "from the future");
        assert_eq!(l.settings.schema_version, SETTINGS_SCHEMA_VERSION);
    }

    #[test]
    fn corrupt_file_is_backed_up_and_defaults_returned() {
        for (i, garbage) in ["{not json", "", "[1,2,3]", "null", r#"{"schema_version":1,"level":42}"#, "\u{0}\u{1}\u{2}"]
            .iter()
            .enumerate()
        {
            let d = tempdir().unwrap();
            fs::write(settings_path(d.path()), garbage).unwrap();
            let l = load(d.path()).unwrap();
            assert_eq!(l.settings, Settings::default(), "case {i}");
            let LoadStatus::RecoveredFromCorrupt { backup: Some(b) } = l.status else {
                panic!("case {i}: not recovered");
            };
            assert_eq!(b.file_name().unwrap(), "settings.json.corrupt-1");
            let got = fs::read(&b).unwrap();
            match serde_json::from_str::<Value>(garbage) {
                Ok(v) => assert_eq!(serde_json::from_slice::<Value>(&got).unwrap(), v, "case {i}"),
                Err(_) => assert_eq!(got, garbage.as_bytes(), "case {i}: backup differs"),
            }
            // A valid file is in place now: the next load is clean.
            assert_eq!(load(d.path()).unwrap().status, LoadStatus::Loaded, "case {i}");
        }
    }

    #[test]
    fn corrupt_backups_are_numbered_not_overwritten() {
        let d = tempdir().unwrap();
        for i in 1..=3 {
            fs::write(settings_path(d.path()), format!("broken {i}")).unwrap();
            let LoadStatus::RecoveredFromCorrupt { backup: Some(b) } = load(d.path()).unwrap().status else {
                panic!()
            };
            assert_eq!(b.file_name().unwrap().to_string_lossy(), format!("settings.json.corrupt-{i}"));
        }
        assert_eq!(fs::read_to_string(d.path().join("settings.json.corrupt-1")).unwrap(), "broken 1");
    }

    #[test]
    fn no_key_ever_reaches_settings_json() {
        let d = tempdir().unwrap();
        let store = MemorySecretStore::new();
        let secret = "sk-ant-api03-ZZZ-NEVER-IN-SETTINGS";
        let key = SecretKey::new(ProviderId::Anthropic, "api_key").unwrap();
        store.set(&key, &SecretString::new(secret)).unwrap();
        let s = Settings { provider: Some(ProviderId::Anthropic), ..Settings::default() };
        save(d.path(), &s).unwrap();
        for entry in fs::read_dir(d.path()).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains(secret));
            assert!(!text.contains("NEVER-IN-SETTINGS"));
        }
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), secret);
    }

    /// Plant every kind of file the app can leave behind.
    fn plant(d: &Path, store: &MemorySecretStore) {
        save(d, &Settings::default()).unwrap();
        fs::write(d.join("settings.json.corrupt-1"), "x").unwrap();
        fs::write(d.join("settings.json.newer-1"), "x").unwrap();
        fs::write(d.join("settings.json.4242-1.tmp"), "x").unwrap();
        fs::create_dir_all(d.join(HISTORY_DIR).join("2026")).unwrap();
        fs::write(d.join(HISTORY_DIR).join("2026").join("chat.bin"), "x").unwrap();
        store.set(&SecretKey::new(ProviderId::OpenAI, "api_key").unwrap(), &SecretString::new("k1")).unwrap();
        store.set(&SecretKey::new(ProviderId::Google, "api_key").unwrap(), &SecretString::new("k2")).unwrap();
        store.insert_raw("screen-explain/old-format", "k3");
        store.insert_raw("another-app/openai/api_key", "not ours");
    }

    #[test]
    fn delete_all_leaves_nothing_in_data_dir_or_store() {
        let d = tempdir().unwrap();
        let store = MemorySecretStore::new();
        plant(d.path(), &store);

        let report = delete_all(d.path(), &store).unwrap();

        // Scan the folder afterwards: nothing at all.
        assert!(names(d.path()).is_empty(), "left behind: {:?}", names(d.path()));
        assert!(report.leftovers.is_empty());
        assert_eq!(report.secrets_removed, 3);
        assert!(store.list_keys_for_app().unwrap().is_empty());
        assert_eq!(store.len(), 1, "another app's entry must survive");
        // And the app starts clean afterwards.
        assert_eq!(load(d.path()).unwrap().status, LoadStatus::NoFile);
    }

    #[test]
    fn delete_all_is_idempotent_and_ok_on_missing_folder() {
        let d = tempdir().unwrap();
        let store = MemorySecretStore::new();
        plant(d.path(), &store);
        delete_all(d.path(), &store).unwrap();
        delete_all(d.path(), &store).unwrap();
        let gone = d.path().join("never-created");
        let r = delete_all(&gone, &store).unwrap();
        assert!(r.removed.is_empty());
    }

    #[test]
    fn delete_all_reports_but_never_deletes_foreign_files() {
        let d = tempdir().unwrap();
        let store = MemorySecretStore::new();
        fs::write(d.path().join("holiday-photos.zip"), "precious").unwrap();
        fs::create_dir(d.path().join("Documents")).unwrap();
        save(d.path(), &Settings::default()).unwrap();
        let r = delete_all(d.path(), &store).unwrap();
        assert_eq!(r.leftovers.len(), 2);
        assert_eq!(names(d.path()), vec!["Documents", "holiday-photos.zip"]);
    }

    #[test]
    fn delete_all_scan_finds_no_secret_bytes() {
        // After delete_all, no file under the folder contains a seeded secret (recursive scan).
        let d = tempdir().unwrap();
        let store = MemorySecretStore::new();
        plant(d.path(), &store);
        fs::write(d.path().join(HISTORY_DIR).join("leak.txt"), "k1 k2").unwrap();
        delete_all(d.path(), &store).unwrap();
        fn walk(p: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(p).unwrap().flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), out);
                } else {
                    out.push(e.path());
                }
            }
        }
        let mut files = vec![];
        walk(d.path(), &mut files);
        assert!(files.is_empty(), "{files:?}");
    }
    // ---- auto_update switch

    #[test]
    fn auto_update_is_on_by_default_and_an_old_file_loads_on() {
        let d = tempdir().unwrap();
        assert!(load(d.path()).unwrap().settings.auto_update, "no file: ON");
        // A file written by a build that had no `auto_update` field.
        fs::write(settings_path(d.path()), r#"{"schema_version":1,"level":"university","alive_ping":false}"#).unwrap();
        let l = load(d.path()).unwrap();
        assert_eq!(l.status, LoadStatus::Loaded);
        assert!(l.settings.auto_update, "old file: ON");
        assert!(!l.settings.alive_ping, "the other fields are kept");
    }

    #[test]
    fn auto_update_off_survives_save_and_load() {
        let d = tempdir().unwrap();
        save(d.path(), &Settings { auto_update: false, ..Settings::default() }).unwrap();
        assert!(!load(d.path()).unwrap().settings.auto_update);
        assert!(read(d.path()).contains("\"auto_update\": false"));
    }

    // ---- delete everything: owned names and the deferred wipe

    const FILES: [&str; 3] = ["updater-state.json", "revert-watchdog.json", "last-update"];
    const DIRS: [&str; 1] = ["updates"];
    const DEFERRED: [&str; 1] = ["EBWebView"];
    fn owned() -> Owned<'static> {
        Owned { files: &FILES, dirs: &DIRS, deferred_dirs: &DEFERRED }
    }
    fn plant_owned(d: &Path) {
        for f in FILES {
            fs::write(d.join(f), "x").unwrap();
        }
        fs::write(d.join("revert-watchdog.json.42.tmp"), "x").unwrap();
        fs::create_dir_all(d.join("updates")).unwrap();
        fs::write(d.join("updates").join("update-1.0.0.exe"), vec![0u8; 64]).unwrap();
        fs::create_dir_all(d.join("EBWebView").join("Default")).unwrap();
        fs::write(d.join("EBWebView").join("Default").join("Cookies"), "c").unwrap();
    }

    #[test]
    fn delete_all_owned_removes_the_updater_files_now_and_defers_the_webview_profile() {
        let d = tempdir().unwrap();
        let store = MemorySecretStore::new();
        plant_owned(d.path());
        fs::write(d.path().join("holiday-photos.zip"), "precious").unwrap();
        save(d.path(), &Settings::default()).unwrap();
        let r = delete_all_owned(d.path(), &store, &owned()).unwrap();
        assert_eq!(names(d.path()), vec!["EBWebView", "holiday-photos.zip", WIPE_MARKER]);
        assert_eq!(r.deferred, vec![d.path().join("EBWebView")]);
        assert_eq!(r.leftovers, vec![d.path().join("holiday-photos.zip")]);
        assert!(d.path().join("EBWebView").join("Default").join("Cookies").exists(), "a running webview is not touched");
        assert_eq!(fs::read_to_string(d.path().join(WIPE_MARKER)).unwrap(), r#"{"names":["EBWebView"]}"#);
    }

    #[test]
    fn delete_all_owned_without_a_webview_profile_leaves_no_marker() {
        let d = tempdir().unwrap();
        plant_owned(d.path());
        fs::remove_dir_all(d.path().join("EBWebView")).unwrap();
        let r = delete_all_owned(d.path(), &MemorySecretStore::new(), &owned()).unwrap();
        assert!(r.deferred.is_empty());
        assert!(names(d.path()).is_empty(), "{:?}", names(d.path()));
    }

    #[test]
    fn the_pending_wipe_removes_the_profile_and_the_marker_and_nothing_else() {
        let d = tempdir().unwrap();
        plant_owned(d.path());
        fs::write(d.path().join("holiday-photos.zip"), "precious").unwrap();
        delete_all_owned(d.path(), &MemorySecretStore::new(), &owned()).unwrap();
        // The app keeps running after the delete and saves new settings: they must survive the next launch.
        save(d.path(), &Settings::default()).unwrap();
        let o = run_pending_wipe(d.path(), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO);
        assert_eq!(o, WipeOutcome { removed: vec!["EBWebView".into()], still_locked: vec![] });
        assert_eq!(names(d.path()), vec!["holiday-photos.zip", SETTINGS_FILE]);
    }

    #[test]
    fn a_marker_cannot_delete_a_foreign_or_core_name() {
        let d = tempdir().unwrap();
        fs::write(d.path().join("holiday-photos.zip"), "precious").unwrap();
        fs::create_dir(d.path().join("Documents")).unwrap();
        fs::create_dir(d.path().join(HISTORY_DIR)).unwrap();
        fs::write(d.path().join(HISTORY_DIR).join("conv-1.enc"), "the user's history").unwrap();
        save(d.path(), &Settings::default()).unwrap();
        fs::write(
            d.path().join(WIPE_MARKER),
            r#"{"names":["holiday-photos.zip","Documents","settings.json","history","wipe-pending.json","..","../x","a/b","C:\\x","EBWebView"]}"#,
        )
        .unwrap();
        let o = run_pending_wipe(d.path(), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO);
        assert!(o.still_locked.is_empty());
        assert_eq!(names(d.path()), vec!["Documents", HISTORY_DIR, "holiday-photos.zip", SETTINGS_FILE]);
        assert!(d.path().join(HISTORY_DIR).join("conv-1.enc").exists(), "history is never deleted through the marker");
    }

    #[test]
    fn a_broken_or_huge_marker_is_dropped_and_changes_nothing() {
        for body in [b"{garbage".to_vec(), vec![b' '; 70_000], b"[]".to_vec(), b"{\"names\":5}".to_vec()] {
            let d = tempdir().unwrap();
            fs::write(d.path().join("keep.txt"), "k").unwrap();
            fs::write(d.path().join(WIPE_MARKER), body).unwrap();
            let o = run_pending_wipe(d.path(), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO);
            assert_eq!(o, WipeOutcome::default());
            assert_eq!(names(d.path()), vec!["keep.txt"]);
        }
    }

    #[test]
    fn no_marker_means_nothing_happens() {
        let d = tempdir().unwrap();
        plant_owned(d.path());
        let before = names(d.path());
        assert_eq!(run_pending_wipe(d.path(), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO), WipeOutcome::default());
        assert_eq!(names(d.path()), before, "without a marker the profile of a live install is never deleted");
        assert_eq!(run_pending_wipe(&d.path().join("missing"), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO), WipeOutcome::default());
    }

    #[test]
    fn a_name_that_stays_locked_stays_in_the_marker() {
        // A FILE where the marker says deferred dir: not our kind, skipped, never deleted.
        let d = tempdir().unwrap();
        fs::write(d.path().join("EBWebView"), "a file, not our folder").unwrap();
        fs::write(d.path().join(WIPE_MARKER), r#"{"names":["EBWebView"]}"#).unwrap();
        let o = run_pending_wipe(d.path(), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO);
        assert!(o.removed.is_empty() && o.still_locked.is_empty());
        assert!(d.path().join("EBWebView").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed_or_deleted() {
        let d = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("precious.txt"), "p").unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("EBWebView")).unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("updates")).unwrap();
        // delete now: both links are reported, not followed.
        let r = delete_all_owned(d.path(), &MemorySecretStore::new(), &owned()).unwrap();
        assert_eq!(r.leftovers.len(), 2, "{r:?}");
        assert!(r.deferred.is_empty() && r.removed.is_empty());
        assert!(outside.path().join("precious.txt").exists());
        // wipe at launch: same.
        fs::write(d.path().join(WIPE_MARKER), r#"{"names":["EBWebView","updates"]}"#).unwrap();
        run_pending_wipe(d.path(), &owned(), std::time::Duration::ZERO, std::time::Duration::ZERO);
        assert!(outside.path().join("precious.txt").exists());
        assert!(d.path().join("EBWebView").symlink_metadata().is_ok(), "the link itself stays");
    }

    #[test]
    fn plain_delete_all_still_reports_updater_files_as_unknown() {
        // The old entry point owns nothing extra: the contract of the existing tests.
        let d = tempdir().unwrap();
        plant_owned(d.path());
        let r = delete_all(d.path(), &MemorySecretStore::new()).unwrap();
        assert!(r.deferred.is_empty());
        assert!(r.leftovers.contains(&d.path().join("EBWebView")));
    }

    #[test]
    fn the_read_only_switch_reader_follows_the_file() {
        let d = tempdir().unwrap();
        assert!(auto_update_enabled(d.path()), "no file: ON");
        save(d.path(), &Settings { auto_update: false, ..Settings::default() }).unwrap();
        assert!(!auto_update_enabled(d.path()), "OFF is read back");
        save(d.path(), &Settings::default()).unwrap();
        assert!(auto_update_enabled(d.path()));
        for body in ["{}", r#"{"schema_version":1}"#, "{garbage", r#"{"auto_update":"no"}"#, "[]"] {
            fs::write(settings_path(d.path()), body).unwrap();
            assert!(auto_update_enabled(d.path()), "{body}: ON");
        }
        // Read-only: it never writes a backup, even for a damaged file.
        assert_eq!(names(d.path()), vec![SETTINGS_FILE]);
    }

    #[test]
    fn duplicate_and_locked_names_cannot_stall_the_launch() {
        let d = tempdir().unwrap();
        fs::create_dir_all(d.path().join("EBWebView")).unwrap();
        let mut names: Vec<String> = vec!["EBWebView".into(); 40];
        names.extend((0..24).map(|i| format!("revert-watchdog.json.{i}.tmp")));
        for n in names.iter().skip(40) {
            fs::write(d.path().join(n), "x").unwrap();
        }
        fs::write(d.path().join(WIPE_MARKER), serde_json::json!({ "names": names }).to_string()).unwrap();
        let mut calls = 0u32;
        let t0 = std::time::Instant::now();
        // Every removal fails (a lock that never lets go).
        let o = run_pending_wipe_with(
            d.path(),
            &owned(),
            std::time::Duration::from_millis(300),
            std::time::Duration::from_millis(50),
            &mut |_, _| {
                calls += 1;
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            },
        );
        assert!(t0.elapsed() < std::time::Duration::from_millis(1500), "one overall budget: {:?}", t0.elapsed());
        assert_eq!(o.still_locked.len(), 25, "40 duplicates count once: {o:?}");
        assert!(calls >= 25, "every unique name is tried at least once: {calls}");
        let marker = fs::read_to_string(d.path().join(WIPE_MARKER)).unwrap();
        assert_eq!(marker.matches("EBWebView").count(), 1, "{marker}");
    }
}
