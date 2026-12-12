// Owner: T4
//! Google Gemini `generateContent` adapter (streaming over SSE).
//!
//! Privacy (PLAN 6): no per-request flag exists. The paid vs FREE tier warning is shown by the
//! privacy profile (S3) before the key is chosen; this adapter cannot tell the tiers apart.
//! The Files API is never used (it keeps uploads 48 h on Google): files go inline only.
//!
//! The key travels ONLY in the `x-goog-api-key` header, never in the URL query.
//!
//! UNVERIFIED (from memory, S3 / T17 re-verify):
//! - endpoint shape `/v1beta/models/{model}:streamGenerateContent?alt=sse`;
//! - finish reason names, and the error `details[].reason == "API_KEY_INVALID"` that Google
//!   returns with HTTP 400 for a bad key (mapped to `Auth`);
//! - attachments-before-text order (a documented quality tip for a single image);
//! - inline limit: PLAN 20.6 says the sources conflict (20 MB vs 50 MB); 20 MiB is enforced here.
//!
//! The SSE framing is [`crate::anthropic::SseFrames`] (see the duplication note there).

use std::collections::VecDeque;
use std::fmt;
use std::io::Read;
use std::sync::Arc;

use base64::Engine as _;
use contracts::{Attachment, AttachmentKind, Event, ProviderError, ProviderId, Role};
use serde_json::{json, Value};

use crate::anthropic::SseFrames;
use crate::openai_compat::{check_url, map_http_status};
use crate::{ChatRequest, EventStream, HttpRequest, HttpTransport, Provider, Secret};

pub const DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
/// Whole inline request cap (PLAN 20.6: treat 20 MB as the inline limit).
pub const MAX_REQUEST_BYTES: usize = 20 << 20;

pub struct Gemini {
    base: String,
    key: Secret,
    transport: Arc<dyn HttpTransport>,
}

impl fmt::Debug for Gemini {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gemini").field("base", &self.base).field("key", &self.key).finish()
    }
}

impl Gemini {
    pub fn new(key: Secret, transport: Arc<dyn HttpTransport>) -> Self {
        Self { base: DEFAULT_BASE.to_string(), key, transport }
    }

    /// Override the API base (no trailing path). Plain `http://` is refused outside unit tests.
    pub fn with_base_url(mut self, base: impl Into<String>) -> Result<Self, ProviderError> {
        let base = base.into();
        check_url(&base, cfg!(test))?;
        self.base = base.trim_end_matches('/').to_string();
        Ok(self)
    }

    /// Request URL for a model. The model id is restricted to a safe character set so it
    /// cannot alter the path or add a query. The URL never contains the key.
    pub fn request_url(&self, model: &str) -> Result<String, ProviderError> {
        let id = model.strip_prefix("models/").unwrap_or(model);
        let ok = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !ok {
            return Err(ProviderError::BadRequest("invalid model id".into()));
        }
        Ok(format!("{}/models/{}:streamGenerateContent?alt=sse", self.base, id))
    }

    /// Build the JSON request body. Pure: no network.
    pub fn build_body(&self, req: &ChatRequest) -> Result<Value, ProviderError> {
        let last_user = req.turns.iter().rposition(|t| t.role == Role::User);
        if !req.attachments.is_empty() && last_user.is_none() {
            return Err(ProviderError::BadRequest("attachments need a user turn".into()));
        }
        let mut contents = Vec::new();
        for (i, t) in req.turns.iter().enumerate() {
            let role = if t.role == Role::User { "user" } else { "model" };
            let mut parts = Vec::new();
            if Some(i) == last_user {
                for a in &req.attachments {
                    parts.push(attachment_part(a)?);
                }
            }
            if !t.text.is_empty() || parts.is_empty() {
                parts.push(json!({"text": t.text}));
            }
            contents.push(json!({"role": role, "parts": parts}));
        }
        let mut body = json!({
            "contents": contents,
            "generationConfig": {"maxOutputTokens": req.max_tokens},
        });
        if !req.system.is_empty() {
            body["system_instruction"] = json!({"parts": [{"text": req.system}]});
        }
        Ok(body)
    }
}

fn attachment_part(a: &Attachment) -> Result<Value, ProviderError> {
    let mime = match a.kind {
        AttachmentKind::Image => {
            if !a.mime.starts_with("image/") {
                return Err(ProviderError::BadRequest("image attachment with non-image mime".into()));
            }
            a.mime.as_str()
        }
        AttachmentKind::Pdf => "application/pdf",
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&a.bytes);
    Ok(json!({"inline_data": {"mime_type": mime, "data": b64}}))
}

impl Provider for Gemini {
    fn id(&self) -> ProviderId {
        ProviderId::Google
    }

    fn stream(&self, req: &ChatRequest) -> Result<EventStream, ProviderError> {
        let url = self.request_url(&req.model)?;
        let body = serde_json::to_vec(&self.build_body(req)?)
            .map_err(|_| ProviderError::Other("body encode failed".into()))?;
        if body.len() > MAX_REQUEST_BYTES {
            return Err(ProviderError::BadRequest("request too large for inline upload".into()));
        }
        let http_req = HttpRequest {
            url,
            headers: vec![
                ("x-goog-api-key".into(), self.key.expose().to_string()),
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "text/event-stream".into()),
            ],
            body,
        };
        let resp = self.transport.post(http_req)?;
        if !(200..300).contains(&resp.status) {
            if resp.status == 400 && is_invalid_key(resp.body) {
                return Err(ProviderError::Auth);
            }
            let ra = resp.headers.iter().find(|(k, _)| k == "retry-after").map(|(_, v)| v.as_str());
            return Err(map_http_status(resp.status, ra));
        }
        let ct = resp.headers.iter().find(|(k, _)| k == "content-type").map(|(_, v)| v.to_ascii_lowercase());
        if let Some(ct) = &ct {
            if ct.contains("json") && !ct.starts_with("text/event-stream") {
                return Err(error_from_json_body(resp.body));
            }
        }
        Ok(Box::new(GeminiEvents { frames: SseFrames::new(resp.body), queue: VecDeque::new(), done: false }))
    }
}

fn read_bounded(mut body: Box<dyn Read + Send>) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = (&mut body).take(64 << 10).read_to_end(&mut buf);
    buf
}

/// HTTP 400 with `error.details[].reason == "API_KEY_INVALID"` is a bad key, not a bad request.
/// Only that fixed reason string is read; nothing from the body is kept or echoed.
fn is_invalid_key(body: Box<dyn Read + Send>) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(&read_bounded(body)) else { return false };
    v.get("error")
        .and_then(|e| e.get("details"))
        .and_then(|d| d.as_array())
        .map(|d| d.iter().any(|x| x.get("reason").and_then(|r| r.as_str()) == Some("API_KEY_INVALID")))
        .unwrap_or(false)
}

/// Error class from an `error` object. Reads the numeric `code` only; the message is dropped.
fn error_from_value(v: &Value) -> ProviderError {
    let code = v.get("error").and_then(|e| e.get("code")).and_then(|c| c.as_u64());
    match code {
        Some(c) if (400..=599).contains(&c) => map_http_status(c as u16, None),
        _ => ProviderError::Other("provider error frame".into()),
    }
}

fn error_from_json_body(body: Box<dyn Read + Send>) -> ProviderError {
    match serde_json::from_slice::<Value>(&read_bounded(body)) {
        Ok(v) if v.get("error").is_some() => error_from_value(&v),
        _ => ProviderError::Other("unexpected non-stream response".into()),
    }
}

// ------------------------------------------------------------------ stream

struct GeminiEvents {
    frames: SseFrames,
    queue: VecDeque<Event>,
    done: bool,
}

impl GeminiEvents {
    fn fail(&mut self, e: ProviderError) {
        self.queue.push_back(Event::Error { error: e });
        self.done = true;
    }

    fn handle(&mut self, v: &Value) {
        if v.get("error").is_some() {
            self.fail(error_from_value(v));
            return;
        }
        let cand = v.get("candidates").and_then(|c| c.get(0));
        let Some(cand) = cand else {
            // No candidates: a blocked prompt carries promptFeedback.blockReason. Reason text is not copied.
            if v.get("promptFeedback").and_then(|p| p.get("blockReason")).is_some() {
                self.fail(ProviderError::Other("prompt blocked by provider".into()));
            }
            return;
        };
        let mut text = String::new();
        if let Some(parts) = cand.get("content").and_then(|c| c.get("parts")).and_then(|p| p.as_array()) {
            for p in parts {
                // Thought summaries are not answer text.
                if p.get("thought").and_then(|t| t.as_bool()) == Some(true) {
                    continue;
                }
                if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                    text.push_str(t);
                }
            }
        }
        if !text.is_empty() {
            self.queue.push_back(Event::Delta { text });
        }
        if let Some(reason) = cand.get("finishReason").and_then(|r| r.as_str()) {
            match reason {
                "STOP" | "MAX_TOKENS" => {
                    self.queue.push_back(Event::Done);
                    self.done = true;
                }
                _ => self.fail(ProviderError::Other("response stopped by provider".into())),
            }
        }
    }
}

impl Iterator for GeminiEvents {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(ev) = self.queue.pop_front() {
                return Some(ev);
            }
            if self.done {
                return None;
            }
            match self.frames.next_frame() {
                Err(e) => self.fail(e),
                Ok(None) => self.fail(ProviderError::Network("stream ended early".into())),
                Ok(Some(f)) => match serde_json::from_str::<Value>(&f.data) {
                    Ok(v) => self.handle(&v),
                    Err(_) => self.fail(ProviderError::Other("malformed stream chunk".into())),
                },
            }
        }
    }
}

// ---------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anthropic::test_support::*;
    use crate::RequestFlags;
    use contracts::{AttachmentOrigin, Stage, Turn};

    const KEY: &str = "AIza-SECRET-KEY-12345";

    fn adapter(mock: &Arc<Mock>) -> Gemini {
        Gemini::new(Secret::new(KEY), mock.clone())
    }

    fn req(attachments: Vec<Attachment>) -> ChatRequest {
        ChatRequest {
            model: "gemini-test".into(),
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

    fn chunk(t: &str) -> String {
        format!(
            "data: {{\"candidates\":[{{\"content\":{{\"role\":\"model\",\"parts\":[{{\"text\":{}}}]}}}}],\"usageMetadata\":{{\"promptTokenCount\":3}}}}\r\n\r\n",
            serde_json::to_string(t).unwrap()
        )
    }
    fn last(t: &str, reason: &str) -> String {
        format!(
            "data: {{\"candidates\":[{{\"content\":{{\"role\":\"model\",\"parts\":[{{\"text\":{}}}]}},\"finishReason\":\"{reason}\"}}]}}\r\n\r\n",
            serde_json::to_string(t).unwrap()
        )
    }

    // ---- golden request

    #[test]
    fn golden_text_body() {
        let m = Mock::ok(vec![]);
        let _ = adapter(&m).stream(&req(vec![]));
        assert_eq!(
            m.last_body(),
            json!({
                "contents": [{"role": "user", "parts": [{"text": "what is this"}]}],
                "generationConfig": {"maxOutputTokens": 300},
                "system_instruction": {"parts": [{"text": "sys"}]}
            })
        );
    }

    #[test]
    fn empty_system_is_omitted() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![]);
        r.system.clear();
        let _ = adapter(&m).stream(&r);
        assert!(m.last_body().get("system_instruction").is_none());
    }

    #[test]
    fn golden_url_headers_and_key_never_in_url() {
        let m = Mock::ok(vec![]);
        let a = adapter(&m);
        assert_eq!(a.id(), ProviderId::Google);
        let _ = a.stream(&req(vec![]));
        let seen = m.seen.lock().unwrap();
        assert_eq!(
            seen[0].url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:streamGenerateContent?alt=sse"
        );
        assert!(!seen[0].url.contains(KEY) && !seen[0].url.to_lowercase().contains("key"), "key in URL: {}", seen[0].url);
        assert_eq!(
            seen[0].headers,
            vec![
                ("x-goog-api-key".to_string(), KEY.to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "text/event-stream".to_string()),
            ]
        );
        assert!(!String::from_utf8_lossy(&seen[0].body).contains(KEY));
    }

    #[test]
    fn model_id_cannot_alter_the_url() {
        let m = Mock::ok(vec![]);
        let a = adapter(&m);
        assert_eq!(
            a.request_url("models/gemini-2.5-flash").unwrap(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        for bad in ["", "a/b", "a?key=x", "a:b", "a b", "../x", "a#b", "models/"] {
            let mut r = req(vec![]);
            r.model = bad.into();
            assert!(matches!(a.stream(&r), Err(ProviderError::BadRequest(_))), "{bad:?}");
        }
        assert!(m.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn golden_image_and_pdf_inline_data() {
        let m = Mock::ok(vec![]);
        let _ = adapter(&m).stream(&req(vec![png(), pdf()]));
        assert_eq!(
            m.last_body()["contents"],
            json!([{
                "role": "user",
                "parts": [
                    {"inline_data": {"mime_type": "image/png", "data": "AQID"}},
                    {"inline_data": {"mime_type": "application/pdf", "data": "JVBERi0x"}},
                    {"text": "what is this"}
                ]
            }])
        );
        // inline only: no Files API references
        let s = m.last_body().to_string();
        assert!(!s.contains("file_data") && !s.contains("fileUri") && !s.contains("file_uri"), "{s}");
    }

    #[test]
    fn attachments_only_on_last_user_turn_and_model_role() {
        let m = Mock::ok(vec![]);
        let mut r = req(vec![png()]);
        r.turns = vec![
            Turn { role: Role::User, stage: Stage::One, text: "q1".into() },
            Turn { role: Role::Assistant, stage: Stage::One, text: "a1".into() },
            Turn { role: Role::User, stage: Stage::More, text: "more".into() },
        ];
        let _ = adapter(&m).stream(&r);
        let b = m.last_body();
        assert_eq!(b["contents"][0], json!({"role": "user", "parts": [{"text": "q1"}]}));
        assert_eq!(b["contents"][1], json!({"role": "model", "parts": [{"text": "a1"}]}));
        assert!(b["contents"][2]["parts"][0].get("inline_data").is_some());
        assert_eq!(b["contents"][2]["parts"][1], json!({"text": "more"}));
        assert_eq!(b.to_string().matches("inline_data").count(), 1);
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
    fn size_and_mime_guards_refuse_before_sending() {
        let m = Mock::ok(vec![]);
        let big = Attachment::new(AttachmentKind::Pdf, "application/pdf", AttachmentOrigin::File, vec![0; 16 << 20]);
        assert!(matches!(adapter(&m).stream(&req(vec![big])), Err(ProviderError::BadRequest(_))));
        let bad = Attachment::new(AttachmentKind::Image, "application/pdf", AttachmentOrigin::File, vec![1]);
        assert!(matches!(adapter(&m).stream(&req(vec![bad])), Err(ProviderError::BadRequest(_))));
        assert!(m.seen.lock().unwrap().is_empty());
    }

    // ---- secrets and errors

    #[test]
    fn key_never_in_debug_or_errors() {
        let m = Mock::with(403, vec![], "{\"error\":{\"message\":\"body that must not leak\"}}");
        let a = adapter(&m);
        assert!(!format!("{a:?}").contains(KEY));
        let err = a.stream(&req(vec![])).err().unwrap();
        assert_eq!(err, ProviderError::Auth);
        assert!(!format!("{err:?} {err}").contains(KEY));
        assert!(!format!("{:?}", m.seen.lock().unwrap()[0]).contains(KEY));
    }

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
    fn bad_key_400_maps_to_auth() {
        let body = "{\"error\":{\"code\":400,\"message\":\"leak me\",\"status\":\"INVALID_ARGUMENT\",\"details\":[{\"@type\":\"x\",\"reason\":\"API_KEY_INVALID\"}]}}";
        let m = Mock::with(400, vec![], body);
        assert_eq!(adapter(&m).stream(&req(vec![])).err(), Some(ProviderError::Auth));
        let m = Mock::with(400, vec![], "{\"error\":{\"details\":[{\"reason\":\"OTHER\"}]}}");
        assert_eq!(
            adapter(&m).stream(&req(vec![])).err(),
            Some(ProviderError::BadRequest("HTTP status 400".into()))
        );
    }

    #[test]
    fn json_200_error_is_classified_without_message() {
        let m = Mock::with(200, vec![("content-type", "application/json")], "{\"error\":{\"code\":429,\"message\":\"leak me\"}}");
        assert_eq!(
            adapter(&m).stream(&req(vec![])).err(),
            Some(ProviderError::RateLimited { retry_after_secs: None })
        );
        let m = Mock::with(200, vec![("content-type", "application/json")], "[]");
        assert_eq!(
            adapter(&m).stream(&req(vec![])).err(),
            Some(ProviderError::Other("unexpected non-stream response".into()))
        );
    }

    // ---- SSE

    #[test]
    fn sse_basic_stream_ends_at_finish_reason() {
        let s = format!("{}{}{}", chunk("Hel"), last("lo", "STOP"), chunk("late"));
        assert_eq!(
            collect(Mock::ok(vec![&s])),
            vec![Event::Delta { text: "Hel".into() }, Event::Delta { text: "lo".into() }, Event::Done]
        );
    }

    #[test]
    fn sse_chunks_split_everywhere() {
        let s = format!("{}{}", chunk("שלום"), last("!", "STOP"));
        let want = vec![Event::Delta { text: "שלום".into() }, Event::Delta { text: "!".into() }, Event::Done];
        let bytes = s.as_bytes();
        for cut in 1..bytes.len() {
            let m = Mock::raw(vec![bytes[..cut].to_vec(), bytes[cut..].to_vec()]);
            assert_eq!(collect(m), want, "cut at {cut}");
        }
        assert_eq!(collect(Mock::raw(bytes.iter().map(|b| vec![*b]).collect())), want);
    }

    #[test]
    fn sse_lf_only_and_comments() {
        let s = format!(": hi\n\n{}", last("x", "STOP")).replace("\r\n", "\n");
        assert_eq!(collect(Mock::ok(vec![&s])), vec![Event::Delta { text: "x".into() }, Event::Done]);
    }

    #[test]
    fn sse_joins_parts_and_skips_thoughts() {
        let s = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"plan\",\"thought\":true},{\"text\":\"a\"},{\"text\":\"b\"}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Delta { text: "ab".into() }, Event::Done]);
    }

    #[test]
    fn sse_finish_chunk_without_text_is_done() {
        let s = "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"usageMetadata\":{}}\n\n";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Done]);
    }

    #[test]
    fn sse_error_frame_mapped_without_message_text() {
        for (code, want) in [
            (429, ProviderError::RateLimited { retry_after_secs: None }),
            (401, ProviderError::Auth),
            (503, ProviderError::Server { status: 503 }),
        ] {
            let s = format!(
                "{}data: {{\"error\":{{\"code\":{code},\"message\":\"echoes the user prompt\",\"status\":\"X\"}}}}\n\n{}",
                chunk("a"),
                chunk("never")
            );
            let ev = collect(Mock::ok(vec![&s]));
            assert_eq!(ev, vec![Event::Delta { text: "a".into() }, Event::Error { error: want }]);
            assert!(!format!("{ev:?}").contains("echoes"));
        }
        let ev = collect(Mock::ok(vec!["data: {\"error\":{\"message\":\"m\"}}\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("provider error frame".into()) }]);
    }

    #[test]
    fn sse_blocked_prompt_and_filtered_answer_are_errors() {
        let ev = collect(Mock::ok(vec!["data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("prompt blocked by provider".into()) }]);
        let s = format!("{}{}", chunk("a"), last("", "SAFETY"));
        assert_eq!(
            collect(Mock::ok(vec![&s])),
            vec![
                Event::Delta { text: "a".into() },
                Event::Error { error: ProviderError::Other("response stopped by provider".into()) }
            ]
        );
    }

    #[test]
    fn sse_malformed_json_is_error() {
        let ev = collect(Mock::ok(vec!["data: {not json\n\n"]));
        assert_eq!(ev, vec![Event::Error { error: ProviderError::Other("malformed stream chunk".into()) }]);
    }

    #[test]
    fn sse_eof_without_finish_reason_is_error() {
        assert_eq!(
            collect(Mock::ok(vec![&chunk("a")])),
            vec![
                Event::Delta { text: "a".into() },
                Event::Error { error: ProviderError::Network("stream ended early".into()) }
            ]
        );
    }

    #[test]
    fn sse_last_event_without_trailing_blank_line() {
        let s = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"z\"}]},\"finishReason\":\"STOP\"}]}";
        assert_eq!(collect(Mock::ok(vec![s])), vec![Event::Delta { text: "z".into() }, Event::Done]);
    }

    #[test]
    fn stream_is_lazy_and_stops_after_terminal_event() {
        let m = Mock::ok(vec![&last("a", "STOP")]);
        let mut it = adapter(&m).stream(&req(vec![])).unwrap();
        assert!(matches!(it.next(), Some(Event::Delta { .. })));
        assert_eq!(it.next(), Some(Event::Done));
        assert_eq!(it.next(), None);
        assert_eq!(it.next(), None);
    }

    #[test]
    fn caps_apply_to_gemini_streams() {
        let run = |g: Gen| {
            crate::testutil::within(10, move || {
                GeminiEvents { frames: SseFrames::new(Box::new(g)), queue: VecDeque::new(), done: false }
                    .collect::<Vec<_>>()
            })
            .expect("finished")
        };
        assert_eq!(
            run(Gen::new("data: ", "a", 8 << 20)),
            vec![Event::Error { error: ProviderError::Other("stream line too large".into()) }]
        );
        let one = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"x\"}]}}]}\n\n";
        let ev = run(Gen::new("", one, 200 << 20));
        assert_eq!(ev.last(), Some(&Event::Error { error: ProviderError::Other("response too large".into()) }));
    }

    #[test]
    fn plain_http_base_is_rejected_outside_tests() {
        assert!(check_url("http://example.com", false).is_err());
        assert!(check_url(DEFAULT_BASE, false).is_ok());
        let m = Mock::ok(vec![]);
        assert!(Gemini::new(Secret::new(KEY), m).with_base_url("ftp://x").is_err());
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
                let _ = s.write_all(chunk("hi").as_bytes());
                let _ = s.flush();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut b = [0u8; 8];
                let _ = tx.send(matches!(Read::read(&mut s, &mut b), Ok(0) | Err(_)));
            }
        });
        let t = Arc::new(crate::UreqTransport::for_tests(crate::Timeouts::default()));
        let a = Gemini::new(Secret::new(KEY), t).with_base_url(format!("http://127.0.0.1:{port}/v1beta")).unwrap();
        let mut it = a.stream(&req(vec![])).unwrap();
        assert_eq!(it.next(), Some(Event::Delta { text: "hi".into() }));
        drop(it);
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)), Ok(true));
    }
}
