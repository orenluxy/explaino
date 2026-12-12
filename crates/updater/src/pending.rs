//! The hand-off between "downloaded and verified" and "installed on next launch".
//! `pending-update.json` sits in the data dir. This crate never runs an installer.

use semver::Version;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PENDING_FILE: &str = "pending-update.json";
pub const UPDATES_DIR: &str = "updates";
const MAX_MARKER_BYTES: u64 = 8192;

/// A verified installer waiting to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub version: Version,
    /// `<data_dir>/updates/update-<version>.exe`
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the installer.
    pub sha256: String,
    /// Minisign signature text of the installer (from the manifest).
    pub signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    version: String,
    /// File name only; the directory is always `<data_dir>/updates`.
    file: String,
    sha256: String,
    signature: String,
}

pub fn installer_file_name(v: &Version) -> String {
    format!("update-{v}.exe")
}

pub fn installer_path(data_dir: &Path, v: &Version) -> PathBuf {
    data_dir.join(UPDATES_DIR).join(installer_file_name(v))
}

/// Write `<dir>/<name>` atomically: temp file in the same folder, fsync, rename over.
pub(crate) fn atomic_write(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, dir.join(name)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn write_pending(data_dir: &Path, p: &Pending) -> std::io::Result<()> {
    let m = Marker {
        version: p.version.to_string(),
        file: installer_file_name(&p.version),
        sha256: p.sha256.clone(),
        signature: p.signature.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&m).map_err(std::io::Error::other)?;
    atomic_write(data_dir, PENDING_FILE, &bytes)
}

/// The pending update, if the marker is valid and the installer file exists. A marker whose file
/// name does not match its version (a hand-edited path) is refused. Anything unreadable is `None`.
pub fn pending(data_dir: &Path) -> Option<Pending> {
    let marker_path = data_dir.join(PENDING_FILE);
    if std::fs::metadata(&marker_path).ok()?.len() > MAX_MARKER_BYTES {
        return None;
    }
    let m: Marker = serde_json::from_slice(&std::fs::read(&marker_path).ok()?).ok()?;
    let version = Version::parse(&m.version).ok()?;
    if !version.build.is_empty() || m.file != installer_file_name(&version) {
        return None;
    }
    if m.sha256.len() != 64 || !m.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    let path = installer_path(data_dir, &version);
    if !path.is_file() {
        return None;
    }
    if m.signature.is_empty() || m.signature.len() > crate::verify::MAX_SIGNATURE_TEXT {
        return None;
    }
    Some(Pending { version, path, sha256: m.sha256, signature: m.signature })
}

impl Pending {
    /// Verify the installer file against its minisign signature with the compiled-in key. Call right
    /// before running it: the file and the marker sit in a user-writable folder, so a hash stored beside
    /// them proves nothing; only the signature does.
    pub fn verify(&self, key: &crate::verify::PublicKey) -> bool {
        crate::verify::verify_installer(key, &self.path, &self.version, &self.sha256, &self.signature).is_ok()
    }
}

/// Remove the marker (the install happened). Returns what was pending. The installer file stays:
/// the revert watchdog (U3) decides what to keep.
pub fn mark_installed(data_dir: &Path) -> std::io::Result<Option<Pending>> {
    let p = pending(data_dir);
    match std::fs::remove_file(data_dir.join(PENDING_FILE)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use crate::verify::{installer_comment, PublicKey};

    fn key() -> (TestKey, PublicKey) {
        let k = TestKey::new(7);
        let pk = PublicKey::parse(&k.public_text()).unwrap();
        (k, pk)
    }

    fn put(dir: &Path, v: &str, data: &[u8]) -> Pending {
        let version: Version = v.parse().unwrap();
        let path = installer_path(dir, &version);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        let sha = sha256_hex(data);
        let signature = key().0.sign(data, &installer_comment(&version, &sha));
        Pending { version, path, sha256: sha, signature }
    }

    #[test]
    fn marker_round_trip() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(pending(d.path()), None);
        let p = put(d.path(), "1.2.3", b"installer");
        write_pending(d.path(), &p).unwrap();
        assert_eq!(pending(d.path()), Some(p.clone()));
        assert!(p.verify(&key().1));
        let got = mark_installed(d.path()).unwrap();
        assert_eq!(got, Some(p));
        assert_eq!(pending(d.path()), None);
        // idempotent
        assert_eq!(mark_installed(d.path()).unwrap(), None);
    }

    #[test]
    fn missing_installer_means_nothing_pending() {
        let d = tempfile::tempdir().unwrap();
        let p = put(d.path(), "1.2.3", b"x");
        write_pending(d.path(), &p).unwrap();
        std::fs::remove_file(&p.path).unwrap();
        assert_eq!(pending(d.path()), None);
    }

    #[test]
    fn modified_installer_fails_verify() {
        let d = tempfile::tempdir().unwrap();
        let p = put(d.path(), "1.2.3", b"installer");
        write_pending(d.path(), &p).unwrap();
        std::fs::write(&p.path, b"installer!").unwrap();
        assert!(!pending(d.path()).unwrap().verify(&key().1));
    }

    #[test]
    fn tampered_marker_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let p = put(d.path(), "1.2.3", b"installer");
        let sig = serde_json::to_string(&p.signature).unwrap();
        let good = |file: &str, sha: &str, ver: &str| {
            std::fs::write(
                d.path().join(PENDING_FILE),
                format!(r#"{{"version":"{ver}","file":"{file}","sha256":"{sha}","signature":{sig}}}"#),
            )
            .unwrap();
            pending(d.path())
        };
        assert!(good("update-1.2.3.exe", &p.sha256, "1.2.3").is_some());
        assert_eq!(good("..\\..\\evil.exe", &p.sha256, "1.2.3"), None);
        assert_eq!(good("../evil.exe", &p.sha256, "1.2.3"), None);
        assert_eq!(good("update-1.2.3.exe", "short", "1.2.3"), None);
        assert_eq!(good("update-1.2.3.exe", &p.sha256, "not-a-version"), None);
        std::fs::write(d.path().join(PENDING_FILE), b"{ nope").unwrap();
        assert_eq!(pending(d.path()), None);
        std::fs::write(d.path().join(PENDING_FILE), vec![b' '; 9000]).unwrap();
        assert_eq!(pending(d.path()), None);
        std::fs::write(d.path().join(PENDING_FILE), r#"{"version":"1.2.3","file":"update-1.2.3.exe","sha256":"","extra":1}"#).unwrap();
        assert_eq!(pending(d.path()), None);
        // a marker without the signature (old format) is not trusted
        std::fs::write(
            d.path().join(PENDING_FILE),
            format!(r#"{{"version":"1.2.3","file":"update-1.2.3.exe","sha256":"{}","signature":""}}"#, p.sha256),
        )
        .unwrap();
        assert_eq!(pending(d.path()), None);
    }

    #[test]
    fn marker_signature_swap_for_another_installer_fails_verify() {
        // The attacker replaces file + marker hash but cannot produce a signature for it.
        let d = tempfile::tempdir().unwrap();
        let good = put(d.path(), "1.2.3", b"installer");
        std::fs::write(&good.path, b"EVIL").unwrap();
        let forged = Pending { sha256: sha256_hex(b"EVIL"), ..good };
        write_pending(d.path(), &forged).unwrap();
        assert!(!pending(d.path()).unwrap().verify(&key().1));
    }

    #[test]
    fn atomic_write_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        atomic_write(d.path(), "a.json", b"1").unwrap();
        atomic_write(d.path(), "a.json", b"2").unwrap();
        assert_eq!(std::fs::read(d.path().join("a.json")).unwrap(), b"2");
        let names: Vec<_> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1);
    }
}
