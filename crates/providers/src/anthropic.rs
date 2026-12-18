// Owner: T4
//! Anthropic Messages API adapter (streaming).
//!
//! Privacy (PLAN 6): nothing per request is needed, and the app never sends feedback.
//! Endpoint: `POST https://api.anthropic.com/v1/messages`, `stream:true`.
//!
//! UNVERIFIED (written from memory, not read from a primary source today; S3 / T17 re-verify):
//! - the `anthropic-version` header value [`ANTHROPIC_VERSION`];
//! - the error `type` strings in stream error frames (mapped in [`error_from_type`]);
//! - the attachments-before-text order inside the last user turn (a documented quality tip);
//! - [`MAX_REQUEST_BYTES`] (32 MiB request cap; PLAN 20.6 says 128 MB for a PDF request, the two
//!   disagree, so the stricter one is enforced here as a safety net; the attach crate owns the real guard).
//!
//! This file also holds [`SseFrames`], a provider-neutral SSE framer (lines, CRLF, comments,
//! multi-line data, caps). `openai_compat::SseEvents` is hard-wired to the OpenAI chunk shape and
//! was not edited (not this lane's file), so the framing logic is duplicated here once and
//! reused by `gemini.rs`. The captain can later extract it into a shared module.

use std::collections::VecDeque;
use std::fmt;
use std::io::Read;
use std::sync::Arc;

use base64::Engine as _;
use contracts::{Attachment, AttachmentKind, Event, ProviderError, ProviderId, Role};
use serde_json::{json, Value};

use crate::openai_compat::{check_url, map_http_status};
use crate::{ChatRequest, EventStream, HttpRequest, HttpTransport, Provider, Secret};

pub const DEFAULT_URL: &str = "https://api.anthropic.com/v1/messages";
/// UNVERIFIED: value recalled from memory.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// PLAN 20.6: 10 MB of base64 per image.
pub const MAX_IMAGE_B64_BYTES: usize = 10 << 20;
/// UNVERIFIED: whole request body cap used as a safety net.
pub const MAX_REQUEST_BYTES: usize = 32 << 20;

// ------------------------------------------------------------------ adapter

pub struct Anthropic {
    url: String,
    key: Secret,
    transport: Arc<dyn HttpTransport>,
}

impl fmt::Debug for Anthropic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Anthropic").field("url", &self.url).field("key", &self.key).finish()
    }
}

impl Anthropic {
    pub fn new(key: Secret, transport: Arc<dyn HttpTransport>) -> Self {
        Self { url: DEFAULT_URL.to_string(), key, transport }
    }

    /// Override the endpoint. Plain `http://` is refused outside unit tests.
    pub fn with_url(mut self, url: impl Into<String>) -> Result<Self, ProviderError> {
        let url = url.into();
        check_url(&url, cfg!(test))?;
        self.url = url;
        Ok(self)
    }

    /// Build the JSON request body. Pure: no network.
    pub fn build_body(&self, req: &ChatRequest) -> Result<Value, ProviderError> {
        let last_user = req.turns.iter().rposition(|t| t.role == Role::User);
        if !req.attachments.is_empty() && last_user.is_none() {
            return Err(ProviderError::BadRequest("attachments need a user turn".into()));
        }
        let mut messages = Vec::new();
        for (i, t) in req.turns.iter().enumerate() {
            let role = if t.role == Role::User { "user" } else { "assistant" };
            if Some(i) == last_user && !req.attachments.is_empty() {
                let mut blocks = Vec::new();
                for a in &req.attachments {
                    blocks.push(attachment_block(a)?);
                }
                // The API rejects empty text blocks.
                if !t.text.is_empty() {
                    blocks.push(json!({"type": "text", "text": t.text}));
                }
                messages.push(json!({"role": role, "content": blocks}));
            } else {
                messages.push(json!({"role": role, "content": t.text}));
            }
        }
        let mut body = json!({
            "model": req.model,
            "max_tokens": req.max_tokens,
            "stream": true,
            "messages": messages,
        });
        if !req.system.is_empty() {
            body["system"] = json!(req.system);
        }
        if thinking_off(&req.model) {
            body["thinking"] = json!({"type": "disabled"});
        }
        if medium_effort_no_upfront_thinking(&req.model) {
            body["output_config"] = json!({"effort": "medium"});
            body["thinking"] = json!({"type": "between_tools"});
        }
        Ok(body)
    }
}

/// Claude Haiku 5.x thinks by default (adaptive), and thinking tokens count against `max_tokens`. Our
/// first answer has 256 tokens, so a thinking pass could use all of them and show nothing. Haiku 5.5
/// accepts `thinking: {type: "disabled"}` at its default effort (`medium`, i.e. `high` or below).
/// Source: the Claude API model notes (18/12/2026). Other models keep their default: Sonnet 5.5 and
/// Opus 5.5 return HTTP 400 for `disabled`.
fn thinking_off(model: &str) -> bool {
    model.starts_with("claude-haiku-5")
}

/// Claude Sonnet 5.5 (the default model): `output_config.effort = "medium"` (Messages API, stable; the default
/// for this model is `high`). Thinking counts toward `max_tokens` and our first answer has 256 tokens, so
/// up-front thinking could use them all: `thinking: {"type": "between_tools"}` is the lowest thinking setting
/// (`"disabled"` returns HTTP 400 on this model) and is accepted at `medium`. Source: Claude API docs "Effort"
/// and "Prompting Claude Sonnet 5.5" (18/12/2026). UNVERIFIED against the live API (needs a key).
fn medium_effort_no_upfront_thinking(model: &str) -> bool {
    model.starts_with("claude-sonnet-5-5")
}

fn attachment_block(a: &Attachment) -> Result<Value, ProviderError> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(&a.bytes);
    match a.kind {
        AttachmentKind::Image => {
            if !a.mime.starts_with("image/") {
                return Err(ProviderError::BadRequest("image attachment with non-image mime".into()));
            }
            if b64.len() > MAX_IMAGE_B64_BYTES {
                return Err(ProviderError::BadRequest("image too large for this provider".into()));
            }
            Ok(json!({"type": "image", "source": {"type": "base64", "media_type": a.mime, "data": b64}}))
        }
        AttachmentKind::Pdf => Ok(json!({
            "type": "document",
            "source": {"type": "base64", "media_type": "application/pdf", "data": b64}
        })),
    }
}

impl Provider for Anthropic {
    fn id(&self) -> ProviderId {
        ProviderId::Anthropic
    }

    fn stream(&self, req: &ChatRequest) -> Result<EventStream, ProviderError> {
        let body = serde_json::to_vec(&self.build_body(req)?)
            .map_err(|_| ProviderError::Other("body encode failed".into()))?;
        if body.len() > MAX_REQUEST_BYTES {
            return Err(ProviderError::BadRequest("request too large for this provider".into()));
        }
        let http_req = HttpRequest {
            url: self.url.clone(),
            headers: vec![
                ("x-api-key".into(), self.key.expose().to_string()),
                ("anthropic-version".into(), ANTHROPIC_VERSION.into()),
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "text/event-stream".into()),
            ],
            body,
        };
        let resp = self.transport.post(http_req)?;
        if !(200..300).contains(&resp.status) {
            let ra = resp.headers.iter().find(|(k, _)| k == "retry-after").map(|(_, v)| v.as_str());
            return Err(map_http_status(resp.status, ra));
        }
        let ct = resp.headers.iter().find(|(k, _)| k == "content-type").map(|(_, v)| v.to_ascii_lowercase());
        if let Some(ct) = &ct {
            if ct.contains("json") && !ct.starts_with("text/event-stream") {
                return Err(error_from_json_body(resp.body));
            }
        }
        Ok(Box::new(AnthropicEvents { frames: SseFrames::new(resp.body), done: false }))
    }
}

/// Error class from an Anthropic error type string. The message text is never read.
fn error_from_type(t: &str) -> ProviderError {
    match t {
        "authentication_error" | "permission_error" => ProviderError::Auth,
        "rate_limit_error" => ProviderError::RateLimited { retry_after_secs: None },
        "invalid_request_error" | "not_found_error" | "request_too_large" => {
            ProviderError::BadRequest(format!("provider rejected the request ({t})"))
        }
        "api_error" => ProviderError::Server { status: 500 },
        "overloaded_error" => ProviderError::Server { status: 529 },
        // Same text as the 402 mapping in openai_compat.
        "billing_error" => ProviderError::Other("payment required (HTTP 402)".into()),
        _ => ProviderError::Other("provider error frame".into()),
    }
}

fn error_from_value(v: &Value) -> ProviderError {
    match v.get("error").and_then(|e| e.get("type")).and_then(|t| t.as_str()) {
        Some(t) => error_from_type(t),
        None => ProviderError::Other("provider error frame".into()),
    }
}

/// A 2xx reply whose body is JSON, not SSE: read a bounded amount and classify it.
fn error_from_json_body(mut body: Box<dyn Read + Send>) -> ProviderError {
    let mut buf = Vec::new();
    let _ = (&mut body).take(64 << 10).read_to_end(&mut buf);
    match serde_json::from_slice::<Value>(&buf) {
        Ok(v) if v.get("error").is_some() => error_from_value(&v),
        _ => ProviderError::Other("unexpected non-stream response".into()),
    }
}

// ------------------------------------------------------------------ stream

struct AnthropicEvents {
    frames: SseFrames,
    done: bool,
}

impl Iterator for AnthropicEvents {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        loop {
            if self.done {
                return None;
            }
            let frame = match self.frames.next_frame() {
                Err(e) => return self.end(Event::Error { error: e }),
                Ok(None) => {
                    return self.end(Event::Error { error: ProviderError::Network("stream ended early".into()) })
                }
                Ok(Some(f)) => f,
            };
            let v: Value = match serde_json::from_str(&frame.data) {
                Ok(v) => v,
                Err(_) => {
                    return self.end(Event::Error { error: ProviderError::Other("malformed stream chunk".into()) })
                }
            };
            let kind = v.get("type").and_then(|t| t.as_str()).or(frame.event.as_deref()).unwrap_or("");
            match kind {
                "content_block_delta" => {
                    let d = v.get("delta");
                    let is_text = d.and_then(|d| d.get("type")).and_then(|t| t.as_str()) == Some("text_delta");
                    if is_text {
                        if let Some(text) = d.and_then(|d| d.get("text")).and_then(|t| t.as_str()) {
                            if !text.is_empty() {
                                return Some(Event::Delta { text: text.to_string() });
                            }
                        }
                    }
                }
                "message_stop" => return self.end(Event::Done),
                "error" => return self.end(Event::Error { error: error_from_value(&v) }),
                // message_start, content_block_start/stop, message_delta (usage ignored), ping, unknown.
                _ => {}
            }
        }
    }
}

impl AnthropicEvents {
    fn end(&mut self, ev: Event) -> Option<Event> {
        self.done = true;
        Some(ev)
    }
}

// ------------------------------------------------------------------ SSE framer

/// One line of the stream (without its newline).
pub const MAX_LINE_BYTES: usize = 1 << 20;
/// All `data` lines of one event together.
pub const MAX_EVENT_BYTES: usize = 4 << 20;
/// Whole response body.
pub const MAX_BODY_BYTES: usize = 16 << 20;

/// One dispatched SSE event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental SSE framer over a byte stream. Chunks may split anywhere (mid-line, mid-UTF-8);
/// CRLF, comments, multi-line data and a last event without a blank line are handled.
/// Memory is bounded by the `MAX_*_BYTES` caps; scanning is linear.
pub struct SseFrames {
    src: Box<dyn Read + Send>,
    buf: Vec<u8>,
    scanned: usize,
    event: Option<String>,
    data: Vec<String>,
    data_len: usize,
    total: usize,
    queue: VecDeque<Result<Frame, ProviderError>>,
    finished: bool,
    eof: bool,
}

impl SseFrames {
    pub fn new(src: Box<dyn Read + Send>) -> Self {
        Self {
            src,
            buf: Vec::new(),
            scanned: 0,
            event: None,
            data: Vec::new(),
            data_len: 0,
            total: 0,
            queue: VecDeque::new(),
            finished: false,
            eof: false,
        }
    }

    /// `Ok(Some)` next event, `Ok(None)` clean end of body, `Err` a cap or read failure (final).
    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProviderError> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                return item.map(Some);
            }
            if self.finished || self.eof {
                return Ok(None);
            }
            self.read_more();
        }
    }

    fn fail(&mut self, e: ProviderError) {
        self.queue.push_back(Err(e));
        self.finished = true;
    }

    fn feed_line(&mut self, line: &str) {
        if line.is_empty() {
            self.dispatch();
            return;
        }
        let (name, value) = match line.split_once(':') {
            Some((n, v)) => (n, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match name {
            "data" => {
                self.data_len += value.len() + 1;
                if self.data_len > MAX_EVENT_BYTES {
                    self.fail(ProviderError::Other("stream event too large".into()));
                    return;
                }
                self.data.push(value.to_string());
            }
            "event" => self.event = Some(value.to_string()),
            _ => {} // comments (empty name), id, retry, unknown
        }
    }

    fn dispatch(&mut self) {
        let event = self.event.take();
        if self.data.is_empty() {
            return;
        }
        let data = std::mem::take(&mut self.data).join("\n");
        self.data_len = 0;
        if data.is_empty() {
            return;
        }
        self.queue.push_back(Ok(Frame { event, data }));
    }

    fn drain_lines(&mut self) {
        let mut start = 0;
        while !self.finished {
            let from = self.scanned.max(start);
            let Some(rel) = self.buf[from..].iter().position(|&b| b == b'\n') else { break };
            let end = from + rel;
            if end - start > MAX_LINE_BYTES {
                self.fail(ProviderError::Other("stream line too large".into()));
                break;
            }
            let mut line = &self.buf[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            let s = String::from_utf8_lossy(line).into_owned();
            start = end + 1;
            self.feed_line(&s);
        }
        self.buf.drain(..start);
        self.scanned = self.buf.len();
        if !self.finished && self.buf.len() > MAX_LINE_BYTES {
            self.fail(ProviderError::Other("stream line too large".into()));
        }
    }

    fn read_more(&mut self) {
        let mut chunk = [0u8; 8192];
        match self.src.read(&mut chunk) {
            Ok(0) => {
                self.eof = true;
                if !self.buf.is_empty() {
                    let s = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
                    self.feed_line(&s);
                }
                if !self.finished {
                    self.dispatch();
                }
            }
            Ok(n) => {
                self.total += n;
                if self.total > MAX_BODY_BYTES {
                    self.fail(ProviderError::Other("response too large".into()));
                    return;
                }
                self.buf.extend_from_slice(&chunk[..n]);
                self.drain_lines();
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => self.fail(ProviderError::Network(format!("read failed: {:?}", e.kind()))),
        }
    }
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::sync::Mutex;

    /// Read that yields scripted chunks, one `read` call each.
    pub struct Chunks(pub VecDeque<Vec<u8>>);
    impl Read for Chunks {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(mut c) => {
                    let n = c.len().min(out.len());
                    out[..n].copy_from_slice(&c[..n]);
                    if n < c.len() {
                        self.0.push_front(c.split_off(n));
                    }
                    Ok(n)
                }
            }
        }
    }

    pub struct Mock {
        pub seen: Mutex<Vec<HttpRequest>>,
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub chunks: Vec<Vec<u8>>,
    }
    impl Mock {
        pub fn ok(chunks: Vec<&str>) -> Arc<Self> {
            Arc::new(Mock {
                seen: Mutex::new(vec![]),
                status: 200,
                headers: vec![],
                chunks: chunks.into_iter().map(|c| c.as_bytes().to_vec()).collect(),
            })
        }
        pub fn raw(chunks: Vec<Vec<u8>>) -> Arc<Self> {
            Arc::new(Mock { seen: Mutex::new(vec![]), status: 200, headers: vec![], chunks })
        }
        pub fn with(status: u16, headers: Vec<(&str, &str)>, body: &str) -> Arc<Self> {
            Arc::new(Mock {
                seen: Mutex::new(vec![]),
                status,
                headers: headers.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
                chunks: vec![body.as_bytes().to_vec()],
            })
        }
        pub fn last_body(&self) -> Value {
            let seen = self.seen.lock().unwrap();
            serde_json::from_slice(&seen.last().unwrap().body).unwrap()
        }
    }
    impl HttpTransport for Mock {
        fn post(&self, req: HttpRequest) -> Result<crate::HttpResponse, ProviderError> {
            self.seen.lock().unwrap().push(req);
            Ok(crate::HttpResponse {
                status: self.status,
                headers: self.headers.clone(),
                body: Box::new(Chunks(self.chunks.clone().into())),
            })
        }
    }

    /// Read that generates bytes on the fly: `head` once, then `fill` repeated until `limit` bytes.
    pub struct Gen {
        head: Vec<u8>,
        fill: Vec<u8>,
        limit: usize,
        sent: usize,
    }
    impl Gen {
        pub fn new(head: &str, fill: &str, limit: usize) -> Self {
            Gen { head: head.as_bytes().to_vec(), fill: fill.as_bytes().to_vec(), limit, sent: 0 }
        }
    }
    impl Read for Gen {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let mut n = 0;
            while n < out.len() && self.sent < self.limit {
                out[n] = if self.sent < self.head.len() {
                    self.head[self.sent]
                } else {
                    self.fill[(self.sent - self.head.len()) % self.fill.len()]
                };
                n += 1;
                self.sent += 1;
            }
            Ok(n)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::RequestFlags;
    use contracts::{AttachmentOrigin, Stage, Turn};

    const KEY: &str = "sk-ant-SECRET-KEY-12345";

    fn adapter(mock: &Arc<Mock>) -> Anthropic {
        Anthropic::new(Secret::new(KEY), mock.clone())
    }

    fn req(attachments: Vec<Attachment>) -> ChatRequest {
        ChatRequest {
            model: "claude-test".into(),
            system: "sys".into(),
            turns: vec![Turn { role: Role::User, stage: Stage::One, text: "what is this".into() }],
            attachments,
            max_tokens: 300,
            flags: RequestFlags::default(),
        }
    }

    fn png() -> Attachment {
        Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, vec![1, 2, 3])
    }
    fn pdf() -> Attachment {
        Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, b"%PDF-1".to_vec())
    }

    fn collect(mock: Arc<Mock>) -> Vec<Event> {
        adapter(&mock).stream(&req(vec![])).unwrap().collect()
    }

    fn delta(t: &str) -> String {
        format!(
            "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{}}}}}\n\n",
            serde_json::to_string(t).unwrap()
        )
    }
    const START: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\nevent: ping\ndata: {\"type\":\"ping\"}\n\n";
    const STOP: &str = "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":9}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    // ---- golden request bodies and headers

    #[test]
    fn golden_text_body() {
        let m = Mock::ok(vec![]);
        let _ = adapter(&m).stream(&req(vec![]));
        assert_eq!(
            m.last_body(),
            json!({
                "model": "claude-test",
                "max_tokens": 300,
                "stream": true,
                "system": "sys",
                "messages": [{"role": "user", "content": "what is this"}]
            })
        );
    }

    #[test]
    fn empty_system_is_omitted() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![]);
        r.system.clear();
        let _ = adapter(&m).stream(&r);
        assert!(m.last_body().get("system").is_none());
    }

    #[test]
    fn haiku_5_gets_thinking_off_and_other_models_do_not() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![]);
        r.model = "claude-haiku-5-5".into();
        let _ = adapter(&m).stream(&r);
        assert_eq!(m.last_body()["thinking"], json!({"type": "disabled"}));
        for other in ["claude-opus-5-5", "claude-test"] {
            r.model = other.into();
            let _ = adapter(&m).stream(&r);
            assert!(m.last_body().get("thinking").is_none(), "{other}");
            assert!(m.last_body().get("output_config").is_none(), "{other}");
        }
    }

    #[test]
    fn sonnet_5_5_runs_at_medium_effort_without_up_front_thinking_and_never_sends_disabled() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![]);
        r.model = "claude-sonnet-5-5".into();
        let _ = adapter(&m).stream(&r);
        let b = m.last_body();
        assert_eq!(b["output_config"], json!({"effort": "medium"}));
        assert_eq!(b["thinking"], json!({"type": "between_tools"}));
    }

    #[test]
    fn golden_headers_and_url() {
        let m = Mock::ok(vec![]);
        let a = adapter(&m);
        assert_eq!(a.id(), ProviderId::Anthropic);
        let _ = a.stream(&req(vec![]));
        let seen = m.seen.lock().unwrap();
        assert_eq!(seen[0].url, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            seen[0].headers,
            vec![
                ("x-api-key".to_string(), KEY.to_string()),
                ("anthropic-version".to_string(), "2023-06-01".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "text/event-stream".to_string()),
            ]
        );
        assert!(!seen[0].url.contains(KEY));
    }

    #[test]
    fn golden_image_and_pdf_blocks() {
        let m = Mock::ok(vec![]);
        let _ = adapter(&m).stream(&req(vec![png(), pdf()]));
        assert_eq!(
            m.last_body()["messages"],
            json!([{
                "role": "user",
                "content": [
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQID"}},
                    {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0x"}},
                    {"type": "text", "text": "what is this"}
                ]
            }])
        );
        // no URL forms and no Files API
        let s = m.last_body().to_string();
        assert!(!s.contains("\"url\"") && !s.contains("file_id"), "{s}");
    }

    #[test]
    fn empty_text_with_attachment_sends_no_empty_text_block() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![png()]);
        r.turns[0].text.clear();
        let _ = adapter(&m).stream(&r);
        assert_eq!(m.last_body()["messages"][0]["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn attachments_only_on_last_user_turn() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![png()]);
        r.turns = vec![
            Turn { role: Role::User, stage: Stage::One, text: "q1".into() },
            Turn { role: Role::Assistant, stage: Stage::One, text: "a1".into() },
            Turn { role: Role::User, stage: Stage::More, text: "more".into() },
        ];
        let _ = adapter(&m).stream(&r);
        let b = m.last_body();
        assert_eq!(b["messages"][0], json!({"role": "user", "content": "q1"}));
        assert_eq!(b["messages"][1], json!({"role": "assistant", "content": "a1"}));
        assert_eq!(b["messages"][2]["content"][0]["type"], "image");
        assert_eq!(b["messages"][2]["content"][1], json!({"type": "text", "text": "more"}));
        assert_eq!(b.to_string().matches("\"image\"").count(), 1);
    }

    #[test]
    fn attachment_without_user_turn_is_rejected() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![png()]);
        r.turns.clear();
        assert!(matches!(adapter(&m).stream(&r), Err(ProviderError::BadRequest(_))));
        assert!(m.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn size_guards_refuse_before_sending() {
        let m = Mock::ok(vec![]);
        let big = Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::File, vec![0; 8 << 20]);
        assert!(matches!(adapter(&m).stream(&req(vec![big])), Err(ProviderError::BadRequest(_))));
        let bigpdf = Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, vec![0; 25 << 20]);
        assert!(matches!(adapter(&m).stream(&req(vec![bigpdf])), Err(ProviderError::BadRequest(_))));
        let bad = Attachment::new(AttachmentKind::Image, "application/pdf", AttachmentOrigin::File, vec![1]);
        assert!(matches!(adapter(&m).stream(&req(vec![bad])), Err(ProviderError::BadRequest(_))));
        assert!(m.seen.lock().unwrap().is_empty());
    }

    // ---- secrets and URL

    #[test]
    fn key_never_in_debug_errors_or_body() {
        let m = Mock::with(401, vec![], "{\"error\":\"body that must not leak\"}");
        let a = adapter(&m);
        assert!(!format!("{a:?}").contains(KEY));
        let err = a.stream(&req(vec![])).err().unwrap();
        assert_eq!(err, ProviderError::Auth);
        assert!(!format!("{err:?} {err}").contains(KEY));
        let seen = m.seen.lock().unwrap();
        assert!(!format!("{:?}", seen[0]).contains(KEY), "HttpRequest Debug leaks header");
        assert!(!String::from_utf8_lossy(&seen[0].body).contains(KEY));
    }

    #[test]
    fn plain_http_url_is_rejected_outside_tests() {
        assert!(check_url("http://api.example.com/v1", false).is_err());
        assert!(check_url(DEFAULT_URL, false).is_ok());
    }

    // ---- HTTP errors

    #[test]
    fn http_status_mapping_without_body_leak() {
        let cases: Vec<(u16, ProviderError)> = vec![
            (401, ProviderError::Auth),
            (403, ProviderError::Auth),
            (400, ProviderError::BadRequest("HTTP status 400".into())),
            (402, ProviderError::Other("payment required (HTTP 402)".into())),
            (413, ProviderError::BadRequest("HTTP status 413".into())),
            (500, ProviderError::Server { status: 500 }),
            (529, ProviderError::Server { status: 529 }),
        ];
        for (status, want) in cases {
            let m = Mock::with(status, vec![], "{\"error\":\"body that must not leak\"}");
            let got = adapter(&m).stream(&req(vec![])).err().unwrap();
            assert_eq!(got, want);
            assert!(!format!("{got:?}").contains("must not leak"));
        }
        let m = Mock::with(429, vec![("retry-after", "7")], "");
        assert_eq!(
            adapter(&m).stream(&req(vec![])).err().unwrap(),
            ProviderError::RateLimited { retry_after_secs: Some(7) }
        );
    }

    #[test]
    fn json_200_error_is_classified_without_message() {
        let body = "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"leak me\"}}";
        let m = Mock::with(200, vec![("content-type", "application/json")], body);
        let got = adapter(&m).stream(&req(vec![])).err();
        assert_eq!(got, Some(ProviderError::Server { status: 529 }));
        let m = Mock::with(200, vec![("content-type", "application/json")], "<html>");
        assert_eq!(
            adapter(&m).stream(&req(vec![])).err(),
            Some(ProviderError::Other("unexpected non-stream response".into()))
        );
    }

    // ---- SSE

    #[test]
    fn sse_basic_stream() {
        let s = format!("{START}{}{}{STOP}", delta("Hel"), delta("lo"));
        assert_eq!(
            collect(Mock::ok(vec![&s])),
            vec![Event::Delta { text: "Hel".into() }, Event::Delta { text: "lo".into() }, Event::Done]
        );
    }

    #[test]
    fn sse_chunks_split_everywhere_and_byte_by_byte() {
        let s = format!("{START}{}{STOP}", delta("שלום"));
        let want = vec![Event::Delta { text: "שלום".into() }, Event::Done];
        let bytes = s.as_bytes();
        for cut in 1..bytes.len() {
            let m = Mock::raw(vec![bytes[..cut].to_vec(), bytes[cut..].to_vec()]);
            assert_eq!(collect(m), want, "cut at {cut}");
        }
        assert_eq!(collect(Mock::raw(bytes.iter().map(|b| vec![*b]).collect())), want);
    }

    #[test]
    fn sse_crlf_and_comments() {
        let s = format!("{START}{}{STOP}", delta("x")).replace('\n', "\r\n");
        let s = format!(": keep-alive\r\n\r\n{s}");
        assert_eq!(collect(Mock::ok(vec![&s])), vec![Event::Delta { text: "x".into() }, Event::Done]);
    }

    #[test]
    fn sse_ignores_non_text_deltas_and_empty_text() {
        let s = format!(
            "{START}data: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"thinking_delta\",\"thinking\":\"secret\"}}}}\n\ndata: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{}}\"}}}}\n\n{}{STOP}",
            delta("")
        );
        assert_eq!(collect(Mock::ok(vec![&s])), vec![Event::Done]);
    }

    #[test]
    fn sse_event_name_used_when_type_missing_from_data() {
        let s = "event: message_stop\ndata: {}\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Done]);
    }

    #[test]
    fn sse_nothing_after_message_stop() {
        let s = format!("{START}{STOP}{}", delta("late"));
        assert_eq!(collect(Mock::ok(vec![&s])), vec![Event::Done]);
    }

    #[test]
    fn sse_error_frames_mapped_without_message_text() {
        let cases: Vec<(&str, ProviderError)> = vec![
            ("authentication_error", ProviderError::Auth),
            ("permission_error", ProviderError::Auth),
            ("rate_limit_error", ProviderError::RateLimited { retry_after_secs: None }),
            ("invalid_request_error", ProviderError::BadRequest("provider rejected the request (invalid_request_error)".into())),
            ("api_error", ProviderError::Server { status: 500 }),
            ("overloaded_error", ProviderError::Server { status: 529 }),
            ("billing_error", ProviderError::Other("payment required (HTTP 402)".into())),
            ("something_new", ProviderError::Other("provider error frame".into())),
        ];
        for (t, want) in cases {
            let s = format!(
                "{START}{}event: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"{t}\",\"message\":\"echoes the user prompt\"}}}}\n\n{}",
                delta("a"),
                delta("never")
            );
            let ev = collect(Mock::ok(vec![&s]));
            assert_eq!(ev, vec![Event::Delta { text: "a".into() }, Event::Error { error: want }], "{t}");
            assert!(!format!("{ev:?}").contains("echoes"));
        }
        let ev = collect(Mock::ok(vec!["event: error\ndata: {\"type\":\"error\"}\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("provider error frame".into()) }]);
    }

    #[test]
    fn sse_malformed_json_is_error() {
        let ev = collect(Mock::ok(vec!["data: {not json\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("malformed stream chunk".into()) }]);
    }

    #[test]
    fn sse_eof_without_message_stop_is_error() {
        let s = format!("{START}{}", delta("a"));
        assert_eq!(
            collect(Mock::ok(vec![&s])),
            vec![
                Event::Delta { text: "a".into() },
                Event::Error { error: ProviderError::Network("stream ended early".into()) }
            ]
        );
        assert_eq!(
            collect(Mock::ok(vec![])),
            vec![Event::Error { error: ProviderError::Network("stream ended early".into()) }]
        );
    }

    #[test]
    fn sse_last_event_without_trailing_blank_line() {
        assert_eq!(collect(Mock::ok(vec!["data: {\"type\":\"message_stop\"}"])), vec![Event::Done]);
    }

    #[test]
    fn sse_read_error_is_network_error_without_detail() {
        struct Bad;
        impl Read for Bad {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "secret detail"))
            }
        }
        let mut it = AnthropicEvents { frames: SseFrames::new(Box::new(Bad)), done: false };
        let ev = it.next().unwrap();
        assert!(matches!(&ev, Event::Error { error: ProviderError::Network(s) } if !s.contains("secret")));
        assert_eq!(it.next(), None);
    }

    #[test]
    fn stream_is_lazy_and_stops_after_terminal_event() {
        let s = format!("{START}{}{STOP}", delta("a"));
        let m = Mock::ok(vec![&s]);
        let mut it = adapter(&m).stream(&req(vec![])).unwrap();
        assert!(matches!(it.next(), Some(Event::Delta { .. })));
        assert_eq!(it.next(), Some(Event::Done));
        assert_eq!(it.next(), None);
        assert_eq!(it.next(), None);
    }

    // ---- caps

    fn run_gen(g: Gen, secs: u64) -> Option<Vec<Event>> {
        crate::testutil::within(secs, move || {
            AnthropicEvents { frames: SseFrames::new(Box::new(g)), done: false }.collect::<Vec<_>>()
        })
    }

    #[test]
    fn giant_line_is_capped() {
        let ev = run_gen(Gen::new("data: ", "a", 8 << 20), 5).expect("finished");
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("stream line too large".into()) }]);
        let ev = run_gen(Gen::new("data: ", "a", 200 << 20), 5).expect("finished");
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("stream line too large".into()) }]);
    }

    #[test]
    fn event_of_many_data_lines_is_capped() {
        let line = format!("data: {}\n", "b".repeat(100_000));
        let ev = run_gen(Gen::new("", &line, 64 << 20), 10).expect("finished");
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("stream event too large".into()) }]);
    }

    #[test]
    fn total_body_is_capped() {
        let one = "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"x\"}}\n\n";
        let ev = run_gen(Gen::new("", one, 200 << 20), 20).expect("finished");
        assert_eq!(ev.last(), Some(&Event::Error { error: ProviderError::Other("response too large".into()) }));
        assert!(ev.len() < 1_000_000);
    }

    #[test]
    fn field_name_must_equal_data_exactly() {
        let s = "database: {\"type\":\"message_stop\"}\n\ndata_x: {}\n\nid: data: y\n\ndata: {\"type\":\"message_stop\"}\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Done]);
    }

    #[test]
    fn dropping_the_event_stream_cancels_the_real_request() {
        use crate::testutil::*;
        use std::io::Write;
        use std::time::Duration;
        let (l, port) = bind();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let _ = read_request(&mut s);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(delta("hi").as_bytes());
                let _ = s.flush();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut b = [0u8; 8];
                let _ = tx.send(matches!(Read::read(&mut s, &mut b), Ok(0) | Err(_)));
            }
        });
        let t = Arc::new(crate::UreqTransport::for_tests(crate::Timeouts::default()));
        let a = Anthropic::new(Secret::new(KEY), t).with_url(format!("http://127.0.0.1:{port}/v1/messages")).unwrap();
        let mut it = a.stream(&req(vec![])).unwrap();
        assert_eq!(it.next(), Some(Event::Delta { text: "hi".into() }));
        drop(it);
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)), Ok(true));
    }
}
