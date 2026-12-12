use capture::redact::{redact_text, Kind, RedactOptions};
use std::time::{Duration, Instant};

fn r(t: &str) -> capture::redact::Redaction {
    redact_text(t, &RedactOptions::default())
}

#[test]
fn card_luhn_checked_and_surrounding_text_kept() {
    let x = r("pay 4111 1111 1111 1111 now");
    assert_eq!(x.text, "pay [REDACTED:card] now");
    assert_eq!(x.spans[0].kind, Kind::Card);
    // same digits, broken checksum: untouched
    assert!(r("pay 4111 1111 1111 1112 now").spans.is_empty());
    assert_eq!(r("4111-1111-1111-1111").text, "[REDACTED:card]");
    assert_eq!(r("378282246310005").text, "[REDACTED:card]");
}

#[test]
fn israeli_id_checksum() {
    assert_eq!(r("ת.ז. 123456782 שלום").text, "ת.ז. [REDACTED:id] שלום");
    assert!(r("order 123456783").spans.is_empty());
    assert!(r("000000000").spans.is_empty());
    // glued to a longer token: not an id
    assert!(r("x123456782").spans.is_empty());
    assert!(r("123456782.50").spans.is_empty());
}

#[test]
fn iban_mod97() {
    assert_eq!(r("to GB82 WEST 1234 5698 7654 32 ok").text, "to [REDACTED:iban] ok");
    assert_eq!(r("DE89370400440532013000").text, "[REDACTED:iban]");
    assert!(r("DE89370400440532013001").spans.is_empty());
}

#[test]
fn keys_and_tokens() {
    for t in [
        "AKIAIOSFODNN7EXAMPLE",
        "ghp_aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6",
        concat!("xo", "xb-123456789012-aBcDeFgHiJkLmNoPqRsTuVwX"), // split so secret scanners do not flag the fake
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        "sk-proj-Ab3dE6gH9jK2mN5pQ8sT1vW4yZ",
    ] {
        let x = r(&format!("key={t} end"));
        assert_eq!(x.text, "key=[REDACTED:key] end", "{t}");
    }
    assert!(r("sk-learn is a library").spans.is_empty());
}

#[test]
fn private_key_block_whole() {
    let x = r("a\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\nkqhkiG9w0BAQE\n-----END PRIVATE KEY-----\nb");
    assert_eq!(x.text, "a\n[REDACTED:private_key]\nb");
    // truncated block (no END): masked to the end
    let y = r("x -----BEGIN RSA PRIVATE KEY-----\nMIIEvQIBADANBg");
    assert_eq!(y.text, "x [REDACTED:private_key]");
    // a public certificate is not a private key
    assert!(r("-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----").spans.is_empty());
}

#[test]
fn password_labels_en_he_json() {
    // label at line start: the whole line is the value (multi-word passwords do not leak)
    assert_eq!(r("password: hunter2 ok").text, "password: [REDACTED:password]");
    assert_eq!(r("סיסמה: אבג123 שלום").text, "סיסמה: [REDACTED:password]");
    assert_eq!(r("user: a\npassword: correct horse battery\nnext line").text, "user: a\npassword: [REDACTED:password]\nnext line");
    // label inside a sentence: only the next word
    assert_eq!(r("login with passwd: hunter2 and go").text, "login with passwd: [REDACTED:password] and go");
    assert_eq!(r("Reset your password: click the link").text, "Reset your password: [REDACTED:password] the link");
    assert_eq!(r("{\"password\": \"a b c\"}").text, "{\"password\": \"[REDACTED:password]\"}");
    assert!(r("reset your password: soon").text.contains("[REDACTED"), "label + colon = value");
    assert!(r("the password policy").spans.is_empty());
    assert!(r("password: ******").spans.is_empty());
}

#[test]
fn emails_off_by_default_on_when_asked() {
    assert!(r("mail me at dana@example.com").spans.is_empty());
    let x = redact_text("mail me at dana@example.com now", &RedactOptions { emails: true });
    assert_eq!(x.text, "mail me at [REDACTED:email] now");
}

#[test]
fn offsets_are_utf16_units() {
    // U+1F600 is 2 UTF-16 units, Hebrew letters 1, RLM 1.
    let text = "😀 שלום\u{200f} 4111111111111111 ";
    let x = r(text);
    let s = x.spans[0];
    let units: Vec<u16> = text.encode_utf16().collect();
    let secret = String::from_utf16(&units[s.start..s.end]).unwrap();
    assert_eq!(secret, "4111111111111111");
    let out_units: Vec<u16> = x.text.encode_utf16().collect();
    assert_eq!(String::from_utf16(&out_units[s.out_start..s.out_end]).unwrap(), "[REDACTED:card]");
    // byte offsets would differ
    assert_ne!(s.start, text.find("4111").unwrap());
}

#[test]
fn spans_never_hold_the_secret() {
    let x = r("card 4111111111111111");
    let dbg = format!("{:?}", x.spans);
    assert!(!dbg.contains("4111"));
}

#[test]
fn text_without_secrets_is_returned_unchanged() {
    for t in ["", "שלום עולם \u{200f}", "😀😀😀", "plain 123 text, v1.2.3, 2026-12-05"] {
        let x = r(t);
        assert_eq!(x.text, t);
        assert!(x.spans.is_empty());
    }
}

#[test]
fn adversarial_200kb_inputs_finish_fast() {
    let kb200 = 200 * 1024;
    let inputs: Vec<String> = vec![
        "1 ".repeat(kb200 / 2),
        "1-".repeat(kb200 / 2),
        "4111 ".repeat(kb200 / 5),
        "password ".repeat(kb200 / 9),
        "password:".repeat(kb200 / 9),
        "AB12 ".repeat(kb200 / 5),
        "A".repeat(kb200),
        "a1".repeat(kb200 / 2),
        "-----BEGIN ".repeat(kb200 / 11),
        "-----BEGIN PRIVATE KEY-----".repeat(kb200 / 27),
        "a@".repeat(kb200 / 2),
        "x".repeat(kb200 / 2) + "@" + &"y.".repeat(kb200 / 4),
        "😀א".repeat(kb200 / 7),
        " ".repeat(kb200) + "password:",
        "ושהוכמלב".repeat(kb200 / 16) + "סיסמה:",
        "secret=x\n".repeat(kb200 / 9),
        "\"password\": \"a\\\"".repeat(kb200 / 16),
    ];
    for (n, inp) in inputs.iter().enumerate() {
        let t = Instant::now();
        let _ = redact_text(inp, &RedactOptions { emails: true });
        let d = t.elapsed();
        eprintln!("adversarial {n}: {d:?}");
        assert!(d < Duration::from_secs(2), "input {n} took {d:?}");
    }
}

#[test]
fn hebrew_prefix_letters_and_other_labels() {
    assert_eq!(r("הסיסמה: Tr0ub4dor&3").text, "הסיסמה: [REDACTED:password]");
    assert_eq!(r("בסיסמה：מהשמיים פתח").text, "בסיסמה：[REDACTED:password]");
    assert_eq!(r("ושהסיסמה: abc").text, "ושהסיסמה: [REDACTED:password]");
    assert!(r("סיסמה").spans.is_empty());
    // a prefix attached to an English label is NOT accepted
    assert!(r("xpassword: abc").spans.is_empty());
    assert_eq!(r("secret=Zq8!kd2 # prod").text, "secret=[REDACTED:password]");
    assert_eq!(r("passw: Ky7#mm Lp").text, "passw: [REDACTED:password]");
    assert_eq!(r("pass: abc").text, "pass: [REDACTED:password]");
    // "pass"/"secret" need a separator
    assert!(r("pass the salt, secret sauce").spans.is_empty());
    // "Password is X" is deliberately not detected (too many false positives: "password is required")
    assert!(r("The password is incorrect").spans.is_empty());
}

#[test]
fn invisible_marks_around_separator_and_value() {
    assert_eq!(r("password:\u{200f}\u{200b}value123").text, "password:\u{200f}\u{200b}[REDACTED:password]");
    assert_eq!(r("סיסמה\u{200f}: x1").text, "סיסמה\u{200f}: [REDACTED:password]");
    assert_eq!(r("password\u{200e}：\u{202b}v9").text, "password\u{200e}：\u{202b}[REDACTED:password]");
}

#[test]
fn escaped_quote_inside_quoted_password() {
    let x = r(r#"{"password": "ab\"cd9x", "u": 1}"#);
    assert_eq!(x.text, r#"{"password": "[REDACTED:password]", "u": 1}"#);
}

#[test]
fn card_first_digit_filter() {
    // Luhn-valid 16 digits starting with 1 or 9 are not card numbers
    assert!(r("1234567890123452").spans.is_empty());
    assert!(r("9234567890123455").spans.is_empty());
    assert_eq!(r("5234567890123456").spans.len(), 0); // luhn fails: sanity
}

#[test]
fn hex_needs_entropy_and_jwt_needs_eyj() {
    // 33 hex chars, 9 distinct, almost all 'a': low entropy, not a secret
    assert!(r("aaaaaaaaaaaaaaaaaaaaaaaaabcdef012").spans.is_empty());
    assert_eq!(r("a3f9c01d7b52e8a4963cd0f1b27e5a98").spans.len(), 1);
    // dotted shape without the JWT header prefix
    assert!(r("abcdefghij.klmnopqrst.uvwxyzabcd").spans.is_empty());
}
