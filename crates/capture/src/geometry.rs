//! Pure capture logic (T7): rect math, DPI scaling, crop/clamp, masking, PNG encode, size cap,
//! and the capture pipeline that runs the blocklist check BEFORE any pixel is grabbed.
//! No Win32 here, so everything runs in Linux unit tests. The Windows backend lives in
//! `window.rs` (facts) and `screen.rs` (pixels) and plugs in through [`Backend`].
//!
//! Privacy: nothing in this module logs or stores titles, URLs or pixels.

use crate::blocklist::WindowInfo;
use contracts::{Attachment, AttachmentKind, AttachmentOrigin, Rect};

/// Everything known about the foreground window. Rects are physical pixels in virtual-screen
/// coordinates (x/y may be negative). `dpi` is the effective DPI of the window's monitor
/// (96 = 100%).
#[derive(Clone, PartialEq, Eq)]
pub struct WindowFacts {
    pub info: WindowInfo,
    pub rect: Rect,
    pub monitor: Rect,
    pub dpi: u32,
}

impl std::fmt::Debug for WindowFacts {
    // Redacted on purpose: no title, no URL (PLAN 4: nothing captured is logged).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowFacts")
            .field("process_name", &self.info.process_name)
            .field("rect", &self.rect)
            .field("monitor", &self.monitor)
            .field("dpi", &self.dpi)
            .finish_non_exhaustive()
    }
}

/// Raw pixels, 4 bytes per pixel, row-major, tightly packed.
#[derive(Clone, PartialEq, Eq)]
pub struct RawImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for RawImage {
    // Redacted on purpose: no pixels.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RawImage({}x{}, {} bytes)", self.width, self.height, self.data.len())
    }
}

/// Largest image we allocate or encode, in pixels (about 400 MB of BGRA).
pub const MAX_PIXELS: u64 = 100_000_000;

/// `Some(byte length)` when `w` x `h` x 4 fits the pixel cap and `usize`, else `None`.
pub fn buffer_len(w: u32, h: u32) -> Option<usize> {
    let px = (w as u64).checked_mul(h as u64)?;
    if px == 0 || px > MAX_PIXELS {
        return None;
    }
    usize::try_from(px.checked_mul(4)?).ok()
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error("capture blocked by the never-capture list")]
    Blocked,
    #[error("no foreground window")]
    NoWindow,
    #[error("window has no visible area on its monitor")]
    EmptyRect,
    #[error("the foreground window changed during capture")]
    WindowChanged,
    #[error("screen grab failed: {0}")]
    Grab(String),
    #[error("png encoding failed: {0}")]
    Encode(String),
    #[error("image does not fit the size cap")]
    TooLarge,
    #[error("process is not PerMonitorV2 DPI aware; coordinates would be wrong")]
    NotDpiAware,
    #[error("process of the foreground window is unknown; refusing to capture")]
    UnknownProcess,
}

/// Where the facts and pixels come from. The Windows implementation is in `screen.rs`.
pub trait Backend {
    /// `true` when the calling thread is PerMonitorV2 DPI aware. Capture refuses otherwise.
    fn dpi_aware(&self) -> bool;
    fn foreground(&self) -> Result<WindowFacts, CaptureError>;
    /// Grab `rect` (virtual-screen physical pixels) as BGRA. Must not be called for a blocked window.
    fn grab(&self, rect: &Rect) -> Result<RawImage, CaptureError>;
}

/// Hook point for the browser address bar. T8 implements it with UIA; T7 only defines it.
pub trait UrlSource {
    fn url_for(&self, facts: &WindowFacts) -> Option<String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Longest edge in pixels after downscale (PLAN 20.1: default 1920).
    pub max_edge: u32,
    /// Encoded PNG byte cap.
    pub max_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_edge: 1920, max_bytes: 8 * 1024 * 1024 }
    }
}

/// Result of one window capture. The PNG bytes live only in `attachment.bytes` (memory).
#[derive(Clone, PartialEq, Eq)]
pub struct CapturedWindow {
    pub facts: WindowFacts,
    pub attachment: Attachment,
    /// Pixel size of the grab before any downscale.
    pub original_size: (u32, u32),
}

impl std::fmt::Debug for CapturedWindow {
    // Redacted on purpose: no bytes, title or URL.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturedWindow")
            .field("facts", &self.facts)
            .field("png_bytes", &self.attachment.bytes_len)
            .field("original_size", &self.original_size)
            .finish()
    }
}

// ------------------------------------------------------------------ DPI

/// Scale in whole percent: 96 -> 100, 120 -> 125, 144 -> 150, 192 -> 200.
pub fn scale_percent(dpi: u32) -> u32 {
    ((dpi as u64 * 100 + 48) / 96).min(u32::MAX as u64) as u32
}

/// Convert a logical (96-dpi) length to physical pixels, rounding half up (also for negatives).
pub fn logical_to_physical(v: i32, dpi: u32) -> i32 {
    (((v as i64) * dpi as i64 + 48).div_euclid(96)).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Convert a physical length to logical (96-dpi) units, rounding half up.
pub fn physical_to_logical(v: i32, dpi: u32) -> i32 {
    if dpi == 0 {
        return v;
    }
    (((v as i64) * 96 + dpi as i64 / 2).div_euclid(dpi as i64)).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

// ----------------------------------------------------------------- rects

fn right(r: &Rect) -> i64 {
    r.x as i64 + r.width as i64
}
fn bottom(r: &Rect) -> i64 {
    r.y as i64 + r.height as i64
}

/// Intersection, `None` when empty.
pub fn intersect(a: &Rect, b: &Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let r = right(a).min(right(b));
    let btm = bottom(a).min(bottom(b));
    if r <= x as i64 || btm <= y as i64 {
        return None;
    }
    Some(Rect { x, y, width: (r - x as i64) as u32, height: (btm - y as i64) as u32 })
}

/// Clamp `r` into `bounds` (a window that hangs off its monitor is cut to the monitor).
pub fn clamp_to(r: &Rect, bounds: &Rect) -> Option<Rect> {
    intersect(r, bounds)
}

/// Rect `r` expressed relative to the top-left of `origin`.
pub fn relative_to(r: &Rect, origin: &Rect) -> Rect {
    Rect { x: r.x.saturating_sub(origin.x), y: r.y.saturating_sub(origin.y), width: r.width, height: r.height }
}

// ---------------------------------------------------------------- pixels

/// Swap B and R in place (GDI gives BGRA, PNG wants RGBA) and force alpha opaque:
/// GDI leaves alpha undefined (often 0).
pub fn bgra_to_rgba_opaque(data: &mut [u8]) {
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
}

/// Fill the part of each `masks` rect that lies inside the image with opaque black.
/// `origin` is the virtual-screen position of the image's top-left pixel. 4 bytes per pixel.
pub fn mask_rects(img: &mut RawImage, origin: (i32, i32), masks: &[Rect]) {
    if buffer_len(img.width, img.height) != Some(img.data.len()) {
        return;
    }
    let bounds = Rect { x: origin.0, y: origin.1, width: img.width, height: img.height };
    for m in masks {
        let Some(c) = intersect(m, &bounds) else { continue };
        let lx = (c.x as i64 - origin.0 as i64) as usize;
        let ly = (c.y as i64 - origin.1 as i64) as usize;
        for row in ly..ly + c.height as usize {
            let start = (row * img.width as usize + lx) * 4;
            for px in img.data[start..start + c.width as usize * 4].chunks_exact_mut(4) {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
}

/// Size after fitting the longest edge to `max_edge`, aspect kept, never below 1 px, never upscaled.
pub fn fit_size(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    let long = w.max(h);
    if max_edge == 0 || long <= max_edge {
        return (w, h);
    }
    let s = |v: u32| ((v as u64 * max_edge as u64 + long as u64 / 2) / long as u64).max(1) as u32;
    (s(w), s(h))
}

/// Box-filter downscale of a 4-byte-per-pixel image to `nw` x `nh` (both <= source).
pub fn downscale(img: &RawImage, nw: u32, nh: u32) -> RawImage {
    if nw == img.width && nh == img.height {
        return img.clone();
    }
    if nw == 0 || nh == 0 || nw > img.width || nh > img.height || buffer_len(img.width, img.height) != Some(img.data.len()) {
        return RawImage { width: 0, height: 0, data: Vec::new() };
    }
    let mut out = vec![0u8; nw as usize * nh as usize * 4];
    for oy in 0..nh as u64 {
        let y0 = (oy * img.height as u64 / nh as u64) as usize;
        let y1 = (((oy + 1) * img.height as u64).div_ceil(nh as u64) as usize).clamp(y0 + 1, img.height as usize);
        for ox in 0..nw as u64 {
            let x0 = (ox * img.width as u64 / nw as u64) as usize;
            let x1 = (((ox + 1) * img.width as u64).div_ceil(nw as u64) as usize).clamp(x0 + 1, img.width as usize);
            let mut acc = [0u64; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * img.width as usize + x) * 4;
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += img.data[i + c] as u64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (oy as usize * nw as usize + ox as usize) * 4;
            for c in 0..4 {
                out[o + c] = ((acc[c] + n / 2) / n) as u8;
            }
        }
    }
    RawImage { width: nw, height: nh, data: out }
}

/// Encode RGBA as PNG.
pub fn encode_png(img: &RawImage) -> Result<Vec<u8>, CaptureError> {
    if buffer_len(img.width, img.height) != Some(img.data.len()) {
        return Err(CaptureError::Encode("bad image buffer".into()));
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| CaptureError::Encode(e.to_string()))?;
    w.write_image_data(&img.data).map_err(|e| CaptureError::Encode(e.to_string()))?;
    w.finish().map_err(|e| CaptureError::Encode(e.to_string()))?;
    Ok(out)
}

/// Downscale to `limits.max_edge`, encode, and if the PNG still exceeds `max_bytes` shrink by
/// 25% steps until it fits. Fails with `TooLarge` when the image would drop below 64 px.
pub fn encode_capped(rgba: &RawImage, limits: &Limits) -> Result<Vec<u8>, CaptureError> {
    if buffer_len(rgba.width, rgba.height) != Some(rgba.data.len()) {
        return Err(CaptureError::Encode("bad image buffer".into()));
    }
    let (mut w, mut h) = fit_size(rgba.width, rgba.height, limits.max_edge);
    loop {
        let png = encode_png(&downscale(rgba, w, h))?;
        if png.len() <= limits.max_bytes {
            return Ok(png);
        }
        let (nw, nh) = ((w as u64 * 3 / 4) as u32, (h as u64 * 3 / 4) as u32);
        if nw.max(nh) < 64 {
            return Err(CaptureError::TooLarge);
        }
        (w, h) = (nw.max(1), nh.max(1));
    }
}

// -------------------------------------------------------------- pipeline

/// Capture the foreground window.
///
/// `check` receives the window facts (with URL filled by `urls` when given) and returns `true`
/// when capture is ALLOWED, `false` when it must not happen. It is a plain bool: a blocklist
/// `AskFirst` decision must be mapped to `false` (or resolved with the user) BEFORE this call.
///
/// Order, all before any pixel is read: DPI awareness, foreground facts, process name known
/// (empty means unknown and fails closed), URL hook, `check`. A blocked window never reaches
/// `Backend::grab`. `masks` (virtual-screen rects of other blocked windows) are painted black
/// inside the capture, positioned from the clamped grab area.
///
/// After the grab the foreground is read again. The process or the rect changed: the capture
/// is discarded (`WindowChanged`). Otherwise the URL hook and `check` run again on the new
/// facts, so a title or URL that changed during the grab is judged by the same rules (a ticking
/// video title does not by itself discard the capture).
pub fn capture_with(
    backend: &dyn Backend,
    check: &dyn Fn(&WindowInfo) -> bool,
    urls: Option<&dyn UrlSource>,
    masks: &[Rect],
    limits: &Limits,
) -> Result<CapturedWindow, CaptureError> {
    capture_area(backend, check, urls, None, masks, limits)
}

/// Capture a marked region (PLAN 21) through the SAME path as a window: DPI check, foreground
/// facts with URL, process known, blocklist, grab, foreground read again (process or rect changed
/// discards), URL hook and blocklist again, then mask, convert and encode. The region may lie
/// over other windows: `masks` black out the blocked ones. The result keeps the facts (with URL)
/// of the window that was in front, and the attachment origin is `Region`.
pub fn capture_region_with(
    backend: &dyn Backend,
    check: &dyn Fn(&WindowInfo) -> bool,
    urls: Option<&dyn UrlSource>,
    region: &Rect,
    masks: &[Rect],
    limits: &Limits,
) -> Result<CapturedWindow, CaptureError> {
    capture_area(backend, check, urls, Some(region), masks, limits)
}

fn capture_area(
    backend: &dyn Backend,
    check: &dyn Fn(&WindowInfo) -> bool,
    urls: Option<&dyn UrlSource>,
    region: Option<&Rect>,
    masks: &[Rect],
    limits: &Limits,
) -> Result<CapturedWindow, CaptureError> {
    if !backend.dpi_aware() {
        return Err(CaptureError::NotDpiAware);
    }
    let facts = vet(backend.foreground()?, check, urls)?;
    let area = match region {
        Some(r) => {
            if r.width == 0 || r.height == 0 {
                return Err(CaptureError::EmptyRect);
            }
            *r
        }
        None => clamp_to(&facts.rect, &facts.monitor).ok_or(CaptureError::EmptyRect)?,
    };
    let want = buffer_len(area.width, area.height).ok_or(CaptureError::TooLarge)?;
    let mut raw = backend.grab(&area)?;
    if raw.width != area.width || raw.height != area.height || raw.data.len() != want {
        return Err(CaptureError::Grab("grab size differs from requested rect".into()));
    }
    let after = backend.foreground()?;
    if after.info.process_name != facts.info.process_name || after.rect != facts.rect {
        return Err(CaptureError::WindowChanged);
    }
    let facts = vet(after, check, urls)?;
    mask_rects(&mut raw, (area.x, area.y), masks);
    let original_size = (raw.width, raw.height);
    bgra_to_rgba_opaque(&mut raw.data);
    let png = encode_capped(&raw, limits)?;
    let origin = if region.is_some() { AttachmentOrigin::Region } else { AttachmentOrigin::Screenshot };
    let attachment = Attachment::new(AttachmentKind::Image, "image/png", origin, png);
    Ok(CapturedWindow { facts, attachment, original_size })
}

/// Fill the URL, refuse an unknown process, run the blocklist check.
fn vet(
    mut facts: WindowFacts,
    check: &dyn Fn(&WindowInfo) -> bool,
    urls: Option<&dyn UrlSource>,
) -> Result<WindowFacts, CaptureError> {
    if facts.info.process_name.trim().is_empty() {
        return Err(CaptureError::UnknownProcess);
    }
    if let Some(src) = urls {
        if facts.info.url.is_none() {
            facts.info.url = src.url_for(&facts);
        }
    }
    if !check(&facts.info) {
        return Err(CaptureError::Blocked);
    }
    Ok(facts)
}

// ------------------------------------------------------------ z-order (what is really visible)

/// One top-level window, listed front to back. `opaque` = nothing behind it shows through
/// (not layered, not click-through): only an opaque window hides what lies under it.
#[derive(Clone, PartialEq, Eq)]
pub struct ZWindow {
    pub info: WindowInfo,
    /// Owning process id (0 = unknown).
    pub pid: u32,
    /// Raw window handle value (0 = unknown), for `window::facts_of`.
    pub hwnd: isize,
    pub rect: Rect,
    pub opaque: bool,
}

impl std::fmt::Debug for ZWindow {
    // Redacted on purpose: no title, no URL.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZWindow")
            .field("process_name", &self.info.process_name)
            .field("pid", &self.pid)
            .field("rect", &self.rect)
            .finish_non_exhaustive()
    }
}

/// `r` minus `hole`: up to four disjoint rectangles that together are the part of `r` outside it.
pub fn subtract(r: &Rect, hole: &Rect) -> Vec<Rect> {
    let Some(h) = intersect(r, hole) else { return vec![*r] };
    let mut out = Vec::with_capacity(4);
    let (rl, rt, rr, rb) = (r.x as i64, r.y as i64, right(r), bottom(r));
    let (hl, ht, hr, hb) = (h.x as i64, h.y as i64, right(&h), bottom(&h));
    let mut push = |l: i64, t: i64, rr_: i64, bb: i64| {
        if rr_ > l && bb > t {
            out.push(Rect { x: l as i32, y: t as i32, width: (rr_ - l) as u32, height: (bb - t) as u32 });
        }
    };
    push(rl, rt, rr, ht); // above
    push(rl, hb, rr, rb); // below
    push(rl, ht, hl, hb); // left
    push(hr, ht, rr, hb); // right
    out
}

/// The parts of `rect` that no rectangle of `occluders` covers.
pub fn visible_parts(rect: &Rect, occluders: &[Rect]) -> Vec<Rect> {
    /// More pieces than this means a confetti of windows: stop splitting and keep the whole rect
    /// (over-masking is safe, under-masking is not).
    const MAX_PIECES: usize = 256;
    let mut parts = vec![*rect];
    for o in occluders {
        let mut next = Vec::with_capacity(parts.len() + 3);
        for p in &parts {
            next.extend(subtract(p, o));
        }
        parts = next;
        if parts.len() > MAX_PIECES {
            return vec![*rect];
        }
    }
    parts
}

/// `Capturer::frame()` content: every window with its rectangle, but a window for which
/// `is_blocked` is true appears as its VISIBLE parts only (what no opaque window in front hides).
/// A blocked window with no visible part is not listed: nothing of it is on screen.
pub fn frame_entries(z: &[ZWindow], is_blocked: &dyn Fn(&ZWindow) -> bool) -> Vec<crate::blocklist::WindowInfoWithRect> {
    use crate::blocklist::WindowInfoWithRect;
    let mut out = Vec::new();
    for (i, w) in z.iter().enumerate() {
        if is_blocked(w) {
            let front: Vec<Rect> = z[..i].iter().filter(|f| f.opaque).map(|f| f.rect).collect();
            for part in visible_parts(&w.rect, &front) {
                out.push(WindowInfoWithRect { info: w.info.clone(), rect: Some(part) });
            }
        } else {
            out.push(WindowInfoWithRect { info: w.info.clone(), rect: Some(w.rect) });
        }
    }
    out
}

/// The visible parts of every blocked window: what must be painted black.
pub fn blocked_parts(z: &[ZWindow], is_blocked: &dyn Fn(&ZWindow) -> bool) -> Vec<Rect> {
    let mut out = Vec::new();
    for (i, w) in z.iter().enumerate() {
        if is_blocked(w) {
            let front: Vec<Rect> = z[..i].iter().filter(|f| f.opaque).map(|f| f.rect).collect();
            out.extend(visible_parts(&w.rect, &front));
        }
    }
    out
}
