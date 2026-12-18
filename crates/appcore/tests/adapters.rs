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

/// Transport that answers one fixed status (and an empty body). Records nothing secret.
struct Fixed(u16, &'static str);
impl providers::HttpTransport for Fixed {
    fn post(&self, _req: providers::HttpRequest) -> Result<providers::HttpResponse, ProviderError> {
        Ok(providers::HttpResponse {
            status: self.0,
            headers: vec![("content-type".into(), "application/json".into())],
            body: Box::new(std::io::Cursor::new(self.1.as_bytes().to_vec())),
        })
    }
}

#[test]
fn key_check_reports_the_precise_cause_class() {
    use appcore::adapters::classify_key_check;
    use appcore::wire::KeyTestError as K;
    let key = SecretString::new("sk-ant-api03-VALID");
    // Retired model (Anthropic answers 404 not_found_error): "model not available", NEVER "key rejected".
    let body404 = r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-sonnet-4-5"}}"#;
    for (status, body, want) in [
        (401, r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#, K::Auth),
        (403, r#"{"type":"error","error":{"type":"permission_error","message":"x"}}"#, K::Permission),
        (404, body404, K::ModelUnavailable),
        (402, "{}", K::Billing),
        (429, "{}", K::RateLimited),
        (529, "{}", K::Server),
        (400, "{}", K::Other),
    ] {
        for p in [ProviderId::Anthropic, ProviderId::OpenAI, ProviderId::Google, ProviderId::OpenRouter] {
            let t = ProviderKeyTester::with_transport(Arc::new(Fixed(status, body)));
            let check = t.test_detailed(p, &key);
            assert_eq!(check.http_status, Some(status), "{p:?} {status}");
            assert_eq!(classify_key_check(&check).error, Some(want), "{p:?} {status}");
        }
    }
    // Without a status (fake factory), the error class still separates a 404 from an auth failure.
    let c = |e: ProviderError| classify_key_check(&appcore::ports::KeyCheck { result: Err(e), http_status: None }).error;
    assert_eq!(c(ProviderError::BadRequest("HTTP status 404".into())), Some(K::ModelUnavailable));
    assert_eq!(c(ProviderError::BadRequest("provider rejected the request (not_found_error)".into())), Some(K::ModelUnavailable));
    assert_eq!(c(ProviderError::Auth), Some(K::Auth));
    assert_eq!(c(ProviderError::Network("Dns".into())), Some(K::Network));
    assert_eq!(c(ProviderError::Other("payment required (HTTP 402)".into())), Some(K::Billing));
}

#[test]
fn key_kind_problem_spots_sign_in_tokens_and_admin_keys() {
    use appcore::adapters::key_kind_problem;
    for bad in ["sk-ant-oat01-x", "sk-ant-ort01-x", "sk-ant-admin01-x", "  sk-ant-oat01-x\n"] {
        assert!(key_kind_problem(ProviderId::Anthropic, bad).is_some(), "{bad:?}");
    }
    for fine in ["sk-ant-api03-x", "anything"] {
        assert!(key_kind_problem(ProviderId::Anthropic, fine).is_none(), "{fine:?}");
    }
    assert!(key_kind_problem(ProviderId::OpenAI, "sk-ant-oat01-x").is_none());
}

#[test]
fn default_models_are_the_chosen_current_ids() {
    use appcore::adapters::default_model;
    assert_eq!(default_model(ProviderId::Anthropic), "claude-sonnet-5-5");
    assert_eq!(default_model(ProviderId::OpenRouter), "anthropic/claude-sonnet-5.5");
    assert_eq!(default_model(ProviderId::DeepSeek), "deepseek-flash");
    assert_ne!(default_model(ProviderId::Google), "gemini-3.5-flash", "not on Google's model page");
}

#[test]
fn an_unknown_model_answered_with_400_is_model_unavailable_not_other() {
    use appcore::adapters::classify_key_check;
    use appcore::wire::KeyTestError as K;
    let key = SecretString::new("sk-deepseek-key");
    let t = ProviderKeyTester::with_transport(Arc::new(Fixed(400, r#"{"error":{"message":"Model Not Exist","type":"invalid_request_error"}}"#)));
    assert_eq!(classify_key_check(&t.test_detailed(ProviderId::DeepSeek, &key)).error, Some(K::ModelUnavailable));
    // Any other 400 stays "other".
    let t = ProviderKeyTester::with_transport(Arc::new(Fixed(400, r#"{"error":{"message":"max_tokens is invalid"}}"#)));
    assert_eq!(classify_key_check(&t.test_detailed(ProviderId::DeepSeek, &key)).error, Some(K::Other));
}

#[test]
fn default_anthropic_model_is_not_a_retired_id() {
    // Retired on the Claude API (30/11/2026): HTTP 404 for every request.
    for retired in ["claude-sonnet-4-5", "claude-sonnet-4-0", "claude-3-5-sonnet-latest", "claude-3-7-sonnet-latest"] {
        assert_ne!(appcore::adapters::default_model(ProviderId::Anthropic), retired);
    }
    assert_ne!(appcore::adapters::default_model(ProviderId::OpenRouter), "anthropic/claude-sonnet-4.5");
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
