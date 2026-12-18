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

use crate::ports::{KeyCheck, KeyTester, OpenRouterSignIn, SignInError, UrlOpener};
use crate::wire::{KeyTestError, KeyTestResult};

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

/// Model ids, one place to change; the eval bench (T17) tunes them. Small, fast, vision-capable models.
/// Checked 18/12/2026 (lane keyfix):
/// - Anthropic `claude-sonnet-5-5`: current Sonnet (Anthropic model table, 18/12/2026); the owner chose it as
///   the default, at medium effort (`providers::anthropic`). The old `claude-sonnet-4-5` was RETIRED on the
///   Claude API on 30/11/2026, so every request with it gets HTTP 404.
/// - OpenRouter `anthropic/claude-sonnet-5.5`: present in OpenRouter's public `GET /api/v1/models` (checked
///   18/12/2026; `anthropic/claude-sonnet-4.5` is still listed there, but its Anthropic upstream is retired).
/// - Google `gemini-3.6-flash`: listed as Stable on Google's model page (aistudio.google.com/docs/models,
///   read 18/12/2026). The old `gemini-3.5-flash` is NOT on that page (only `gemini-3.5-flash-lite` is).
///   Not called with a key: UNVERIFIED live.
/// - OpenAI `gpt-4o-mini`: still listed on OpenRouter as `openai/gpt-4o-mini`; old, kept, not re-checked.
/// - DeepSeek `deepseek-flash`: IS a real id: DeepSeek's pricing page lists `deepseek-flash` (served by
///   DeepSeek-V4.1-Flash-1214) and `deepseek-v4-pro`. Kept. Not called with a key.
///
/// A wrong id now shows as "model not available" in "Check key", never as "key rejected".
pub fn default_model(id: ProviderId) -> &'static str {
    match id {
        ProviderId::Anthropic => "claude-sonnet-5-5",
        ProviderId::OpenAI => "gpt-4o-mini",
        ProviderId::Google => "gemini-3.6-flash",
        ProviderId::DeepSeek => "deepseek-flash",
        ProviderId::OpenRouter => "anthropic/claude-sonnet-5.5",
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
///
/// Built with [`ProviderKeyTester::real`] (the app), each test gets its own transport tap, so the HTTP
/// status of THAT request is known (`test_detailed`). Built with [`ProviderKeyTester::new`] (tests with a
/// fake factory), there is no status.
pub struct ProviderKeyTester {
    factory: Arc<dyn ProviderFactory>,
    transport: Option<Arc<dyn HttpTransport>>,
}

impl ProviderKeyTester {
    pub fn new(factory: Arc<dyn ProviderFactory>) -> Self {
        Self { factory, transport: None }
    }
    /// The app's tester: real providers over the real transport, status recorded per request.
    pub fn real() -> Self {
        Self::with_transport(Arc::new(UreqTransport::new()))
    }
    /// Real providers over `transport`, status recorded per request.
    pub fn with_transport(transport: Arc<dyn HttpTransport>) -> Self {
        Self { factory: Arc::new(RealProviderFactory::with_transport(transport.clone())), transport: Some(transport) }
    }

    fn run(factory: &dyn ProviderFactory, provider: ProviderId, key: &SecretString) -> Result<(), ProviderError> {
        let handle = factory.build(provider, key)?;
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

impl KeyTester for ProviderKeyTester {
    fn test(&self, provider: ProviderId, key: &SecretString) -> Result<(), ProviderError> {
        self.test_detailed(provider, key).result
    }

    fn test_detailed(&self, provider: ProviderId, key: &SecretString) -> KeyCheck {
        let Some(inner) = &self.transport else {
            return KeyCheck { result: Self::run(self.factory.as_ref(), provider, key), http_status: None };
        };
        let tap = Arc::new(StatusTap { inner: inner.clone(), status: Mutex::new(None) });
        let factory = RealProviderFactory::with_transport(tap.clone());
        let result = Self::run(&factory, provider, key);
        let http_status = *tap.status.lock().unwrap_or_else(|p| p.into_inner());
        KeyCheck { result, http_status }
    }
}

/// True for the body of an HTTP 400 that says the MODEL does not exist ("Model Not Exist" at DeepSeek, "unknown
/// model" elsewhere). Such an answer is "model not available", like a 404, and not an unknown failure.
fn says_unknown_model(body: &[u8]) -> bool {
    let t = String::from_utf8_lossy(body).to_ascii_lowercase();
    t.contains("model") && ["not exist", "unknown", "not found", "invalid model", "does not exist"].iter().any(|p| t.contains(p))
}

/// Records the status of the one request that goes through it. Never a header; the body is read only on an
/// HTTP 400 (first 4 KB, to see whether the model is unknown), kept nowhere, and passed on unchanged.
struct StatusTap {
    inner: Arc<dyn HttpTransport>,
    status: Mutex<Option<u16>>,
}

impl HttpTransport for StatusTap {
    fn post(&self, req: providers::HttpRequest) -> Result<providers::HttpResponse, ProviderError> {
        let mut resp = self.inner.post(req)?;
        let mut status = resp.status;
        if status == 400 {
            use std::io::Read;
            let mut head = Vec::new();
            let _ = resp.body.by_ref().take(4096).read_to_end(&mut head);
            if says_unknown_model(&head) {
                status = 404; // the same class as "model not found"
            }
            resp.body = Box::new(std::io::Cursor::new(head).chain(std::mem::replace(&mut resp.body, Box::new(std::io::empty()))));
        }
        *self.status.lock().unwrap_or_else(|p| p.into_inner()) = Some(status);
        Ok(resp)
    }
}

/// A text that is not an API key of `provider`, found by its fixed prefix. `None` = looks fine or unknown.
/// Anthropic: `sk-ant-oat…` / `sk-ant-ort…` are Claude subscription sign-in tokens (Claude Code
/// `setup-token`), `sk-ant-admin…` is an Admin API key. The Messages API refuses all three with HTTP 401
/// when they are sent as `x-api-key`, which looks exactly like "the key is wrong".
pub fn key_kind_problem(provider: ProviderId, key: &str) -> Option<KeyTestError> {
    let k = key.trim();
    match provider {
        ProviderId::Anthropic if ["sk-ant-oat", "sk-ant-ort", "sk-ant-admin"].iter().any(|p| k.starts_with(p)) => {
            Some(KeyTestError::WrongKeyKind)
        }
        _ => None,
    }
}

/// The precise cause class of one key check. The HTTP status wins; without one, the error class decides.
/// Our own adapters write the texts matched here (`map_http_status`, Anthropic `error_from_type`).
pub fn classify_key_check(check: &KeyCheck) -> KeyTestResult {
    let e = match &check.result {
        Ok(()) => return KeyTestResult::ok(),
        Err(e) => e,
    };
    let by_status = match check.http_status {
        Some(401) => Some(KeyTestError::Auth),
        Some(402) => Some(KeyTestError::Billing),
        Some(403) => Some(KeyTestError::Permission),
        Some(404) => Some(KeyTestError::ModelUnavailable),
        Some(429) => Some(KeyTestError::RateLimited),
        Some(s) if (500..=599).contains(&s) => Some(KeyTestError::Server),
        _ => None,
    };
    let cls = by_status.unwrap_or(match e {
        ProviderError::Auth => KeyTestError::Auth,
        ProviderError::RateLimited { .. } => KeyTestError::RateLimited,
        ProviderError::Network(_) => KeyTestError::Network,
        ProviderError::Unsupported(_) => KeyTestError::Unsupported,
        ProviderError::Server { .. } => KeyTestError::Server,
        ProviderError::BadRequest(m) if m.contains("not_found_error") || m.contains("HTTP status 404") => {
            KeyTestError::ModelUnavailable
        }
        ProviderError::Other(m) if m.contains("402") => KeyTestError::Billing,
        _ => KeyTestError::Other,
    });
    KeyTestResult::fail(cls)
}

// ------------------------------------------------------------------ OpenRouter sign-in

/// The real OAuth flow: loopback listener, browser, code exchange.
pub struct BrowserSignIn {
    opener: Arc<dyn UrlOpener>,
    transport: Arc<dyn HttpTransport>,
    timeout: Duration,
    /// Cancel handle of the sign-in that is waiting for the browser (None when none runs).
    running: Mutex<Option<providers::openrouter_auth::CancelHandle>>,
}

impl BrowserSignIn {
    pub fn new(opener: Arc<dyn UrlOpener>) -> Self {
        Self {
            opener,
            transport: Arc::new(UreqTransport::new()),
            timeout: providers::openrouter_auth::CALLBACK_TIMEOUT,
            running: Mutex::new(None),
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
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(session.cancel_handle());
        let opened = self.opener.open(&url).map_err(|_| SignInError::Failed);
        let waited = opened.and_then(|()| {
            session.wait_for_callback(self.timeout).map_err(|e| match e {
                auth::AuthError::Cancelled => SignInError::Cancelled,
                auth::AuthError::Timeout => SignInError::Timeout,
                _ => SignInError::Failed,
            })
        });
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let cb = waited?;
        let key = cb.exchange(self.transport.as_ref()).map_err(|_| SignInError::Failed)?;
        Ok(SecretString::new(key.expose()))
    }
    fn cancel(&self) {
        if let Some(h) = self.running.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            h.cancel();
        }
    }
}
