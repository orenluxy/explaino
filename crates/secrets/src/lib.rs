//! Secret store: trait, Windows Credential Manager backend, in-memory fake. Owner: T2.
//!
//! Rules (PLAN section 4 items 2, 3):
//! - API keys and tokens live ONLY in the secret store (Windows Credential Manager in the real app).
//! - A secret value is always wrapped in [`SecretString`]; its `Debug` and `Display` print `***`.
//! - No error type in this crate can carry a secret value.
//!
//! Backend choice: the `windows` crate (not `keyring`). `keyring` has no way to list entries, and
//! "delete everything" must find every entry of the app. `CredEnumerateW` does that directly.

#![cfg_attr(not(windows), forbid(unsafe_code))]

mod memory;
#[cfg(windows)]
mod windows_cm;

use std::fmt;

use contracts::ProviderId;
use thiserror::Error;
use zeroize::Zeroizing;

pub use memory::MemorySecretStore;
#[cfg(windows)]
pub use windows_cm::WindowsCredentialStore;

/// Every entry of this app starts with this prefix in the store's target name.
pub const APP_PREFIX: &str = "screen-explain";

const MAX_PURPOSE_LEN: usize = 64;

/// A secret value. Zeroed on drop. `Debug` and `Display` never show the value.
#[derive(Clone)]
pub struct SecretString(Zeroizing<String>);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The only way to read the value. Call it at the last moment (building a request header).
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(***)")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// Which secret: a provider plus a purpose such as `api_key` or `oauth_token`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretKey {
    provider: ProviderId,
    purpose: String,
}

impl SecretKey {
    /// `purpose` must be 1..=64 characters of `a-z 0-9 _ -`. That keeps target names unambiguous.
    pub fn new(provider: ProviderId, purpose: &str) -> Result<Self, SecretError> {
        let ok = !purpose.is_empty()
            && purpose.len() <= MAX_PURPOSE_LEN
            && purpose
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !ok {
            return Err(SecretError::InvalidKey);
        }
        Ok(Self { provider, purpose: purpose.to_owned() })
    }

    pub fn provider(&self) -> ProviderId {
        self.provider
    }

    pub fn purpose(&self) -> &str {
        &self.purpose
    }

    /// `screen-explain/<provider>/<purpose>`.
    pub fn target_name(&self) -> String {
        format!("{APP_PREFIX}/{}/{}", provider_name(self.provider), self.purpose)
    }

    /// Inverse of [`SecretKey::target_name`]. `None` for any name that is not ours or not well formed.
    pub fn from_target_name(name: &str) -> Option<Self> {
        let rest = name.strip_prefix(APP_PREFIX)?.strip_prefix('/')?;
        let (prov, purpose) = rest.split_once('/')?;
        let provider = provider_from_name(prov)?;
        Self::new(provider, purpose).ok()
    }
}

/// Exhaustive on purpose: a new `ProviderId` variant fails to compile here until it gets a name.
fn provider_name(p: ProviderId) -> &'static str {
    match p {
        ProviderId::Anthropic => "anthropic",
        ProviderId::OpenAI => "openai",
        ProviderId::Google => "google",
        ProviderId::DeepSeek => "deepseek",
        ProviderId::OpenRouter => "openrouter",
        ProviderId::ChatGptSignIn => "chatgpt_sign_in",
    }
}

fn provider_from_name(s: &str) -> Option<ProviderId> {
    const ALL: [ProviderId; 6] = [
        ProviderId::Anthropic,
        ProviderId::OpenAI,
        ProviderId::Google,
        ProviderId::DeepSeek,
        ProviderId::OpenRouter,
        ProviderId::ChatGptSignIn,
    ];
    ALL.into_iter().find(|p| provider_name(*p) == s)
}

/// Errors never contain a secret value, a key name from user input, or captured content.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SecretError {
    #[error("invalid secret key: purpose must be 1-64 characters of a-z, 0-9, _ or -")]
    InvalidKey,
    #[error("secret value is empty")]
    EmptyValue,
    #[error("secret value is too large for the store")]
    ValueTooLarge,
    /// `code` is the OS error code (Windows: HRESULT). It says nothing about the value.
    #[error("secret store failed (code {code:#010x})")]
    Backend { code: u32 },
}

pub trait SecretStore: Send + Sync {
    /// Create or overwrite.
    fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretError>;
    /// `Ok(None)` when there is no such entry.
    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError>;
    /// Deleting a missing entry is `Ok(())`.
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError>;
    /// Every well-formed entry this app owns. Values are not returned.
    fn list_keys_for_app(&self) -> Result<Vec<SecretKey>, SecretError>;
    /// Remove every entry whose name starts with [`APP_PREFIX`], including malformed ones.
    /// Returns how many were removed. Used by "delete everything".
    fn delete_all_for_app(&self) -> Result<usize, SecretError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sk-test-SUPERSECRET-1234567890";

    fn key(purpose: &str) -> SecretKey {
        SecretKey::new(ProviderId::OpenAI, purpose).unwrap()
    }

    #[test]
    fn formatting_a_secret_never_prints_it() {
        let s = SecretString::new(SECRET);
        for out in [
            format!("{s}"),
            format!("{s:?}"),
            format!("{s:#?}"),
            format!("{s:>40}"),
            s.to_string(),
        ] {
            assert!(!out.contains(SECRET), "leaked in: {out}");
            assert!(!out.contains("SUPERSECRET"), "leaked in: {out}");
            assert!(out.contains("***"));
        }
        assert_eq!(s.expose(), SECRET);
    }

    #[test]
    fn secret_inside_a_debug_struct_stays_hidden() {
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Holder {
            k: SecretString,
        }
        let out = format!("{:?}", Holder { k: SecretString::new(SECRET) });
        assert!(!out.contains("SUPERSECRET"));
    }

    #[test]
    fn errors_never_contain_the_secret() {
        let store = MemorySecretStore::new();
        let bad = SecretKey::new(ProviderId::OpenAI, SECRET); // secret passed as purpose by mistake
        let mut texts = vec![];
        if let Err(e) = bad {
            texts.push(format!("{e}"));
            texts.push(format!("{e:?}"));
        }
        let empty = store.set(&key("api_key"), &SecretString::new("")).unwrap_err();
        texts.push(format!("{empty}"));
        texts.push(format!("{empty:?}"));
        for e in [
            SecretError::InvalidKey,
            SecretError::EmptyValue,
            SecretError::ValueTooLarge,
            SecretError::Backend { code: 0x8007_0490 },
        ] {
            texts.push(format!("{e}"));
            texts.push(format!("{e:?}"));
        }
        assert!(texts.len() >= 10);
        for t in texts {
            assert!(!t.contains("SUPERSECRET"), "leaked in: {t}");
        }
    }

    #[test]
    fn key_validation() {
        assert!(SecretKey::new(ProviderId::Google, "api_key").is_ok());
        assert!(SecretKey::new(ProviderId::Google, "oauth-token2").is_ok());
        for bad in ["", "A", "a/b", "a b", "a\0b", "é", &"x".repeat(65)] {
            assert_eq!(SecretKey::new(ProviderId::Google, bad), Err(SecretError::InvalidKey), "{bad:?}");
        }
    }

    #[test]
    fn target_name_round_trip_for_every_provider() {
        for p in [
            ProviderId::Anthropic,
            ProviderId::OpenAI,
            ProviderId::Google,
            ProviderId::DeepSeek,
            ProviderId::OpenRouter,
            ProviderId::ChatGptSignIn,
        ] {
            let k = SecretKey::new(p, "api_key").unwrap();
            assert!(k.target_name().starts_with("screen-explain/"));
            assert_eq!(SecretKey::from_target_name(&k.target_name()), Some(k));
        }
        assert_eq!(SecretKey::from_target_name("other-app/openai/api_key"), None);
        assert_eq!(SecretKey::from_target_name("screen-explain/nobody/api_key"), None);
        assert_eq!(SecretKey::from_target_name("screen-explain/openai"), None);
        assert_eq!(SecretKey::from_target_name("screen-explainer/openai/api_key"), None);
    }

    #[test]
    fn provider_names_are_unique() {
        let mut names: Vec<&str> = vec![];
        for p in [
            ProviderId::Anthropic,
            ProviderId::OpenAI,
            ProviderId::Google,
            ProviderId::DeepSeek,
            ProviderId::OpenRouter,
            ProviderId::ChatGptSignIn,
        ] {
            names.push(provider_name(p));
        }
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n);
    }
}
