//! CSP generation: golden output, channels, and the webview rule.

use netguard::{csp_connect_src, webview_connect_src, Channel};

#[test]
fn golden_direct_and_store() {
    let expected = "https://api.anthropic.com https://api.openai.com \
https://generativelanguage.googleapis.com https://api.deepseek.com https://openrouter.ai http://127.0.0.1:*";
    // Placeholders (alive host, ChatGPT sign-in) are not in the CSP until decided. The update hosts never are:
    // only Rust code talks to them.
    assert_eq!(csp_connect_src(Channel::Direct).unwrap(), expected);
    assert_eq!(csp_connect_src(Channel::Store).unwrap(), expected);
}

#[test]
fn update_hosts_are_never_in_a_webview_csp() {
    let conf = include_str!("../../../src-tauri/tauri.conf.json");
    for h in ["github.com", "githubusercontent.com", "github.io"] {
        assert!(!csp_connect_src(Channel::Direct).unwrap().contains(h), "{h} in generated CSP");
        assert!(!webview_connect_src().contains(h), "{h} in webview CSP");
        assert!(!conf.contains(h), "{h} in tauri.conf.json");
    }
}

#[test]
fn webview_value_is_fixed_and_matches_tauri_conf() {
    assert_eq!(webview_connect_src(), "ipc: http://ipc.localhost");
    let conf = include_str!("../../../src-tauri/tauri.conf.json");
    let want = format!("connect-src {}", webview_connect_src());
    assert!(conf.contains(&format!("{want};")), "tauri.conf.json CSP must contain `{want};`");
    // and the webview CSP never lists a provider host
    for e in &netguard::declaration().unwrap().entries {
        assert!(!conf.contains(&e.host) || e.placeholder, "tauri.conf.json must not mention {}", e.host);
    }
}

#[test]
fn csp_never_lists_localhost_name_or_wildcard_star_host() {
    let csp = csp_connect_src(Channel::Direct).unwrap();
    assert!(!csp.contains("localhost"));
    assert!(!csp.contains("://*"));
    assert!(!csp.contains("'unsafe"));
}
