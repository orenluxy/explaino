use capture::blocklist::WindowInfo;
use capture::geometry::*;
use contracts::Rect;
use std::cell::{Cell, RefCell};

fn r(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect { x, y, width: w, height: h }
}

#[test]
fn dpi_scale_table() {
    for (dpi, pct) in [(96, 100), (120, 125), (144, 150), (168, 175), (192, 200), (288, 300)] {
        assert_eq!(scale_percent(dpi), pct, "dpi {dpi}");
    }
    assert_eq!(logical_to_physical(100, 120), 125);
    assert_eq!(logical_to_physical(101, 144), 152); // 151.5 rounds up
    assert_eq!(logical_to_physical(-100, 144), -150);
    assert_eq!(logical_to_physical(-1, 120), -1); // -1.25 -> -1
    assert_eq!(physical_to_logical(150, 144), 100);
    assert_eq!(physical_to_logical(5, 0), 5);
}

#[test]
fn intersect_and_clamp() {
    assert_eq!(intersect(&r(0, 0, 10, 10), &r(5, 5, 10, 10)), Some(r(5, 5, 5, 5)));
    assert_eq!(intersect(&r(0, 0, 10, 10), &r(10, 0, 5, 5)), None); // touching edge
    // window hanging off a monitor that sits left of the primary
    let mon = r(-1920, 0, 1920, 1080);
    assert_eq!(clamp_to(&r(-2000, 100, 400, 300), &mon), Some(r(-1920, 100, 320, 300)));
    assert_eq!(clamp_to(&r(100, 100, 50, 50), &mon), None);
    // no i32 overflow near the limits
    assert_eq!(intersect(&r(i32::MAX - 5, 0, 100, 5), &r(i32::MAX - 2, 0, 100, 5)), Some(r(i32::MAX - 2, 0, 97, 5)));
    assert_eq!(relative_to(&r(-1800, 50, 10, 10), &mon), r(120, 50, 10, 10));
}

#[test]
fn fit_size_cases() {
    assert_eq!(fit_size(3840, 2160, 1920), (1920, 1080));
    assert_eq!(fit_size(1000, 500, 1920), (1000, 500)); // never upscale
    assert_eq!(fit_size(1000, 4000, 1000), (250, 1000));
    assert_eq!(fit_size(10000, 1, 100), (100, 1)); // floor of 1 px
    assert_eq!(fit_size(10, 10, 0), (10, 10));
}

fn solid(w: u32, h: u32, px: [u8; 4]) -> RawImage {
    RawImage { width: w, height: h, data: px.iter().copied().cycle().take((w * h * 4) as usize).collect() }
}

#[test]
fn bgra_swap_makes_opaque_rgba() {
    let mut d = vec![1, 2, 3, 0, 10, 20, 30, 7];
    bgra_to_rgba_opaque(&mut d);
    assert_eq!(d, vec![3, 2, 1, 255, 30, 20, 10, 255]);
}

#[test]
fn mask_paints_only_inside_image() {
    let mut img = solid(4, 4, [9, 9, 9, 255]);
    // image origin at (100,200); mask overlaps the left/top edge and extends outside
    mask_rects(&mut img, (100, 200), &[r(98, 198, 4, 4)]); // covers image cols 0..2 rows 0..2
    for y in 0..4usize {
        for x in 0..4usize {
            let p = &img.data[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
            let masked = x < 2 && y < 2;
            assert_eq!(p, if masked { [0, 0, 0, 255] } else { [9, 9, 9, 255] }, "({x},{y})");
        }
    }
    mask_rects(&mut img, (100, 200), &[r(0, 0, 5, 5)]); // fully outside: no panic, no change
}

#[test]
fn downscale_averages() {
    // 2x2 -> 1x1 averages the four pixels
    let img = RawImage { width: 2, height: 2, data: vec![0, 0, 0, 255, 100, 100, 100, 255, 200, 200, 200, 255, 100, 100, 100, 255] };
    let d = downscale(&img, 1, 1);
    assert_eq!(d.data, vec![100, 100, 100, 255]);
    assert_eq!(downscale(&img, 2, 2), img);
    let big = solid(1001, 333, [5, 6, 7, 255]);
    let d = downscale(&big, 77, 25); // non-integer ratio must not panic
    assert!(d.data.chunks(4).all(|p| p == [5, 6, 7, 255]));
}

fn decode(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let dec = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut rd = dec.read_info().unwrap();
    let mut buf = vec![0; rd.output_buffer_size().unwrap()];
    let info = rd.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

#[test]
fn png_round_trip_and_bad_buffer() {
    let img = RawImage { width: 2, height: 1, data: vec![1, 2, 3, 255, 4, 5, 6, 255] };
    let bytes = encode_png(&img).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(decode(&bytes), (2, 1, img.data.clone()));
    assert!(encode_png(&RawImage { width: 2, height: 2, data: vec![0; 4] }).is_err());
    assert!(encode_png(&RawImage { width: 0, height: 0, data: vec![] }).is_err());
}

#[test]
fn cap_downscales_edge_and_bytes() {
    let img = solid(400, 200, [1, 2, 3, 255]);
    let b = encode_capped(&img, &Limits { max_edge: 100, max_bytes: usize::MAX }).unwrap();
    let (w, h, _) = decode(&b);
    assert_eq!((w, h), (100, 50));
    // noisy image + tiny byte cap forces shrinking, and an impossible cap fails
    let mut noisy = solid(256, 256, [0, 0, 0, 255]);
    let mut s = 12345u32;
    for v in noisy.data.iter_mut() {
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        *v = (s >> 24) as u8;
    }
    let full = encode_png(&noisy).unwrap().len();
    let b = encode_capped(&noisy, &Limits { max_edge: 4096, max_bytes: full / 2 }).unwrap();
    assert!(b.len() <= full / 2);
    assert_eq!(encode_capped(&noisy, &Limits { max_edge: 4096, max_bytes: 10 }), Err(CaptureError::TooLarge));
}

// ------------------------------------------------------------- pipeline

struct Fake {
    aware: bool,
    facts: RefCell<Vec<WindowFacts>>, // popped front per foreground() call; last one repeats
    grabs: Cell<u32>,
    last_grab: RefCell<Option<Rect>>,
}

impl Fake {
    fn new(f: Vec<WindowFacts>) -> Self {
        Self { aware: true, facts: RefCell::new(f), grabs: Cell::new(0), last_grab: RefCell::new(None) }
    }
}

impl Backend for Fake {
    fn dpi_aware(&self) -> bool {
        self.aware
    }
    fn foreground(&self) -> Result<WindowFacts, CaptureError> {
        let mut f = self.facts.borrow_mut();
        if f.len() > 1 { Ok(f.remove(0)) } else { f.first().cloned().ok_or(CaptureError::NoWindow) }
    }
    fn grab(&self, rect: &Rect) -> Result<RawImage, CaptureError> {
        self.grabs.set(self.grabs.get() + 1);
        *self.last_grab.borrow_mut() = Some(*rect);
        Ok(solid(rect.width, rect.height, [10, 20, 30, 0])) // BGRA, alpha 0 like GDI
    }
}

fn facts(title: &str) -> WindowFacts {
    WindowFacts {
        info: WindowInfo { process_name: "notepad.exe".into(), title: title.into(), url: None },
        rect: r(-1900, 10, 400, 300),
        monitor: r(-1920, 0, 1920, 1080),
        dpi: 144,
    }
}

#[test]
fn blocked_window_never_grabs() {
    let fake = Fake::new(vec![facts("secret")]);
    let res = capture_with(&fake, &|_| false, None, &[], &Limits::default());
    assert_eq!(res.unwrap_err(), CaptureError::Blocked);
    assert_eq!(fake.grabs.get(), 0);
}

#[test]
fn allowed_window_yields_png_attachment() {
    let fake = Fake::new(vec![facts("doc")]);
    let got = capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap();
    assert_eq!(fake.grabs.get(), 1);
    assert_eq!(got.original_size, (400, 300));
    assert_eq!(got.attachment.mime, "image/png");
    assert_eq!(got.attachment.bytes_len, got.attachment.bytes.len());
    let (w, h, px) = decode(&got.attachment.bytes);
    assert_eq!((w, h), (400, 300));
    assert_eq!(&px[..4], &[30, 20, 10, 255]); // swapped to RGBA, opaque
}

#[test]
fn grab_rect_is_clamped_to_monitor() {
    let mut f = facts("doc");
    f.rect = r(-2000, 10, 400, 300); // 80 px hang off the left monitor edge
    let fake = Fake::new(vec![f]);
    capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap();
    assert_eq!(*fake.last_grab.borrow(), Some(r(-1920, 10, 320, 300)));
    let mut off = facts("doc");
    off.rect = r(500, 10, 10, 10);
    let fake = Fake::new(vec![off]);
    assert_eq!(capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap_err(), CaptureError::EmptyRect);
    assert_eq!(fake.grabs.get(), 0);
}

struct FixedUrl;
impl UrlSource for FixedUrl {
    fn url_for(&self, _: &WindowFacts) -> Option<String> {
        Some("https://bank.example/login".into())
    }
}

#[test]
fn url_hook_runs_before_check() {
    let fake = Fake::new(vec![facts("tab")]);
    let seen = RefCell::new(None);
    let res = capture_with(
        &fake,
        &|w: &WindowInfo| {
            *seen.borrow_mut() = w.url.clone();
            w.url.as_deref() != Some("https://bank.example/login")
        },
        Some(&FixedUrl),
        &[],
        &Limits::default(),
    );
    assert_eq!(res.unwrap_err(), CaptureError::Blocked);
    assert_eq!(seen.borrow().as_deref(), Some("https://bank.example/login"));
    assert_eq!(fake.grabs.get(), 0);
}

fn with(f: &WindowFacts, title: &str, proc_: &str, rect: Option<Rect>) -> WindowFacts {
    let mut n = f.clone();
    n.info.title = title.into();
    n.info.process_name = proc_.into();
    if let Some(r) = rect {
        n.rect = r;
    }
    n
}

#[test]
fn recheck_rect_change_discards() {
    let a = facts("a");
    let fake = Fake::new(vec![a.clone(), with(&a, "a", "notepad.exe", Some(r(-1900, 10, 401, 300)))]);
    assert_eq!(capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap_err(), CaptureError::WindowChanged);
}

#[test]
fn recheck_process_change_discards() {
    let a = facts("a");
    let fake = Fake::new(vec![a.clone(), with(&a, "a", "other.exe", None)]);
    assert_eq!(capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap_err(), CaptureError::WindowChanged);
}

#[test]
fn ticking_title_is_allowed_but_rechecked() {
    let a = facts("video 0:01");
    let fake = Fake::new(vec![a.clone(), with(&a, "video 0:02", "notepad.exe", None)]);
    let got = capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap();
    assert_eq!(got.facts.info.title, "video 0:02");
    // a title that turns blocked during the grab discards the capture
    let fake = Fake::new(vec![a.clone(), with(&a, "my bank", "notepad.exe", None)]);
    let res = capture_with(&fake, &|w: &WindowInfo| w.title != "my bank", None, &[], &Limits::default());
    assert_eq!(res.unwrap_err(), CaptureError::Blocked);
    assert_eq!(fake.grabs.get(), 1);
}

struct Urls(Cell<u32>);
impl UrlSource for Urls {
    fn url_for(&self, _: &WindowFacts) -> Option<String> {
        let n = self.0.get();
        self.0.set(n + 1);
        Some(if n == 0 { "https://ok.example".into() } else { "https://bank.example/".into() })
    }
}

#[test]
fn url_turning_blocked_after_grab_discards() {
    let fake = Fake::new(vec![facts("tab")]);
    let urls = Urls(Cell::new(0));
    let res = capture_with(&fake, &|w: &WindowInfo| !w.url.as_deref().unwrap_or("").contains("bank"), Some(&urls), &[], &Limits::default());
    assert_eq!(res.unwrap_err(), CaptureError::Blocked);
    assert_eq!(urls.0.get(), 2);
}

#[test]
fn empty_process_name_never_grabs() {
    let a = facts("x");
    let fake = Fake::new(vec![with(&a, "x", "", None)]);
    assert_eq!(capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap_err(), CaptureError::UnknownProcess);
    assert_eq!(fake.grabs.get(), 0);
}

#[test]
fn not_dpi_aware_never_grabs() {
    let mut fake = Fake::new(vec![facts("x")]);
    fake.aware = false;
    assert_eq!(capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap_err(), CaptureError::NotDpiAware);
    assert_eq!(fake.grabs.get(), 0);
}

#[test]
fn mask_uses_clamped_origin() {
    let mut f = facts("x");
    f.rect = r(-2000, 10, 400, 300); // 80 px off the monitor; grab starts at x=-1920
    let fake = Fake::new(vec![f]);
    let got = capture_with(&fake, &|_| true, None, &[r(-1920, 10, 10, 10)], &Limits::default()).unwrap();
    let (w, _, px) = decode(&got.attachment.bytes);
    assert_eq!(w, 320);
    assert_eq!(&px[..4], &[0, 0, 0, 255]); // top-left of the grab is masked
    let at = (10 * 320 + 10) * 4;
    assert_eq!(&px[at..at + 4], &[30, 20, 10, 255]); // just outside the mask
}

#[test]
fn debug_output_has_no_title_url_or_pixels() {
    let mut f = facts("SECRET-TITLE");
    f.info.url = Some("https://SECRET-URL".into());
    let fake = Fake::new(vec![f.clone()]);
    let got = capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap();
    for d in [format!("{f:?}"), format!("{got:?}"), format!("{:?}", solid(2, 2, [77, 78, 79, 255]))] {
        assert!(!d.contains("SECRET") && !d.contains("77, 78"), "{d}");
    }
}

#[test]
fn huge_area_is_refused_before_grab() {
    let mut f = facts("x");
    f.rect = r(0, 0, 20000, 20000);
    f.monitor = r(0, 0, 20000, 20000);
    let fake = Fake::new(vec![f]);
    assert_eq!(capture_with(&fake, &|_| true, None, &[], &Limits::default()).unwrap_err(), CaptureError::TooLarge);
    assert_eq!(fake.grabs.get(), 0);
}

#[test]
fn extreme_values_do_not_panic() {
    assert_eq!(scale_percent(u32::MAX), u32::MAX); // saturates, no overflow panic
    assert_eq!(logical_to_physical(i32::MAX, u32::MAX), i32::MAX);
    assert_eq!(logical_to_physical(i32::MIN, u32::MAX), i32::MIN);
    assert_eq!(physical_to_logical(i32::MAX, 1), i32::MAX);
    assert_eq!(relative_to(&r(i32::MIN, 0, 1, 1), &r(i32::MAX, 0, 1, 1)).x, i32::MIN);
    let z = RawImage { width: 0, height: 5, data: vec![] };
    assert!(encode_capped(&z, &Limits::default()).is_err());
    assert_eq!(downscale(&solid(4, 4, [1, 1, 1, 1]), 0, 2).width, 0);
}

#[test]
fn masks_are_black_in_output() {
    let fake = Fake::new(vec![facts("doc")]);
    let mask = r(-1900, 10, 10, 10); // top-left 10x10 of the window
    let got = capture_with(&fake, &|_| true, None, &[mask], &Limits::default()).unwrap();
    let (_, _, px) = decode(&got.attachment.bytes);
    assert_eq!(&px[..4], &[0, 0, 0, 255]);
    let at = (10 * 400 + 10) * 4;
    assert_eq!(&px[at..at + 4], &[30, 20, 10, 255]);
}

#[test]
fn big_window_is_downscaled_to_cap() {
    let mut f = facts("big");
    f.rect = r(-1920, 0, 1920, 1080);
    let fake = Fake::new(vec![f]);
    let got = capture_with(&fake, &|_| true, None, &[], &Limits { max_edge: 960, max_bytes: usize::MAX }).unwrap();
    assert_eq!(got.original_size, (1920, 1080));
    let (w, h, _) = decode(&got.attachment.bytes);
    assert_eq!((w, h), (960, 540));
}
