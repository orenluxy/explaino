//! Allow/deny table against the embedded declaration, direct channel and store channel.

use netguard::{check_url, Channel, Declaration, Decision, DenyReason as R, Guard, NetguardError};

fn guard(ch: Channel) -> Guard {
    Guard::new(Declaration::parse(netguard::DECLARATION_JSON).unwrap(), ch)
}

fn verdict(g: &Guard, url: &str) -> Result<String, R> {
    match g.check_url(url) {
        Ok(v) => Ok(v.entry_id),
        Err(NetguardError::Denied(r)) => Err(r),
        Err(e) => panic!("unexpected {e}"),
    }
}

#[test]
fn url_table() {
    let g = guard(Channel::Direct);
    let allow: &[(&str, &str)] = &[
        ("https://api.anthropic.com/v1/messages", "anthropic-api"),
        ("https://api.openai.com/v1/chat/completions", "openai-api"),
        ("https://generativelanguage.googleapis.com/v1beta/models/x:generateContent", "google-gemini-api"),
        ("https://api.deepseek.com/chat/completions", "deepseek-api"),
        ("https://openrouter.ai/api/v1/chat/completions", "openrouter-api"),
        ("https://openrouter.ai:443/api/v1/auth/keys", "openrouter-api"),
        ("HTTPS://API.OPENAI.COM/v1", "openai-api"),          // case is not a trick: DNS is case-insensitive
        ("https://api.openai.com", "openai-api"),
        ("https://api.openai.com/?a=b#c", "openai-api"),
        ("http://127.0.0.1:53211/callback?code=x&state=y", "openrouter-oauth-loopback"),
        ("http://127.0.0.1:1024/", "openrouter-oauth-loopback"),
        ("http://127.0.0.1:65535/", "openrouter-oauth-loopback"),
    ];
    for (u, id) in allow {
        assert_eq!(verdict(&g, u), Ok(id.to_string()), "should allow {u}");
    }
    let deny: &[(&str, R)] = &[
        ("https://api.openai.com@evil.com/", R::UserInfo),
        ("https://user:pw@api.openai.com/", R::UserInfo),
        ("https://api.openai.com.evil.com/", R::HostNotAllowed),
        ("https://evil.com/api.openai.com", R::HostNotAllowed),
        ("https://evil.com#@api.openai.com/", R::HostNotAllowed),
        ("https://evil.com\\@api.openai.com/", R::Malformed),
        ("https://api.openai.com./v1", R::TrailingDot),
        ("https://api.openai.com:8443/v1", R::Port),
        ("https://api.openai.com:/v1", R::Malformed),
        ("https://api.openai.com:0/v1", R::Malformed),
        ("https://api.openai.com:99999/v1", R::Malformed),
        ("https://api.openai.com:44a/v1", R::Malformed),
        ("http://api.openai.com/v1", R::Scheme),
        ("ftp://api.openai.com/", R::Scheme),
        ("wss://api.openai.com/", R::Scheme),
        ("//api.openai.com/v1", R::Malformed),
        ("api.openai.com/v1", R::Malformed),
        ("", R::Malformed),
        ("https://", R::Malformed),
        ("https:///v1", R::Malformed),
        ("https://api.openai.com /v1", R::Malformed),
        ("https://api.openai.com\t/v1", R::Malformed),
        ("https://api.openai.com%2f.evil.com/", R::Malformed),
        ("https://xn--pi-api-openai-9d0e.com/", R::HostNotAllowed), // punycode look-alike: not exact
        ("https://api.opena\u{0131}.com/", R::NonAscii),            // dotless i
        ("https://api.openai.com\u{FF0E}evil.com/", R::NonAscii),   // fullwidth dot
        ("https://127.0.0.1/", R::Scheme),
        ("https://127.0.0.1:53211/", R::Scheme),                    // loopback is http-only
        ("http://127.0.0.1/", R::Port),                             // port 80 is outside the range
        ("http://127.0.0.1:1023/", R::Port),
        ("http://127.1:53211/", R::IpLiteral),
        ("http://2130706433:53211/", R::IpLiteral),
        ("http://0x7f000001:53211/", R::IpLiteral),
        ("http://0x7f.0.0.1:53211/", R::IpLiteral),
        ("http://017700000001:53211/", R::IpLiteral),
        ("http://127.0.0.2:53211/", R::IpLiteral),
        ("http://[::1]:53211/", R::IpLiteral),
        ("http://[::ffff:127.0.0.1]:53211/", R::IpLiteral),
        ("http://::1/", R::IpLiteral),
        ("https://8.8.8.8/", R::IpLiteral),
        ("https://169.254.169.254/latest/meta-data", R::IpLiteral),
        ("https://10.0.0.1/", R::IpLiteral),
        ("http://localhost:53211/callback", R::Localhost),
        ("http://LOCALHOST:53211/", R::Localhost),
        ("http://foo.localhost:53211/", R::Localhost),
        ("https://openrouter.ai.evil.com/", R::HostNotAllowed),
        ("https://evilopenrouter.ai/", R::HostNotAllowed),
        ("https://sub.api.openai.com/", R::HostNotAllowed),         // no wildcard unless declared
        ("https://googleapis.com/", R::HostNotAllowed),
        ("https://www.googleapis.com/", R::HostNotAllowed),
        ("https://api.openai.com..evil.com/", R::Malformed),
        ("https://.api.openai.com/", R::Malformed),
        ("https://api.openai.com\u{0}/", R::Malformed),
    ];
    for (u, r) in deny {
        assert_eq!(verdict(&g, u), Err(*r), "should deny {u}");
    }
    assert!(allow.len() + deny.len() >= 25);
}

#[test]
fn placeholders_never_allow() {
    let g = guard(Channel::Direct);
    assert_eq!(verdict(&g, "https://tbd-alive-host/ping"), Err(R::PlaceholderHost));
    assert_eq!(verdict(&g, "https://TBD-chatgpt-signin-host/"), Err(R::PlaceholderHost));
}

#[test]
fn split_parts_api() {
    let g = guard(Channel::Direct);
    assert_eq!(g.is_allowed("api.openai.com", "https", 443), Decision::Allow { entry_id: "openai-api".into() });
    assert_eq!(g.is_allowed("api.openai.com", "http", 443), Decision::Deny(R::Scheme));
    assert_eq!(g.is_allowed("api.openai.com", "https", 80), Decision::Deny(R::Port));
    assert_eq!(g.is_allowed("api.openai.com@evil.com", "https", 443), Decision::Deny(R::Malformed));
    assert_eq!(g.is_allowed("api.openai.com.", "https", 443), Decision::Deny(R::TrailingDot));
    assert_eq!(g.is_allowed("", "https", 443), Decision::Deny(R::Malformed));
    assert!(netguard::is_allowed("api.anthropic.com", "https", 443).is_allow());
    assert!(!netguard::is_allowed("evil.com", "https", 443).is_allow());
}

#[test]
fn free_function_check_matches_guard() {
    assert!(check_url("https://api.deepseek.com/x").is_ok());
    assert!(netguard::check("https://api.deepseek.com.evil.com/x").is_err());
    let v = netguard::check("HTTPS://Api.DeepSeek.com:443/a?b=1#c").unwrap();
    assert_eq!(v.host, "api.deepseek.com");
    assert_eq!(v.port, 443);
    assert_eq!(v.path_and_query, "/a?b=1#c");
    assert_eq!(v.url, "HTTPS://Api.DeepSeek.com:443/a?b=1#c");
}

#[test]
fn store_channel_drops_direct_only_entries() {
    // The update hosts (manifest page, release download, redirect target) are `direct` only: the
    // Store build must refuse each of them for the channel reason.
    let d = Declaration::parse(netguard::DECLARATION_JSON).unwrap();
    let direct = Guard::new(d.clone(), Channel::Direct);
    let store = Guard::new(d, Channel::Store);
    for u in [
        "https://orenluxy.github.io/p/stable/latest.json",
        "https://github.com/o/r/releases/download/v1.0.0/a.exe",
        "https://release-assets.githubusercontent.com/github-production-release-asset/1/x?sig=y",
    ] {
        assert!(direct.check_url(u).is_ok(), "{u}");
        assert_eq!(store.check_url(u), Err(NetguardError::Denied(R::ChannelExcluded)), "{u}");
    }
    // Exactly these update hosts: look-alikes and sibling hosts stay refused.
    for u in [
        "https://objects.githubusercontent.com/x",
        "https://raw.githubusercontent.com/x",
        "https://api.github.com/x",
        "https://github.com.evil.example/x",
        "https://evil.github.io/x",
        "http://github.com/x",
    ] {
        assert!(direct.check_url(u).is_err(), "{u}");
    }
    // providers stay allowed in the Store build
    assert!(store.check_url("https://api.openai.com/v1").is_ok());
}

#[test]
fn wildcard_matches_exactly_one_label_when_declared() {
    let json = netguard::DECLARATION_JSON.replace(
        "\"host\": \"api.deepseek.com\",",
        "\"host\": \"*.deepseek.test\",\n      \"wildcard_rule\": \"one label under deepseek.test, for regional endpoints\",",
    );
    let g = Guard::new(Declaration::parse(&json).unwrap(), Channel::Direct);
    assert!(g.check_url("https://eu.deepseek.test/x").is_ok());
    assert!(g.check_url("https://a.b.deepseek.test/x").is_err());
    assert!(g.check_url("https://deepseek.test/x").is_err());
    assert!(g.check_url("https://eu.deepseek.test.evil.com/x").is_err());
    assert!(g.check_url("https://evildeepseek.test/x").is_err());
}
