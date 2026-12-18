// Owner: T9
//! Mini menu: action ids (same wire names as `ui/menu/ipc.ts`) and placement near the cursor.
//!
//! Placement is pure geometry in physical pixels. The caller (src-tauri, Windows) feeds it the cursor and the
//! monitor list from [`win::monitors`] and applies the returned rectangle to the window.

use contracts::Rect;

/// Command and event names shared with `ui/menu/ipc.ts`.
pub const CMD_CHOOSE: &str = "menu_choose";
pub const CMD_DISMISS: &str = "menu_dismiss";
pub const EVENT_OPEN: &str = "menu_open";
/// Window label in `src-tauri/tauri.conf.json`.
pub const WINDOW_LABEL: &str = "menu";

/// What the user can pick. Wire names equal `MENU_ACTIONS` in `ui/menu/ipc.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuAction {
    Explain,
    Translate,
    Summarize,
    DraftReply,
    /// Starts region marking (PLAN 21). Not a prompt.
    MarkRegion,
}

impl MenuAction {
    pub const ALL: [MenuAction; 5] = [
        MenuAction::Explain,
        MenuAction::Translate,
        MenuAction::Summarize,
        MenuAction::DraftReply,
        MenuAction::MarkRegion,
    ];

    pub fn wire_name(self) -> &'static str {
        match self {
            MenuAction::Explain => "explain",
            MenuAction::Translate => "translate",
            MenuAction::Summarize => "summarize",
            MenuAction::DraftReply => "draft_reply",
            MenuAction::MarkRegion => "mark_region",
        }
    }

    /// Parse the `action` field of `menu_choose`. Unknown names are `None` (the command must reject them).
    pub fn from_wire(s: &str) -> Option<MenuAction> {
        MenuAction::ALL.into_iter().find(|a| a.wire_name() == s)
    }
}

/// Payload of the `menu_open` event, same shape as `MenuOpenPayload` in `ui/menu/ipc.ts` (camelCase).
/// Informational for the UI; the shell places the window itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuOpenPayload {
    pub cursor_x: i32,
    pub cursor_y: i32,
}

/// One monitor, physical pixels. `full` is the whole monitor (taskbar included), `work_area` excludes the taskbar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorInfo {
    pub full: Rect,
    pub work_area: Rect,
    /// 1.0 = 96 dpi, 1.5 = 150 %, 2.0 = 200 %.
    pub scale: f64,
}

/// Result of [`place_near_cursor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Window rectangle in physical pixels.
    pub rect: Rect,
    /// Index into the monitor list that was used.
    pub monitor: usize,
}

/// Gap between the cursor and the menu, in logical pixels.
pub const CURSOR_GAP_LOGICAL: f64 = 8.0;

fn right(r: &Rect) -> i64 {
    r.x as i64 + r.width as i64
}
fn bottom(r: &Rect) -> i64 {
    r.y as i64 + r.height as i64
}

fn contains(r: &Rect, x: i64, y: i64) -> bool {
    x >= r.x as i64 && x < right(r) && y >= r.y as i64 && y < bottom(r)
}

fn distance_sq(r: &Rect, x: i64, y: i64) -> i64 {
    let dx = (r.x as i64 - x).max(0).max(x - (right(r) - 1));
    let dy = (r.y as i64 - y).max(0).max(y - (bottom(r) - 1));
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

/// Choose the monitor under the cursor by its FULL rectangle (a cursor on the taskbar is still on that monitor);
/// if none, the nearest by distance to its full rectangle (first on a tie).
pub(crate) fn pick_monitor(cursor: (i32, i32), monitors: &[MonitorInfo]) -> Option<usize> {
    let (cx, cy) = (cursor.0 as i64, cursor.1 as i64);
    if let Some(i) = monitors.iter().position(|m| contains(&m.full, cx, cy)) {
        return Some(i);
    }
    monitors
        .iter()
        .enumerate()
        .min_by_key(|(i, m)| (distance_sq(&m.full, cx, cy), *i))
        .map(|(i, _)| i)
}

/// Place a menu of `logical_size` (width, height in logical pixels) near `cursor` (physical pixels).
///
/// The size is scaled by the scale of the monitor the cursor is on. The menu opens to the lower right of the cursor.
/// If it does not fit, it flips to the left of the cursor and/or above it; then it is clamped into the work area.
/// A menu larger than the work area is shrunk to the work area and pinned to its top-left corner. `None` only for an empty monitor list.
///
/// Applying the result across monitors with different DPI: set the POSITION first, then the SIZE (a window moved
/// with the size of the old monitor gets rescaled by Windows when it lands on the new one). Use physical units.
pub fn place_near_cursor(
    cursor: (i32, i32),
    logical_size: (u32, u32),
    monitors: &[MonitorInfo],
) -> Option<Placement> {
    let idx = pick_monitor(cursor, monitors)?;
    let m = &monitors[idx];
    let scale = if m.scale.is_finite() && m.scale > 0.0 { m.scale.min(16.0) } else { 1.0 };
    let wa = &m.work_area;
    // A window never gets bigger than the work area it sits in (480x560 popup on a small screen).
    let w = (((logical_size.0 as f64) * scale).round().clamp(1.0, u32::MAX as f64) as i64).min((wa.width as i64).max(1));
    let h = (((logical_size.1 as f64) * scale).round().clamp(1.0, u32::MAX as f64) as i64).min((wa.height as i64).max(1));
    let gap = (CURSOR_GAP_LOGICAL * scale).round() as i64;
    let (cx, cy) = (cursor.0 as i64, cursor.1 as i64);
    let (left, top, right_edge, bottom_edge) = (wa.x as i64, wa.y as i64, right(wa), bottom(wa));

    let mut x = cx + gap;
    if x + w > right_edge {
        x = cx - gap - w; // flip to the left
    }
    let mut y = cy + gap;
    if y + h > bottom_edge {
        y = cy - gap - h; // flip above
    }
    // Clamp. If the menu is bigger than the area, the min() wins and it sits at the top-left.
    x = x.min(right_edge - w).max(left);
    y = y.min(bottom_edge - h).max(top);
    Some(Placement {
        rect: Rect { x: x as i32, y: y as i32, width: w as u32, height: h as u32 },
        monitor: idx,
    })
}

#[cfg(windows)]
pub mod win {
    //! Monitor list and cursor from Win32. UNVERIFIED: no Windows runtime here; Windows CI is the first check.
    //! The process must be per-monitor DPI aware (Tauri's manifest does this), or the cursor is in scaled units.
    use super::MonitorInfo;
    use contracts::Rect;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    /// Cursor position in physical pixels.
    pub fn cursor_pos() -> Option<(i32, i32)> {
        let mut p = POINT::default();
        // SAFETY: writes into a local POINT.
        unsafe { GetCursorPos(&mut p).ok()? };
        Some((p.x, p.y))
    }

    unsafe extern "system" fn collect(h: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the address of the Vec passed by `monitors()`, alive during the enumeration.
        let out = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: mi is initialised with its size, as the API requires.
        if unsafe { GetMonitorInfoW(h, &mut mi) }.as_bool() {
            let r = mi.rcWork;
            let (mut dx, mut dy) = (96u32, 96u32);
            // SAFETY: writes two u32 locals.
            if unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_err() || dx == 0 {
                dx = 96;
            }
            let f = mi.rcMonitor;
            out.push(MonitorInfo {
                full: Rect {
                    x: f.left,
                    y: f.top,
                    width: (f.right - f.left).max(0) as u32,
                    height: (f.bottom - f.top).max(0) as u32,
                },
                work_area: Rect {
                    x: r.left,
                    y: r.top,
                    width: (r.right - r.left).max(0) as u32,
                    height: (r.bottom - r.top).max(0) as u32,
                },
                scale: dx as f64 / 96.0,
            });
        }
        BOOL(1)
    }

    /// All monitors with work area and scale.
    pub fn monitors() -> Vec<MonitorInfo> {
        let mut v: Vec<MonitorInfo> = Vec::new();
        // SAFETY: the callback only touches the Vec behind the pointer, which outlives the call.
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut v as *mut _ as isize));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(x: i32, y: i32, w: u32, h: u32, scale: f64) -> MonitorInfo {
        let r = Rect { x, y, width: w, height: h };
        MonitorInfo { full: r, work_area: r, scale }
    }
    fn mon_full(full: Rect, work: Rect, scale: f64) -> MonitorInfo {
        MonitorInfo { full, work_area: work, scale }
    }
    fn place(c: (i32, i32), size: (u32, u32), m: &[MonitorInfo]) -> Rect {
        place_near_cursor(c, size, m).unwrap().rect
    }

    #[test]
    fn wire_names_match_the_ui() {
        // ui/menu/ipc.ts: MENU_ACTIONS
        let names: Vec<_> = MenuAction::ALL.iter().map(|a| a.wire_name()).collect();
        assert_eq!(names, ["explain", "translate", "summarize", "draft_reply", "mark_region"]);
        for a in MenuAction::ALL {
            assert_eq!(MenuAction::from_wire(a.wire_name()), Some(a));
        }
        assert_eq!(MenuAction::from_wire("Explain"), None);
        assert_eq!(MenuAction::from_wire(""), None);
    }

    #[test]
    fn opens_lower_right_of_cursor() {
        let m = [mon(0, 0, 1920, 1040, 1.0)];
        let r = place((500, 400), (220, 160), &m);
        assert_eq!(r, Rect { x: 508, y: 408, width: 220, height: 160 });
    }

    #[test]
    fn size_and_gap_scale_with_dpi() {
        let m = [mon(0, 0, 3840, 2080, 2.0)];
        let r = place((1000, 1000), (220, 160), &m);
        assert_eq!(r, Rect { x: 1016, y: 1016, width: 440, height: 320 });
        let m = [mon(0, 0, 2560, 1400, 1.5)];
        let r = place((100, 100), (221, 161), &m); // 331.5 -> 332, 241.5 -> 242
        assert_eq!((r.width, r.height), (332, 242));
    }

    #[test]
    fn flips_left_and_up_at_right_bottom_edges() {
        let m = [mon(0, 0, 1000, 800, 1.0)];
        let r = place((990, 790), (200, 100), &m);
        // flipped: x = 990-8-200, y = 790-8-100
        assert_eq!(r, Rect { x: 782, y: 682, width: 200, height: 100 });
    }

    #[test]
    fn clamps_when_flip_would_leave_the_area() {
        // narrow area: the right side is too small, the flip lands at x=-128, so it is clamped to the left edge
        let m = [mon(0, 0, 250, 800, 1.0)];
        let r = place((100, 10), (220, 100), &m);
        assert_eq!(r.x, 0);
        assert!(r.x >= 0 && r.x as i64 + r.width as i64 <= 250);
        // cursor at the far right of the same area: flip fits exactly after clamping to the right edge
        let r = place((240, 10), (220, 100), &m);
        assert_eq!(r.x, 12); // 240-8-220
    }

    #[test]
    fn respects_taskbar_via_work_area() {
        // work area is 1040 high (taskbar below). Cursor on the taskbar line.
        let m = [mon(0, 0, 1920, 1040, 1.0)];
        let r = place((960, 1070), (220, 160), &m);
        assert_eq!(r.y as i64 + r.height as i64, 1040);
    }

    #[test]
    fn menu_larger_than_area_pins_top_left() {
        let m = [mon(100, 50, 200, 100, 1.0)];
        let r = place((150, 80), (400, 300), &m);
        assert_eq!((r.x, r.y), (100, 50));
    }

    #[test]
    fn a_window_bigger_than_the_work_area_is_shrunk_to_it() {
        let m = [mon(100, 50, 300, 200, 1.0)];
        let r = place((150, 80), (480, 560), &m);
        assert_eq!(r, Rect { x: 100, y: 50, width: 300, height: 200 });
    }

    #[test]
    fn picks_the_monitor_under_the_cursor_with_negative_origin() {
        // left monitor at negative x, 100 %; right primary at 200 %
        let m = [mon(-1920, 0, 1920, 1040, 1.0), mon(0, 0, 3840, 2080, 2.0)];
        let p = place_near_cursor((-500, 300), (220, 160), &m).unwrap();
        assert_eq!(p.monitor, 0);
        assert_eq!(p.rect, Rect { x: -492, y: 308, width: 220, height: 160 });
        let p = place_near_cursor((100, 300), (220, 160), &m).unwrap();
        assert_eq!(p.monitor, 1);
        assert_eq!(p.rect.width, 440);
    }

    #[test]
    fn menu_stays_inside_the_cursors_monitor_at_a_shared_edge() {
        // cursor on the right edge of the left monitor: must not spill onto the right monitor
        let m = [mon(-1920, 0, 1920, 1040, 1.0), mon(0, 0, 1920, 1040, 1.0)];
        let r = place((-3, 500), (220, 160), &m);
        assert!(r.x as i64 + r.width as i64 <= 0, "{r:?}");
    }

    #[test]
    fn cursor_outside_every_monitor_uses_the_nearest() {
        let m = [mon(0, 0, 1000, 800, 1.0), mon(1000, 0, 1000, 800, 2.0)];
        let p = place_near_cursor((5000, 400), (100, 100), &m).unwrap();
        assert_eq!(p.monitor, 1);
        assert!(p.rect.x as i64 + p.rect.width as i64 <= 2000);
    }

    #[test]
    fn no_monitors_is_none_and_bad_scale_is_safe() {
        assert!(place_near_cursor((0, 0), (10, 10), &[]).is_none());
        let m = [mon(0, 0, 500, 500, 0.0)];
        assert_eq!(place_near_cursor((10, 10), (100, 100), &m).unwrap().rect.width, 100);
        let m = [mon(0, 0, 500, 500, f64::NAN)];
        assert_eq!(place_near_cursor((10, 10), (100, 100), &m).unwrap().rect.width, 100);
    }

    #[test]
    fn no_overflow_at_extreme_coordinates() {
        let m = [mon(i32::MAX - 100, i32::MAX - 100, 100, 100, 1.0)];
        let p = place_near_cursor((i32::MAX, i32::MAX), (50, 50), &m).unwrap();
        assert!(p.rect.x >= i32::MAX - 100);
    }

    #[test]
    fn cursor_on_the_taskbar_stays_on_its_monitor() {
        // upper monitor (taskbar at its bottom, y -40..0), lower primary below it
        let up = mon_full(
            Rect { x: 0, y: -1080, width: 1920, height: 1080 },
            Rect { x: 0, y: -1080, width: 1920, height: 1040 },
            1.0,
        );
        let low = mon(0, 0, 3840, 2080, 2.0);
        let p = place_near_cursor((100, -5), (220, 160), &[up, low]).unwrap();
        assert_eq!(p.monitor, 0);
        assert_eq!(p.rect.width, 220);
        // clamped into the upper monitor's work area (above the taskbar)
        assert!(p.rect.y as i64 + p.rect.height as i64 <= -40, "{:?}", p.rect);
    }

    #[test]
    fn cursor_exactly_on_a_shared_edge_belongs_to_the_right_or_lower_monitor() {
        let m = [mon(0, 0, 1000, 800, 1.0), mon(1000, 0, 1000, 800, 2.0)];
        // x = 999 is the last pixel of the left monitor, x = 1000 the first of the right
        assert_eq!(place_near_cursor((999, 400), (100, 100), &m).unwrap().monitor, 0);
        assert_eq!(place_near_cursor((1000, 400), (100, 100), &m).unwrap().monitor, 1);
        let v = [mon(0, 0, 800, 600, 1.0), mon(0, 600, 800, 600, 1.0)];
        assert_eq!(place_near_cursor((10, 599), (50, 50), &v).unwrap().monitor, 0);
        assert_eq!(place_near_cursor((10, 600), (50, 50), &v).unwrap().monitor, 1);
    }

    #[test]
    fn open_payload_is_camel_case() {
        let j = serde_json::to_string(&MenuOpenPayload { cursor_x: 5, cursor_y: -7 }).unwrap();
        assert_eq!(j, r#"{"cursorX":5,"cursorY":-7}"#);
    }
}
