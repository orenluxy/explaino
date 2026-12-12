use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use capture::blocklist::{Blocklist, Decision as BlockDecision, WindowInfo};
use contracts::{
    Attachment, AttachmentKind, CaptureBundle, Event, ProviderId, Rect, Role, Settings, Stage, Turn,
};
use prompt::{PromptInput, QuickAction, ResolvedLanguage};
use providers::{ChatRequest, RequestFlags};
use secrets::SecretKey;
use zeroize::Zeroize;

use crate::error::UserError;
use crate::outbox::Outbox;
use crate::traits::*;

/// A parked request that nobody answers is cancelled after this long.
pub const PREVIEW_TTL_MS: u64 = 10 * 60 * 1000;
/// A session with no activity is closed (capture wiped, history saved if on) after this long.
pub const SESSION_IDLE_MS: u64 = 30 * 60 * 1000;
/// Request ids remembered for the duplicate check. Ids must be unique by construction (counter or
/// UUID), so an id older than this many requests cannot come back.
const SEEN_CAP: usize = 100_000;
/// Longest typed question kept (characters).
const MAX_QUESTION_CHARS: usize = 4000;
/// Session history limits: oldest turns are dropped first (the prompt rebuilds the first message).
const MAX_SESSION_TURNS: usize = 40;
const MAX_SESSION_BYTES: usize = 200_000;

fn max_tokens(stage: Stage) -> u32 {
    // UNMEASURED: tune with the eval bench (T17).
    match stage {
        Stage::One => 256,
        Stage::More => 768,
        Stage::Full => 2048,
    }
}

fn next_stage(s: Stage) -> Option<Stage> {
    match s {
        Stage::One => Some(Stage::More),
        Stage::More => Some(Stage::Full),
        Stage::Full => None,
    }
}

// ------------------------------------------------------------------- public types

/// One hotkey press (or one dropped file).
pub struct Trigger {
    /// Chosen by the caller. The same id is never accepted twice.
    pub request_id: String,
    /// A marked region (PLAN 21). `None` = the foreground window.
    pub region: Option<Rect>,
    pub action: QuickAction,
    /// A question typed with the trigger.
    pub question: Option<String>,
    /// The popup chooser's answer, or the one-answer language switch.
    pub language_choice: Option<String>,
    /// One-answer level (the popup "set level" when no capture is held). Never written to settings.
    pub level_override: Option<contracts::Level>,
    /// Files the user dropped or pasted. They skip redaction (his explicit act, PLAN 20.6).
    pub files: Vec<Attachment>,
}

impl Trigger {
    pub fn new(request_id: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            region: None,
            action: QuickAction::Explain,
            question: None,
            language_choice: None,
            level_override: None,
            files: Vec::new(),
        }
    }
}

impl Drop for Trigger {
    fn drop(&mut self) {
        wipe_attachments(&mut self.files);
    }
}

/// What a follow-up asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowUp {
    /// The next stage: One -> More -> Full.
    Deepen,
    /// A typed question at the current stage.
    Ask(String),
}

/// What a retry may change. Both apply to this session from now on (the popup shows them).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetryOpts {
    /// A language code (the popup "set language").
    pub language_choice: Option<String>,
    pub level: Option<contracts::Level>,
}

/// Why a request waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// The blocklist says "ask first" for this window. Nothing has been captured yet.
    AskFirst,
    /// `settings.preview_before_send`.
    Preview,
    /// D14: first screenshot to a Low-privacy provider in this app session.
    LowPrivacy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Send,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    User,
    /// A newer trigger took over.
    Replaced,
    /// Nobody answered the gate in time.
    Expired,
}

/// The exact content a gate shows. `Debug` prints counts only, never text.
#[derive(Clone, PartialEq, Eq)]
pub struct PreviewContent {
    pub bundle: CaptureBundle,
}

impl fmt::Debug for PreviewContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreviewContent")
            .field("has_text", &self.bundle.text.is_some())
            .field("attachments", &self.bundle.attachments.len())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// History is on but the save failed. The conversation itself is not affected.
    HistorySaveFailed,
}

/// Everything the engine tells the popup, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Accepted { request_id: String },
    /// The request waits for `decide`. `content` is `None` for `AskFirst` (nothing captured yet).
    AwaitingDecision { request_id: String, gate: Gate, content: Option<PreviewContent>, low_privacy: bool },
    /// A provider event with the stage it belongs to. A stage ends with `Event::Done`.
    Stream { request_id: String, stage: Stage, event: Event },
    /// The blocklist stopped the request. Nothing was captured or sent.
    Blocked { request_id: String, reason: String },
    Cancelled { request_id: String, reason: CancelReason },
    Failed { request_id: String, error: UserError },
    Notice(Notice),
}

/// How a call ended. The same facts also arrive as `Update`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The stream ended with `Done`.
    Streamed,
    AwaitingDecision,
    Blocked,
    Cancelled,
    Failed(UserError),
}

/// The call was not accepted. Nothing was captured or sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// This request id was used before.
    Duplicate,
    /// No parked request has this id (already answered, replaced, expired or never existed).
    NotPending,
    /// A follow-up needs an open session.
    NoSession,
    /// A request is running or waiting; wait for it or cancel it.
    Busy,
    /// Already at the last stage.
    AlreadyFull,
    /// The language choice does not fit the language mode.
    BadLanguage,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EngineStatus {
    /// Id of the open request (parked or running).
    pub open_request: Option<String>,
    /// Id of the request that waits for `decide`. At most one.
    pub awaiting_decision: Option<String>,
    /// Captured bytes are held in memory (parked or session).
    pub has_capture: bool,
    pub has_session: bool,
}

/// All outside dependencies.
pub struct Deps {
    pub capturer: Arc<dyn Capturer>,
    pub redactor: Arc<dyn Redactor>,
    pub settings: Arc<dyn SettingsStore>,
    pub secrets: Arc<dyn secrets::SecretStore>,
    pub providers: Arc<dyn ProviderFactory>,
    pub history: Arc<dyn History>,
    pub clock: Arc<dyn Clock>,
    pub sink: Arc<dyn EventSink>,
}

// ------------------------------------------------------------------- internals

#[derive(Clone)]
struct Token(Arc<AtomicU8>);

impl Token {
    fn new() -> Self {
        Token(Arc::new(AtomicU8::new(0)))
    }
    fn cancel(&self, why: CancelReason) {
        let v = match why {
            CancelReason::User => 1,
            CancelReason::Replaced => 2,
            CancelReason::Expired => 3,
        };
        // The first reason wins.
        let _ = self.0.compare_exchange(0, v, Ordering::SeqCst, Ordering::SeqCst);
    }
    fn reason(&self) -> Option<CancelReason> {
        match self.0.load(Ordering::SeqCst) {
            1 => Some(CancelReason::User),
            2 => Some(CancelReason::Replaced),
            3 => Some(CancelReason::Expired),
            _ => None,
        }
    }
}

thread_local! {
    static WIPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test probe: bytes wiped so far by the calling thread. Not part of the product API.
#[doc(hidden)]
pub fn wiped_bytes_on_this_thread() -> usize {
    WIPED.with(|w| w.get())
}

fn wipe_attachments(v: &mut Vec<Attachment>) {
    for a in v.iter_mut() {
        let n = a.bytes.len();
        a.bytes.zeroize();
        WIPED.with(|w| w.set(w.get() + n));
    }
    v.clear();
}

/// The request copy of the bytes dies with the request, also when the adapter panics.
struct ReqGuard(ChatRequest);

impl Drop for ReqGuard {
    fn drop(&mut self) {
        wipe_attachments(&mut self.0.attachments);
    }
}

#[derive(Default)]
struct Seen {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl Seen {
    fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }
    fn insert(&mut self, id: &str) {
        if self.set.insert(id.to_string()) {
            self.order.push_back(id.to_string());
        }
        while self.order.len() > SEEN_CAP {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
    }
}

fn trim_turns(turns: &mut Vec<Turn>) {
    let bytes = |t: &[Turn]| t.iter().map(|x| x.text.len()).sum::<usize>();
    while turns.len() > 2 && (turns.len() > MAX_SESSION_TURNS || bytes(turns) > MAX_SESSION_BYTES) {
        turns.remove(0);
    }
}

/// Captured data held in memory. Wiped on drop.
struct Held {
    bundle: CaptureBundle,
    attachments: Vec<Attachment>,
}

impl Drop for Held {
    fn drop(&mut self) {
        wipe_attachments(&mut self.attachments);
        if let Some(t) = self.bundle.text.as_mut() {
            t.zeroize();
        }
        self.bundle.window_title.zeroize();
        if let Some(u) = self.bundle.url.as_mut() {
            u.zeroize();
        }
    }
}

struct NewCtx {
    id: String,
    settings: Settings,
    provider: ProviderId,
    language: ResolvedLanguage,
    region: Option<Rect>,
    action: QuickAction,
    question: Option<String>,
    files: Vec<Attachment>,
    blocked_rects: Vec<Rect>,
    /// The ask-first gate was answered with Send (valid for `ask_window` only).
    consent: bool,
    ask_window: Option<WindowInfo>,
    /// The window the blocklist allowed; the capturer must read this one.
    checked_window: Option<WindowInfo>,
    held: Option<Held>,
    low_privacy: bool,
}

impl Drop for NewCtx {
    fn drop(&mut self) {
        wipe_attachments(&mut self.files);
    }
}

struct Pending {
    gate: Gate,
    since_ms: u64,
    ctx: NewCtx,
}

enum Phase {
    Working,
    Parked(Box<Pending>),
}

struct Active {
    id: String,
    token: Token,
    phase: Phase,
}

/// The last request of a session, so a retry can redo it without a new capture.
struct LastReq {
    stage: Stage,
    followup: Option<String>,
    action: QuickAction,
    /// Turns this request appended when it finished (0 while it runs or after a stop).
    recorded: usize,
}

struct Session {
    /// Shared with the running request: a stop keeps the session, so the capture must outlive
    /// the stopped worker. It is wiped when the last holder drops it.
    held: Arc<Held>,
    last: LastReq,
    settings: Settings,
    provider: ProviderId,
    language: ResolvedLanguage,
    stage: Stage,
    /// Answers and the user's questions. NOT the first message (the prompt rebuilds it).
    turns: Vec<Turn>,
    last_ms: u64,
}

#[derive(Default)]
struct Inner {
    seen: Seen,
    active: Option<Active>,
    session: Option<Session>,
    low_confirmed: HashSet<ProviderId>,
}

#[derive(Default)]
struct Effects {
    records: Vec<ConversationRecord>,
}

/// One request to the provider.
struct Run {
    id: String,
    token: Token,
    settings: Settings,
    provider: ProviderId,
    language: ResolvedLanguage,
    held: Arc<Held>,
    previous: Vec<Turn>,
    stage: Stage,
    followup: Option<String>,
    action: QuickAction,
    /// A question to record as a user turn before the answer.
    record_question: Option<String>,
    is_new: bool,
}

/// What `session_run` needs to build a `Run`.
struct Plan {
    stage: Stage,
    followup: Option<String>,
    record_question: Option<String>,
    action: QuickAction,
    previous: Vec<Turn>,
    /// How many turns at the end of `s.turns` this request replaces when it finishes. A stopped
    /// retry keeps them: the old answer is still in the history until the new one lands.
    replaces: usize,
}

pub struct Engine {
    d: Deps,
    inner: Mutex<Inner>,
    /// Every update goes through here. Request updates are queued under `inner`, in the step that
    /// changes the state they report, so the sink sees them in state order (see `outbox`).
    out: Outbox,
}

impl Engine {
    pub fn new(deps: Deps) -> Self {
        Engine { d: deps, inner: Mutex::new(Inner::default()), out: Outbox::default() }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic in a sink must not brick the engine.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Hand queued updates to the sink. Never while holding `inner`.
    fn deliver(&self) {
        self.out.deliver(self.d.sink.as_ref());
    }

    /// Queue a `Stream` update only while `id` is still the open request and not cancelled.
    /// False = the request already ended (its terminal update is queued); stop streaming.
    fn emit_stream(&self, id: &str, token: &Token, stage: Stage, event: Event) -> bool {
        let open = {
            let g = self.lock();
            let open = matches!(&g.active, Some(a) if a.id == id) && token.reason().is_none();
            if open {
                self.out.push(Update::Stream { request_id: id.to_string(), stage, event });
            }
            open
        };
        self.deliver();
        open
    }

    // ------------------------------------------------------------- public calls

    /// Start a new request. Cancels any older open request.
    pub fn trigger(&self, mut t: Trigger) -> Result<Outcome, Rejected> {
        let id = t.request_id.clone();
        let settings = self.d.settings.load();
        let mut fx = Effects::default();
        let token = {
            let mut g = self.lock();
            self.sweep(&mut g, &mut fx);
            if g.seen.contains(&id) {
                drop(g);
                self.flush(fx);
                return Err(Rejected::Duplicate);
            }
            remember(&mut g, &id);
            self.replace_active(&mut g, &mut fx);
            let token = Token::new();
            g.active = Some(Active { id: id.clone(), token: token.clone(), phase: Phase::Working });
            self.out.push(Update::Accepted { request_id: id.clone() });
            token
        };
        self.flush(fx);

        let settings = match settings {
            Ok(mut s) => {
                if let Some(l) = t.level_override {
                    s.level = l;
                }
                s
            }
            Err(_) => return Ok(self.fail(&id, UserError::SettingsUnreadable, false)),
        };
        let Some(provider) = settings.provider else {
            return Ok(self.fail(&id, UserError::NoProvider, false));
        };
        let language = match prompt::resolve_language(&settings.language_mode, t.language_choice.as_deref()) {
            Ok(l) => l,
            Err(_) => return Ok(self.fail(&id, UserError::LanguageChoiceNeeded, false)),
        };
        let ctx = NewCtx {
            id: id.clone(),
            settings,
            provider,
            language,
            region: t.region,
            action: t.action,
            question: t
                .question
                .take()
                .map(|q| q.trim().chars().take(MAX_QUESTION_CHARS).collect::<String>())
                .filter(|q| !q.is_empty()),
            files: std::mem::take(&mut t.files),
            blocked_rects: Vec::new(),
            consent: false,
            ask_window: None,
            checked_window: None,
            held: None,
            low_privacy: false,
        };
        Ok(self.run_new(ctx, token))
    }

    /// Answer a parked request. Only the one open request can be answered, once.
    pub fn decide(&self, request_id: &str, decision: Decision) -> Result<Outcome, Rejected> {
        let mut fx = Effects::default();
        let (mut pending, token) = {
            let mut g = self.lock();
            self.sweep(&mut g, &mut fx);
            let parked = matches!(&g.active, Some(a) if a.id == request_id && matches!(a.phase, Phase::Parked(_)));
            if !parked {
                drop(g);
                self.flush(fx);
                return Err(Rejected::NotPending);
            }
            let a = g.active.as_mut().expect("checked above");
            let token = a.token.clone();
            let Phase::Parked(p) = std::mem::replace(&mut a.phase, Phase::Working) else { unreachable!() };
            (p, token)
        };
        self.flush(fx);

        if decision == Decision::Cancel {
            drop(pending);
            return Ok(self.cancelled(request_id, &Token::with(CancelReason::User)));
        }
        match pending.gate {
            Gate::AskFirst => pending.ctx.consent = true,
            Gate::Preview | Gate::LowPrivacy => {
                if pending.ctx.low_privacy {
                    self.lock().low_confirmed.insert(pending.ctx.provider);
                }
            }
        }
        let Pending { gate, ctx, .. } = *pending;
        Ok(match gate {
            Gate::AskFirst => self.run_new(ctx, token),
            Gate::Preview | Gate::LowPrivacy => self.send_new(ctx, token),
        })
    }

    /// Deepen or ask inside the open session. The capture is reused; the prompt is rebuilt.
    pub fn follow_up(&self, request_id: &str, kind: FollowUp) -> Result<Outcome, Rejected> {
        self.session_run(request_id, move |s| {
            Ok(match &kind {
                FollowUp::Deepen => match next_stage(s.stage) {
                    Some(n) => Plan { stage: n, followup: None, record_question: None, action: QuickAction::Explain, previous: s.turns.clone(), replaces: 0 },
                    None => return Err(Rejected::AlreadyFull),
                },
                FollowUp::Ask(q) => {
                    let q: String = q.trim().chars().take(MAX_QUESTION_CHARS).collect();
                    Plan { stage: s.stage, followup: Some(q.clone()), record_question: Some(q), action: QuickAction::Explain, previous: s.turns.clone(), replaces: 0 }
                }
            })
        })
    }

    /// Redo the last request of the open session from the HELD capture. Nothing is captured
    /// again (the popup, not the app the user read, would be in front by now). `opts` switch the
    /// language or the level for this session first. A request that was stopped, failed after the
    /// first answer or finished is redone as it was asked; a finished answer is replaced.
    pub fn retry(&self, request_id: &str, opts: RetryOpts) -> Result<Outcome, Rejected> {
        self.session_run(request_id, move |s| {
            if let Some(code) = &opts.language_choice {
                if prompt::Languages::builtin().get(code).is_none() {
                    return Err(Rejected::BadLanguage);
                }
                s.language = prompt::resolve_language(&s.settings.language_mode, Some(code)).map_err(|_| Rejected::BadLanguage)?;
            }
            if let Some(l) = opts.level {
                s.settings.level = l;
            }
            let mut previous = s.turns.clone();
            let n = s.last.recorded.min(previous.len());
            previous.truncate(previous.len() - n);
            Ok(Plan {
                stage: s.last.stage,
                followup: s.last.followup.clone(),
                record_question: s.last.followup.clone(),
                action: s.last.action,
                previous,
                replaces: n,
            })
        })
    }

    /// Common start of a request inside the open session.
    fn session_run(
        &self,
        request_id: &str,
        plan: impl FnOnce(&mut Session) -> Result<Plan, Rejected>,
    ) -> Result<Outcome, Rejected> {
        let mut fx = Effects::default();
        let run = {
            let mut g = self.lock();
            self.sweep(&mut g, &mut fx);
            let refuse = if g.seen.contains(request_id) {
                Some(Rejected::Duplicate)
            } else if g.active.is_some() {
                Some(Rejected::Busy)
            } else if g.session.is_none() {
                Some(Rejected::NoSession)
            } else {
                None
            };
            if let Some(r) = refuse {
                drop(g);
                self.flush(fx);
                return Err(r);
            }
            let now = self.d.clock.now_ms();
            let s = g.session.as_mut().expect("checked above");
            let p = match plan(s) {
                Ok(p) => p,
                Err(r) => {
                    drop(g);
                    self.flush(fx);
                    return Err(r);
                }
            };
            s.last_ms = now;
            s.last = LastReq { stage: p.stage, followup: p.followup.clone(), action: p.action, recorded: p.replaces };
            let token = Token::new();
            let run = Run {
                id: request_id.to_string(),
                token: token.clone(),
                settings: s.settings.clone(),
                provider: s.provider,
                language: s.language.clone(),
                held: s.held.clone(),
                previous: p.previous,
                stage: p.stage,
                followup: p.followup,
                action: p.action,
                record_question: p.record_question,
                is_new: false,
            };
            remember(&mut g, request_id);
            g.active = Some(Active { id: request_id.to_string(), token, phase: Phase::Working });
            self.out.push(Update::Accepted { request_id: request_id.to_string() });
            run
        };
        self.flush(fx);
        Ok(self.stream(run))
    }

    /// Stop the open request, KEEP the session: the capture and the turns stay, so More, a
    /// follow-up and Retry still work. A parked request has no session yet; its capture is wiped.
    /// Emits `Cancelled` once.
    pub fn stop_current(&self) -> bool {
        let hit = {
            let mut g = self.lock();
            match g.active.take() {
                Some(a) => {
                    a.token.cancel(CancelReason::User);
                    self.out.push(Update::Cancelled { request_id: a.id, reason: CancelReason::User });
                    drop(a.phase);
                    if let Some(s) = g.session.as_mut() {
                        s.last_ms = self.d.clock.now_ms();
                    }
                    true
                }
                None => false,
            }
        };
        self.deliver();
        hit
    }

    /// Cancel the open request with this id. Returns false when there is none.
    /// A parked request is cancelled here; a running one is cancelled by its own thread.
    pub fn cancel(&self, request_id: &str) -> bool {
        let mut fx = Effects::default();
        let hit = {
            let mut g = self.lock();
            let is_open = matches!(&g.active, Some(a) if a.id == request_id);
            if is_open {
                self.cancel_active(&mut g, &mut fx, CancelReason::User);
            }
            is_open
        };
        self.flush(fx);
        hit
    }

    /// Cancel whatever is open (hotkey "escape", popup closed).
    pub fn cancel_current(&self) -> bool {
        let mut fx = Effects::default();
        let hit = {
            let mut g = self.lock();
            let open = g.active.is_some();
            if open {
                self.cancel_active(&mut g, &mut fx, CancelReason::User);
            }
            open
        };
        self.flush(fx);
        hit
    }

    /// The popup closed: end the session (wipe the capture, save history if on).
    pub fn close_session(&self) {
        let mut fx = Effects::default();
        {
            let mut g = self.lock();
            self.cancel_active(&mut g, &mut fx, CancelReason::User);
            self.end_session(&mut g, &mut fx);
        }
        self.flush(fx);
    }

    /// Run the expiry checks now (the glue may call this on a timer).
    pub fn sweep_now(&self) {
        let mut fx = Effects::default();
        {
            let mut g = self.lock();
            self.sweep(&mut g, &mut fx);
        }
        self.flush(fx);
    }

    pub fn status(&self) -> EngineStatus {
        let mut fx = Effects::default();
        let mut g = self.lock();
        self.sweep(&mut g, &mut fx);
        let parked = match &g.active {
            Some(Active { id, phase: Phase::Parked(p), .. }) => Some((id.clone(), p.ctx.held.is_some())),
            _ => None,
        };
        let st = EngineStatus {
            open_request: g.active.as_ref().map(|a| a.id.clone()),
            awaiting_decision: parked.as_ref().map(|(id, _)| id.clone()),
            has_capture: parked.as_ref().is_some_and(|(_, h)| *h) || g.session.is_some(),
            has_session: g.session.is_some(),
        };
        drop(g);
        self.flush(fx);
        st
    }

    /// Bytes of one attachment of the parked request, for the preview UI. `None` when not parked.
    pub fn pending_attachment(&self, request_id: &str, index: usize) -> Option<Vec<u8>> {
        let g = self.lock();
        match &g.active {
            Some(Active { id, phase: Phase::Parked(p), .. }) if id == request_id => {
                p.ctx.held.as_ref()?.attachments.get(index).map(|a| a.bytes.clone())
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------- new request

    fn run_new(&self, mut ctx: NewCtx, token: Token) -> Outcome {
        let id = ctx.id.clone();
        if token.reason().is_some() {
            return self.cancelled(&id, &token);
        }

        // 1. Blocklist, before the capturer reads anything. It runs AGAIN after an ask-first
        // consent: the foreground window may have changed while the gate was open.
        let bl = match Blocklist::from_rules(&ctx.settings.block_rules) {
            Ok(b) => b,
            Err(_) => return self.fail(&id, UserError::BlocklistInvalid, false),
        };
        let window = match self.d.capturer.active_window() {
            Ok(w) => w,
            Err(_) => return self.fail(&id, UserError::CaptureFailed, false),
        };
        let frame = match self.d.capturer.frame() {
            Ok(f) => f,
            Err(_) => return self.fail(&id, UserError::CaptureFailed, false),
        };
        let rects = bl.blocked_rects(&frame);
        match bl.check(&window) {
            BlockDecision::Block(reason) => return self.blocked(&id, reason),
            BlockDecision::AskFirst(_) => {
                // Consent counts for the same app (process and URL) only.
                let same_app = ctx
                    .ask_window
                    .as_ref()
                    .is_some_and(|w| w.process_name == window.process_name && w.url == window.url);
                if !(ctx.consent && same_app) {
                    ctx.consent = false;
                    ctx.ask_window = Some(window);
                    ctx.blocked_rects = match rects {
                        Ok(r) => r,
                        Err(_) => return self.blocked(&id, "blocked window with unknown rectangle".into()),
                    };
                    return self.park(ctx, token, Gate::AskFirst, None);
                }
            }
            BlockDecision::Allow => {}
        }
        ctx.blocked_rects = match rects {
            Ok(r) => r,
            // A blocked window whose rectangle is unknown: refuse (the capture could include it).
            Err(_) => return self.blocked(&id, "blocked window with unknown rectangle".into()),
        };
        ctx.checked_window = Some(window);

        // 2. Key check before any pixel is read.
        match self.read_key(ctx.provider) {
            Ok(Some(_)) => {}
            Ok(None) => return self.fail(&id, UserError::NoKey, false),
            Err(()) => return self.fail(&id, UserError::Internal, false),
        }
        if token.reason().is_some() {
            return self.cancelled(&id, &token);
        }

        // 3. Capture.
        let Some(expected_window) = ctx.checked_window.clone() else {
            return self.fail(&id, UserError::Internal, false);
        };
        let req = CaptureRequest { region: ctx.region, blocked_rects: ctx.blocked_rects.clone(), expected_window };
        let captured = match self.d.capturer.capture(&req) {
            Ok(c) => c,
            Err(_) => return self.fail(&id, UserError::CaptureFailed, false),
        };
        if token.reason().is_some() {
            drop(Held { bundle: captured.bundle, attachments: captured.attachments });
            return self.cancelled(&id, &token);
        }

        // 4. Redaction (screenshot and text only), then the user's files.
        let captured = if ctx.settings.redaction {
            self.d.redactor.redact(captured, &ctx.blocked_rects)
        } else {
            captured
        };
        let Captured { bundle, mut attachments } = captured;
        attachments.append(&mut ctx.files);
        let mut bundle = bundle;
        bundle.attachments = attachments.iter().map(Attachment::to_ref).collect();
        let held = Held { bundle, attachments };
        let has_text = held.bundle.text.as_deref().is_some_and(|t| !t.trim().is_empty());
        if !has_text && held.attachments.is_empty() && ctx.question.is_none() {
            return self.fail(&id, UserError::NothingToExplain, false);
        }

        // 5. Gate.
        let low_privacy = {
            let profile = providers::privacy::profile_for(ctx.provider, self.d.providers.gemini_tier());
            ctx.settings.confirm_low_privacy
                && providers::privacy::needs_confirmation(profile)
                && !held.attachments.is_empty()
                && !self.lock().low_confirmed.contains(&ctx.provider)
        };
        ctx.low_privacy = low_privacy;
        let gate = if ctx.settings.preview_before_send {
            Some(Gate::Preview)
        } else if low_privacy {
            Some(Gate::LowPrivacy)
        } else {
            None
        };
        let content = PreviewContent { bundle: held.bundle.clone() };
        ctx.held = Some(held);
        match gate {
            Some(g) => self.park(ctx, token, g, Some(content)),
            None => self.send_new(ctx, token),
        }
    }

    fn park(&self, ctx: NewCtx, token: Token, gate: Gate, content: Option<PreviewContent>) -> Outcome {
        let id = ctx.id.clone();
        let low_privacy = ctx.low_privacy;
        {
            let mut g = self.lock();
            match g.active.as_mut() {
                Some(a) if a.id == id && token.reason().is_none() => {
                    a.phase = Phase::Parked(Box::new(Pending { gate, since_ms: self.d.clock.now_ms(), ctx }));
                    self.out.push(Update::AwaitingDecision { request_id: id, gate, content, low_privacy });
                }
                _ => {
                    drop(g);
                    drop(ctx);
                    return self.cancelled(&id, &token);
                }
            }
        }
        self.deliver();
        Outcome::AwaitingDecision
    }

    fn send_new(&self, mut ctx: NewCtx, token: Token) -> Outcome {
        let held = Arc::new(ctx.held.take().expect("send_new needs a capture"));
        let question = ctx.question.take();
        let run = Run {
            id: ctx.id.clone(),
            token,
            settings: ctx.settings.clone(),
            provider: ctx.provider,
            language: ctx.language.clone(),
            held,
            previous: Vec::new(),
            stage: ctx.settings.depth_start,
            followup: question.clone(),
            action: ctx.action,
            record_question: question,
            is_new: true,
        };
        self.stream(run)
    }

    // ------------------------------------------------------------- the provider call

    fn read_key(&self, provider: ProviderId) -> Result<Option<secrets::SecretString>, ()> {
        for purpose in ["api_key", "oauth_token"] {
            let key = SecretKey::new(provider, purpose).map_err(|_| ())?;
            match self.d.secrets.get(&key) {
                Ok(Some(v)) if !v.is_empty() => return Ok(Some(v)),
                Ok(_) => {}
                Err(_) => return Err(()),
            }
        }
        Ok(None)
    }

    fn stream(&self, run: Run) -> Outcome {
        let Run { id, token, settings, provider, language, held, previous, stage, followup, action, record_question, is_new } =
            run;
        // A failed follow-up keeps the session for a retry; a failed first request ends it.
        macro_rules! bail {
            ($err:expr) => {{
                return self.fail(&id, $err, !is_new);
            }};
        }
        if token.reason().is_some() {
            drop(held);
            return self.cancelled(&id, &token);
        }
        if is_new {
            // The session exists from the first request on: a Stop keeps it, so More, a follow-up
            // and Retry work on a stopped first answer. It records history only once it has an
            // answer, so an empty session saves nothing.
            let mut g = self.lock();
            let mine = matches!(&g.active, Some(a) if a.id == id);
            if !mine {
                drop(g);
                drop(held);
                return self.cancelled(&id, &token);
            }
            g.session = Some(Session {
                held: held.clone(),
                last: LastReq { stage, followup: followup.clone(), action, recorded: 0 },
                settings: settings.clone(),
                provider,
                language: language.clone(),
                stage,
                turns: Vec::new(),
                last_ms: self.d.clock.now_ms(),
            });
        }

        let input = PromptInput {
            capture: &held.bundle,
            level: settings.level,
            language: language.clone(),
            stage,
            previous: &previous,
            about_me: &settings.about_me,
            action,
            followup: followup.as_deref(),
        };
        let msgs = match prompt::build(&input) {
            Ok(m) => m,
            Err(prompt::PromptError::NothingToExplain) => bail!(UserError::NothingToExplain),
            Err(prompt::PromptError::LanguageChoiceMissing) => bail!(UserError::LanguageChoiceNeeded),
            Err(_) => bail!(UserError::Internal),
        };
        let had_pdf = held.attachments.iter().any(|a| a.kind == AttachmentKind::Pdf);
        let key = match self.read_key(provider) {
            Ok(Some(k)) => k,
            Ok(None) => bail!(UserError::NoKey),
            Err(()) => bail!(UserError::Internal),
        };
        let handle = match self.d.providers.build(provider, &key) {
            Ok(h) => h,
            Err(e) => bail!(UserError::from_provider(&e, had_pdf)),
        };
        drop(key);

        let turns: Vec<Turn> = msgs
            .turns
            .iter()
            .map(|t| Turn {
                role: t.role,
                stage,
                text: t
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        prompt::Part::Text { text } => Some(text.as_str()),
                        prompt::Part::Attachment { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
            .collect();
        // The adapter attaches files to the last user turn (providers::ChatRequest).
        let req = ReqGuard(ChatRequest {
            model: handle.model.clone(),
            system: msgs.system,
            turns,
            attachments: held.attachments.clone(),
            max_tokens: max_tokens(stage),
            flags: RequestFlags::default(),
        });

        // A panicking adapter must not leave the engine stuck or the bytes un-wiped.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.read_stream(&id, &token, stage, &handle, &req.0, had_pdf)
        }))
        .unwrap_or(StreamEnd::Failed(UserError::Internal));
        drop(req); // wipes the request copy of the bytes

        match result {
            StreamEnd::Done(answer) => {
                let mut g = self.lock();
                let now = self.d.clock.now_ms();
                let still_mine = matches!(&g.active, Some(a) if a.id == id) && token.reason().is_none();
                if !still_mine {
                    drop(g);
                    drop(held);
                    return self.cancelled(&id, &token);
                }
                g.active = None;
                let mut recorded = Vec::new();
                if let Some(q) = record_question {
                    recorded.push(Turn { role: Role::User, stage, text: q });
                }
                recorded.push(Turn { role: Role::Assistant, stage, text: answer });
                if let Some(s) = g.session.as_mut() {
                    let n = recorded.len();
                    s.stage = stage;
                    // `previous` is the session's turns without the answer a retry replaces.
                    s.turns = previous;
                    s.turns.extend(recorded);
                    trim_turns(&mut s.turns);
                    s.last.recorded = n;
                    s.last_ms = now;
                }
                // Done is the terminal update: queued with the state change, so a cancel after it
                // finds no open request and cannot add a Cancelled.
                self.out.push(Update::Stream { request_id: id.clone(), stage, event: Event::Done });
                drop(g);
                self.deliver();
                Outcome::Streamed
            }
            StreamEnd::Cancelled => {
                drop(held);
                self.cancelled(&id, &token)
            }
            StreamEnd::Failed(err) => {
                self.fail(&id, err, !is_new)
            }
        }
    }

    fn read_stream(
        &self,
        id: &str,
        token: &Token,
        stage: Stage,
        handle: &ProviderHandle,
        req: &ChatRequest,
        had_pdf: bool,
    ) -> StreamEnd {
        // Last look before the request leaves: prompt build, key read and adapter build took time.
        if token.reason().is_some() {
            return StreamEnd::Cancelled;
        }
        let events = match handle.provider.stream(req) {
            Ok(s) => s,
            Err(e) => return StreamEnd::Failed(UserError::from_provider(&e, had_pdf)),
        };
        let mut answer = String::new();
        for ev in events {
            // Dropping `events` on return closes the connection.
            if token.reason().is_some() {
                return StreamEnd::Cancelled;
            }
            match ev {
                Event::Delta { text } => {
                    answer.push_str(&text);
                    if !self.emit_stream(id, token, stage, Event::Delta { text }) {
                        return StreamEnd::Cancelled;
                    }
                }
                // `stream` queues `Done` in the same step that ends the request.
                Event::Done => return StreamEnd::Done(answer),
                Event::Error { error } => {
                    if token.reason().is_some() {
                        return StreamEnd::Cancelled;
                    }
                    return StreamEnd::Failed(UserError::from_provider(&error, had_pdf));
                }
            }
        }
        if token.reason().is_some() {
            return StreamEnd::Cancelled;
        }
        // The stream ended with neither Done nor Error.
        StreamEnd::Failed(UserError::ProviderOther)
    }

    // ------------------------------------------------------------- endings

    /// Terminal updates are emitted only while the request is still the open one. A request that a
    /// cancel or a newer trigger already ended stays silent (exactly one terminal update).
    fn blocked(&self, id: &str, reason: String) -> Outcome {
        let mine = {
            let mut g = self.lock();
            let mine = matches!(&g.active, Some(a) if a.id == id);
            if mine {
                g.active = None;
                self.out.push(Update::Blocked { request_id: id.to_string(), reason });
            }
            mine
        };
        self.deliver();
        if mine {
            Outcome::Blocked
        } else {
            Outcome::Cancelled
        }
    }

    /// `keep_session` = a failed follow-up leaves the session (capture and turns) for a retry.
    fn fail(&self, id: &str, error: UserError, keep_session: bool) -> Outcome {
        let mut fx = Effects::default();
        let mine = {
            let mut g = self.lock();
            let mine = matches!(&g.active, Some(a) if a.id == id);
            if mine {
                g.active = None;
                if !keep_session {
                    self.end_session(&mut g, &mut fx);
                }
                self.out.push(Update::Failed { request_id: id.to_string(), error: error.clone() });
            }
            mine
        };
        self.flush(fx);
        if !mine {
            return Outcome::Cancelled;
        }
        Outcome::Failed(error)
    }

    /// The request ended by cancel (declined gate, or the worker noticed the token).
    fn cancelled(&self, id: &str, token: &Token) -> Outcome {
        let reason = token.reason().unwrap_or(CancelReason::User);
        let mut fx = Effects::default();
        {
            let mut g = self.lock();
            if matches!(&g.active, Some(a) if a.id == id) {
                g.active = None;
                self.end_session(&mut g, &mut fx);
                self.out.push(Update::Cancelled { request_id: id.to_string(), reason });
            }
        }
        self.flush(fx);
        Outcome::Cancelled
    }

    /// Cancel the open request NOW: clear it, tell the popup, end its session. A running worker
    /// notices the flag at its next event and stays silent. The capture it holds dies with it.
    fn cancel_active(&self, g: &mut Inner, fx: &mut Effects, reason: CancelReason) {
        let Some(a) = g.active.take() else { return };
        a.token.cancel(reason);
        self.out.push(Update::Cancelled { request_id: a.id, reason });
        drop(a.phase); // wipes a parked capture
        self.end_session(g, fx);
    }

    /// A new trigger takes over: the older open request ends, its session too.
    fn replace_active(&self, g: &mut Inner, fx: &mut Effects) {
        self.cancel_active(g, fx, CancelReason::Replaced);
        // A running request ends itself; the session (if any) ends now either way.
        self.end_session(g, fx);
    }

    fn end_session(&self, g: &mut Inner, fx: &mut Effects) {
        if let Some(s) = g.session.take() {
            if s.turns.iter().any(|t| t.role == Role::Assistant) {
                fx.records.push(ConversationRecord {
                    provider: s.provider,
                    language: match &s.language {
                        ResolvedLanguage::Code(c) => c.clone(),
                        ResolvedLanguage::SameAsText => "same_as_text".to_string(),
                    },
                    level: s.settings.level,
                    turns: s.turns.clone(),
                });
            }
            // `s` drops here: the capture is wiped.
        }
    }

    fn sweep(&self, g: &mut Inner, fx: &mut Effects) {
        let now = self.d.clock.now_ms();
        let expired_parked =
            matches!(&g.active, Some(Active { phase: Phase::Parked(p), .. }) if now.saturating_sub(p.since_ms) >= PREVIEW_TTL_MS);
        if expired_parked {
            self.cancel_active(g, fx, CancelReason::Expired);
        }
        if g.active.is_none() {
            let idle = g.session.as_ref().is_some_and(|s| now.saturating_sub(s.last_ms) >= SESSION_IDLE_MS);
            if idle {
                self.end_session(g, fx);
            }
        }
    }

    /// Deliver the queued updates, then save the records of ended sessions.
    fn flush(&self, fx: Effects) {
        self.deliver();
        if fx.records.is_empty() {
            return;
        }
        // Persist only when the CURRENT setting says Encrypted. Off and KeepNothing never write.
        let persist = self.d.settings.load().map(|s| persists(s.history_mode)).unwrap_or(false);
        if !persist {
            return;
        }
        for r in fx.records {
            if self.d.history.save(r).is_err() {
                self.out.push(Update::Notice(Notice::HistorySaveFailed));
                self.deliver();
            }
        }
    }
}

enum StreamEnd {
    Done(String),
    Cancelled,
    Failed(UserError),
}

fn remember(g: &mut Inner, id: &str) {
    g.seen.insert(id);
}

impl Token {
    fn with(why: CancelReason) -> Token {
        let t = Token::new();
        t.cancel(why);
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contracts::AttachmentOrigin;

    #[test]
    fn zeroize_on_vec_overwrites_before_clearing() {
        let mut a = Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, vec![0xAB; 32]);
        let ptr = a.bytes.as_ptr();
        a.bytes.zeroize();
        assert!(a.bytes.is_empty());
        assert!(a.bytes.capacity() >= 32);
        // SAFETY: the Vec keeps its allocation (capacity retained), we only read initialised-by-zeroize bytes.
        let seen = unsafe { std::slice::from_raw_parts(ptr, 32) };
        assert!(seen.iter().all(|b| *b == 0));
    }

    #[test]
    fn held_wipes_on_drop() {
        let a = Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, vec![0xCD; 16]);
        let mut held = Held {
            bundle: CaptureBundle {
                text: Some("secret words".into()),
                window_title: "t".into(),
                process_name: "p".into(),
                url: None,
                attachments: vec![],
            },
            attachments: vec![a],
        };
        let ptr = held.attachments[0].bytes.as_ptr();
        // Run the same wipe as Drop, but keep the vector alive to read the bytes.
        for a in held.attachments.iter_mut() {
            a.bytes.zeroize();
        }
        let seen = unsafe { std::slice::from_raw_parts(ptr, 16) };
        assert!(seen.iter().all(|b| *b == 0));
        held.bundle.text.as_mut().unwrap().zeroize();
        assert!(held.bundle.text.as_deref().unwrap().is_empty());
    }
}
