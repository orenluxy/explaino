//! The update manifest (`latest.json`): strict parsing and validation. No signature check here
//! (see `verify`), but the installer signature text must at least be well formed.
//!
//! Fields (all required, none optional, no unknown fields: `deny_unknown_fields`):
//! `schema` (1), `channel` (`stable` | `beta`), `version` (semver, no build metadata), `urls`
//! (1 to 4 https URLs that netguard allows), `sha256` (64 lowercase hex), `size` (bytes, 1 to
//! [`MAX_INSTALLER_BYTES`]), `signature` (minisign signature text of the installer), `signed_at`
//! (unix seconds), `pause` (bool), `min_safe_version` (semver, <= `version`), `rollout_percent`
//! (0 to 100). Release notes are deliberately not part of the manifest.

use crate::policy::UrlPolicy;
use crate::policy::CheckedUrl;
use netguard::{NetguardError, Scheme};
use semver::Version;
use serde::Deserialize;

pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
pub const MAX_URLS: usize = 4;
pub const MAX_SIGNATURE_BYTES: usize = 2048;
pub const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("manifest is larger than {MAX_MANIFEST_BYTES} bytes")]
    TooLarge,
    #[error("duplicate key in manifest: {0}")]
    DuplicateKey(String),
    #[error("manifest is not valid JSON of the expected shape: {0}")]
    Json(String),
    #[error("unsupported schema version {0}")]
    Schema(u32),
    #[error("field `{0}` is not a valid semantic version without build metadata")]
    BadVersion(&'static str),
    #[error("min_safe_version is higher than version")]
    MinSafeAboveVersion,
    #[error("`urls` must hold 1 to {MAX_URLS} entries")]
    UrlCount,
    #[error("download URL is not https")]
    NotHttps,
    #[error("download URL refused by netguard: {0}")]
    Netguard(NetguardError),
    #[error("sha256 must be 64 lowercase hex characters")]
    BadSha256,
    #[error("size must be between 1 and {MAX_INSTALLER_BYTES} bytes")]
    BadSize,
    #[error("installer signature is missing, too long or not a minisign signature")]
    BadSignature,
    #[error("the stable channel does not carry prerelease versions")]
    PrereleaseOnStable,
    #[error("rollout_percent must be 0 to 100")]
    BadRollout,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    schema: u32,
    channel: Channel,
    version: String,
    urls: Vec<String>,
    sha256: String,
    size: u64,
    signature: String,
    signed_at: u64,
    pause: bool,
    min_safe_version: String,
    rollout_percent: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub channel: Channel,
    pub version: Version,
    /// Download URLs, each already accepted by the URL policy (netguard).
    pub downloads: Vec<CheckedUrl>,
    pub sha256: String,
    pub size: u64,
    /// Minisign signature text of the installer.
    pub signature: String,
    pub signed_at: u64,
    pub pause: bool,
    pub min_safe_version: Version,
    pub rollout_percent: u8,
}

fn semver_plain(field: &'static str, text: &str) -> Result<Version, ManifestError> {
    let v = Version::parse(text).map_err(|_| ManifestError::BadVersion(field))?;
    if !v.build.is_empty() {
        return Err(ManifestError::BadVersion(field));
    }
    Ok(v)
}

/// Parse and validate. Download hosts are checked with `policy`; a refused host rejects the manifest.
pub fn parse(bytes: &[u8], policy: &dyn UrlPolicy) -> Result<Manifest, ManifestError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    let raw: Raw = serde_json::from_slice(bytes).map_err(|e| {
        let msg = e.to_string();
        // serde's derive rejects a repeated field with "duplicate field `name`".
        if let Some(rest) = msg.strip_prefix("duplicate field `") {
            let name = rest.split('`').next().unwrap_or("").to_string();
            ManifestError::DuplicateKey(name)
        } else {
            ManifestError::Json(msg.chars().take(200).collect())
        }
    })?;
    if raw.schema != SCHEMA {
        return Err(ManifestError::Schema(raw.schema));
    }
    let version = semver_plain("version", &raw.version)?;
    let min_safe_version = semver_plain("min_safe_version", &raw.min_safe_version)?;
    if raw.channel == Channel::Stable && !version.pre.is_empty() {
        return Err(ManifestError::PrereleaseOnStable);
    }
    if min_safe_version > version {
        return Err(ManifestError::MinSafeAboveVersion);
    }
    if raw.urls.is_empty() || raw.urls.len() > MAX_URLS {
        return Err(ManifestError::UrlCount);
    }
    let mut downloads = Vec::with_capacity(raw.urls.len());
    for u in &raw.urls {
        if !u.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
            return Err(ManifestError::NotHttps);
        }
        let v = policy.check(u).map_err(ManifestError::Netguard)?;
        if v.scheme != Scheme::Https {
            return Err(ManifestError::NotHttps);
        }
        downloads.push(v);
    }
    if raw.sha256.len() != 64 || !raw.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(ManifestError::BadSha256);
    }
    if raw.size == 0 || raw.size > MAX_INSTALLER_BYTES {
        return Err(ManifestError::BadSize);
    }
    if raw.signature.is_empty()
        || raw.signature.len() > MAX_SIGNATURE_BYTES
        || minisign_verify::Signature::decode(&raw.signature).is_err()
    {
        return Err(ManifestError::BadSignature);
    }
    if raw.rollout_percent > 100 {
        return Err(ManifestError::BadRollout);
    }
    Ok(Manifest {
        channel: raw.channel,
        version,
        downloads,
        sha256: raw.sha256,
        size: raw.size,
        signature: raw.signature,
        signed_at: raw.signed_at,
        pause: raw.pause,
        min_safe_version,
        rollout_percent: raw.rollout_percent as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    fn good() -> (serde_json::Value, TestKey) {
        let key = TestKey::new(7);
        let r = Release::new("1.2.3");
        (serde_json::from_str(&r.manifest_json(&key)).unwrap(), key)
    }

    fn parse_v(v: &serde_json::Value) -> Result<Manifest, ManifestError> {
        parse(v.to_string().as_bytes(), &test_guard())
    }

    #[test]
    fn good_manifest_parses() {
        let (v, _) = good();
        let m = parse_v(&v).unwrap();
        assert_eq!(m.version, Version::new(1, 2, 3));
        assert_eq!(m.channel, Channel::Stable);
        assert_eq!(m.rollout_percent, 100);
        assert_eq!(m.downloads.len(), 1);
        assert_eq!(m.downloads[0].host, TEST_HOST);
        assert!(!m.pause);
    }

    #[test]
    fn unknown_field_rejected() {
        let (mut v, _) = good();
        v["notes"] = "hello".into();
        assert!(matches!(parse_v(&v), Err(ManifestError::Json(_))));
    }

    #[test]
    fn missing_field_rejected() {
        let (mut v, _) = good();
        v.as_object_mut().unwrap().remove("pause");
        assert!(matches!(parse_v(&v), Err(ManifestError::Json(_))));
    }

    #[test]
    fn duplicate_key_rejected() {
        let (v, _) = good();
        let s = v.to_string();
        let dup = s.replacen('{', r#"{"pause":true,"#, 1);
        assert_eq!(parse(dup.as_bytes(), &test_guard()), Err(ManifestError::DuplicateKey("pause".into())));
        let dup2 = s.replacen('{', r#"{"rollout_percent":0,"#, 1);
        assert_eq!(parse(dup2.as_bytes(), &test_guard()), Err(ManifestError::DuplicateKey("rollout_percent".into())));
    }

    #[test]
    fn size_cap_on_manifest() {
        let big = vec![b' '; MAX_MANIFEST_BYTES + 1];
        assert_eq!(parse(&big, &test_guard()), Err(ManifestError::TooLarge));
    }

    #[test]
    fn garbage_and_bom_and_trailing_rejected() {
        assert!(matches!(parse(b"", &test_guard()), Err(ManifestError::Json(_))));
        assert!(matches!(parse(b"[]", &test_guard()), Err(ManifestError::Json(_))));
        assert!(matches!(parse(b"\xEF\xBB\xBF{}", &test_guard()), Err(ManifestError::Json(_))));
        let (v, _) = good();
        let s = format!("{} x", v);
        assert!(matches!(parse(s.as_bytes(), &test_guard()), Err(ManifestError::Json(_))));
    }

    #[test]
    fn schema_must_be_one() {
        let (mut v, _) = good();
        v["schema"] = 2.into();
        assert_eq!(parse_v(&v), Err(ManifestError::Schema(2)));
    }

    #[test]
    fn bad_versions() {
        for bad in ["1.2", "v1.2.3", "1.2.3+build", "", "a.b.c"] {
            let (mut v, _) = good();
            v["version"] = bad.into();
            assert_eq!(parse_v(&v), Err(ManifestError::BadVersion("version")), "{bad}");
        }
        let (mut v, _) = good();
        v["min_safe_version"] = "x".into();
        assert_eq!(parse_v(&v), Err(ManifestError::BadVersion("min_safe_version")));
        let (mut v, _) = good();
        v["min_safe_version"] = "1.2.4".into();
        assert_eq!(parse_v(&v), Err(ManifestError::MinSafeAboveVersion));
    }

    #[test]
    fn url_rules() {
        let (mut v, _) = good();
        v["urls"] = serde_json::json!([]);
        assert_eq!(parse_v(&v), Err(ManifestError::UrlCount));
        v["urls"] = serde_json::Value::Array(vec!["https://updates.test.example/a".into(); 5]);
        assert_eq!(parse_v(&v), Err(ManifestError::UrlCount));
        v["urls"] = serde_json::json!(["http://updates.test.example/a"]);
        assert_eq!(parse_v(&v), Err(ManifestError::NotHttps));
        v["urls"] = serde_json::json!(["ftp://updates.test.example/a"]);
        assert_eq!(parse_v(&v), Err(ManifestError::NotHttps));
        v["urls"] = serde_json::json!(["https://evil.example/a"]);
        assert!(matches!(parse_v(&v), Err(ManifestError::Netguard(_))));
        v["urls"] = serde_json::json!(["https://updates.test.example@evil.example/a"]);
        assert!(matches!(parse_v(&v), Err(ManifestError::Netguard(_))));
        v["urls"] = serde_json::json!(["https://updates.test.example/ok", "https://evil.example/a"]);
        assert!(matches!(parse_v(&v), Err(ManifestError::Netguard(_))), "one bad URL rejects all");
    }

    #[test]
    fn placeholder_update_host_is_refused_by_the_real_declaration() {
        let (v, _) = good();
        // NetguardPolicy uses the embedded declaration, where the update host is `TBD-update-host`.
        let r = parse(v.to_string().as_bytes(), &crate::policy::NetguardPolicy);
        assert!(matches!(r, Err(ManifestError::Netguard(_))));
    }

    #[test]
    fn hash_size_signature_rollout_rules() {
        let (v0, _) = good();
        for bad in ["", "abc", &"A".repeat(64), &"g".repeat(64), &"a".repeat(65)] {
            let mut v = v0.clone();
            v["sha256"] = bad.into();
            assert_eq!(parse_v(&v), Err(ManifestError::BadSha256), "{bad}");
        }
        for bad in [0u64, MAX_INSTALLER_BYTES + 1] {
            let mut v = v0.clone();
            v["size"] = bad.into();
            assert_eq!(parse_v(&v), Err(ManifestError::BadSize));
        }
        let mut v = v0.clone();
        v["size"] = (-5).into();
        assert!(matches!(parse_v(&v), Err(ManifestError::Json(_))));
        for bad in ["", "not a signature", &"A".repeat(MAX_SIGNATURE_BYTES + 1)] {
            let mut v = v0.clone();
            v["signature"] = bad.into();
            assert_eq!(parse_v(&v), Err(ManifestError::BadSignature));
        }
        for bad in [101u64, 1000, u64::MAX] {
            let mut v = v0.clone();
            v["rollout_percent"] = bad.into();
            assert_eq!(parse_v(&v), Err(ManifestError::BadRollout));
        }
        for ok in [0u64, 1, 99, 100] {
            let mut v = v0.clone();
            v["rollout_percent"] = ok.into();
            assert_eq!(parse_v(&v).unwrap().rollout_percent as u64, ok);
        }
    }

    #[test]
    fn channel_must_be_known() {
        let (mut v, _) = good();
        v["channel"] = "nightly".into();
        assert!(matches!(parse_v(&v), Err(ManifestError::Json(_))));
        v["channel"] = "beta".into();
        assert_eq!(parse_v(&v).unwrap().channel, Channel::Beta);
    }
}
