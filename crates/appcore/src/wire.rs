//! Wire types: argument structs and results, exactly as documented at the top of
//! `ui/settings/ipc.ts`, `ui/popup/ipc.ts`, `ui/preview/ipc.ts`, `ui/menu/ipc.ts`.
//! Every argument struct is snake_case (the Tauri layer must use `rename_all = "snake_case"`),
//! except `MenuOpenPayload`, which the menu UI reads as camelCase.

use contracts::{AttachmentKind, AttachmentOrigin, Level, ProviderId, Settings, Stage};
use serde::{Deserialize, Serialize};

// ------------------------------------------------------------------ settings screen

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedSettings {
    pub settings: Settings,
    /// `no_file | loaded | migrated | from_newer_version | recovered_from_corrupt`.
    pub status: String,
    /// NAMES of dropped key-like fields, never values.
    pub dropped_secret_fields: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SettingsSaveArgs {
    pub settings: Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeySlot {
    Main,
    Region,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct HotkeyCheckArgs {
    pub slot: HotkeySlot,
    pub hotkey: String,
    pub other: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyConflict {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyReport {
    pub ok: bool,
    pub conflicts: Vec<HotkeyConflict>,
}

/// What the UI may know about a provider. There is no field that could hold a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub provider: ProviderId,
    pub has_key: bool,
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
}

/// Arguments that carry a key print as `***` in `Debug`.
#[derive(Clone, Deserialize, Serialize)]
pub struct ProviderKeySaveArgs {
    pub provider: ProviderId,
    pub key: String,
}

impl std::fmt::Debug for ProviderKeySaveArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderKeySaveArgs").field("provider", &self.provider).field("key", &"***").finish()
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ProviderKeyTestArgs {
    pub provider: ProviderId,
    pub key: Option<String>,
}

impl std::fmt::Debug for ProviderKeyTestArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderKeyTestArgs").field("provider", &self.provider).field("key", &"***").finish()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProviderArgs {
    pub provider: ProviderId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyTestError {
    /// HTTP 401 (or an auth error frame): the provider says the key itself is wrong, revoked or deleted.
    Auth,
    /// HTTP 403: the key is known but not allowed here (organisation, workspace or region settings).
    Permission,
    /// HTTP 404: the key may be fine, but the model the app asks for is not available (retired or not
    /// open to this account). Never shown as "key rejected".
    ModelUnavailable,
    /// The text is not an API key of this provider (for example a Claude subscription sign-in token or an
    /// admin key). Found before any request; nothing is sent.
    WrongKeyKind,
    /// "Check key" with no typed key and none saved. Nothing is sent.
    NoKey,
    /// HTTP 402 / billing error: no credit on the account.
    Billing,
    RateLimited,
    Network,
    /// HTTP 5xx / overloaded.
    Server,
    Unsupported,
    Other,
}

impl KeyTestError {
    /// The wire name (same as serde). Also the probe token.
    pub fn code(&self) -> &'static str {
        match self {
            KeyTestError::Auth => "auth",
            KeyTestError::Permission => "permission",
            KeyTestError::ModelUnavailable => "model_unavailable",
            KeyTestError::WrongKeyKind => "wrong_key_kind",
            KeyTestError::NoKey => "no_key",
            KeyTestError::Billing => "billing",
            KeyTestError::RateLimited => "rate_limited",
            KeyTestError::Network => "network",
            KeyTestError::Server => "server",
            KeyTestError::Unsupported => "unsupported",
            KeyTestError::Other => "other",
        }
    }
}

/// `{ok:true}` or `{ok:false, error:"auth"|...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyTestResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<KeyTestError>,
    /// HTTP status of the provider's answer, for the test probe only. Never sent to the page.
    #[serde(skip)]
    pub http_status: Option<u16>,
}

impl KeyTestResult {
    pub fn ok() -> Self {
        Self { ok: true, error: None, http_status: None }
    }
    pub fn fail(e: KeyTestError) -> Self {
        Self { ok: false, error: Some(e), http_status: None }
    }
    pub fn with_status(mut self, s: Option<u16>) -> Self {
        self.http_status = s;
        self
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct PausedArgs {
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub version: String,
    /// `YYYY-MM-DD` or null.
    pub updated_date: Option<String>,
    /// False in a build without the update client (the Store build): the UI hides the update switch.
    pub updates_available: bool,
}

// ------------------------------------------------------------------ popup

pub type TurnId = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentView {
    pub id: String,
    pub kind: AttachmentKind,
    pub mime: String,
    pub origin: AttachmentOrigin,
    pub bytes_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PopupContext {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffered_text: Option<String>,
    pub source_text: Option<String>,
    pub window_title: String,
    pub language_mode: contracts::LanguageMode,
    pub level: Level,
    pub start_stage: Stage,
    pub attachments: Vec<AttachmentView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting_language: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<contracts::Appearance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass: Option<contracts::GlassMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_glass: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentInfo {
    pub text: Option<String>,
    pub attachments: Vec<AttachmentView>,
}

/// `popup://turn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnPush {
    pub turn_id: TurnId,
    pub stage: Stage,
}

/// `popup://stream`. `event` is a `contracts::Event`; `offset` counts UTF-16 units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamPush {
    pub turn_id: TurnId,
    pub event: contracts::Event,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    /// Display name of the provider that answered (or failed). Set on error events only, so the error text can name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppearancePush {
    pub appearance: contracts::Appearance,
    pub glass: contracts::GlassMode,
    pub no_glass: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct FollowUpArgs {
    pub text: String,
    pub attachment_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CodeArgs {
    pub code: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct LevelArgs {
    pub level: Level,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct FilePayload {
    pub name: String,
    pub size: u64,
    pub data_base64: String,
}

impl std::fmt::Debug for FilePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilePayload").field("size", &self.size).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct FilesArgs {
    pub files: Vec<FilePayload>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachRejection {
    Unsupported,
    TooLarge,
    ProviderNoPdf,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachResult {
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<AttachmentView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<AttachRejection>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdArgs {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct TextArgs {
    pub text: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct UrlArgs {
    pub url: String,
}

// ------------------------------------------------------------------ menu

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct MenuChooseArgs {
    pub action: String,
}

/// `menu_open` payload. camelCase on purpose: ui/menu/ipc.ts reads `cursorX`, `cursorY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuOpenPayload {
    pub cursor_x: i32,
    pub cursor_y: i32,
}

// ------------------------------------------------------------------ preview

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskKind {
    ApiKey,
    Card,
    Iban,
    Token,
    Password,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Segment {
    Text { text: String },
    Masked { mask: MaskKind },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyRating {
    High,
    MediumHigh,
    Medium,
    Low,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: ProviderId,
    pub name: String,
    pub rating: PrivacyRating,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewImage {
    pub src: String,
    pub origin: AttachmentOrigin,
    pub width: u32,
    pub height: u32,
    pub bytes_len: usize,
    pub masked_areas: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewAttachment {
    pub kind: AttachmentKind,
    pub mime: String,
    pub origin: AttachmentOrigin,
    pub bytes_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewPayload {
    pub request_id: String,
    pub segments: Vec<Segment>,
    pub window_title: String,
    pub process_name: String,
    pub url: Option<String>,
    pub image: Option<PreviewImage>,
    pub attachments: Vec<PreviewAttachment>,
    pub provider: ProviderInfo,
    pub preview_before_send: bool,
    pub confirm_low_privacy: bool,
    pub confirmed_this_session: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewDecision {
    Send,
    Cancel,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct PreviewDecideArgs {
    pub request_id: String,
    pub decision: PreviewDecision,
    pub variant: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SetAlwaysArgs {
    pub value: bool,
}

/// Window labels and event names (the strings the UI files listen on).
pub mod names {
    pub const POPUP: &str = "popup";
    pub const PREVIEW: &str = "preview";
    pub const MENU: &str = "menu";
    pub const EV_POPUP_CONTEXT: &str = "popup://context";
    pub const EV_POPUP_TURN: &str = "popup://turn";
    pub const EV_POPUP_STREAM: &str = "popup://stream";
    pub const EV_POPUP_SENT: &str = "popup://sent";
    pub const EV_POPUP_APPEARANCE: &str = "popup://appearance";
    pub const EV_PREVIEW_SHOW: &str = "preview_show";
    pub const EV_MENU_OPEN: &str = "menu_open";
}
