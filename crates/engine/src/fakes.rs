//! Test doubles for every engine trait. Used by this crate's tests and by the app glue tests (T16).
//! They record calls so a test can assert that something was NOT called.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use capture::blocklist::{WindowInfo, WindowInfoWithRect};
use contracts::{Attachment, AttachmentKind, AttachmentOrigin, CaptureBundle, Event, ProviderError, ProviderId, Settings};
use providers::{ChatRequest, EventStream, Provider};
use secrets::SecretString;

use crate::engine::Update;
use crate::traits::*;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// ------------------------------------------------------------------ capturer

pub struct FakeCapturer {
    pub window: Mutex<WindowInfo>,
    pub frame: Mutex<Vec<WindowInfoWithRect>>,
    pub text: Mutex<Option<String>>,
    pub screenshot: Mutex<Vec<u8>>,
    pub capture_calls: AtomicUsize,
    pub window_calls: AtomicUsize,
    /// Runs inside `capture` (a test cancels the engine from here).
    pub on_capture: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    pub fail_capture: Mutex<bool>,
    /// After the next `frame()` call the foreground window becomes this one (a window switch
    /// between the blocklist check and the capture).
    pub switch_after_frame: Mutex<Option<WindowInfo>>,
}

impl FakeCapturer {
    pub fn new() -> Self {
        Self {
            window: Mutex::new(WindowInfo { process_name: "notepad.exe".into(), title: "Notes".into(), url: None }),
            frame: Mutex::new(Vec::new()),
            text: Mutex::new(Some("selected words".into())),
            screenshot: Mutex::new(vec![7u8; 64]),
            capture_calls: AtomicUsize::new(0),
            window_calls: AtomicUsize::new(0),
            on_capture: Mutex::new(None),
            fail_capture: Mutex::new(false),
            switch_after_frame: Mutex::new(None),
        }
    }
    pub fn set_window(&self, process: &str, title: &str, url: Option<&str>) {
        *lock(&self.window) = WindowInfo { process_name: process.into(), title: title.into(), url: url.map(String::from) };
    }
    pub fn captures(&self) -> usize {
        self.capture_calls.load(Ordering::SeqCst)
    }
}

impl Default for FakeCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl Capturer for FakeCapturer {
    fn active_window(&self) -> Result<WindowInfo, CaptureFault> {
        self.window_calls.fetch_add(1, Ordering::SeqCst);
        Ok(lock(&self.window).clone())
    }
    fn frame(&self) -> Result<Vec<WindowInfoWithRect>, CaptureFault> {
        let out = lock(&self.frame).clone();
        if let Some(w) = lock(&self.switch_after_frame).take() {
            *lock(&self.window) = w;
        }
        Ok(out)
    }
    fn capture(&self, req: &CaptureRequest) -> Result<Captured, CaptureFault> {
        self.capture_calls.fetch_add(1, Ordering::SeqCst);
        if *lock(&self.window) != req.expected_window {
            return Err(CaptureFault::Unavailable);
        }
        if let Some(f) = lock(&self.on_capture).as_ref() {
            f();
        }
        if *lock(&self.fail_capture) {
            return Err(CaptureFault::Failed);
        }
        let w = lock(&self.window).clone();
        let shot = Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, lock(&self.screenshot).clone());
        Ok(Captured {
            bundle: CaptureBundle {
                text: lock(&self.text).clone(),
                window_title: w.title,
                process_name: w.process_name,
                url: w.url,
                attachments: Vec::new(),
            },
            attachments: vec![shot],
        })
    }
}

// ------------------------------------------------------------------ settings

pub struct FakeSettings(pub Mutex<Result<Settings, StoreFault>>);

impl FakeSettings {
    pub fn new(s: Settings) -> Self {
        Self(Mutex::new(Ok(s)))
    }
    pub fn update(&self, f: impl FnOnce(&mut Settings)) {
        if let Ok(s) = lock(&self.0).as_mut() {
            f(s);
        }
    }
}

impl SettingsStore for FakeSettings {
    fn load(&self) -> Result<Settings, StoreFault> {
        lock(&self.0).clone()
    }
}

// ------------------------------------------------------------------ provider

/// What one provider call does.
pub enum Script {
    /// Fail before any event.
    Fail(ProviderError),
    /// Stream these events.
    Events(Vec<Event>),
    /// Stream these events but call the hook after each one is read (index of the event).
    EventsWithHook(Vec<Event>, Arc<dyn Fn(usize) + Send + Sync>),
}

/// Scripted provider plus factory. Each `stream` call takes the next script; with none left it
/// streams one delta and `Done`.
pub struct FakeProviders {
    pub scripts: Mutex<VecDeque<Script>>,
    pub requests: Mutex<Vec<ChatRequest>>,
    pub stream_calls: AtomicUsize,
    pub build_calls: AtomicUsize,
    pub streams_dropped: Arc<AtomicUsize>,
    pub tier: Mutex<Option<providers::privacy::GeminiTier>>,
}

impl FakeProviders {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            scripts: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            stream_calls: AtomicUsize::new(0),
            build_calls: AtomicUsize::new(0),
            streams_dropped: Arc::new(AtomicUsize::new(0)),
            tier: Mutex::new(None),
        })
    }
    pub fn push(&self, s: Script) {
        lock(&self.scripts).push_back(s);
    }
    pub fn calls(&self) -> usize {
        self.stream_calls.load(Ordering::SeqCst)
    }
    pub fn request(&self, i: usize) -> ChatRequest {
        lock(&self.requests)[i].clone()
    }
}

struct FakeProvider(Arc<FakeProviders>);

struct ScriptedStream {
    events: VecDeque<Event>,
    index: usize,
    hook: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    dropped: Arc<AtomicUsize>,
}

impl Iterator for ScriptedStream {
    type Item = Event;
    fn next(&mut self) -> Option<Event> {
        let ev = self.events.pop_front()?;
        let i = self.index;
        self.index += 1;
        if let Some(h) = &self.hook {
            h(i);
        }
        Some(ev)
    }
}

impl Drop for ScriptedStream {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl Provider for FakeProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Anthropic
    }
    fn stream(&self, req: &ChatRequest) -> Result<EventStream, ProviderError> {
        self.0.stream_calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.0.requests).push(req.clone());
        let script = lock(&self.0.scripts).pop_front();
        let (events, hook) = match script {
            Some(Script::Fail(e)) => return Err(e),
            Some(Script::Events(e)) => (e, None),
            Some(Script::EventsWithHook(e, h)) => (e, Some(h)),
            None => (vec![Event::Delta { text: "ok".into() }, Event::Done], None),
        };
        Ok(Box::new(ScriptedStream {
            events: events.into(),
            index: 0,
            hook,
            dropped: self.0.streams_dropped.clone(),
        }))
    }
}

impl ProviderFactory for Arc<FakeProviders> {
    fn build(&self, _id: ProviderId, _key: &SecretString) -> Result<ProviderHandle, ProviderError> {
        self.build_calls.fetch_add(1, Ordering::SeqCst);
        Ok(ProviderHandle { provider: Arc::new(FakeProvider(self.clone())), model: "fake-model".into() })
    }
    fn gemini_tier(&self) -> Option<providers::privacy::GeminiTier> {
        *lock(&self.tier)
    }
}

/// Delta events that spell `words`, then `Done`.
pub fn answer(words: &[&str]) -> Script {
    let mut v: Vec<Event> = words.iter().map(|w| Event::Delta { text: (*w).to_string() }).collect();
    v.push(Event::Done);
    Script::Events(v)
}

// ------------------------------------------------------------------ history

#[derive(Default)]
pub struct FakeHistory {
    pub saved: Mutex<Vec<ConversationRecord>>,
    pub fail: Mutex<bool>,
}

impl History for FakeHistory {
    fn save(&self, record: ConversationRecord) -> Result<(), StoreFault> {
        if *lock(&self.fail) {
            return Err(StoreFault);
        }
        lock(&self.saved).push(record);
        Ok(())
    }
}

// --------------------------------------------------------------------- clock

#[derive(Default)]
pub struct FakeClock(pub AtomicUsize);

impl FakeClock {
    pub fn advance_ms(&self, ms: u64) {
        self.0.fetch_add(ms as usize, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst) as u64
    }
}

// ---------------------------------------------------------------------- sink

pub type UpdateHook = Arc<dyn Fn(&Update) + Send + Sync>;

#[derive(Default)]
pub struct RecordingSink {
    pub updates: Mutex<Vec<Update>>,
    /// Runs on every update before it is stored (a test cancels the engine from here).
    pub hook: Mutex<Option<UpdateHook>>,
}

impl RecordingSink {
    pub fn all(&self) -> Vec<Update> {
        lock(&self.updates).clone()
    }
    pub fn clear(&self) {
        lock(&self.updates).clear();
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, update: Update) {
        let hook = lock(&self.hook).clone();
        if let Some(h) = hook {
            h(&update);
        }
        lock(&self.updates).push(update);
    }
}

// ------------------------------------------------------------------ assembly

/// A fully faked engine with handles to every fake.
pub struct Rig {
    pub engine: Arc<crate::Engine>,
    pub capturer: Arc<FakeCapturer>,
    pub settings: Arc<FakeSettings>,
    pub secrets: Arc<secrets::MemorySecretStore>,
    pub providers: Arc<FakeProviders>,
    pub history: Arc<FakeHistory>,
    pub clock: Arc<FakeClock>,
    pub sink: Arc<RecordingSink>,
}

impl Rig {
    /// Provider Anthropic with a key, defaults otherwise (preview off, history off).
    pub fn new() -> Self {
        use secrets::{SecretKey, SecretStore};
        let s = Settings { provider: Some(ProviderId::Anthropic), ..Settings::default() };
        let capturer = Arc::new(FakeCapturer::new());
        let settings = Arc::new(FakeSettings::new(s));
        let secrets = Arc::new(secrets::MemorySecretStore::new());
        secrets
            .set(&SecretKey::new(ProviderId::Anthropic, "api_key").unwrap(), &SecretString::new("sk-test-key"))
            .unwrap();
        let providers = FakeProviders::new();
        let history = Arc::new(FakeHistory::default());
        let clock = Arc::new(FakeClock::default());
        let sink = Arc::new(RecordingSink::default());
        let engine = Arc::new(crate::Engine::new(crate::Deps {
            capturer: capturer.clone(),
            redactor: Arc::new(NoRedaction),
            settings: settings.clone(),
            secrets: secrets.clone(),
            providers: Arc::new(providers.clone()),
            history: history.clone(),
            clock: clock.clone(),
            sink: sink.clone(),
        }));
        Rig { engine, capturer, settings, secrets, providers, history, clock, sink }
    }
}

impl Default for Rig {
    fn default() -> Self {
        Self::new()
    }
}
