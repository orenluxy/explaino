//! The Win32 calls the glue needs and no pure crate has: clipboard write, open a URL, probe a
//! hotkey, the single-instance mutex. Each function is small and does one thing; the rules they
//! follow are in the pure modules (`hotkeys`, `lifecycle`) and in `appcore::ports`.
//!
//! UNVERIFIED at runtime: type-checked from Linux only. Windows CI is the first real run.

use appcore::ports::{PortError, ProbeResult};
use shell::hotkey::Hotkey;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, GlobalFree, ERROR_ALREADY_EXISTS, HANDLE, HWND};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::hotkeys::probe_from_error;

/// `MOD_NOREPEAT`, the same flag the hotkey service uses.
const MOD_NOREPEAT: u32 = 0x4000;
/// A hotkey id nobody else of this process uses (the service uses 1 and 2).
// Same id on every probe thread: hotkey ids are per thread, so the id does not matter. Two probes of the SAME
// combination at once still collide at the system level (the second reads InUse); documented in TAURI-NOTES.
const PROBE_ID: i32 = 0x7E57;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Put `text` on the clipboard as Unicode text. `owner` is a window handle of this process:
/// with no owner `SetClipboardData` fails after `EmptyClipboard`.
/// Blocking (the clipboard may be held by another program for a moment): call it off the UI thread.
pub fn copy_text(owner: isize, text: &str) -> Result<(), PortError> {
    let units = wide(text);
    let bytes = units.len() * 2;
    // SAFETY: the clipboard is opened and closed in this block; the global block is filled within its
    // size and handed to the system only when `SetClipboardData` succeeds, otherwise freed here.
    unsafe {
        // Allocate and fill FIRST: an allocation failure must not leave the user's clipboard emptied.
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|_| PortError)?;
        let p = GlobalLock(g) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(g));
            return Err(PortError);
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
        let _ = GlobalUnlock(g);

        let owner = (owner != 0).then_some(HWND(owner as *mut core::ffi::c_void));
        // The clipboard can be busy: a few short retries.
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(owner).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !opened {
            let _ = GlobalFree(Some(g));
            return Err(PortError);
        }
        let result = (|| {
            EmptyClipboard().map_err(|_| PortError)?;
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(g.0))).map_err(|_| PortError)?;
            Ok(())
        })();
        if result.is_err() {
            // The system owns the block only after a successful `SetClipboardData`.
            let _ = GlobalFree(Some(g));
        }
        let _ = CloseClipboard();
        result
    }
}

/// Open an http(s) URL in the default browser. The caller (`appcore`) has validated the URL.
pub fn open_url(url: &str) -> Result<(), PortError> {
    let target = wide(url);
    // ShellExecuteW wants COM on the calling thread; this runs on a pool thread that has none.
    // SAFETY: CoInitializeEx/CoUninitialize are paired only when this call initialized COM
    // (S_OK or S_FALSE); a thread already in another mode (RPC_E_CHANGED_MODE) is left alone.
    // The string pointers are NUL-terminated buffers that live through the call.
    let r = unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let r = ShellExecuteW(None, w!("open"), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        if com {
            CoUninitialize();
        }
        r
    };
    // ShellExecuteW returns a value greater than 32 on success.
    if (r.0 as isize) > 32 {
        Ok(())
    } else {
        Err(PortError)
    }
}

/// Try to take `hotkey` on a scratch thread and give it back at once. The thread matters:
/// `RegisterHotKey` binds to the calling thread.
pub fn probe_hotkey(hotkey: &Hotkey) -> ProbeResult {
    let (mods, vk) = (hotkey.modifiers.to_win32() | MOD_NOREPEAT, hotkey.key.vk);
    let joined = std::thread::Builder::new().name("hotkey-probe".into()).spawn(move || {
        // SAFETY: registers and releases on this thread; the id and keys are plain integers.
        unsafe {
            match RegisterHotKey(None, PROBE_ID, HOT_KEY_MODIFIERS(mods), vk) {
                Ok(()) => {
                    let _ = UnregisterHotKey(None, PROBE_ID);
                    ProbeResult::Free
                }
                Err(_) => probe_from_error(GetLastError().0),
            }
        }
    });
    match joined.map(|h| h.join()) {
        Ok(Ok(r)) => r,
        _ => ProbeResult::Os(0),
    }
}

/// Turn off the DWM show/hide animation of a window, so a hidden window leaves the screen at once
/// (the region overlay is hidden right before a capture). A failure leaves the animation; the host
/// still waits `REGION_HIDE_SETTLE`.
pub fn disable_transitions(hwnd: isize) {
    let on = windows::core::BOOL(1);
    // SAFETY: passes a pointer to a local BOOL and its size, as the API requires; the handle is one of ours.
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(hwnd as *mut core::ffi::c_void),
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &on as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<windows::core::BOOL>() as u32,
        );
    }
}

/// Holds the named mutex for the life of the process. Dropping it releases the name.
pub struct InstanceGuard(HANDLE);

// SAFETY: a mutex handle may be closed from any thread.
unsafe impl Send for InstanceGuard {}
unsafe impl Sync for InstanceGuard {}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateMutexW and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// `Some(guard)` = this is the primary instance. `None` = another instance holds the name
/// (or the mutex could not be made: then do not start a second app, the safe side).
/// One attempt; `run.rs` retries through `lifecycle::acquire_with_retry` because a quit-then-relaunch
/// finds the old process still holding the name for a moment.
pub fn primary_instance(name: &str) -> Option<InstanceGuard> {
    let n = wide(name);
    // SAFETY: `n` is NUL-terminated and lives through the call.
    unsafe {
        let h = CreateMutexW(None, false, PCWSTR(n.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return None;
        }
        Some(InstanceGuard(h))
    }
}
