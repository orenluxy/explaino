//! Windows probes. Compiled only on Windows. Read-only: registry reads and monitor queries.
//! Nothing here reads window titles, user text, or files.

use std::ffi::c_void;

use windows::core::{w, PCWSTR};
use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::System::Time::GetDynamicTimeZoneInformation;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};

use crate::{Outcome, Probe};

pub fn probes() -> Vec<Box<dyn Probe>> {
    vec![
        Box::new(WebView2),
        Box::new(SmartAppControl),
        Box::new(MonitorsDpi),
        Box::new(OsBuild),
        Box::new(Locale),
        Box::new(TimeZone),
    ]
}

// ------------------------------------------------------------------ registry helpers

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;

/// Result of one registry read. `Missing` is a normal answer; `Error` carries the Win32 code.
enum Reg<T> {
    Found(T),
    Missing,
    Error(u32),
}

/// Read a REG_SZ value of any length (two calls: ask the size, then read; retried once if it grew).
fn reg_string(root: HKEY, subkey: PCWSTR, value: PCWSTR) -> Reg<String> {
    let mut cap_bytes = 512u32;
    for _ in 0..3 {
        let mut buf = vec![0u16; (cap_bytes as usize / 2) + 1];
        let mut len = cap_bytes;
        // SAFETY: buf holds at least `len` bytes; len is the buffer size in bytes and receives the needed size.
        let rc = unsafe {
            RegGetValueW(root, subkey, value, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut c_void), Some(&mut len))
        };
        match rc.0 {
            0 => {
                let chars = (len as usize / 2).saturating_sub(1).min(buf.len());
                return Reg::Found(String::from_utf16_lossy(&buf[..chars]));
            }
            ERROR_FILE_NOT_FOUND => return Reg::Missing,
            ERROR_MORE_DATA => cap_bytes = len.max(cap_bytes.saturating_mul(2)),
            other => return Reg::Error(other),
        }
    }
    Reg::Error(ERROR_MORE_DATA)
}

/// Read a REG_DWORD value.
fn reg_dword(root: HKEY, subkey: PCWSTR, value: PCWSTR) -> Reg<u32> {
    let mut data = 0u32;
    let mut len = 4u32;
    // SAFETY: data is a 4-byte DWORD, len says 4.
    let rc = unsafe {
        RegGetValueW(root, subkey, value, RRF_RT_REG_DWORD, None, Some(&mut data as *mut u32 as *mut c_void), Some(&mut len))
    };
    match rc.0 {
        0 => Reg::Found(data),
        ERROR_FILE_NOT_FOUND => Reg::Missing,
        other => Reg::Error(other),
    }
}

fn found<T>(r: Reg<T>) -> Option<T> {
    match r {
        Reg::Found(v) => Some(v),
        _ => None,
    }
}

// ------------------------------------------------------------------ WebView2

struct WebView2;

impl Probe for WebView2 {
    fn name(&self) -> &'static str {
        "webview2"
    }
    fn run(&self) -> Outcome {
        // Evergreen runtime client id; the `pv` value is the installed version.
        let machine = w!(r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}");
        let user = w!(r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}");
        let mut error: Option<u32> = None;
        for (root, key, scope) in [(HKEY_LOCAL_MACHINE, machine, "per-machine"), (HKEY_CURRENT_USER, user, "per-user")] {
            match reg_string(root, key, w!("pv")) {
                Reg::Found(v) if !v.is_empty() && v != "0.0.0.0" => return Outcome::ok(format!("runtime {v} ({scope} install)")),
                Reg::Error(code) => error = Some(code),
                _ => {}
            }
        }
        match error {
            // A read error is not proof that the runtime is missing.
            Some(code) => Outcome::unknown(format!("registry read failed (Win32 error {code}); runtime state not known")),
            None => Outcome::fail("runtime not found in the registry"),
        }
    }
}

// ------------------------------------------------------------------ Smart App Control

struct SmartAppControl;

impl Probe for SmartAppControl {
    fn name(&self) -> &'static str {
        "smart_app_control"
    }
    fn run(&self) -> Outcome {
        let state = reg_dword(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\CI\Policy"),
            w!("VerifiedAndReputablePolicyState"),
        );
        // On or evaluation both can block an unsigned installer, so they are failures for a beta check.
        match state {
            Reg::Found(0) => Outcome::ok("off"),
            Reg::Found(1) => Outcome::fail("on (enforced): unsigned apps and installers are blocked"),
            Reg::Found(2) => Outcome::fail("evaluation mode: it may start blocking unsigned apps and installers"),
            Reg::Found(n) => Outcome::unknown(format!("unrecognised state value {n}")),
            Reg::Missing => Outcome::unknown("state value not present (older Windows, or not exposed)"),
            Reg::Error(code) => Outcome::unknown(format!("registry read failed (Win32 error {code})")),
        }
    }
}

// ------------------------------------------------------------------ monitors and DPI

struct MonitorsDpi;

struct MonitorLine {
    width: i32,
    height: i32,
    dpi: Option<u32>,
}

unsafe extern "system" fn collect_monitor(h: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: data is the pointer to the Vec passed by `run` below, alive for the whole enumeration.
    let list = unsafe { &mut *(data.0 as *mut Vec<MonitorLine>) };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: info is initialised with its size.
    let got = unsafe { GetMonitorInfoW(h, &mut info) }.as_bool();
    let (mut dx, mut dy) = (0u32, 0u32);
    // SAFETY: out-pointers are valid for the call.
    let dpi = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.ok().map(|_| dx);
    let r = info.rcMonitor;
    list.push(MonitorLine {
        width: if got { r.right - r.left } else { 0 },
        height: if got { r.bottom - r.top } else { 0 },
        dpi,
    });
    BOOL(1)
}

impl Probe for MonitorsDpi {
    fn name(&self) -> &'static str {
        "monitors_dpi"
    }
    fn run(&self) -> Outcome {
        // Resolution is virtualised for a DPI-unaware thread (it would report the scaled size). Each probe runs on its
        // own thread, so switching this thread to per-monitor-aware affects nothing else; it is switched back after.
        // SAFETY: plain Win32 call with a constant context; a null return means it failed.
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let aware = !previous.0.is_null();
        let mut list: Vec<MonitorLine> = Vec::new();
        // SAFETY: the callback only touches `list`, which outlives the call.
        let ok = unsafe {
            EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut list as *mut Vec<MonitorLine> as isize))
        }
        .as_bool();
        if aware {
            // SAFETY: restores the context the call above returned.
            unsafe { SetThreadDpiAwarenessContext(previous) };
        }
        if !ok || list.is_empty() {
            return Outcome::fail("the system returned no monitors");
        }
        let parts: Vec<String> = list
            .iter()
            .enumerate()
            .map(|(i, m)| match m.dpi {
                Some(d) => format!("#{} {}x{} at {} dpi ({}%)", i + 1, m.width, m.height, d, d * 100 / 96),
                None => format!("#{} {}x{} dpi unreadable", i + 1, m.width, m.height),
            })
            .collect();
        let unread = list.iter().any(|m| m.dpi.is_none());
        let text = format!("{} monitor(s): {}", list.len(), parts.join("; "));
        if !aware {
            // Could not read per-monitor aware: sizes and dpi may be scaled (virtualised) values.
            Outcome::unknown(format!("{text}; sizes may be virtualised (could not switch to DPI-aware reading)"))
        } else if unread {
            Outcome::unknown(text)
        } else {
            Outcome::ok(format!("{text}; read DPI-aware"))
        }
    }
}

// ------------------------------------------------------------------ OS build, locale, time zone

struct OsBuild;

impl Probe for OsBuild {
    fn name(&self) -> &'static str {
        "os_build"
    }
    fn run(&self) -> Outcome {
        let key = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let Some(build) = found(reg_string(HKEY_LOCAL_MACHINE, key, w!("CurrentBuild"))) else {
            return Outcome::unknown("CurrentBuild not readable from the registry");
        };
        let ubr = found(reg_dword(HKEY_LOCAL_MACHINE, key, w!("UBR")));
        let display = found(reg_string(HKEY_LOCAL_MACHINE, key, w!("DisplayVersion")));
        let mut text = format!("Windows build {build}");
        if let Some(u) = ubr {
            text.push_str(&format!(".{u}"));
        }
        if let Some(d) = display {
            text.push_str(&format!(" ({d})"));
        }
        Outcome::ok(text)
    }
}

struct Locale;

impl Probe for Locale {
    fn name(&self) -> &'static str {
        "locale"
    }
    fn run(&self) -> Outcome {
        let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
        // SAFETY: buf is a valid writable slice.
        let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
        if n <= 1 {
            return Outcome::unknown("locale name not available");
        }
        Outcome::ok(String::from_utf16_lossy(&buf[..(n as usize - 1)]))
    }
}

struct TimeZone;

impl Probe for TimeZone {
    fn name(&self) -> &'static str {
        "time_zone"
    }
    fn run(&self) -> Outcome {
        let mut tz = Default::default();
        // SAFETY: tz is a valid out-struct.
        let rc = unsafe { GetDynamicTimeZoneInformation(&mut tz) };
        if rc == u32::MAX {
            return Outcome::unknown("time zone not available");
        }
        let end = tz.TimeZoneKeyName.iter().position(|&c| c == 0).unwrap_or(tz.TimeZoneKeyName.len());
        let name = String::from_utf16_lossy(&tz.TimeZoneKeyName[..end]);
        if name.is_empty() {
            return Outcome::unknown("time zone name empty");
        }
        // Bias is minutes west of UTC.
        let east = -(tz.Bias);
        Outcome::ok(format!("{name} (UTC{:+}:{:02})", east / 60, (east % 60).abs()))
    }
}
