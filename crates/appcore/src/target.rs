//! Which window a capture is about, and the selection read before the menu opens. Pure logic
//! (no Win32), so the order of the checks is tested on Linux; `win_capturer` plugs the OS in.
//!
//! Rules:
//! - the selection is read only after the blocklist said `Allow` for the window it belongs to:
//!   a blocked window is never read, an ask-first window is not read until the user agrees;
//! - the window that was in front when the hotkey fired is remembered ([`SelectionPrimer`]), so a
//!   capture that starts while one of OUR windows is in front still knows what the user meant;
//! - a window of our own process is never the target ([`pick_target`]).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use capture::blocklist::{Blocklist, Decision, WindowInfo};
use capture::geometry::ZWindow;
use engine::traits::SettingsStore;
use zeroize::Zeroizing;

use crate::ports::CapturePrimer;

/// A selection read before the menu opened is used only this long.
pub const SELECTION_MAX_AGE: Duration = Duration::from_secs(30);
/// The remembered window is used as the target only this long.
pub const WINDOW_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// The window in front at the time of the hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimeWindow {
    pub hwnd: isize,
    pub pid: u32,
    /// Process, title and (browser) URL. Never logged.
    pub info: WindowInfo,
}

/// What `prime` needs from the OS.
pub trait PrimeBackend: Send + Sync {
    /// The window in front right now. `None` = there is none.
    fn foreground(&self) -> Option<PrimeWindow>;
    /// Read the selected text of `w`: UI Automation or a simulated copy. The primer calls this
    /// ONLY for a window the blocklist allowed.
    fn read_selection(&self, w: &PrimeWindow) -> Option<String>;
}

struct Primed {
    window: PrimeWindow,
    text: Option<Zeroizing<String>>,
    at: Instant,
}

/// The `CapturePrimer` of the Windows layer, over a [`PrimeBackend`].
pub struct SelectionPrimer {
    settings: Arc<dyn SettingsStore>,
    backend: Arc<dyn PrimeBackend>,
    own_pid: u32,
    slot: Mutex<Option<Primed>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl SelectionPrimer {
    pub fn new(settings: Arc<dyn SettingsStore>, backend: Arc<dyn PrimeBackend>, own_pid: u32) -> Self {
        Self { settings, backend, own_pid, slot: Mutex::new(None) }
    }

    /// The remembered window, when it is recent. Not consumed: a second capture of the same
    /// session (a new trigger after a failed first request) still finds it.
    pub fn window(&self) -> Option<PrimeWindow> {
        let g = lock(&self.slot);
        let p = g.as_ref()?;
        (p.at.elapsed() <= WINDOW_MAX_AGE).then(|| p.window.clone())
    }

    /// The selection read at prime time, once, when it is recent and belongs to `process`.
    pub fn take_text(&self, process: &str) -> Option<String> {
        let mut g = lock(&self.slot);
        let p = g.as_mut()?;
        if p.at.elapsed() > SELECTION_MAX_AGE || !p.window.info.process_name.eq_ignore_ascii_case(process) {
            return None;
        }
        p.text.take().map(|t| t.as_str().to_string())
    }

    fn blocklist(&self) -> Option<Blocklist> {
        let s = self.settings.load().ok()?;
        Blocklist::from_rules(&s.block_rules).ok()
    }
}

impl CapturePrimer for SelectionPrimer {
    fn prime(&self) {
        let slot_value = (|| {
            let w = self.backend.foreground()?;
            if w.pid == self.own_pid || w.info.process_name.trim().is_empty() {
                return None; // our own window, or a process we cannot even name: nothing to remember
            }
            // Settings unreadable or the list invalid: read nothing (fail closed).
            let bl = self.blocklist()?;
            let text = match bl.check(&w.info) {
                Decision::Allow => self.backend.read_selection(&w).map(Zeroizing::new),
                // Blocked: forget the window. Ask-first: remember it, read nothing yet.
                Decision::Block(_) => return None,
                Decision::AskFirst(_) => None,
            };
            Some(Primed { window: w, text, at: Instant::now() })
        })();
        *lock(&self.slot) = slot_value;
    }

    fn clear(&self) {
        *lock(&self.slot) = None;
    }
}

/// Which window a capture is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// The foreground window (it is not ours).
    Foreground,
    /// This window (a raw handle): the one remembered at prime time, or the front-most window
    /// that is not ours.
    Window(isize),
    /// Nothing to capture: the foreground is ours and no other window is known.
    Refuse,
}

/// Choose the target. A foreground window of our own process is never it. `z` is front to back.
/// The choice does not depend on a marked region: `active_window` (which the engine vets) and
/// `capture` must agree, and the region's other windows are handled by the masks.
pub fn pick_target(fg_pid: Option<u32>, own_pid: u32, remembered: Option<isize>, z: &[ZWindow]) -> Pick {
    if matches!(fg_pid, Some(p) if p != own_pid) {
        return Pick::Foreground;
    }
    if let Some(h) = remembered {
        return Pick::Window(h);
    }
    match z.iter().find(|w| w.pid != own_pid && w.hwnd != 0 && w.opaque) {
        Some(w) => Pick::Window(w.hwnd),
        None => Pick::Refuse,
    }
}

/// May the window `now` be captured, given the window `expected` the engine vetted (and, for
/// ask-first, got the user's consent for)? Allow passes. Block never. Ask-first passes only when the
/// vetted window was ask-first too, that is when the user's consent was for this same app (the
/// caller already compared process and URL). A rule that turned ask-first after the engine
/// looked is therefore refused, not silently accepted.
pub fn capture_allowed(bl: &Blocklist, expected: &WindowInfo, now: &WindowInfo) -> bool {
    match bl.check(now) {
        Decision::Allow => true,
        Decision::Block(_) => false,
        Decision::AskFirst(_) => matches!(bl.check(expected), Decision::AskFirst(_)),
    }
}

/// True for a window of our own process.
pub fn is_own(w: &ZWindow, own_pid: u32) -> bool {
    w.pid != 0 && w.pid == own_pid
}

/// The window list is what the masks stand on. When it cannot be read (more windows than the
/// cap, or an OS error) a capture is refused for a window and for a region alike: with no list
/// there is no way to know what else shows inside the picture. Fail closed.
pub fn require_window_list<T, E>(listed: Result<T, E>) -> Result<T, engine::traits::CaptureFault> {
    listed.map_err(|_| engine::traits::CaptureFault::Unavailable)
}
