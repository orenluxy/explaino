//! Real adapters of the engine traits and the app ports. All of them compile and run on Linux.
//!
//! KEY NAMES (verified against `secrets` and `providers::openrouter_auth`, 05/12/2026):
//! - `secrets::SecretKey::new(provider, purpose)` only checks the purpose shape (`a-z 0-9 _ -`);
//!   it does not fix any name. `providers` never reads the secret store: it receives the key as
//!   a `Secret` from the caller. So the purpose names are OURS, set here and read by the engine.
//! - `openrouter_auth::exchange` returns the API key OpenRouter issues. We store it under
//!   `"oauth_token"`; a key the user types goes under `"api_key"`. The engine reads `"api_key"`
//!   first, then `"oauth_token"` (see `engine::Engine::read_key`), so both routes work and the
//!   settings screen can tell "has a typed key" (`has_key`) from "signed in" (`signed_in`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capture::redact::{redact_text, RedactOptions};
use contracts::{ProviderError, ProviderId, Rect, Settings};
use engine::traits::{
    Captured, ConversationRecord, History, ProviderFactory, ProviderHandle, Redactor, SettingsStore, StoreFault,
};
use providers::anthropic::Anthropic;
use providers::gemini::Gemini;
use providers::openai_compat::{Flavor, OpenAiCompat};
use providers::{ChatRequest, HttpTransport, RequestFlags, Secret, UreqTransport};
use secrets::{SecretKey, SecretStore, SecretString};

use crate::ports::{KeyTester, OpenRouterSignIn, SignInError, UrlOpener};

pub const PURPOSE_API_KEY: &str = "api_key";
pub const PURPOSE_OAUTH: &str = "oauth_token";

pub fn secret_key(provider: ProviderId, purpose: &str) -> Option<SecretKey> {
    SecretKey::new(provider, purpose).ok()
}

/// True when a non-empty secret exists. A store error counts as "no" (the UI shows no key).
pub fn has_secret(store: &dyn SecretStore, provider: ProviderId, purpose: &str) -> bool {
    secret_key(provider, purpose)
        .and_then(|k| store.get(&k).ok().flatten())
        .is_some_and(|v| !v.is_empty())
}

/// The key the engine would use: `api_key`, then `oauth_token`.
pub fn read_key(store: &dyn SecretStore, provider: ProviderId) -> Option<SecretString> {
    for purpose in [PURPOSE_API_KEY, PURPOSE_OAUTH] {
        let Some(k) = secret_key(provider, purpose) else { continue };
        if let Ok(Some(v)) = store.get(&k) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

// ------------------------------------------------------------------ settings

/// `engine::SettingsStore` over `crates/settings`.
pub struct FileSettingsStore {
    dir: PathBuf,
}

impl FileSettingsStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl SettingsStore for FileSettingsStore {
    fn load(&self) -> Result<Settings, StoreFault> {
        settings::load(&self.dir).map(|l| l.settings).map_err(|_| StoreFault)
    }
}

// ------------------------------------------------------------------ history

/// `engine::History` over `crates/history`. The engine calls it only when the mode is
/// `Encrypted`, so the store is always built in that mode.
pub struct HistoryAdapter {
    store: history::HistoryStore,
}

impl HistoryAdapter {
    pub fn new(data_dir: &Path, cipher: Arc<dyn history::Cipher>) -> Self {
        Self { store: history::HistoryStore::new(contracts::HistoryMode::Encrypted, data_dir, cipher) }
    }
}

impl History for HistoryAdapter {
    fn save(&self, record: ConversationRecord) -> Result<(), StoreFault> {
        let new = history::NewConversation::new(record.provider, record.language, record.level, record.turns);
        self.store.save(new).map(|_| ()).map_err(|_| StoreFault)
    }
}

// ------------------------------------------------------------------ redaction

/// `engine::Redactor` over `capture::redact` (S2). TEXT only.
///
/// PIXEL ORDERING CONTRACT (PLAN 4 / T7 follow-up): redaction of pixels must run on the RAW
/// buffer BEFORE the downscale and the PNG encode. By the time the engine calls a `Redactor`
/// the screenshot is already an encoded, downscaled PNG, so this adapter cannot redact pixels.
/// The `Capturer` adapter must do it itself with [`crate::pixels::prepare_image`], which orders
/// the steps: black-out of blocked windows, then redaction rectangles, then downscale + encode.
#[derive(Default)]
pub struct RedactorAdapter {
    pub emails: bool,
}

impl Redactor for RedactorAdapter {
    fn redact(&self, mut captured: Captured, _blocked_rects: &[Rect]) -> Captured {
        if let Some(text) = captured.bundle.text.take() {
            let out = redact_text(&text, &RedactOptions { emails: self.emails });
            captured.bundle.text = Some(out.text);
        }
        captured
    }
}

// ------------------------------------------------------------------ providers

/// UNVERIFIED model ids (no source in the repo names them). One place to change; the owner or
/// the eval bench (T17) decides. Chosen as small vision-capable models.
pub fn default_model(id: ProviderId) -> &'static str {
    match id {
        ProviderId::Anthropic => "claude-sonnet-4-5",
        ProviderId::OpenAI => "gpt-4o-mini",
        ProviderId::Google => "gemini-2.5-flash",
        ProviderId::DeepSeek => "deepseek-flash",
        ProviderId::OpenRouter => "anthropic/claude-sonnet-4.5",
        ProviderId::ChatGptSignIn => "",
    }
}

/// `engine::ProviderFactory` over `crates/providers`.
pub struct RealProviderFactory {
    transport: Arc<dyn HttpTransport>,
    tier: Mutex<Option<providers::privacy::GeminiTier>>,
}

impl RealProviderFactory {
    pub fn new() -> Self {
        Self::with_transport(Arc::new(UreqTransport::new()))
    }
    pub fn with_transport(transport: Arc<dyn HttpTransport>) -> Self {
        Self { transport, tier: Mutex::new(None) }
    }
    /// The user's answer for a Google key. No command stores it yet (see the report).
    pub fn set_gemini_tier(&self, t: Option<providers::privacy::GeminiTier>) {
        *self.tier.lock().unwrap_or_else(|p| p.into_inner()) = t;
    }
}

impl Default for RealProviderFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderFactory for RealProviderFactory {
    fn build(&self, id: ProviderId, key: &SecretString) -> Result<ProviderHandle, ProviderError> {
        let secret = Secret::new(key.expose());
        let t = self.transport.clone();
        let provider: Arc<dyn providers::Provider> = match id {
            ProviderId::Anthropic => Arc::new(Anthropic::new(secret, t)),
            ProviderId::Google => Arc::new(Gemini::new(secret, t)),
            ProviderId::OpenAI => Arc::new(OpenAiCompat::new(Flavor::OpenAI, secret, t)),
            ProviderId::DeepSeek => Arc::new(OpenAiCompat::new(Flavor::DeepSeek, secret, t)),
            ProviderId::OpenRouter => Arc::new(OpenAiCompat::new(Flavor::OpenRouter, secret, t)),
            ProviderId::ChatGptSignIn => return Err(ProviderError::Unsupported("chatgpt sign-in".into())),
        };
        Ok(ProviderHandle { provider, model: default_model(id).to_string() })
    }
    fn gemini_tier(&self) -> Option<providers::privacy::GeminiTier> {
        *self.tier.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// `KeyTester` over a `ProviderFactory`: one request of one token. The first event decides:
/// text or `Done` = the key works; an error event or a failed start = the mapped error.
pub struct ProviderKeyTester {
    factory: Arc<dyn ProviderFactory>,
}

impl ProviderKeyTester {
    pub fn new(factory: Arc<dyn ProviderFactory>) -> Self {
        Self { factory }
    }
}

impl KeyTester for ProviderKeyTester {
    fn test(&self, provider: ProviderId, key: &SecretString) -> Result<(), ProviderError> {
        let handle = self.factory.build(provider, key)?;
        let req = ChatRequest {
            model: handle.model.clone(),
            system: "Reply with the single word: ok".to_string(),
            turns: vec![contracts::Turn {
                role: contracts::Role::User,
                stage: contracts::Stage::One,
                text: "ping".to_string(),
            }],
            attachments: Vec::new(),
            max_tokens: 1,
            flags: RequestFlags::default(),
        };
        let mut stream = handle.provider.stream(&req)?;
        match stream.next() {
            Some(contracts::Event::Error { error }) => Err(error),
            Some(_) | None => Ok(()),
        }
    }
}

// ------------------------------------------------------------------ OpenRouter sign-in

/// The real OAuth flow: loopback listener, browser, code exchange.
pub struct BrowserSignIn {
    opener: Arc<dyn UrlOpener>,
    transport: Arc<dyn HttpTransport>,
    timeout: Duration,
}

impl BrowserSignIn {
    pub fn new(opener: Arc<dyn UrlOpener>) -> Self {
        Self {
            opener,
            transport: Arc::new(UreqTransport::new()),
            timeout: providers::openrouter_auth::CALLBACK_TIMEOUT,
        }
    }
    pub fn with_transport(mut self, t: Arc<dyn HttpTransport>) -> Self {
        self.transport = t;
        self
    }
}

impl OpenRouterSignIn for BrowserSignIn {
    fn sign_in(&self) -> Result<SecretString, SignInError> {
        use providers::openrouter_auth as auth;
        let session = auth::start().map_err(|_| SignInError::Failed)?;
        let url = session.authorize_url.clone();
        self.opener.open(&url).map_err(|_| SignInError::Failed)?;
        let cb = session.wait_for_callback(self.timeout).map_err(|e| match e {
            auth::AuthError::Cancelled => SignInError::Cancelled,
            auth::AuthError::Timeout => SignInError::Timeout,
            _ => SignInError::Failed,
        })?;
        let key = cb.exchange(self.transport.as_ref()).map_err(|_| SignInError::Failed)?;
        Ok(SecretString::new(key.expose()))
    }
}
