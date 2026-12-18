//! Shared contract types for every crate and the UI bridge.
//!
//! FROZEN after the T0 merge. Changes go through the architect, not a builder.
//! Small and boring on purpose: plain data, serde-derived, no logic beyond tiny helpers.
//!
//! Wire rules: enums serialize as snake_case strings; `Level` ids are exactly
//! `grade1`, `highschool`, `university`, `professional` (PLAN 20.5).
//! Raw bytes never serialize (`Attachment::bytes` is `#[serde(skip)]`).

use serde::{Deserialize, Serialize};
use thiserror::Error;

// ---------------------------------------------------------------- geometry

/// Rectangle in physical pixels. `x`/`y` may be negative (monitors left of / above the primary).
/// Shape used by the blocklist `blocked_rects(frame)` API (PLAN 21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

// ------------------------------------------------------------- attachments

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Pdf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentOrigin {
    Screenshot,
    Region,
    File,
    Clipboard,
}

/// Metadata of an attachment: what the UI, history and logs may see. No bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub kind: AttachmentKind,
    pub mime: String,
    pub origin: AttachmentOrigin,
    pub bytes_len: usize,
}

/// An attachment with its bytes. The bytes live in memory only and are never serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: AttachmentKind,
    pub mime: String,
    pub origin: AttachmentOrigin,
    pub bytes_len: usize,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

impl Attachment {
    pub fn new(kind: AttachmentKind, mime: impl Into<String>, origin: AttachmentOrigin, bytes: Vec<u8>) -> Self {
        Self { kind, mime: mime.into(), origin, bytes_len: bytes.len(), bytes }
    }

    pub fn to_ref(&self) -> AttachmentRef {
        AttachmentRef { kind: self.kind, mime: self.mime.clone(), origin: self.origin, bytes_len: self.bytes_len }
    }
}

// ----------------------------------------------------------------- capture

/// What one trigger captured. Attachments are references only; bytes travel separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureBundle {
    /// Selected text, if any.
    pub text: Option<String>,
    pub window_title: String,
    pub process_name: String,
    pub url: Option<String>,
    pub attachments: Vec<AttachmentRef>,
}

// ------------------------------------------------------------ conversation

/// Depth stage of an explanation: one sentence, a bit more, full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    One,
    More,
    Full,
}

/// Stage the explanation starts at (settings "depth start").
pub type DepthStart = Stage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub role: Role,
    pub stage: Stage,
    pub text: String,
}

/// Explanation level. Serialized ids are fixed (PLAN 20.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    #[serde(rename = "grade1")]
    Grade1,
    #[serde(rename = "highschool")]
    HighSchool,
    #[serde(rename = "university")]
    University,
    #[serde(rename = "professional")]
    Professional,
}

impl Level {
    pub fn id(self) -> &'static str {
        match self {
            Level::Grade1 => "grade1",
            Level::HighSchool => "highschool",
            Level::University => "university",
            Level::Professional => "professional",
        }
    }
}

/// Explanation language. `Always` carries a code from `crates/prompt/data/languages.json` (PLAN 20.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageMode {
    Always(String),
    SameAsText,
    AskEachTime,
}

// --------------------------------------------------------------- providers

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderId {
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "openai")]
    OpenAI,
    #[serde(rename = "google")]
    Google,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "openrouter")]
    OpenRouter,
    /// Reserved: not implemented in v1.
    #[serde(rename = "chatgpt_sign_in")]
    ChatGptSignIn,
}

/// Provider failure. Messages must never contain keys, tokens or captured content.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderError {
    #[error("authentication failed")]
    Auth,
    #[error("rate limited")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("network error: {0}")]
    Network(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("not supported by this provider: {0}")]
    Unsupported(String),
    #[error("provider server error (status {status})")]
    Server { status: u16 },
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

/// Stream events from a provider to the engine and on to the popup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Delta { text: String },
    Done,
    Error { error: ProviderError },
}

// ---------------------------------------------------------------- blocklist

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockAction {
    Never,
    AskFirst,
    Allow,
}

/// One blocklist entry: a glob over process name, window title or URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockRule {
    pub pattern: String,
    pub action: BlockAction,
}

// ----------------------------------------------------------------- settings

pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiLanguage {
    He,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    Light,
    Dark,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlassMode {
    Full,
    Reduced,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryMode {
    Off,
    Encrypted,
    KeepNothing,
}

/// Settings file schema. Secrets never live here (they go to the secret store).
/// Missing fields fall back to `Default` so older files load; `schema_version` drives migration (T2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(default = "legacy_schema_version")]
    pub schema_version: u32,
    pub ui_language: UiLanguage,
    pub appearance: Appearance,
    pub glass: GlassMode,
    pub language_mode: LanguageMode,
    pub level: Level,
    pub depth_start: DepthStart,
    pub about_me: String,
    pub provider: Option<ProviderId>,
    /// Hotkey strings are owned by the shell crate's parser.
    pub hotkey: String,
    /// Second hotkey for region marking; no default so nothing collides (PLAN 21).
    pub region_hotkey: Option<String>,
    /// Preview-before-send: default OFF (D4).
    pub preview_before_send: bool,
    /// Ask once per session before sending a screenshot to a Low-privacy provider (D14).
    pub confirm_low_privacy: bool,
    pub redaction: bool,
    pub history_mode: HistoryMode,
    pub block_rules: Vec<BlockRule>,
    /// Anonymous daily alive ping (D13 option a), switchable off.
    pub alive_ping: bool,
    /// Silent automatic updates, default ON. A file written before this field existed loads as ON
    /// (serde default). OFF: the update client does no check, no download and no install.
    pub auto_update: bool,
    /// The first-run setup wizard was finished or skipped. Default false (a file written before this
    /// field existed loads as false); "delete everything" removes the file, so the wizard shows again.
    pub wizard_done: bool,
}

/// A settings file with no `schema_version` is a legacy file (version 0), so T2's migration can see it.
fn legacy_schema_version() -> u32 {
    0
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            ui_language: UiLanguage::He,
            appearance: Appearance::System,
            glass: GlassMode::Full,
            language_mode: LanguageMode::SameAsText,
            level: Level::HighSchool,
            depth_start: Stage::One,
            about_me: String::new(),
            provider: None,
            hotkey: String::new(),
            region_hotkey: None,
            preview_before_send: false,
            confirm_low_privacy: true,
            redaction: true,
            history_mode: HistoryMode::Off,
            block_rules: Vec::new(),
            alive_ping: true,
            auto_update: true,
            wizard_done: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;

    fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(v: T) {
        let json = serde_json::to_string(&v).unwrap();
        let back: T = serde_json::from_str(&json).unwrap();
        assert_eq!(v, back, "json was {json}");
    }

    #[test]
    fn rect_round_trip_with_negative_origin() {
        round_trip(Rect { x: -1920, y: -40, width: 1920, height: 1080 });
    }

    #[test]
    fn attachment_bytes_are_skipped() {
        let a = Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, vec![1, 2, 3, 4]);
        let json = serde_json::to_string(&a).unwrap();
        assert!(!json.contains("bytes\""), "raw bytes leaked: {json}");
        let back: Attachment = serde_json::from_str(&json).unwrap();
        assert!(back.bytes.is_empty());
        assert_eq!(back.bytes_len, 4);
        assert_eq!(a.to_ref(), AttachmentRef {
            kind: AttachmentKind::Image,
            mime: "image/png".into(),
            origin: AttachmentOrigin::Screenshot,
            bytes_len: 4,
        });
    }

    #[test]
    fn capture_bundle_round_trip() {
        round_trip(CaptureBundle {
            text: Some("שלום world".into()),
            window_title: "Doc".into(),
            process_name: "winword.exe".into(),
            url: None,
            attachments: vec![AttachmentRef {
                kind: AttachmentKind::Pdf,
                mime: "application/pdf".into(),
                origin: AttachmentOrigin::File,
                bytes_len: 10,
            }],
        });
    }

    #[test]
    fn turn_and_stage_round_trip() {
        for stage in [Stage::One, Stage::More, Stage::Full] {
            round_trip(Turn { role: Role::Assistant, stage, text: "x".into() });
        }
        assert_eq!(serde_json::to_string(&Stage::More).unwrap(), "\"more\"");
    }

    #[test]
    fn level_ids_are_exact() {
        for (l, id) in [
            (Level::Grade1, "grade1"),
            (Level::HighSchool, "highschool"),
            (Level::University, "university"),
            (Level::Professional, "professional"),
        ] {
            assert_eq!(l.id(), id);
            assert_eq!(serde_json::to_string(&l).unwrap(), format!("\"{id}\""));
            round_trip(l);
        }
    }

    #[test]
    fn language_mode_round_trip() {
        round_trip(LanguageMode::Always("he".into()));
        round_trip(LanguageMode::SameAsText);
        round_trip(LanguageMode::AskEachTime);
        assert_eq!(serde_json::to_string(&LanguageMode::Always("he".into())).unwrap(), "{\"always\":\"he\"}");
    }

    #[test]
    fn provider_id_wire_names() {
        for (p, id) in [
            (ProviderId::Anthropic, "anthropic"),
            (ProviderId::OpenAI, "openai"),
            (ProviderId::Google, "google"),
            (ProviderId::DeepSeek, "deepseek"),
            (ProviderId::OpenRouter, "openrouter"),
            (ProviderId::ChatGptSignIn, "chatgpt_sign_in"),
        ] {
            assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{id}\""));
            round_trip(p);
        }
    }

    #[test]
    fn events_and_errors_round_trip() {
        round_trip(Event::Delta { text: "hi".into() });
        round_trip(Event::Done);
        round_trip(Event::Error { error: ProviderError::RateLimited { retry_after_secs: Some(3) } });
        round_trip(Event::Error { error: ProviderError::Server { status: 503 } });
        round_trip(ProviderError::Cancelled);
        assert_eq!(ProviderError::Auth.to_string(), "authentication failed");
    }

    #[test]
    fn block_action_round_trip() {
        for a in [BlockAction::Never, BlockAction::AskFirst, BlockAction::Allow] {
            round_trip(BlockRule { pattern: "keepass*".into(), action: a });
        }
        assert_eq!(serde_json::to_string(&BlockAction::AskFirst).unwrap(), "\"ask_first\"");
    }

    #[test]
    fn settings_default_round_trip_and_defaults() {
        let s = Settings::default();
        assert_eq!(s.schema_version, SETTINGS_SCHEMA_VERSION);
        assert!(!s.preview_before_send, "D4: preview-before-send default OFF");
        assert!(s.region_hotkey.is_none(), "PLAN 21: no default region hotkey");
        round_trip(s);
    }

    #[test]
    fn auto_update_defaults_on_and_an_old_file_without_it_loads_on() {
        assert!(Settings::default().auto_update, "silent updates are ON by default");
        let old: Settings = serde_json::from_str("{\"schema_version\":1,\"alive_ping\":false}").unwrap();
        assert!(old.auto_update, "a file written before the field existed means ON");
        let off: Settings = serde_json::from_str("{\"schema_version\":1,\"auto_update\":false}").unwrap();
        assert!(!off.auto_update);
    }

    #[test]
    fn wizard_done_defaults_off_and_an_old_file_without_it_loads_off() {
        assert!(!Settings::default().wizard_done);
        let old: Settings = serde_json::from_str("{\"schema_version\":1,\"auto_update\":false}").unwrap();
        assert!(!old.wizard_done, "a file written before the field existed means not done");
        let done: Settings = serde_json::from_str("{\"schema_version\":1,\"wizard_done\":true}").unwrap();
        assert!(done.wizard_done);
    }

    #[test]
    fn settings_missing_schema_version_is_legacy_zero() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.schema_version, 0);
    }

    #[test]
    fn settings_missing_fields_use_defaults() {
        let s: Settings = serde_json::from_str("{\"schema_version\":1,\"level\":\"university\"}").unwrap();
        assert_eq!(s.level, Level::University);
        assert_eq!(s.depth_start, Stage::One);
        assert!(s.confirm_low_privacy);
    }
}
