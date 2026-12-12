//! Test-only helpers: a minisign signer with a fixed seed (the real key never appears here),
//! a test netguard declaration, and manifest builders.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use blake2::{Blake2b512, Digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use netguard::{Channel, Declaration, Guard};

pub const TEST_HOST: &str = "updates.test.example";

pub struct TestKey {
    sk: Ed25519KeyPair,
    pub key_id: [u8; 8],
}

impl TestKey {
    pub fn new(seed_byte: u8) -> TestKey {
        TestKey { sk: Ed25519KeyPair::from_seed_unchecked(&[seed_byte; 32]).expect("seed"), key_id: [seed_byte; 8] }
    }

    /// The one-line base64 public key, as in a `.pub` file's second line.
    pub fn public_text(&self) -> String {
        let mut raw = b"Ed".to_vec();
        raw.extend_from_slice(&self.key_id);
        raw.extend_from_slice(self.sk.public_key().as_ref());
        B64.encode(raw)
    }

    /// A full minisign signature file (prehashed `ED`), like `minisign -S` writes.
    pub fn sign(&self, msg: &[u8], trusted_comment: &str) -> String {
        let digest = Blake2b512::digest(msg);
        let sig = self.sk.sign(&digest).as_ref().to_vec();
        let mut head = b"ED".to_vec();
        head.extend_from_slice(&self.key_id);
        head.extend_from_slice(&sig);
        let mut global_msg = sig.clone();
        global_msg.extend_from_slice(trusted_comment.as_bytes());
        let global = self.sk.sign(&global_msg).as_ref().to_vec();
        format!(
            "untrusted comment: signature from test key\n{}\ntrusted comment: {}\n{}\n",
            B64.encode(head),
            trusted_comment,
            B64.encode(global)
        )
    }
}

/// A guard that allows only `TEST_HOST` over https, direct channel.
pub fn test_guard() -> Guard {
    let json = format!(
        r#"{{
  "version": 1,
  "entries": [{{
    "id": "update-check", "host": "{TEST_HOST}", "placeholder": false, "provider": null, "channel": "direct",
    "host_verified": false,
    "purpose": {{"he": "בדיקה", "en": "test"}}, "data_sent": {{"he": "בדיקה", "en": "test"}},
    "when": {{"he": "בדיקה", "en": "test"}}, "how_to_switch_off": {{"he": "בדיקה", "en": "test"}}
  }}]
}}"#
    );
    let d = Declaration::parse(&json).expect("test declaration");
    Guard::new(d, Channel::Direct)
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Everything needed to build one signed manifest and installer.
pub struct Release {
    pub channel: &'static str,
    pub version: String,
    pub min_safe: String,
    pub signed_at: u64,
    pub pause: bool,
    pub rollout: u64,
    pub installer: Vec<u8>,
}

impl Release {
    pub fn new(version: &str) -> Release {
        Release {
            channel: "stable",
            version: version.into(),
            min_safe: "0.0.0".into(),
            signed_at: 1_000_000,
            pause: false,
            rollout: 100,
            installer: (0..5000u32).map(|i| (i % 251) as u8).collect(),
        }
    }

    pub fn installer_comment(&self) -> String {
        format!("kind=installer version={} sha256={}", self.version, sha256_hex(&self.installer))
    }

    pub fn manifest_comment(&self) -> String {
        format!("kind=manifest channel={} version={} signed_at={}", self.channel, self.version, self.signed_at)
    }

    pub fn installer_sig(&self, key: &TestKey) -> String {
        key.sign(&self.installer, &self.installer_comment())
    }

    pub fn manifest_json(&self, key: &TestKey) -> String {
        let sig = self.installer_sig(key);
        serde_json::json!({
            "schema": 1,
            "channel": self.channel,
            "version": self.version,
            "urls": [format!("https://{TEST_HOST}/dl/{}/installer.exe", self.version)],
            "sha256": sha256_hex(&self.installer),
            "size": self.installer.len(),
            "signature": sig,
            "signed_at": self.signed_at,
            "pause": self.pause,
            "min_safe_version": self.min_safe,
            "rollout_percent": self.rollout,
        })
        .to_string()
    }

    pub fn manifest_sig(&self, key: &TestKey, manifest: &str) -> String {
        key.sign(manifest.as_bytes(), &self.manifest_comment())
    }
}
