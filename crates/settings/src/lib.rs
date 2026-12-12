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

// ------------------------------------------------------------------ delete everything

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteReport {
    /// Files and folders removed.
    pub removed: Vec<PathBuf>,
    /// Secret-store entries removed.
    pub secrets_removed: usize,
    /// Things in the folder that this app does not own. NOT deleted. The UI shows them.
    pub leftovers: Vec<PathBuf>,
}

fn is_owned_file(name: &str) -> bool {
    name == SETTINGS_FILE
        || is_numbered(name, CORRUPT_PREFIX)
        || is_numbered(name, NEWER_PREFIX)
        || is_own_temp(name)
}

/// Wipe settings, backups, temp files, the history folder and every secret-store entry of the app.
/// Tries every step even if one fails; then returns `Err(DeleteIncomplete)` listing the failures.
pub fn delete_all(data_dir: &Path, store: &dyn SecretStore) -> Result<DeleteReport, SettingsError> {
    let mut report = DeleteReport::default();
    let mut failures: Vec<String> = Vec::new();

    match fs::read_dir(data_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                let result = if is_dir && name == HISTORY_DIR {
                    Some(fs::remove_dir_all(&path))
                } else if !is_dir && is_owned_file(&name) {
                    Some(fs::remove_file(&path))
                } else {
                    None
                };
                match result {
                    Some(Ok(())) => report.removed.push(path),
                    Some(Err(e)) => failures.push(format!("{name}: {}", e.kind())),
                    None => report.leftovers.push(path),
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => failures.push(format!("read data folder: {}", e.kind())),
    }

    match store.delete_all_for_app() {
        Ok(n) => report.secrets_removed = n,
        Err(e) => failures.push(format!("secret store: {e}")),
    }

    report.removed.sort();
    report.leftovers.sort();
    if failures.is_empty() {
        Ok(report)
    } else {
        Err(SettingsError::DeleteIncomplete(failures))
    }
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
}
