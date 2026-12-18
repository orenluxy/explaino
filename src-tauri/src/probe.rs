//! Test-only lifecycle probe. OFF in normal use; it exists so Windows CI can prove, on the real installed
//! build, facts that were only read in code (pages call `ui_ready`, the health rule fires, the tray and
//! the hotkeys come up, a quit reaches `RunEvent::Exit`).
//!
//! Gate: the process environment variable [`ENV_PROBE_FILE`], read ONCE at launch. Unset or empty: no
//! file is opened, no thread starts, and [`emit`] is one atomic load. A page cannot set an environment
//! variable of the host process, and no command, event or capability reaches this module.
//!
//! Output: one JSON line per fact, appended to that file: `{"t_ms":<ms since launch>,"ev":"<name>", ...}`.
//! Values are booleans, numbers and short tokens (`[a-z0-9_.-]`, at most 40 characters); anything else is
//! written as `"?"`. So no screen text, no setting and no secret can reach the file by accident.
//!
//! Requests (Windows host only, see `host.rs`): while the probe is on, a watcher polls `<file>.req` and runs
//! the one word in it ([`Request`]), then deletes the file. That is how CI asks for a quit without a click.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

/// Name of the environment variable that turns the probe on. Its value is the output file path.
pub const ENV_PROBE_FILE: &str = "APPSMOKE_PROBE_FILE";

/// One value of one fact.
#[derive(Debug, Clone, Copy)]
pub enum V<'a> {
    B(bool),
    N(u64),
    /// A short token. Anything outside `[a-z0-9_.-]` (or longer than 40) is written as `"?"`.
    S(&'a str),
}

/// What a request file can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Same event as the tray "Quit" item (`TrayAction::Quit` into appcore, then `Host::quit`).
    Quit,
    /// Show the preview window, then close it the way Alt+F4 does (`CloseRequested`), then report if it is hidden.
    PreviewClose,
}

/// The one word of a request file. Anything else is no request.
pub fn parse_request(text: &str) -> Option<Request> {
    match text.trim() {
        "quit" => Some(Request::Quit),
        "preview_close" => Some(Request::PreviewClose),
        _ => None,
    }
}

fn token(s: &str) -> String {
    let ok = !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-'));
    if ok { s.to_string() } else { "?".to_string() }
}

/// The writer. Public so the tests can use a private file; the app uses the global one ([`init`], [`emit`]).
pub struct Probe {
    path: PathBuf,
    start: Instant,
}

impl Probe {
    /// `None` when the variable is unset or empty.
    pub fn from_env_value(value: Option<std::ffi::OsString>) -> Option<Probe> {
        let v = value.filter(|v| !v.is_empty())?;
        Some(Probe { path: PathBuf::from(v), start: Instant::now() })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The request file that belongs to this probe file.
    pub fn request_path(&self) -> PathBuf {
        let mut s = self.path.clone().into_os_string();
        s.push(".req");
        PathBuf::from(s)
    }

    /// The JSON line (no newline).
    pub fn line(&self, ev: &str, fields: &[(&str, V<'_>)]) -> String {
        let mut m = serde_json::Map::new();
        m.insert("t_ms".into(), (self.start.elapsed().as_millis() as u64).into());
        m.insert("ev".into(), token(ev).into());
        for (k, v) in fields {
            let val: serde_json::Value = match v {
                V::B(b) => (*b).into(),
                V::N(n) => (*n).into(),
                V::S(s) => token(s).into(),
            };
            m.insert(token(k), val);
        }
        serde_json::Value::Object(m).to_string()
    }

    /// Append one line. Open, write, close each time: a kill or an exit right after loses nothing.
    pub fn write(&self, ev: &str, fields: &[(&str, V<'_>)]) -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.path)?;
        writeln!(f, "{}", self.line(ev, fields))
    }
}

static GLOBAL: OnceLock<Option<Probe>> = OnceLock::new();

/// Read the environment once, at launch (first thing in `run`). Later calls change nothing.
pub fn init() {
    let _ = GLOBAL.get_or_init(|| Probe::from_env_value(std::env::var_os(ENV_PROBE_FILE)));
}

/// The probe when it is on.
pub fn active() -> Option<&'static Probe> {
    GLOBAL.get().and_then(|p| p.as_ref())
}

/// Record one fact. A no-op when the probe is off; a write error is ignored (a probe never breaks the app).
pub fn emit(ev: &str, fields: &[(&str, V<'_>)]) {
    if let Some(p) = active() {
        let _ = p.write(ev, fields);
    }
}

/// Fields of the `key_check` fact: `provider` (wire name), `status` (HTTP status, 0 = no answer, e.g. a
/// network failure or a check refused before any request) and `class` (`ok` or the `KeyTestError` code).
pub fn key_check_fields(
    provider: contracts::ProviderId,
    status: Option<u16>,
    result: &appcore::wire::KeyTestResult,
) -> [(&'static str, V<'static>); 3] {
    let name = match provider {
        contracts::ProviderId::Anthropic => "anthropic",
        contracts::ProviderId::OpenAI => "openai",
        contracts::ProviderId::Google => "google",
        contracts::ProviderId::DeepSeek => "deepseek",
        contracts::ProviderId::OpenRouter => "openrouter",
        contracts::ProviderId::ChatGptSignIn => "chatgpt_sign_in",
    };
    let class = match (result.ok, result.error) {
        (true, _) => "ok",
        (false, Some(e)) => e.code(),
        (false, None) => "other",
    };
    [("provider", V::S(name)), ("status", V::N(u64::from(status.unwrap_or(0)))), ("class", V::S(class))]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_check_line_has_provider_status_class_and_nothing_else() {
        use appcore::wire::{KeyTestError, KeyTestResult};
        let d = tempfile::tempdir().expect("tmp");
        let p = Probe::from_env_value(Some(d.path().join("p.jsonl").into_os_string())).expect("on");
        let f = key_check_fields(contracts::ProviderId::Anthropic, Some(404), &KeyTestResult::fail(KeyTestError::ModelUnavailable));
        p.write("key_check", &f).expect("write");
        let f = key_check_fields(contracts::ProviderId::OpenRouter, None, &KeyTestResult::ok());
        p.write("key_check", &f).expect("write");
        let text = std::fs::read_to_string(p.path()).expect("read");
        let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).expect("json")).collect();
        assert_eq!(lines[0]["provider"], "anthropic");
        assert_eq!(lines[0]["status"], 404);
        assert_eq!(lines[0]["class"], "model_unavailable");
        assert_eq!(lines[1]["class"], "ok");
        assert_eq!(lines[1]["status"], 0);
        assert_eq!(lines[0].as_object().expect("obj").len(), 5, "t_ms, ev, provider, status, class only");
    }

    #[test]
    fn off_when_the_variable_is_unset_or_empty() {
        assert!(Probe::from_env_value(None).is_none());
        assert!(Probe::from_env_value(Some("".into())).is_none());
    }

    #[test]
    fn the_global_probe_is_off_in_the_test_process() {
        // The unit-test process does not set the variable: init must leave the probe off and emit must do nothing.
        assert!(std::env::var_os(ENV_PROBE_FILE).is_none());
        init();
        assert!(active().is_none());
        emit("launch", &[("version", V::S("1.0.0"))]);
    }

    #[test]
    fn writes_one_json_line_per_fact_in_order() {
        let d = tempfile::tempdir().expect("tmp");
        let p = Probe::from_env_value(Some(d.path().join("p.jsonl").into_os_string())).expect("on");
        p.write("launch", &[("version", V::S("1.2.3")), ("pid", V::N(42))]).expect("write");
        p.write("ui_ready", &[("label", V::S("settings")), ("ok", V::B(true))]).expect("write");
        let text = std::fs::read_to_string(p.path()).expect("read");
        let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).expect("json")).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["ev"], "launch");
        assert_eq!(lines[0]["version"], "1.2.3");
        assert_eq!(lines[0]["pid"], 42);
        assert_eq!(lines[1]["ev"], "ui_ready");
        assert_eq!(lines[1]["label"], "settings");
        assert_eq!(lines[1]["ok"], true);
        assert!(lines[1]["t_ms"].is_u64());
    }

    #[test]
    fn free_text_never_reaches_the_file() {
        let d = tempfile::tempdir().expect("tmp");
        let p = Probe::from_env_value(Some(d.path().join("p.jsonl").into_os_string())).expect("on");
        // A sentence, a path, a secret-looking value, a very long token, Hebrew: all become "?".
        for bad in ["hello world", "C:\\Users\\x", "sk-ABCDEF", &"a".repeat(41), "שלום", ""] {
            p.write("x", &[("v", V::S(bad))]).expect("write");
        }
        let text = std::fs::read_to_string(p.path()).expect("read");
        assert_eq!(text.lines().count(), 6);
        for l in text.lines() {
            let v: serde_json::Value = serde_json::from_str(l).expect("json");
            assert_eq!(v["v"], "?", "{l}");
        }
        assert!(!text.contains("hello") && !text.contains("Users") && !text.contains("ABCDEF") && !text.contains("שלום"));
    }

    #[test]
    fn the_request_file_sits_beside_the_probe_file_and_knows_two_words() {
        let p = Probe::from_env_value(Some("/x/p.jsonl".into())).expect("on");
        assert_eq!(p.request_path(), PathBuf::from("/x/p.jsonl.req"));
        assert_eq!(parse_request("quit\r\n"), Some(Request::Quit));
        assert_eq!(parse_request(" preview_close "), Some(Request::PreviewClose));
        assert_eq!(parse_request("rm -rf"), None);
        assert_eq!(parse_request(""), None);
    }
}
