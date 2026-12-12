//! The engine talks to the rest of the app only through these traits.
//! Real implementations come from other crates and from the app glue; tests use `fakes`.

use std::sync::Arc;

use capture::blocklist::{WindowInfo, WindowInfoWithRect};
use contracts::{Attachment, CaptureBundle, HistoryMode, Level, ProviderError, ProviderId, Rect, Settings, Turn};
use providers::privacy::GeminiTier;
use providers::Provider;
use secrets::SecretString;

/// Why a capture step failed. No text: a fault never carries window content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFault {
    /// The foreground window or the screen could not be read.
    Unavailable,
    /// Reading started and failed.
    Failed,
}

/// What one capture returns: facts, selected text and the bytes of every attachment.
/// `bundle.attachments` is rebuilt by the engine from `attachments`, so a capturer may leave it empty.
pub struct Captured {
    pub bundle: CaptureBundle,
    pub attachments: Vec<Attachment>,
}

/// Input of the capture call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    /// The window the blocklist just allowed. A capturer MUST refuse (`CaptureFault::Unavailable`)
    /// when the foreground window at read time differs (the check-to-capture gap).
    pub expected_window: WindowInfo,
    /// A marked region (PLAN 21). `None` = the foreground window.
    pub region: Option<Rect>,
    /// Rectangles of windows the blocklist blocks. The capturer must black them out.
    pub blocked_rects: Vec<Rect>,
}

pub trait Capturer: Send + Sync {
    /// Facts about the foreground window. Reads no pixels and no text.
    fn active_window(&self) -> Result<WindowInfo, CaptureFault>;
    /// Every visible window with its rectangle, for `Blocklist::blocked_rects`. Reads no pixels.
    fn frame(&self) -> Result<Vec<WindowInfoWithRect>, CaptureFault>;
    /// Read text and pixels. The engine calls this ONLY after the blocklist allowed the window.
    fn capture(&self, req: &CaptureRequest) -> Result<Captured, CaptureFault>;
}

/// Best-effort redaction hook (PLAN 4 item 4). Runs only when `settings.redaction` is on.
/// Never runs on files the user dropped.
pub trait Redactor: Send + Sync {
    fn redact(&self, captured: Captured, blocked_rects: &[Rect]) -> Captured;
}

/// Redactor that changes nothing (default until S2 is wired in).
pub struct NoRedaction;

impl Redactor for NoRedaction {
    fn redact(&self, captured: Captured, _blocked_rects: &[Rect]) -> Captured {
        captured
    }
}

/// A store (settings file, history) failed. Carries no detail, so it cannot carry content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreFault;

pub trait SettingsStore: Send + Sync {
    /// Current settings. `Err` = the file could not be read; the engine then refuses to send.
    fn load(&self) -> Result<Settings, StoreFault>;
}

/// A provider ready to stream, with the model id to ask for.
pub struct ProviderHandle {
    pub provider: Arc<dyn Provider>,
    pub model: String,
}

/// Builds an adapter for the chosen provider. The key is handed over for the build only.
pub trait ProviderFactory: Send + Sync {
    fn build(&self, id: ProviderId, key: &SecretString) -> Result<ProviderHandle, ProviderError>;
    /// The user's answer for a Google key (paid or free). `None` = unknown, treated as free.
    fn gemini_tier(&self) -> Option<GeminiTier> {
        None
    }
}

/// What the engine hands to history at the end of a conversation. Never the screenshot, never the
/// selected text.
#[derive(Clone, PartialEq, Eq)]
pub struct ConversationRecord {
    pub provider: ProviderId,
    pub language: String,
    pub level: Level,
    pub turns: Vec<Turn>,
}

impl std::fmt::Debug for ConversationRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationRecord").field("turn_count", &self.turns.len()).finish()
    }
}

pub trait History: Send + Sync {
    /// Called only when `history_mode` is `Encrypted`.
    fn save(&self, record: ConversationRecord) -> Result<(), StoreFault>;
}

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// Real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// Where engine updates go (the app glue forwards them to the popup).
pub trait EventSink: Send + Sync {
    fn emit(&self, update: crate::Update);
}

/// True when the mode persists conversations.
pub fn persists(mode: HistoryMode) -> bool {
    matches!(mode, HistoryMode::Encrypted)
}
