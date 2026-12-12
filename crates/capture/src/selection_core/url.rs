//! Browser URL, best effort: which address bar to look for, and how to clean its value.
//! Any doubt gives `None`: a wrong URL is worse than none.

use super::hygiene::MAX_URL_CHARS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    /// Chrome, Edge, Brave, Vivaldi, Chromium: omnibox UIA ClassName `OmniboxViewViews`.
    Chromium,
    /// Firefox: url bar UIA AutomationId `urlbar-input`.
    Firefox,
}

pub fn browser_kind(process_name: &str) -> Option<BrowserKind> {
    match process_name.to_ascii_lowercase().as_str() {
        "chrome.exe" | "msedge.exe" | "brave.exe" | "vivaldi.exe" | "chromium.exe" => Some(BrowserKind::Chromium),
        "firefox.exe" => Some(BrowserKind::Firefox),
        _ => None,
    }
}

/// UIA properties that identify the address bar edit control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressBarQuery {
    pub class_name: Option<&'static str>,
    pub automation_id: Option<&'static str>,
}

pub fn address_bar_query(kind: BrowserKind) -> AddressBarQuery {
    match kind {
        BrowserKind::Chromium => AddressBarQuery { class_name: Some("OmniboxViewViews"), automation_id: None },
        BrowserKind::Firefox => AddressBarQuery { class_name: None, automation_id: Some("urlbar-input") },
    }
}

/// Turns the address bar's value into a URL, or `None` when unsure.
///
/// - The bar has keyboard focus -> the user may be typing: `None`.
/// - Whitespace, control characters, over `MAX_URL_CHARS`, non-http(s) schemes -> `None`.
/// - Chromium hides the scheme: a scheme-less value that starts with a plausible host gets
///   `https://` (a guess; the blocklist's `*://host*` patterns match either scheme).
/// - User info (`user:pass@`) is removed: it is a credential.
/// - Query and fragment are dropped: they often carry tokens, and the blocklist patterns
///   (`*://host*`) need only scheme, host and path.
///
/// Known gap: Chromium shows internationalised hosts in Unicode; we do not convert them to
/// punycode, so a blocklist URL pattern written in `xn--` form will not match them.
pub fn clean_address_value(raw: &str, bar_has_focus: bool) -> Option<String> {
    if bar_has_focus {
        return None;
    }
    let v = raw.trim();
    if v.is_empty() || v.chars().count() > MAX_URL_CHARS {
        return None;
    }
    if v.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = v.to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("https://") {
        ("https://", &v[8..])
    } else if lower.starts_with("http://") {
        ("http://", &v[7..])
    } else if has_other_scheme(v) {
        return None;
    } else {
        ("https://", v)
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let host_port = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    if !plausible_host_port(host_port) {
        return None;
    }
    let path = &tail[..tail.find(['?', '#']).unwrap_or(tail.len())];
    Some(format!("{scheme}{host_port}{path}"))
}

/// `about:blank`, `chrome://settings`, `file:///C:/`, `javascript:...` and the like.
/// `localhost:3000` is a host with a port, not a scheme.
fn has_other_scheme(v: &str) -> bool {
    let Some(i) = v.find(':') else { return false };
    let (head, after) = (&v[..i], &v[i + 1..]);
    let scheme_like = head.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && head.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !scheme_like {
        return false;
    }
    let port_digits: String = after.chars().take_while(|c| *c != '/' && *c != '?' && *c != '#').collect();
    let is_port = !port_digits.is_empty() && port_digits.chars().all(|c| c.is_ascii_digit());
    !(is_port && (head.contains('.') || head.eq_ignore_ascii_case("localhost")))
}

fn plausible_host_port(hp: &str) -> bool {
    if hp.is_empty() {
        return false;
    }
    let (host, port) = if let Some(stripped) = hp.strip_prefix('[') {
        // IPv6 literal: [::1]:8080
        let Some(close) = stripped.find(']') else { return false };
        let inner = &stripped[..close];
        if inner.is_empty() || !inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
            return false;
        }
        (None, &stripped[close + 1..])
    } else {
        match hp.rfind(':') {
            Some(i) => (Some(&hp[..i]), &hp[i..]),
            None => (Some(hp), ""),
        }
    };
    if !port.is_empty() {
        let Some(digits) = port.strip_prefix(':') else { return false };
        if digits.is_empty() || digits.len() > 5 || !digits.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    let Some(host) = host else { return true };
    if host.is_empty() || host.starts_with('.') || host.starts_with('-') || host.ends_with('-') {
        return false;
    }
    let chars_ok = host.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    chars_ok && (host.contains('.') || host.eq_ignore_ascii_case("localhost"))
}
