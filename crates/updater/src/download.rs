//! Background download: resumable, size-capped, SHA-256 and signature checked, written to a
//! `.part` file and renamed only when complete and verified.

use crate::fetch::{Fetch, FetchError, Sink};
use crate::manifest::Manifest;
use crate::pending::{installer_path, Pending, UPDATES_DIR};
use crate::verify::{self, PublicKey, SignatureError};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    #[error("downloaded file hash does not match the manifest")]
    HashMismatch,
    #[error("downloaded file has {got} bytes, the manifest says {want}")]
    SizeMismatch { got: u64, want: u64 },
    #[error("installer signature check failed: {0}")]
    Signature(SignatureError),
    #[error("no download URL worked; last error: {0}")]
    AllUrlsFailed(FetchError),
    #[error("file system error: {0}")]
    Io(String),
}

fn io<E: std::fmt::Display>(e: E) -> DownloadError {
    DownloadError::Io(e.to_string())
}

/// Records which URL wrote the `.part` file: a prefix is resumed only against the same URL.
fn owner_path(part: &Path) -> PathBuf {
    let mut s = part.as_os_str().to_owned();
    s.push(".url");
    PathBuf::from(s)
}

fn clear_part(part: &Path) {
    let _ = std::fs::remove_file(part);
    let _ = std::fs::remove_file(owner_path(part));
}

fn part_path(final_path: &Path) -> PathBuf {
    let mut s = final_path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Appends to the `.part` file; `restart` truncates it (server ignored the range).
struct PartSink {
    path: PathBuf,
    file: File,
}

impl Write for PartSink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.file.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Sink for PartSink {
    fn restart(&mut self) -> std::io::Result<()> {
        self.file = OpenOptions::new().write(true).create(true).truncate(true).open(&self.path)?;
        Ok(())
    }
}

/// One mirror's failure: integrity errors are kept as they are, transport errors as fetch errors.
enum Attempt {
    Fetch(FetchError),
    Integrity(DownloadError),
    Io(DownloadError),
}

/// Download the installer named by `m` into `<data_dir>/updates/`, verify it, rename it into place.
/// Safe to call again after any interruption: it resumes from the `.part` file. If the final file
/// already exists and still verifies, no network is used. A mirror that sends bad bytes (hash, size or
/// signature) is dropped with its `.part` file and the next mirror is tried from byte 0; the call fails
/// only after every URL failed, with the last error.
pub fn download(fetch: &dyn Fetch, key: &PublicKey, m: &Manifest, data_dir: &Path) -> Result<Pending, DownloadError> {
    let dir = data_dir.join(UPDATES_DIR);
    std::fs::create_dir_all(&dir).map_err(io)?;
    let final_path = installer_path(data_dir, &m.version);
    let part = part_path(&final_path);

    let done = |sha: String| Pending {
        version: m.version.clone(),
        path: final_path.clone(),
        sha256: sha,
        signature: m.signature.clone(),
    };

    if final_path.is_file() {
        match verify_file(key, &final_path, m) {
            Ok(sha) => return Ok(done(sha)),
            Err(_) => std::fs::remove_file(&final_path).map_err(io)?,
        }
    }
    remove_other_parts(&dir, &part);

    let mut last: Option<DownloadError> = None;
    for url in &m.downloads {
        // Bytes already on disk from this same URL will be resumed; if they turn out bad, the same URL
        // gets one more try from byte 0 (the prefix, not the URL, may be the culprit).
        let resumed = std::fs::read_to_string(owner_path(&part)).is_ok_and(|o| o == url.url)
            && std::fs::metadata(&part).is_ok_and(|md| md.len() > 0);
        let mut res = attempt(fetch, key, m, url, &part, &final_path);
        if resumed && matches!(res, Err(Attempt::Integrity(_))) {
            clear_part(&part);
            res = attempt(fetch, key, m, url, &part, &final_path);
        }
        match res {
            Ok(sha) => return Ok(done(sha)),
            Err(Attempt::Io(e)) => return Err(e),
            Err(Attempt::Integrity(e)) => {
                clear_part(&part);
                last = Some(e);
            }
            Err(Attempt::Fetch(e)) => last = Some(DownloadError::AllUrlsFailed(e)),
        }
    }
    Err(last.unwrap_or(DownloadError::AllUrlsFailed(FetchError::Truncated)))
}

fn attempt(
    fetch: &dyn Fetch,
    key: &PublicKey,
    m: &Manifest,
    url: &crate::policy::CheckedUrl,
    part: &Path,
    final_path: &Path,
) -> Result<String, Attempt> {
    let size_of = |p: &Path| std::fs::metadata(p).map(|md| md.len()).unwrap_or(0);
    let owner = owner_path(part);
    // A prefix written by another URL (or by an unknown one) is never resumed.
    if std::fs::read_to_string(&owner).map_or(true, |o| o != url.url) {
        clear_part(part);
    }
    if size_of(part) > m.size {
        // Longer than the manifest allows: not a resumable prefix.
        clear_part(part);
    }
    std::fs::write(&owner, url.url.as_bytes()).map_err(|e| Attempt::Io(io(e)))?;
    let have = size_of(part);
    if have < m.size {
        let file = OpenOptions::new().create(true).append(true).open(part).map_err(|e| Attempt::Io(io(e)))?;
        let mut sink = PartSink { path: part.to_path_buf(), file };
        match fetch.get(url, have, m.size, &mut sink) {
            Ok(_) => {}
            Err(FetchError::Status(416)) => {
                // Server disagrees about the partial file: start that file over.
                clear_part(part);
                return Err(Attempt::Fetch(FetchError::Status(416)));
            }
            Err(e) => return Err(Attempt::Fetch(e)),
        }
        let _ = sink.flush();
    }
    let got = std::fs::metadata(part).map_err(|e| Attempt::Io(io(e)))?.len();
    if got > m.size {
        return Err(Attempt::Integrity(DownloadError::SizeMismatch { got, want: m.size }));
    }
    if got < m.size {
        // A short body that ended cleanly: keep the prefix, try again later.
        return Err(Attempt::Fetch(FetchError::Truncated));
    }
    // Complete: hash first (cheap, names the failure), then signature.
    let sha = verify::sha256_file(part).map_err(|e| Attempt::Io(io(e)))?;
    if sha != m.sha256 {
        return Err(Attempt::Integrity(DownloadError::HashMismatch));
    }
    verify::verify_installer_file(key, part, m).map_err(|e| Attempt::Integrity(DownloadError::Signature(e)))?;
    // Windows: FlushFileBuffers needs a handle opened for writing; a read-only handle gives "Access is denied".
    OpenOptions::new().write(true).open(part).and_then(|f| f.sync_all()).map_err(|e| Attempt::Io(io(e)))?;
    std::fs::rename(part, final_path).map_err(|e| Attempt::Io(io(e)))?;
    let _ = std::fs::remove_file(&owner);
    Ok(sha)
}

fn verify_file(key: &PublicKey, path: &Path, m: &Manifest) -> Result<String, DownloadError> {
    let len = std::fs::metadata(path).map_err(io)?.len();
    if len != m.size {
        return Err(DownloadError::SizeMismatch { got: len, want: m.size });
    }
    let sha = verify::verify_installer_file(key, path, m).map_err(DownloadError::Signature)?;
    if sha != m.sha256 {
        return Err(DownloadError::HashMismatch);
    }
    Ok(sha)
}

/// Delete `.part` files of other versions (an older, abandoned download).
fn remove_other_parts(dir: &Path, keep: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let is_part = p.extension().is_some_and(|x| x == "part" || x == "url");
        let keep_url = owner_path(keep);
        if is_part && p != keep && p != keep_url {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::fake::FakeFetch;
    use crate::{manifest, testkit::*};

    struct Rig {
        key: TestKey,
        pk: PublicKey,
        rel: Release,
        m: Manifest,
        fetch: FakeFetch,
        dir: tempfile::TempDir,
    }

    fn rig() -> Rig {
        let key = TestKey::new(7);
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        let rel = Release::new("1.2.3");
        let m = manifest::parse(rel.manifest_json(&key).as_bytes(), &test_guard()).unwrap();
        let fetch = FakeFetch::new();
        fetch.put(&m.downloads[0].url, &rel.installer);
        Rig { key, pk, rel, m, fetch, dir: tempfile::tempdir().unwrap() }
    }

    fn part_of(r: &Rig) -> PathBuf {
        part_path(&installer_path(r.dir.path(), &r.m.version))
    }

    #[test]
    fn full_download_verifies_and_renames() {
        let r = rig();
        let p = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(std::fs::read(&p.path).unwrap(), r.rel.installer);
        assert_eq!(p.sha256, sha256_hex(&r.rel.installer));
        assert!(!part_of(&r).exists());
        assert_eq!(r.fetch.requests().len(), 1);
    }

    #[test]
    fn already_downloaded_uses_no_network() {
        let r = rig();
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(r.fetch.requests().len(), 1);
    }

    #[test]
    fn corrupted_final_file_is_replaced() {
        let r = rig();
        let p = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        let mut bad = r.rel.installer.clone();
        bad[3] ^= 1;
        std::fs::write(&p.path, bad).unwrap();
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(std::fs::read(&p.path).unwrap(), r.rel.installer);
        assert_eq!(r.fetch.requests().len(), 2);
    }

    #[test]
    fn interrupted_download_resumes_from_the_partial_file() {
        let r = rig();
        *r.fetch.cut_next_after.borrow_mut() = Some(1234);
        let e = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap_err();
        assert_eq!(e, DownloadError::AllUrlsFailed(FetchError::Truncated));
        assert_eq!(std::fs::metadata(part_of(&r)).unwrap().len(), 1234);
        assert!(!installer_path(r.dir.path(), &r.m.version).exists());
        let p = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(std::fs::read(&p.path).unwrap(), r.rel.installer);
        let reqs = r.fetch.requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].1, 0);
        assert_eq!(reqs[1].1, 1234, "second request resumes at the partial length");
    }

    #[test]
    fn server_that_ignores_range_restarts_cleanly() {
        let mut r = rig();
        r.fetch.honor_range = false;
        *r.fetch.cut_next_after.borrow_mut() = Some(1000);
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap_err();
        let p = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(std::fs::read(&p.path).unwrap(), r.rel.installer, "no duplicated prefix");
    }

    #[test]
    fn partial_file_longer_than_manifest_is_discarded() {
        let r = rig();
        std::fs::create_dir_all(r.dir.path().join(UPDATES_DIR)).unwrap();
        std::fs::write(part_of(&r), vec![0u8; r.rel.installer.len() + 10]).unwrap();
        let p = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(std::fs::read(&p.path).unwrap(), r.rel.installer);
        assert_eq!(r.fetch.requests()[0].1, 0);
    }

    #[test]
    fn corrupt_partial_prefix_ends_in_hash_mismatch_and_is_deleted() {
        let r = rig();
        // The one URL serves wrong bytes: a cut download leaves a bad prefix, the retry also fails.
        let bad: Vec<u8> = r.rel.installer.iter().map(|b| b ^ 0x55).collect();
        r.fetch.put(&r.m.downloads[0].url, &bad);
        *r.fetch.cut_next_after.borrow_mut() = Some(100);
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap_err();
        let e = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap_err();
        assert_eq!(e, DownloadError::HashMismatch);
        assert!(!part_of(&r).exists());
        // the host fixes the file: next run starts clean and succeeds
        r.fetch.put(&r.m.downloads[0].url, &r.rel.installer);
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
    }

    #[test]
    fn part_without_a_recorded_url_is_not_resumed() {
        let r = rig();
        std::fs::create_dir_all(r.dir.path().join(UPDATES_DIR)).unwrap();
        std::fs::write(part_of(&r), vec![0xEEu8; 100]).unwrap();
        let p = download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert_eq!(std::fs::read(&p.path).unwrap(), r.rel.installer);
        assert_eq!(r.fetch.requests()[0].1, 0);
    }

    #[test]
    fn hash_mismatch_in_manifest_is_rejected() {
        let r = rig();
        let mut m = r.m.clone();
        m.sha256 = "0".repeat(64);
        assert_eq!(download(&r.fetch, &r.pk, &m, r.dir.path()).unwrap_err(), DownloadError::HashMismatch);
        assert!(!installer_path(r.dir.path(), &m.version).exists());
    }

    #[test]
    fn served_bytes_differ_from_signed_bytes_but_hash_matches_is_impossible_so_signature_guards_manifest_hash_swap() {
        // Attacker serves evil bytes and an unsigned-manifest hash of the evil bytes cannot pass:
        // the manifest hash is signed through the installer trusted comment.
        let r = rig();
        let evil: Vec<u8> = r.rel.installer.iter().map(|b| b ^ 0x55).collect();
        let mut m = r.m.clone();
        m.sha256 = sha256_hex(&evil);
        let f = FakeFetch::new();
        f.put(&m.downloads[0].url, &evil);
        assert_eq!(
            download(&f, &r.pk, &m, r.dir.path()).unwrap_err(),
            DownloadError::Signature(SignatureError::CommentMismatch)
        );
        assert!(!installer_path(r.dir.path(), &m.version).exists());
    }

    #[test]
    fn size_cap_server_sends_more_than_declared() {
        let r = rig();
        let mut big = r.rel.installer.clone();
        big.extend_from_slice(&[1u8; 100]);
        let f = FakeFetch::new();
        f.put(&r.m.downloads[0].url, &big);
        let e = download(&f, &r.pk, &r.m, r.dir.path()).unwrap_err();
        assert_eq!(e, DownloadError::AllUrlsFailed(FetchError::TooLarge(r.m.size)));
        assert!(!installer_path(r.dir.path(), &r.m.version).exists());
    }

    #[test]
    fn short_body_is_incomplete_not_installed() {
        let r = rig();
        let f = FakeFetch::new();
        f.put(&r.m.downloads[0].url, &r.rel.installer[..4000]);
        let e = download(&f, &r.pk, &r.m, r.dir.path()).unwrap_err();
        assert_eq!(e, DownloadError::AllUrlsFailed(FetchError::Truncated));
        assert!(!installer_path(r.dir.path(), &r.m.version).exists());
    }

    #[test]
    fn falls_back_to_second_url() {
        let r = rig();
        let key = &r.key;
        let mut v: serde_json::Value = serde_json::from_str(&r.rel.manifest_json(key)).unwrap();
        v["urls"] = serde_json::json!([
            format!("https://{TEST_HOST}/a/installer.exe"),
            format!("https://{TEST_HOST}/b/installer.exe")
        ]);
        let m = manifest::parse(v.to_string().as_bytes(), &test_guard()).unwrap();
        let f = FakeFetch::new();
        f.put(&m.downloads[1].url, &r.rel.installer); // first is 404
        let p = download(&f, &r.pk, &m, r.dir.path()).unwrap();
        assert!(p.path.is_file());
        assert_eq!(f.requests().len(), 2);
    }

    #[test]
    fn all_urls_fail_reports_the_last_error() {
        let r = rig();
        let f = FakeFetch::new();
        assert_eq!(download(&f, &r.pk, &r.m, r.dir.path()).unwrap_err(), DownloadError::AllUrlsFailed(FetchError::Status(404)));
    }

    #[test]
    fn abandoned_part_of_another_version_is_removed() {
        let r = rig();
        let up = r.dir.path().join(UPDATES_DIR);
        std::fs::create_dir_all(&up).unwrap();
        std::fs::write(up.join("update-1.0.0.exe.part"), b"old").unwrap();
        download(&r.fetch, &r.pk, &r.m, r.dir.path()).unwrap();
        assert!(!up.join("update-1.0.0.exe.part").exists());
    }

    #[test]
    fn wrong_key_rejects_good_download() {
        let r = rig();
        let other = PublicKey::parse(&TestKey::new(9).public_text()).unwrap();
        assert_eq!(
            download(&r.fetch, &other, &r.m, r.dir.path()).unwrap_err(),
            DownloadError::Signature(SignatureError::WrongKey)
        );
        assert!(!installer_path(r.dir.path(), &r.m.version).exists());
    }
}
