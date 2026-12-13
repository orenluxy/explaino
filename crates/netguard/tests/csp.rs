//! CSP generation: golden output, channels, and the webview rule.

use netguard::{csp_connect_src, webview_connect_src, Channel};

#[test]
fn golden_direct_and_store() {
    let store = "https://api.anthropic.com https://api.openai.com \
https://generativelanguage.googleapis.com https://api.deepseek.com https://openrouter.ai http://127.0.0.1:*";
    // The update hosts (manifest page, release download, redirect target) are direct-only.
    let direct = format!("{store} https://orenluxy.github.io https://github.com https://release-assets.githubusercontent.com");
    // Placeholders (alive host, ChatGPT sign-in) are not in the CSP until decided.
    assert_eq!(csp_connect_src(Channel::Direct).unwrap(), direct);
    assert_eq!(csp_connect_src(Channel::Store).unwrap(), store);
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
