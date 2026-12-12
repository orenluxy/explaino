//! Minisign verification (crate `minisign-verify`, verify-only). The public key is passed in:
//! a compiled-in constant in production, a generated key in tests.
//!
//! A valid signature is not enough: its trusted comment (covered by the signature) must equal the
//! comment this client expects for the object it is verifying (see the crate docs).

use crate::manifest::{Channel, Manifest};
use minisign_verify as ms;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

pub const MAX_SIGNATURE_TEXT: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("public key is malformed")]
    BadPublicKey,
    #[error("signature is malformed or truncated")]
    Malformed,
    #[error("signature was made by a different key")]
    WrongKey,
    #[error("signature does not match the data")]
    Invalid,
    #[error("signature algorithm is not accepted (prehashed ED only)")]
    Algorithm,
    #[error("trusted comment does not match what this client expects")]
    CommentMismatch,
    #[error("io error while reading the file to verify: {0}")]
    Io(String),
}

#[derive(Debug, Clone)]
pub struct PublicKey(ms::PublicKey);

impl PublicKey {
    /// Accepts the base64 key line (`RWQ...`) or the whole `.pub` file text.
    pub fn parse(text: &str) -> Result<PublicKey, SignatureError> {
        let t = text.trim();
        let k = if t.lines().count() > 1 { ms::PublicKey::decode(t) } else { ms::PublicKey::from_base64(t) };
        k.map(PublicKey).map_err(|_| SignatureError::BadPublicKey)
    }
}

fn map_err(e: ms::Error) -> SignatureError {
    match e {
        ms::Error::InvalidEncoding => SignatureError::Malformed,
        ms::Error::InvalidSignature => SignatureError::Invalid,
        ms::Error::UnexpectedKeyId => SignatureError::WrongKey,
        ms::Error::UnexpectedAlgorithm | ms::Error::UnsupportedAlgorithm | ms::Error::UnsupportedLegacyMode => {
            SignatureError::Algorithm
        }
        ms::Error::IoError(e) => SignatureError::Io(e.to_string()),
    }
}

fn decode_sig(text: &str) -> Result<ms::Signature, SignatureError> {
    if text.is_empty() || text.len() > MAX_SIGNATURE_TEXT {
        return Err(SignatureError::Malformed);
    }
    ms::Signature::decode(text).map_err(map_err)
}

fn expect_comment(sig: &ms::Signature, expected: &str) -> Result<(), SignatureError> {
    if sig.trusted_comment() == expected {
        Ok(())
    } else {
        Err(SignatureError::CommentMismatch)
    }
}

/// The trusted comment the manifest signature must carry.
pub fn manifest_comment(channel: Channel, version: &semver::Version, signed_at: u64) -> String {
    format!("kind=manifest channel={} version={version} signed_at={signed_at}", channel.as_str())
}

/// The trusted comment the installer signature must carry.
pub fn installer_comment(version: &semver::Version, sha256_hex: &str) -> String {
    format!("kind=installer version={version} sha256={sha256_hex}")
}

/// Step 1 for the manifest: the signature over the exact manifest bytes is valid under `key`.
/// Returns the trusted comment; the caller compares it after parsing, with [`check_manifest_comment`].
pub fn verify_manifest_bytes(key: &PublicKey, manifest: &[u8], sig_text: &str) -> Result<String, SignatureError> {
    let sig = decode_sig(sig_text)?;
    key.0.verify(manifest, &sig, false).map_err(map_err)?;
    Ok(sig.trusted_comment().to_string())
}

/// Step 2 for the manifest: the (signed) trusted comment names this very manifest.
pub fn check_manifest_comment(trusted: &str, m: &Manifest) -> Result<(), SignatureError> {
    if trusted == manifest_comment(m.channel, &m.version, m.signed_at) {
        Ok(())
    } else {
        Err(SignatureError::CommentMismatch)
    }
}

/// Verify the installer file with the signature from the manifest, streaming (no full read into memory).
/// Also returns its SHA-256 (lowercase hex), computed in the same pass.
pub fn verify_installer_file(key: &PublicKey, path: &Path, m: &Manifest) -> Result<String, SignatureError> {
    verify_installer(key, path, &m.version, &m.sha256, &m.signature)
}

/// Same, from the parts: this is what `Pending::verify` calls with the values stored in the marker.
pub fn verify_installer(
    key: &PublicKey,
    path: &Path,
    version: &semver::Version,
    sha256_hex: &str,
    signature: &str,
) -> Result<String, SignatureError> {
    let sig = decode_sig(signature)?;
    expect_comment(&sig, &installer_comment(version, sha256_hex))?;
    let mut v = key.0.verify_stream(&sig).map_err(map_err)?;
    let mut f = std::fs::File::open(path).map_err(|e| SignatureError::Io(e.to_string()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| SignatureError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        v.update(&buf[..n]);
        h.update(&buf[..n]);
    }
    v.finalize().map_err(map_err)?;
    let actual = hex(&h.finalize());
    if actual != sha256_hex {
        return Err(SignatureError::Invalid);
    }
    Ok(actual)
}

/// SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{manifest, testkit::*};

    fn setup() -> (TestKey, Release, String, String) {
        let key = TestKey::new(7);
        let r = Release::new("1.2.3");
        let m = r.manifest_json(&key);
        let s = r.manifest_sig(&key, &m);
        (key, r, m, s)
    }

    #[test]
    fn good_manifest_signature_verifies() {
        let (key, r, m, s) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        let tc = verify_manifest_bytes(&pk, m.as_bytes(), &s).unwrap();
        assert_eq!(tc, r.manifest_comment());
        let parsed = manifest::parse(m.as_bytes(), &test_guard()).unwrap();
        check_manifest_comment(&tc, &parsed).unwrap();
    }

    #[test]
    fn tampered_manifest_rejected() {
        let (key, _, m, s) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        let tampered = m.replace("\"pause\":false", "\"pause\":true ");
        assert_ne!(tampered, m);
        assert_eq!(verify_manifest_bytes(&pk, tampered.as_bytes(), &s), Err(SignatureError::Invalid));
        // one flipped byte anywhere
        let mut b = m.clone().into_bytes();
        b[10] ^= 1;
        assert_eq!(verify_manifest_bytes(&pk, &b, &s), Err(SignatureError::Invalid));
    }

    #[test]
    fn wrong_key_rejected() {
        let (_, _, m, s) = setup();
        let other = PublicKey::parse(&TestKey::new(9).public_text()).unwrap();
        assert_eq!(verify_manifest_bytes(&other, m.as_bytes(), &s), Err(SignatureError::WrongKey));
    }

    #[test]
    fn same_key_id_different_secret_rejected() {
        // Key id is only a hint: a signature from another secret with a copied key id must fail the math.
        let (key, _, m, _) = setup();
        let mut forger = TestKey::new(9);
        forger.key_id = TestKey::new(7).key_id;
        let forged = forger.sign(m.as_bytes(), "kind=manifest channel=stable version=1.2.3 signed_at=1000000");
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        assert_eq!(verify_manifest_bytes(&pk, m.as_bytes(), &forged), Err(SignatureError::Invalid));
    }

    #[test]
    fn truncated_and_garbage_signature_rejected() {
        let (key, _, m, s) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        for cut in [0usize, 10, 60, s.len() / 2, s.len() - 10] {
            let r = verify_manifest_bytes(&pk, m.as_bytes(), &s[..cut]);
            assert!(r.is_err(), "cut {cut}");
        }
        assert_eq!(verify_manifest_bytes(&pk, m.as_bytes(), "nonsense"), Err(SignatureError::Malformed));
        assert_eq!(verify_manifest_bytes(&pk, m.as_bytes(), &"x".repeat(MAX_SIGNATURE_TEXT + 1)), Err(SignatureError::Malformed));
    }

    #[test]
    fn altered_trusted_comment_rejected_by_global_signature() {
        let (key, _, m, s) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        let altered = s.replace("version=1.2.3", "version=9.9.9");
        assert_ne!(altered, s);
        assert_eq!(verify_manifest_bytes(&pk, m.as_bytes(), &altered), Err(SignatureError::Invalid));
    }

    #[test]
    fn validly_signed_comment_for_another_channel_or_version_is_rejected() {
        let (key, r, m, _) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        // Properly signed, but the comment says beta: replay of a beta signature on a stable manifest.
        let wrong = key.sign(m.as_bytes(), &manifest_comment(Channel::Beta, &r.version.parse().unwrap(), r.signed_at));
        let tc = verify_manifest_bytes(&pk, m.as_bytes(), &wrong).unwrap();
        let parsed = manifest::parse(m.as_bytes(), &test_guard()).unwrap();
        assert_eq!(check_manifest_comment(&tc, &parsed), Err(SignatureError::CommentMismatch));
        let wrong_v = key.sign(m.as_bytes(), &manifest_comment(Channel::Stable, &"1.2.4".parse().unwrap(), r.signed_at));
        let tc = verify_manifest_bytes(&pk, m.as_bytes(), &wrong_v).unwrap();
        assert_eq!(check_manifest_comment(&tc, &parsed), Err(SignatureError::CommentMismatch));
        let wrong_t = key.sign(m.as_bytes(), &manifest_comment(Channel::Stable, &"1.2.3".parse().unwrap(), r.signed_at + 1));
        let tc = verify_manifest_bytes(&pk, m.as_bytes(), &wrong_t).unwrap();
        assert_eq!(check_manifest_comment(&tc, &parsed), Err(SignatureError::CommentMismatch));
    }

    #[test]
    fn legacy_non_prehashed_signature_rejected() {
        // Build an `Ed` (legacy) signature by hand: signs the message itself, not its hash.
        use base64::{engine::general_purpose::STANDARD as B64, Engine};
        use ring::signature::Ed25519KeyPair;
        let (key, _, m, _) = setup();
        let sk = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let sig = sk.sign(m.as_bytes()).as_ref().to_vec();
        let mut head = b"Ed".to_vec();
        head.extend_from_slice(&[7u8; 8]);
        head.extend_from_slice(&sig);
        let tc = "kind=manifest channel=stable version=1.2.3 signed_at=1000000";
        let mut g = sig.to_vec();
        g.extend_from_slice(tc.as_bytes());
        let text = format!("untrusted comment: x\n{}\ntrusted comment: {tc}\n{}\n", B64.encode(head), B64.encode(sk.sign(&g).as_ref()));
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        assert_eq!(verify_manifest_bytes(&pk, m.as_bytes(), &text), Err(SignatureError::Algorithm));
    }

    #[test]
    fn bad_public_key_rejected() {
        assert_eq!(PublicKey::parse("").unwrap_err(), SignatureError::BadPublicKey);
        assert_eq!(PublicKey::parse("RWQ").unwrap_err(), SignatureError::BadPublicKey);
        let t = TestKey::new(7).public_text();
        assert!(PublicKey::parse(&format!("untrusted comment: key\n{t}\n")).is_ok());
    }

    fn installer_on_disk(r: &Release) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("i.exe");
        std::fs::write(&p, &r.installer).unwrap();
        (d, p)
    }

    #[test]
    fn installer_file_verified_and_hash_returned() {
        let (key, r, m, _) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        let parsed = manifest::parse(m.as_bytes(), &test_guard()).unwrap();
        let (_d, p) = installer_on_disk(&r);
        assert_eq!(verify_installer_file(&pk, &p, &parsed).unwrap(), sha256_hex(&r.installer));
        // flipped byte in the installer
        let mut bad = r.installer.clone();
        bad[100] ^= 0xff;
        std::fs::write(&p, &bad).unwrap();
        assert_eq!(verify_installer_file(&pk, &p, &parsed), Err(SignatureError::Invalid));
    }

    #[test]
    fn installer_comment_mismatch_rejected() {
        let (key, r, _, _) = setup();
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        // Signature valid for the installer but names another version.
        let mut r2 = Release::new("1.2.3");
        r2.installer = r.installer.clone();
        let sig = key.sign(&r.installer, "kind=installer version=1.2.2 sha256=00");
        let mut v: serde_json::Value = serde_json::from_str(&r2.manifest_json(&key)).unwrap();
        v["signature"] = sig.into();
        let parsed = manifest::parse(v.to_string().as_bytes(), &test_guard()).unwrap();
        let (_d, p) = installer_on_disk(&r);
        assert_eq!(verify_installer_file(&pk, &p, &parsed), Err(SignatureError::CommentMismatch));
    }
}
