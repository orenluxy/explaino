//! The allowlist decision and the strict URL parser.

use crate::declaration::{Channel, Declaration, Entry, Scheme};
use crate::error::{DenyReason, NetguardError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow { entry_id: String },
    Deny(DenyReason),
}

impl Decision {
    pub fn is_allow(&self) -> bool {
        matches!(self, Decision::Allow { .. })
    }
}

/// A URL that passed `check_url`. Providers and the updater send requests to `url` only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidUrl {
    /// The exact input text (never rewritten).
    pub url: String,
    pub scheme: Scheme,
    /// Lowercased host.
    pub host: String,
    pub port: u16,
    /// Everything after the authority, beginning with `/`, `?` or `#`; empty if none.
    pub path_and_query: String,
    /// The declaration entry that allowed it.
    pub entry_id: String,
}

#[derive(Debug, Clone)]
pub struct Guard {
    declaration: Declaration,
    channel: Channel,
}

/// True for IPv4-ish hosts in any spelling: dotted quad, a single decimal/octal/hex number,
/// `0x7f.1`, `127.1`. A name whose last label is numeric is never a DNS name we want.
pub(crate) fn looks_like_ip(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or("");
    if last.is_empty() {
        return false;
    }
    let numeric = last.bytes().all(|b| b.is_ascii_digit());
    let hex = last.len() > 2 && last.starts_with("0x") && last[2..].bytes().all(|b| b.is_ascii_hexdigit());
    numeric || hex
}

impl Guard {
    pub fn new(declaration: Declaration, channel: Channel) -> Guard {
        Guard { declaration, channel }
    }

    pub fn declaration(&self) -> &Declaration {
        &self.declaration
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    fn host_matches(entry: &Entry, host: &str) -> bool {
        if entry.is_wildcard() {
            // `*.example.com` matches exactly one extra label: `a.example.com`, not `a.b.example.com`.
            let suffix = &entry.host[1..]; // ".example.com"
            match host.strip_suffix(suffix) {
                Some(prefix) => !prefix.is_empty() && !prefix.contains('.'),
                None => false,
            }
        } else {
            entry.host.eq_ignore_ascii_case(host)
        }
    }

    /// Decide on already-split parts. `host` is matched case-insensitively.
    pub fn is_allowed(&self, host: &str, scheme: &str, port: u16) -> Decision {
        use DenyReason as R;
        let deny = Decision::Deny;
        if host.is_empty() {
            return deny(R::Malformed);
        }
        if !host.is_ascii() {
            return deny(R::NonAscii);
        }
        if host.ends_with('.') {
            return deny(R::TrailingDot);
        }
        let host = host.to_ascii_lowercase();
        let charset_ok = host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
        if !charset_ok {
            // `:` or `[` means an IPv6 literal; `@`, `/`, `%`, space and the rest are junk.
            return deny(if host.contains(':') || host.starts_with('[') { R::IpLiteral } else { R::Malformed });
        }
        if host.starts_with('.') || host.contains("..") {
            return deny(R::Malformed);
        }
        if host == "localhost" || host.ends_with(".localhost") {
            return deny(R::Localhost);
        }
        let scheme = match scheme.to_ascii_lowercase().as_str() {
            "https" => Scheme::Https,
            "http" => Scheme::Http,
            _ => return deny(R::Scheme),
        };

        let mut reason = if looks_like_ip(&host) { R::IpLiteral } else { R::HostNotAllowed };
        for e in &self.declaration.entries {
            if !Self::host_matches(e, &host) {
                continue;
            }
            if e.placeholder {
                reason = R::PlaceholderHost;
                continue;
            }
            if !e.channel.active_in(self.channel) {
                reason = R::ChannelExcluded;
                continue;
            }
            if e.scheme() != scheme {
                reason = R::Scheme;
                continue;
            }
            let r = e.port_range();
            if port < r.min || port > r.max {
                reason = R::Port;
                continue;
            }
            return Decision::Allow { entry_id: e.id.clone() };
        }
        deny(reason)
    }

    /// Parse `url` strictly and decide. Nothing is normalised away: any oddity is a refusal.
    pub fn check_url(&self, url: &str) -> Result<ValidUrl, NetguardError> {
        use DenyReason as R;
        let err = |r| Err(NetguardError::Denied(r));
        if url.is_empty() || url.len() > 8192 {
            return err(R::Malformed);
        }
        if !url.is_ascii() {
            // Look-alike letters anywhere before the path are a host trick; refuse the whole text.
            return err(R::NonAscii);
        }
        if url.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'\\') {
            return err(R::Malformed);
        }
        let Some((scheme_text, rest)) = url.split_once("://") else {
            return err(R::Malformed);
        };
        let scheme = match scheme_text.to_ascii_lowercase().as_str() {
            "https" => Scheme::Https,
            "http" => Scheme::Http,
            _ => return err(R::Scheme),
        };
        let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path_and_query) = rest.split_at(auth_end);
        if authority.is_empty() {
            return err(R::Malformed);
        }
        if authority.contains('@') {
            return err(R::UserInfo);
        }
        if authority.starts_with('[') {
            return err(R::IpLiteral);
        }
        let (host, port) = match authority.split_once(':') {
            None => (authority, scheme.default_port()),
            Some((h, p)) => {
                if p.contains(':') {
                    return err(R::IpLiteral); // bare IPv6 such as ::1
                }
                if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return err(R::Malformed);
                }
                match p.parse::<u16>() {
                    Ok(n) if n != 0 => (h, n),
                    _ => return err(R::Malformed),
                }
            }
        };
        match self.is_allowed(host, scheme.as_str(), port) {
            Decision::Allow { entry_id } => Ok(ValidUrl {
                url: url.to_string(),
                scheme,
                host: host.to_ascii_lowercase(),
                port,
                path_and_query: path_and_query.to_string(),
                entry_id,
            }),
            Decision::Deny(r) => err(r),
        }
    }

    /// The CSP `connect-src` value that would cover exactly the active, decided entries of this
    /// channel, in declaration order. NOT used by the webview (see `webview_connect_src`): the
    /// Rust side makes all network calls. It exists to show, and test, what the allowlist is.
    pub fn csp_connect_src(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        for e in &self.declaration.entries {
            if e.placeholder || !e.channel.active_in(self.channel) {
                continue;
            }
            // The update hosts are used by the Rust updater only; the webview never gets them.
            if e.id.starts_with("update-") {
                continue;
            }
            let r = e.port_range();
            let port = if r.min != r.max {
                ":*".to_string()
            } else if r.min == e.scheme().default_port() {
                String::new()
            } else {
                format!(":{}", r.min)
            };
            let origin = format!("{}://{}{}", e.scheme().as_str(), e.host, port);
            if !out.contains(&origin) {
                out.push(origin);
            }
        }
        out.join(" ")
    }
}
