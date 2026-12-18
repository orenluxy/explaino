//! Reviewer's contract tests (round 2), ported unchanged: payload shapes from ui/*/ipc.ts and
//! ui/*/types.ts, and the privacy canary. The reviewer's flow tests are in round2.rs, strengthened
//! from `eprintln!` probes into assertions.
use appcore::testkit::Rig;
use contracts::{Event, ProviderError};
use engine::fakes::{answer, Script};
use serde_json::{json, Value};
use shell::menu::MenuAction;
use shell::{ShellEvent, ShellEvents};

fn ok(rig: &Rig, cmd: &str, args: Value) -> Value {
    rig.app.invoke(cmd, args).unwrap_or_else(|e| panic!("{cmd} failed: {e:?}"))
}
fn err(rig: &Rig, cmd: &str, args: Value) -> Value {
    serde_json::to_value(rig.app.invoke(cmd, args).unwrap_err()).unwrap()
}
fn menu_explain(rig: &Rig) {
    rig.app.on_event(ShellEvent::MenuAction(MenuAction::Explain));
    rig.settle();
}
// ---------------- (1) contract round trips straight from the ipc.ts text
#[test]
fn rt_settings_load_save_ui_shape() {
    let rig = Rig::new();
    let l = ok(&rig, "settings_load", Value::Null);
    for k in ["settings", "status", "dropped_secret_fields"] {
        assert!(l.get(k).is_some(), "{k}");
    }
    let mut s = l["settings"].clone();
    // fields from ui/settings/types.ts Settings
    for k in [
        "schema_version", "ui_language", "appearance", "glass", "language_mode", "level", "depth_start", "about_me",
        "provider", "hotkey", "region_hotkey", "preview_before_send", "confirm_low_privacy", "redaction", "history_mode",
        "block_rules", "alive_ping", "auto_update", "wizard_done",
    ] {
        assert!(s.get(k).is_some(), "Settings.{k} missing on the wire");
    }
    s["language_mode"] = json!({"always": "he"});
    s["level"] = json!("university");
    s["region_hotkey"] = Value::Null;
    s["block_rules"] = json!([{"pattern": "bank*", "action": "ask_first"}]);
    assert_eq!(ok(&rig, "settings_save", json!({"settings": s.clone()})), Value::Null);
    assert_eq!(ok(&rig, "settings_load", Value::Null)["settings"]["language_mode"], json!({"always": "he"}));
    // too large
    s["about_me"] = json!("x".repeat(100_000));
    let e = err(&rig, "settings_save", json!({"settings": s}));
    assert_eq!(e["code"], "value_too_large");
    assert!(e.get("field").is_some());
}

#[test]
fn rt_hotkey_providers_keys() {
    let rig = Rig::new();
    let r = ok(&rig, "hotkey_check", json!({"slot":"main","hotkey":"Ctrl+Shift+E","other":null}));
    assert_eq!(r["ok"], true, "{r}");
    let r = ok(&rig, "hotkey_check", json!({"slot":"region","hotkey":"Ctrl+Shift+E","other":"Ctrl+Shift+E"}));
    assert_eq!(r["conflicts"][0]["kind"], "same_as_other_hotkey");
    let r = ok(&rig, "hotkey_check", json!({"slot":"main","hotkey":"Ctrl+Alt+Delete","other":null}));
    assert_eq!(r["ok"], false);
    // missing `other` entirely (undefined in JS -> key absent)
    ok(&rig, "hotkey_check", json!({"slot":"main","hotkey":"Ctrl+Shift+E"}));
    let st = ok(&rig, "providers_status", Value::Null);
    let a = st.as_array().unwrap();
    assert_eq!(a.len(), 5);
    assert!(a.iter().all(|p| p.get("provider").is_some() && p["has_key"].is_boolean() && p["signed_in"].is_boolean()));
    let ant = a.iter().find(|p| p["provider"] == "anthropic").unwrap();
    assert_eq!(ant["has_key"], true);
    assert_eq!(ok(&rig, "provider_key_save", json!({"provider":"openai","key":"  sk-x  "})), Value::Null);
    let t = ok(&rig, "provider_key_test", json!({"provider":"openai","key":null}));
    assert_eq!(t, json!({"ok": true}));
    // saved key was trimmed
    assert_eq!(rig.key_tester.seen.lock().unwrap().last().unwrap().1, "sk-x");
    *rig.key_tester.result.lock().unwrap() = Err(ProviderError::Auth);
    assert_eq!(ok(&rig, "provider_key_test", json!({"provider":"openai","key":"bad"})), json!({"ok": false, "error": "auth"}));
    ok(&rig, "provider_key_delete", json!({"provider":"openai"}));
    // deleted, nothing typed: "no key saved", not "the provider rejected the key" (lane keyfix)
    assert_eq!(ok(&rig, "provider_key_test", json!({"provider":"openai","key":null})), json!({"ok": false, "error": "no_key"}));
    let e = err(&rig, "provider_key_save", json!({"provider":"openai","key":"   "}));
    assert_eq!(e["code"], "empty_key");
    // bad provider name
    assert_eq!(err(&rig, "provider_key_save", json!({"provider":"nope","key":"k"}))["code"], "bad_args");
}

#[test]
fn rt_paused_alive_info_languages() {
    let rig = Rig::new();
    assert_eq!(ok(&rig, "capture_paused_get", Value::Null), json!(false));
    ok(&rig, "capture_paused_set", json!({"paused": true}));
    assert_eq!(ok(&rig, "capture_paused_get", Value::Null), json!(true));
    let a = ok(&rig, "alive_ping_preview", Value::Null);
    assert!(a.is_string());
    let i = ok(&rig, "app_info", Value::Null);
    assert!(i["version"].is_string() && (i["updated_date"].is_string() || i["updated_date"].is_null()));
    assert!(i["updates_available"].is_boolean(), "AppInfo.updates_available missing on the wire");
    let l = ok(&rig, "languages_list", Value::Null);
    let first = &l[0];
    for k in ["code", "english_name", "native_name", "dir"] {
        assert!(first.get(k).is_some(), "{k}");
    }
}

#[test]
fn rt_popup_and_preview() {
    let rig = Rig::new();
    rig.providers.push(answer(&["a"]));
    rig.providers.push(answer(&["b"]));
    menu_explain(&rig);
    let c = ok(&rig, "popup_get_context", Value::Null);
    for k in ["session_id", "source_text", "window_title", "language_mode", "level", "start_stage", "attachments"] {
        assert!(c.get(k).is_some(), "ctx.{k}");
    }
    // turn_id must be string|number|null|absent, buffered_text string|absent
    ok(&rig, "popup_follow_up", json!({"text":"why","attachment_ids":[]}));
    rig.settle();
    assert_eq!(ok(&rig, "popup_set_language", json!({"code":"he"})), Value::Null);
    assert_eq!(err(&rig, "popup_set_language", json!({"code":"zz-nope"}))["code"], "unknown_language");
    // attach
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD.encode([0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]);
    let r = ok(&rig, "popup_attach_files", json!({"files":[{"name":"a.png","size":29,"data_base64":png}]}));
    assert_eq!(r[0]["name"], "a.png");
    // preview commands
    assert_eq!(err(&rig, "preview_get", Value::Null)["code"], "not_pending");
    assert_eq!(err(&rig, "preview_decide", json!({"request_id":"x","decision":"send","variant":"A"}))["code"], "not_pending");
    assert_eq!(ok(&rig, "preview_set_always", json!({"value": true})), Value::Null);
    assert_eq!(ok(&rig, "menu_choose", json!({"action":"draft_reply"})), Value::Null);
    assert_eq!(err(&rig, "menu_choose", json!({"action":"nope"}))["code"], "unknown_action");
    ok(&rig, "menu_dismiss", Value::Null);
    let img = ok(&rig, "popup_get_sent_image", json!({"id":"att-1"}));
    assert!(img.is_string() || img.is_null(), "string | null per ui/popup/ipc.ts");
    assert_eq!(ok(&rig, "popup_copy_text", json!({"text":"t"})), Value::Null);
    assert_eq!(err(&rig, "popup_open_link", json!({"url":"file:///etc/passwd"}))["code"], "invalid_url");
    assert_eq!(err(&rig, "popup_open_link", json!({"url":"javascript:alert(1)"}))["code"], "invalid_url");
    assert_eq!(err(&rig, "popup_open_link", json!({"url":"https://a.com@evil.com"}))["code"], "invalid_url");
    ok(&rig, "popup_close", Value::Null);
}

// ---------------- (2) privacy canary
#[test]
fn canary_never_in_any_command_result_or_error() {
    let rig = Rig::new();
    const C: &str = "CANARY-sk-ant-9f8e7d6c5b4a";
    ok(&rig, "provider_key_save", json!({"provider":"openai","key":C}));
    *rig.key_tester.result.lock().unwrap() = Err(ProviderError::Network(C.into()));
    let mut out = vec![];
    out.push(ok(&rig, "provider_key_test", json!({"provider":"openai","key":C})));
    *rig.key_tester.result.lock().unwrap() = Err(ProviderError::Other(C.into()));
    out.push(ok(&rig, "provider_key_test", json!({"provider":"openai","key":C})));
    *rig.key_tester.result.lock().unwrap() = Err(ProviderError::BadRequest(C.into()));
    out.push(ok(&rig, "provider_key_test", json!({"provider":"openai","key":C})));
    out.push(ok(&rig, "providers_status", Value::Null));
    out.push(ok(&rig, "settings_load", Value::Null));
    out.push(err(&rig, "provider_key_save", json!({"provider":C,"key":C})));
    out.push(err(&rig, "nope_command_CANARY", json!({"key":C})));
    out.push(err(&rig, "popup_open_link", json!({"url":format!("ftp://{C}")})));
    for v in out {
        assert!(!v.to_string().contains("9f8e7d6c5b4a"), "leak: {v}");
    }
    // provider error with canary body through a real stream: popup event text
    rig.providers.push(Script::Fail(ProviderError::BadRequest(C.into())));
    menu_explain(&rig);
    for (_, n, j) in rig.emitter.all() {
        assert!(!j.contains("9f8e7d6c5b4a"), "leak in event {n}: {j}");
    }
    rig.providers.push(Script::Events(vec![Event::Error { error: ProviderError::Server { status: 500 } }]));
    menu_explain(&rig);
    for (_, n, j) in rig.emitter.all() {
        assert!(!j.contains("9f8e7d6c5b4a"), "leak in event {n}: {j}");
    }
}

