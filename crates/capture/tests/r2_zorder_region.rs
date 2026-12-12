//! Review round 2: z-order aware masks and the region capture path (Linux, pure logic).

use std::cell::{Cell, RefCell};

use capture::blocklist::WindowInfo;
use capture::geometry::*;
use contracts::{AttachmentOrigin, Rect};

fn r(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect { x, y, width: w, height: h }
}
fn area(v: &[Rect]) -> u64 {
    v.iter().map(|r| r.width as u64 * r.height as u64).sum()
}
fn win(proc_: &str, rect: Rect, opaque: bool) -> ZWindow {
    ZWindow { info: WindowInfo { process_name: proc_.into(), title: String::new(), url: None }, pid: 0, hwnd: 0, rect, opaque }
}
fn is_bank(w: &ZWindow) -> bool {
    w.info.process_name == "bank.exe"
}

#[test]
fn subtract_keeps_exactly_the_uncovered_area() {
    let base = r(0, 0, 100, 100);
    assert_eq!(subtract(&base, &r(200, 200, 5, 5)), vec![base], "no overlap");
    assert!(subtract(&base, &r(-10, -10, 200, 200)).is_empty(), "fully covered");
    let parts = subtract(&base, &r(40, 40, 20, 20));
    assert_eq!(area(&parts), 100 * 100 - 20 * 20);
    // pieces are disjoint
    for (i, a) in parts.iter().enumerate() {
        for b in &parts[i + 1..] {
            assert!(intersect(a, b).is_none(), "{a:?} overlaps {b:?}");
        }
    }
    // a hole hanging over an edge
    assert_eq!(area(&subtract(&base, &r(90, 90, 50, 50))), 100 * 100 - 10 * 10);
}

#[test]
fn visible_parts_subtract_every_occluder_and_cap_confetti() {
    let base = r(0, 0, 100, 100);
    assert_eq!(area(&visible_parts(&base, &[r(0, 0, 50, 100), r(50, 0, 50, 100)])), 0);
    assert_eq!(area(&visible_parts(&base, &[r(0, 0, 50, 100)])), 50 * 100);
    // 300 one-pixel holes: too many pieces, the whole rect stays (over-masking is the safe side)
    let holes: Vec<Rect> = (0..300).map(|i| r(i % 17 * 5, i / 17 * 5, 1, 1)).collect();
    assert_eq!(visible_parts(&base, &holes), vec![base]);
}

#[test]
fn a_blocked_window_behind_an_opaque_one_is_masked_only_where_it_shows() {
    // front to back: the notes window (400x300), then the bank window (300x300 at the right)
    let z = vec![win("notes.exe", r(0, 0, 400, 300), true), win("bank.exe", r(200, 0, 300, 300), true)];
    let parts = blocked_parts(&z, &is_bank);
    assert_eq!(area(&parts), 100 * 300, "only x 400..500 shows");
    assert!(parts.iter().all(|p| p.x >= 400));
}

#[test]
fn a_translucent_window_in_front_hides_nothing() {
    // The overlay is layered: the bank window below it is still visible through it.
    let z = vec![win("overlay.exe", r(0, 0, 500, 300), false), win("bank.exe", r(200, 0, 300, 300), true)];
    assert_eq!(area(&blocked_parts(&z, &is_bank)), 300 * 300);
}

#[test]
fn a_blocked_window_in_front_is_masked_whole_and_a_covered_one_not_at_all() {
    let z = vec![win("bank.exe", r(0, 0, 100, 100), true), win("notes.exe", r(0, 0, 400, 300), true)];
    assert_eq!(blocked_parts(&z, &is_bank), vec![r(0, 0, 100, 100)]);
    let z = vec![win("notes.exe", r(0, 0, 400, 300), true), win("bank.exe", r(10, 10, 100, 100), true)];
    assert!(blocked_parts(&z, &is_bank).is_empty(), "fully hidden: nothing of it is on screen");
}

#[test]
fn frame_entries_list_blocked_windows_as_visible_parts_and_the_rest_whole() {
    let z = vec![win("notes.exe", r(0, 0, 400, 300), true), win("bank.exe", r(200, 0, 300, 300), true), win("calc.exe", r(0, 400, 50, 50), true)];
    let f = frame_entries(&z, &is_bank);
    let blocked: Vec<Rect> = f.iter().filter(|e| e.info.process_name == "bank.exe").filter_map(|e| e.rect).collect();
    assert_eq!(area(&blocked), 100 * 300);
    assert_eq!(f.iter().filter(|e| e.info.process_name == "notes.exe").count(), 1);
    assert_eq!(f.iter().filter(|e| e.info.process_name == "calc.exe").count(), 1);
    // The engine's `Blocklist::blocked_rects` needs every blocked entry to have a usable rect.
    assert!(f.iter().all(|e| e.rect.is_some()));
}

#[test]
fn zwindow_debug_has_no_title() {
    let mut w = win("a.exe", r(0, 0, 1, 1), true);
    w.info.title = "SECRET-TITLE".into();
    w.info.url = Some("https://secret.example".into());
    let d = format!("{w:?}");
    assert!(!d.contains("SECRET") && !d.contains("secret.example"), "{d}");
}

// ------------------------------------------------------------ region through the same path

struct Fake {
    facts: RefCell<Vec<WindowFacts>>,
    grabs: Cell<u32>,
    last_grab: RefCell<Option<Rect>>,
}
impl Fake {
    fn new(f: Vec<WindowFacts>) -> Self {
        Self { facts: RefCell::new(f), grabs: Cell::new(0), last_grab: RefCell::new(None) }
    }
}
impl Backend for Fake {
    fn dpi_aware(&self) -> bool {
        true
    }
    fn foreground(&self) -> Result<WindowFacts, CaptureError> {
        let mut f = self.facts.borrow_mut();
        if f.len() > 1 { Ok(f.remove(0)) } else { f.first().cloned().ok_or(CaptureError::NoWindow) }
    }
    fn grab(&self, rect: &Rect) -> Result<RawImage, CaptureError> {
        self.grabs.set(self.grabs.get() + 1);
        *self.last_grab.borrow_mut() = Some(*rect);
        let n = rect.width as usize * rect.height as usize * 4;
        Ok(RawImage { width: rect.width, height: rect.height, data: [10u8, 20, 30, 0].iter().copied().cycle().take(n).collect() })
    }
}
fn facts(proc_: &str) -> WindowFacts {
    WindowFacts {
        info: WindowInfo { process_name: proc_.into(), title: "t".into(), url: None },
        rect: r(0, 0, 800, 600),
        monitor: r(0, 0, 1920, 1080),
        dpi: 96,
    }
}
struct Urls;
impl UrlSource for Urls {
    fn url_for(&self, _: &WindowFacts) -> Option<String> {
        Some("https://site.example/page".into())
    }
}

#[test]
fn region_runs_the_same_checks_and_keeps_the_url() {
    let fake = Fake::new(vec![facts("browser.exe")]);
    let got = capture_region_with(&fake, &|_| true, Some(&Urls), &r(100, 100, 200, 120), &[], &Limits::default()).unwrap();
    assert_eq!(*fake.last_grab.borrow(), Some(r(100, 100, 200, 120)));
    assert_eq!(got.facts.info.url.as_deref(), Some("https://site.example/page"));
    assert_eq!(got.attachment.origin, AttachmentOrigin::Region);
    assert_eq!(got.original_size, (200, 120));
}

#[test]
fn region_over_a_blocked_url_never_grabs() {
    let fake = Fake::new(vec![facts("browser.exe")]);
    let res = capture_region_with(
        &fake,
        &|w: &WindowInfo| !w.url.as_deref().unwrap_or("").contains("site.example"),
        Some(&Urls),
        &r(0, 0, 50, 50),
        &[],
        &Limits::default(),
    );
    assert_eq!(res.unwrap_err(), CaptureError::Blocked);
    assert_eq!(fake.grabs.get(), 0);
}

#[test]
fn region_is_discarded_when_the_foreground_changes_during_the_grab() {
    let a = facts("a.exe");
    let mut b = facts("b.exe");
    b.info.title = "x".into();
    let fake = Fake::new(vec![a, b]);
    assert_eq!(
        capture_region_with(&fake, &|_| true, None, &r(0, 0, 50, 50), &[], &Limits::default()).unwrap_err(),
        CaptureError::WindowChanged
    );
}

#[test]
fn region_is_rechecked_after_the_grab() {
    // The URL is fine before the grab and blocked after it.
    struct Flip(Cell<u32>);
    impl UrlSource for Flip {
        fn url_for(&self, _: &WindowFacts) -> Option<String> {
            let n = self.0.get();
            self.0.set(n + 1);
            Some(if n == 0 { "https://ok.example".into() } else { "https://bank.example".into() })
        }
    }
    let fake = Fake::new(vec![facts("browser.exe")]);
    let res = capture_region_with(
        &fake,
        &|w: &WindowInfo| !w.url.as_deref().unwrap_or("").contains("bank"),
        Some(&Flip(Cell::new(0))),
        &r(0, 0, 50, 50),
        &[],
        &Limits::default(),
    );
    assert_eq!(res.unwrap_err(), CaptureError::Blocked);
    assert_eq!(fake.grabs.get(), 1);
}

#[test]
fn region_masks_blocked_windows_and_refuses_an_empty_or_huge_area() {
    use std::io::Cursor;
    let fake = Fake::new(vec![facts("a.exe")]);
    let got = capture_region_with(&fake, &|_| true, None, &r(100, 100, 40, 40), &[r(100, 100, 10, 10)], &Limits::default()).unwrap();
    let dec = png::Decoder::new(Cursor::new(&got.attachment.bytes));
    let mut rd = dec.read_info().unwrap();
    let mut buf = vec![0; rd.output_buffer_size().unwrap()];
    rd.next_frame(&mut buf).unwrap();
    assert_eq!(&buf[..4], &[0, 0, 0, 255], "masked corner");
    assert_eq!(&buf[(5 * 40 + 20) * 4..(5 * 40 + 20) * 4 + 4], &[30, 20, 10, 255], "row 5, col 20 is outside the 10x10 mask: BGRA swapped, opaque");
    let fake = Fake::new(vec![facts("a.exe")]);
    assert_eq!(capture_region_with(&fake, &|_| true, None, &r(0, 0, 0, 10), &[], &Limits::default()).unwrap_err(), CaptureError::EmptyRect);
    assert_eq!(
        capture_region_with(&fake, &|_| true, None, &r(0, 0, 20_000, 20_000), &[], &Limits::default()).unwrap_err(),
        CaptureError::TooLarge
    );
    assert_eq!(fake.grabs.get(), 0);
}
