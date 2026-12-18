//! Engine updates -> UI events. Owns the shared state, the ordered emitter channel and the
//! stream rules of `ui/popup/ipc.ts`:
//! - `popup://context` and `popup://turn` always come BEFORE the first delta of a turn;
//! - `offset` counts UTF-16 units, never bytes;
//! - done / error are terminal for a turn; ANY later update for that request id is dropped
//!   (the engine already sends nothing after a terminal update, but appcore calls
//!   `router.handle(Failed)` directly on a panic or a refused follow-up/retry, bypassing the
//!   engine outbox). This filter is kept, here in the emitter layer, and is tested;
//! - a turn id is the engine request id (every follow-up is a new request).

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use contracts::{Event, Level, ProviderError, ProviderId, Rect, Settings, Stage};
use engine::traits::EventSink;
use engine::{CancelReason, Update, UserError};
use prompt::QuickAction;
use serde::Serialize;

use crate::pixels::png_size;
use crate::ports::HostActions;
use crate::tap::{ContextTap, View};
use crate::wire::*;

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What a trigger was asked to do. Kept so retry / one-answer switches can redo it.
#[derive(Debug, Clone, PartialEq)]
pub struct TriggerSpec {
    pub action: QuickAction,
    pub region: Option<Rect>,
    pub question: Option<String>,
    pub language_choice: Option<String>,
    pub level_override: Option<Level>,
}

impl TriggerSpec {
    pub fn new(action: QuickAction, region: Option<Rect>) -> Self {
        Self { action, region, question: None, language_choice: None, level_override: None }
    }
}

pub(crate) struct TurnState {
    pub id: String,
    pub buffered: String,
    pub utf16: usize,
}

pub(crate) struct Session {
    pub session_id: String,
    pub spec: TriggerSpec,
    pub snap: Settings,
    pub context_sent: bool,
    pub awaiting_language: bool,
    pub turn: Option<TurnState>,
    pub stage: Stage,
}

#[derive(Default)]
pub(crate) struct State {
    pub paused: bool,
    pub session: Option<Session>,
    /// Oldest first. At most `PENDING_SPECS_CAP`: only the oldest ever leaves, never a live one.
    pub pending_specs: VecDeque<(String, (TriggerSpec, Settings))>,
    pub preview: Option<PreviewPayload>,
    pub terminal: VecDeque<String>,
    pub counter: u64,
    pub dropped_after_terminal: usize,
}

const TERMINAL_KEEP: usize = 512;
pub(crate) const PENDING_SPECS_CAP: usize = 32;

impl State {
    pub(crate) fn put_spec(&mut self, id: String, v: (TriggerSpec, Settings)) {
        self.pending_specs.push_back((id, v));
        while self.pending_specs.len() > PENDING_SPECS_CAP {
            self.pending_specs.pop_front();
        }
    }
    pub(crate) fn take_spec(&mut self, id: &str) -> Option<(TriggerSpec, Settings)> {
        let i = self.pending_specs.iter().position(|(k, _)| k == id)?;
        self.pending_specs.remove(i).map(|(_, v)| v)
    }
}
const BUFFER_CAP_BYTES: usize = 400_000;

pub(crate) struct Emit {
    pub window: &'static str,
    pub name: &'static str,
    pub json: String,
}

/// Counts work in flight (shell queue, workers, emitter queue) so tests and shutdown can wait.
#[derive(Default)]
pub struct Activity {
    n: Mutex<usize>,
    cv: Condvar,
}

impl Activity {
    pub fn begin(&self) {
        *lock(&self.n) += 1;
    }
    pub fn end(&self) {
        let mut g = lock(&self.n);
        *g = g.saturating_sub(1);
        self.cv.notify_all();
    }
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut g = lock(&self.n);
        while *g > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            g = self.cv.wait_timeout(g, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
        true
    }
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub tap: Arc<ContextTap>,
    pub emit_tx: Sender<Emit>,
    pub host: Arc<dyn HostActions>,
    pub activity: Arc<Activity>,
}

pub struct Router {
    pub(crate) sh: Arc<Shared>,
}

enum HostCall {
    ShowPopup,
    ShowPreview,
    HidePreview,
}

fn to_json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".to_string())
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// UserError -> the `error` of a `contracts::Event`, in the shapes `ui/popup/errors.ts` reads.
/// The text is the fixed UI-language message; it carries no provider body and no content.
pub fn user_error_event(e: &UserError, lang: contracts::UiLanguage) -> Event {
    let msg = e.message(lang);
    let error = match e {
        UserError::Auth => ProviderError::Auth,
        UserError::RateLimited { retry_after_secs } => ProviderError::RateLimited { retry_after_secs: *retry_after_secs },
        UserError::Offline => ProviderError::Network(String::new()),
        UserError::PdfTooManyPages | UserError::ProviderRejected => ProviderError::BadRequest(msg),
        UserError::Unsupported => ProviderError::Unsupported(msg),
        UserError::ProviderDown { status } => ProviderError::Server { status: *status },
        _ => ProviderError::Other(msg),
    };
    Event::Error { error }
}

fn provider_name(id: ProviderId) -> &'static str {
    match id {
        ProviderId::Anthropic => "Claude (Anthropic)",
        ProviderId::OpenAI => "OpenAI",
        ProviderId::Google => "Google Gemini",
        ProviderId::DeepSeek => "DeepSeek",
        ProviderId::OpenRouter => "OpenRouter",
        ProviderId::ChatGptSignIn => "ChatGPT",
    }
}

fn rating(id: ProviderId) -> PrivacyRating {
    use providers::privacy::{profile_for, Rating};
    // Google without a known tier is rated as free (worst case), same rule as the engine.
    match profile_for(id, None).rating {
        Rating::High => PrivacyRating::High,
        Rating::MediumHigh => PrivacyRating::MediumHigh,
        Rating::Medium => PrivacyRating::Medium,
        Rating::Low => PrivacyRating::Low,
        Rating::Unknown => PrivacyRating::Unknown,
    }
}

/// `[REDACTED:<label>]` markers (from `capture::redact`) become masked segments.
pub fn segments_from(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut rest = text;
    const OPEN: &str = "[REDACTED:";
    while let Some(i) = rest.find(OPEN) {
        let after = &rest[i + OPEN.len()..];
        let Some(j) = after.find(']') else { break };
        let label = &after[..j];
        if i > 0 {
            out.push(Segment::Text { text: rest[..i].to_string() });
        }
        let mask = match label {
            "card" => MaskKind::Card,
            "iban" => MaskKind::Iban,
            "key" => MaskKind::ApiKey,
            "password" => MaskKind::Password,
            _ => MaskKind::Other,
        };
        out.push(Segment::Masked { mask });
        rest = &after[j + 1..];
    }
    if !rest.is_empty() {
        out.push(Segment::Text { text: rest.to_string() });
    }
    out
}

pub fn data_url(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

impl Router {
    pub(crate) fn new(sh: Arc<Shared>) -> Self {
        Router { sh }
    }

    fn emit<T: Serialize>(&self, window: &'static str, name: &'static str, payload: &T) {
        self.sh.activity.begin();
        if self.sh.emit_tx.send(Emit { window, name, json: to_json(payload) }).is_err() {
            self.sh.activity.end();
        }
    }

    fn is_terminal(st: &State, id: &str) -> bool {
        st.terminal.iter().any(|t| t == id)
    }

    fn mark_terminal(st: &mut State, id: &str) {
        if !Self::is_terminal(st, id) {
            st.terminal.push_back(id.to_string());
            while st.terminal.len() > TERMINAL_KEEP {
                st.terminal.pop_front();
            }
        }
    }

    fn context_of(sess: &Session, tap: &ContextTap) -> PopupContext {
        let view = tap.final_view();
        let (source_text, mut window_title, attachments) = match &view {
            Some(v) => (v.bundle.text.clone(), v.bundle.window_title.clone(), v.views()),
            None => (None, String::new(), Vec::new()),
        };
        if window_title.is_empty() {
            window_title = tap.window().map(|w| w.title).unwrap_or_default();
        }
        let s = &sess.snap;
        PopupContext {
            session_id: sess.session_id.clone(),
            turn_id: None,
            buffered_text: None,
            source_text,
            window_title,
            language_mode: s.language_mode.clone(),
            level: sess.spec.level_override.unwrap_or(s.level),
            start_stage: s.depth_start,
            attachments,
            awaiting_language: if sess.awaiting_language { Some(true) } else { None },
            appearance: Some(s.appearance),
            glass: Some(s.glass),
            no_glass: Some(s.glass == contracts::GlassMode::Off),
        }
    }

    /// Theme push to the popup after the settings screen saved (`popup://appearance`).
    pub(crate) fn push_appearance(&self, s: &Settings) {
        let p = AppearancePush { appearance: s.appearance, glass: s.glass, no_glass: s.glass == contracts::GlassMode::Off };
        self.emit(names::POPUP, names::EV_POPUP_APPEARANCE, &p);
    }

    /// The context the popup gets on first paint (`popup_get_context`).
    pub(crate) fn current_context(&self) -> Option<PopupContext> {
        let st = lock(&self.sh.state);
        let sess = st.session.as_ref()?;
        if !sess.context_sent {
            return None;
        }
        let mut c = Self::context_of(sess, &self.sh.tap);
        if let Some(t) = &sess.turn {
            if !Self::is_terminal(&st, &t.id) {
                c.turn_id = Some(t.id.clone());
                c.buffered_text = Some(t.buffered.clone());
            }
        }
        Some(c)
    }

    /// Make sure the popup got its context and (when `open_turn`) the turn event for `id`.
    fn ensure_open(&self, st: &mut State, id: &str, stage: Stage, open_turn: bool, calls: &mut Vec<HostCall>) -> bool {
        let Some(sess) = st.session.as_mut() else { return false };
        if !sess.context_sent {
            let ctx = Self::context_of(sess, &self.sh.tap);
            sess.context_sent = true;
            self.emit(names::POPUP, names::EV_POPUP_CONTEXT, &ctx);
            calls.push(HostCall::ShowPopup);
        }
        if open_turn && sess.turn.as_ref().map(|t| t.id.as_str()) != Some(id) {
            sess.stage = stage;
            sess.turn = Some(TurnState { id: id.to_string(), buffered: String::new(), utf16: 0 });
            self.emit(names::POPUP, names::EV_POPUP_TURN, &TurnPush { turn_id: id.to_string(), stage });
        }
        true
    }

    fn preview_payload(&self, st: &State, id: &str, bundle: Option<&contracts::CaptureBundle>, low_privacy: bool) -> Option<PreviewPayload> {
        let sess = st.session.as_ref()?;
        let snap = &sess.snap;
        let provider = snap.provider?;
        let view: Option<View> = self.sh.tap.final_view();
        let win = self.sh.tap.window();
        let (text, title, process, url) = match bundle {
            Some(b) => (b.text.clone(), b.window_title.clone(), b.process_name.clone(), b.url.clone()),
            None => match &win {
                Some(w) => (None, w.title.clone(), w.process_name.clone(), w.url.clone()),
                None => (None, String::new(), String::new(), None),
            },
        };
        let mut image = None;
        let mut others = Vec::new();
        if let Some(v) = &view {
            for (_, a) in &v.attachments {
                let is_main = image.is_none()
                    && a.kind == contracts::AttachmentKind::Image
                    && matches!(a.origin, contracts::AttachmentOrigin::Screenshot | contracts::AttachmentOrigin::Region);
                if is_main {
                    let (w, h) = png_size(&a.bytes).unwrap_or((0, 0));
                    image = Some(PreviewImage {
                        src: data_url(&a.mime, &a.bytes),
                        origin: a.origin,
                        width: w,
                        height: h,
                        bytes_len: a.bytes_len,
                        masked_areas: self.sh.tap.blocked_count(),
                    });
                } else {
                    others.push(PreviewAttachment {
                        kind: a.kind,
                        mime: a.mime.clone(),
                        origin: a.origin,
                        bytes_len: a.bytes_len,
                        name: None,
                    });
                }
            }
        }
        Some(PreviewPayload {
            request_id: id.to_string(),
            segments: text.as_deref().map(segments_from).unwrap_or_default(),
            window_title: title,
            process_name: process,
            url,
            image,
            attachments: others,
            provider: ProviderInfo { id: provider, name: provider_name(provider).to_string(), rating: rating(provider) },
            preview_before_send: snap.preview_before_send,
            confirm_low_privacy: snap.confirm_low_privacy && low_privacy,
            confirmed_this_session: false,
        })
    }

    /// Name of the provider the current turn went to, for error texts ("OpenRouter rejected the key").
    fn error_provider(st: &State) -> Option<String> {
        st.session.as_ref().and_then(|s| s.snap.provider).map(|p| provider_name(p).to_string())
    }

    pub(crate) fn handle(&self, u: Update) {
        let mut calls: Vec<HostCall> = Vec::new();
        {
            let mut st = lock(&self.sh.state);
            match u {
                Update::Accepted { request_id } => {
                    if let Some((spec, snap)) = st.take_spec(&request_id) {
                        self.sh.tap.accept(&request_id);
                        // A new trigger replaces the old session; the old turn ids stay terminal.
                        st.preview = None;
                        st.session = Some(Session {
                            session_id: request_id,
                            stage: snap.depth_start,
                            spec,
                            snap,
                            context_sent: false,
                            awaiting_language: false,
                            turn: None,
                        });
                    }
                }
                Update::AwaitingDecision { request_id, gate: _, content, low_privacy } => {
                    if !Self::is_terminal(&st, &request_id) {
                        let bundle = content.as_ref().map(|c| &c.bundle);
                        if let Some(p) = self.preview_payload(&st, &request_id, bundle, low_privacy) {
                            self.emit(names::PREVIEW, names::EV_PREVIEW_SHOW, &p);
                            st.preview = Some(p);
                            calls.push(HostCall::ShowPreview);
                        }
                    }
                }
                Update::Stream { request_id, stage, event } => {
                    if Self::is_terminal(&st, &request_id) {
                        st.dropped_after_terminal += 1;
                    } else if self.ensure_open(&mut st, &request_id, stage, true, &mut calls) {
                        let mut offset = None;
                        let mut terminal = false;
                        if let Some(t) = st.session.as_mut().and_then(|s| s.turn.as_mut()) {
                            match &event {
                                Event::Delta { text } => {
                                    offset = Some(t.utf16);
                                    t.utf16 += utf16_len(text);
                                    if t.buffered.len() + text.len() <= BUFFER_CAP_BYTES {
                                        t.buffered.push_str(text);
                                    }
                                }
                                Event::Done | Event::Error { .. } => terminal = true,
                            }
                        }
                        let done = matches!(event, Event::Done);
                        let provider_name = if matches!(event, Event::Error { .. }) { Self::error_provider(&st) } else { None };
                        self.emit(names::POPUP, names::EV_POPUP_STREAM, &StreamPush { turn_id: request_id.clone(), event, offset, provider_name });
                        if terminal {
                            Self::mark_terminal(&mut st, &request_id);
                            st.preview = None;
                        }
                        if done {
                            let sent = match self.sh.tap.final_view() {
                                Some(v) => SentInfo { text: v.bundle.text.clone(), attachments: v.views() },
                                None => SentInfo { text: None, attachments: Vec::new() },
                            };
                            self.emit(names::POPUP, names::EV_POPUP_SENT, &sent);
                        }
                    }
                }
                Update::Blocked { request_id, reason } => {
                    if !Self::is_terminal(&st, &request_id) {
                        Self::mark_terminal(&mut st, &request_id);
                        calls.push(HostCall::HidePreview);
                        let stage = st.session.as_ref().map(|s| s.stage).unwrap_or(Stage::One);
                        if self.ensure_open(&mut st, &request_id, stage, true, &mut calls) {
                            let ev = Event::Error { error: ProviderError::Other(format!("blocked: {reason}")) };
                            self.emit(names::POPUP, names::EV_POPUP_STREAM, &StreamPush { turn_id: request_id, event: ev, offset: None, provider_name: None });
                        }
                    }
                }
                Update::Cancelled { request_id, reason } => {
                    if !Self::is_terminal(&st, &request_id) {
                        Self::mark_terminal(&mut st, &request_id);
                        let had_preview = st.preview.as_ref().is_some_and(|p| p.request_id == request_id);
                        if had_preview {
                            st.preview = None;
                            calls.push(HostCall::HidePreview);
                        }
                        // The UI already left a replaced turn. A turn the user (or the clock)
                        // ended while the popup shows it gets the error that stops its spinner.
                        let showing = st.session.as_ref().is_some_and(|s| s.context_sent);
                        if reason != CancelReason::Replaced && showing {
                            let stage = st.session.as_ref().map(|s| s.stage).unwrap_or(Stage::One);
                            self.ensure_open(&mut st, &request_id, stage, true, &mut calls);
                            let ev = Event::Error { error: ProviderError::Cancelled };
                            self.emit(names::POPUP, names::EV_POPUP_STREAM, &StreamPush { turn_id: request_id, event: ev, offset: None, provider_name: None });
                        }
                    }
                }
                Update::Failed { request_id, error } => {
                    if !Self::is_terminal(&st, &request_id) {
                        Self::mark_terminal(&mut st, &request_id);
                        calls.push(HostCall::HidePreview);
                        let lang = st.session.as_ref().map(|s| s.snap.ui_language).unwrap_or(contracts::UiLanguage::He);
                        let first = st.session.as_ref().is_some_and(|s| !s.context_sent);
                        if error == UserError::LanguageChoiceNeeded && first {
                            if let Some(s) = st.session.as_mut() {
                                s.awaiting_language = true;
                            }
                            self.ensure_open(&mut st, &request_id, Stage::One, false, &mut calls);
                        } else {
                            let stage = st.session.as_ref().map(|s| s.stage).unwrap_or(Stage::One);
                            if self.ensure_open(&mut st, &request_id, stage, true, &mut calls) {
                                let ev = user_error_event(&error, lang);
                                self.emit(names::POPUP, names::EV_POPUP_STREAM, &StreamPush { turn_id: request_id, event: ev, offset: None, provider_name: Self::error_provider(&st) });
                            }
                        }
                    }
                }
                Update::Notice(_) => {}
            }
        }
        for c in calls {
            match c {
                HostCall::ShowPopup => self.sh.host.show_popup(),
                HostCall::ShowPreview => self.sh.host.show_preview(),
                HostCall::HidePreview => self.sh.host.hide_preview(),
            }
        }
    }
}

impl EventSink for Router {
    fn emit(&self, update: Update) {
        self.handle(update);
    }
}


#[cfg(test)]
mod spec_tests {
    use super::*;

    fn spec() -> (TriggerSpec, Settings) {
        (TriggerSpec::new(QuickAction::Explain, None), Settings::default())
    }

    #[test]
    fn the_spec_queue_drops_only_the_oldest() {
        let mut st = State::default();
        for i in 0..(PENDING_SPECS_CAP + 3) {
            st.put_spec(format!("r{i}"), spec());
        }
        assert_eq!(st.pending_specs.len(), PENDING_SPECS_CAP);
        assert!(st.take_spec("r0").is_none() && st.take_spec("r2").is_none());
        assert!(st.take_spec("r3").is_some(), "the oldest survivor is still there");
        assert!(st.take_spec(&format!("r{}", PENDING_SPECS_CAP + 2)).is_some(), "the newest is there");
    }
}
