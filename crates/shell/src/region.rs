// Owner: V6
//! The region overlay (PLAN 21): where it opens and how the rectangle the user drew becomes
//! physical virtual-screen pixels. Pure, tested on Linux; the window work is in `src-tauri/src/host.rs`.
//!
//! Flow: the host opens the `region` window over the FULL rectangle of the monitor under the cursor
//! ([`overlay_rect`]). The page (`ui/region`) reports the drawn rectangle in CSS pixels of its own
//! viewport, plus the viewport size in CSS pixels. The host reads the window's REAL client origin and
//! size in physical pixels at that moment (Windows may have moved or rescaled it), hides the window,
//! and [`to_physical`] maps the rectangle with the ratio physical size / CSS size per axis. That ratio
//! is the monitor scale times any page zoom, so it does not trust a DPI number from elsewhere.

use contracts::Rect;
use serde::Deserialize;

use crate::menu::{pick_monitor, MonitorInfo};

/// Window label of the overlay in `src-tauri/tauri.conf.json`.
pub const WINDOW_LABEL: &str = "region";

/// A drawn rectangle smaller than this (physical pixels, either side) is treated as a click, not a region.
pub const MIN_SIDE_PHYSICAL: u32 = 8;

/// The rectangle the page reports: CSS pixels, relative to the overlay's viewport (`clientX`/`clientY`).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct CssRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The overlay viewport in CSS pixels (`innerWidth`, `innerHeight`).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct CssSize {
    pub width: f64,
    pub height: f64,
}

/// The overlay window's client area as Windows has it, physical virtual-screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where the overlay opens: the FULL rectangle (taskbar included) of the monitor under the cursor, or the
/// nearest monitor when the cursor is outside all of them. `None` only for an empty monitor list or a
/// monitor with no area.
pub fn overlay_rect(cursor: (i32, i32), monitors: &[MonitorInfo]) -> Option<Rect> {
    let m = monitors.get(pick_monitor(cursor, monitors)?)?;
    (m.full.width > 0 && m.full.height > 0).then_some(m.full)
}

fn finite_pos(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

/// Map the page's rectangle to physical virtual-screen pixels.
///
/// - Scale per axis = physical client size / CSS viewport size (both must be positive and finite).
/// - A negative width or height is normalised (a drag up or left).
/// - The left/top edge is floored and the right/bottom edge is ceiled, so the region never loses a
///   partly covered pixel; then both are clamped into the overlay, so the result never leaves the
///   monitor the overlay covers.
/// - `None` (= nothing to capture) for a non-finite value, a zero-sized viewport or overlay, a rectangle
///   that lies outside the overlay, or one smaller than [`MIN_SIDE_PHYSICAL`] on either side.
pub fn to_physical(sel: &CssRect, viewport: &CssSize, overlay: &OverlayGeometry) -> Option<Rect> {
    if ![sel.x, sel.y, sel.width, sel.height].iter().all(|v| v.is_finite()) {
        return None;
    }
    if !finite_pos(viewport.width) || !finite_pos(viewport.height) || overlay.width == 0 || overlay.height == 0 {
        return None;
    }
    let sx = overlay.width as f64 / viewport.width;
    let sy = overlay.height as f64 / viewport.height;
    let (x0, x1) = if sel.width < 0.0 { (sel.x + sel.width, sel.x) } else { (sel.x, sel.x + sel.width) };
    let (y0, y1) = if sel.height < 0.0 { (sel.y + sel.height, sel.y) } else { (sel.y, sel.y + sel.height) };
    let (w, h) = (overlay.width as f64, overlay.height as f64);
    let left = (x0 * sx).floor().clamp(0.0, w);
    let right = (x1 * sx).ceil().clamp(0.0, w);
    let top = (y0 * sy).floor().clamp(0.0, h);
    let bottom = (y1 * sy).ceil().clamp(0.0, h);
    let (pw, ph) = ((right - left) as u32, (bottom - top) as u32);
    if pw < MIN_SIDE_PHYSICAL || ph < MIN_SIDE_PHYSICAL {
        return None;
    }
    let x = overlay.x as i64 + left as i64;
    let y = overlay.y as i64 + top as i64;
    Some(Rect { x: i32::try_from(x).ok()?, y: i32::try_from(y).ok()?, width: pw, height: ph })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(x: i32, y: i32, w: u32, h: u32, scale: f64) -> MonitorInfo {
        let full = Rect { x, y, width: w, height: h };
        // The work area is smaller (a taskbar): the overlay must still cover the full monitor.
        let work_area = Rect { x, y, width: w, height: h.saturating_sub(48) };
        MonitorInfo { full, work_area, scale }
    }
    fn css(x: f64, y: f64, width: f64, height: f64) -> CssRect {
        CssRect { x, y, width, height }
    }
    fn geo(x: i32, y: i32, width: u32, height: u32) -> OverlayGeometry {
        OverlayGeometry { x, y, width, height }
    }

    #[test]
    fn overlay_covers_the_full_monitor_under_the_cursor() {
        // Left monitor at 150 % with a negative origin, primary at 100 %.
        let ms = [mon(-2880, 0, 2880, 1620, 1.5), mon(0, 0, 1920, 1080, 1.0)];
        assert_eq!(overlay_rect((-100, 1600), &ms), Some(Rect { x: -2880, y: 0, width: 2880, height: 1620 }));
        assert_eq!(overlay_rect((10, 10), &ms), Some(Rect { x: 0, y: 0, width: 1920, height: 1080 }));
        // Cursor outside every monitor: the nearest one.
        assert_eq!(overlay_rect((5000, 10), &ms), Some(Rect { x: 0, y: 0, width: 1920, height: 1080 }));
        assert_eq!(overlay_rect((0, 0), &[]), None);
        assert_eq!(overlay_rect((0, 0), &[mon(0, 0, 0, 0, 1.0)]), None);
    }

    #[test]
    fn at_100_percent_css_pixels_are_physical_pixels_plus_the_origin() {
        let g = geo(1920, 0, 1920, 1080);
        let v = CssSize { width: 1920.0, height: 1080.0 };
        assert_eq!(to_physical(&css(100.0, 50.0, 300.0, 200.0), &v, &g), Some(Rect { x: 2020, y: 50, width: 300, height: 200 }));
    }

    #[test]
    fn at_150_percent_the_rectangle_is_scaled_and_edges_round_outward() {
        // 2880x1620 physical shows a 1920x1080 CSS viewport (scale 1.5), monitor left of the primary.
        let g = geo(-2880, 0, 2880, 1620);
        let v = CssSize { width: 1920.0, height: 1080.0 };
        // 10.5 * 1.5 = 15.75 -> floor 15; (10.5 + 101) * 1.5 = 167.25 -> ceil 168.
        let r = to_physical(&css(10.5, 20.0, 101.0, 100.0), &v, &g).unwrap();
        assert_eq!(r, Rect { x: -2880 + 15, y: 30, width: 168 - 15, height: 150 });
    }

    #[test]
    fn scale_comes_from_the_real_window_size_per_axis_not_from_a_dpi_number() {
        // Windows rescaled the window to 125 % on one axis only (an odd suggested rect): each axis keeps its own ratio.
        let g = geo(0, 0, 2400, 1080);
        let v = CssSize { width: 1920.0, height: 1080.0 };
        assert_eq!(to_physical(&css(0.0, 0.0, 192.0, 108.0), &v, &g), Some(Rect { x: 0, y: 0, width: 240, height: 108 }));
    }

    #[test]
    fn a_drag_up_and_left_is_normalised() {
        let g = geo(0, 0, 1920, 1080);
        let v = CssSize { width: 1920.0, height: 1080.0 };
        assert_eq!(to_physical(&css(400.0, 300.0, -100.0, -50.0), &v, &g), Some(Rect { x: 300, y: 250, width: 100, height: 50 }));
    }

    #[test]
    fn the_result_is_clamped_to_the_overlay_monitor() {
        let g = geo(100, 200, 1000, 500);
        let v = CssSize { width: 1000.0, height: 500.0 };
        // Starts left of and above the viewport, ends past its right and bottom edges.
        assert_eq!(to_physical(&css(-50.0, -20.0, 2000.0, 900.0), &v, &g), Some(Rect { x: 100, y: 200, width: 1000, height: 500 }));
        // Fully outside: nothing.
        assert_eq!(to_physical(&css(1200.0, 10.0, 50.0, 50.0), &v, &g), None);
    }

    #[test]
    fn tiny_or_broken_input_is_nothing_to_capture() {
        let g = geo(0, 0, 1920, 1080);
        let v = CssSize { width: 1920.0, height: 1080.0 };
        assert_eq!(to_physical(&css(10.0, 10.0, 7.0, 100.0), &v, &g), None, "7 px wide is a click");
        assert_eq!(to_physical(&css(10.0, 10.0, 8.0, 8.0), &v, &g), Some(Rect { x: 10, y: 10, width: 8, height: 8 }));
        assert_eq!(to_physical(&css(f64::NAN, 0.0, 100.0, 100.0), &v, &g), None);
        assert_eq!(to_physical(&css(0.0, 0.0, f64::INFINITY, 100.0), &v, &g), None);
        assert_eq!(to_physical(&css(0.0, 0.0, 100.0, 100.0), &CssSize { width: 0.0, height: 1080.0 }, &g), None);
        assert_eq!(to_physical(&css(0.0, 0.0, 100.0, 100.0), &CssSize { width: -1.0, height: 1080.0 }, &g), None);
        assert_eq!(to_physical(&css(0.0, 0.0, 100.0, 100.0), &v, &geo(0, 0, 0, 1080)), None);
    }

    #[test]
    fn extreme_origins_do_not_overflow() {
        let v = CssSize { width: 100.0, height: 100.0 };
        let g = geo(i32::MAX - 50, 0, 100, 100);
        // x would pass i32::MAX: refused instead of wrapping.
        assert_eq!(to_physical(&css(90.0, 0.0, 10.0, 10.0), &v, &g), None);
        let g = geo(i32::MIN, i32::MIN, 100, 100);
        assert_eq!(to_physical(&css(0.0, 0.0, 10.0, 10.0), &v, &g), Some(Rect { x: i32::MIN, y: i32::MIN, width: 10, height: 10 }));
    }

    #[test]
    fn the_page_payload_deserializes_from_its_wire_names() {
        let r: CssRect = serde_json::from_value(serde_json::json!({"x": 1.5, "y": 2, "width": 3, "height": 4})).unwrap();
        assert_eq!(r, css(1.5, 2.0, 3.0, 4.0));
        let s: CssSize = serde_json::from_value(serde_json::json!({"width": 1920, "height": 1080})).unwrap();
        assert_eq!(s, CssSize { width: 1920.0, height: 1080.0 });
    }
}
