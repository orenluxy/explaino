// Owner: T8
//! Selected text of the window that was foreground when the hotkey fired. Windows only.
//!
//! Use:
//! 1. In the hotkey handler, BEFORE any window of ours appears: `let t = capture_target()?;`
//! 2. Then, from a background thread (the engine), not from our UI thread:
//!    `read_selection(&t, &SelectionPolicy::default())`.
//!
//! Threads: the work runs on a worker thread; the caller waits at most
//! `policy.overall_timeout`, then the worker is cancelled and can no longer send Ctrl+C. Why not
//! the UI thread: if a window of ours owns the clipboard with delayed rendering, the worker's
//! snapshot sends it `WM_RENDERFORMAT`; a UI thread blocked in this call cannot answer until the
//! deadline, so the call would always time out. After the answer the worker may keep running
//! for `policy.wait.late_watch` (the late-copy watcher, see `selection_core::clipboard`).
//!
//! One clipboard guard at a time: a new read stops the running watcher and waits for it (at
//! most `HANDOVER_WAIT`) to hand over its state; it then protects that baseline too. If the old
//! guard does not let go in time, the new read runs WITHOUT the clipboard fallback (UIA only).
//! The watcher also stops when the user presses Ctrl, Alt, Insert, the context-menu key or the
//! right mouse button (a manual copy needs one of them); its state is then dropped. Left clicks
//! and mouse movement do not stop it (the user may click our popup); residual: a manual copy
//! through a menu opened with left clicks only, within the watch window, is undone.
//!
//! Order and rules live in `selection_core` (tested on Linux). This file only implements the
//! traits with Win32: clipboard (`OpenClipboard` family), keyboard (`SendInput`), time.
//! We never call `SetForegroundWindow`, `AttachThreadInput` or anything that moves focus.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, GlobalFree, SetLastError, HANDLE, HGLOBAL, HWND, LPARAM, WIN32_ERROR,
};
use windows::core::BOOL;
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY,
};
use windows::Win32::Graphics::Gdi::{DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits, HENHMETAFILE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_APPS, VK_CONTROL, VK_INSERT, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, EnumChildWindows, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    DispatchMessageW, IsHungAppWindow, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, HWND_MESSAGE, MSG,
    PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE, WINDOW_STYLE,
};

use crate::selection_core::clipboard::{
    plan_snapshot, watch_late_copy, ClipError, Clipboard, CurrentView, LateOutcome, LateWatch, RestoreDecision, SaveAs,
    SavedData, Snapshot, TextRead, CF_ENHMETAFILE, CF_UNICODETEXT,
};
use crate::selection_core::flow::{self, run_with_deadline, Clock, KeyError, KeySender, NoText};
use crate::selection_core::hygiene::utf16_until_nul;
use crate::uia::{hwnd_raw, ComScope, UiaReader};

pub use crate::selection_core::flow::{SelectionOutcome, SelectionPolicy, Target};

/// The current foreground window as a `Target`. Call it in the hotkey handler before showing
/// any window of ours. `None` when there is no foreground window.
pub fn capture_target() -> Option<Target> {
    // SAFETY: no arguments.
    let h = unsafe { GetForegroundWindow() };
    let hwnd = hwnd_raw(h)?;
    let mut pid = 0u32;
    // SAFETY: valid out pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let mut buf = [0u16; 256];
    // SAFETY: buffer valid for its length.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    let class_name = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    let process_name = process_file_name(pid).unwrap_or_default();
    let app_pid = if process_name == "applicationframehost.exe" { uwp_content_pid(h, pid) } else { None };
    let higher_integrity = match (pid_integrity(pid), own_integrity()) {
        (Some(t), Some(o)) => t > o,
        _ => true, // unreadable: assume higher (no late-copy watch)
    };
    Some(Target { hwnd, pid, class_name, process_name, app_pid, higher_integrity })
}

/// UWP: the process of the `Windows.UI.Core.CoreWindow` child of an ApplicationFrameWindow.
fn uwp_content_pid(frame: HWND, host_pid: u32) -> Option<u32> {
    struct Find {
        host: u32,
        found: Option<u32>,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` points to the `Find` on the caller's stack for the whole enumeration.
        let st = unsafe { &mut *(l.0 as *mut Find) };
        let mut buf = [0u16; 64];
        // SAFETY: buffer valid for its length.
        let n = unsafe { GetClassNameW(h, &mut buf) };
        if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == "Windows.UI.Core.CoreWindow" {
            let mut pid = 0u32;
            // SAFETY: valid out pointer.
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if pid != 0 && pid != st.host {
                st.found = Some(pid);
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut st = Find { host: host_pid, found: None };
    // SAFETY: callback and state outlive the synchronous enumeration.
    unsafe {
        let _ = EnumChildWindows(Some(frame), Some(each), LPARAM(&mut st as *mut Find as isize));
    }
    st.found
}

/// Mandatory integrity level RID of a process token (e.g. 0x2000 medium, 0x3000 high).
fn token_integrity(process: HANDLE) -> Option<u32> {
    // SAFETY: token handle closed below; buffer is u64-aligned and sized by the first call.
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut tok).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(tok, TokenIntegrityLevel, None, 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let r = GetTokenInformation(tok, TokenIntegrityLevel, Some(buf.as_mut_ptr().cast()), len, &mut len);
        let rid = r.ok().and_then(|_| {
            let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
            let sid = label.Label.Sid;
            let count = *GetSidSubAuthorityCount(sid);
            (count > 0).then(|| *GetSidSubAuthority(sid, u32::from(count) - 1))
        });
        let _ = CloseHandle(tok);
        rid
    }
}

fn pid_integrity(pid: u32) -> Option<u32> {
    // SAFETY: limited-information handle, closed below.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let r = token_integrity(h);
        let _ = CloseHandle(h);
        r
    }
}

fn own_integrity() -> Option<u32> {
    // SAFETY: pseudo-handle, needs no close.
    token_integrity(unsafe { GetCurrentProcess() })
}

fn process_file_name(pid: u32) -> Option<String> {
    // SAFETY: limited-information handle, closed below; buffer and size match.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(|s| s.to_ascii_lowercase())
    }
}

/// Bumped by every read; a late-copy watcher of an older read stops when it changes.
static READ_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The single clipboard guard: `busy` while a dance or watcher runs; `handed` = the state a
/// stopped watcher leaves for the next read.
struct GuardSlot {
    busy: bool,
    handed: Option<LateWatch>,
}
static SLOT: Mutex<GuardSlot> = Mutex::new(GuardSlot { busy: false, handed: None });
static SLOT_FREED: Condvar = Condvar::new();
/// How long a new read waits for the old guard to hand over.
const HANDOVER_WAIT: Duration = Duration::from_millis(600);

/// Takes the guard (waiting for the old one to stop). `None`: not free in time.
fn acquire_guard() -> Option<Option<LateWatch>> {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    let deadline = Instant::now() + HANDOVER_WAIT;
    while slot.busy {
        let left = deadline.checked_duration_since(Instant::now())?;
        slot = SLOT_FREED.wait_timeout(slot, left).unwrap_or_else(|e| e.into_inner()).0;
    }
    slot.busy = true;
    Some(slot.handed.take())
}

fn release_guard(handed: Option<LateWatch>) {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    slot.busy = false;
    slot.handed = handed;
    SLOT_FREED.notify_all();
}

/// The user is doing something that a manual copy needs (module docs).
fn user_acting() -> bool {
    [VK_CONTROL, VK_MENU, VK_INSERT, VK_APPS, VK_RBUTTON].iter().any(|vk| {
        // SAFETY: reads key state only.
        (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16) & 0x8000 != 0
    })
}

/// Reads the selection of `target`. Blocks at most `policy.overall_timeout` (then
/// `NoText::TimedOut`, and the worker is cancelled before any keystroke). Call from a background
/// thread, not from our UI thread (module docs).
pub fn read_selection(target: &Target, policy: &SelectionPolicy) -> SelectionOutcome {
    let t = target.clone();
    let mut p = policy.clone();
    let generation = READ_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = Arc::new(AtomicBool::new(false));
    let answer = run_with_deadline(policy.overall_timeout, cancel, move |cancel, tx| {
        let guard = acquire_guard();
        if guard.is_none() {
            // The old guard still runs: no clipboard work in this read.
            p.clipboard_fallback = false;
        }
        let inherited = guard.clone().flatten();
        let _com = ComScope::enter();
        let mut uia = UiaReader::new();
        let mut keys = Keys;
        let clip = if p.clipboard_fallback { Win32Clipboard::new() } else { None };
        let Some(mut clip) = clip else {
            // UIA only (fallback off, or no clipboard window could be made). The inherited
            // guard state is kept for the next read.
            p.clipboard_fallback = false;
            let clock = RealClock(Instant::now());
            let (o, late) =
                flow::read_selection(&t, &mut uia, &mut keys, &mut NoClipboard, &clock, &p, &cancel, inherited);
            let _ = tx.send(o);
            if guard.is_some() {
                release_guard(late);
            }
            return;
        };
        let clock = RealClock(Instant::now());
        let (outcome, late) =
            flow::read_selection(&t, &mut uia, &mut keys, &mut clip, &clock, &p, &cancel, inherited);
        let _ = tx.send(outcome);
        let mut handed = None;
        if let Some(late) = late {
            let replaced = || READ_GENERATION.load(Ordering::SeqCst) != generation;
            let stop = || replaced() || user_acting();
            if let LateOutcome::Stopped(state) = watch_late_copy(late, &mut clip, &clock, &p.wait, &stop) {
                if replaced() {
                    handed = Some(state);
                }
            }
        }
        release_guard(handed);
    });
    answer.unwrap_or_else(|| SelectionOutcome::none(NoText::TimedOut))
}

/// Used only when the fallback is off: every call fails, nothing is touched.
struct NoClipboard;

impl Clipboard for NoClipboard {
    fn sequence(&mut self) -> u32 {
        0
    }
    fn snapshot(&mut self, _: usize) -> Result<Snapshot, ClipError> {
        Err(ClipError::Busy)
    }
    fn read_text(&mut self, _: usize) -> Result<TextRead, ClipError> {
        Err(ClipError::Busy)
    }
    fn restore_if(
        &mut self,
        _: &Snapshot,
        _: usize,
        _: &mut dyn FnMut(&CurrentView) -> RestoreDecision,
    ) -> Result<RestoreDecision, ClipError> {
        Err(ClipError::Busy)
    }
}

struct RealClock(Instant);

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
    /// Sleeps AND answers the messages of this thread's windows. Our clipboard owner window lives
    /// on this worker thread. When another app copies, Windows sends that window
    /// `WM_DESTROYCLIPBOARD` and the copying app waits for the answer; a worker that sleeps
    /// without pumping would stall the target's own copy (the copy timeout), and would stall any
    /// later copy of the user while the late-copy watcher runs.
    fn sleep(&self, d: Duration) {
        let end = Instant::now() + d;
        loop {
            // SAFETY: standard message pump on the thread that owns the windows; `m` is valid.
            unsafe {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1);
            // SAFETY: no handles; wakes on any queued message or after `ms`.
            unsafe { MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT) };
        }
    }
}

struct Keys;

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

impl KeySender for Keys {
    fn modifiers_held(&mut self) -> bool {
        [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|vk| {
            // SAFETY: reads key state only.
            (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16) & 0x8000 != 0
        })
    }

    fn send_copy(&mut self, target: &Target) -> Result<(), KeyError> {
        // Re-check right before the input: Ctrl+C must not land in another window.
        // SAFETY: no arguments.
        if hwnd_raw(unsafe { GetForegroundWindow() }) != Some(target.hwnd) {
            return Err(KeyError::ForegroundChanged);
        }
        let c = VIRTUAL_KEY(u16::from(b'C'));
        let inputs = [key(VK_CONTROL, false), key(c, false), key(c, true), key(VK_CONTROL, true)];
        let size = std::mem::size_of::<INPUT>() as i32;
        // SAFETY: slice of fully initialised INPUT structs with the matching size.
        let sent = unsafe { SendInput(&inputs, size) } as usize;
        // Note: UIPI blocking (elevated target) is silent; it shows up as a copy timeout.
        if sent == inputs.len() {
            return Ok(());
        }
        // Partial injection: release only the keys we pressed and did not release.
        let mut ups = Vec::new();
        if sent == 2 {
            ups.push(key(c, true));
        }
        if (1..=3).contains(&sent) {
            ups.push(key(VK_CONTROL, true));
        }
        if !ups.is_empty() {
            // SAFETY: as above.
            unsafe { SendInput(&ups, size) };
        }
        Err(KeyError::Blocked)
    }
}

/// Clipboard through a message-only owner window created on the worker thread.
struct Win32Clipboard {
    owner: HWND,
}

impl Win32Clipboard {
    fn new() -> Option<Self> {
        // SAFETY: predefined STATIC class, message-only parent; destroyed in Drop on this thread.
        let owner = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .ok()?;
        Some(Self { owner })
    }

    fn open(&self) -> Result<Open, ClipError> {
        // SAFETY: owner is a live window of this thread.
        unsafe { OpenClipboard(Some(self.owner)) }.map(|_| Open).map_err(|_| ClipError::Busy)
    }
}

impl Drop for Win32Clipboard {
    fn drop(&mut self) {
        // SAFETY: our own window, same thread.
        let _ = unsafe { DestroyWindow(self.owner) };
    }
}

/// An open clipboard; closed on drop (every path, including errors).
struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: only constructed after a successful OpenClipboard.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Process of the clipboard owner window. Needs no open clipboard.
fn owner_pid() -> Option<u32> {
    // SAFETY: GetClipboardOwner has no arguments; the pid out pointer is valid.
    unsafe {
        let h = GetClipboardOwner().ok().filter(|h| !h.0.is_null())?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// The owner window does not answer messages: rendering a delayed format would hang us.
fn owner_hung() -> bool {
    // SAFETY: as above; IsHungAppWindow tolerates any handle.
    unsafe { GetClipboardOwner().ok().filter(|h| !h.0.is_null()).is_some_and(|h| IsHungAppWindow(h).as_bool()) }
}

fn os_error() -> ClipError {
    // SAFETY: no arguments.
    ClipError::Os(unsafe { GetLastError() }.0 as i32)
}

/// Copies the bytes of a memory handle. Caller holds the clipboard open.
fn global_bytes(h: HANDLE, max: usize) -> Result<Vec<u8>, ClipError> {
    let g = HGLOBAL(h.0);
    // SAFETY: handle came from GetClipboardData; lock/unlock paired; copy bounded by GlobalSize.
    unsafe {
        let size = GlobalSize(g);
        if size > max {
            return Err(ClipError::TooBig);
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return Err(os_error());
        }
        let v = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(g);
        Ok(v)
    }
}

/// `CF_UNICODETEXT` up to the first NUL, at most `max_units`. Caller holds the clipboard open.
fn current_text(max_units: usize) -> Result<Option<Vec<u16>>, ClipError> {
    // SAFETY: clipboard is open; handle locked and unlocked; reads bounded by GlobalSize.
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return Ok(None);
        }
        let Ok(h) = GetClipboardData(CF_UNICODETEXT) else { return Ok(None) };
        let g = HGLOBAL(h.0);
        let n = (GlobalSize(g) / 2).min(max_units);
        let p = GlobalLock(g) as *const u16;
        if p.is_null() {
            return Err(os_error());
        }
        let units = utf16_until_nul(std::slice::from_raw_parts(p, n)).to_vec();
        let _ = GlobalUnlock(g);
        Ok(Some(units))
    }
}

fn put_global(format: u32, bytes: &[u8]) -> Result<(), ClipError> {
    // SAFETY: fresh allocation, filled within its size; ownership passes to the system on success.
    unsafe {
        // A zero-size handle cannot be locked; one zeroed byte stands in for empty data.
        let g = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1)).map_err(|_| os_error())?;
        if !bytes.is_empty() {
            let p = GlobalLock(g) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(g));
                return Err(os_error());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(g);
        }
        if SetClipboardData(format, Some(HANDLE(g.0))).is_err() {
            let e = os_error();
            let _ = GlobalFree(Some(g));
            return Err(e);
        }
        Ok(())
    }
}

/// Registered formats Windows reads to keep content out of history and cloud sync.
pub(crate) const HISTORY_EXCLUSION: &[(windows::core::PCWSTR, &[u8])] = &[
    (windows::core::w!("ExcludeClipboardContentFromMonitorProcessing"), &[0]),
    (windows::core::w!("CanIncludeInClipboardHistory"), &[0, 0, 0, 0]),
    (windows::core::w!("CanUploadToCloudClipboard"), &[0, 0, 0, 0]),
];

fn put_enh_metafile(bytes: &[u8]) -> Result<(), ClipError> {
    // SAFETY: metafile created from our saved bits; ownership passes to the system on success.
    unsafe {
        let m = SetEnhMetaFileBits(bytes);
        if m.is_invalid() {
            return Err(os_error());
        }
        if SetClipboardData(CF_ENHMETAFILE, Some(HANDLE(m.0))).is_err() {
            let e = os_error();
            let _ = DeleteEnhMetaFile(Some(m));
            return Err(e);
        }
        Ok(())
    }
}

impl Clipboard for Win32Clipboard {
    fn sequence(&mut self) -> u32 {
        // SAFETY: no arguments.
        unsafe { GetClipboardSequenceNumber() }
    }

    fn snapshot(&mut self, max_bytes: usize) -> Result<Snapshot, ClipError> {
        if owner_hung() {
            return Err(ClipError::Busy);
        }
        let _open = self.open()?;
        // SAFETY: clipboard is open for every call below.
        unsafe {
            let seq = GetClipboardSequenceNumber();
            let owner = owner_pid();
            let mut formats = Vec::new();
            SetLastError(WIN32_ERROR(0));
            let mut f = EnumClipboardFormats(0);
            while f != 0 {
                formats.push(f);
                f = EnumClipboardFormats(f);
            }
            if GetLastError().0 != 0 {
                return Err(os_error());
            }
            let plan = plan_snapshot(&formats).map_err(|u| ClipError::Unrestorable(u.format))?;
            let mut items = Vec::with_capacity(plan.len());
            let mut dropped = Vec::new();
            let mut total = 0usize;
            for (format, how) in plan {
                let data = match how {
                    SaveAs::Synthesized => continue,
                    SaveAs::Global => {
                        // Policy: a listed format the owner cannot render is dropped (nobody
                        // can paste it either) and the report says RestoredPartial.
                        let Ok(h) = GetClipboardData(format) else {
                            dropped.push(format);
                            continue;
                        };
                        SavedData::Global(global_bytes(h, max_bytes.saturating_sub(total))?)
                    }
                    SaveAs::EnhMetafile => {
                        let Ok(h) = GetClipboardData(format) else {
                            dropped.push(format);
                            continue;
                        };
                        let m = HENHMETAFILE(h.0);
                        let n = GetEnhMetaFileBits(m, None) as usize;
                        if n == 0 {
                            dropped.push(format);
                            continue;
                        }
                        if n > max_bytes.saturating_sub(total) {
                            return Err(ClipError::TooBig);
                        }
                        let mut buf = vec![0u8; n];
                        if GetEnhMetaFileBits(m, Some(&mut buf)) as usize != n {
                            dropped.push(format);
                            continue;
                        }
                        SavedData::EnhMetafile(buf)
                    }
                };
                total += data.len();
                items.push((format, data));
            }
            Ok(Snapshot { items, seq, owner_pid: owner, dropped })
        }
    }

    fn read_text(&mut self, max_units: usize) -> Result<TextRead, ClipError> {
        let _open = self.open()?;
        // SAFETY: clipboard is open.
        let seq = unsafe { GetClipboardSequenceNumber() };
        Ok(TextRead { units: current_text(max_units)?, seq, owner_pid: owner_pid() })
    }

    fn restore_if(
        &mut self,
        snap: &Snapshot,
        max_units: usize,
        decide: &mut dyn FnMut(&CurrentView) -> RestoreDecision,
    ) -> Result<RestoreDecision, ClipError> {
        let _open = self.open()?;
        // SAFETY: clipboard is open for the whole decision and write: nobody can write between.
        let seq = unsafe { GetClipboardSequenceNumber() };
        let view = CurrentView { seq, text: current_text(max_units)?, owner_pid: owner_pid() };
        let d = decide(&view);
        if d != RestoreDecision::Write {
            return Ok(d);
        }
        // SAFETY: clipboard is open; we own it after EmptyClipboard.
        unsafe { EmptyClipboard() }.map_err(|_| os_error())?;
        let mut first_err = None;
        for (format, data) in &snap.items {
            let r = match data {
                SavedData::Global(b) => put_global(*format, b),
                SavedData::EnhMetafile(b) => put_enh_metafile(b),
            };
            if let Err(e) = r {
                first_err.get_or_insert(e);
            }
        }
        // Keep our write out of Clipboard History, cloud clipboard and clipboard managers.
        // Best effort: a failure here does not undo the restore. An empty original stays empty.
        let markers = if snap.items.is_empty() { &[][..] } else { HISTORY_EXCLUSION };
        for (name, data) in markers {
            // SAFETY: valid NUL-terminated wide string literals.
            let f = unsafe { RegisterClipboardFormatW(*name) };
            if f != 0 && !snap.items.iter().any(|(id, _)| *id == f) {
                let _ = put_global(f, data);
            }
        }
        match first_err {
            None => Ok(d),
            Some(e) => Err(e),
        }
    }
}
