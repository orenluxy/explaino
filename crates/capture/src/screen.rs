//! Screen pixels (Windows only). T7.
//!
//! Method: GDI `BitBlt` of the window's visible rect from the screen DC, one shot.
//! Reason: it needs no capture border or consent prompt (PLAN section 22.8 asks for GDI/DXGI
//! one-shot), works in a PerMonitorV2 process in physical pixels, and returns what the user
//! sees. `PrintWindow` would skip occluding windows but fails on many GPU surfaces.
//! Consequence: a window overlapping the target is captured too; pass the rects of
//! never-capture windows as `masks` (T8b `blocked_rects`) and they are painted black.
//! Pixels stay in memory; nothing is written to disk.

use crate::blocklist::WindowInfo;
use crate::geometry::{self, Backend, CaptureError, CapturedWindow, Limits, RawImage, UrlSource};
use contracts::Rect;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};

/// Win32 implementation of [`Backend`].
pub struct WinBackend;

impl Backend for WinBackend {
    fn dpi_aware(&self) -> bool {
        crate::window::is_per_monitor_v2()
    }

    fn foreground(&self) -> Result<geometry::WindowFacts, CaptureError> {
        crate::window::foreground_facts()
    }

    fn grab(&self, rect: &Rect) -> Result<RawImage, CaptureError> {
        grab_rect(rect)
    }
}

/// Grab `rect` (virtual-screen physical pixels) as top-down BGRA.
pub fn grab_rect(rect: &Rect) -> Result<RawImage, CaptureError> {
    let len = geometry::buffer_len(rect.width, rect.height).ok_or(CaptureError::TooLarge)?;
    let (w, h) = (rect.width as i32, rect.height as i32);
    let mut data = vec![0u8; len];
    // SAFETY: every GDI object created here is released on all paths below.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(CaptureError::Grab("GetDC failed".into()));
        }
        let mem = CreateCompatibleDC(Some(screen));
        if mem.is_invalid() {
            ReleaseDC(None, screen);
            return Err(CaptureError::Grab("CreateCompatibleDC failed".into()));
        }
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if bmp.is_invalid() {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return Err(CaptureError::Grab("CreateCompatibleBitmap failed".into()));
        }
        let old = SelectObject(mem, bmp.into());
        let blt = BitBlt(mem, 0, 0, w, h, Some(screen), rect.x, rect.y, SRCCOPY | CAPTUREBLT);
        // GetDIBits needs the bitmap deselected from the DC.
        SelectObject(mem, old);
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let lines = if blt.is_ok() {
            GetDIBits(mem, bmp, 0, h as u32, Some(data.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS)
        } else {
            0
        };
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if blt.is_err() || lines != h {
            return Err(CaptureError::Grab("BitBlt/GetDIBits failed".into()));
        }
    }
    Ok(RawImage { width: w as u32, height: h as u32, data })
}

/// Capture the foreground window as a PNG attachment.
///
/// `check` returns `true` when capture is allowed (map `Decision::Allow` to true; `AskFirst` and
/// `Block` to false or resolve them first); it runs
/// BEFORE any pixel is read, so a blocked window never produces a screenshot. `urls` is the
/// T8 hook for the browser URL (pass `None` until then). `masks` are other blocked windows.
pub fn capture_window(
    check: &dyn Fn(&WindowInfo) -> bool,
    urls: Option<&dyn UrlSource>,
    masks: &[Rect],
    limits: &Limits,
) -> Result<CapturedWindow, CaptureError> {
    geometry::capture_with(&WinBackend, check, urls, masks, limits)
}
