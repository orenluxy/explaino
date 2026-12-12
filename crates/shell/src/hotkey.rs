// Owner: T9
//! Global hotkeys: a pure parser/validator (tested on Linux) and the Windows registration thread.
//!
//! Hotkey strings look like `Ctrl+Shift+Space`. Parsing is case-insensitive and ignores spaces around `+`.
//! The canonical form (what [`Hotkey::to_string`] prints) is `Ctrl+Alt+Shift+Win+<Key>`, in that order.
//!
//! Rules, each with a typed reason:
//! - at least one modifier and exactly one non-modifier key (modifier-only is rejected);
//! - `Shift` alone with a letter, digit or punctuation key is rejected: it only types a capital;
//! - `Ctrl+Alt` plus a printable key is rejected: on layouts with an AltGr key that is AltGr, it types a character;
//! - the token `AltGr` is rejected for the same reason;
//! - system-reserved combinations (Ctrl+Alt+Delete, Alt+Tab, Alt+F4, Win+L, ...) are rejected;
//! - the main and region hotkeys must differ.

use crate::HotkeyKind;
use std::fmt;

/// Modifier bit set. The bit values are ours, not the Win32 `MOD_*` values (see [`Modifiers::to_win32`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const NONE: Modifiers = Modifiers(0);
    pub const CTRL: Modifiers = Modifiers(1);
    pub const ALT: Modifiers = Modifiers(2);
    pub const SHIFT: Modifiers = Modifiers(4);
    pub const WIN: Modifiers = Modifiers(8);

    pub fn contains(self, other: Modifiers) -> bool {
        self.0 & other.0 == other.0
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    fn with(self, other: Modifiers) -> Modifiers {
        Modifiers(self.0 | other.0)
    }
    /// Win32 `MOD_ALT=1, MOD_CONTROL=2, MOD_SHIFT=4, MOD_WIN=8` (without `MOD_NOREPEAT`).
    pub fn to_win32(self) -> u32 {
        let mut m = 0;
        if self.contains(Modifiers::ALT) {
            m |= 0x1;
        }
        if self.contains(Modifiers::CTRL) {
            m |= 0x2;
        }
        if self.contains(Modifiers::SHIFT) {
            m |= 0x4;
        }
        if self.contains(Modifiers::WIN) {
            m |= 0x8;
        }
        m
    }
}

/// The non-modifier key, as a Windows virtual-key code plus its canonical name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub vk: u32,
    name: &'static str,
}

impl Key {
    pub fn name(&self) -> &'static str {
        self.name
    }
    /// A key that types a character on its own (letters, digits, Space, punctuation).
    fn is_printable(&self) -> bool {
        matches!(self.vk, 0x30..=0x39 | 0x41..=0x5A | 0x20 | 0x60..=0x69 | 0xBA..=0xC0 | 0xDB..=0xDE)
    }
}

const LETTERS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V",
    "W", "X", "Y", "Z",
];
const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const NUMPAD: [&str; 10] = ["Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8", "Num9"];
const FKEYS: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17",
    "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];
/// Named keys: (accepted spellings in upper case, canonical name, virtual-key code).
const NAMED: [(&[&str], &str, u32); 27] = [
    // Punctuation (US layout OEM keys) with the spellings the settings picker emits (ui/settings/hotkey.ts).
    (&[";"], ";", 0xBA),
    (&["=", "PLUS"], "=", 0xBB),
    (&[","], ",", 0xBC),
    (&["-", "MINUS"], "-", 0xBD),
    (&["."], ".", 0xBE),
    (&["/"], "/", 0xBF),
    (&["`"], "`", 0xC0),
    (&["["], "[", 0xDB),
    (&["\\"], "\\", 0xDC),
    (&["]"], "]", 0xDD),
    (&["'"], "'", 0xDE),
    (&["SPACE"], "Space", 0x20),
    (&["ENTER", "RETURN"], "Enter", 0x0D),
    (&["TAB"], "Tab", 0x09),
    (&["ESC", "ESCAPE"], "Esc", 0x1B),
    (&["BACKSPACE"], "Backspace", 0x08),
    (&["INSERT", "INS"], "Insert", 0x2D),
    (&["DELETE", "DEL"], "Delete", 0x2E),
    (&["HOME"], "Home", 0x24),
    (&["END"], "End", 0x23),
    (&["PAGEUP", "PGUP"], "PageUp", 0x21),
    (&["PAGEDOWN", "PGDN"], "PageDown", 0x22),
    (&["LEFT"], "Left", 0x25),
    (&["UP"], "Up", 0x26),
    (&["RIGHT"], "Right", 0x27),
    (&["DOWN"], "Down", 0x28),
    (&["PRINTSCREEN", "PRTSC"], "PrintScreen", 0x2C),
];

fn lookup_key(upper: &str) -> Option<Key> {
    if let Some(i) = LETTERS.iter().position(|n| *n == upper) {
        return Some(Key { vk: 0x41 + i as u32, name: LETTERS[i] });
    }
    if let Some(i) = DIGITS.iter().position(|n| *n == upper) {
        return Some(Key { vk: 0x30 + i as u32, name: DIGITS[i] });
    }
    if let Some(i) = FKEYS.iter().position(|n| *n == upper) {
        return Some(Key { vk: 0x70 + i as u32, name: FKEYS[i] });
    }
    if let Some(d) = upper.strip_prefix("NUM").and_then(|r| r.parse::<u32>().ok()) {
        if d <= 9 && upper.len() == 4 {
            return Some(Key { vk: 0x60 + d, name: NUMPAD[d as usize] });
        }
    }
    NAMED
        .iter()
        .find(|(spellings, _, _)| spellings.contains(&upper))
        .map(|(_, name, vk)| Key { vk: *vk, name })
}

fn lookup_modifier(upper: &str) -> Option<Modifiers> {
    match upper {
        "CTRL" | "CONTROL" => Some(Modifiers::CTRL),
        "ALT" => Some(Modifiers::ALT),
        "SHIFT" => Some(Modifiers::SHIFT),
        "WIN" | "WINDOWS" | "META" | "SUPER" | "CMD" => Some(Modifiers::WIN),
        _ => None,
    }
}

/// A parsed, validated hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub modifiers: Modifiers,
    pub key: Key,
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, n) in [
            (Modifiers::CTRL, "Ctrl"),
            (Modifiers::ALT, "Alt"),
            (Modifiers::SHIFT, "Shift"),
            (Modifiers::WIN, "Win"),
        ] {
            if self.modifiers.contains(m) {
                write!(f, "{n}+")?;
            }
        }
        f.write_str(self.key.name)
    }
}

/// Why a hotkey string was refused. Never a silent failure: the UI shows the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyError {
    /// The string is empty.
    Empty,
    /// A part between `+` signs is empty (`Ctrl++A`, trailing `+`).
    EmptyPart,
    /// A token is neither a known modifier nor a known key.
    UnknownKey(String),
    /// Only modifiers, no key.
    ModifierOnly,
    /// No modifier at all (a bare key would swallow normal typing system-wide).
    NoModifier,
    /// More than one non-modifier key (`A+B`).
    TooManyKeys,
    /// The same modifier twice.
    DuplicateModifier(String),
    /// `AltGr` was named, or `Ctrl+Alt` was combined with a printable key (AltGr on many layouts).
    AltGrAmbiguous,
    /// Shift is the only modifier and the key is printable: it would only type a capital letter.
    ShiftOnlyPrintable,
    /// The operating system owns this combination.
    Reserved(String),
    /// The main and the region hotkey are the same combination.
    SameAsOther(HotkeyKind),
    /// Windows refused the registration: another program already owns it (`ERROR_HOTKEY_ALREADY_REGISTERED`).
    Conflict { which: HotkeyKind, hotkey: String },
    /// The hotkey thread could not be started (no hotkey was tried).
    ThreadSpawn,
    /// Windows refused the registration for another reason.
    Os { which: HotkeyKind, hotkey: String, code: u32 },
}

impl fmt::Display for HotkeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HotkeyError::Empty => write!(f, "the hotkey is empty"),
            HotkeyError::EmptyPart => write!(f, "the hotkey has an empty part"),
            HotkeyError::UnknownKey(k) => write!(f, "unknown key: {k}"),
            HotkeyError::ModifierOnly => write!(f, "a hotkey needs a key, modifiers alone are not allowed"),
            HotkeyError::NoModifier => write!(f, "a hotkey needs at least one of Ctrl, Alt, Shift, Win"),
            HotkeyError::TooManyKeys => write!(f, "a hotkey can have only one key besides the modifiers"),
            HotkeyError::DuplicateModifier(m) => write!(f, "modifier named twice: {m}"),
            HotkeyError::AltGrAmbiguous => {
                write!(f, "Ctrl+Alt with a letter or digit is AltGr on many keyboards, add Shift or use Win")
            }
            HotkeyError::ShiftOnlyPrintable => write!(f, "Shift alone with a letter or digit only types a capital"),
            HotkeyError::Reserved(h) => write!(f, "{h} is reserved by Windows"),
            HotkeyError::SameAsOther(w) => write!(f, "same combination as the {w:?} hotkey"),
            HotkeyError::Conflict { which, hotkey } => {
                write!(f, "{hotkey} ({which:?}) is already used by another program")
            }
            HotkeyError::ThreadSpawn => write!(f, "could not start the hotkey thread"),
            HotkeyError::Os { which, hotkey, code } => {
                write!(f, "Windows refused {hotkey} ({which:?}), error code {code}")
            }
        }
    }
}

impl std::error::Error for HotkeyError {}

/// The conflict kinds the settings UI knows (`conflicts[].kind` in ui/settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyConflictKind {
    Invalid,
    OsReserved,
    InUseByOtherApp,
    SameAsOtherHotkey,
}

impl HotkeyConflictKind {
    /// Wire name used by the UI.
    pub fn as_str(self) -> &'static str {
        match self {
            HotkeyConflictKind::Invalid => "invalid",
            HotkeyConflictKind::OsReserved => "os_reserved",
            HotkeyConflictKind::InUseByOtherApp => "in_use_by_other_app",
            HotkeyConflictKind::SameAsOtherHotkey => "same_as_other_hotkey",
        }
    }
}

impl HotkeyError {
    /// Map to the UI's conflict kind. A failed registration for an unknown OS reason counts as `Invalid`.
    pub fn kind(&self) -> HotkeyConflictKind {
        match self {
            HotkeyError::Reserved(_) => HotkeyConflictKind::OsReserved,
            HotkeyError::Conflict { .. } => HotkeyConflictKind::InUseByOtherApp,
            HotkeyError::SameAsOther(_) => HotkeyConflictKind::SameAsOtherHotkey,
            _ => HotkeyConflictKind::Invalid,
        }
    }
}

/// Combinations Windows keeps for itself (RegisterHotKey would fail or the combination is unsafe to take).
const RESERVED: [&str; 14] = [
    "Ctrl+C",
    "Ctrl+V",
    "Ctrl+X",
    "Ctrl+Z",
    "Ctrl+A",
    "Ctrl+S",
    "Ctrl+Alt+Delete",
    "Ctrl+Shift+Esc",
    "Ctrl+Esc",
    "Alt+Tab",
    "Alt+Esc",
    "Alt+F4",
    "Win+L",
    "Win+D",
];

/// Parse and validate one hotkey string.
pub fn parse(input: &str) -> Result<Hotkey, HotkeyError> {
    if input.trim().is_empty() {
        return Err(HotkeyError::Empty);
    }
    let mut modifiers = Modifiers::NONE;
    let mut key: Option<Key> = None;
    for part in input.split('+') {
        let token = part.trim();
        if token.is_empty() {
            return Err(HotkeyError::EmptyPart);
        }
        let upper = token.to_ascii_uppercase();
        if upper == "ALTGR" {
            return Err(HotkeyError::AltGrAmbiguous);
        }
        if let Some(m) = lookup_modifier(&upper) {
            if modifiers.contains(m) {
                return Err(HotkeyError::DuplicateModifier(token.to_string()));
            }
            modifiers = modifiers.with(m);
        } else if let Some(k) = lookup_key(&upper) {
            if key.is_some() {
                return Err(HotkeyError::TooManyKeys);
            }
            key = Some(k);
        } else {
            return Err(HotkeyError::UnknownKey(token.to_string()));
        }
    }
    let key = key.ok_or(HotkeyError::ModifierOnly)?;
    if modifiers.is_empty() {
        return Err(HotkeyError::NoModifier);
    }
    if modifiers == Modifiers::SHIFT && key.is_printable() {
        return Err(HotkeyError::ShiftOnlyPrintable);
    }
    if modifiers == Modifiers::CTRL.with(Modifiers::ALT) && key.is_printable() {
        return Err(HotkeyError::AltGrAmbiguous);
    }
    let hk = Hotkey { modifiers, key };
    let canonical = hk.to_string();
    if RESERVED.contains(&canonical.as_str()) {
        return Err(HotkeyError::Reserved(canonical));
    }
    Ok(hk)
}

/// The validated pair of hotkeys taken from `contracts::Settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HotkeyConfig {
    /// `None` = not set yet (the settings default is the empty string, so the wizard must ask).
    pub main: Option<Hotkey>,
    /// `None` = not set (PLAN 21: no default, so nothing collides).
    pub region: Option<Hotkey>,
}

impl HotkeyConfig {
    /// The bindings to register, in a fixed order.
    pub fn bindings(&self) -> Vec<(HotkeyKind, Hotkey)> {
        let mut v = Vec::new();
        if let Some(h) = self.main {
            v.push((HotkeyKind::Main, h));
        }
        if let Some(h) = self.region {
            v.push((HotkeyKind::Region, h));
        }
        v
    }
}

/// Validate `Settings.hotkey` and `Settings.region_hotkey` together. An empty or missing string means "not set".
/// The error says which of the two was wrong.
pub fn parse_settings(
    hotkey: &str,
    region_hotkey: Option<&str>,
) -> Result<HotkeyConfig, (HotkeyKind, HotkeyError)> {
    let main = if hotkey.trim().is_empty() {
        None
    } else {
        Some(parse(hotkey).map_err(|e| (HotkeyKind::Main, e))?)
    };
    let region = match region_hotkey {
        Some(s) if !s.trim().is_empty() => Some(parse(s).map_err(|e| (HotkeyKind::Region, e))?),
        _ => None,
    };
    if let (Some(a), Some(b)) = (main, region) {
        if a == b {
            return Err((HotkeyKind::Region, HotkeyError::SameAsOther(HotkeyKind::Main)));
        }
    }
    Ok(HotkeyConfig { main, region })
}

#[cfg(windows)]
pub use win::{HotkeyService, ERROR_HOTKEY_ALREADY_REGISTERED};

#[cfg(windows)]
mod win {
    //! One thread owns the hotkeys: `RegisterHotKey` binds to the calling thread's message queue, and
    //! `WM_HOTKEY` arrives there. UNVERIFIED: written without a Windows runtime; first checked by Windows CI.
    use super::*;
    use crate::{ShellEvent, ShellEvents};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use windows::Win32::Foundation::{GetLastError, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_HOTKEY, WM_QUIT,
    };

    /// Win32 `ERROR_HOTKEY_ALREADY_REGISTERED`.
    pub const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;
    const MOD_NOREPEAT: u32 = 0x4000;

    fn id_of(kind: HotkeyKind) -> i32 {
        match kind {
            HotkeyKind::Main => 1,
            HotkeyKind::Region => 2,
        }
    }
    fn kind_of(id: usize) -> Option<HotkeyKind> {
        match id {
            1 => Some(HotkeyKind::Main),
            2 => Some(HotkeyKind::Region),
            _ => None,
        }
    }

    /// Registered global hotkeys. Dropping it unregisters them and joins the thread.
    ///
    /// Rules:
    /// - Never drop or replace it from inside `ShellEvents::on_event` on the hotkey thread. Drop detects this
    ///   (same thread id) and then only asks the loop to quit, without joining, so it cannot deadlock.
    /// - Keep one service alive. A second `start` while the first lives reports `Conflict` against the first.
    ///   To reconfigure: drop the old service first, then start the new one.
    pub struct HotkeyService {
        thread_id: u32,
        join: Option<JoinHandle<()>>,
    }

    fn os_err() -> Vec<HotkeyError> {
        vec![HotkeyError::ThreadSpawn]
    }

    impl HotkeyService {
        /// Register every binding. All-or-nothing: if any one fails, the ones already taken are released and
        /// the errors for all failed bindings come back (a conflict is `HotkeyError::Conflict`, never silent).
        /// A panic inside the event handler is caught and does not stop the hotkeys. A dead message loop is
        /// reported once as `ShellEvent::HotkeyThreadDied`.
        pub fn start(
            config: &HotkeyConfig,
            events: Arc<dyn ShellEvents>,
        ) -> Result<HotkeyService, Vec<HotkeyError>> {
            let bindings = config.bindings();
            let (tx, rx) = mpsc::channel::<Result<u32, Vec<HotkeyError>>>();
            let join = std::thread::Builder::new()
                .name("shell-hotkeys".into())
                .spawn(move || {
                    // Force the thread's message queue to exist before anyone posts to it.
                    let mut msg = MSG::default();
                    // SAFETY: plain Win32 calls on a local struct.
                    unsafe {
                        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    }
                    let mut errors = Vec::new();
                    let mut taken = Vec::new();
                    for (kind, hk) in &bindings {
                        let mods = HOT_KEY_MODIFIERS(hk.modifiers.to_win32() | MOD_NOREPEAT);
                        // SAFETY: registers on this thread; id and keys are plain integers.
                        let res = unsafe { RegisterHotKey(None, id_of(*kind), mods, hk.key.vk) };
                        match res {
                            Ok(()) => taken.push(*kind),
                            Err(_) => {
                                // SAFETY: reads the thread's last error right after the failed call.
                                let code = unsafe { GetLastError().0 };
                                let hotkey = hk.to_string();
                                errors.push(if code == ERROR_HOTKEY_ALREADY_REGISTERED {
                                    HotkeyError::Conflict { which: *kind, hotkey }
                                } else {
                                    HotkeyError::Os { which: *kind, hotkey, code }
                                });
                            }
                        }
                    }
                    if !errors.is_empty() {
                        for kind in taken {
                            // SAFETY: releases what this thread registered.
                            unsafe {
                                let _ = UnregisterHotKey(None, id_of(kind));
                            }
                        }
                        let _ = tx.send(Err(errors));
                        return;
                    }
                    // SAFETY: no arguments.
                    let tid = unsafe { GetCurrentThreadId() };
                    let _ = tx.send(Ok(tid));
                    let deliver = |ev: ShellEvent| {
                        // A panicking handler must not kill the hotkeys.
                        let _ = catch_unwind(AssertUnwindSafe(|| events.on_event(ev)));
                    };
                    loop {
                        // SAFETY: standard message loop; GetMessageW returns 0 on WM_QUIT, -1 on error.
                        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                        if got.0 < 0 {
                            deliver(ShellEvent::HotkeyThreadDied);
                            break;
                        }
                        if got.0 == 0 {
                            break;
                        }
                        if msg.message == WM_HOTKEY {
                            if let Some(kind) = kind_of(msg.wParam.0) {
                                deliver(ShellEvent::HotkeyPressed(kind));
                            }
                        }
                    }
                    for (kind, _) in &bindings {
                        // SAFETY: releases what this thread registered.
                        unsafe {
                            let _ = UnregisterHotKey(None, id_of(*kind));
                        }
                    }
                })
                .map_err(|_| os_err())?;
            match rx.recv() {
                Ok(Ok(thread_id)) => Ok(HotkeyService { thread_id, join: Some(join) }),
                Ok(Err(errors)) => {
                    let _ = join.join();
                    Err(errors)
                }
                Err(_) => Err(os_err()),
            }
        }
    }

    impl Drop for HotkeyService {
        fn drop(&mut self) {
            let Some(join) = self.join.take() else { return };
            // Thread ids are reused: post only while our thread still runs.
            if !join.is_finished() {
                // SAFETY: posts WM_QUIT to our own message-loop thread.
                unsafe {
                    let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            // SAFETY: no arguments.
            if unsafe { GetCurrentThreadId() } == self.thread_id {
                return; // dropped from inside a handler: joining would wait for ourselves
            }
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_and_canonicalizes() {
        let h = parse("ctrl + shift + space").unwrap();
        assert_eq!(h.to_string(), "Ctrl+Shift+Space");
        assert_eq!(h.key.vk, 0x20);
        assert_eq!(h.modifiers.to_win32(), 0x2 | 0x4);
        assert_eq!(parse("Win+Alt+e").unwrap().to_string(), "Alt+Win+E");
        assert_eq!(parse("Ctrl+F9").unwrap().key.vk, 0x78);
        assert_eq!(parse("Alt+0").unwrap().key.vk, 0x30);
        // order and case do not matter
        assert_eq!(parse("E+Win+ALT").unwrap(), parse("alt+win+e").unwrap());
    }

    #[test]
    fn rejects_empty_and_malformed() {
        assert_eq!(parse(""), Err(HotkeyError::Empty));
        assert_eq!(parse("   "), Err(HotkeyError::Empty));
        assert_eq!(parse("Ctrl++A"), Err(HotkeyError::EmptyPart));
        assert_eq!(parse("Ctrl+A+"), Err(HotkeyError::EmptyPart));
        assert!(matches!(parse("Ctrl+Banana"), Err(HotkeyError::UnknownKey(k)) if k == "Banana"));
        assert_eq!(parse("Ctrl+A+B"), Err(HotkeyError::TooManyKeys));
        assert!(matches!(parse("Ctrl+ctrl+A"), Err(HotkeyError::DuplicateModifier(_))));
    }

    #[test]
    fn rejects_modifier_only() {
        assert_eq!(parse("Ctrl"), Err(HotkeyError::ModifierOnly));
        assert_eq!(parse("Ctrl+Shift"), Err(HotkeyError::ModifierOnly));
        assert_eq!(parse("Win+Alt+Ctrl+Shift"), Err(HotkeyError::ModifierOnly));
    }

    #[test]
    fn rejects_bare_key() {
        assert_eq!(parse("A"), Err(HotkeyError::NoModifier));
        assert_eq!(parse("F5"), Err(HotkeyError::NoModifier));
    }

    #[test]
    fn rejects_altgr() {
        assert_eq!(parse("AltGr+E"), Err(HotkeyError::AltGrAmbiguous));
        assert_eq!(parse("Ctrl+AltGr+E"), Err(HotkeyError::AltGrAmbiguous));
        assert_eq!(parse("Ctrl+Alt+E"), Err(HotkeyError::AltGrAmbiguous));
        assert_eq!(parse("Alt+Ctrl+7"), Err(HotkeyError::AltGrAmbiguous));
        // with a third modifier, or with a non-printable key, it is fine
        assert!(parse("Ctrl+Alt+Shift+E").is_ok());
        assert!(parse("Ctrl+Alt+F9").is_ok());
        assert!(parse("Ctrl+Alt+Win+E").is_ok());
    }

    #[test]
    fn rejects_shift_only_printable() {
        assert_eq!(parse("Shift+A"), Err(HotkeyError::ShiftOnlyPrintable));
        assert_eq!(parse("Shift+Space"), Err(HotkeyError::ShiftOnlyPrintable));
        assert!(parse("Shift+F5").is_ok());
    }

    #[test]
    fn rejects_reserved() {
        assert!(matches!(parse("Ctrl+Alt+Del"), Err(HotkeyError::Reserved(_))));
        assert!(matches!(parse("alt+tab"), Err(HotkeyError::Reserved(_))));
        assert!(matches!(parse("Alt+F4"), Err(HotkeyError::Reserved(_))));
        assert!(matches!(parse("Win+L"), Err(HotkeyError::Reserved(_))));
    }

    #[test]
    fn settings_pair_defaults_are_unset() {
        // contracts::Settings::default() has hotkey "" and region_hotkey None.
        let c = parse_settings("", None).unwrap();
        assert_eq!(c, HotkeyConfig::default());
        assert!(c.bindings().is_empty());
        assert!(parse_settings("  ", Some("")).unwrap().bindings().is_empty());
    }

    #[test]
    fn settings_pair_conflict_between_the_two() {
        let e = parse_settings("Ctrl+Shift+E", Some("shift+ctrl+e")).unwrap_err();
        assert_eq!(e, (HotkeyKind::Region, HotkeyError::SameAsOther(HotkeyKind::Main)));
        let ok = parse_settings("Ctrl+Shift+E", Some("Ctrl+Shift+R")).unwrap();
        assert_eq!(ok.bindings().len(), 2);
        assert_eq!(ok.bindings()[0].0, HotkeyKind::Main);
    }

    #[test]
    fn settings_error_names_the_bad_field() {
        let e = parse_settings("Ctrl+Shift+E", Some("Ctrl")).unwrap_err();
        assert_eq!(e, (HotkeyKind::Region, HotkeyError::ModifierOnly));
        let e = parse_settings("Banana", None).unwrap_err();
        assert_eq!(e.0, HotkeyKind::Main);
        // region only, main not set, is valid
        let c = parse_settings("", Some("Ctrl+Shift+R")).unwrap();
        assert!(c.main.is_none() && c.region.is_some());
    }

    #[test]
    fn errors_have_readable_text() {
        let e = HotkeyError::Conflict { which: HotkeyKind::Main, hotkey: "Ctrl+Shift+E".into() };
        assert!(e.to_string().contains("already used"));
    }

    /// Names the settings picker can emit, read from ui/settings/hotkey.ts (not guessed).
    fn picker_key_names() -> Vec<String> {
        let src = include_str!("../../../ui/settings/hotkey.ts");
        let start = src.find("const map: Record<string, string> = {").expect("map block");
        let block = &src[start..];
        let block = &block[..block.find("};").expect("map end")];
        let mut names = Vec::new();
        let mut chars = block.chars().peekable();
        let mut after_colon = false;
        while let Some(c) = chars.next() {
            if c == ':' {
                after_colon = true;
            } else if c == '"' && after_colon {
                let mut v = String::new();
                while let Some(d) = chars.next() {
                    if d == '\\' {
                        if let Some(e) = chars.next() {
                            v.push(e);
                        }
                    } else if d == '"' {
                        break;
                    } else {
                        v.push(d);
                    }
                }
                names.push(v);
                after_colon = false;
            }
        }
        for d in 0..=9 {
            names.push(format!("Num{d}")); // /^Numpad([0-9])$/ -> `Num${m[1]}`
            names.push(d.to_string());
        }
        for l in 'A'..='Z' {
            names.push(l.to_string());
        }
        for f in 1..=24 {
            names.push(format!("F{f}"));
        }
        names
    }

    #[test]
    fn every_picker_key_name_parses() {
        let names = picker_key_names();
        assert!(names.len() > 60, "extraction looks broken: {}", names.len());
        for must in ["-", "=", "[", "]", ";", "'", ",", ".", "/", "\\", "`", "Num0", "Num9", "Up", "PageDown"] {
            assert!(names.iter().any(|n| n == must), "picker list lacks {must}");
        }
        for n in &names {
            let text = format!("Ctrl+Shift+{n}");
            let h = parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(h.key.name().to_ascii_uppercase(), n.to_ascii_uppercase().replace("PLUS", "="));
            // and the canonical text parses back to the same hotkey
            assert_eq!(parse(&h.to_string()).unwrap(), h);
        }
    }

    #[test]
    fn picker_reserved_list_is_rejected() {
        for r in ["Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+A", "Ctrl+S", "Ctrl+Alt+Delete", "Alt+F4", "Alt+Tab", "Win+L", "Win+D"] {
            assert!(matches!(parse(r), Err(HotkeyError::Reserved(_))), "{r}");
        }
    }

    #[test]
    fn oem_and_numpad_vks_and_names() {
        assert_eq!(parse("Ctrl+Shift+;").unwrap().key.vk, 0xBA);
        assert_eq!(parse("Ctrl+Shift+Plus").unwrap().key.vk, 0xBB);
        assert_eq!(parse("Ctrl+Shift+Minus").unwrap().key.vk, 0xBD);
        assert_eq!(parse("Ctrl+Shift+\\").unwrap().key.vk, 0xDC);
        assert_eq!(parse("Ctrl+Shift+Num7").unwrap().key.vk, 0x67);
        assert!(matches!(parse("Ctrl+Shift+Num10"), Err(HotkeyError::UnknownKey(_))));
        // printable keys follow the AltGr and Shift-only rules
        assert_eq!(parse("Ctrl+Alt+;"), Err(HotkeyError::AltGrAmbiguous));
        assert_eq!(parse("Shift+Num1"), Err(HotkeyError::ShiftOnlyPrintable));
    }

    #[test]
    fn ascii_uppercase_does_not_alias_unicode() {
        // 'ſ' (long s) uppercases to 'S' with to_uppercase; it must stay unknown
        assert!(matches!(parse("Ctrl+ſ"), Err(HotkeyError::UnknownKey(_))));
    }

    #[test]
    fn error_kinds_match_the_ui() {
        let k = |e: HotkeyError| e.kind().as_str();
        assert_eq!(k(HotkeyError::Reserved("x".into())), "os_reserved");
        assert_eq!(k(HotkeyError::Conflict { which: HotkeyKind::Main, hotkey: "x".into() }), "in_use_by_other_app");
        assert_eq!(k(HotkeyError::SameAsOther(HotkeyKind::Main)), "same_as_other_hotkey");
        assert_eq!(k(HotkeyError::ModifierOnly), "invalid");
        assert_eq!(k(HotkeyError::ThreadSpawn), "invalid");
    }
}
