// Owner: T9 (this file, hotkey, menu, popup, tray). backdrop.rs belongs to G2, region.rs to V6.
//! Hotkey, mini menu, popup window flags, tray, backdrop, region overlay.
//!
//! Pure logic (parsers, geometry, flag sets, item models) compiles and is tested on Linux.
//! The Win32 calls sit in `#[cfg(windows)]` submodules and are checked only by the Windows target build.
//!
//! The shell never calls the engine. It reports through [`ShellEvents`], the only way out of this crate.

pub mod backdrop;
pub mod hotkey;
pub mod menu;
pub mod popup;
pub mod region;
pub mod tray;

use std::sync::Mutex;

/// Which of the two global hotkeys fired.
///
/// Ordering rule for the engine: capture the selection BEFORE showing the menu. The menu takes focus
/// (`PopupFlags::MENU` has `no_activate = false`, it needs arrow keys), and focus loss may clear a selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyKind {
    /// Opens the mini menu at the cursor.
    Main,
    /// Starts region marking (PLAN 21).
    Region,
}

/// Everything the shell can tell the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    HotkeyPressed(HotkeyKind),
    /// The user chose an item in the mini menu (command `menu_choose`).
    MenuAction(menu::MenuAction),
    /// The user dismissed the mini menu without choosing (Escape or focus loss, command `menu_dismiss`).
    MenuDismissed,
    /// The user chose a tray item.
    TrayAction(tray::TrayAction),
    /// The hotkey thread is gone (message-loop error). Both hotkeys are dead until the service is started again.
    /// The engine should tell the user and restart the service.
    HotkeyThreadDied,
}

/// The only way the shell reports to the engine (T10 codes against this; tests use a fake).
///
/// On `HotkeyPressed(Main)` capture the selection BEFORE showing the menu: the menu takes focus (no_activate = false).
///
/// Called from shell threads (the hotkey thread, the UI command handlers), so it must be quick and must
/// not block: hand the event to a channel and return.
pub trait ShellEvents: Send + Sync {
    fn on_event(&self, event: ShellEvent);
}

/// A fake for tests: keeps every event in order.
#[derive(Debug, Default)]
pub struct RecordingEvents {
    events: Mutex<Vec<ShellEvent>>,
}

impl RecordingEvents {
    pub fn new() -> Self {
        Self::default()
    }
    /// All events received so far, oldest first.
    pub fn take(&self) -> Vec<ShellEvent> {
        std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl ShellEvents for RecordingEvents {
    fn on_event(&self, event: ShellEvent) {
        self.events.lock().unwrap_or_else(|e| e.into_inner()).push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn fake_records_events_in_order() {
        let fake = Arc::new(RecordingEvents::new());
        let sink: Arc<dyn ShellEvents> = fake.clone();
        sink.on_event(ShellEvent::HotkeyPressed(HotkeyKind::Main));
        sink.on_event(ShellEvent::MenuAction(menu::MenuAction::MarkRegion));
        sink.on_event(ShellEvent::TrayAction(tray::TrayAction::Quit));
        sink.on_event(ShellEvent::HotkeyThreadDied);
        assert_eq!(
            fake.take(),
            vec![
                ShellEvent::HotkeyPressed(HotkeyKind::Main),
                ShellEvent::MenuAction(menu::MenuAction::MarkRegion),
                ShellEvent::TrayAction(tray::TrayAction::Quit),
                ShellEvent::HotkeyThreadDied,
            ]
        );
        assert!(fake.take().is_empty());
    }
}
