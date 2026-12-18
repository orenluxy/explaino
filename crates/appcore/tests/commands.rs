//! Command layer: JSON in, JSON out, exactly the shapes documented in ui/*/ipc.ts.

use appcore::testkit::Rig;
use appcore::wire::*;
use appcore::IpcError;
use contracts::ProviderId;
use serde_json::{json, Value};

const CANARY: &str = "sk-CANARY-9f8e7d6c5b4a-do-not-leak";

fn ok(rig: &Rig, cmd: &str, args: Value) -> Value {
    rig.app.invoke(cmd, args).unwrap_or_else(|e| panic!("{cmd} failed: {e:?}"))
}

fn err(rig: &Rig, cmd: &str, args: Value) -> IpcError {
    rig.app.invoke(cmd, args).expect_err(cmd)
}

#[test]
fn settings_load_has_the_documented_shape() {
    let rig = Rig::new();
    let v = ok(&rig, "settings_load", Value::Null);
    assert_eq!(v["status"], "loaded");
    assert_eq!(v["dropped_secret_fields"], json!([]));
    assert_eq!(v["settings"]["provider"], "anthropic");
    assert_eq!(v["settings"]["language_mode"], "same_as_text");
    assert_eq!(v["settings"]["history_mode"], "off");
    assert!(v["settings"]["region_hotkey"].is_null());
}

#[test]
fn settings_load_without_file_reports_no_file() {
    let rig = Rig::new();
    std::fs::remove_file(rig.dir.path().join("settings.json")).unwrap();
    assert_eq!(ok(&rig, "settings_load", Value::Null)["status"], "no_file");
}

#[test]
fn settings_save_round_trip_and_host_notified() {
    let rig = Rig::new();
    let mut s = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    s["hotkey"] = json!("Ctrl+Alt+E");
    s["language_mode"] = json!({"always": "he"});
    s["block_rules"] = json!([{"pattern": "bank*", "action": "ask_first"}]);
    assert_eq!(ok(&rig, "settings_save", json!({ "settings": s })), Value::Null);
    let back = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    assert_eq!(back["hotkey"], "Ctrl+Alt+E");
    assert_eq!(back["language_mode"], json!({"always": "he"}));
    assert!(rig.host.calls().contains(&"settings_saved".to_string()));
}

#[test]
fn settings_save_too_large_is_typed_with_field() {
    let rig = Rig::new();
    let mut s = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    s["about_me"] = json!("x".repeat(20_001));
    let e = err(&rig, "settings_save", json!({ "settings": s }));
    assert_eq!(e, IpcError { code: "value_too_large".into(), field: Some("about_me".into()), message: None });
    // wire shape: no `message` key when absent
    assert_eq!(serde_json::to_value(&e).unwrap(), json!({"code": "value_too_large", "field": "about_me"}));
}

#[test]
fn languages_list_matches_the_data_file() {
    let rig = Rig::new();
    let v = ok(&rig, "languages_list", Value::Null);
    let first = &v[0];
    assert_eq!(first["code"], "he");
    assert_eq!(first["english_name"], "Hebrew");
    assert_eq!(first["dir"], "rtl");
    assert!(first["script_note"].is_string());
    assert!(v[1].get("script_note").is_none(), "absent note must be absent, not null");
}

#[test]
fn hotkey_check_reports_every_conflict_kind() {
    use appcore::ports::ProbeResult;
    let rig = Rig::new();
    let check = |hk: &str, other: Value| ok(&rig, "hotkey_check", json!({"slot": "main", "hotkey": hk, "other": other}));
    let good = check("Ctrl+Alt+Shift+E", Value::Null);
    assert_eq!(good, json!({"ok": true, "conflicts": []}));
    assert_eq!(check("E", Value::Null)["conflicts"][0]["kind"], "invalid");
    assert_eq!(check("Ctrl+C", Value::Null)["conflicts"][0]["kind"], "os_reserved");
    assert_eq!(check("Ctrl+Alt+Shift+E", json!("Ctrl+Alt+Shift+E"))["conflicts"][0]["kind"], "same_as_other_hotkey");
    *rig.probe.0.lock().unwrap() = ProbeResult::InUse;
    let used = check("Ctrl+Alt+Shift+F", Value::Null);
    assert_eq!(used["ok"], false);
    assert_eq!(used["conflicts"][0]["kind"], "in_use_by_other_app");
    *rig.probe.0.lock().unwrap() = ProbeResult::Free;
    // region slot may be empty (not set), main may not
    let region_empty = ok(&rig, "hotkey_check", json!({"slot": "region", "hotkey": "", "other": null}));
    assert_eq!(region_empty["ok"], true);
    let main_empty = ok(&rig, "hotkey_check", json!({"slot": "main", "hotkey": "", "other": null}));
    assert_eq!(main_empty["conflicts"][0]["kind"], "invalid");
}

#[test]
fn providers_status_never_contains_a_key() {
    let rig = Rig::new();
    ok(&rig, "provider_key_save", json!({"provider": "openai", "key": CANARY}));
    ok(&rig, "provider_key_save", json!({"provider": "google", "key": format!("{CANARY}-g")}));
    ok(&rig, "openrouter_sign_in", Value::Null);
    let v = ok(&rig, "providers_status", Value::Null);
    let text = v.to_string();
    assert!(!text.contains("CANARY"), "key leaked: {text}");
    assert!(!text.contains("or-key-from-signin"), "sign-in key leaked: {text}");
    let by = |p: &str| v.as_array().unwrap().iter().find(|r| r["provider"] == p).unwrap().clone();
    assert_eq!(by("anthropic"), json!({"provider": "anthropic", "has_key": true, "signed_in": false}));
    assert_eq!(by("openai")["has_key"], true);
    assert_eq!(by("google")["tier"], "unknown");
    assert_eq!(by("deepseek")["has_key"], false);
    // signed in with OpenRouter is `signed_in`, not `has_key` (key stored under oauth_token)
    assert_eq!(by("openrouter"), json!({"provider": "openrouter", "has_key": false, "signed_in": true}));
    // keys are not in any command result or in Debug of the args
    let dbg = format!("{:?}", ProviderKeySaveArgs { provider: ProviderId::OpenAI, key: CANARY.into() });
    assert!(!dbg.contains("CANARY"));
}

#[test]
fn key_save_test_delete() {
    let rig = Rig::new();
    assert_eq!(err(&rig, "provider_key_save", json!({"provider": "openai", "key": "   "})).code, "empty_key");
    ok(&rig, "provider_key_save", json!({"provider": "openai", "key": format!("  {CANARY}  ")}));
    // typed key is tested as typed (trimmed), the saved key is tested when key is null
    assert_eq!(ok(&rig, "provider_key_test", json!({"provider": "openai", "key": "typed-key"})), json!({"ok": true}));
    assert_eq!(ok(&rig, "provider_key_test", json!({"provider": "openai", "key": null})), json!({"ok": true}));
    let seen = rig.key_tester.seen.lock().unwrap().clone();
    assert_eq!(seen[0].1, "typed-key");
    assert_eq!(seen[1].1, CANARY);
    // a paste with CR LF, tab or no-break space around it is stored and sent byte-exact, without them
    for raw in ["sk-ant-api03-PASTED\r\n", "\tsk-ant-api03-PASTED ", "\u{a0}sk-ant-api03-PASTED\n"] {
        ok(&rig, "provider_key_save", json!({"provider": "anthropic", "key": raw}));
        let got = secrets::SecretStore::get(rig.secrets.as_ref(), &secrets::SecretKey::new(ProviderId::Anthropic, "api_key").unwrap()).unwrap().unwrap();
        assert_eq!(got.expose().as_bytes(), b"sk-ant-api03-PASTED", "{raw:?}");
        ok(&rig, "provider_key_test", json!({"provider": "anthropic", "key": null}));
        assert_eq!(rig.key_tester.seen.lock().unwrap().last().unwrap().1, "sk-ant-api03-PASTED");
    }
    // errors map to the documented names
    for (e, name) in [
        (contracts::ProviderError::Auth, "auth"),
        (contracts::ProviderError::RateLimited { retry_after_secs: None }, "rate_limited"),
        (contracts::ProviderError::Network("x".into()), "network"),
        (contracts::ProviderError::Unsupported("x".into()), "unsupported"),
        (contracts::ProviderError::Server { status: 500 }, "server"),
        (contracts::ProviderError::BadRequest("HTTP status 404".into()), "model_unavailable"),
        (contracts::ProviderError::BadRequest("HTTP status 400".into()), "other"),
    ] {
        *rig.key_tester.result.lock().unwrap() = Err(e);
        assert_eq!(ok(&rig, "provider_key_test", json!({"provider": "openai", "key": null})), json!({"ok": false, "error": name}));
    }
    // no saved key and none typed -> no_key (not "the provider rejected it"), tester not called
    let before = rig.key_tester.seen.lock().unwrap().len();
    assert_eq!(ok(&rig, "provider_key_test", json!({"provider": "deepseek", "key": null})), json!({"ok": false, "error": "no_key"}));
    assert_eq!(rig.key_tester.seen.lock().unwrap().len(), before);
    // a Claude subscription token or an admin key: refused before any request, never stored
    for wrong in ["sk-ant-oat01-abcdefgh", "sk-ant-admin01-abcdefgh"] {
        assert_eq!(ok(&rig, "provider_key_test", json!({"provider": "anthropic", "key": wrong})), json!({"ok": false, "error": "wrong_key_kind"}));
        assert_eq!(err(&rig, "provider_key_save", json!({"provider": "anthropic", "key": wrong})).code, "wrong_key_kind");
    }
    assert_eq!(rig.key_tester.seen.lock().unwrap().len(), before);
    let stored = secrets::SecretStore::get(rig.secrets.as_ref(), &secrets::SecretKey::new(ProviderId::Anthropic, "api_key").unwrap()).unwrap();
    assert!(stored.is_none_or(|v| !v.expose().starts_with("sk-ant-oat") && !v.expose().starts_with("sk-ant-admin")));
    ok(&rig, "provider_key_delete", json!({"provider": "openai"}));
    let st = ok(&rig, "providers_status", Value::Null);
    assert_eq!(st.as_array().unwrap().iter().find(|r| r["provider"] == "openai").unwrap()["has_key"], false);
}

#[test]
fn openrouter_sign_in_errors_are_typed() {
    use appcore::ports::SignInError;
    let rig = Rig::new();
    for (e, code) in [(SignInError::Cancelled, "sign_in_cancelled"), (SignInError::Timeout, "sign_in_timeout"), (SignInError::Failed, "sign_in_failed")] {
        *rig.signin.result.lock().unwrap() = Err(e);
        assert_eq!(err(&rig, "openrouter_sign_in", Value::Null).code, code);
    }
}

#[test]
fn openrouter_sign_in_is_single_flight_and_wizard_close_cancels_it() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.signin.block.store(true, SeqCst);
    std::thread::scope(|s| {
        let first = s.spawn(|| err(&rig, "openrouter_sign_in", Value::Null));
        while !rig.signin.started.load(SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // A second click while the first waits is refused.
        assert_eq!(err(&rig, "openrouter_sign_in", Value::Null).code, "sign_in_busy");
        // Closing the wizard cancels the waiting one.
        ok(&rig, "wizard_close", Value::Null);
        assert_eq!(first.join().unwrap().code, "sign_in_cancelled");
    });
    // The flag was released: a new sign-in runs.
    rig.signin.block.store(false, SeqCst);
    ok(&rig, "openrouter_sign_in", Value::Null);
}

#[test]
fn paused_alive_info_selftest() {
    let rig = Rig::new();
    assert_eq!(ok(&rig, "capture_paused_get", Value::Null), json!(false));
    ok(&rig, "capture_paused_set", json!({"paused": true}));
    assert_eq!(ok(&rig, "capture_paused_get", Value::Null), json!(true));
    assert!(rig.host.calls().contains(&"paused".to_string()));
    let ping = ok(&rig, "alive_ping_preview", Value::Null);
    assert!(ping.is_string());
    assert_eq!(ok(&rig, "app_info", Value::Null), json!({"version": "1.2.3", "updated_date": "2026-12-01", "updates_available": true}));
    ok(&rig, "open_selftest", Value::Null);
    assert!(rig.host.calls().contains(&"open_selftest".to_string()));
}

#[test]
fn delete_everything_leaves_nothing_of_ours_in_the_data_dir() {
    let rig = Rig::new();
    let d = rig.dir.path();
    std::fs::create_dir_all(d.join("history")).unwrap();
    std::fs::write(d.join("history").join("a.she"), b"sealed").unwrap();
    std::fs::write(d.join("settings.json.corrupt-1"), b"{").unwrap();
    std::fs::write(d.join("settings.json.newer-2"), b"{}").unwrap();
    std::fs::write(d.join("foreign.txt"), b"not ours").unwrap();
    ok(&rig, "provider_key_save", json!({"provider": "openai", "key": CANARY}));
    ok(&rig, "openrouter_sign_in", Value::Null);
    assert!(d.join("alive-id").exists());
    ok(&rig, "delete_everything", Value::Null);
    let mut left: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["foreign.txt".to_string()], "only a file we do not own may remain");
    use secrets::SecretStore;
    assert_eq!(rig.secrets.list_keys_for_app().unwrap().len(), 0);
    assert_eq!(rig.alive.deleted.load(std::sync::atomic::Ordering::SeqCst), 1);
    // the scan also finds no key text in what is left
    assert!(!std::fs::read_to_string(d.join("foreign.txt")).unwrap().contains("CANARY"));
}

#[test]
fn unknown_command_and_bad_payload_are_typed_errors() {
    let rig = Rig::new();
    assert_eq!(err(&rig, "no_such_command", Value::Null).code, "unknown_command");
    assert_eq!(err(&rig, "../../etc/passwd", Value::Null).code, "unknown_command");
    // wrong types, missing fields, wrong enum value, array instead of object
    for (cmd, args) in [
        ("settings_save", json!({"settings": 5})),
        ("settings_save", json!({})),
        ("hotkey_check", json!({"slot": "side", "hotkey": "x", "other": null})),
        ("provider_key_save", json!({"provider": "nobody", "key": "k"})),
        ("provider_key_save", json!({"provider": "openai", "key": 12345})),
        ("popup_set_level", json!({"level": "kindergarten"})),
        ("popup_follow_up", json!([1, 2])),
        ("preview_decide", json!({"request_id": "r", "decision": "maybe", "variant": "a"})),
    ] {
        let e = err(&rig, cmd, args);
        assert_eq!(e.code, "bad_args", "{cmd}");
    }
}

#[test]
fn bad_payload_error_never_echoes_the_value() {
    let rig = Rig::new();
    let e = err(&rig, "provider_key_save", json!({"provider": CANARY, "key": CANARY}));
    let text = serde_json::to_string(&e).unwrap();
    assert!(!text.contains("CANARY"), "{text}");
}

#[test]
fn menu_choose_rejects_unknown_action() {
    let rig = Rig::new();
    let e = err(&rig, "menu_choose", json!({"action": "format_disk"}));
    assert_eq!(e, IpcError::with_field("unknown_action", "action"));
}

#[test]
fn wire_types_round_trip_against_ipc_ts_literals() {
    // popup_follow_up args, FilePayload, stream push, turn push, menu_open payload.
    let a: FollowUpArgs = serde_json::from_str(r#"{"text":"why?","attachment_ids":["a1"]}"#).unwrap();
    assert_eq!(a.attachment_ids, vec!["a1"]);
    let f: FilePayload = serde_json::from_str(r#"{"name":"a.png","size":3,"data_base64":"AAEC"}"#).unwrap();
    assert_eq!(f.size, 3);
    let s: StreamPush = serde_json::from_str(r#"{"turn_id":"t1","event":{"type":"delta","text":"שלום"},"offset":0}"#).unwrap();
    assert_eq!(serde_json::to_value(&s).unwrap(), json!({"turn_id":"t1","event":{"type":"delta","text":"שלום"},"offset":0}));
    let done = StreamPush { turn_id: "t1".into(), event: contracts::Event::Done, offset: None, provider_name: None };
    assert_eq!(serde_json::to_value(&done).unwrap(), json!({"turn_id":"t1","event":{"type":"done"}}));
    let m = MenuOpenPayload { cursor_x: 10, cursor_y: -4 };
    assert_eq!(serde_json::to_value(m).unwrap(), json!({"cursorX": 10, "cursorY": -4}));
    let d: PreviewDecideArgs = serde_json::from_str(r#"{"request_id":"r1","decision":"cancel","variant":"b"}"#).unwrap();
    assert_eq!(d.decision, PreviewDecision::Cancel);
    let r = AttachResult { name: "x.pdf".into(), ok: false, attachment: None, rejection: Some(AttachRejection::ProviderNoPdf) };
    assert_eq!(serde_json::to_value(&r).unwrap(), json!({"name":"x.pdf","ok":false,"rejection":"provider_no_pdf"}));
    let seg: Vec<Segment> = serde_json::from_str(r#"[{"kind":"text","text":"a"},{"kind":"masked","mask":"api_key"}]"#).unwrap();
    assert_eq!(seg[1], Segment::Masked { mask: MaskKind::ApiKey });
    assert_eq!(serde_json::to_value(KeyTestResult::fail(KeyTestError::RateLimited)).unwrap(), json!({"ok":false,"error":"rate_limited"}));
}

#[test]
fn every_key_test_error_is_in_types_ts_and_has_both_strings() {
    use KeyTestError::*;
    let all = [Auth, Permission, ModelUnavailable, WrongKeyKind, NoKey, Billing, RateLimited, Network, Server, Unsupported, Other];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/settings");
    let types = std::fs::read_to_string(root.join("types.ts")).unwrap();
    let he: Value = serde_json::from_str(&std::fs::read_to_string(root.join("strings.he.json")).unwrap()).unwrap();
    let en: Value = serde_json::from_str(&std::fs::read_to_string(root.join("strings.en.json")).unwrap()).unwrap();
    for e in all {
        let code = e.code();
        assert_eq!(serde_json::to_value(e).unwrap(), json!(code), "serde name = code()");
        assert!(types.contains(&format!("\"{code}\"")), "types.ts KeyTestResult lacks {code}");
        for (name, s) in [("he", &he), ("en", &en)] {
            assert!(s[format!("pv.test.{code}")].as_str().is_some_and(|t| !t.is_empty()), "strings.{name}.json lacks pv.test.{code}");
        }
    }
}

#[test]
fn open_link_validates_http_s() {
    let rig = Rig::new();
    ok(&rig, "popup_open_link", json!({"url": "https://example.com/a?b=1"}));
    for bad in ["javascript:alert(1)", "file:///etc/passwd", "https://user:pw@evil.com", "https://", "http://a b.com", "ftp://x.com"] {
        assert_eq!(err(&rig, "popup_open_link", json!({"url": bad})).code, "invalid_url", "{bad}");
    }
    assert_eq!(rig.host.opened.lock().unwrap().len(), 1);
}

#[test]
fn copy_text_goes_to_the_host() {
    let rig = Rig::new();
    ok(&rig, "popup_copy_text", json!({"text": "answer"}));
    assert_eq!(rig.host.copied.lock().unwrap().clone(), vec!["answer".to_string()]);
}

#[test]
fn attach_files_sniffs_bytes_not_names() {
    use base64::Engine as _;
    let rig = Rig::new();
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let png: Vec<u8> = {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend_from_slice(&[0; 32]);
        v
    };
    let res = ok(&rig, "popup_attach_files", json!({"files": [
        {"name": "photo.txt", "size": png.len(), "data_base64": b64(&png)},
        {"name": "real.png", "size": 5, "data_base64": b64(b"hello")},
        {"name": "bad", "size": 1, "data_base64": "%%%"},
    ]}));
    // A valid file is still refused: the engine takes no files in a follow-up, so nothing is
    // shown as attached that would never be sent. The sniff still decides the reason.
    assert_eq!(res[0]["ok"], false, "{res}");
    assert_eq!(res[0]["rejection"], "other");
    assert!(res[0]["attachment"].is_null());
    assert_eq!(res[1]["ok"], false);
    assert_eq!(res[1]["rejection"], "unsupported");
    assert_eq!(res[2]["rejection"], "other");
    ok(&rig, "popup_remove_attachment", json!({ "id": "file-1" }));
}

#[test]
fn openrouter_sign_in_makes_openrouter_the_stored_provider_and_keeps_other_settings() {
    let rig = Rig::new();
    let mut s = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    s["hotkey"] = json!("Ctrl+Alt+E");
    assert_eq!(s["provider"], "anthropic");
    ok(&rig, "settings_save", json!({ "settings": s }));
    ok(&rig, "openrouter_sign_in", Value::Null);
    let back = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    assert_eq!(back["provider"], "openrouter");
    assert_eq!(back["hotkey"], "Ctrl+Alt+E");
}

#[test]
fn failed_sign_in_leaves_the_stored_provider_alone() {
    let rig = Rig::new();
    *rig.signin.result.lock().unwrap() = Err(appcore::ports::SignInError::Failed);
    let _ = err(&rig, "openrouter_sign_in", Value::Null);
    assert_eq!(ok(&rig, "settings_load", Value::Null)["settings"]["provider"], "anthropic");
}
