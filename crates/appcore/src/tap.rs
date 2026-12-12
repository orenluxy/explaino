//! Records what the capturer returned and what the redactor passed on, so the popup and the
//! preview can show the exact content. Bytes are wiped when replaced or dropped.

use std::sync::{Arc, Mutex};

use capture::blocklist::{WindowInfo, WindowInfoWithRect};
use contracts::{Attachment, CaptureBundle};
use engine::traits::{CaptureFault, CaptureRequest, Captured, Capturer, Redactor};
use zeroize::Zeroize;

use crate::wire::AttachmentView;

#[derive(Clone)]
pub struct View {
    pub bundle: CaptureBundle,
    /// Stable ids `att-N` so the UI can ask for one image later.
    pub attachments: Vec<(String, Attachment)>,
}

impl View {
    pub fn views(&self) -> Vec<AttachmentView> {
        self.attachments
            .iter()
            .map(|(id, a)| AttachmentView {
                id: id.clone(),
                kind: a.kind,
                mime: a.mime.clone(),
                origin: a.origin,
                bytes_len: a.bytes_len,
                name: None,
                thumbnail: None,
            })
            .collect()
    }
}

impl Drop for View {
    fn drop(&mut self) {
        for (_, a) in &mut self.attachments {
            a.bytes.zeroize();
        }
    }
}

thread_local! {
    /// The request id the current worker thread works for. The tap accepts writes only from the
    /// worker of the request it was opened for, so a stopped or replaced request that finishes its
    /// capture late cannot overwrite the newer one.
    static OWNER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` as the worker of request `id` (see `OWNER`).
pub fn as_owner<R>(id: &str, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<String>);
    impl Drop for Reset {
        fn drop(&mut self) {
            let prev = self.0.take();
            OWNER.with(|o| *o.borrow_mut() = prev);
        }
    }
    let _reset = Reset(OWNER.with(|o| o.borrow_mut().replace(id.to_string())));
    f()
}

#[derive(Default)]
struct Data {
    /// The request the tap is open for (set by `accept`).
    current: Option<String>,
    /// Bumped by every `accept`; lets a late clear see that a newer request began.
    generation: u64,
    window: Option<WindowInfo>,
    captured: Option<View>,
    redacted: Option<View>,
    blocked: usize,
    next: u64,
}

#[derive(Default)]
pub struct ContextTap {
    d: Mutex<Data>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl ContextTap {
    /// A new trigger was accepted: drop the old view and open the tap for `id` only.
    pub fn accept(&self, id: &str) {
        let mut d = lock(&self.d);
        d.generation += 1;
        d.current = Some(id.to_string());
        d.captured = None;
        d.redacted = None;
        d.window = None;
        d.blocked = 0;
    }
    pub fn generation(&self) -> u64 {
        lock(&self.d).generation
    }
    /// Clear when no newer request was accepted since `generation` was read, or when the view is
    /// the one of request `owner` (its own worker finishing).
    pub fn clear_if_stale(&self, generation: u64, owner: &str) {
        let mut d = lock(&self.d);
        if d.generation == generation || d.current.as_deref() == Some(owner) {
            d.captured = None;
            d.redacted = None;
            d.window = None;
            d.blocked = 0;
            d.current = None;
        }
    }
    fn writable(d: &Data) -> bool {
        let me = OWNER.with(|o| o.borrow().clone());
        d.current.is_some() && d.current == me
    }
    pub fn clear(&self) {
        let mut d = lock(&self.d);
        d.generation += 1;
        d.current = None;
        d.captured = None;
        d.redacted = None;
        d.window = None;
        d.blocked = 0;
    }
    fn make_view(d: &mut Data, c: &Captured) -> View {
        let mut atts = Vec::new();
        for a in &c.attachments {
            d.next += 1;
            atts.push((format!("att-{}", d.next), a.clone()));
        }
        View { bundle: c.bundle.clone(), attachments: atts }
    }
    pub fn record_window(&self, w: &WindowInfo) {
        let mut d = lock(&self.d);
        if Self::writable(&d) {
            d.window = Some(w.clone());
        }
    }
    pub fn record_captured(&self, c: &Captured, blocked: usize) {
        let mut d = lock(&self.d);
        if !Self::writable(&d) {
            return;
        }
        let v = Self::make_view(&mut d, c);
        d.captured = Some(v);
        d.redacted = None;
        d.blocked = blocked;
    }
    pub fn record_redacted(&self, c: &Captured) {
        let mut d = lock(&self.d);
        if !Self::writable(&d) {
            return;
        }
        // Keep the ids of the captured view: same attachments, same order.
        let ids: Vec<String> = d.captured.as_ref().map(|v| v.attachments.iter().map(|(i, _)| i.clone()).collect()).unwrap_or_default();
        let mut atts = Vec::new();
        for (i, a) in c.attachments.iter().enumerate() {
            let id = ids.get(i).cloned().unwrap_or_else(|| {
                d.next += 1;
                format!("att-{}", d.next)
            });
            atts.push((id, a.clone()));
        }
        d.redacted = Some(View { bundle: c.bundle.clone(), attachments: atts });
    }
    /// What is sent: the redacted view when the redactor ran, else the captured view.
    pub fn final_view(&self) -> Option<View> {
        let d = lock(&self.d);
        d.redacted.clone().or_else(|| d.captured.clone())
    }
    pub fn window(&self) -> Option<WindowInfo> {
        lock(&self.d).window.clone()
    }
    pub fn blocked_count(&self) -> usize {
        lock(&self.d).blocked
    }
}

/// Capturer decorator: passes everything through and records.
pub struct TappedCapturer {
    pub inner: Arc<dyn Capturer>,
    pub tap: Arc<ContextTap>,
}

impl Capturer for TappedCapturer {
    fn active_window(&self) -> Result<WindowInfo, CaptureFault> {
        let w = self.inner.active_window()?;
        self.tap.record_window(&w);
        Ok(w)
    }
    fn frame(&self) -> Result<Vec<WindowInfoWithRect>, CaptureFault> {
        self.inner.frame()
    }
    fn capture(&self, req: &CaptureRequest) -> Result<Captured, CaptureFault> {
        let c = self.inner.capture(req)?;
        self.tap.record_captured(&c, req.blocked_rects.len());
        Ok(c)
    }
}

/// Redactor decorator.
pub struct TappedRedactor {
    pub inner: Arc<dyn Redactor>,
    pub tap: Arc<ContextTap>,
}

impl Redactor for TappedRedactor {
    fn redact(&self, captured: Captured, blocked_rects: &[contracts::Rect]) -> Captured {
        let out = self.inner.redact(captured, blocked_rects);
        self.tap.record_redacted(&out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contracts::{AttachmentKind, AttachmentOrigin};

    fn captured(tag: u8) -> Captured {
        Captured {
            bundle: CaptureBundle {
                text: Some(format!("text-{tag}")),
                window_title: String::new(),
                process_name: "p.exe".into(),
                url: None,
                attachments: Vec::new(),
            },
            attachments: vec![Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, vec![tag; 4])],
        }
    }

    fn text(t: &ContextTap) -> Option<String> {
        t.final_view().and_then(|v| v.bundle.text.clone())
    }

    #[test]
    fn only_the_worker_of_the_open_request_can_write() {
        let t = ContextTap::default();
        // nothing accepted yet: nobody may write
        as_owner("r1", || t.record_captured(&captured(1), 0));
        assert_eq!(text(&t), None);
        t.accept("r1");
        // a thread that is nobody's worker cannot write
        t.record_captured(&captured(9), 0);
        assert_eq!(text(&t), None);
        as_owner("r1", || t.record_captured(&captured(1), 0));
        assert_eq!(text(&t).as_deref(), Some("text-1"));
        // a newer trigger replaces the view; the older worker finishing late is ignored
        t.accept("r2");
        assert_eq!(text(&t), None);
        as_owner("r2", || t.record_captured(&captured(2), 0));
        as_owner("r1", || {
            t.record_captured(&captured(1), 0);
            t.record_redacted(&captured(1));
            t.record_window(&capture::blocklist::WindowInfo { process_name: "old.exe".into(), title: String::new(), url: None });
        });
        assert_eq!(text(&t).as_deref(), Some("text-2"));
        assert!(t.window().is_none(), "the old worker's window facts are ignored too");
    }

    #[test]
    fn a_late_clear_never_wipes_a_newer_request() {
        let t = ContextTap::default();
        t.accept("r1");
        let g = t.generation();
        t.accept("r2");
        as_owner("r2", || t.record_captured(&captured(2), 0));
        t.clear_if_stale(g, "someone-else");
        assert_eq!(text(&t).as_deref(), Some("text-2"));
        // its own worker finishing with nothing held does clear it
        t.clear_if_stale(g, "r2");
        assert_eq!(text(&t), None);
    }
}
