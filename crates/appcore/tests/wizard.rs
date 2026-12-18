//! The first-run setup wizard: when it is wanted, and what finishing it does.

use appcore::testkit::Rig;
use serde_json::{json, Value};

fn ok(rig: &Rig, cmd: &str, args: Value) -> Value {
    rig.app.invoke(cmd, args).unwrap_or_else(|e| panic!("{cmd} failed: {e:?}"))
}

/// A rig as a first-time user has it: the seeded key removed, nothing configured.
fn fresh() -> Rig {
    let rig = Rig::new();
    ok(&rig, "provider_key_delete", json!({ "provider": "anthropic" }));
    rig
}

#[test]
fn a_new_user_with_nothing_configured_gets_the_wizard() {
    let rig = fresh();
    assert!(rig.app.wizard_needed());
}

#[test]
fn a_configured_provider_means_no_wizard() {
    // `Rig::new` seeds an Anthropic key: someone who already set up the app is never interrupted.
    let rig = Rig::new();
    assert!(!rig.app.wizard_needed());
    let rig = fresh();
    ok(&rig, "provider_key_save", json!({ "provider": "openai", "key": "sk-test" }));
    assert!(!rig.app.wizard_needed(), "any direct key counts");
}

#[test]
fn a_finished_or_skipped_wizard_does_not_come_back() {
    let rig = fresh();
    assert!(rig.app.wizard_needed());
    ok(&rig, "wizard_close", json!({}));
    assert!(!rig.app.wizard_needed(), "wizard_done is persisted");
    assert!(ok(&rig, "settings_load", Value::Null)["settings"]["wizard_done"] == json!(true));
    assert!(rig.host.calls().iter().any(|c| c == "hide_wizard"), "the window is hidden: {:?}", rig.host.calls());
}

#[test]
fn closing_keeps_the_rest_of_the_settings() {
    let rig = fresh();
    let mut s = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    s["hotkey"] = json!("Ctrl+Shift+E");
    s["provider"] = json!("openai");
    ok(&rig, "settings_save", json!({ "settings": s }));
    ok(&rig, "wizard_close", json!({}));
    let after = ok(&rig, "settings_load", Value::Null)["settings"].clone();
    assert_eq!(after["hotkey"], json!("Ctrl+Shift+E"));
    assert_eq!(after["provider"], json!("openai"));
    assert_eq!(after["wizard_done"], json!(true));
}

#[test]
fn delete_everything_brings_the_wizard_back() {
    let rig = fresh();
    ok(&rig, "wizard_close", json!({}));
    assert!(!rig.app.wizard_needed());
    ok(&rig, "delete_everything", json!({}));
    assert!(rig.app.wizard_needed(), "settings and keys are gone, so the next launch asks again");
}
