//! App logic behind the Tauri glue (task: appcore). Pure Rust: it compiles and is tested on
//! Linux, so `src-tauri/src` can stay a thin layer that only registers commands, owns windows
//! and implements the ports in [`ports`] for Windows.
//!
//! Map:
//! - [`wire`], [`error`]: the exact JSON shapes of `ui/*/ipc.ts`.
//! - [`App`]: one method per UI command, plus [`App::invoke`] for a by-name entry.
//! - [`router`]: engine updates -> ordered UI events, with the stream rules.
//! - [`adapters`]: real adapters of the engine traits (settings, history, redaction, providers).
//! - [`pixels`]: the raw-pixel order (black-out, redact, downscale, encode).
//! - [`target`]: which window a capture is about; the selection read only after the blocklist.
//! - `win_capturer` (Windows only): the capturer over the `capture` crate.
//! - [`testkit`]: fakes for every port.
//!
//! Events: `App` emits `popup://context|turn|stream|sent|appearance` and `preview_show`. The thin
//! layer emits `menu_open` itself (payload [`wire::MenuOpenPayload`], the cursor position) when
//! its `HostActions::show_menu` places the menu: only the window layer knows where the cursor is.

pub mod adapters;
mod app;
pub mod error;
pub mod pixels;
pub mod ports;
pub mod router;
mod tap;
pub mod target;
pub mod testkit;
pub mod wire;
#[cfg(windows)]
pub mod win_capturer;

pub use settings::auto_update_enabled;
pub use app::{validate_http_url, App, Services, finish_pending_wipe, owned_names, EXTRA_OWNED_DIRS, EXTRA_OWNED_FILES, MAX_COPY_BYTES, WEBVIEW_PROFILE_DIR};
pub use error::{IpcError, IpcResult};
pub use router::TriggerSpec;
