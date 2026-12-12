//! Optional encrypted history, keep-nothing mode, delete-everything. Owner: S1.
//!
//! Modes (`contracts::HistoryMode`):
//! - `Off` (default): stores nothing. `save` reports `NotStored`; `list`/`get` return empty. No folder is created.
//! - `Encrypted`: one file per conversation under `<data_dir>/history/` (the folder
//!   `settings::delete_all` wipes), encrypted with the injected [`Cipher`] (DPAPI on Windows).
//! - `KeepNothing`: conversations live in memory only. `clear()` (call it when the popup closes)
//!   and `Drop` forget them. Nothing touches the disk.
//!
//! What is stored: the TEXT of turns, provider, language, level, creation time. NEVER screenshots
//! or attachment bytes: [`NewConversation`] has no field for them, so the store cannot write them.
//! The text the user had selected is stored only if the caller puts it in `selected_text`
//! (default `None`: not stored). The caller decides, per the privacy setting.
//!
//! Decisions (tests pin them):
//! - File name `<id>.she`; content = `SEH1` + cipher output of the JSON. Ids are 28 hex characters
//!   and are validated on every use, so an id can never be a path.
//! - Atomic write: temp file (`.<id>.<pid>.<n>.tmp`, `create_new`), fsync, rename.
//! - Limits are errors, never silent loss: [`MAX_ENTRY_BYTES`] per entry, [`MAX_TOTAL_BYTES`] and
//!   [`MAX_ENTRIES`] in total. The caller shows the message and may delete old entries.
//! - A corrupt or undecryptable file is SKIPPED by `list` and REPORTED in `ListReport::skipped`.
//!   It is never deleted silently; only `delete`/`delete_all` remove files.
//! - Errors never contain conversation text or key material.
//! - Switching the mode to `Off` does not delete old files; `delete_all` works in every mode.
//! - There is no plain-text export, by design.
//! - Memory (KeepNothing) is a plain map: clearing drops the strings but does not overwrite their
//!   bytes (no zeroize; the heap may still hold copies until reused). Documented limit.
//! - A symlink or non-folder at `<data_dir>/history` is refused with `UnsafeFolder` by every disk operation.
//! - Entries and temp files that are symlinks or folders are never read, followed or deleted.
//! - The real app must inject `DpapiCipher` (`cfg(windows)`). `FakeCipher` exists only with
//!   `cfg(test)` or the `test-util` feature, so a release build cannot pick it by mistake.
//! - One process owns the folder. Writes inside the process are serialised by a mutex.

#![cfg_attr(not(windows), forbid(unsafe_code))]

mod cipher;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use contracts::{HistoryMode, Level, ProviderId, Turn};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use cipher::{Cipher, CipherError};
#[cfg(any(test, feature = "test-util"))]
pub use cipher::FakeCipher;
#[cfg(windows)]
pub use cipher::DpapiCipher;

pub const ENTRY_EXT: &str = "she";
const MAGIC: &[u8; 4] = b"SEH1";
const ID_LEN: usize = 28;
/// Serialised JSON of one conversation.
pub const MAX_ENTRY_BYTES: usize = 1024 * 1024;
/// Sum of all entry files.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 5000;
/// A file bigger than an entry plus cipher overhead is not ours: skipped without reading.
const MAX_FILE_BYTES: u64 = MAX_ENTRY_BYTES as u64 + 64 * 1024;
const PREVIEW_CHARS: usize = 80;
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// What the caller hands over. No id, no time: the store assigns them.
/// `Debug` prints counts only, never text.
#[derive(Clone, PartialEq, Eq)]
pub struct NewConversation {
    pub provider: ProviderId,
    /// Language code or label the answer used (free text, short).
    pub language: String,
    pub level: Level,
    pub turns: Vec<Turn>,
    /// The text the user selected. `None` = not stored (default). Only the caller may fill it.
    pub selected_text: Option<String>,
}

impl NewConversation {
    pub fn new(provider: ProviderId, language: impl Into<String>, level: Level, turns: Vec<Turn>) -> Self {
        Self { provider, language: language.into(), level, turns, selected_text: None }
    }
}

/// `Debug` prints the id and counts only, never text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    /// Seconds since the Unix epoch (UTC).
    pub created_unix: u64,
    pub provider: ProviderId,
    pub language: String,
    pub level: Level,
    pub turns: Vec<Turn>,
    #[serde(default)]
    pub selected_text: Option<String>,
}

/// One line of the history list. `Debug` omits `preview` (it is conversation text).
#[derive(Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: String,
    pub created_unix: u64,
    pub provider: ProviderId,
    pub language: String,
    pub level: Level,
    pub turn_count: usize,
    /// First characters of the first user turn (empty if none).
    pub preview: String,
}

impl std::fmt::Debug for NewConversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewConversation")
            .field("provider", &self.provider)
            .field("turns", &self.turns.len())
            .field("has_selected_text", &self.selected_text.is_some())
            .finish()
    }
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversation")
            .field("id", &self.id)
            .field("provider", &self.provider)
            .field("turns", &self.turns.len())
            .field("has_selected_text", &self.selected_text.is_some())
            .finish()
    }
}

impl std::fmt::Debug for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Summary").field("id", &self.id).field("turn_count", &self.turn_count).finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    NotARegularFile,
    TooLarge,
    Unreadable,
    BadHeader,
    /// Wrong key, other Windows user, or damaged bytes.
    Undecryptable,
    BadContent,
}

/// A file `list` could not use. Left on disk untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub file: String,
    pub reason: SkipReason,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListReport {
    /// Newest first.
    pub items: Vec<Summary>,
    pub skipped: Vec<SkippedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    /// Mode `Off`: nothing was kept.
    NotStored,
    /// Written (mode `Encrypted`) or held in memory (mode `KeepNothing`). Carries the new id.
    Stored(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteReport {
    /// Files removed.
    pub removed: usize,
    /// Things in the folder that are not ours. Left in place.
    pub leftovers: Vec<PathBuf>,
}

#[derive(Debug, Error)]
pub enum HistoryError {
    #[error("history file I/O failed ({context}): {kind:?}")]
    Io { context: &'static str, kind: io::ErrorKind },
    #[error("conversation is {len} bytes, over the {max} byte limit per entry; not saved")]
    EntryTooLarge { len: usize, max: usize },
    #[error("history is full ({entries} entries, {bytes} bytes): delete old entries; not saved")]
    HistoryFull { entries: usize, bytes: u64 },
    #[error("the history folder is a link or not a folder; refusing to touch it")]
    UnsafeFolder,
    #[error("not a valid history id")]
    InvalidId,
    #[error("history entry {id} cannot be used: {reason}")]
    CorruptEntry { id: String, reason: SkipReason },
    #[error("encryption failed: {0}")]
    Cipher(#[from] CipherError),
    #[error("could not serialise the conversation")]
    Serialise,
    #[error("delete everything did not finish: {} step(s) failed: {}", .0.len(), .0.join("; "))]
    DeleteIncomplete(Vec<String>),
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotARegularFile => "not a regular file",
            Self::TooLarge => "too large",
            Self::Unreadable => "unreadable",
            Self::BadHeader => "bad header",
            Self::Undecryptable => "cannot be decrypted",
            Self::BadContent => "bad content",
        })
    }
}

fn io_err(context: &'static str) -> impl FnOnce(io::Error) -> HistoryError {
    move |e| HistoryError::Io { context, kind: e.kind() }
}

pub struct HistoryStore {
    mode: HistoryMode,
    dir: PathBuf,
    cipher: Arc<dyn Cipher>,
    memory: Mutex<BTreeMap<String, Conversation>>,
    write_lock: Mutex<()>,
}

impl HistoryStore {
    /// `data_dir` is the app data folder (the one that holds `settings.json`). The history folder
    /// is `<data_dir>/history`. Nothing is created until the first `save` in `Encrypted` mode.
    pub fn new(mode: HistoryMode, data_dir: &Path, cipher: Arc<dyn Cipher>) -> Self {
        Self {
            mode,
            dir: data_dir.join(settings::HISTORY_DIR),
            cipher,
            memory: Mutex::new(BTreeMap::new()),
            write_lock: Mutex::new(()),
        }
    }

    pub fn mode(&self) -> HistoryMode {
        self.mode
    }

    pub fn history_dir(&self) -> &Path {
        &self.dir
    }

    /// `Ok(true)` = a real folder, `Ok(false)` = not there yet. A symlink (or any non-folder) at the
    /// history path is refused so we never read, write or delete outside the app data folder.
    /// (A swap between this check and the use is not defended: it needs write access to the data folder.)
    fn check_dir(&self) -> Result<bool, HistoryError> {
        match fs::symlink_metadata(&self.dir) {
            Ok(m) if m.is_dir() => Ok(true),
            Ok(_) => Err(HistoryError::UnsafeFolder),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_err("inspect history folder")(e)),
        }
    }

    #[cfg(test)]
    fn memory_len(&self) -> usize {
        self.mem().len()
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.write_lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn mem(&self) -> MutexGuard<'_, BTreeMap<String, Conversation>> {
        self.memory.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keep-nothing mode: forget everything in memory. Call when the popup closes.
    /// Does not touch files (in `Encrypted` mode the history is meant to stay).
    pub fn clear(&self) {
        self.mem().clear();
    }

    pub fn save(&self, new: NewConversation) -> Result<Saved, HistoryError> {
        match self.mode {
            HistoryMode::Off => Ok(Saved::NotStored),
            HistoryMode::KeepNothing => {
                let conv = stamp(new);
                let len = serde_json::to_vec(&conv).map_err(|_| HistoryError::Serialise)?.len();
                if len > MAX_ENTRY_BYTES {
                    return Err(HistoryError::EntryTooLarge { len, max: MAX_ENTRY_BYTES });
                }
                let _g = self.lock();
                let mut mem = self.mem();
                if mem.len() >= MAX_ENTRIES {
                    return Err(HistoryError::HistoryFull { entries: mem.len(), bytes: 0 });
                }
                let id = conv.id.clone();
                mem.insert(id.clone(), conv);
                Ok(Saved::Stored(id))
            }
            HistoryMode::Encrypted => {
                let conv = stamp(new);
                let json = serde_json::to_vec(&conv).map_err(|_| HistoryError::Serialise)?;
                if json.len() > MAX_ENTRY_BYTES {
                    return Err(HistoryError::EntryTooLarge { len: json.len(), max: MAX_ENTRY_BYTES });
                }
                let sealed = self.cipher.encrypt(&json)?;
                let mut file = Vec::with_capacity(MAGIC.len() + sealed.len());
                file.extend_from_slice(MAGIC);
                file.extend_from_slice(&sealed);

                let _g = self.lock();
                self.check_dir()?;
                fs::create_dir_all(&self.dir).map_err(io_err("create history folder"))?;
                let (entries, bytes) = self.usage()?;
                if entries >= MAX_ENTRIES || bytes + file.len() as u64 > MAX_TOTAL_BYTES {
                    return Err(HistoryError::HistoryFull { entries, bytes });
                }
                write_atomic(&self.dir, &conv.id, &file)?;
                Ok(Saved::Stored(conv.id))
            }
        }
    }

    /// Newest first. Off: always empty.
    pub fn list(&self) -> Result<ListReport, HistoryError> {
        match self.mode {
            HistoryMode::Off => Ok(ListReport::default()),
            HistoryMode::KeepNothing => {
                let mut items: Vec<Summary> = self.mem().values().map(summarize).collect();
                sort_newest(&mut items);
                Ok(ListReport { items, skipped: vec![] })
            }
            HistoryMode::Encrypted => {
                let mut report = ListReport::default();
                if !self.check_dir()? {
                    return Ok(report);
                }
                let rd = match fs::read_dir(&self.dir) {
                    Ok(rd) => rd,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(report),
                    Err(e) => return Err(io_err("read history folder")(e)),
                };
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Some(id) = entry_id(&name) else { continue };
                    match self.read_entry(&id) {
                        Ok(c) => report.items.push(summarize(&c)),
                        Err(ReadFail::Skip(reason)) => report.skipped.push(SkippedEntry { file: name, reason }),
                        Err(ReadFail::Missing) => {} // removed between listing and reading
                    }
                }
                sort_newest(&mut report.items);
                report.skipped.sort_by(|a, b| a.file.cmp(&b.file));
                Ok(report)
            }
        }
    }

    /// `Ok(None)` = no such entry (or mode Off). A damaged entry is an error, never a silent `None`.
    pub fn get(&self, id: &str) -> Result<Option<Conversation>, HistoryError> {
        check_id(id)?;
        match self.mode {
            HistoryMode::Off => Ok(None),
            HistoryMode::KeepNothing => Ok(self.mem().get(id).cloned()),
            HistoryMode::Encrypted => match self.check_dir().map(|_| self.read_entry(id))? {
                Ok(c) => Ok(Some(c)),
                Err(ReadFail::Missing) => Ok(None),
                Err(ReadFail::Skip(reason)) => Err(HistoryError::CorruptEntry { id: id.to_owned(), reason }),
            },
        }
    }

    /// Delete one entry. `Ok(true)` if it existed.
    pub fn delete(&self, id: &str) -> Result<bool, HistoryError> {
        check_id(id)?;
        match self.mode {
            HistoryMode::Off => Ok(false),
            HistoryMode::KeepNothing => Ok(self.mem().remove(id).is_some()),
            HistoryMode::Encrypted => {
                let _g = self.lock();
                self.check_dir()?;
                match fs::remove_file(entry_path(&self.dir, id)) {
                    Ok(()) => Ok(true),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                    Err(e) => Err(io_err("delete entry")(e)),
                }
            }
        }
    }

    /// "Delete everything" for history, in EVERY mode: forgets memory, removes our files from the
    /// history folder and leaves the (empty) folder. Foreign files are reported, not deleted.
    /// `settings::delete_all` removes the folder itself and is compatible with this layout.
    pub fn delete_all(&self) -> Result<DeleteReport, HistoryError> {
        let _g = self.lock();
        self.mem().clear();
        // Refuse a symlinked or non-folder history path in EVERY mode, before touching anything.
        self.check_dir()?;
        let mut report = DeleteReport::default();
        let mut failures: Vec<String> = vec![];
        match fs::read_dir(&self.dir) {
            Ok(rd) => {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
                    if is_file && (entry_id(&name).is_some() || is_temp_name(&name)) {
                        match fs::remove_file(entry.path()) {
                            Ok(()) => report.removed += 1,
                            Err(e) => failures.push(format!("{name}: {:?}", e.kind())),
                        }
                    } else {
                        report.leftovers.push(entry.path());
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => failures.push(format!("read history folder: {:?}", e.kind())),
        }
        report.leftovers.sort();
        if failures.is_empty() {
            Ok(report)
        } else {
            Err(HistoryError::DeleteIncomplete(failures))
        }
    }

    fn usage(&self) -> Result<(usize, u64), HistoryError> {
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in fs::read_dir(&self.dir).map_err(io_err("read history folder"))?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry_id(&name).is_some() {
                if let Ok(m) = entry.metadata() {
                    count += 1;
                    bytes += m.len();
                }
            }
        }
        Ok((count, bytes))
    }

    fn read_entry(&self, id: &str) -> Result<Conversation, ReadFail> {
        let path = entry_path(&self.dir, id);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ReadFail::Missing),
            Err(_) => return Err(ReadFail::Skip(SkipReason::Unreadable)),
        };
        if !meta.is_file() {
            return Err(ReadFail::Skip(SkipReason::NotARegularFile));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(ReadFail::Skip(SkipReason::TooLarge));
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        fs::File::open(&path)
            .and_then(|f| f.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|_| ReadFail::Skip(SkipReason::Unreadable))?;
        if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
            return Err(ReadFail::Skip(SkipReason::BadHeader));
        }
        let plain = self
            .cipher
            .decrypt(&bytes[MAGIC.len()..])
            .map_err(|_| ReadFail::Skip(SkipReason::Undecryptable))?;
        let conv: Conversation =
            serde_json::from_slice(&plain).map_err(|_| ReadFail::Skip(SkipReason::BadContent))?;
        if conv.id != id {
            return Err(ReadFail::Skip(SkipReason::BadContent));
        }
        Ok(conv)
    }
}

enum ReadFail {
    Missing,
    Skip(SkipReason),
}

fn stamp(new: NewConversation) -> Conversation {
    Conversation {
        id: new_id(),
        created_unix: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        provider: new.provider,
        language: new.language,
        level: new.level,
        turns: new.turns,
        selected_text: new.selected_text,
    }
}

/// 16 hex of nanoseconds, 8 of process id, 4 of a counter: unique per process and run. Not secret.
fn new_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) & 0xFFFF;
    format!("{:016x}{:08x}{:04x}", nanos, std::process::id(), n)
}

fn check_id(id: &str) -> Result<(), HistoryError> {
    if id.len() == ID_LEN && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        Ok(())
    } else {
        Err(HistoryError::InvalidId)
    }
}

/// `<id>.she` -> id, only for a well-formed id.
fn entry_id(file_name: &str) -> Option<String> {
    let stem = file_name.strip_suffix(ENTRY_EXT)?.strip_suffix('.')?;
    check_id(stem).ok().map(|_| stem.to_owned())
}

/// Exactly the names `write_atomic` makes: `.<28 hex id>.<pid digits>.<counter digits>.tmp`.
fn is_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.').and_then(|r| r.strip_suffix(".tmp")) else { return false };
    let mut parts = rest.split('.');
    let (Some(id), Some(pid), Some(n), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let digits = |t: &str| !t.is_empty() && t.len() <= 20 && t.bytes().all(|b| b.is_ascii_digit());
    check_id(id).is_ok() && digits(pid) && digits(n)
}

fn entry_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.{ENTRY_EXT}"))
}

fn summarize(c: &Conversation) -> Summary {
    let preview = c
        .turns
        .iter()
        .find(|t| t.role == contracts::Role::User)
        .map(|t| t.text.chars().take(PREVIEW_CHARS).collect())
        .unwrap_or_default();
    Summary {
        id: c.id.clone(),
        created_unix: c.created_unix,
        provider: c.provider,
        language: c.language.clone(),
        level: c.level,
        turn_count: c.turns.len(),
        preview,
    }
}

fn sort_newest(items: &mut [Summary]) {
    items.sort_by(|a, b| b.created_unix.cmp(&a.created_unix).then_with(|| b.id.cmp(&a.id)));
}

/// Temp file with a unique name (`create_new`), fsync, rename over the final name.
fn write_atomic(dir: &Path, id: &str, data: &[u8]) -> Result<(), HistoryError> {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{id}.{}.{n}.tmp", std::process::id()));
    let result = (|| {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, entry_path(dir, id))
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp); // our own temp file
        return Err(io_err("write entry")(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
