//! The declaration: `netguard/declaration.json`, the single source of truth for every
//! outbound address. Parsing validates it; a bad declaration never loads.

use crate::error::NetguardError;
use serde::Deserialize;

/// Provider ids as written in `crates/contracts` (`ProviderId` serde names).
/// `netguard/check-declaration.mjs` and a unit test compare this against the contracts source.
pub const KNOWN_PROVIDERS: &[&str] =
    &["anthropic", "openai", "google", "deepseek", "openrouter", "chatgpt_sign_in"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub he: String,
    pub en: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Https,
    Http,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Https => "https",
            Scheme::Http => "http",
        }
    }
    pub fn default_port(self) -> u16 {
        match self {
            Scheme::Https => 443,
            Scheme::Http => 80,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Direct,
    Store,
    Both,
}

impl Channel {
    /// True when an entry declared for `self` exists in a build of channel `build`.
    pub fn active_in(self, build: Channel) -> bool {
        self == Channel::Both || self == build
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortRange {
    pub min: u16,
    pub max: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    /// Exact host, or `*.suffix` with a documented `wildcard_rule`.
    pub host: String,
    #[serde(default)]
    pub wildcard_rule: Option<String>,
    /// Default `https`. `http` is allowed only for the loopback host `127.0.0.1`.
    #[serde(default)]
    pub scheme: Option<Scheme>,
    /// Default: the scheme's standard port only.
    #[serde(default)]
    pub ports: Option<PortRange>,
    /// An address that is not decided yet (`TBD-...`): never matches, never in the CSP.
    #[serde(default)]
    pub placeholder: bool,
    pub provider: Option<String>,
    pub channel: Channel,
    /// False when the host name was written from memory and not re-checked at the source.
    pub host_verified: bool,
    pub purpose: Text,
    pub data_sent: Text,
    pub when: Text,
    pub how_to_switch_off: Text,
}

impl Entry {
    pub fn scheme(&self) -> Scheme {
        self.scheme.unwrap_or(Scheme::Https)
    }
    pub fn port_range(&self) -> PortRange {
        self.ports.unwrap_or(PortRange { min: self.scheme().default_port(), max: self.scheme().default_port() })
    }
    pub fn is_wildcard(&self) -> bool {
        self.host.starts_with("*.")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub version: u32,
    pub entries: Vec<Entry>,
}

fn bad(msg: String) -> NetguardError {
    NetguardError::Declaration(msg)
}

/// A DNS-style name: lowercase ASCII labels of letters, digits and hyphens, 1-63 chars each.
pub(crate) fn valid_hostname(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && h.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn has_hebrew(s: &str) -> bool {
    s.chars().any(|c| ('\u{0590}'..='\u{05FF}').contains(&c))
}

impl Declaration {
    /// Parse and validate. Every rule here is mirrored in `netguard/check-declaration.mjs`.
    pub fn parse(json: &str) -> Result<Declaration, NetguardError> {
        let d: Declaration = serde_json::from_str(json).map_err(|e| bad(format!("schema: {e}")))?;
        d.validate()?;
        Ok(d)
    }

    fn validate(&self) -> Result<(), NetguardError> {
        if self.version != 1 {
            return Err(bad(format!("unsupported version {}", self.version)));
        }
        if self.entries.is_empty() {
            return Err(bad("no entries".into()));
        }
        let mut ids: Vec<&str> = Vec::new();
        let mut hosts: Vec<String> = Vec::new();
        for e in &self.entries {
            let id = e.id.as_str();
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                return Err(bad(format!("entry id `{id}` must be lowercase letters, digits, hyphens")));
            }
            if ids.contains(&id) {
                return Err(bad(format!("duplicate id `{id}`")));
            }
            ids.push(id);
            let host_key = e.host.to_ascii_lowercase();
            if hosts.contains(&host_key) {
                return Err(bad(format!("duplicate host `{}` (entry `{id}`)", e.host)));
            }
            hosts.push(host_key);
            for (name, t) in [
                ("purpose", &e.purpose),
                ("data_sent", &e.data_sent),
                ("when", &e.when),
                ("how_to_switch_off", &e.how_to_switch_off),
            ] {
                if t.he.trim().is_empty() || t.en.trim().is_empty() {
                    return Err(bad(format!("entry `{id}`: {name} must have he and en text")));
                }
                if !has_hebrew(&t.he) {
                    return Err(bad(format!("entry `{id}`: {name}.he has no Hebrew letters")));
                }
            }
            if let Some(p) = &e.provider {
                if !KNOWN_PROVIDERS.contains(&p.as_str()) {
                    return Err(bad(format!("entry `{id}`: unknown provider `{p}`")));
                }
            }
            if let Some(r) = e.ports {
                if r.min == 0 || r.min > r.max {
                    return Err(bad(format!("entry `{id}`: bad port range")));
                }
            }
            self.validate_host(e)?;
        }
        Ok(())
    }

    fn validate_host(&self, e: &Entry) -> Result<(), NetguardError> {
        let id = &e.id;
        if e.placeholder {
            if !e.host.starts_with("TBD-") || e.host.contains('.') || e.host.len() <= 4 {
                return Err(bad(format!("entry `{id}`: a placeholder host must look like `TBD-name`")));
            }
            if e.wildcard_rule.is_some() || e.ports.is_some() || e.scheme == Some(Scheme::Http) {
                return Err(bad(format!("entry `{id}`: a placeholder carries no rule yet")));
            }
            return Ok(());
        }
        if e.is_wildcard() {
            let rest = &e.host[2..];
            if !valid_hostname(rest) || !rest.contains('.') {
                return Err(bad(format!("entry `{id}`: wildcard must be `*.name.tld`")));
            }
            match &e.wildcard_rule {
                Some(r) if !r.trim().is_empty() => {}
                _ => return Err(bad(format!("entry `{id}`: wildcard host without a wildcard_rule"))),
            }
            return Ok(());
        }
        if e.wildcard_rule.is_some() {
            return Err(bad(format!("entry `{id}`: wildcard_rule on a non-wildcard host")));
        }
        if e.host == "127.0.0.1" {
            if e.scheme != Some(Scheme::Http) || e.ports.is_none() {
                return Err(bad(format!("entry `{id}`: the loopback entry must declare scheme http and a port range")));
            }
            return Ok(());
        }
        if e.host == "localhost" || e.host.ends_with(".localhost") {
            return Err(bad(format!("entry `{id}`: localhost is never declarable")));
        }
        if !valid_hostname(&e.host) || crate::guard::looks_like_ip(&e.host) {
            return Err(bad(format!("entry `{id}`: host `{}` is not a plain lowercase DNS name", e.host)));
        }
        if e.scheme == Some(Scheme::Http) {
            return Err(bad(format!("entry `{id}`: http is allowed only for 127.0.0.1")));
        }
        Ok(())
    }
}
