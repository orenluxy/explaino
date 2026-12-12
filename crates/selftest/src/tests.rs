use std::sync::Arc;

use contracts::ProviderId;
use secrets::{MemorySecretStore, SecretError, SecretKey, SecretStore, SecretString};

use crate::*;

fn fake(name: &'static str, o: Outcome) -> Box<dyn Probe> {
    Box::new(FakeProbe { name, outcome: Some(o) })
}

fn env_of(make: impl Fn() -> Vec<Box<dyn Probe>> + Send + Sync + 'static) -> FakeEnv {
    FakeEnv { make: Box::new(make) }
}

// ------------------------------------------------------------------ format

#[test]
fn text_format_is_stable() {
    let env = env_of(|| {
        vec![
            fake("hotkey", Outcome::ok("registered")),
            fake("uia", Outcome::fail("no element")),
            fake("capture", Outcome::unknown("not wired")),
        ]
    });
    let text = run(&env).to_text();
    assert_eq!(
        text,
        "self-test report v1\n\
         hotkey: ok - registered\n\
         uia: fail - no element\n\
         capture: unknown - not wired\n\
         summary: 1 ok, 1 fail, 1 unknown\n"
    );
}

#[test]
fn every_probe_line_has_the_documented_shape() {
    let env = env_of(|| vec![fake("a", Outcome::ok("x")), fake("b", Outcome::unknown("y"))]);
    for line in run(&env).to_text().lines().skip(1).take(2) {
        let (name, rest) = line.split_once(": ").unwrap();
        assert!(name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
        assert!(rest.starts_with("ok - ") || rest.starts_with("fail - ") || rest.starts_with("unknown - "));
    }
}

#[test]
fn empty_environment_still_gives_header_and_summary() {
    let text = run(&env_of(Vec::new)).to_text();
    assert_eq!(text, "self-test report v1\nsummary: 0 ok, 0 fail, 0 unknown\n");
}

#[test]
fn empty_detail_gets_a_placeholder() {
    let text = run(&env_of(|| vec![fake("a", Outcome::ok("  "))])).to_text();
    assert!(text.contains("a: ok - no detail\n"));
}

#[test]
fn a_detail_cannot_forge_extra_lines() {
    let text = run(&env_of(|| vec![fake("a", Outcome::fail("bad\nhotkey: ok - forged\r\nsummary: 9 ok"))])).to_text();
    assert_eq!(text.lines().count(), 3, "{text}");
    assert!(!text.lines().any(|l| l.starts_with("hotkey:")));
}

#[test]
fn a_hostile_probe_name_is_sanitised() {
    let r = Report::from_results(vec![ProbeResult { name: "Bad Name: ok -".into(), status: Status::Ok, detail: "x".into() }]);
    assert_eq!(r.results()[0].name, "bad_name__ok__");
}

#[test]
fn long_detail_is_cut() {
    let long = "word ".repeat(200);
    let text = run(&env_of(move || vec![fake("a", Outcome::ok(long.clone()))])).to_text();
    let line = text.lines().nth(1).unwrap();
    assert!(line.chars().count() < 330, "{}", line.chars().count());
    assert!(line.ends_with("..."));
}

#[test]
fn dto_carries_text_results_and_summary() {
    let dto = run(&env_of(|| vec![fake("a", Outcome::ok("x")), fake("b", Outcome::fail("y"))])).to_dto();
    assert_eq!(dto.summary, Summary { ok: 1, fail: 1, unknown: 0 });
    assert_eq!(dto.results.len(), 2);
    assert!(dto.text.contains("summary: 1 ok, 1 fail, 0 unknown"));
    let json = serde_json::to_value(&dto).unwrap();
    assert_eq!(json["results"][1]["status"], "fail");
    assert_eq!(json["summary"]["unknown"], 0);
}

// ------------------------------------------------------------------ failure handling

#[test]
fn a_panicking_probe_does_not_abort_the_report() {
    let env = env_of(|| {
        vec![
            fake("first", Outcome::ok("fine")),
            Box::new(FakeProbe { name: "boom", outcome: None }),
            fake("last", Outcome::ok("fine")),
        ]
    });
    let report = run(&env);
    let r = report.results();
    assert_eq!(r.len(), 3);
    assert_eq!(r[1].name, "boom");
    assert_eq!(r[1].status, Status::Unknown, "a crashed probe is unknown, never ok");
    assert!(r[1].detail.contains("crashed"));
    assert_eq!(r[2].status, Status::Ok);
}

#[test]
fn panic_text_is_not_copied_into_the_report() {
    struct Leaky;
    impl Probe for Leaky {
        fn name(&self) -> &'static str {
            "leaky"
        }
        fn run(&self) -> Outcome {
            panic!("window title: Secret Plans.docx")
        }
    }
    let text = run(&env_of(|| vec![Box::new(Leaky)])).to_text();
    assert!(!text.contains("Secret Plans"));
}

#[test]
fn a_hook_that_is_not_connected_says_unknown() {
    let o = HookProbe { name: "hotkey", hook: None }.run();
    assert_eq!(o.status, Status::Unknown);
    assert!(!o.detail.is_empty());
}

#[test]
fn a_connected_hook_result_is_passed_through() {
    let p = HookProbe { name: "uia", hook: Some(Arc::new(|| Outcome::fail("no focused element"))) };
    assert_eq!(p.run(), Outcome::fail("no focused element"));
}

#[test]
fn unsupported_probe_is_unknown_with_reason() {
    let o = UnsupportedProbe { name: "webview2", reason: "not running on Windows".into() }.run();
    assert_eq!(o, Outcome::unknown("not running on Windows"));
}

// ------------------------------------------------------------------ credential store probe

#[test]
fn credential_probe_ok_and_leaves_nothing_behind() {
    let store = Arc::new(MemorySecretStore::new());
    let o = CredentialStoreProbe::new(store.clone(), "test").run();
    assert_eq!(o.status, Status::Ok, "{o:?}");
    assert!(store.is_empty(), "the probe entry must be deleted");
}

struct BrokenStore {
    fail_set: bool,
    fail_get: bool,
    fail_delete: bool,
    wrong_value: bool,
    empty_read: bool,
}

impl SecretStore for BrokenStore {
    fn set(&self, _: &SecretKey, _: &SecretString) -> Result<(), SecretError> {
        if self.fail_set { Err(SecretError::Backend { code: 5 }) } else { Ok(()) }
    }
    fn get(&self, _: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        if self.fail_get {
            Err(SecretError::Backend { code: 6 })
        } else if self.empty_read {
            Ok(None)
        } else if self.wrong_value {
            Ok(Some(SecretString::new("other")))
        } else {
            Ok(Some(SecretString::new("selftest-probe-value")))
        }
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        if self.fail_delete { Err(SecretError::Backend { code: 7 }) } else { Ok(()) }
    }
    fn list_keys_for_app(&self) -> Result<Vec<SecretKey>, SecretError> {
        Ok(vec![])
    }
    fn delete_all_for_app(&self) -> Result<usize, SecretError> {
        Ok(0)
    }
}

fn broken(f: impl FnOnce(&mut BrokenStore)) -> Outcome {
    let mut s = BrokenStore { fail_set: false, fail_get: false, fail_delete: false, wrong_value: false, empty_read: false };
    f(&mut s);
    CredentialStoreProbe::new(Arc::new(s), "test").run()
}

#[test]
fn credential_probe_fails_on_every_broken_step() {
    assert_eq!(broken(|s| s.fail_set = true).status, Status::Fail);
    assert_eq!(broken(|s| s.fail_get = true).status, Status::Fail);
    assert_eq!(broken(|s| s.empty_read = true).status, Status::Fail);
    assert_eq!(broken(|s| s.wrong_value = true).status, Status::Fail);
    assert_eq!(broken(|s| s.fail_delete = true).status, Status::Fail);
}

#[test]
fn credential_probe_detail_never_holds_the_probe_value() {
    for o in [broken(|s| s.wrong_value = true), broken(|s| s.fail_get = true), broken(|_| {})] {
        assert!(!o.detail.contains("selftest-probe-value"), "{o:?}");
    }
}

#[test]
fn credential_probe_does_not_touch_an_existing_real_entry() {
    let store = Arc::new(MemorySecretStore::new());
    let real = SecretKey::new(ProviderId::Anthropic, "api").unwrap();
    store.set(&real, &SecretString::new("sk-ant-real-secret-value-123456")).unwrap();
    CredentialStoreProbe::new(store.clone(), "test").run();
    assert_eq!(store.len(), 1);
    assert_eq!(store.get(&real).unwrap().unwrap().expose(), "sk-ant-real-secret-value-123456");
}

// ------------------------------------------------------------------ host environment

fn host() -> HostEnv {
    HostEnv::new("1.2.3", Arc::new(MemorySecretStore::new()), "in-memory test store", AppHooks::default())
}

#[test]
fn host_env_lists_every_required_check_once() {
    let names: Vec<&str> = host().probes().iter().map(|p| p.name()).collect();
    for want in [
        "app_version", "hotkey", "uia", "capture", "credential_store", "webview2",
        "smart_app_control", "monitors_dpi", "os_build", "locale", "time_zone",
    ] {
        assert_eq!(names.iter().filter(|n| **n == want).count(), 1, "{want} in {names:?}");
    }
}

#[test]
fn host_env_reports_the_app_version() {
    let text = run(&host()).to_text();
    assert!(text.contains("app_version: ok - 1.2.3\n"), "{text}");
}

#[test]
fn unwired_hooks_never_report_ok() {
    let report = run(&host());
    for name in ["hotkey", "uia", "capture"] {
        let r = report.results().iter().find(|r| r.name == name).unwrap();
        assert_eq!(r.status, Status::Unknown, "{name}");
    }
}

#[cfg(not(windows))]
#[test]
fn native_checks_say_unknown_off_windows() {
    let report = run(&host());
    for name in ["webview2", "smart_app_control", "monitors_dpi", "os_build", "locale", "time_zone"] {
        let r = report.results().iter().find(|r| r.name == name).unwrap();
        assert_eq!(r.status, Status::Unknown, "{name}");
        assert!(r.detail.contains("Windows"));
    }
}

// ------------------------------------------------------------------ redaction

#[test]
fn redacts_windows_user_name() {
    assert_eq!(redact(r"C:\Users\Dana Levi\AppData\Local\x"), r"C:\Users\<user>\AppData\Local\x");
    assert_eq!(redact(r"c:\users\bob"), r"c:\users\<user>");
    assert_eq!(redact(r"\\?\C:\USERS\Bob\file.txt"), r"\\?\C:\USERS\<user>\file.txt");
}

#[test]
fn redacts_forward_slash_and_unix_profiles() {
    assert_eq!(redact("C:/Users/dana/Documents"), "C:/Users/<user>/Documents");
    assert_eq!(redact("/home/dana/.config"), "/home/<user>/.config");
    assert_eq!(redact("/Users/dana/Library"), "/Users/<user>/Library");
}

#[test]
fn redacts_every_occurrence_and_keeps_the_rest() {
    let out = redact(r"read C:\Users\amy\a.txt then C:\Users\amy\b.txt failed");
    assert_eq!(out, r"read C:\Users\<user>\a.txt then C:\Users\<user>\b.txt failed");
    assert!(!out.contains("amy"));
}

#[test]
fn redacts_a_trailing_user_name_without_a_following_slash() {
    assert_eq!(redact(r"C:\Users\amy"), r"C:\Users\<user>");
}

#[test]
fn redaction_survives_hebrew_and_multibyte_text() {
    let out = redact(r"שגיאה ב C:\Users\דנה\Desktop – נכשל");
    assert!(!out.contains("דנה"), "{out}");
    assert!(out.contains("שגיאה"));
}

#[test]
fn redacts_api_keys() {
    for key in [
        "sk-ant-api03-abcdefghijklmnop",
        "sk-proj-1234567890abcdef",
        "AIzaSyA1234567890abcdefghijklmnop",
        "ghp_abcdefghijklmnop1234",
        "0123456789abcdef0123456789abcdef0123",
    ] {
        let out = redact(&format!("auth failed with {key} today"));
        assert!(!out.contains(key), "{out}");
        assert!(out.contains("<redacted>"), "{out}");
        assert!(out.contains("auth failed with"));
    }
}

#[test]
fn ordinary_words_and_versions_stay() {
    let s = "Windows build 26100.2314 (24H2), he-IL, Israel Standard Time (UTC+2:00), runtime 131.0.2903.112";
    assert_eq!(redact(s), s);
}

#[test]
fn report_redacts_even_when_a_probe_leaks() {
    let env = env_of(|| {
        vec![
            fake("a", Outcome::fail(r"cannot open C:\Users\dana\AppData\x")),
            fake("b", Outcome::fail("key sk-live-abcdefghijklmnop rejected")),
        ]
    });
    let text = run(&env).to_text();
    assert!(!text.contains("dana"), "{text}");
    assert!(!text.contains("sk-live"), "{text}");
    assert!(text.contains(r"C:\Users\<user>\AppData\x"));
}

// ------------------------------------------------------------------ adversarial redaction table

/// (input, substrings that must NOT survive). Each row is a leak the review found or a close cousin.
const ADVERSARIAL: &[(&str, &[&str])] = &[
    (r"C:\Users\\dana\x", &["dana"]),
    (r"C:\Users\\\dana\x", &["dana"]),
    (r"C:\Users\.\dana\x", &["dana"]),
    (r"C:\Users\..\dana\x", &["dana"]),
    (r"C:\Users\.\..\/dana", &["dana"]),
    (r#"{"token":"abc123"}"#, &["abc123"]),
    (r#"{"password": "hunter2"}"#, &["hunter2"]),
    (r#"{'secret' : 'xyz789'}"#, &["xyz789"]),
    ("id_token=abc", &["abc"]),
    ("db_password=hunter2", &["hunter2"]),
    ("client_secret=abc999", &["abc999"]),
    ("user=dana", &["dana"]),
    (r#"{"username":"dana"}"#, &["dana"]),
    (r#"{"user":"dana"}"#, &["dana"]),
    (r#"{"key":"abcdef"}"#, &["abcdef"]),
    (r#"{"private_key":"abcdef"}"#, &["abcdef"]),
    (r#"{"password": "hunter 2 x"}"#, &["hunter", "2 x"]),
    (r#"password:'p q'"#, &["p q", " q"]),
    (r#"{"password":"ab\"cd"}"#, &["cd", "ab"]),
    (r#"{"token":"unterminated secret words"#, &["secret", "words"]),
    ("dana\u{301}@x.com", &["dana"]),
    ("x@y\u{301}.com", &["x@", "y\u{301}"]),
    ("dana.o'brien@x.org", &["brien", "dana"]),
    ("username=dana", &["dana"]),
    ("דנה@gmail.com", &["דנה", "gmail"]),
    ("dаna@gmail.com", &["dаna"]), // Cyrillic а
    ("מייל: דנה.כהן@חברה.co.il נשלח", &["דנה", "חברה"]),
    (r"\\FILESRV01\share\dana\file.txt", &["FILESRV01", "dana", "file.txt"]),
    (r"\\?\UNC\FILESRV01\share\dana\x", &["FILESRV01", "dana"]),
    (r"\\?\C:\Users\dana\x", &["dana"]),
    (r"\\.\pipe\dana", &["dana"]),
    (r"C:\Documents and Settings\dana\x", &["dana"]),
    (r"D:\Work\ClientSecretProject\a.docx", &["ClientSecretProject", "a.docx"]),
    (r"E:/Work/Acme Deal/notes.txt", &["Acme", "notes.txt"]),
    (r"C:\U sers\dana", &["dana"]),
    (r"%USERPROFILE%\Desktop\x.txt", &["Desktop", "x.txt"]),
    (r"%APPDATA%\Foo", &["Foo"]),
    (r"user %USERNAME% failed", &["USERNAME"]),
    (r"HKEY_CURRENT_USER\Software\AcmeCorp\Dana", &["AcmeCorp", "Dana"]),
    ("dana.levi@example.com", &["dana", "example.com"]),
    ("mail dana@corp.co.il now", &["dana", "corp.co.il"]),
    ("Bearer abc123def456", &["abc123def456"]),
    ("Authorization: Basic dXNlcjpwYXNz", &["dXNlcjpwYXNz"]),
    ("token=abc123def456ghi789", &["abc123def456ghi789"]),
    ("password=hunter2", &["hunter2"]),
    ("password: hunter2 ok", &["hunter2"]),
    ("api_key=zzz999", &["zzz999"]),
    ("key=abc", &["abc"]),
    ("AKIAIOSFODNN7EXAMPLE", &["AKIAIOSFODNN7EXAMPLE"]),
    ("ghp_short1", &["ghp_short1"]),
    ("sk-abc", &["sk-abc"]),
    ("xoxb-123", &["xoxb-123"]),
    ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U", &["eyJhbGci", "dozjgNry"]),
    ("DESKTOP-ABC123 machine", &["DESKTOP-ABC123"]),
    ("laptop-xyz9 and", &["laptop-xyz9"]),
    ("host DESKTOP-ABC123.corp.local", &["DESKTOP-ABC123", "corp.local"]),
    ("srv01.corp.local", &["srv01", "corp.local"]),
    ("S-1-5-21-1111111111-2222222222-3333333333-1001", &["1111111111"]),
    ("abcdefghijklmnopqrstuvwxyzabcdefghijklmn", &["abcdefghijklmnopqrstuvwxyzabcdef"]),
    ("AbCdEfGhIjKlMnOpQrStUvWxYz.AbCdEfGhIjKlMnOpQrStUvWxYz", &["AbCdEfGhIjKlMnOpQrStUvWxYz"]),
    ("line1\u{2028}line2\u{2029}x\u{202e}rtl\u{200b}y\u{feff}z", &["\u{2028}", "\u{2029}", "\u{202e}", "\u{200b}", "\u{feff}"]),
    ("C:\\Users\\dana\u{200b}\\x", &["dana"]),
    (r"C:\Users\Администратор\x", &["Администратор"]),
];

#[test]
fn adversarial_table_leaks_nothing() {
    let mut leaks = Vec::new();
    for (input, forbidden) in ADVERSARIAL {
        let out = redact(input);
        for f in *forbidden {
            if out.contains(f) {
                leaks.push(format!("leak of {f:?}: {input:?} -> {out:?}"));
            }
        }
    }
    assert!(leaks.is_empty(), "{} leaks:\n{}", leaks.len(), leaks.join("\n"));
}

#[test]
fn no_control_or_format_character_survives_in_a_report_line() {
    let text = run(&env_of(|| vec![fake("a", Outcome::ok("a\u{2028}b\u{200b}c\u{202e}d\te\u{85}f"))])).to_text();
    assert!(!text.chars().any(|c| c == '\u{2028}' || c == '\u{200b}' || c == '\u{202e}' || c == '\u{85}' || c == '\t'));
    assert_eq!(text.lines().count(), 3);
}

#[test]
fn legitimate_report_text_is_not_over_redacted() {
    for s in [
        "runtime 131.0.2903.112 (per-machine install)",
        "Windows build 26100.2314 (24H2)",
        "2 monitor(s): #1 2560x1440 at 144 dpi (150%); #2 1920x1080 at 96 dpi (100%)",
        "Israel Standard Time (UTC+2:00)",
        "he-IL",
        "write, read and delete round trip works",
        "on (enforced): unsigned apps can be blocked",
        "e.g. later. Done.",
        "registry value not present (older Windows, or not exposed)",
        "hotkey: registered; keyboard layout he-IL; userinfo ok",
        "user: ok",
        r#"{"status":"ok","count":3}"#,
    ] {
        assert_eq!(redact(s), s);
    }
}

// ------------------------------------------------------------------ probe timeout

struct Sleeper;
impl Probe for Sleeper {
    fn name(&self) -> &'static str {
        "sleeper"
    }
    fn run(&self) -> Outcome {
        std::thread::sleep(std::time::Duration::from_secs(3600));
        Outcome::ok("never")
    }
}

#[test]
fn a_probe_that_never_returns_times_out_and_the_run_still_finishes() {
    let env = env_of(|| vec![fake("first", Outcome::ok("fine")), Box::new(Sleeper), fake("last", Outcome::ok("fine"))]);
    let started = std::time::Instant::now();
    let report = run_with_timeout(&env, std::time::Duration::from_millis(150));
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "run did not return in time");
    let r = report.results();
    assert_eq!(r.len(), 3);
    assert_eq!(r[1].name, "sleeper");
    assert_eq!(r[1].status, Status::Unknown);
    assert!(r[1].detail.contains("timed out"), "{:?}", r[1]);
    assert_eq!(r[2].status, Status::Ok);
}

#[test]
fn the_default_probe_timeout_is_five_seconds() {
    assert_eq!(PROBE_TIMEOUT, std::time::Duration::from_secs(5));
}

// ------------------------------------------------------------------ credential probe: backend name, stale key, concurrency

#[test]
fn credential_probe_names_the_backend() {
    let o = CredentialStoreProbe::new(Arc::new(MemorySecretStore::new()), "in-memory test store").run();
    assert_eq!(o.status, Status::Ok);
    assert!(o.detail.contains("in-memory test store"), "{o:?}");
}

#[test]
fn credential_probe_removes_a_stale_selftest_key_first() {
    let store = Arc::new(MemorySecretStore::new());
    let key = SecretKey::new(ProviderId::OpenAI, "selftest").unwrap();
    store.set(&key, &SecretString::new("left over from a crashed run")).unwrap();
    let o = CredentialStoreProbe::new(store.clone(), "test").run();
    assert_eq!(o.status, Status::Ok, "{o:?}");
    assert!(store.is_empty());
}

#[test]
fn credential_probe_runs_do_not_overlap() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Slow {
        inner: MemorySecretStore,
        active: AtomicUsize,
        max: AtomicUsize,
    }
    impl SecretStore for Slow {
        fn set(&self, k: &SecretKey, v: &SecretString) -> Result<(), SecretError> {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(60));
            self.inner.set(k, v)
        }
        fn get(&self, k: &SecretKey) -> Result<Option<SecretString>, SecretError> {
            self.inner.get(k)
        }
        fn delete(&self, k: &SecretKey) -> Result<(), SecretError> {
            let r = self.inner.delete(k);
            if self.active.load(Ordering::SeqCst) > 0 {
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
            r
        }
        fn list_keys_for_app(&self) -> Result<Vec<SecretKey>, SecretError> {
            self.inner.list_keys_for_app()
        }
        fn delete_all_for_app(&self) -> Result<usize, SecretError> {
            self.inner.delete_all_for_app()
        }
    }
    let store = Arc::new(Slow { inner: MemorySecretStore::new(), active: AtomicUsize::new(0), max: AtomicUsize::new(0) });
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let s = store.clone();
            std::thread::spawn(move || CredentialStoreProbe::new(s, "slow").run())
        })
        .collect();
    let outcomes: Vec<Outcome> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(store.max.load(Ordering::SeqCst), 1, "two probe runs wrote at the same time");
    for o in &outcomes {
        assert_eq!(o.status, Status::Ok, "{o:?}");
    }
}

// ------------------------------------------------------------------ Windows only

/// The libtest harness captures `println!`; writing to the stderr handle directly shows in the CI log,
/// so the real runner report can be read without `--nocapture`.
#[cfg(windows)]
fn log_line(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{text}");
}

#[cfg(windows)]
#[test]
fn windows_credential_manager_round_trip_with_the_real_store() {
    let store = Arc::new(secrets::WindowsCredentialStore::new());
    let before = store.list_keys_for_app().unwrap().len();
    let o = CredentialStoreProbe::new(store.clone(), "windows credential manager").run();
    log_line(&format!("credential_store: {o:?}"));
    assert_eq!(o.status, Status::Ok, "{o:?}");
    assert!(o.detail.contains("windows credential manager"), "{o:?}");
    let after = store.list_keys_for_app().unwrap();
    assert_eq!(after.len(), before, "the probe left an entry in the Credential Manager: {after:?}");
    let key = SecretKey::new(ProviderId::OpenAI, "selftest").unwrap();
    assert!(store.get(&key).unwrap().is_none(), "selftest entry still present");
}

#[cfg(windows)]
#[test]
fn windows_probes_run_and_read_real_values() {
    let report = run(&HostEnv::windows("0.0.0-test", AppHooks::default()));
    let text = report.to_text();
    log_line("---- REAL RUNNER REPORT ----");
    log_line(&text);
    log_line("---- END RUNNER REPORT ----");
    let get = |n: &str| report.results().iter().find(|r| r.name == n).unwrap().clone();
    for name in ["os_build", "locale", "time_zone", "credential_store"] {
        assert_eq!(get(name).status, Status::Ok, "{name}: {text}");
    }
    assert!(get("credential_store").detail.contains("windows credential manager"));
    // Runner-dependent checks: they must exist and say something definite or give a reason.
    for name in ["webview2", "smart_app_control", "monitors_dpi"] {
        let r = get(name);
        assert!(!r.detail.is_empty() && r.detail != "no detail", "{name}: {r:?}");
        if r.status == Status::Unknown {
            assert!(r.detail.len() > 8, "{name} unknown without a reason: {r:?}");
        }
    }
    assert_ne!(get("monitors_dpi").status, Status::Fail, "{text}");
    // hotkey, uia, capture have no hook here: unknown, never ok.
    for name in ["hotkey", "uia", "capture"] {
        assert_eq!(get(name).status, Status::Unknown, "{name}");
    }
    // No profile path survives with a real user name.
    for line in text.lines() {
        if let Some(i) = line.to_ascii_lowercase().find("\\users\\") {
            assert!(line[i + 7..].starts_with("<user>"), "unredacted profile path: {line}");
        }
    }
    assert_eq!(report.results().len(), 11);
}
