//! Small local state: the rollout bucket (drawn once, never sent anywhere), the watchdog pin,
//! last check and last update times. Behind a trait; tests use an in-memory fake.

use crate::rng::{draw_bucket, Rng, RngError};
use serde::Serialize;
use std::path::{Path, PathBuf};

pub const STATE_FILE: &str = "updater-state.json";
const MAX_STATE_BYTES: u64 = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LocalState {
    /// 0..=99, drawn once.
    pub bucket: Option<u8>,
    /// Version text pinned by the revert watchdog (U3).
    pub blocked_up_to: Option<String>,
    /// Unix seconds of the last completed check.
    pub last_check: Option<u64>,
    /// Unix seconds of the last completed update (for Settings > About).
    pub last_updated: Option<u64>,
    /// Per channel (`stable`, `beta`): the newest `signed_at` of any verified manifest seen. A manifest
    /// signed before it is a replay.
    pub last_signed_at: std::collections::BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error("storage io: {0}")]
    Io(String),
}

pub trait Storage {
    /// A missing file is an empty state. An unreadable file is moved aside (`.corrupt`) and is an empty
    /// state. A readable file with a bad field keeps its good fields.
    fn load(&self) -> Result<LocalState, StorageError>;
    fn save(&self, s: &LocalState) -> Result<(), StorageError>;
    /// Read-modify-write with a fresh read right before the write, so a field written meanwhile by
    /// another part of the app (the revert watchdog) is kept. The caller changes only its own fields.
    fn update(&self, f: &mut dyn FnMut(&mut LocalState)) -> Result<LocalState, StorageError> {
        let mut s = self.load()?;
        f(&mut s);
        self.save(&s)?;
        Ok(s)
    }
}

/// `<data_dir>/updater-state.json`, written atomically (temp file, fsync, rename).
#[derive(Debug, Clone)]
pub struct FileStorage {
    dir: PathBuf,
}

impl FileStorage {
    pub fn new(data_dir: &Path) -> FileStorage {
        FileStorage { dir: data_dir.to_path_buf() }
    }

    fn set_aside(&self, path: &Path) {
        let mut to = path.as_os_str().to_owned();
        to.push(".corrupt");
        let _ = std::fs::rename(path, PathBuf::from(to));
    }
}

fn u64_field(o: &serde_json::Map<String, serde_json::Value>, k: &str) -> Option<u64> {
    o.get(k).and_then(|v| v.as_u64())
}

impl Storage for FileStorage {
    fn load(&self) -> Result<LocalState, StorageError> {
        let path = self.dir.join(STATE_FILE);
        match std::fs::metadata(&path) {
            Ok(m) if m.len() <= MAX_STATE_BYTES => {}
            Ok(_) => {
                self.set_aside(&path);
                return Ok(LocalState::default());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LocalState::default()),
            Err(e) => return Err(StorageError::Io(e.to_string())),
        }
        let bytes = std::fs::read(&path).map_err(|e| StorageError::Io(e.to_string()))?;
        let Ok(serde_json::Value::Object(o)) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            self.set_aside(&path);
            return Ok(LocalState::default());
        };
        // Field by field: one bad value must not wipe the others (above all the watchdog pin).
        let last_signed_at = o
            .get("last_signed_at")
            .and_then(|v| v.as_object())
            .map(|m| m.iter().filter_map(|(k, v)| v.as_u64().map(|n| (k.clone(), n))).collect())
            .unwrap_or_default();
        Ok(LocalState {
            bucket: u64_field(&o, "bucket").filter(|b| *b < 100).map(|b| b as u8),
            blocked_up_to: o.get("blocked_up_to").and_then(|v| v.as_str()).map(str::to_string),
            last_check: u64_field(&o, "last_check"),
            last_updated: u64_field(&o, "last_updated"),
            last_signed_at,
        })
    }

    fn save(&self, s: &LocalState) -> Result<(), StorageError> {
        let bytes = serde_json::to_vec_pretty(s).map_err(|e| StorageError::Io(e.to_string()))?;
        crate::pending::atomic_write(&self.dir, STATE_FILE, &bytes).map_err(|e| StorageError::Io(e.to_string()))
    }
}

/// The install's bucket: read it, or draw once and store it. A stored value outside 0..=99 is redrawn.
pub fn bucket(storage: &dyn Storage, rng: &mut dyn Rng) -> Result<u8, BucketError> {
    if let Some(b) = storage.load()?.bucket.filter(|b| *b < 100) {
        return Ok(b);
    }
    let b = draw_bucket(rng)?;
    storage.update(&mut |s| s.bucket = Some(b))?;
    Ok(b)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BucketError {
    #[error("{0}")]
    Storage(#[from] StorageError),
    #[error("{0}")]
    Rng(#[from] RngError),
}

#[cfg(test)]
pub(crate) struct MemStorage(pub std::cell::RefCell<LocalState>, pub std::cell::Cell<u32>);

#[cfg(test)]
impl MemStorage {
    pub fn new() -> MemStorage {
        MemStorage(Default::default(), Default::default())
    }
}

#[cfg(test)]
impl Storage for MemStorage {
    fn load(&self) -> Result<LocalState, StorageError> {
        Ok(self.0.borrow().clone())
    }
    fn save(&self, s: &LocalState) -> Result<(), StorageError> {
        self.1.set(self.1.get() + 1);
        *self.0.borrow_mut() = s.clone();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::SeqRng;

    #[test]
    fn bucket_is_drawn_once_and_persisted() {
        let st = MemStorage::new();
        assert_eq!(bucket(&st, &mut SeqRng::new(&[42])).unwrap(), 42);
        // second call must not touch the RNG (empty sequence would fail) nor save again
        assert_eq!(bucket(&st, &mut SeqRng::new(&[])).unwrap(), 42);
        assert_eq!(st.1.get(), 1);
    }

    #[test]
    fn out_of_range_stored_bucket_is_redrawn() {
        let st = MemStorage::new();
        st.0.borrow_mut().bucket = Some(100);
        assert_eq!(bucket(&st, &mut SeqRng::new(&[7])).unwrap(), 7);
        assert_eq!(st.0.borrow().bucket, Some(7));
    }

    #[test]
    fn bucket_keeps_other_state() {
        let st = MemStorage::new();
        st.0.borrow_mut().blocked_up_to = Some("1.0.0".into());
        bucket(&st, &mut SeqRng::new(&[5])).unwrap();
        assert_eq!(st.0.borrow().blocked_up_to.as_deref(), Some("1.0.0"));
    }

    #[test]
    fn file_storage_round_trip_and_missing_and_corrupt() {
        let d = tempfile::tempdir().unwrap();
        let fs = FileStorage::new(d.path());
        assert_eq!(fs.load().unwrap(), LocalState::default());
        let s = LocalState { bucket: Some(3), blocked_up_to: Some("2.0.0".into()), last_check: Some(9), last_updated: Some(8), ..Default::default() };
        fs.save(&s).unwrap();
        assert_eq!(fs.load().unwrap(), s);
        std::fs::write(d.path().join(STATE_FILE), b"{not json").unwrap();
        assert_eq!(fs.load().unwrap(), LocalState::default());
        std::fs::write(d.path().join(STATE_FILE), vec![b' '; 5000]).unwrap();
        assert_eq!(fs.load().unwrap(), LocalState::default());
        assert!(d.path().join("updater-state.json.corrupt").exists());
    }

    #[test]
    fn file_bucket_survives_restart() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(bucket(&FileStorage::new(d.path()), &mut SeqRng::new(&[61])).unwrap(), 61);
        assert_eq!(bucket(&FileStorage::new(d.path()), &mut SeqRng::new(&[])).unwrap(), 61);
    }
}
