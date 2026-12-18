//! Everything the Tauri layer (or a test) plugs in. Each port is a small trait with a fake in
//! [`crate::testkit`]. The engine's own ports (`Capturer`, `ProviderFactory`, ...) stay in `engine`.

use contracts::{ProviderError, ProviderId, Rect, Settings};
use secrets::SecretString;
use shell::hotkey::Hotkey;

use crate::wire::HotkeySlot;

/// A port call failed. Carries no detail on purpose (no path, no content).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortError;

/// Sends one event to one window. `payload_json` is already serialized JSON.
/// Called from ONE dedicated thread, in order. May block; it never blocks the engine.
pub trait EventEmitter: Send + Sync {
    fn emit(&self, window_label: &str, event_name: &str, payload_json: &str);
}

/// Result of trying to take a hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    Free,
    /// Another program owns it (`ERROR_HOTKEY_ALREADY_REGISTERED`).
    InUse,
    /// Windows refused for another reason.
    Os(u32),
}

/// Real implementation: `RegisterHotKey` then `UnregisterHotKey` on a scratch thread. It must
/// treat the combination this app has registered for `slot` as FREE (it is ours).
pub trait HotkeyProbe: Send + Sync {
    fn probe(&self, slot: HotkeySlot, hotkey: &Hotkey) -> ProbeResult;
}

/// Tests a key against the real provider (one tiny request). Real: `adapters::ProviderKeyTester`.
pub trait KeyTester: Send + Sync {
    fn test(&self, provider: ProviderId, key: &SecretString) -> Result<(), ProviderError>;
    /// Same request, plus the HTTP status the provider answered (when there was an answer). The status is
    /// what tells "key rejected" (401) from "not allowed" (403) and "model not available" (404).
    fn test_detailed(&self, provider: ProviderId, key: &SecretString) -> KeyCheck {
        KeyCheck { result: self.test(provider, key), http_status: None }
    }
}

/// One key check: the provider's answer and its HTTP status. Never the key, never the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheck {
    pub result: Result<(), ProviderError>,
    pub http_status: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInError {
    Cancelled,
    Timeout,
    Failed,
}

/// Browser OAuth for OpenRouter. Blocks up to ~3 minutes: the Tauri command must be async or
/// run it on a thread. The returned secret is the API key OpenRouter issues.
pub trait OpenRouterSignIn: Send + Sync {
    fn sign_in(&self) -> Result<SecretString, SignInError>;
    /// End a running `sign_in` early: it returns `Cancelled`. A no-op when none runs.
    fn cancel(&self) {}
}

/// Opens an http(s) URL in the default browser.
pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), PortError>;
}

/// The anonymous daily ping (`crates/alive`, task C2, not written yet).
pub trait AliveService: Send + Sync {
    /// The exact JSON text of the next ping.
    fn preview_json(&self) -> Result<String, PortError>;
    /// Remove the install id. Called by "delete everything". Missing id is `Ok`.
    fn delete_id(&self) -> Result<(), PortError>;
}

/// Used until C2 exists: the preview is unavailable, there is no id to delete.
pub struct NoAlive;

impl AliveService for NoAlive {
    fn preview_json(&self) -> Result<String, PortError> {
        Err(PortError)
    }
    fn delete_id(&self) -> Result<(), PortError> {
        Ok(())
    }
}

/// Reads the selection BEFORE the mini menu takes focus (shell T9 rule). The Windows capturer
/// implements it: `prime` stores the selection and the window it came from; `capture` uses it
/// only if the same window is still in front and the data is fresh. `clear` drops it.
pub trait CapturePrimer: Send + Sync {
    fn prime(&self);
    fn clear(&self);
}

pub struct NoPrimer;

impl CapturePrimer for NoPrimer {
    fn prime(&self) {}
    fn clear(&self) {}
}

/// Everything the app asks the window layer to do. Called from worker threads; implementations
/// must be quick (post to the UI thread) and must not call back into [`crate::App`] synchronously.
pub trait HostActions: Send + Sync {
    fn show_popup(&self);
    fn hide_popup(&self);
    fn show_menu(&self);
    fn hide_menu(&self);
    fn show_preview(&self);
    fn hide_preview(&self);
    fn open_settings(&self);
    fn open_selftest(&self);
    /// Hide the first-run wizard window (it was finished or skipped).
    fn hide_wizard(&self);
    /// Starts the region overlay (V6). The result comes back through `App::region_selected`.
    fn start_region_marking(&self);
    fn open_url(&self, url: &str) -> Result<(), PortError>;
    fn copy_text(&self, text: &str) -> Result<(), PortError>;
    /// The pause switch changed: unregister or register the hotkeys, update the tray.
    fn set_paused(&self, paused: bool);
    /// Settings were saved: re-register hotkeys, push appearance.
    fn settings_saved(&self, settings: &Settings);
    /// The hotkey thread died: tell the user, restart the service.
    fn hotkeys_died(&self);
    fn quit(&self);
    fn app_version(&self) -> String;
    /// `YYYY-MM-DD` of the last installed update.
    fn updated_date(&self) -> Option<String>;
    /// True when this build contains the update client (false in the Store build).
    fn updates_available(&self) -> bool {
        true
    }
}

/// A marked region comes back in physical virtual-screen pixels.
pub type Region = Rect;
