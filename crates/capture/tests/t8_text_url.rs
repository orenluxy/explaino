//! T8: text hygiene, browser URL cleaning, and a no-logging source scan.

use capture::blocklist::{Blocklist, Decision, WindowInfo};
use capture::selection_core::hygiene::{clean_text, decode_utf16_capped, utf16_until_nul, MAX_SELECTION_CHARS};
use capture::selection_core::url::{address_bar_query, browser_kind, clean_address_value, BrowserKind};

#[test]
fn t8_clean_text_table() {
    assert_eq!(clean_text("", 10), None);
    assert_eq!(clean_text(" \n\t", 10), None);
    assert_eq!(clean_text("\0\0", 10), None);
    let t = clean_text("a\0b\0c", 10).unwrap();
    assert_eq!((t.as_str(), t.truncated()), ("abc", false));
    let t = clean_text("שלום world", 4).unwrap();
    assert_eq!((t.as_str(), t.truncated()), ("שלום", true));
    let t = clean_text("😀😀😀", 2).unwrap();
    assert_eq!(t.as_str(), "😀😀");
    let t = clean_text("exact", 5).unwrap();
    assert!(!t.truncated());
    assert_eq!(MAX_SELECTION_CHARS, 20_000);
}

#[test]
fn t8_utf16_decoding() {
    let u: Vec<u16> = "ab\0cd".encode_utf16().collect();
    assert_eq!(utf16_until_nul(&u), &u[..2]);
    let t = decode_utf16_capped(&[0x61, 0xD800, 0x62], 10).unwrap();
    assert_eq!(t.as_str(), "a\u{FFFD}b", "unpaired surrogate replaced");
    let big: Vec<u16> = "x".repeat(100).encode_utf16().collect();
    let t = decode_utf16_capped(&big, 10).unwrap();
    assert_eq!((t.char_count(), t.truncated()), (10, true));
    // Many NULs then text beyond the read limit: cut is still reported.
    let mut tricky = vec![0u16; 30];
    tricky.extend("abc".encode_utf16());
    let t = decode_utf16_capped(&tricky, 10);
    assert_eq!(t, None, "only NULs inside the limit");
}

#[test]
fn t8_browser_kinds() {
    assert_eq!(browser_kind("chrome.exe"), Some(BrowserKind::Chromium));
    assert_eq!(browser_kind("MSEDGE.EXE"), Some(BrowserKind::Chromium));
    assert_eq!(browser_kind("firefox.exe"), Some(BrowserKind::Firefox));
    assert_eq!(browser_kind("notepad.exe"), None);
    assert_eq!(address_bar_query(BrowserKind::Chromium).class_name, Some("OmniboxViewViews"));
    assert_eq!(address_bar_query(BrowserKind::Firefox).automation_id, Some("urlbar-input"));
}

#[test]
fn t8_address_value_table() {
    let ok = [
        ("https://example.com/a?b=1#c", "https://example.com/a"),
        ("example.com/reset?token=abc123", "https://example.com/reset"),
        ("example.com#frag", "https://example.com"),
        ("HTTP://Example.com", "http://Example.com"),
        ("example.com/path", "https://example.com/path"),
        ("mail.google.com", "https://mail.google.com"),
        ("localhost:3000/x", "https://localhost:3000/x"),
        ("192.168.1.1:8080", "https://192.168.1.1:8080"),
        ("[::1]:8080/", "https://[::1]:8080/"),
        ("https://user:pass@bank.com/x", "https://bank.com/x"),
        ("דוגמה.co.il/דף", "https://דוגמה.co.il/דף"),
    ];
    for (raw, want) in ok {
        assert_eq!(clean_address_value(raw, false).as_deref(), Some(want), "{raw}");
    }
    let none = [
        "",
        "   ",
        "how to bake bread",
        "about:blank",
        "chrome://settings",
        "edge://newtab",
        "file:///C:/Users/x/secret.txt",
        "javascript:alert(1)",
        "view-source:https://x.com",
        "data:text/html,hi",
        "mailto:someone@example.com",
        "word",
        "https://",
        "https://bad host.com",
        "-bad.com",
        "x.com:99999999",
        "a\u{0007}b.com",
    ];
    for raw in none {
        assert_eq!(clean_address_value(raw, false), None, "{raw:?}");
    }
    let long = format!("https://x.com/{}", "a".repeat(3000));
    assert_eq!(clean_address_value(&long, false), None);
    // The user is typing in the bar: unsure.
    assert_eq!(clean_address_value("https://example.com", true), None);
}

#[test]
fn t8_scheme_less_url_still_hits_the_url_blocklist() {
    // Chromium hides "https://"; without the prefix the `*://wellsfargo.com*` rule would miss.
    let url = clean_address_value("wellsfargo.com/login", false);
    let bl = Blocklist::from_rules(&[]).unwrap();
    let w = WindowInfo { process_name: "chrome.exe".into(), title: "Sign in".into(), url };
    assert!(matches!(bl.check(&w), Decision::Block(_)));
}

#[test]
fn t8_no_logging_in_selection_sources() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let files = [
        "selection.rs",
        "uia.rs",
        "selection_core/mod.rs",
        "selection_core/clipboard.rs",
        "selection_core/flow.rs",
        "selection_core/hygiene.rs",
        "selection_core/password.rs",
        "selection_core/url.rs",
    ];
    for f in files {
        let src = std::fs::read_to_string(format!("{dir}/{f}")).unwrap();
        for bad in ["println!", "eprintln!", "print!(", "eprint!(", "dbg!", "log::", "tracing::", "OutputDebugString"] {
            assert!(!src.contains(bad), "{f} contains {bad}");
        }
    }
}
