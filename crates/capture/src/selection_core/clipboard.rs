//! The clipboard fallback: save every format, send Ctrl+C, wait (bounded), read, restore.
//!
//! "Ours" = clipboard content the target app wrote because of our keystroke. Signal: the
//! clipboard owner window's process (`GetClipboardOwner`), read in the same open session as the
//! content (`is_ours`):
//! - owner is the target process, or its UWP content process (`Target::app_pid`) -> ours;
//! - no owner (apps that open the clipboard with a NULL window) -> ours only if it is the FIRST
//!   clipboard change after our keystroke;
//! - another owner, target is a UWP frame host whose content process is unknown -> ours only if
//!   it is the first change after our keystroke;
//! - otherwise foreign: never returned as the selection.
//!
//! Residual: a third party that writes with no owner (or, for a UWP host, any process) as the
//! very first change after our keystroke is taken as the copy (its content is returned and the
//! original is put back).
//!
//! Restore rule, decided inside ONE clipboard open session (nobody can write in between):
//! 1. sequence == start sequence  -> nothing changed: write nothing (unless the start state
//!    was already a late copy of an earlier read, see "Handover").
//! 2. sequence == the sequence of our read copy, or the owner is in `owners` -> write back.
//! 3. text equals the text of our copy (a clipboard manager re-wrote it) -> write back.
//! 4. anything else, also a clipboard emptied by a third party (password manager auto-clear)
//!    -> newer foreign content: left alone (`SkippedForeign`).
//!
//! Late copies: a slow app may answer Ctrl+C after our copy timeout. When we sent the keystroke
//! but did not see our copy, `copy_dance` returns a `LateWatch`; the Windows worker runs
//! `watch_late_copy` AFTER the answer went back (the caller does not wait), for
//! `WaitPolicy::late_watch` (3 s): a change owned by `owners` is replaced by the baseline; a
//! foreign change becomes the new baseline. Not started when the target runs at a higher
//! integrity level than we do (UIPI drops our keystroke silently, so a later copy there is the
//! user's own). The Windows stop signal also ends it when the user presses Ctrl, Insert, the
//! context-menu key or a mouse button (a manual copy needs one of them; plain mouse movement
//! does not stop it). Residual: a manual copy in the same app within 3 s through another path
//! (e.g. a pen or touch menu) is undone.
//!
//! Handover (one clipboard guard at a time): a new read stops the running watcher, which hands
//! its `LateWatch` (baseline = the user's content, plus the pending owners) to the new read
//! (`copy_dance_with`). If the earlier late copy already landed, the new read restores the
//! earlier baseline, not the late copy. The new read keeps watching for every pending owner.
//!
//! Restore runs on every path after the keystroke: success, timeout, read error, early return,
//! panic (a drop guard). If the clipboard holds a format we cannot write back by type
//! (owner-display, GDI or private handles without a synthesizable twin), or more bytes than the
//! cap, the dance does not start. A format the owner fails to render is dropped from the
//! snapshot (nobody can paste it either); the report is then `RestoredPartial`.
//!
//! Exactness: an empty clipboard is restored as empty (nothing else is written). A non-empty
//! restore writes every saved format byte for byte PLUS three registered marker formats
//! (`ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0`,
//! `CanUploadToCloudClipboard = 0`): a deliberate privacy trade-off, so it is not byte-exact.
//!
//! Open risk for the threat model (Windows Clipboard History / cloud clipboard): the target
//! app's own Ctrl+C is seen by Clipboard History (Win+V) and, if the user enabled it, by cloud
//! clipboard sync to the user's Microsoft account; we cannot stop that write.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::flow::{Clock, KeyError, KeySender, Target, WaitPolicy};
use super::hygiene::{decode_utf16_capped, units_needed, utf16_until_nul, CapturedText};

// Standard clipboard format ids (winuser.h).
pub const CF_TEXT: u32 = 1;
pub const CF_BITMAP: u32 = 2;
pub const CF_METAFILEPICT: u32 = 3;
pub const CF_OEMTEXT: u32 = 7;
pub const CF_DIB: u32 = 8;
pub const CF_PALETTE: u32 = 9;
pub const CF_UNICODETEXT: u32 = 13;
pub const CF_ENHMETAFILE: u32 = 14;
pub const CF_HDROP: u32 = 15;
pub const CF_LOCALE: u32 = 16;
pub const CF_DIBV5: u32 = 17;
pub const CF_OWNERDISPLAY: u32 = 0x0080;
pub const CF_DSPTEXT: u32 = 0x0081;
pub const CF_DSPBITMAP: u32 = 0x0082;
pub const CF_DSPMETAFILEPICT: u32 = 0x0083;
pub const CF_DSPENHMETAFILE: u32 = 0x008E;
pub const CF_PRIVATEFIRST: u32 = 0x0200;
pub const CF_PRIVATELAST: u32 = 0x02FF;
pub const CF_GDIOBJFIRST: u32 = 0x0300;
pub const CF_GDIOBJLAST: u32 = 0x03FF;

/// How one format is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveAs {
    /// Memory handle (`HGLOBAL`): bytes copied as they are.
    Global,
    /// `HENHMETAFILE`: saved with `GetEnhMetaFileBits`, restored with `SetEnhMetaFileBits`.
    EnhMetafile,
    /// Handle format Windows re-creates from a saved twin (CF_BITMAP from CF_DIB, ...).
    Synthesized,
}

/// The clipboard holds a format we cannot put back exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unrestorable {
    pub format: u32,
}

/// Decides, for every format currently on the clipboard, how to save it. Fails if any format
/// cannot be restored by type.
pub fn plan_snapshot(formats: &[u32]) -> Result<Vec<(u32, SaveAs)>, Unrestorable> {
    let has = |f: u32| formats.contains(&f);
    let has_dib = has(CF_DIB) || has(CF_DIBV5);
    let mut plan = Vec::with_capacity(formats.len());
    for &f in formats {
        let how = match f {
            CF_BITMAP | CF_PALETTE if has_dib => SaveAs::Synthesized,
            CF_METAFILEPICT if has(CF_ENHMETAFILE) => SaveAs::Synthesized,
            CF_ENHMETAFILE => SaveAs::EnhMetafile,
            CF_BITMAP | CF_PALETTE | CF_METAFILEPICT => return Err(Unrestorable { format: f }),
            CF_OWNERDISPLAY | CF_DSPBITMAP | CF_DSPMETAFILEPICT | CF_DSPENHMETAFILE => {
                return Err(Unrestorable { format: f })
            }
            CF_PRIVATEFIRST..=CF_PRIVATELAST | CF_GDIOBJFIRST..=CF_GDIOBJLAST => {
                return Err(Unrestorable { format: f })
            }
            // Other standard formats and registered formats (0xC000..) are memory handles.
            _ => SaveAs::Global,
        };
        plan.push((f, how));
    }
    Ok(plan)
}

/// Bytes of one saved format.
#[derive(Clone, PartialEq, Eq)]
pub enum SavedData {
    Global(Vec<u8>),
    EnhMetafile(Vec<u8>),
}

/// Shows the kind and length only, never the bytes.
impl fmt::Debug for SavedData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SavedData::Global(b) => write!(f, "Global({} bytes)", b.len()),
            SavedData::EnhMetafile(b) => write!(f, "EnhMetafile({} bytes)", b.len()),
        }
    }
}

impl SavedData {
    pub fn len(&self) -> usize {
        match self {
            SavedData::Global(b) | SavedData::EnhMetafile(b) => b.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Everything that was on the clipboard, in enumeration order, plus the sequence number and
/// owner process read inside the same open session. An empty `items` is a real state (empty
/// clipboard) and is restored as an empty clipboard. `dropped` lists formats the owner failed
/// to render. `Debug` shows only counts, never bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub items: Vec<(u32, SavedData)>,
    pub seq: u32,
    pub owner_pid: Option<u32>,
    pub dropped: Vec<u32>,
}

impl Snapshot {
    pub fn total_bytes(&self) -> usize {
        self.items.iter().map(|(_, d)| d.len()).sum()
    }
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("formats", &self.items.iter().map(|(id, _)| *id).collect::<Vec<_>>())
            .field("bytes", &self.total_bytes())
            .field("seq", &self.seq)
            .field("dropped", &self.dropped)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipError {
    /// Another window has the clipboard open (or its owner is hung); retry later.
    Busy,
    /// A format cannot be restored by type.
    Unrestorable(u32),
    /// The clipboard content is larger than the snapshot byte cap.
    TooBig,
    /// Any other OS failure (code only, no content).
    Os(i32),
}

/// One read of `CF_UNICODETEXT`, with sequence number and owner process from the same session.
#[derive(Clone, PartialEq, Eq)]
pub struct TextRead {
    /// UTF-16 units, at most the requested count; `None` when there is no text format.
    pub units: Option<Vec<u16>>,
    pub seq: u32,
    pub owner_pid: Option<u32>,
}

/// What the restore decision sees, inside the restore's open session.
#[derive(Clone, PartialEq, Eq)]
pub struct CurrentView {
    pub seq: u32,
    /// Current `CF_UNICODETEXT` up to the first NUL, capped like the read.
    pub text: Option<Vec<u16>>,
    /// Process of the clipboard owner window; `None` = no owner or unknown.
    pub owner_pid: Option<u32>,
}

/// The clipboard, as the dance needs it. Each method is ONE open/close session on Windows.
pub trait Clipboard {
    /// `GetClipboardSequenceNumber` (needs no open).
    fn sequence(&mut self) -> u32;
    /// Saves every format (see `plan_snapshot`); `TooBig` past `max_bytes`.
    fn snapshot(&mut self, max_bytes: usize) -> Result<Snapshot, ClipError>;
    /// Reads `CF_UNICODETEXT`, at most `max_units` units.
    fn read_text(&mut self, max_units: usize) -> Result<TextRead, ClipError>;
    /// Opens the clipboard, builds the current view (text capped at `max_units`), asks `decide`;
    /// on `Write` empties the clipboard and writes every saved format. Returns the decision.
    fn restore_if(
        &mut self,
        snap: &Snapshot,
        max_units: usize,
        decide: &mut dyn FnMut(&CurrentView) -> RestoreDecision,
    ) -> Result<RestoreDecision, ClipError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreDecision {
    Write,
    NotChanged,
    Foreign,
}

/// Our verified copy, if we read one.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Observed {
    /// Sequence number of our copy when we read it.
    pub seq: Option<u32>,
    /// Text of our copy (already cut at NUL), if any.
    pub text: Option<Vec<u16>>,
}

/// Is clipboard content with this owner ours? (module docs). `first_change` = this is the first
/// clipboard change after our keystroke.
pub fn is_ours(owner: Option<u32>, owners: &[u32], first_change: bool, uwp_host_unresolved: bool) -> bool {
    match owner {
        Some(p) if owners.contains(&p) => true,
        None => first_change,
        Some(_) => first_change && uwp_host_unresolved,
    }
}

/// Where the restore starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    /// Sequence number when the dance started.
    pub seq: u32,
    /// The clipboard already held a late copy of an earlier read at the start: it must be
    /// replaced even if nothing changes during this read.
    pub dirty: bool,
}

/// The restore rule (module docs). Pure.
pub fn restore_decision(start: Start, owners: &[u32], observed: &Observed, view: &CurrentView) -> RestoreDecision {
    if view.seq == start.seq {
        return if start.dirty { RestoreDecision::Write } else { RestoreDecision::NotChanged };
    }
    if observed.seq == Some(view.seq) || view.owner_pid.is_some_and(|p| owners.contains(&p)) {
        return RestoreDecision::Write;
    }
    if let (Some(ours), Some(now)) = (&observed.text, &view.text) {
        if ours == now {
            return RestoreDecision::Write;
        }
    }
    RestoreDecision::Foreign
}

/// What happened to the user's clipboard. Contains no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardReport {
    /// We never opened it for writing and never sent a keystroke.
    Untouched,
    /// The clipboard never changed: nothing to restore.
    NotChanged,
    /// Every saved format was written back (plus the marker formats, module docs).
    Restored,
    /// Written back, but formats the owner could not render were missing from the snapshot.
    RestoredPartial,
    /// Someone else wrote newer content; left as it is.
    SkippedForeign,
    /// Writing back failed (clipboard kept busy or OS error). The copied text may remain.
    RestoreFailed,
}

/// Why the dance gave no text. Contains no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DanceFailure {
    /// The clipboard holds something we cannot restore, or too much: not started.
    Unsafe,
    /// The clipboard stayed busy for the whole open-retry budget.
    Busy,
    /// The keystroke could not be sent (foreground changed, input blocked).
    KeyFailed,
    /// The caller gave up (deadline passed) before the keystroke: nothing was sent.
    Cancelled,
    /// The target did not put a copy on the clipboard within the copy timeout.
    TimedOut,
    /// Our copy holds no text (an image, files), or only whitespace.
    NoText,
    /// Any other OS error.
    Os,
}

/// The clipboard guard handed from a dance to its watcher, and from a stopped watcher to the
/// next read (module docs, "Handover").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateWatch {
    /// Content to protect (the user's).
    pub snap: Snapshot,
    /// Processes whose clipboard writes are late copies of ours.
    pub owners: Vec<u32>,
    /// Last sequence number the guard accounted for.
    pub seen_seq: u32,
    /// The clipboard currently holds a late copy (must be replaced).
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LateOutcome {
    /// The window ended; `true` if a late copy was replaced on the way.
    Ended { restored: bool },
    /// Stopped by the caller; the guard state to hand to the next read.
    Stopped(LateWatch),
    /// A foreign change could not be snapshotted (unrestorable or too big): watching stopped.
    GaveUp,
    /// Writing back failed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanceResult {
    pub text: Option<CapturedText>,
    pub failure: Option<DanceFailure>,
    pub report: ClipboardReport,
    /// Present when a late copy may still arrive. Run `watch_late_copy`.
    pub late: Option<LateWatch>,
}

fn restored_report(snap: &Snapshot) -> ClipboardReport {
    if snap.dropped.is_empty() {
        ClipboardReport::Restored
    } else {
        ClipboardReport::RestoredPartial
    }
}

/// Restores on drop unless `finish` ran: covers early returns and panics.
struct Guard<'a, C: Clipboard, T: Clock> {
    clip: &'a mut C,
    clock: &'a T,
    snap: Snapshot,
    start: Start,
    owners: Vec<u32>,
    observed: Observed,
    max_units: usize,
    budget: Duration,
    poll: Duration,
    armed: bool,
}

impl<C: Clipboard, T: Clock> Guard<'_, C, T> {
    fn restore(&mut self) -> ClipboardReport {
        let start = self.clock.now();
        loop {
            let (s, owners, observed) = (self.start, &self.owners, &self.observed);
            let mut decide = |v: &CurrentView| restore_decision(s, owners, observed, v);
            match self.clip.restore_if(&self.snap, self.max_units, &mut decide) {
                Ok(RestoreDecision::Write) => return restored_report(&self.snap),
                Ok(RestoreDecision::NotChanged) => return ClipboardReport::NotChanged,
                Ok(RestoreDecision::Foreign) => return ClipboardReport::SkippedForeign,
                Err(ClipError::Busy) if self.clock.now().saturating_sub(start) < self.budget => {
                    self.clock.sleep(self.poll);
                }
                Err(_) => return ClipboardReport::RestoreFailed,
            }
        }
    }

    fn finish(mut self) -> ClipboardReport {
        self.armed = false;
        self.restore()
    }
}

impl<C: Clipboard, T: Clock> Drop for Guard<'_, C, T> {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            let _ = self.restore();
        }
    }
}

fn retry_busy<R>(
    clock: &impl Clock,
    budget: Duration,
    poll: Duration,
    mut f: impl FnMut() -> Result<R, ClipError>,
) -> Result<R, ClipError> {
    let start = clock.now();
    loop {
        match f() {
            Err(ClipError::Busy) if clock.now().saturating_sub(start) < budget => clock.sleep(poll),
            other => return other,
        }
    }
}

fn target_owners(target: &Target) -> Vec<u32> {
    let mut v = vec![target.pid];
    if let Some(p) = target.app_pid {
        v.push(p);
    }
    v
}

fn union(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut v = a.to_vec();
    for p in b {
        if !v.contains(p) {
            v.push(*p);
        }
    }
    v
}

/// `copy_dance_with` without an inherited guard.
pub fn copy_dance<C: Clipboard, K: KeySender, T: Clock>(
    clip: &mut C,
    keys: &mut K,
    clock: &T,
    target: &Target,
    max_chars: usize,
    wait: &WaitPolicy,
    cancel: &AtomicBool,
) -> DanceResult {
    copy_dance_with(clip, keys, clock, target, max_chars, wait, cancel, None)
}

/// The whole clipboard fallback. Call only after the focus and password checks passed.
/// `cancel` set by the caller before the keystroke means: send nothing. `inherited` is the
/// guard state of a stopped earlier watcher (module docs, "Handover").
#[allow(clippy::too_many_arguments)]
pub fn copy_dance_with<C: Clipboard, K: KeySender, T: Clock>(
    clip: &mut C,
    keys: &mut K,
    clock: &T,
    target: &Target,
    max_chars: usize,
    wait: &WaitPolicy,
    cancel: &AtomicBool,
    inherited: Option<LateWatch>,
) -> DanceResult {
    let max_units = units_needed(max_chars);
    let mine = target_owners(target);

    // 1. Snapshot before anything else. Not restorable -> do not start; the inherited guard
    //    goes on (returned as `late`).
    let fresh = retry_busy(clock, wait.open_retry_budget, wait.poll_interval, || clip.snapshot(wait.max_snapshot_bytes));
    let early = |failure, inherited: Option<LateWatch>| DanceResult {
        text: None,
        failure: Some(failure),
        report: ClipboardReport::Untouched,
        late: inherited,
    };
    let fresh = match fresh {
        Ok(s) => s,
        Err(ClipError::Unrestorable(_) | ClipError::TooBig) => return early(DanceFailure::Unsafe, inherited),
        Err(ClipError::Busy) => return early(DanceFailure::Busy, inherited),
        Err(ClipError::Os(_)) => return early(DanceFailure::Os, inherited),
    };
    if cancel.load(Ordering::SeqCst) {
        return early(DanceFailure::Cancelled, inherited);
    }

    // Combine with an inherited guard: which content is the user's?
    let mut pending_earlier = false;
    let (snap, start, owners) = match inherited {
        None => (fresh.clone(), Start { seq: fresh.seq, dirty: false }, mine.clone()),
        Some(i) => {
            let landed = fresh.seq != i.seen_seq && fresh.owner_pid.is_some_and(|p| i.owners.contains(&p));
            if fresh.seq == i.seen_seq || landed {
                // Unchanged since the watcher stopped, or the earlier late copy landed:
                // the earlier baseline is still the user's content.
                let dirty = i.dirty || landed;
                // Not landed yet: it may still come after this read.
                pending_earlier = !dirty;
                (i.snap, Start { seq: fresh.seq, dirty }, union(&i.owners, &mine))
            } else {
                // A foreign change since: that content is the user's now. The earlier late copy
                // may still come.
                pending_earlier = true;
                (fresh.clone(), Start { seq: fresh.seq, dirty: false }, union(&i.owners, &mine))
            }
        }
    };

    let mut g = Guard {
        clip,
        clock,
        snap,
        start,
        owners,
        observed: Observed::default(),
        max_units,
        budget: wait.open_retry_budget,
        poll: wait.poll_interval,
        armed: true,
    };
    let watch_after = |g: &Guard<C, T>, saw_ours: bool| {
        // Keep guarding when our copy was not seen (it may come late) or when an earlier
        // read's late copy is still pending. Not for higher-integrity targets (module docs).
        let ours_may_come = !saw_ours && !target.higher_integrity;
        (ours_may_come || pending_earlier).then(|| LateWatch {
            snap: g.snap.clone(),
            owners: g.owners.clone(),
            seen_seq: g.start.seq,
            dirty: false,
        })
    };

    // 2. Keystroke (the cancel check above is the last step before it; the sender re-checks
    //    the foreground window).
    if let Err(e) = keys.send_copy(target) {
        // A partly injected keystroke (Blocked) may still produce a copy: watch for it.
        let late = if e == KeyError::Blocked { watch_after(&g, false) } else { watch_after(&g, true) };
        let report = g.finish();
        return DanceResult { text: None, failure: Some(DanceFailure::KeyFailed), report, late };
    }

    // 3. Wait for OUR copy, then read its text, until the deadline.
    let deadline = clock.now() + wait.copy_timeout;
    let mut last_seen = g.start.seq;
    let mut first_change = true;
    let uwp_unresolved = target.is_uwp_host() && target.app_pid.is_none();
    let mut outcome: Result<CapturedText, DanceFailure> = Err(DanceFailure::TimedOut);
    loop {
        let seq = g.clip.sequence();
        if seq != last_seen {
            match g.clip.read_text(max_units) {
                Ok(read) => {
                    last_seen = read.seq;
                    let ours = g.observed.seq.is_some()
                        || is_ours(read.owner_pid, &mine, first_change, uwp_unresolved);
                    first_change = false;
                    if ours {
                        g.observed.seq = Some(read.seq);
                        if let Some(units) = read.units {
                            let units = utf16_until_nul(&units).to_vec();
                            let cleaned = decode_utf16_capped(&units, max_chars);
                            g.observed.text = Some(units);
                            outcome = cleaned.ok_or(DanceFailure::NoText);
                            break;
                        }
                        // The app emptied the clipboard first; its text may follow.
                        outcome = Err(DanceFailure::NoText);
                    }
                }
                Err(ClipError::Busy) => {
                    if g.observed.seq.is_none() {
                        outcome = Err(DanceFailure::Busy);
                    }
                }
                Err(_) => {
                    outcome = Err(DanceFailure::Os);
                    break;
                }
            }
        }
        if clock.now() >= deadline {
            break;
        }
        clock.sleep(wait.poll_interval);
    }

    // 4. Restore (every path above reaches this line; panics are covered by the guard).
    let late = watch_after(&g, g.observed.seq.is_some());
    let report = g.finish();
    match outcome {
        Ok(text) => DanceResult { text: Some(text), failure: None, report, late },
        Err(f) => DanceResult { text: None, failure: Some(f), report, late },
    }
}

/// Watches for late copies by `late.owners` and replaces them with the content that was there
/// before. Bounded by `wait.late_watch`; `stop()` true ends it and returns the guard state.
pub fn watch_late_copy<C: Clipboard, T: Clock>(
    late: LateWatch,
    clip: &mut C,
    clock: &T,
    wait: &WaitPolicy,
    stop: &dyn Fn() -> bool,
) -> LateOutcome {
    let mut st = late;
    let start = clock.now();
    let units = units_needed(1);
    let mut restored = false;
    loop {
        if stop() {
            return LateOutcome::Stopped(st);
        }
        if clock.now().saturating_sub(start) >= wait.late_watch {
            return LateOutcome::Ended { restored };
        }
        if st.dirty || clip.sequence() != st.seen_seq {
            let (seen, dirty) = (st.seen_seq, st.dirty);
            let owners = st.owners.clone();
            let mut decide = |v: &CurrentView| {
                if v.seq == seen && !dirty {
                    RestoreDecision::NotChanged
                } else if (v.seq == seen && dirty) || v.owner_pid.is_some_and(|p| owners.contains(&p)) {
                    RestoreDecision::Write
                } else {
                    RestoreDecision::Foreign
                }
            };
            match clip.restore_if(&st.snap, units, &mut decide) {
                Ok(RestoreDecision::Write) => {
                    restored = true;
                    st.dirty = false;
                    // Our own write changes the sequence; the next round re-baselines on it.
                }
                Ok(RestoreDecision::Foreign) => {
                    // Newer foreign content becomes the content to protect. The snapshot is a
                    // separate session: re-check its owner (the late copy may land in between).
                    match clip.snapshot(wait.max_snapshot_bytes) {
                        Ok(s) if s.owner_pid.is_some_and(|p| st.owners.contains(&p)) => {
                            st.seen_seq = s.seq;
                            st.dirty = true;
                        }
                        Ok(s) => {
                            st.seen_seq = s.seq;
                            st.snap = s;
                        }
                        Err(ClipError::Busy) => {}
                        Err(_) => return LateOutcome::GaveUp,
                    }
                }
                Ok(RestoreDecision::NotChanged) | Err(ClipError::Busy) => {}
                Err(_) => return LateOutcome::Failed,
            }
        }
        clock.sleep(wait.poll_interval);
    }
}
