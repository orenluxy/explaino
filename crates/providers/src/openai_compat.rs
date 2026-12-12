// Owner: T3
//! One adapter for the OpenAI-compatible Chat Completions API: OpenRouter, OpenAI, DeepSeek.
//!
//! Privacy facts used here (PLAN section 6, read 2026-12-05; S3 re-verifies):
//!
//! - OpenAI: `store:false` on every request.
//! - OpenRouter: `provider.data_collection:"deny"` always; strict mode adds `provider.zdr:true`.
//! - DeepSeek: no per-request control exists, nothing is sent.
//!
//! PDF rules (PLAN 20.6):
//!
//! - OpenAI Chat Completions takes a PDF only as `file_data` (data URL), never a URL.
//! - OpenRouter gets the same `file` part plus the `file-parser` plugin pinned to engine
//!   `native`; `mistral-ocr` / `cloudflare-ai` are never sent (a third party would see the PDF).
//! - DeepSeek: PDF not found in its docs, so it is refused with `Unsupported`.

use std::fmt;
use std::io::Read;
use std::sync::Arc;

use base64::Engine as _;
use contracts::{Attachment, AttachmentKind, Event, ProviderError, ProviderId, Role};
use serde_json::{json, Value};

use crate::{ChatRequest, EventStream, HttpRequest, HttpTransport, Provider, Secret};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    OpenRouter,
    OpenAI,
    DeepSeek,
}

impl Flavor {
    pub fn provider_id(self) -> ProviderId {
        match self {
            Flavor::OpenRouter => ProviderId::OpenRouter,
            Flavor::OpenAI => ProviderId::OpenAI,
            Flavor::DeepSeek => ProviderId::DeepSeek,
        }
    }

    /// Full chat-completions URL.
    pub fn default_url(self) -> &'static str {
        match self {
            Flavor::OpenRouter => "https://openrouter.ai/api/v1/chat/completions",
            Flavor::OpenAI => "https://api.openai.com/v1/chat/completions",
            Flavor::DeepSeek => "https://api.deepseek.com/chat/completions",
        }
    }
}

pub struct OpenAiCompat {
    flavor: Flavor,
    url: String,
    key: Secret,
    transport: Arc<dyn HttpTransport>,
}

impl fmt::Debug for OpenAiCompat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompat")
            .field("flavor", &self.flavor)
            .field("url", &self.url)
            .field("key", &self.key)
            .finish()
    }
}

impl OpenAiCompat {
    pub fn new(flavor: Flavor, key: Secret, transport: Arc<dyn HttpTransport>) -> Self {
        Self { flavor, url: flavor.default_url().to_string(), key, transport }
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
        let mut has_pdf = false;
        let mut messages = Vec::new();
        if !req.system.is_empty() {
            messages.push(json!({"role": "system", "content": req.system}));
        }
        for (i, t) in req.turns.iter().enumerate() {
            let role = if t.role == Role::User { "user" } else { "assistant" };
            if Some(i) == last_user && !req.attachments.is_empty() {
                let mut parts = vec![json!({"type": "text", "text": t.text})];
                for a in &req.attachments {
                    parts.push(self.attachment_part(a)?);
                    has_pdf |= a.kind == AttachmentKind::Pdf;
                }
                messages.push(json!({"role": role, "content": parts}));
            } else {
                messages.push(json!({"role": role, "content": t.text}));
            }
        }

        let mut body = json!({
            "model": req.model,
            "messages": messages,
            "stream": true,
        });
        let obj = body.as_object_mut().expect("object");
        match self.flavor {
            Flavor::OpenAI => {
                obj.insert("max_completion_tokens".into(), json!(req.max_tokens));
                obj.insert("store".into(), json!(false));
            }
            Flavor::DeepSeek => {
                obj.insert("max_tokens".into(), json!(req.max_tokens));
            }
            Flavor::OpenRouter => {
                obj.insert("max_tokens".into(), json!(req.max_tokens));
                let mut provider = json!({"data_collection": "deny"});
                if req.flags.strict_zdr {
                    provider["zdr"] = json!(true);
                }
                obj.insert("provider".into(), provider);
                if has_pdf {
                    obj.insert(
                        "plugins".into(),
                        json!([{"id": "file-parser", "pdf": {"engine": "native"}}]),
                    );
                }
            }
        }
        Ok(body)
    }

    fn attachment_part(&self, a: &Attachment) -> Result<Value, ProviderError> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&a.bytes);
        match a.kind {
            AttachmentKind::Image => {
                if !a.mime.starts_with("image/") {
                    return Err(ProviderError::BadRequest("image attachment with non-image mime".into()));
                }
                Ok(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{};base64,{}", a.mime, b64)}
                }))
            }
            AttachmentKind::Pdf => {
                if self.flavor == Flavor::DeepSeek {
                    return Err(ProviderError::Unsupported("DeepSeek: PDF input not available".into()));
                }
                Ok(json!({
                    "type": "file",
                    "file": {
                        "filename": "document.pdf",
                        "file_data": format!("data:application/pdf;base64,{b64}")
                    }
                }))
            }
        }
    }
}

/// The key travels in a header, so only `https://` is accepted (`allow_http` is for test servers).
pub fn check_url(url: &str, allow_http: bool) -> Result<(), ProviderError> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || (allow_http && lower.starts_with("http://")) {
        Ok(())
    } else {
        Err(ProviderError::BadRequest("endpoint must use https".into()))
    }
}

/// Map an HTTP error status to a contract error. Never reads or echoes the body.
pub fn map_http_status(status: u16, retry_after: Option<&str>) -> ProviderError {
    match status {
        401 | 403 => ProviderError::Auth,
        // contracts has no credits variant (frozen), so 402 is `Other` with a fixed text.
        402 => ProviderError::Other("payment required (HTTP 402)".into()),
        429 => ProviderError::RateLimited { retry_after_secs: retry_after.and_then(|v| v.trim().parse().ok()) },
        400 | 404 | 413 | 422 => ProviderError::BadRequest(format!("HTTP status {status}")),
        500..=599 => ProviderError::Server { status },
        _ => ProviderError::Other(format!("HTTP status {status}")),
    }
}

impl Provider for OpenAiCompat {
    fn id(&self) -> ProviderId {
        self.flavor.provider_id()
    }

    fn stream(&self, req: &ChatRequest) -> Result<EventStream, ProviderError> {
        let body = self.build_body(req)?;
        let http_req = HttpRequest {
            url: self.url.clone(),
            headers: vec![
                ("Authorization".into(), format!("Bearer {}", self.key.expose())),
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "text/event-stream".into()),
            ],
            body: serde_json::to_vec(&body).map_err(|_| ProviderError::Other("body encode failed".into()))?,
        };
        let resp = self.transport.post(http_req)?;
        if !(200..300).contains(&resp.status) {
            let ra = resp.headers.iter().find(|(k, _)| k == "retry-after").map(|(_, v)| v.as_str());
            return Err(map_http_status(resp.status, ra));
        }
        let is_sse = resp
            .headers
            .iter()
            .any(|(k, v)| k == "content-type" && v.to_ascii_lowercase().starts_with("text/event-stream"));
        let is_json = resp
            .headers
            .iter()
            .any(|(k, v)| k == "content-type" && v.to_ascii_lowercase().contains("json"));
        if is_json && !is_sse {
            return Err(error_from_json_body(resp.body));
        }
        Ok(Box::new(SseEvents::new(resp.body)))
    }
}

/// Error class from a JSON `error` object. Reads the numeric `code` only; message text is dropped
/// because it can echo request content.
fn error_from_value(err: &Value) -> ProviderError {
    let code = err.get("code").and_then(|c| c.as_u64().or_else(|| c.as_str().and_then(|s| s.parse().ok())));
    match code {
        Some(c) if (400..=599).contains(&c) => map_http_status(c as u16, None),
        _ => ProviderError::Other("provider error frame".into()),
    }
}

/// A 2xx reply whose body is JSON, not SSE: read a bounded amount and classify it.
fn error_from_json_body(mut body: Box<dyn Read + Send>) -> ProviderError {
    let mut buf = Vec::new();
    let _ = (&mut body).take(MAX_JSON_BODY).read_to_end(&mut buf);
    match serde_json::from_slice::<Value>(&buf).ok().and_then(|v| v.get("error").map(error_from_value)) {
        Some(e) => e,
        None => ProviderError::Other("unexpected non-stream response".into()),
    }
}

// ------------------------------------------------------------------ SSE parser

/// One line of the stream (without its newline).
pub const MAX_LINE_BYTES: usize = 1 << 20;
/// All `data` lines of one event together.
pub const MAX_EVENT_BYTES: usize = 4 << 20;
/// Whole response body.
pub const MAX_BODY_BYTES: usize = 16 << 20;
/// Non-SSE JSON body read for error classification.
const MAX_JSON_BODY: u64 = 64 << 10;

/// Incremental SSE reader over a byte stream. Handles chunks split anywhere (mid-line,
/// mid-UTF-8), CRLF, comments, multi-line data, `[DONE]`, error frames and early EOF.
/// Memory is bounded: see `MAX_*_BYTES`. Scanning is linear (the scan offset is remembered).
pub struct SseEvents {
    src: Box<dyn Read + Send>,
    buf: Vec<u8>,
    /// Bytes of `buf` already searched for a newline.
    scanned: usize,
    data: Vec<String>,
    data_len: usize,
    total: usize,
    queue: std::collections::VecDeque<Event>,
    saw_finish: bool,
    finished: bool,
    eof: bool,
}

impl SseEvents {
    pub fn new(src: Box<dyn Read + Send>) -> Self {
        Self {
            src,
            buf: Vec::new(),
            scanned: 0,
            data: Vec::new(),
            data_len: 0,
            total: 0,
            queue: Default::default(),
            saw_finish: false,
            finished: false,
            eof: false,
        }
    }

    fn feed_line(&mut self, line: &str) {
        if line.is_empty() {
            self.dispatch();
            return;
        }
        // SSE: the field name is everything up to the first ':' (whole line if none).
        let (name, value) = match line.split_once(':') {
            Some((n, v)) => (n, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        // An empty name is a comment line (":" prefix). Only `data` is used; event/id/retry
        // and unknown fields are ignored.
        if name == "data" {
            self.data_len += value.len() + 1;
            if self.data_len > MAX_EVENT_BYTES {
                self.fail(ProviderError::Other("stream event too large".into()));
                return;
            }
            self.data.push(value.to_string());
        }
    }

    fn dispatch(&mut self) {
        if self.data.is_empty() {
            return;
        }
        let payload = std::mem::take(&mut self.data).join("\n");
        self.data_len = 0;
        if payload.is_empty() {
            return;
        }
        if payload.trim() == "[DONE]" {
            self.queue.push_back(Event::Done);
            self.finished = true;
            return;
        }
        let v: Value = match serde_json::from_str(&payload) {
            Ok(v) => v,
            Err(_) => {
                self.fail(ProviderError::Other("malformed stream chunk".into()));
                return;
            }
        };
        if let Some(err) = v.get("error") {
            self.fail(error_from_value(err));
            return;
        }
        if let Some(choice) = v.get("choices").and_then(|c| c.get(0)) {
            if let Some(text) = choice.get("delta").and_then(|d| d.get("content")).and_then(|c| c.as_str()) {
                if !text.is_empty() {
                    self.queue.push_back(Event::Delta { text: text.to_string() });
                }
            }
            if choice.get("finish_reason").map(|f| !f.is_null()).unwrap_or(false) {
                self.saw_finish = true;
            }
        }
    }

    fn fail(&mut self, e: ProviderError) {
        self.queue.push_back(Event::Error { error: e });
        self.finished = true;
    }

    /// Process every complete line in `buf`, then drop the consumed prefix once.
    fn drain_lines(&mut self) {
        let mut start = 0;
        while !self.finished {
            let Some(rel) = self.buf[self.scanned.max(start)..].iter().position(|&b| b == b'\n') else {
                break;
            };
            let end = self.scanned.max(start) + rel;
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
                if !self.finished {
                    if self.saw_finish {
                        self.queue.push_back(Event::Done);
                    } else {
                        self.queue.push_back(Event::Error {
                            error: ProviderError::Network("stream ended early".into()),
                        });
                    }
                    self.finished = true;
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

impl Iterator for SseEvents {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(ev) = self.queue.pop_front() {
                return Some(ev);
            }
            if self.finished || self.eof {
                return None;
            }
            self.read_more();
        }
    }
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HttpResponse, RequestFlags};
    use contracts::{AttachmentOrigin, Stage, Turn};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    const KEY: &str = "sk-SECRET-KEY-12345";

    /// Read that yields scripted chunks one `read` call at a time.
    struct Chunks(VecDeque<Vec<u8>>);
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

    struct Mock {
        seen: Mutex<Vec<HttpRequest>>,
        status: u16,
        headers: Vec<(String, String)>,
        chunks: Vec<Vec<u8>>,
    }
    impl Mock {
        fn ok(chunks: Vec<&str>) -> Arc<Self> {
            Arc::new(Mock {
                seen: Mutex::new(vec![]),
                status: 200,
                headers: vec![],
                chunks: chunks.into_iter().map(|c| c.as_bytes().to_vec()).collect(),
            })
        }
        fn status(status: u16, headers: Vec<(&str, &str)>) -> Arc<Self> {
            Arc::new(Mock {
                seen: Mutex::new(vec![]),
                status,
                headers: headers.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
                chunks: vec![b"{\"error\":\"body that must not leak\"}".to_vec()],
            })
        }
        fn last_body(&self) -> Value {
            let seen = self.seen.lock().unwrap();
            serde_json::from_slice(&seen.last().unwrap().body).unwrap()
        }
    }
    impl HttpTransport for Mock {
        fn post(&self, req: HttpRequest) -> Result<HttpResponse, ProviderError> {
            self.seen.lock().unwrap().push(req);
            Ok(HttpResponse {
                status: self.status,
                headers: self.headers.clone(),
                body: Box::new(Chunks(self.chunks.clone().into())),
            })
        }
    }

    fn adapter(flavor: Flavor, mock: &Arc<Mock>) -> OpenAiCompat {
        OpenAiCompat::new(flavor, Secret::new(KEY), mock.clone())
    }

    fn req(attachments: Vec<Attachment>, strict: bool) -> ChatRequest {
        ChatRequest {
            model: "m/test".into(),
            system: "sys".into(),
            turns: vec![Turn { role: Role::User, stage: Stage::One, text: "what is this".into() }],
            attachments,
            max_tokens: 300,
            flags: RequestFlags { strict_zdr: strict },
        }
    }

    fn png() -> Attachment {
        Attachment::new(AttachmentKind::Image, "image/png", AttachmentOrigin::Screenshot, vec![1, 2, 3])
    }
    fn pdf() -> Attachment {
        Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, b"%PDF-1".to_vec())
    }

    fn collect(mock: Arc<Mock>) -> Vec<Event> {
        adapter(Flavor::OpenAI, &mock).stream(&req(vec![], false)).unwrap().collect()
    }

    // ---- golden request bodies

    #[test]
    fn golden_openai_text() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false));
        assert_eq!(
            m.last_body(),
            json!({
                "model": "m/test",
                "messages": [
                    {"role": "system", "content": "sys"},
                    {"role": "user", "content": "what is this"}
                ],
                "stream": true,
                "max_completion_tokens": 300,
                "store": false
            })
        );
    }

    #[test]
    fn golden_openrouter_text_deny() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenRouter, &m).stream(&req(vec![], false));
        assert_eq!(
            m.last_body(),
            json!({
                "model": "m/test",
                "messages": [
                    {"role": "system", "content": "sys"},
                    {"role": "user", "content": "what is this"}
                ],
                "stream": true,
                "max_tokens": 300,
                "provider": {"data_collection": "deny"}
            })
        );
    }

    #[test]
    fn golden_openrouter_strict_adds_zdr() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenRouter, &m).stream(&req(vec![], true));
        assert_eq!(m.last_body()["provider"], json!({"data_collection": "deny", "zdr": true}));
    }

    #[test]
    fn golden_deepseek_text_has_no_privacy_flags() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::DeepSeek, &m).stream(&req(vec![], true));
        assert_eq!(
            m.last_body(),
            json!({
                "model": "m/test",
                "messages": [
                    {"role": "system", "content": "sys"},
                    {"role": "user", "content": "what is this"}
                ],
                "stream": true,
                "max_tokens": 300
            })
        );
    }

    #[test]
    fn store_false_only_on_openai_and_zdr_only_on_openrouter() {
        for f in [Flavor::OpenRouter, Flavor::DeepSeek] {
            let m = Mock::ok(vec![]);
            let _ = adapter(f, &m).stream(&req(vec![], true));
            assert!(m.last_body().get("store").is_none());
        }
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenAI, &m).stream(&req(vec![], true));
        let b = m.last_body();
        assert_eq!(b["store"], json!(false));
        assert!(b.get("provider").is_none());
    }

    // ---- attachments

    #[test]
    fn image_is_base64_data_url_on_last_user_turn() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenAI, &m).stream(&req(vec![png()], false));
        assert_eq!(
            m.last_body()["messages"][1]["content"],
            json!([
                {"type": "text", "text": "what is this"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AQID"}}
            ])
        );
    }

    #[test]
    fn openai_pdf_uses_file_data_never_url() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenAI, &m).stream(&req(vec![pdf()], false));
        let b = m.last_body();
        let part = &b["messages"][1]["content"][1];
        assert_eq!(part["type"], "file");
        assert_eq!(part["file"]["file_data"], "data:application/pdf;base64,JVBERi0x");
        let s = b.to_string();
        assert!(!s.contains("file_url") && !s.contains("http"), "no URL form: {s}");
        assert!(b.get("plugins").is_none(), "plugins are an OpenRouter feature");
    }

    #[test]
    fn openrouter_pdf_pins_native_engine_never_parsers() {
        for strict in [false, true] {
            let m = Mock::ok(vec![]);
            let _ = adapter(Flavor::OpenRouter, &m).stream(&req(vec![png(), pdf()], strict));
            let b = m.last_body();
            assert_eq!(b["plugins"], json!([{"id": "file-parser", "pdf": {"engine": "native"}}]));
            let s = b.to_string();
            assert!(!s.contains("mistral-ocr") && !s.contains("cloudflare-ai"), "{s}");
        }
    }

    #[test]
    fn openrouter_image_only_has_no_plugin() {
        let m = Mock::ok(vec![]);
        let _ = adapter(Flavor::OpenRouter, &m).stream(&req(vec![png()], false));
        assert!(m.last_body().get("plugins").is_none());
    }

    #[test]
    fn deepseek_pdf_is_refused_and_nothing_is_sent() {
        let m = Mock::ok(vec![]);
        let r = adapter(Flavor::DeepSeek, &m).stream(&req(vec![pdf()], false));
        assert!(matches!(r, Err(ProviderError::Unsupported(_))));
        assert!(m.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn attachment_without_user_turn_is_rejected() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![png()], false);
        r.turns.clear();
        assert!(matches!(adapter(Flavor::OpenAI, &m).stream(&r), Err(ProviderError::BadRequest(_))));
    }

    #[test]
    fn follow_up_turns_keep_order_and_attach_to_last_user_turn() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![png()], false);
        r.turns = vec![
            Turn { role: Role::User, stage: Stage::One, text: "q1".into() },
            Turn { role: Role::Assistant, stage: Stage::One, text: "a1".into() },
            Turn { role: Role::User, stage: Stage::More, text: "more".into() },
        ];
        let _ = adapter(Flavor::OpenAI, &m).stream(&r);
        let b = m.last_body();
        assert_eq!(b["messages"][1], json!({"role": "user", "content": "q1"}));
        assert_eq!(b["messages"][2], json!({"role": "assistant", "content": "a1"}));
        assert_eq!(b["messages"][3]["content"][0]["text"], "more");
    }

    // ---- request wiring and secrets

    #[test]
    fn auth_header_and_url_and_provider_id() {
        let m = Mock::ok(vec![]);
        let a = adapter(Flavor::DeepSeek, &m);
        assert_eq!(a.id(), ProviderId::DeepSeek);
        let _ = a.stream(&req(vec![], false));
        let seen = m.seen.lock().unwrap();
        assert_eq!(seen[0].url, "https://api.deepseek.com/chat/completions");
        assert!(seen[0].headers.contains(&("Authorization".into(), format!("Bearer {KEY}"))));
    }

    #[test]
    fn key_never_in_debug_or_errors() {
        let m = Mock::status(401, vec![]);
        let a = adapter(Flavor::OpenAI, &m);
        assert!(!format!("{a:?}").contains(KEY));
        assert!(!format!("{:?}", Secret::new(KEY)).contains(KEY));
        let err = a.stream(&req(vec![], false)).err().unwrap();
        assert!(!format!("{err:?} {err}").contains(KEY));
        let seen = m.seen.lock().unwrap();
        assert!(!format!("{:?}", seen[0]).contains(KEY), "HttpRequest Debug leaks header");
        // body is built without the key
        assert!(!String::from_utf8_lossy(&seen[0].body).contains(KEY));
    }

    // ---- HTTP errors

    #[test]
    fn http_status_mapping_without_body_leak() {
        let cases: Vec<(u16, ProviderError)> = vec![
            (401, ProviderError::Auth),
            (403, ProviderError::Auth),
            (400, ProviderError::BadRequest("HTTP status 400".into())),
            (402, ProviderError::Other("payment required (HTTP 402)".into())),
            (503, ProviderError::Server { status: 503 }),
        ];
        for (status, want) in cases {
            let m = Mock::status(status, vec![]);
            let got = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false)).err().unwrap();
            assert_eq!(got, want);
            assert!(!format!("{got:?}").contains("must not leak"));
        }
    }

    #[test]
    fn rate_limit_reads_retry_after() {
        let m = Mock::status(429, vec![("retry-after", "7")]);
        let got = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false)).err().unwrap();
        assert_eq!(got, ProviderError::RateLimited { retry_after_secs: Some(7) });
        let m = Mock::status(429, vec![]);
        let got = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false)).err().unwrap();
        assert_eq!(got, ProviderError::RateLimited { retry_after_secs: None });
    }

    // ---- SSE

    fn delta(t: &str) -> String {
        format!("data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\n", serde_json::to_string(t).unwrap())
    }

    #[test]
    fn sse_basic_stream_with_done() {
        let s = format!("{}{}data: [DONE]\n\n", delta("Hel"), delta("lo"));
        let ev = collect(Mock::ok(vec![&s]));
        assert_eq!(ev, vec![Event::Delta { text: "Hel".into() }, Event::Delta { text: "lo".into() }, Event::Done]);
    }

    #[test]
    fn sse_chunks_split_mid_line_and_mid_utf8() {
        let s = format!("{}data: [DONE]\n\n", delta("שלום"));
        let bytes = s.as_bytes();
        // split inside the 2-byte Hebrew letters and inside the "data:" prefix
        for cut in 1..bytes.len() {
            let m = Arc::new(Mock {
                seen: Mutex::new(vec![]),
                status: 200,
                headers: vec![],
                chunks: vec![bytes[..cut].to_vec(), bytes[cut..].to_vec()],
            });
            let ev = collect(m);
            assert_eq!(ev, vec![Event::Delta { text: "שלום".into() }, Event::Done], "cut at {cut}");
        }
    }

    #[test]
    fn sse_byte_by_byte() {
        let s = format!("{}data: [DONE]\n\n", delta("a\u{1F600}b"));
        let m = Arc::new(Mock {
            seen: Mutex::new(vec![]),
            status: 200,
            headers: vec![],
            chunks: s.bytes().map(|b| vec![b]).collect(),
        });
        assert_eq!(collect(m), vec![Event::Delta { text: "a\u{1F600}b".into() }, Event::Done]);
    }

    #[test]
    fn sse_crlf_comments_and_unknown_fields() {
        let s = ": OPENROUTER PROCESSING\r\n\r\nevent: message\r\nid: 5\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\r\n\r\ndata:[DONE]\r\n\r\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Delta { text: "x".into() }, Event::Done]);
    }

    #[test]
    fn sse_ignores_empty_and_role_only_deltas() {
        let s = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\ndata: {\"choices\":[]}\n\ndata: [DONE]\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Done]);
    }

    #[test]
    fn sse_nothing_after_done() {
        let s = format!("data: [DONE]\n\n{}", delta("late"));
        assert_eq!(collect(Mock::ok(vec![&s])), vec![Event::Done]);
    }

    #[test]
    fn sse_error_frame_mapped_without_message() {
        let s = format!(
            "{}data: {{\"error\":{{\"code\":429,\"message\":\"echoes the user prompt\"}}}}\n\n{}",
            delta("a"),
            delta("never")
        );
        let ev = collect(Mock::ok(vec![&s]));
        assert_eq!(
            ev,
            vec![
                Event::Delta { text: "a".into() },
                Event::Error { error: ProviderError::RateLimited { retry_after_secs: None } }
            ]
        );
        assert!(!format!("{ev:?}").contains("echoes"));
    }

    #[test]
    fn sse_error_frame_with_string_code_and_no_code() {
        let ev = collect(Mock::ok(vec!["data: {\"error\":{\"code\":\"401\",\"message\":\"m\"}}\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Auth }]);
        let ev = collect(Mock::ok(vec!["data: {\"error\":{\"message\":\"m\"}}\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("provider error frame".into()) }]);
    }

    #[test]
    fn sse_malformed_json_is_error() {
        let ev = collect(Mock::ok(vec!["data: {not json\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("malformed stream chunk".into()) }]);
    }

    #[test]
    fn sse_eof_without_done_is_error_unless_finish_reason_seen() {
        let ev = collect(Mock::ok(vec![&delta("a")]));
        assert_eq!(
            ev,
            vec![
                Event::Delta { text: "a".into() },
                Event::Error { error: ProviderError::Network("stream ended early".into()) }
            ]
        );
        let s = "data: {\"choices\":[{\"delta\":{\"content\":\"a\"},\"finish_reason\":\"stop\"}]}\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Delta { text: "a".into() }, Event::Done]);
    }

    #[test]
    fn sse_last_event_without_trailing_blank_line() {
        let ev = collect(Mock::ok(vec!["data: [DONE]"]));
        assert_eq!(ev, vec![Event::Done]);
    }

    #[test]
    fn sse_read_error_is_network_error() {
        struct Bad;
        impl Read for Bad {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "secret detail"))
            }
        }
        let ev: Vec<Event> = SseEvents::new(Box::new(Bad)).collect();
        assert_eq!(ev.len(), 1);
        assert!(matches!(&ev[0], Event::Error { error: ProviderError::Network(s) } if !s.contains("secret")));
    }

    #[test]
    fn stream_is_lazy_and_stops_after_terminal_event() {
        let s = format!("{}data: [DONE]\n\n", delta("a"));
        let m = Mock::ok(vec![&s]);
        let mut it = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false)).unwrap();
        assert!(matches!(it.next(), Some(Event::Delta { .. })));
        assert_eq!(it.next(), Some(Event::Done));
        assert_eq!(it.next(), None);
        assert_eq!(it.next(), None);
    }

    // ---- review fixes (stage 1: written against the old code)

    /// Read that generates bytes on the fly: `head` once, then `fill` repeated until `limit` bytes.
    struct Gen {
        head: Vec<u8>,
        fill: Vec<u8>,
        limit: usize,
        sent: usize,
    }
    impl Gen {
        fn new(head: &str, fill: &str, limit: usize) -> Self {
            Gen { head: head.as_bytes().to_vec(), fill: fill.as_bytes().to_vec(), limit, sent: 0 }
        }
    }
    impl Read for Gen {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.sent >= self.limit {
                return Ok(0);
            }
            let mut n = 0;
            while n < out.len() && self.sent < self.limit {
                let b = if self.sent < self.head.len() {
                    self.head[self.sent]
                } else {
                    self.fill[(self.sent - self.head.len()) % self.fill.len()]
                };
                out[n] = b;
                n += 1;
                self.sent += 1;
            }
            Ok(n)
        }
    }

    fn run_gen(g: Gen, secs: u64) -> Option<Vec<Event>> {
        crate::testutil::within(secs, move || SseEvents::new(Box::new(g)).collect::<Vec<_>>())
    }

    #[test]
    fn giant_single_line_is_capped_fast() {
        // 8 MiB line, no newline for a long time (old code: 29 s CPU)
        let ev = run_gen(Gen::new("data: ", "a", 8 << 20), 5).expect("finished in 5 s");
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("stream line too large".into()) }]);
    }

    #[test]
    fn endless_line_without_newline_is_capped() {
        let ev = run_gen(Gen::new("data: ", "a", 200 << 20), 5).expect("finished in 5 s");
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("stream line too large".into()) }]);
    }

    #[test]
    fn event_made_of_many_data_lines_is_capped() {
        // 100 KiB lines, never a blank line: total data of one event grows without bound
        let line = format!("data: {}\n", "b".repeat(100_000));
        let ev = run_gen(Gen::new("", &line, 64 << 20), 10).expect("finished in 10 s");
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("stream event too large".into()) }]);
    }

    #[test]
    fn total_body_size_is_capped() {
        let one = "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n";
        let ev = run_gen(Gen::new("", one, 200 << 20), 20).expect("finished in 20 s");
        assert_eq!(ev.last(), Some(&Event::Error { error: ProviderError::Other("response too large".into()) }));
        assert!(ev.len() < 1_000_000, "too many events accepted: {}", ev.len());
    }

    #[test]
    fn field_name_must_equal_data_exactly() {
        let s = "database: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\ndata_x: [DONE]\n\nevent: data\n\nid: data: y\n\nretry: 5\n\ndata: [DONE]\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Done]);
    }

    #[test]
    fn data_field_variants_still_work() {
        // "data:x" (no space), "data: x" (one space stripped), bare "data" = empty, ignored
        let s = "data\n\ndata:{\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: [DONE]\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Delta { text: "a".into() }, Event::Done]);
    }

    fn json_200(body: &str) -> Arc<Mock> {
        Arc::new(Mock {
            seen: Mutex::new(vec![]),
            status: 200,
            headers: vec![("content-type".into(), "application/json; charset=utf-8".into())],
            chunks: vec![body.as_bytes().to_vec()],
        })
    }

    #[test]
    fn json_200_error_maps_to_real_class_without_message() {
        let cases: Vec<(&str, ProviderError)> = vec![
            ("{\"error\":{\"code\":402,\"message\":\"leak me\"}}", ProviderError::Other("payment required (HTTP 402)".into())),
            ("{\"error\":{\"code\":401,\"message\":\"leak me\"}}", ProviderError::Auth),
            ("{\"error\":{\"code\":\"429\",\"message\":\"leak me\"}}", ProviderError::RateLimited { retry_after_secs: None }),
            ("{\"error\":{\"code\":502,\"message\":\"leak me\"}}", ProviderError::Server { status: 502 }),
            ("{\"error\":{\"message\":\"leak me\"}}", ProviderError::Other("provider error frame".into())),
            ("{\"hello\":1}", ProviderError::Other("unexpected non-stream response".into())),
            ("<html>nope", ProviderError::Other("unexpected non-stream response".into())),
        ];
        for (body, want) in cases {
            let m = json_200(body);
            let got = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false)).err();
            assert_eq!(got.as_ref(), Some(&want), "body {body}");
            assert!(!format!("{got:?}").contains("leak me"));
        }
    }

    #[test]
    fn event_stream_content_type_is_still_parsed_as_sse() {
        let m = Arc::new(Mock {
            seen: Mutex::new(vec![]),
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            chunks: vec![b"data: [DONE]\n\n".to_vec()],
        });
        let ev: Vec<Event> = adapter(Flavor::OpenAI, &m).stream(&req(vec![], false)).unwrap().collect();
        assert_eq!(ev, vec![Event::Done]);
    }

    #[test]
    fn plain_http_url_is_rejected_outside_tests() {
        assert!(check_url("http://api.example.com/v1", false).is_err());
        assert!(check_url("HTTP://api.example.com/v1", false).is_err());
        assert!(check_url("https://api.example.com/v1", false).is_ok());
        assert!(check_url("http://127.0.0.1:1/v1", true).is_ok(), "tests may use local http");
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
        let a = OpenAiCompat::new(Flavor::OpenAI, Secret::new(KEY), t)
            .with_url(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .unwrap();
        let mut it = a.stream(&req(vec![], false)).unwrap();
        assert_eq!(it.next(), Some(Event::Delta { text: "hi".into() }));
        drop(it);
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)), Ok(true));
    }
}
