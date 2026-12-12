//! Platform-free logic of the selection reader (task T8).
//!
//! Everything here compiles and is tested on Linux. The Windows code in `selection.rs` and
//! `uia.rs` only implements the small traits below with real Win32 / UI Automation calls.
//!
//! Flow (`flow::read_selection`):
//! 1. Focus check: the window that was foreground when the hotkey fired must still be the
//!    foreground window. We never call `SetForegroundWindow`; a changed focus gives no text.
//! 2. Password check (`password`): a password field gives no text and the clipboard is never
//!    touched. Unknown focus counts as a password field (fail closed).
//! 3. UI Automation TextPattern selection of the focused element.
//! 4. Clipboard fallback (`clipboard::copy_dance`): snapshot every format, Ctrl+C, bounded wait,
//!    read, restore the snapshot exactly. Never on terminals (Ctrl+C is an interrupt there).
//!
//! Privacy: no function here logs, prints or formats captured text. `CapturedText`'s `Debug`
//! shows only a length.

pub mod clipboard;
pub mod flow;
pub mod hygiene;
pub mod password;
pub mod url;
