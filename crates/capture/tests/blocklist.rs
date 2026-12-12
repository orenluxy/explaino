use capture::blocklist::{
    default_entries, BlockedRectError, Blocklist, BlocklistError, Decision, WindowInfo, WindowInfoWithRect,
};
use contracts::{BlockAction, BlockRule, Rect};

fn win(process: &str, title: &str, url: Option<&str>) -> WindowInfo {
    WindowInfo { process_name: process.into(), title: title.into(), url: url.map(String::from) }
}

fn rule(pattern: &str, action: BlockAction) -> BlockRule {
    BlockRule { pattern: pattern.into(), action }
}

fn kind(d: &Decision) -> &'static str {
    match d {
        Decision::Allow => "allow",
        Decision::AskFirst(_) => "ask",
        Decision::Block(_) => "block",
    }
}

fn bl(rules: &[BlockRule]) -> Blocklist {
    Blocklist::from_rules(rules).expect("rules must load")
}

#[test]
fn default_list_loads_and_every_entry_has_a_reason() {
    let entries = default_entries().expect("default list must parse");
    assert!(entries.len() >= 15, "default list too small: {}", entries.len());
    for e in &entries {
        assert!(!e.pattern.trim().is_empty(), "empty pattern");
        assert!(!e.reason.trim().is_empty(), "entry without reason: {}", e.pattern);
    }
}

#[test]
fn default_list_covers_required_categories() {
    let entries = default_entries().expect("default list must parse");
    let never = |needle: &str| {
        entries.iter().any(|e| e.action == BlockAction::Never && e.pattern.to_lowercase().contains(needle))
    };
    for pm in ["1password", "bitwarden", "keepass", "lastpass", "dashlane", "nordpass", "enpass", "roboform", "keeper", "proton pass"] {
        assert!(never(pm), "password manager missing as never: {pm}");
    }
    for bank in ["bank", "בנק", "leumi", "לאומי", "hapoalim", "הפועלים", "discount", "דיסקונט", "mizrahi", "מזרחי", "chase", "wells fargo", "paypal"] {
        assert!(never(bank), "banking entry missing as never: {bank}");
    }
    let ask = |needle: &str| {
        entries.iter().any(|e| e.action == BlockAction::AskFirst && e.pattern.to_lowercase().contains(needle))
    };
    for mail in ["outlook", "olk", "gmail", "yahoo mail", "proton mail", "thunderbird"] {
        assert!(ask(mail), "mail entry missing as ask_first: {mail}");
    }
}

#[test]
fn table_process_title_url_matches() {
    let b = bl(&[rule("notepad.exe", BlockAction::Never), rule("*example-bank.test*", BlockAction::Never)]);
    // (process, title, url, expected kind)
    let table: &[(&str, &str, Option<&str>, &str)] = &[
        ("KeePass.exe", "Database", None, "block"),          // default process glob, .exe present
        ("keepass", "Database", None, "block"),              // .exe absent still matches
        ("KEEPASSXC.EXE", "x", None, "block"),               // case-insensitive
        ("1Password.exe", "Vault", None, "block"),           // default password manager
        ("chrome.exe", "Inbox", None, "allow"),
        ("Notepad.EXE", "todo.txt", None, "block"),          // user rule, case + .exe tolerant
        ("notepad", "todo.txt", None, "block"),
        ("chrome.exe", "Sign PASSWORD reset", None, "block"), // title match, case-insensitive
        ("chrome.exe", "My Notes", Some("https://www.example-bank.test/acct"), "block"), // URL match
        ("chrome.exe", "My Notes", Some("https://example.test/"), "allow"),
        ("chrome.exe", "My Notes", None, "allow"),
    ];
    for (p, t, u, want) in table {
        let got = kind(&b.check(&win(p, t, *u)));
        assert_eq!(got, *want, "process={p} title={t} url={u:?}");
    }
}

#[test]
fn hebrew_titles_match() {
    let b = bl(&[]);
    let table: &[(&str, &str, &str)] = &[
        ("chrome.exe", "ניהול סיסמאות - דפדפן", "block"),
        ("chrome.exe", "בנק הפועלים - כניסה", "block"),
        ("chrome.exe", "תלוש שכר מאי", "ask"),
        ("chrome.exe", "מסמך חדש", "allow"),
        ("chrome.exe", "בלנק", "allow"),
    ];
    for (p, t, want) in table {
        assert_eq!(kind(&b.check(&win(p, t, None))), *want, "title={t}");
    }
}

#[test]
fn glob_question_mark_and_star_positions() {
    let b = bl(&[rule("app?.exe", BlockAction::Never), rule("*.secret", BlockAction::Never)]);
    assert_eq!(kind(&b.check(&win("app1.exe", "", None))), "block");
    assert_eq!(kind(&b.check(&win("app12.exe", "", None))), "allow", "? is exactly one char");
    assert_eq!(kind(&b.check(&win("x", "vault.secret", None))), "block", "star before a literal suffix");
    assert_eq!(kind(&b.check(&win("x", "vault.secrets", None))), "allow");
}

#[test]
fn precedence_block_beats_ask_beats_allow() {
    // user allow cannot override a default block
    let b = bl(&[rule("keepass*", BlockAction::Allow)]);
    assert_eq!(kind(&b.check(&win("KeePass.exe", "", None))), "block", "default block is not overridable");

    // user allow overrides a default ask_first (mail client)
    let b = bl(&[rule("outlook*", BlockAction::Allow)]);
    assert_eq!(kind(&b.check(&win("outlook.exe", "Inbox", None))), "allow");

    // without the user rule the default ask_first holds
    let b = bl(&[]);
    assert_eq!(kind(&b.check(&win("outlook.exe", "Inbox", None))), "ask");

    // user never over default ask_first -> block
    let b = bl(&[rule("outlook*", BlockAction::Never)]);
    assert_eq!(kind(&b.check(&win("outlook.exe", "Inbox", None))), "block");

    // user ask_first beats user allow on the same window
    let b = bl(&[rule("notepad*", BlockAction::Allow), rule("*todo*", BlockAction::AskFirst)]);
    assert_eq!(kind(&b.check(&win("notepad.exe", "todo list", None))), "ask");

    // default block + default ask on one window -> block
    let b = bl(&[]);
    assert_eq!(kind(&b.check(&win("keepass.exe", "payroll", None))), "block");
}

#[test]
fn reasons_are_carried_into_decisions() {
    let b = bl(&[]);
    match b.check(&win("bitwarden.exe", "", None)) {
        Decision::Block(reason) => assert!(reason.contains("Bitwarden"), "reason: {reason}"),
        other => panic!("expected block, got {other:?}"),
    }
}

#[test]
fn pathological_pattern_returns_quickly() {
    // Classic backtracking bomb: many stars and a final char that never occurs.
    let pattern = format!("{}b", "*a".repeat(30));
    let b = bl(&[rule(&pattern, BlockAction::Never)]);
    let text = "a".repeat(20_000);
    let start = std::time::Instant::now();
    let got = b.check(&win("x", &text, None));
    let elapsed = start.elapsed();
    assert_eq!(kind(&got), "allow", "no 'b' in text, so no match");
    assert!(elapsed.as_secs() < 2, "glob took {elapsed:?}");
}

#[test]
fn empty_user_pattern_is_refused_not_ignored() {
    assert_eq!(Blocklist::from_rules(&[rule("   ", BlockAction::Never)]).unwrap_err(), BlocklistError::EmptyPattern);
}

fn frame_win(process: &str, title: &str, rect: Option<Rect>) -> WindowInfoWithRect {
    WindowInfoWithRect { info: win(process, title, None), rect }
}

#[test]
fn blocked_rects_returns_only_blocked_windows() {
    let r1 = Rect { x: -1920, y: -40, width: 800, height: 600 };
    let r2 = Rect { x: 0, y: 0, width: 1920, height: 1080 };
    let r3 = Rect { x: 10, y: 10, width: 300, height: 200 };
    let frame = vec![
        frame_win("KeePass.exe", "db", Some(r1)),
        frame_win("chrome.exe", "news", Some(r2)),
        frame_win("outlook.exe", "Inbox", Some(r3)), // ask_first: not a block, not masked
    ];
    let got = bl(&[]).blocked_rects(&frame).expect("all blocked rectangles known");
    assert_eq!(got, vec![r1]);
}

#[test]
fn blocked_window_with_unknown_rect_is_refused() {
    let r = Rect { x: 0, y: 0, width: 10, height: 10 };
    let frame = vec![
        frame_win("chrome.exe", "news", None),       // allowed, unknown rect is fine
        frame_win("keepass.exe", "db", Some(r)),
        frame_win("1password.exe", "vault", None),   // blocked, unknown -> refuse
    ];
    assert_eq!(
        bl(&[]).blocked_rects(&frame).unwrap_err(),
        BlockedRectError::UnknownRect { index: 2 }
    );
}

#[test]
fn empty_frame_has_no_rects() {
    assert_eq!(bl(&[]).blocked_rects(&[]).unwrap(), Vec::<Rect>::new());
}

// ---- review fixes: unicode folding, basename, degenerate rects, .exe-only wildcard ----

#[test]
fn unicode_obfuscation_is_folded_before_matching() {
    let b = bl(&[]);
    let titles = [
        "Ban\u{200B}k Leumi",       // zero-width space
        "\u{FF22}\u{FF21}\u{FF2E}\u{FF2B}", // full-width BANK
        "\u{05E1}\u{05B4}\u{05D9}\u{05E1}\u{05B0}\u{05DE}\u{05B8}\u{05D4}", // סִיסְמָה (niqqud)
        "\u{05D1}\u{05E0}\u{200F}\u{05E7}", // בנ RLM ק
        "pass\u{00AD}word",        // soft hyphen
        "pass\u{200D}wo\u{200C}rd", // ZWJ / ZWNJ
        "\u{FEFF}bank",             // BOM
        "\u{202E}knab\u{202C}bank", // bidi override
        "pa\u{2060}ssword",         // word joiner
    ];
    for t in titles {
        assert_eq!(kind(&b.check(&win("chrome.exe", t, None))), "block", "title={t:?}");
    }
    // process name too
    assert_eq!(kind(&b.check(&win("Kee\u{200B}Pass.exe", "x", None))), "block");
    // user patterns are folded too
    let b = bl(&[rule("*\u{FF53}ecret\u{200B}*", BlockAction::Never)]);
    assert_eq!(kind(&b.check(&win("x", "my secret", None))), "block");
    // folding must not create false positives
    assert_eq!(kind(&bl(&[]).check(&win("chrome.exe", "pass word", None))), "allow");
}

#[test]
fn process_is_matched_by_basename() {
    let b = bl(&[rule("notepad", BlockAction::Never)]);
    assert_eq!(kind(&b.check(&win(r"C:\Program Files\KeePass\KeePass.exe", "Database", None))), "block");
    assert_eq!(kind(&b.check(&win("/opt/keepass/KeePass.exe", "Database", None))), "block");
    assert_eq!(kind(&b.check(&win("notepad.exe ", "x", None))), "block", "trailing space");
    assert_eq!(kind(&b.check(&win(r"C:\Windows\notepad.exe", "x", None))), "block");
    // directory names must not match
    assert_eq!(kind(&b.check(&win(r"C:\keepass\calc.exe", "x", None))), "allow");
}

#[test]
fn default_list_widened() {
    let b = bl(&[]);
    let table: &[(&str, &str, &str)] = &[
        ("msedge.exe", "Inbox - Outlook", "ask"),
        ("olk.exe", "Mail", "ask"),
        ("chrome.exe", "Yahoo Mail", "ask"),
        ("chrome.exe", "Proton Mail", "ask"),
        ("NordPass.exe", "x", "block"),
        ("enpass.exe", "x", "block"),
        ("RoboForm.exe", "x", "block"),
        ("keeper.exe", "x", "block"),
        ("ProtonPass.exe", "x", "block"),
        ("chrome.exe", "Chase - Accounts", "block"),
        ("chrome.exe", "Wells Fargo", "block"),
        ("chrome.exe", "PayPal: Summary", "block"),
        ("chrome.exe", "Bank Leumi", "block"),
        ("chrome.exe", "בנק לאומי", "block"),
        ("chrome.exe", "Hapoalim", "block"),
        ("chrome.exe", "Mizrahi Tefahot", "block"),
        ("chrome.exe", "מזרחי טפחות", "block"),
        ("chrome.exe", "Discount", "block"),
        ("chrome.exe", "דיסקונט", "block"),
    ];
    for (p, t, want) in table {
        assert_eq!(kind(&b.check(&win(p, t, None))), *want, "process={p} title={t}");
    }
}

#[test]
fn degenerate_blocked_rects_are_unknown() {
    let bad = [
        Rect { x: 0, y: 0, width: 0, height: 0 },
        Rect { x: 0, y: 0, width: 0, height: 10 },
        Rect { x: 0, y: 0, width: 10, height: 0 },
        Rect { x: i32::MAX, y: 0, width: 1, height: 1 },
        Rect { x: 0, y: i32::MAX, width: 1, height: 1 },
        Rect { x: 0, y: 0, width: u32::MAX, height: 1 },
        Rect { x: 0, y: 0, width: 1, height: u32::MAX },
    ];
    for r in bad {
        let frame = vec![frame_win("keepass.exe", "db", Some(r))];
        assert_eq!(
            bl(&[]).blocked_rects(&frame).unwrap_err(),
            BlockedRectError::UnknownRect { index: 0 },
            "rect {r:?}"
        );
    }
    // exactly touching i32::MAX is fine
    let ok = Rect { x: i32::MAX - 1, y: 0, width: 1, height: 1 };
    assert_eq!(bl(&[]).blocked_rects(&[frame_win("keepass.exe", "db", Some(ok))]).unwrap(), vec![ok]);
    // degenerate rect of an ALLOWED window is ignored
    let frame = vec![frame_win("chrome.exe", "news", Some(Rect { x: 0, y: 0, width: 0, height: 0 }))];
    assert!(bl(&[]).blocked_rects(&frame).unwrap().is_empty());
}

#[test]
fn exe_only_wildcard_pattern_is_refused() {
    for p in ["*.exe", "**.exe", " *.EXE "] {
        assert_eq!(
            Blocklist::from_rules(&[rule(p, BlockAction::Never)]).unwrap_err(),
            BlocklistError::ExeOnlyWildcard,
            "pattern {p:?}"
        );
    }
    // a normal wildcard exe pattern still works
    let b = bl(&[rule("my*.exe", BlockAction::Never)]);
    assert_eq!(kind(&b.check(&win("myapp.exe", "", None))), "block");
    assert_eq!(kind(&b.check(&win("other.exe", "", None))), "allow");
}

// ---- second review ----

#[test]
fn bank_urls_match_without_path_slash() {
    let b = bl(&[]);
    for u in [
        "https://chase.com",
        "https://www.chase.com",
        "https://www.chase.com:443/x",
        "https://www.chase.com?a=1",
        "https://wellsfargo.com",
        "https://www.wellsfargo.com?x",
        "https://paypal.com",
        "https://www.paypal.com:443",
        "https://www.leumi.co.il",
        "https://www.bankhapoalim.co.il?x",
        "https://www.discountbank.co.il",
        "https://www.mizrahi-tefahot.co.il:443",
    ] {
        assert_eq!(kind(&b.check(&win("chrome.exe", "Home", Some(u)))), "block", "url={u}");
    }
    // host boundary: a different host that merely ends with the same letters stays allowed
    assert_eq!(kind(&b.check(&win("chrome.exe", "Home", Some("https://notchase.com")))), "allow");
}

#[test]
fn whitespace_runs_collapse() {
    let b = bl(&[]);
    for t in ["Sign  in", "Sign\tin", "Sign\nin", "Sign \u{00A0} in", "Sign\u{3000}in", "Wells  Fargo", "Wells\t\nFargo", "Wells\u{00A0}Fargo"] {
        assert_ne!(kind(&b.check(&win("chrome.exe", t, None))), "allow", "title={t:?}");
    }
    assert_eq!(kind(&b.check(&win("chrome.exe", "Wells\u{00A0}Fargo", None))), "block");
}

#[test]
fn user_process_pattern_with_path_matches_basename() {
    for p in [r"C:\Tools\foo.exe", "/opt/tools/foo.exe", r"C:\Tools\foo"] {
        let b = bl(&[rule(p, BlockAction::Never)]);
        assert_eq!(kind(&b.check(&win(r"D:\other\FOO.EXE", "x", None))), "block", "pattern={p}");
        assert_eq!(kind(&b.check(&win("bar.exe", "x", None))), "allow", "pattern={p}");
    }
}

#[test]
fn nbsp_title_and_fullwidth_zwsp_url_are_folded() {
    let b = bl(&[rule("*my vault*", BlockAction::Never)]);
    assert_eq!(kind(&b.check(&win("x", "my\u{00A0}vault", None))), "block");
    let b = bl(&[rule("*://secret.test*", BlockAction::Never)]);
    let u = "https\u{FF1A}//sec\u{200B}ret.test/a"; // fullwidth colon + ZWSP
    assert_eq!(kind(&b.check(&win("x", "t", Some(u)))), "block");
    let u = "\u{FF48}ttps://secret.test/a"; // fullwidth h
    assert_eq!(kind(&b.check(&win("x", "t", Some(u)))), "block");
}
