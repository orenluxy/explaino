// Owner: T8
//! UI Automation side of the selection reader, and the browser URL (best effort).
//! Windows only. Every UIA call runs on a worker thread in the COM multithreaded apartment,
//! never on a UI thread (a UIA client call into our own windows from a UI thread can deadlock).

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationValuePattern, SupportedTextSelection_None, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_TextPatternId,
    UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW, GetWindowThreadProcessId,
    SendMessageTimeoutW, GA_ROOT, GUITHREADINFO, GWL_STYLE, SMTO_ABORTIFHUNG, SMTO_BLOCK,
};

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::selection_core::flow::{run_with_deadline, FocusInfo, ProbeError, Target, UiaProvider, UiaSelection};
use crate::selection_core::hygiene::units_needed;
use crate::selection_core::password::{edit_style_applies, EditSignal, PasswordSignals};
use crate::selection_core::url::{address_bar_query, browser_kind, clean_address_value};

const ES_PASSWORD: i32 = 0x0020;
const EM_GETPASSWORDCHAR: u32 = 0x00D2;
/// Milliseconds UIA may wait for a provider per call (a hung app must not hang us).
const UIA_TIMEOUT_MS: u32 = 500;
/// Parent steps we walk up to find a real window handle for the focused element.
const MAX_PARENT_STEPS: usize = 32;
/// Total time for that walk; past it the root is unknown and the focus check fails closed.
const PARENT_WALK_BUDGET: Duration = Duration::from_millis(400);
/// The caller of `browser_url` waits at most this long.
const URL_DEADLINE: Duration = Duration::from_millis(1_500);

/// COM for the current thread (multithreaded apartment); undone on drop when we started it.
pub(crate) struct ComScope(bool);

impl ComScope {
    pub(crate) fn enter() -> Self {
        // SAFETY: plain COM initialisation of the current thread; balanced in Drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        ComScope(hr.is_ok())
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful CoInitializeEx in `enter` on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn hwnd_raw(h: HWND) -> Option<isize> {
    if h.0.is_null() {
        None
    } else {
        Some(h.0 as isize)
    }
}

pub(crate) fn hwnd_from(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: buffer is valid for its length; the call writes at most that many units.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn automation() -> Option<IUIAutomation> {
    // SAFETY: COM is initialised by the caller (ComScope); CUIAutomation8 is the system UIA client.
    let a: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.ok()?;
    if let Ok(a2) = a.cast::<IUIAutomation2>() {
        // SAFETY: setters on a valid interface.
        unsafe {
            let _ = a2.SetConnectionTimeout(UIA_TIMEOUT_MS);
            let _ = a2.SetTransactionTimeout(UIA_TIMEOUT_MS);
        }
    }
    Some(a)
}

/// The focused Win32 window of the target's GUI thread (works across processes, no attach).
fn win32_focus(target: HWND) -> Option<HWND> {
    // SAFETY: GetWindowThreadProcessId tolerates any handle; GUITHREADINFO is sized as required.
    unsafe {
        let tid = GetWindowThreadProcessId(target, None);
        if tid == 0 {
            return None;
        }
        let mut gti = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(tid, &mut gti).ok()?;
        if gti.hwndFocus.0.is_null() {
            None
        } else {
            Some(gti.hwndFocus)
        }
    }
}

/// Win32 view of the focused window (see `EditSignal`).
fn edit_signal(focus: Option<HWND>) -> EditSignal {
    let Some(h) = focus else { return EditSignal::Unknown };
    if !edit_style_applies(&class_name(h)) {
        return EditSignal::NotAnEdit;
    }
    // SAFETY: reading a style word and sending a message without pointers; bounded by timeout.
    unsafe {
        let style = GetWindowLongW(h, GWL_STYLE);
        if style & ES_PASSWORD != 0 {
            return EditSignal::Password;
        }
        let mut result: usize = 0;
        let ok = SendMessageTimeoutW(
            h,
            EM_GETPASSWORDCHAR,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            200,
            Some(&mut result),
        );
        if ok.0 == 0 {
            return EditSignal::Unknown;
        }
        if result != 0 {
            EditSignal::Password
        } else {
            EditSignal::EditNotPassword
        }
    }
}

/// Real UIA provider. Holds the focused element between `focus_info` and `text_selection`,
/// so both calls look at the same element.
pub(crate) struct UiaReader {
    automation: Option<IUIAutomation>,
    focused: Option<IUIAutomationElement>,
}

impl UiaReader {
    /// Call on a thread that holds a `ComScope`.
    pub(crate) fn new() -> Self {
        Self { automation: automation(), focused: None }
    }

    fn element_root(&self, el: &IUIAutomationElement) -> Option<isize> {
        let a = self.automation.as_ref()?;
        // SAFETY: valid COM interfaces; every call is checked.
        unsafe {
            let walker = a.ControlViewWalker().ok()?;
            let mut cur = el.clone();
            let start = Instant::now();
            for _ in 0..MAX_PARENT_STEPS {
                if start.elapsed() > PARENT_WALK_BUDGET {
                    return None;
                }
                if let Ok(h) = cur.CurrentNativeWindowHandle() {
                    if !h.0.is_null() {
                        return hwnd_raw(GetAncestor(h, GA_ROOT));
                    }
                }
                cur = walker.GetParentElement(&cur).ok()?;
            }
        }
        None
    }
}

impl UiaProvider for UiaReader {
    fn focus_info(&mut self, target: &Target) -> FocusInfo {
        let target_h = hwnd_from(target.hwnd);
        // SAFETY: no arguments.
        let foreground_hwnd = hwnd_raw(unsafe { GetForegroundWindow() });
        let w32 = win32_focus(target_h);

        self.focused = self.automation.as_ref().and_then(|a| {
            // SAFETY: valid interface.
            unsafe { a.GetFocusedElement() }.ok()
        });
        let focused_pid = self.focused.as_ref().and_then(|el| {
            // SAFETY: valid interface.
            unsafe { el.CurrentProcessId() }.ok().and_then(|p| u32::try_from(p).ok())
        });
        let uia_is_password = self.focused.as_ref().and_then(|el| {
            // SAFETY: valid interface.
            unsafe { el.CurrentIsPassword() }.ok().map(|b| b.as_bool())
        });
        // UIA only: the target thread's own focus window would always map back to the target
        // and prove nothing. Unknown root = the focus check fails closed.
        let focused_root_hwnd = self.focused.as_ref().and_then(|el| self.element_root(el));

        FocusInfo {
            foreground_hwnd,
            focused_root_hwnd,
            focused_pid,
            password: PasswordSignals { uia_is_password, edit: edit_signal(w32) },
        }
    }

    fn text_selection(&mut self, max_chars: usize) -> Result<UiaSelection, ProbeError> {
        let Some(el) = self.focused.as_ref() else { return Ok(UiaSelection::Unsupported) };
        let per_range = i32::try_from(units_needed(max_chars)).unwrap_or(i32::MAX);
        // SAFETY: valid COM interfaces; every call is checked.
        unsafe {
            let Ok(tp) = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) else {
                return Ok(UiaSelection::Unsupported);
            };
            if tp.SupportedTextSelection().map_err(|_| ProbeError)? == SupportedTextSelection_None {
                return Ok(UiaSelection::Unsupported);
            }
            let ranges = tp.GetSelection().map_err(|_| ProbeError)?;
            let n = ranges.Length().map_err(|_| ProbeError)?;
            let mut out = String::new();
            let mut units = 0usize;
            for i in 0..n {
                let r = ranges.GetElement(i).map_err(|_| ProbeError)?;
                let t: BSTR = r.GetText(per_range).map_err(|_| ProbeError)?;
                if t.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&String::from_utf16_lossy(&t));
                units += t.len();
                if units >= units_needed(max_chars) {
                    break;
                }
            }
            if out.is_empty() {
                Ok(UiaSelection::Empty)
            } else {
                Ok(UiaSelection::Text(out))
            }
        }
    }
}

/// The URL shown in the target browser window's address bar, or `None` when unsure
/// (not a known browser, bar not found, user typing in the bar, value not a web URL).
/// Runs UIA on its own thread and waits at most 1.5 s (then `None`; the thread finishes alone,
/// it has no side effects). Callable from any thread; on a UI thread it blocks up to 1.5 s.
pub fn browser_url(target: &Target) -> Option<String> {
    browser_kind(&target.process_name)?;
    let hwnd = target.hwnd;
    let process = target.process_name.clone();
    run_with_deadline(URL_DEADLINE, Arc::new(AtomicBool::new(false)), move |_, tx| {
        let _com = ComScope::enter();
        let _ = tx.send(read_address_bar(hwnd_from(hwnd), &process));
    })
    .flatten()
}

fn read_address_bar(hwnd: HWND, process: &str) -> Option<String> {
    let q = address_bar_query(browser_kind(process)?);
    let a = automation()?;
    // SAFETY: valid COM interfaces; every call is checked.
    unsafe {
        let root = a.ElementFromHandle(hwnd).ok()?;
        let is_edit = a.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0)).ok()?;
        let cond = match (q.class_name, q.automation_id) {
            (Some(c), _) => a.CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from(c)).ok()?,
            (None, Some(id)) => a.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id)).ok()?,
            (None, None) => return None,
        };
        let both = a.CreateAndCondition(&is_edit, &cond).ok()?;
        let bar = root.FindFirst(TreeScope_Descendants, &both).ok()?;
        let focused = bar.CurrentHasKeyboardFocus().ok()?.as_bool();
        let vp = bar.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
        let value: BSTR = vp.CurrentValue().ok()?;
        clean_address_value(&String::from_utf16_lossy(&value), focused)
    }
}
