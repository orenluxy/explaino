// Owner: T9
//! Popup and menu window flags as a pure description (Linux-testable) plus the Win32 application.
//!
//! The description is a plain struct. [`PopupFlags::ex_style`] turns it into `WS_EX_*` bits, [`PopupFlags::style`]
//! into `WS_*` bits. Tauri's window config (`decorations:false`, `alwaysOnTop`, `skipTaskbar`, `focus:false`) sets
//! most of this already; the Win32 part re-applies it so a drift in config shows up as a failing Windows test.

/// Window label of the answer popup in `src-tauri/tauri.conf.json`.
pub const WINDOW_LABEL: &str = "popup";

// Win32 constants, written out so the pure part needs no Windows crate.
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

/// What a shell window must look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupFlags {
    /// No title bar and no frame (`WS_POPUP`, no `WS_CAPTION`/`WS_THICKFRAME`).
    pub frameless: bool,
    /// Above normal windows (`WS_EX_TOPMOST`).
    pub always_on_top: bool,
    /// Clicking it does not take focus from the app the user is reading (`WS_EX_NOACTIVATE`).
    pub no_activate: bool,
    /// No taskbar button and no Alt+Tab entry (`WS_EX_TOOLWINDOW`, no `WS_EX_APPWINDOW`).
    pub no_taskbar_button: bool,
}

impl PopupFlags {
    /// The answer popup. It starts NOACTIVATE so the source app keeps focus (and its selection).
    /// Typing into the follow-up box needs focus: call [`PopupFlags::for_text_input`] when the box is clicked.
    pub const POPUP: PopupFlags =
        PopupFlags { frameless: true, always_on_top: true, no_activate: true, no_taskbar_button: true };

    /// The mini menu. It needs arrow keys and Escape (`ui/menu/keyboard.ts`), so it may take focus.
    /// UNVERIFIED: whether taking focus clears the selection of some apps; the capture runs before the menu opens.
    pub const MENU: PopupFlags =
        PopupFlags { frameless: true, always_on_top: true, no_activate: false, no_taskbar_button: true };

    /// The same window while the user types: focus allowed, everything else unchanged.
    pub const fn for_text_input(self) -> PopupFlags {
        PopupFlags { no_activate: false, ..self }
    }

    /// Extended style bits that must be set.
    pub fn ex_style(&self) -> u32 {
        let mut s = 0;
        if self.always_on_top {
            s |= WS_EX_TOPMOST;
        }
        if self.no_activate {
            s |= WS_EX_NOACTIVATE;
        }
        if self.no_taskbar_button {
            s |= WS_EX_TOOLWINDOW;
        }
        s
    }

    /// Extended style bits that must be clear.
    pub fn ex_style_forbidden(&self) -> u32 {
        let mut s = 0;
        if self.no_taskbar_button {
            s |= WS_EX_APPWINDOW;
        }
        if !self.no_activate {
            s |= WS_EX_NOACTIVATE;
        }
        s
    }

    /// Style bits that must be set / clear: `(set, clear)`.
    pub fn style(&self) -> (u32, u32) {
        if self.frameless {
            (WS_POPUP, WS_CAPTION | WS_THICKFRAME)
        } else {
            (0, 0)
        }
    }

    /// Apply to a style word: set the wanted bits, clear the forbidden ones.
    pub fn apply_ex(&self, current: u32) -> u32 {
        (current | self.ex_style()) & !self.ex_style_forbidden()
    }
    pub fn apply_style(&self, current: u32) -> u32 {
        let (set, clear) = self.style();
        (current | set) & !clear
    }
}

#[cfg(windows)]
pub mod win {
    //! UNVERIFIED: no Windows runtime here. Windows CI (T16) checks that the bits are really set.
    use super::PopupFlags;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };

    /// Apply the flags to a native window handle (`HWND` as `isize`, e.g. from Tauri's `hwnd()`).
    /// Returns the style words now in force: `(style, ex_style)`.
    pub fn apply(hwnd: isize, flags: &PopupFlags) -> (u32, u32) {
        let h = HWND(hwnd as *mut core::ffi::c_void);
        // SAFETY: plain style read/write and SetWindowPos on a window handle given by the caller.
        unsafe {
            let style = flags.apply_style(GetWindowLongPtrW(h, GWL_STYLE) as u32);
            let ex = flags.apply_ex(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            SetWindowLongPtrW(h, GWL_STYLE, style as isize);
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex as isize);
            let mut f = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED;
            if flags.always_on_top {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, f);
            } else {
                f |= SWP_NOZORDER;
                let _ = SetWindowPos(h, None, 0, 0, 0, 0, f);
            }
            (style, ex)
        }
    }

    /// Read the current `(style, ex_style)` words (for the Windows test and the self-test).
    pub fn read(hwnd: isize) -> (u32, u32) {
        let h = HWND(hwnd as *mut core::ffi::c_void);
        // SAFETY: plain reads.
        unsafe { (GetWindowLongPtrW(h, GWL_STYLE) as u32, GetWindowLongPtrW(h, GWL_EXSTYLE) as u32) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_has_every_required_flag() {
        let f = PopupFlags::POPUP;
        assert!(f.frameless && f.always_on_top && f.no_activate && f.no_taskbar_button);
        let ex = f.ex_style();
        assert_eq!(ex & WS_EX_NOACTIVATE, WS_EX_NOACTIVATE);
        assert_eq!(ex & WS_EX_TOPMOST, WS_EX_TOPMOST);
        assert_eq!(ex & WS_EX_TOOLWINDOW, WS_EX_TOOLWINDOW);
        assert_eq!(ex & WS_EX_APPWINDOW, 0);
        assert_eq!(f.style(), (WS_POPUP, WS_CAPTION | WS_THICKFRAME));
    }

    #[test]
    fn menu_may_take_focus() {
        let f = PopupFlags::MENU;
        assert_eq!(f.ex_style() & WS_EX_NOACTIVATE, 0);
        assert_eq!(f.ex_style_forbidden() & WS_EX_NOACTIVATE, WS_EX_NOACTIVATE);
        assert!(f.always_on_top && f.no_taskbar_button && f.frameless);
    }

    #[test]
    fn text_input_drops_only_noactivate() {
        let f = PopupFlags::POPUP.for_text_input();
        assert!(!f.no_activate);
        assert!(f.always_on_top && f.no_taskbar_button && f.frameless);
        // applying it to a window that has NOACTIVATE removes it
        let applied = f.apply_ex(WS_EX_NOACTIVATE);
        assert_eq!(applied & WS_EX_NOACTIVATE, 0);
        assert_eq!(applied & WS_EX_TOPMOST, WS_EX_TOPMOST);
    }

    #[test]
    fn apply_fixes_a_normal_window() {
        let f = PopupFlags::POPUP;
        // an ordinary app window: caption, frame, app-window flag
        let style = WS_CAPTION | WS_THICKFRAME | 0x0001_0000;
        let ex = WS_EX_APPWINDOW;
        let s2 = f.apply_style(style);
        let e2 = f.apply_ex(ex);
        assert_eq!(s2 & (WS_CAPTION | WS_THICKFRAME), 0);
        assert_eq!(s2 & WS_POPUP, WS_POPUP);
        assert_eq!(s2 & 0x0001_0000, 0x0001_0000, "unrelated bits stay");
        assert_eq!(e2 & WS_EX_APPWINDOW, 0);
        assert_eq!(e2 & (WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW), WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW);
        // idempotent
        assert_eq!(f.apply_ex(e2), e2);
        assert_eq!(f.apply_style(s2), s2);
    }

    #[test]
    fn constants_are_the_win32_values() {
        assert_eq!(WS_EX_NOACTIVATE, 0x08000000);
        assert_eq!(WS_EX_TOOLWINDOW, 0x80);
        assert_eq!(WS_EX_TOPMOST, 0x8);
    }
}
