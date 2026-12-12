//! Foreground window facts and monitor list (Windows only). T7.
//!
//! Title, process name, visible rect (DWM extended frame bounds, no invisible resize border),
//! monitor rect and effective DPI. The URL is NOT read here: `WindowInfo::url` stays `None`
//! and the browser address bar is a `geometry::UrlSource` hook that T8 fills through UIA.
//! Nothing here logs or stores titles.
//!
//! `process_name` is empty when the process cannot be opened or queried; `capture_with` treats
//! that as unknown and refuses to capture (fail closed). Known open risk, not fixed here:
//! UWP / packaged apps may report `ApplicationFrameHost.exe` as the window's process, so a
//! process rule for the real app does not match; title and URL rules still apply.

use crate::blocklist::WindowInfo;
use crate::geometry::{CaptureError, WindowFacts, ZWindow};
use contracts::Rect;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, GetDpiForMonitor, GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

/// One display: physical rect in virtual-screen coordinates and effective DPI (96 = 100%).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorInfo {
    pub rect: Rect,
    pub dpi: u32,
}

/// Make this process PerMonitorV2 DPI aware. The shipped app declares it in its manifest;
/// this call is for test binaries and tools. Returns `false` when the awareness was already
/// set (the manifest wins) or the call failed. Without it, every rect below is virtualized.
pub fn ensure_per_monitor_v2() -> bool {
    // SAFETY: plain Win32 call with a constant context handle.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() }
}

/// `true` when the calling thread runs PerMonitorV2. Capture refuses otherwise, because every
/// rect and pixel would be DPI-virtualized.
pub fn is_per_monitor_v2() -> bool {
    // SAFETY: plain Win32 calls with handles returned by the OS.
    unsafe {
        AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).as_bool()
    }
}

fn to_rect(r: &RECT) -> Rect {
    Rect { x: r.left, y: r.top, width: (r.right - r.left).max(0) as u32, height: (r.bottom - r.top).max(0) as u32 }
}

fn monitor_dpi(m: HMONITOR) -> u32 {
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: valid monitor handle, valid out pointers.
    match unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) if x > 0 => x,
        _ => 96,
    }
}

fn monitor_rect(m: HMONITOR) -> Option<Rect> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: cbSize is set, pointer valid for the call.
    unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool().then(|| to_rect(&mi.rcMonitor))
}

fn process_name(hwnd: HWND) -> String {
    let mut pid = 0u32;
    // SAFETY: valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return String::new();
    }
    // SAFETY: handle is closed below; buffer length is passed in `len`.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        // Same shape as the blocklist expects: the file name; it drops `.exe` and case itself.
        path.rsplit(['\\', '/']).next().unwrap_or("").to_string()
    }
}

fn window_title(hwnd: HWND) -> String {
    // SAFETY: the buffer is sized from the reported length (+1 for the terminator).
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn visible_rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: out buffer is exactly one RECT.
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() {
        // SAFETY: valid out pointer.
        unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    }
    Some(to_rect(&r))
}

/// Facts about the current foreground window. `Err(NoWindow)` for none, minimized or invisible.
pub fn foreground_facts() -> Result<WindowFacts, CaptureError> {
    // SAFETY: no arguments.
    let hwnd = unsafe { GetForegroundWindow() };
    facts_for(hwnd)
}

/// Facts about the window with this raw handle value (a `Target::hwnd`). Same errors as
/// [`foreground_facts`]; a handle that is gone or no longer valid is `NoWindow`.
pub fn facts_of(raw: isize) -> Result<WindowFacts, CaptureError> {
    facts_for(HWND(raw as *mut _))
}

fn facts_for(hwnd: HWND) -> Result<WindowFacts, CaptureError> {
    // SAFETY: all calls take the handle we were given; failures are mapped to errors.
    unsafe {
        if hwnd.0.is_null() || IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return Err(CaptureError::NoWindow);
        }
        let rect = visible_rect(hwnd).ok_or(CaptureError::NoWindow)?;
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let monitor = monitor_rect(mon).ok_or(CaptureError::NoWindow)?;
        Ok(WindowFacts {
            info: WindowInfo { process_name: process_name(hwnd), title: window_title(hwnd), url: None },
            rect,
            monitor,
            dpi: monitor_dpi(mon),
        })
    }
}

/// Process id of the foreground window (`None` when there is none).
pub fn foreground_pid() -> Option<u32> {
    // SAFETY: no arguments; the out pointer is valid for the call.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// The id of this process, to recognise our own windows.
pub fn own_pid() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetCurrentProcessId() }
}

/// Most windows `enumerate` lists. A desktop with more is refused (fail closed), not cut.
const MAX_WINDOWS: usize = 512;

fn is_cloaked(hwnd: HWND) -> bool {
    let mut v = 0u32;
    // SAFETY: out buffer is exactly one u32.
    let r = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut v as *mut u32 as *mut _, 4) };
    r.is_ok() && v != 0
}

/// Every top-level window that is on screen (visible, not minimized, not cloaked, with area),
/// FRONT TO BACK. `ZWindow::opaque` is false for layered or click-through windows, which do not
/// hide what lies under them. Reads no pixels. The URL is not read (`None`): a browser window
/// that is not in front is judged by process and title only.
/// `Err(TooLarge)` when more than `MAX_WINDOWS` qualify; `Err(Grab)` when the OS enumeration fails.
pub fn enumerate() -> Result<Vec<ZWindow>, CaptureError> {
    struct Acc {
        out: Vec<ZWindow>,
        over: bool,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `Acc` on the caller's stack for the whole enumeration.
        let acc = unsafe { &mut *(data.0 as *mut Acc) };
        // SAFETY: plain Win32 calls with the handle the OS just gave us.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_cloaked(hwnd) {
                return BOOL::from(true);
            }
            let Some(rect) = visible_rect(hwnd) else { return BOOL::from(true) };
            if rect.width == 0 || rect.height == 0 {
                return BOOL::from(true);
            }
            if acc.out.len() >= MAX_WINDOWS {
                acc.over = true;
                return BOOL::from(false);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let opaque = ex & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) == 0;
            acc.out.push(ZWindow {
                info: WindowInfo { process_name: process_name(hwnd), title: window_title(hwnd), url: None },
                pid,
                hwnd: hwnd.0 as isize,
                rect,
                opaque,
            });
        }
        BOOL::from(true)
    }
    let mut acc = Acc { out: Vec::new(), over: false };
    // SAFETY: the callback and the pointer outlive the call.
    let r = unsafe { EnumWindows(Some(each), LPARAM(&mut acc as *mut Acc as isize)) };
    if acc.over {
        return Err(CaptureError::TooLarge);
    }
    r.map_err(|_| CaptureError::Grab("window enumeration failed".into()))?;
    Ok(acc.out)
}

/// All displays, for region marking (V6) and the owner self-test.
pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Vec` passed below, alive for the whole enumeration.
        let out = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        if let Some(rect) = monitor_rect(m) {
            out.push(MonitorInfo { rect, dpi: monitor_dpi(m) });
        }
        BOOL::from(true)
    }
    let mut out: Vec<MonitorInfo> = Vec::new();
    // SAFETY: callback and pointer outlive the call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}
