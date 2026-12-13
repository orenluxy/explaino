//! Declaration schema: the real file passes, broken variants fail with a clear message.

use netguard::{Declaration, NetguardError, KNOWN_PROVIDERS};

fn real() -> serde_json::Value {
    serde_json::from_str(netguard::DECLARATION_JSON).unwrap()
}

fn msg(v: &serde_json::Value) -> String {
    match Declaration::parse(&v.to_string()) {
        Ok(_) => panic!("declaration should have been rejected"),
        Err(NetguardError::Declaration(m)) => m,
        Err(e) => panic!("unexpected {e}"),
    }
}

#[test]
fn embedded_declaration_is_valid() {
    let d = Declaration::parse(netguard::DECLARATION_JSON).unwrap();
    assert_eq!(d.entries.len(), 11);
    assert!(netguard::declaration().is_ok());
}

#[test]
fn known_providers_match_contracts_source() {
    let src = include_str!("../../contracts/src/lib.rs");
    let start = src.find("pub enum ProviderId {").expect("ProviderId enum");
    let body = &src[start..];
    let body = &body[..body.find('}').unwrap()];
    let mut names: Vec<String> = Vec::new();
    for line in body.lines() {
        if let Some(i) = line.find("rename = \"") {
            let rest = &line[i + 10..];
            names.push(rest[..rest.find('"').unwrap()].to_string());
        }
    }
    let mut known: Vec<String> = KNOWN_PROVIDERS.iter().map(|s| s.to_string()).collect();
    names.sort();
    known.sort();
    assert_eq!(names, known, "KNOWN_PROVIDERS must equal contracts::ProviderId");
    // and every one has an entry
    let d = netguard::declaration().unwrap();
    for p in KNOWN_PROVIDERS {
        assert!(d.entries.iter().any(|e| e.provider.as_deref() == Some(p)), "no entry for provider {p}");
    }
}

#[test]
fn missing_purpose_is_rejected() {
    let mut v = real();
    v["entries"][0].as_object_mut().unwrap().remove("purpose");
    assert!(msg(&v).contains("purpose"));
}

#[test]
fn empty_hebrew_text_is_rejected() {
    let mut v = real();
    v["entries"][0]["purpose"]["he"] = "   ".into();
    assert!(msg(&v).contains("purpose"));
    let mut v = real();
    v["entries"][0]["when"]["he"] = "only english".into();
    assert!(msg(&v).contains("Hebrew"));
}

#[test]
fn duplicate_host_and_id_are_rejected() {
    let mut v = real();
    v["entries"][1]["host"] = "API.anthropic.com".into();
    assert!(msg(&v).contains("duplicate host"));
    let mut v = real();
    v["entries"][1]["id"] = "anthropic-api".into();
    assert!(msg(&v).contains("duplicate id"));
}

#[test]
fn wildcard_without_rule_is_rejected() {
    let mut v = real();
    v["entries"][3]["host"] = "*.deepseek.com".into();
    assert!(msg(&v).contains("wildcard"));
    // rule on a non-wildcard host is also refused
    let mut v = real();
    v["entries"][3]["wildcard_rule"] = "why".into();
    assert!(msg(&v).contains("wildcard_rule"));
    // bare TLD wildcard
    let mut v = real();
    v["entries"][3]["host"] = "*.com".into();
    v["entries"][3]["wildcard_rule"] = "x".into();
    assert!(msg(&v).contains("wildcard"));
}

#[test]
fn host_rules() {
    for bad in ["localhost", "a.localhost", "10.0.0.1", "Api.Openai.com", "api.openai.com.", "api openai.com", "http://x.com", "xn--é.com", ""] {
        let mut v = real();
        v["entries"][1]["host"] = bad.into();
        let _ = msg(&v);
    }
    // plain http for a normal host
    let mut v = real();
    v["entries"][1]["scheme"] = "http".into();
    assert!(msg(&v).contains("http is allowed only"));
    // loopback without a port range
    let mut v = real();
    v["entries"][5].as_object_mut().unwrap().remove("ports");
    assert!(msg(&v).contains("loopback"));
    // a non-127.0.0.1 IP
    let mut v = real();
    v["entries"][5]["host"] = "127.0.0.2".into();
    let _ = msg(&v);
}

#[test]
fn placeholder_rules() {
    let mut v = real();
    // the alive-ping entry is still a placeholder: giving it a real host without clearing the flag is refused
    let i = v["entries"].as_array().unwrap().iter().position(|e| e["id"] == "alive-ping").unwrap();
    v["entries"][i]["host"] = "alive.example.com".into();
    assert!(msg(&v).contains("placeholder"));
}

#[test]
fn unknown_provider_field_and_version() {
    let mut v = real();
    v["entries"][0]["provider"] = "nope".into();
    assert!(msg(&v).contains("unknown provider"));
    let mut v = real();
    v["entries"][0]["surprise"] = 1.into();
    assert!(msg(&v).contains("schema"));
    let mut v = real();
    v["version"] = 2.into();
    assert!(msg(&v).contains("version"));
    let mut v = real();
    v["entries"] = serde_json::json!([]);
    assert!(msg(&v).contains("no entries"));
    assert!(Declaration::parse("not json").is_err());
}
