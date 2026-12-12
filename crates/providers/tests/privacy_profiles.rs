use contracts::ProviderId;
use providers::privacy::*;

const ALL_IDS: [ProviderId; 6] = [
    ProviderId::Anthropic,
    ProviderId::OpenAI,
    ProviderId::Google,
    ProviderId::DeepSeek,
    ProviderId::OpenRouter,
    ProviderId::ChatGptSignIn,
];

#[test]
fn every_provider_has_a_profile() {
    for id in ALL_IDS {
        let p = profile_for(id, None);
        assert!(!p.sources.is_empty());
    }
    assert_eq!(all_profiles().len(), PrivacyKey::ALL.len());
}

#[test]
fn warn_and_confirm_only_for_gemini_free_and_deepseek() {
    for p in all_profiles() {
        let low = matches!(p.key, PrivacyKey::GeminiFree | PrivacyKey::DeepSeek);
        assert_eq!(p.warn, low, "{:?}", p.key);
        assert_eq!(p.confirm_once_per_session, low, "{:?}", p.key);
        assert_eq!(needs_confirmation(p), low);
    }
}

#[test]
fn ratings_match_plan_section_6() {
    let r = |id, t| profile_for(id, t).rating;
    assert_eq!(r(ProviderId::Anthropic, None), Rating::High);
    assert_eq!(r(ProviderId::OpenAI, None), Rating::High);
    assert_eq!(r(ProviderId::Google, Some(GeminiTier::Paid)), Rating::MediumHigh);
    assert_eq!(r(ProviderId::Google, Some(GeminiTier::Free)), Rating::Low);
    assert_eq!(r(ProviderId::OpenRouter, None), Rating::MediumHigh);
    assert_eq!(r(ProviderId::DeepSeek, None), Rating::Low);
    assert_eq!(r(ProviderId::ChatGptSignIn, None), Rating::Unknown);
}

#[test]
fn training_flags_match_plan() {
    let t = |id, tier| profile_for(id, tier).trains_on_api_data;
    assert_eq!(t(ProviderId::Anthropic, None), TrainsOnApiData::No);
    assert_eq!(t(ProviderId::OpenAI, None), TrainsOnApiData::No);
    assert_eq!(t(ProviderId::Google, Some(GeminiTier::Paid)), TrainsOnApiData::No);
    assert_eq!(t(ProviderId::Google, Some(GeminiTier::Free)), TrainsOnApiData::Yes);
    assert_eq!(t(ProviderId::OpenRouter, None), TrainsOnApiData::Varies);
    assert_eq!(t(ProviderId::DeepSeek, None), TrainsOnApiData::Unknown);
    assert_eq!(t(ProviderId::ChatGptSignIn, None), TrainsOnApiData::Unknown);
}

#[test]
fn unknown_gemini_tier_is_treated_as_free() {
    assert_eq!(PrivacyKey::from_provider(ProviderId::Google, None), PrivacyKey::GeminiFree);
    assert_eq!(PrivacyKey::from_provider(ProviderId::Google, Some(GeminiTier::Paid)), PrivacyKey::GeminiPaid);
    // tier ignored for other providers
    assert_eq!(PrivacyKey::from_provider(ProviderId::Anthropic, Some(GeminiTier::Free)), PrivacyKey::Anthropic);
}

#[test]
fn checked_on_parses_and_not_in_future_and_unverified_listed() {
    let now = Date::new(2026, 12, 5).unwrap(); // injected clock
    for p in all_profiles() {
        let d = Date::parse(&p.checked_on).expect("parses");
        assert!(d.days() <= now.days(), "{:?} is in the future", p.key);
    }
    assert!(!profile_for(ProviderId::DeepSeek, None).unverified.is_empty());
    assert!(profile_for(ProviderId::OpenRouter, None)
        .unverified
        .iter()
        .any(|u| u.contains("data_collection deny")));
    assert!(profile_for(ProviderId::OpenRouter, None).retention.contains("ONLY because the app always sends"));
}

#[test]
fn future_checked_on_is_a_problem() {
    let p = profile_for(ProviderId::Anthropic, None); // checked 2026-12-05
    let before = Date::new(2026, 12, 4).unwrap();
    assert_eq!(staleness(p, before), Staleness::FutureDate { days_ahead: 1 });
    assert!(staleness(p, before).is_problem());
    assert!(!staleness(p, before).is_stale());
    assert_eq!(stale_profiles(before).len(), PrivacyKey::ALL.len());
}

#[test]
fn validation_rejects_wrong_warn_flags() {
    for (idx, field) in [(0, "warn"), (0, "confirm_once_per_session"), (3, "warn"), (4, "confirm_once_per_session")] {
        let mut v = fixture();
        let cur = v["profiles"][idx][field].as_bool().unwrap();
        v["profiles"][idx][field] = serde_json::json!(!cur);
        assert!(matches!(parse_and_validate(&v.to_string()), Err(PrivacyError::BadWarnFlags(_))), "{idx} {field}");
    }
}

#[test]
fn validation_rejects_unknown_fields() {
    let mut v = fixture();
    v["profiles"][0]["extra"] = serde_json::json!(1);
    assert!(matches!(parse_and_validate(&v.to_string()), Err(PrivacyError::Json(_))));
    let mut v = fixture();
    v["other"] = serde_json::json!(1);
    assert!(matches!(parse_and_validate(&v.to_string()), Err(PrivacyError::Json(_))));
}

#[test]
fn validation_rejects_bad_urls() {
    for bad in ["https://", "https:///path", "https://exa mple.com/x", "https://a.com/ x", "http://a.com", "https://.com", "https://a_b.com"] {
        let mut v = fixture();
        v["profiles"][2]["sources"] = serde_json::json!([bad]);
        assert_eq!(parse_and_validate(&v.to_string()), Err(PrivacyError::BadSource(PrivacyKey::GeminiPaid)), "{bad}");
    }
    let mut v = fixture();
    v["profiles"][2]["sources"] = serde_json::json!(["https://a.io"]);
    assert!(parse_and_validate(&v.to_string()).is_ok());
}

#[test]
fn staleness_boundary() {
    let p = profile_for(ProviderId::Anthropic, None); // checked 2026-12-05
    let d = |y, m, dd| Date::new(y, m, dd).unwrap();
    // +90 days = 2027-03-05 : still fresh
    assert_eq!(staleness(p, d(2027, 3, 5)), Staleness::Fresh { age_days: 90 });
    // +91 days = 2027-03-06 : stale
    assert_eq!(staleness(p, d(2027, 3, 6)), Staleness::Stale { age_days: 91 });
    assert_eq!(staleness(p, d(2026, 12, 5)), Staleness::Fresh { age_days: 0 });
    assert!(stale_profiles(d(2027, 3, 5)).is_empty());
    assert_eq!(stale_profiles(d(2027, 3, 6)).len(), PrivacyKey::ALL.len());
}

#[test]
fn date_parse_and_leap() {
    assert!(Date::parse("2026-12-05").is_some());
    assert!(Date::parse("2026-13-05").is_none());
    assert!(Date::parse("2026-02-29").is_none());
    assert!(Date::parse("2028-02-29").is_some());
    assert!(Date::parse("2026/12/05").is_none());
    assert!(Date::parse("26-12-05").is_none());
    assert_eq!(Date::new(1970, 1, 1).unwrap().days(), 0);
    assert_eq!(Date::new(2000, 3, 1).unwrap().days() - Date::new(2000, 2, 28).unwrap().days(), 2);
}

fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../data/privacy.json")).unwrap()
}

#[test]
fn validation_rejects_missing_source() {
    let mut v = fixture();
    v["profiles"][0]["sources"] = serde_json::json!([]);
    assert_eq!(parse_and_validate(&v.to_string()), Err(PrivacyError::NoSources(PrivacyKey::Anthropic)));
}

#[test]
fn validation_rejects_bad_date() {
    let mut v = fixture();
    v["profiles"][1]["checked_on"] = serde_json::json!("05/12/2026");
    assert_eq!(parse_and_validate(&v.to_string()), Err(PrivacyError::BadDate(PrivacyKey::OpenAi)));
}

#[test]
fn validation_rejects_missing_and_duplicate_profile() {
    let mut v = fixture();
    v["profiles"].as_array_mut().unwrap().pop();
    assert_eq!(parse_and_validate(&v.to_string()), Err(PrivacyError::MissingProfile(PrivacyKey::ChatGptSignIn)));
    let mut v = fixture();
    let first = v["profiles"][0].clone();
    v["profiles"].as_array_mut().unwrap().push(first);
    assert_eq!(parse_and_validate(&v.to_string()), Err(PrivacyError::DuplicateProfile(PrivacyKey::Anthropic)));
}

#[test]
fn validation_rejects_non_https_source() {
    let mut v = fixture();
    v["profiles"][2]["sources"] = serde_json::json!(["http://x.example/p"]);
    assert_eq!(parse_and_validate(&v.to_string()), Err(PrivacyError::BadSource(PrivacyKey::GeminiPaid)));
}

#[test]
fn warning_keys_are_stable() {
    let k = |key| warning_text_keys(profile_for_key(key));
    assert_eq!(
        k(PrivacyKey::GeminiFree),
        vec![
            "privacy.rating.low",
            "privacy.trains.yes",
            "privacy.warn.gemini_free",
            "privacy.confirm.once_per_session",
            "privacy.checked_on",
            "privacy.unverified"
        ]
    );
    assert_eq!(
        k(PrivacyKey::DeepSeek),
        vec![
            "privacy.rating.low",
            "privacy.trains.unknown",
            "privacy.warn.deepseek",
            "privacy.confirm.once_per_session",
            "privacy.checked_on",
            "privacy.unverified"
        ]
    );
    assert_eq!(
        k(PrivacyKey::OpenRouter),
        vec![
            "privacy.rating.medium_high",
            "privacy.trains.varies",
            "privacy.checked_on",
            "privacy.unverified"
        ]
    );
    assert_eq!(
        k(PrivacyKey::OpenAi),
        vec!["privacy.rating.high", "privacy.trains.no", "privacy.checked_on"]
    );
}
