//! Windows `Capturer` over `capture::{window, screen, selection, uia}` (compiled on Windows only).
//! Small on purpose: the decisions live in [`crate::target`] (which window, selection order,
//! ask-first), in `capture::geometry` (z-order masks, the grab pipeline) and in [`crate::pixels`],
//! all tested on Linux. This file only plugs the OS in.
//!
//! Rules kept here (PLAN 3, 4, 20, T7/T8/T10 follow-ups):
//! - the blocklist runs on the window facts BEFORE any pixel is read (`geometry::capture_with`
//!   and `capture_region_with`, the same path for a window and a region, URL and re-check
//!   included). At capture time `AskFirst` passes only when the engine's vetted window was
//!   ask-first too ([`capture_allowed`]);
//! - `expected_window` is compared by PROCESS and URL, never by title (titles tick);
//! - blocked windows are painted black where they SHOW: `capture::window::enumerate` lists every
//!   window front to back, and an opaque window in front hides what lies under it. Windows of our
//!   own process are painted black too (the popup over the thing the user reads);
//! - the selection is read BEFORE the mini menu takes focus, and only after the blocklist said
//!   `Allow` for that window ([`SelectionPrimer`]); the window in front at that moment is
//!   remembered, because by capture time one of our windows may be in front;
//! - a window of our own process is never the target ([`pick_target`]);
//! - redaction rectangles are applied to the RAW pixels before the downscale (the backend
//!   wrapper below does it inside `grab`, before the masks, the conversion and the encode).
//!
//! When the window enumeration fails (more than 512 windows, or an OS error) a capture is
//! refused, window and region alike ([`require_window_list`]): without the list the masks
//! cannot be trusted.
//!
//! Type-check on Linux (no mingw gcc here; `ring` only needs a C compiler to exist for `check`):
//! `F=<any script that exits 0>; CC_x86_64_pc_windows_gnu=$F AR_x86_64_pc_windows_gnu=$F \
//!  CARGO_TARGET_DIR=<scratch dir> cargo +stable check --target x86_64-pc-windows-gnu -p appcore`.
//! That checks types only; nothing links or runs.
//!
//! UNVERIFIED on Windows: nothing here has run.

use std::sync::{Arc, Mutex};

use capture::blocklist::{Blocklist, Decision, WindowInfo, WindowInfoWithRect};
use capture::geometry::{self, Backend, CaptureError, Limits, RawImage, UrlSource, WindowFacts, ZWindow};
use capture::redact::{redact_rgba, ImageMode};
use capture::screen::WinBackend;
use capture::selection::{capture_target, read_selection, SelectionPolicy, Target};
use contracts::{Attachment, AttachmentKind, CaptureBundle, Rect};
use engine::traits::{CaptureFault, CaptureRequest, Captured, Capturer, SettingsStore};

use crate::ports::CapturePrimer;
use crate::target::{capture_allowed, is_own, pick_target, require_window_list, Pick, PrimeBackend, PrimeWindow, SelectionPrimer};

pub struct WinCapturer {
    settings: Arc<dyn SettingsStore>,
    primer: Arc<SelectionPrimer>,
    own_pid: u32,
    /// Rectangles (virtual-screen pixels) to redact on the raw pixels, for example password
    /// fields. Nothing fills it yet: `capture` exposes no UIA field rectangles.
    redact_rects: Mutex<Vec<Rect>>,
}

impl WinCapturer {
    pub fn new(settings: Arc<dyn SettingsStore>) -> Self {
        let own_pid = capture::window::own_pid();
        let primer = Arc::new(SelectionPrimer::new(settings.clone(), Arc::new(WinPrime::default()), own_pid));
        Self { settings, primer, own_pid, redact_rects: Mutex::new(Vec::new()) }
    }

    pub fn set_redaction_rects(&self, rects: Vec<Rect>) {
        *self.redact_rects.lock().unwrap_or_else(|p| p.into_inner()) = rects;
    }

    fn blocklist(&self) -> Result<Blocklist, CaptureFault> {
        let s = self.settings.load().map_err(|_| CaptureFault::Unavailable)?;
        Blocklist::from_rules(&s.block_rules).map_err(|_| CaptureFault::Unavailable)
    }
}

fn fault(e: CaptureError) -> CaptureFault {
    match e {
        CaptureError::NoWindow | CaptureError::Blocked | CaptureError::WindowChanged | CaptureError::UnknownProcess => {
            CaptureFault::Unavailable
        }
        _ => CaptureFault::Failed,
    }
}

/// Same window = same process and same URL. The title is never compared.
fn same_window(expected: &WindowInfo, now: &WindowInfo) -> bool {
    expected.process_name.eq_ignore_ascii_case(&now.process_name) && expected.url == now.url
}

/// Where the URL of the target comes from.
enum Url {
    /// Read it now from the live foreground window.
    Live(Option<Target>),
    /// The one remembered at prime time (the window is not in front).
    Fixed(Option<String>),
}

impl UrlSource for Url {
    fn url_for(&self, facts: &WindowFacts) -> Option<String> {
        match self {
            Url::Live(t) => {
                let t = t.as_ref().filter(|t| t.process_name.eq_ignore_ascii_case(&facts.info.process_name))?;
                capture::uia::browser_url(t)
            }
            Url::Fixed(u) => u.clone(),
        }
    }
}

/// The window a capture is about: its facts (with URL), where its URL comes from, and the live
/// `Target` when it is the foreground window.
struct Chosen {
    /// `None` = the foreground window; `Some(hwnd)` = this window.
    hwnd: Option<isize>,
    facts: WindowFacts,
    url: Url,
    target: Option<Target>,
}

impl WinCapturer {
    fn choose(&self, z: &[ZWindow]) -> Result<Chosen, CaptureFault> {
        let remembered = self.primer.window();
        match pick_target(capture::window::foreground_pid(), self.own_pid, remembered.as_ref().map(|w| w.hwnd), z) {
            Pick::Foreground => {
                let target = capture_target();
                let mut facts = capture::window::foreground_facts().map_err(fault)?;
                if facts.info.url.is_none() {
                    facts.info.url = target.as_ref().and_then(capture::uia::browser_url);
                }
                Ok(Chosen { hwnd: None, facts, url: Url::Live(target.clone()), target })
            }
            Pick::Window(h) => {
                let mut facts = capture::window::facts_of(h).map_err(fault)?;
                // The remembered window must still be the same program (handles can be reused).
                let url = match remembered.as_ref().filter(|w| w.hwnd == h) {
                    Some(w) if !w.info.process_name.eq_ignore_ascii_case(&facts.info.process_name) => {
                        return Err(CaptureFault::Unavailable)
                    }
                    Some(w) => w.info.url.clone(),
                    None => None,
                };
                facts.info.url = url.clone();
                Ok(Chosen { hwnd: Some(h), facts, url: Url::Fixed(url), target: None })
            }
            Pick::Refuse => Err(CaptureFault::Unavailable),
        }
    }
}

/// `WinBackend` for one chosen window, plus redaction of the raw BGRA buffer inside `grab`.
struct PickedBackend<'a> {
    hwnd: Option<isize>,
    redact: &'a [Rect],
}

impl Backend for PickedBackend<'_> {
    fn dpi_aware(&self) -> bool {
        WinBackend.dpi_aware()
    }
    fn foreground(&self) -> Result<WindowFacts, CaptureError> {
        match self.hwnd {
            None => WinBackend.foreground(),
            Some(h) => capture::window::facts_of(h),
        }
    }
    fn grab(&self, rect: &Rect) -> Result<RawImage, CaptureError> {
        let mut img = WinBackend.grab(rect)?;
        let local: Vec<Rect> = self.redact.iter().map(|r| geometry::relative_to(r, rect)).collect();
        // Black fill is the same in BGRA and RGBA.
        redact_rgba(&mut img.data, img.width, img.height, &local, ImageMode::Fill([0, 0, 0]))
            .map_err(|_| CaptureError::Grab("bad buffer".into()))?;
        Ok(img)
    }
}

impl Capturer for WinCapturer {
    fn active_window(&self) -> Result<WindowInfo, CaptureFault> {
        let z = capture::window::enumerate().unwrap_or_default();
        Ok(self.choose(&z)?.facts.info)
    }

    fn frame(&self) -> Result<Vec<WindowInfoWithRect>, CaptureFault> {
        let bl = self.blocklist()?;
        match capture::window::enumerate() {
            Ok(z) => Ok(geometry::frame_entries(&z, &|w| {
                is_own(w, self.own_pid) || matches!(bl.check(&w.info), Decision::Block(_))
            })),
            Err(_) => {
                let f = capture::window::foreground_facts().map_err(fault)?;
                Ok(vec![WindowInfoWithRect { info: f.info, rect: Some(f.rect) }])
            }
        }
    }

    fn capture(&self, req: &CaptureRequest) -> Result<Captured, CaptureFault> {
        let bl = self.blocklist()?;
        // No window list, no capture: the masks cannot be trusted (fail closed, window and region).
        let z = require_window_list(capture::window::enumerate())?;
        let chosen = self.choose(&z)?;
        if !same_window(&req.expected_window, &chosen.facts.info) {
            return Err(CaptureFault::Unavailable);
        }
        // Black out what the engine listed and what shows NOW (a window may have moved since).
        let mut masks = req.blocked_rects.clone();
        masks.extend(geometry::blocked_parts(&z, &|w| {
            is_own(w, self.own_pid) || matches!(bl.check(&w.info), Decision::Block(_))
        }));
        let check = |w: &WindowInfo| capture_allowed(&bl, &req.expected_window, w);
        let redact = self.redact_rects.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let limits = Limits::default();
        let backend = PickedBackend { hwnd: chosen.hwnd, redact: &redact };
        let got = match req.region {
            None => geometry::capture_with(&backend, &check, Some(&chosen.url), &masks, &limits),
            Some(r) => geometry::capture_region_with(&backend, &check, Some(&chosen.url), &r, &masks, &limits),
        }
        .map_err(fault)?;

        let info = got.facts.info;
        let text = if req.region.is_some() { None } else { self.selection_text(&info, chosen.target.as_ref()) };
        Ok(Captured {
            bundle: CaptureBundle {
                text,
                window_title: info.title,
                process_name: info.process_name,
                url: info.url,
                attachments: Vec::new(),
            },
            attachments: vec![Attachment::new(AttachmentKind::Image, "image/png", got.attachment.origin, got.attachment.bytes)],
        })
    }
}

impl WinCapturer {
    /// The text read at prime time (after the blocklist) if it is recent and belongs to this
    /// program; else, for the live foreground window only, a read now.
    fn selection_text(&self, info: &WindowInfo, live: Option<&Target>) -> Option<String> {
        if let Some(t) = self.primer.take_text(&info.process_name) {
            return Some(t);
        }
        let t = live.filter(|t| t.process_name.eq_ignore_ascii_case(&info.process_name))?;
        read_selection(t, &SelectionPolicy::default()).text.map(|c| c.as_str().to_string())
    }
}

impl CapturePrimer for WinCapturer {
    fn prime(&self) {
        self.primer.prime();
    }
    fn clear(&self) {
        self.primer.clear();
    }
}

/// `PrimeBackend` over the foreground window and the selection reader.
#[derive(Default)]
struct WinPrime {
    last: Mutex<Option<Target>>,
}

impl PrimeBackend for WinPrime {
    fn foreground(&self) -> Option<PrimeWindow> {
        let t = capture_target()?;
        let mut info = capture::window::facts_of(t.hwnd).ok()?.info;
        info.url = capture::uia::browser_url(&t);
        let w = PrimeWindow { hwnd: t.hwnd, pid: t.pid, info };
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = Some(t);
        Some(w)
    }

    fn read_selection(&self, w: &PrimeWindow) -> Option<String> {
        let t = self.last.lock().unwrap_or_else(|p| p.into_inner()).clone().filter(|t| t.hwnd == w.hwnd)?;
        read_selection(&t, &SelectionPolicy::default()).text.map(|c| c.as_str().to_string())
    }
}
