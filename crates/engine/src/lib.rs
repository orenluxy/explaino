//! Orchestration: trigger, capture, preview gate, prompt, provider, stream, stage state. Owner: T10.
//!
//! The engine is synchronous: providers are blocking (`providers::EventStream` is an iterator).
//! The app glue calls `trigger`, `decide` and `follow_up` on a worker thread and `cancel` from any
//! thread. Everything the engine needs from the outside is a trait in [`traits`]; [`fakes`] holds
//! the test doubles.
//!
//! Order of one new request (PLAN 3, 4, 20.1):
//! settings -> language -> BLOCKLIST (nothing read yet) -> [ask-first gate] -> key check -> capture
//! -> redaction -> [preview / low-privacy gate] -> prompt -> provider stream -> updates.
//! A blocked window ends the request before the capturer reads a pixel or a character.
//!
//! What the T10 glue must do:
//! - Run `trigger`, `decide` and `follow_up` on a worker thread (they block while a stream runs).
//!   `cancel`, `cancel_current` and `close_session` may be called from any thread.
//! - Call `sweep_now()` on a timer (for example every 30 s). Expiry is not a thread of its own; it
//!   runs inside every engine call and inside `status()`, and `sweep_now()` makes it run on time.
//! - Call `close_session()` when the popup closes.
//! - The capturer must refuse when the foreground window differs from `CaptureRequest::expected_window`.
//! - Never format an `Attachment` or a `ChatRequest` with `{:?}`: the derived `Debug` prints bytes.
//!
//! Rules kept here:
//! - At most ONE open request. A new trigger cancels the older one (parked or streaming).
//! - A `request_id` is accepted once. A second trigger, or a second `decide`, with the same id is
//!   rejected, so a retry after a declined or failed send cannot send twice.
//! - Captured bytes are wiped (`zeroize`) when a request ends in cancel or failure, when the session
//!   is closed, replaced or idle too long. After a successful stream the capture stays in memory
//!   for follow-ups only (the prompt is stateless and rebuilds the first message from it).
//! - Nothing is persisted unless `history_mode` is `Encrypted`, and then only turn text, at the end
//!   of the conversation. Never the screenshot, never the selected text.
//!
//! Notes on what is and is not guaranteed:
//! - Wiped (zeroize): attachment bytes, in the held capture, in the parked request and in the request
//!   copy given to the adapter (also when the adapter panics). NOT wiped: copies of text (the prompt
//!   messages, `PreviewContent`, the bytes `pending_attachment` returns, the answer text). Memory
//!   hygiene here is best effort, not a forensic guarantee.
//! - `stop_current` is the user's Stop: it ends the running request but KEEPS the session (capture
//!   and turns), so More, a follow-up and `retry` still work. `cancel`, `cancel_current` and
//!   `close_session` end the session. `retry` redoes the last request from the held capture (no new
//!   capture) and may switch language or level for the session.
//! - A cancel emits `Cancelled` at once and clears the open request; the blocked worker stays silent
//!   when it wakes.
//! - Per request id the sink sees exactly one terminal update (`Stream` `Done`, `Cancelled`,
//!   `Failed` or `Blocked`) and nothing after it. A cancel that comes after `Done` was queued finds
//!   no open request: it returns false and the answer and session stay.
//! - The sink is called from one thread at a time, never while the engine lock is held, so it may
//!   call back into the engine (a nested call queues; the outer delivery hands it on). The sink
//!   must not block on another engine call finishing on a different thread.
//! - Request ids must be unique by construction (counter or UUID). The last 100,000 ids are
//!   remembered; an older id would be accepted again.
//! - A session keeps at most 40 turns and 200,000 bytes of text; the oldest turns drop first.
//! - The key is read from `SecretKey(provider, "api_key")`, then `"oauth_token"`. These purpose
//!   names are an assumption; the glue that stores the keys must use the same names.
//! - A session keeps the settings it started with (level, language, about-me, provider). A later
//!   settings change applies to the next trigger. History mode is the exception: it is read at save time.

mod engine;
mod error;
pub mod fakes;
mod outbox;
pub mod traits;

pub use engine::{
    CancelReason, Decision, Deps, Engine, EngineStatus, FollowUp, Gate, Notice, Outcome, PreviewContent, Rejected, RetryOpts,
    Trigger, Update, PREVIEW_TTL_MS, SESSION_IDLE_MS,
};
pub use engine::wiped_bytes_on_this_thread;
pub use error::UserError;
