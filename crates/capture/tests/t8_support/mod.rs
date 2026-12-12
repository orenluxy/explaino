//! Fakes for the T8 tests: one shared virtual world (clipboard, keyboard, focus, time).
#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use capture::selection_core::clipboard::{
    plan_snapshot, ClipError, Clipboard, CurrentView, RestoreDecision, SaveAs, SavedData, Snapshot, TextRead,
    CF_UNICODETEXT,
};
use capture::selection_core::flow::{
    Clock, FocusInfo, KeyError, KeySender, ProbeError, Target, UiaProvider, UiaSelection,
};
use capture::selection_core::password::{EditSignal, PasswordSignals};

pub type Content = Vec<(u32, SavedData)>;

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub fn utf16z(s: &str) -> Vec<u8> {
    let mut b = Vec::new();
    for u in s.encode_utf16().chain(std::iter::once(0)) {
        b.extend_from_slice(&u.to_le_bytes());
    }
    b
}

pub fn text_item(s: &str) -> (u32, SavedData) {
    (CF_UNICODETEXT, SavedData::Global(utf16z(s)))
}

pub fn text_of(c: &Content) -> Option<String> {
    c.iter().find(|(f, _)| *f == CF_UNICODETEXT).map(|(_, d)| match d {
        SavedData::Global(b) => {
            let units: Vec<u16> = b.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            String::from_utf16_lossy(&units[..end])
        }
        SavedData::EnhMetafile(_) => String::new(),
    })
}

#[derive(Clone)]
pub enum CopyBehavior {
    /// The app ignores Ctrl+C (or has no selection).
    Ignore,
    /// The app writes `content` after `delay` (seq +2: empty, then set).
    WriteAfter(Duration, Content),
    /// The app first empties the clipboard, then writes `content` later.
    EmptyThenWrite(Duration, Duration, Content),
}

pub struct World {
    pub now: Duration,
    pub seq: u32,
    pub content: Content,
    /// The clipboard counts as held open by another window in [from, to).
    pub busy: Vec<(Duration, Duration)>,
    /// Writes by another process (owner FOREIGN_PID).
    pub scheduled: Vec<(Duration, Content)>,
    /// Writes by the target app (owner TARGET_PID), from its Ctrl+C handling.
    pub app_scheduled: Vec<(Duration, Content)>,
    /// Writes with an explicit owner (`None` = no owner window), e.g. the app's Ctrl+C answer.
    pub owned_scheduled: Vec<(Duration, Content, Option<u32>)>,
    /// Written right after the next `restore_if` returns (a race inside the watcher).
    pub after_restore_if_write: Option<(Content, Option<u32>)>,
    /// Process of the clipboard owner window.
    pub owner_pid: Option<u32>,
    pub focused_pid: Option<u32>,
    /// Formats the owner fails to render (GetClipboardData fails).
    pub unrenderable: Vec<u32>,
    /// `snapshot` blocks until this receiver gets a message (a hung delayed-render owner).
    pub hang_snapshot: Option<std::sync::mpsc::Receiver<()>>,
    pub copy: CopyBehavior,
    pub foreground: Option<isize>,
    pub focused_root: Option<isize>,
    pub password: PasswordSignals,
    pub uia: Result<UiaSelection, ProbeError>,
    pub modifiers_until: Duration,
    pub panic_on_read: bool,
    pub read_error: Option<ClipError>,
    pub restore_os_errors: u32,
    /// Content written by "someone else" right after our read returns.
    pub after_read_write: Option<Content>,
    /// Like `after_read_write`, with an explicit owner (`None` = no owner window).
    pub after_read_write_owned: Option<(Content, Option<u32>)>,
    // counters
    pub clipboard_calls: u32,
    pub keystrokes: u32,
    pub restore_writes: u32,
    pub uia_text_calls: u32,
}

impl World {
    pub fn new(content: Content) -> Rc<RefCell<World>> {
        Rc::new(RefCell::new(World {
            now: Duration::ZERO,
            seq: 100,
            content,
            busy: vec![],
            scheduled: vec![],
            app_scheduled: vec![],
            owned_scheduled: vec![],
            after_restore_if_write: None,
            owner_pid: Some(FOREIGN_PID),
            focused_pid: Some(TARGET_PID),
            unrenderable: vec![],
            hang_snapshot: None,
            copy: CopyBehavior::Ignore,
            foreground: Some(TARGET_HWND),
            focused_root: Some(TARGET_HWND),
            password: PasswordSignals { uia_is_password: Some(false), edit: EditSignal::NotAnEdit },
            uia: Ok(UiaSelection::Unsupported),
            modifiers_until: Duration::ZERO,
            panic_on_read: false,
            read_error: None,
            restore_os_errors: 0,
            after_read_write: None,
            after_read_write_owned: None,
            clipboard_calls: 0,
            keystrokes: 0,
            restore_writes: 0,
            uia_text_calls: 0,
        }))
    }

    pub fn write(&mut self, c: Content, owner: u32) {
        self.write_owned(c, Some(owner));
    }

    pub fn write_owned(&mut self, c: Content, owner: Option<u32>) {
        self.seq += 2;
        self.content = c;
        self.owner_pid = owner;
    }

    fn advance(&mut self, d: Duration) {
        self.now += d;
        let now = self.now;
        let mut due: Vec<(Duration, Content, Option<u32>)> = Vec::new();
        for (list, owner) in [(&mut self.scheduled, FOREIGN_PID), (&mut self.app_scheduled, TARGET_PID)] {
            list.retain(|(t, c)| {
                if *t <= now {
                    due.push((*t, c.clone(), Some(owner)));
                    false
                } else {
                    true
                }
            });
        }
        self.owned_scheduled.retain(|(t, c, o)| {
            if *t <= now {
                due.push((*t, c.clone(), *o));
                false
            } else {
                true
            }
        });
        due.sort_by_key(|(t, _, _)| *t);
        for (_, c, owner) in due {
            self.write_owned(c, owner);
        }
    }

    fn busy_now(&self) -> bool {
        self.busy.iter().any(|(a, b)| self.now >= *a && self.now < *b)
    }
}

pub const TARGET_HWND: isize = 0x1234;
pub const TARGET_PID: u32 = 42;
pub const FOREIGN_PID: u32 = 7;
/// Our own process (the restore write).
pub const OUR_PID: u32 = 1;

pub fn target() -> Target {
    Target {
        hwnd: TARGET_HWND,
        pid: TARGET_PID,
        class_name: "Notepad".into(),
        process_name: "notepad.exe".into(),
        app_pid: None,
        higher_integrity: false,
    }
}

pub struct Fakes {
    pub world: Rc<RefCell<World>>,
}

impl Fakes {
    pub fn new(content: Content) -> Self {
        Self { world: World::new(content) }
    }
    pub fn parts(&self) -> (FakeUia, FakeKeys, FakeClip, FakeClock) {
        (
            FakeUia(self.world.clone()),
            FakeKeys(self.world.clone()),
            FakeClip(self.world.clone()),
            FakeClock(self.world.clone()),
        )
    }
    pub fn w(&self) -> std::cell::RefMut<'_, World> {
        self.world.borrow_mut()
    }
}

pub struct FakeClock(pub Rc<RefCell<World>>);
impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.0.borrow().now
    }
    fn sleep(&self, d: Duration) {
        self.0.borrow_mut().advance(d.max(ms(1)));
    }
}

pub struct FakeKeys(pub Rc<RefCell<World>>);
impl KeySender for FakeKeys {
    fn modifiers_held(&mut self) -> bool {
        let w = self.0.borrow();
        w.now < w.modifiers_until
    }
    fn send_copy(&mut self, target: &Target) -> Result<(), KeyError> {
        let mut w = self.0.borrow_mut();
        if w.foreground != Some(target.hwnd) {
            return Err(KeyError::ForegroundChanged);
        }
        w.keystrokes += 1;
        let now = w.now;
        let owner = Some(target.pid);
        match w.copy.clone() {
            CopyBehavior::Ignore => {}
            CopyBehavior::WriteAfter(d, c) => w.owned_scheduled.push((now + d, c, owner)),
            CopyBehavior::EmptyThenWrite(d1, d2, c) => {
                w.owned_scheduled.push((now + d1, vec![], owner));
                w.owned_scheduled.push((now + d2, c, owner));
            }
        }
        Ok(())
    }
}

pub struct FakeUia(pub Rc<RefCell<World>>);
impl UiaProvider for FakeUia {
    fn focus_info(&mut self, _target: &Target) -> FocusInfo {
        let w = self.0.borrow();
        FocusInfo {
            foreground_hwnd: w.foreground,
            focused_root_hwnd: w.focused_root,
            focused_pid: w.focused_pid,
            password: w.password,
        }
    }
    fn text_selection(&mut self, _max_chars: usize) -> Result<UiaSelection, ProbeError> {
        let mut w = self.0.borrow_mut();
        w.uia_text_calls += 1;
        w.uia.clone()
    }
}

pub struct FakeClip(pub Rc<RefCell<World>>);

fn units_of(c: &Content, max_units: usize) -> Option<Vec<u16>> {
    c.iter().find(|(f, _)| *f == CF_UNICODETEXT).map(|(_, d)| match d {
        SavedData::Global(b) | SavedData::EnhMetafile(b) => {
            b.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).take(max_units).collect()
        }
    })
}

impl Clipboard for FakeClip {
    fn sequence(&mut self) -> u32 {
        self.0.borrow().seq
    }
    fn snapshot(&mut self, max_bytes: usize) -> Result<Snapshot, ClipError> {
        let hang = self.0.borrow_mut().hang_snapshot.take();
        if let Some(rx) = hang {
            let _ = rx.recv();
        }
        let mut w = self.0.borrow_mut();
        w.clipboard_calls += 1;
        if w.busy_now() {
            return Err(ClipError::Busy);
        }
        let ids: Vec<u32> = w.content.iter().map(|(f, _)| *f).collect();
        let plan = plan_snapshot(&ids).map_err(|u| ClipError::Unrestorable(u.format))?;
        let mut items = Vec::new();
        let mut dropped = Vec::new();
        let mut total = 0usize;
        for (i, (f, how)) in plan.into_iter().enumerate() {
            if how == SaveAs::Synthesized {
                continue;
            }
            if w.unrenderable.contains(&f) {
                dropped.push(f);
                continue;
            }
            let d = w.content[i].1.clone();
            total += d.len();
            if total > max_bytes {
                return Err(ClipError::TooBig);
            }
            items.push((f, d));
        }
        Ok(Snapshot { items, seq: w.seq, owner_pid: w.owner_pid, dropped })
    }
    fn read_text(&mut self, max_units: usize) -> Result<TextRead, ClipError> {
        let mut w = self.0.borrow_mut();
        w.clipboard_calls += 1;
        if w.panic_on_read {
            drop(w);
            panic!("fake read panic");
        }
        if w.busy_now() {
            return Err(ClipError::Busy);
        }
        if let Some(e) = w.read_error.clone() {
            return Err(e);
        }
        let r = TextRead { units: units_of(&w.content, max_units), seq: w.seq, owner_pid: w.owner_pid };
        if let Some(c) = w.after_read_write.take() {
            w.write(c, FOREIGN_PID);
        }
        if let Some((c, owner)) = w.after_read_write_owned.take() {
            w.write_owned(c, owner);
        }
        Ok(r)
    }
    fn restore_if(
        &mut self,
        snap: &Snapshot,
        max_units: usize,
        decide: &mut dyn FnMut(&CurrentView) -> RestoreDecision,
    ) -> Result<RestoreDecision, ClipError> {
        let mut w = self.0.borrow_mut();
        w.clipboard_calls += 1;
        if w.busy_now() {
            return Err(ClipError::Busy);
        }
        if w.restore_os_errors > 0 {
            w.restore_os_errors -= 1;
            return Err(ClipError::Os(5));
        }
        let view = CurrentView {
            seq: w.seq,
            text: units_of(&w.content, max_units).map(|u| {
                let end = u.iter().position(|&x| x == 0).unwrap_or(u.len());
                u[..end].to_vec()
            }),
            owner_pid: w.owner_pid,
        };
        let d = decide(&view);
        if d == RestoreDecision::Write {
            w.restore_writes += 1;
            w.write(snap.items.clone(), OUR_PID);
        }
        if let Some((c, o)) = w.after_restore_if_write.take() {
            w.write_owned(c, o);
        }
        Ok(d)
    }
}
