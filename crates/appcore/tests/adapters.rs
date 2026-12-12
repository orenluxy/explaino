use std::sync::Arc;

use appcore::adapters::*;
use appcore::ports::KeyTester;
use appcore::router::{segments_from, user_error_event};
use appcore::wire::{MaskKind, Segment};
use contracts::{CaptureBundle, Event, HistoryMode, Level, ProviderError, ProviderId, Role, Settings, Stage, Turn, UiLanguage};
use engine::traits::{Captured, ConversationRecord, History, ProviderFactory, Redactor, SettingsStore};
use engine::UserError;
use secrets::{MemorySecretStore, SecretKey, SecretStore, SecretString};

fn put(store: &MemorySecretStore, p: ProviderId, purpose: &str, v: &str) {
    store.set(&SecretKey::new(p, purpose).unwrap(), &SecretString::new(v)).unwrap();
}

#[test]
fn key_lookup_is_api_key_first_then_oauth_token() {
    let s = MemorySecretStore::new();
    assert!(read_key(&s, ProviderId::OpenRouter).is_none());
    put(&s, ProviderId::OpenRouter, PURPOSE_OAUTH, "from-oauth");
    assert_eq!(read_key(&s, ProviderId::OpenRouter).unwrap().expose(), "from-oauth");
    put(&s, ProviderId::OpenRouter, PURPOSE_API_KEY, "typed");
    assert_eq!(read_key(&s, ProviderId::OpenRouter).unwrap().expose(), "typed");
    // the app's own engine reads the same names (engine::Engine::read_key): both purposes are valid secret-key names
    assert!(SecretKey::new(ProviderId::Anthropic, PURPOSE_API_KEY).is_ok());
    assert!(SecretKey::new(ProviderId::Anthropic, PURPOSE_OAUTH).is_ok());
    // other providers are untouched
    assert!(read_key(&s, ProviderId::OpenAI).is_none());
}

#[test]
fn real_factory_builds_every_provider_and_refuses_the_reserved_one() {
    let f = RealProviderFactory::new();
    let key = SecretString::new("k");
    for (p, id) in [
        (ProviderId::Anthropic, ProviderId::Anthropic),
        (ProviderId::OpenAI, ProviderId::OpenAI),
        (ProviderId::Google, ProviderId::Google),
        (ProviderId::DeepSeek, ProviderId::DeepSeek),
        (ProviderId::OpenRouter, ProviderId::OpenRouter),
    ] {
        let h = f.build(p, &key).unwrap();
        assert_eq!(h.provider.id(), id);
        assert!(!h.model.is_empty());
    }
    assert!(matches!(f.build(ProviderId::ChatGptSignIn, &key), Err(ProviderError::Unsupported(_))));
    assert_eq!(f.gemini_tier(), None);
    f.set_gemini_tier(Some(providers::privacy::GeminiTier::Paid));
    assert_eq!(f.gemini_tier(), Some(providers::privacy::GeminiTier::Paid));
}

#[test]
fn key_tester_maps_first_event_and_start_failure() {
    use engine::fakes::{FakeProviders, Script};
    let fp = FakeProviders::new();
    let t = ProviderKeyTester::new(Arc::new(fp.clone()));
    let key = SecretString::new("k");
    fp.push(Script::Events(vec![Event::Done]));
    assert!(t.test(ProviderId::Anthropic, &key).is_ok());
    fp.push(Script::Fail(ProviderError::Auth));
    assert_eq!(t.test(ProviderId::Anthropic, &key), Err(ProviderError::Auth));
    fp.push(Script::Events(vec![Event::Error { error: ProviderError::RateLimited { retry_after_secs: Some(2) } }]));
    assert!(matches!(t.test(ProviderId::Anthropic, &key), Err(ProviderError::RateLimited { .. })));
    // one token, no attachments, no captured content
    let r = fp.request(0);
    assert_eq!(r.max_tokens, 1);
    assert!(r.attachments.is_empty());
}

#[test]
fn file_settings_store_reads_the_file() {
    let dir = tempfile::tempdir().unwrap();
    settings::save(dir.path(), &Settings { level: Level::Grade1, ..Settings::default() }).unwrap();
    let store = Arc::new(FileSettingsStore::new(dir.path()));
    assert_eq!(store.load().unwrap().level, Level::Grade1);
    // a broken file is a fault, not a panic
    std::fs::write(dir.path().join("settings.json"), vec![0xff; 20]).unwrap();
    // (corrupt files recover to defaults inside `settings::load`, so this still loads)
    assert!(store.load().is_ok());
    let missing = FileSettingsStore::new(dir.path().join("nope").join("deeper"));
    assert!(missing.load().is_ok(), "no file means defaults");
}

#[test]
fn history_adapter_writes_encrypted_entries_into_the_history_dir() {
    let dir = tempfile::tempdir().unwrap();
    let h = HistoryAdapter::new(dir.path(), Arc::new(history::FakeCipher::new(7)));
    h.save(ConversationRecord {
        provider: ProviderId::Anthropic,
        language: "he".into(),
        level: Level::HighSchool,
        turns: vec![Turn { role: Role::Assistant, stage: Stage::One, text: "SECRET-ANSWER-TEXT".into() }],
    })
    .unwrap();
    let files: Vec<_> = std::fs::read_dir(dir.path().join("history")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 1);
    let raw = std::fs::read(&files[0]).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("SECRET-ANSWER-TEXT"), "file must be encrypted");
    let _ = HistoryMode::Encrypted;
}

#[test]
fn redactor_adapter_masks_text_and_leaves_the_rest() {
    let r = RedactorAdapter::default();
    let c = Captured {
        bundle: CaptureBundle {
            text: Some("card 4111 1111 1111 1111 and key sk-abcdefghijklmnopqrstuvwxyz123456".into()),
            window_title: "T".into(),
            process_name: "p.exe".into(),
            url: None,
            attachments: vec![],
        },
        attachments: vec![],
    };
    let out = r.redact(c, &[]);
    let t = out.bundle.text.unwrap();
    assert!(!t.contains("4111"), "{t}");
    assert!(!t.contains("abcdefghijkl"), "{t}");
    assert!(t.contains("[REDACTED:card]"));
    assert_eq!(out.bundle.window_title, "T");
}

#[test]
fn preview_segments_mark_masked_runs_without_the_secret() {
    let s = segments_from("a [REDACTED:card] b [REDACTED:key]");
    assert_eq!(
        s,
        vec![
            Segment::Text { text: "a ".into() },
            Segment::Masked { mask: MaskKind::Card },
            Segment::Text { text: " b ".into() },
            Segment::Masked { mask: MaskKind::ApiKey },
        ]
    );
    assert_eq!(segments_from("plain"), vec![Segment::Text { text: "plain".into() }]);
    assert!(segments_from("").is_empty());
    // an unterminated marker stays text
    assert_eq!(segments_from("x [REDACTED:card"), vec![Segment::Text { text: "x [REDACTED:card".into() }]);
}

#[test]
fn user_errors_use_the_shapes_the_popup_reads() {
    let v = |e: UserError| serde_json::to_value(user_error_event(&e, UiLanguage::En)).unwrap();
    assert_eq!(v(UserError::Auth)["error"], "auth");
    assert_eq!(v(UserError::RateLimited { retry_after_secs: Some(3) })["error"], serde_json::json!({"rate_limited": {"retry_after_secs": 3}}));
    assert_eq!(v(UserError::ProviderDown { status: 503 })["error"], serde_json::json!({"server": {"status": 503}}));
    assert_eq!(v(UserError::Offline)["error"], serde_json::json!({"network": ""}));
    assert!(v(UserError::NoKey)["error"]["other"].as_str().unwrap().contains("API key"));
    let he = serde_json::to_value(user_error_event(&UserError::NoKey, UiLanguage::He)).unwrap();
    assert!(he["error"]["other"].as_str().unwrap().contains("מפתח"));
    assert_eq!(serde_json::to_value(Event::Done).unwrap()["type"], "done");
}
