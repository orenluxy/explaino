//! Where the manifest lives. Production: the base URL given at build time in the environment variable
//! `UPDATE_BASE_URL` (release builds set it; see docs/UPDATE-KEYS.md). Its host must still be a declared,
//! decided entry in netguard's declaration, or every request is refused. A build without the variable
//! (every developer and CI test build) gets a `TBD-` host that netguard refuses, so the client stays inert
//! and tests never touch the network. The test override exists only under the cargo feature `test-endpoint`.

use crate::manifest::Channel;

pub const UPDATE_ENTRY_ID: &str = "update-check";

/// Compiled in by the release build. May carry a path (a project page on a shared host).
const COMPILED_BASE: Option<&str> = option_env!("UPDATE_BASE_URL");

/// Accept only a plain https base URL: no credentials, query or fragment, no spaces.
fn usable_base(raw: &str) -> Option<String> {
    let b = raw.trim().trim_end_matches('/');
    let rest = b.strip_prefix("https://")?;
    let ok = !rest.is_empty() && rest.is_ascii() && !rest.contains(['@', '?', '#', '\\', ' ']) && !rest.starts_with('/');
    ok.then(|| b.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    base: String,
}

impl Endpoint {
    /// The compiled-in `UPDATE_BASE_URL`; otherwise a refused placeholder (client inert).
    pub fn production() -> Endpoint {
        Self::from_compiled(COMPILED_BASE)
    }

    fn from_compiled(compiled: Option<&str>) -> Endpoint {
        match compiled.and_then(usable_base) {
            Some(base) => Endpoint { base },
            None => Endpoint { base: "https://TBD-update-host".to_string() },
        }
    }

    pub fn with_base(base: &str) -> Endpoint {
        Endpoint { base: base.trim_end_matches('/').to_string() }
    }

    pub fn manifest_url(&self, channel: Channel) -> String {
        format!("{}/{}/latest.json", self.base, channel.as_str())
    }

    pub fn signature_url(&self, channel: Channel) -> String {
        format!("{}.minisig", self.manifest_url(channel))
    }
}

#[cfg(feature = "test-endpoint")]
pub mod test_override {
    //! TEST ONLY. Compiled in only with `--features test-endpoint`; CI proves release builds lack it.
    use super::Endpoint;
    use crate::policy::UrlPolicy;
    use crate::policy::{CheckedUrl, Sealed};
    use netguard::{NetguardError, Scheme, ValidUrl};

    pub const ENV_VAR: &str = "UPDATER_TEST_ENDPOINT";

    /// The endpoint named by the environment variable, if set (e.g. `http://127.0.0.1:8080`).
    pub fn from_env() -> Option<Endpoint> {
        std::env::var(ENV_VAR).ok().filter(|v| !v.is_empty()).map(|v| Endpoint::with_base(&v))
    }

    /// Allows exactly one loopback origin over plain http, nothing else.
    pub struct LoopbackPolicy {
        pub origin: String,
    }

    impl Sealed for LoopbackPolicy {}
    impl UrlPolicy for LoopbackPolicy {
        fn check(&self, url: &str) -> Result<CheckedUrl, NetguardError> {
            let rest = url.strip_prefix(&self.origin).filter(|r| r.is_empty() || r.starts_with('/'));
            let host_port = self.origin.strip_prefix("http://").and_then(|h| h.strip_prefix("127.0.0.1:"));
            match (rest, host_port.and_then(|p| p.parse::<u16>().ok())) {
                (Some(path), Some(port)) if url.is_ascii() && !url.bytes().any(|b| b <= 0x20) => Ok(CheckedUrl::new(ValidUrl {
                    url: url.to_string(),
                    scheme: Scheme::Http,
                    host: "127.0.0.1".into(),
                    port,
                    path_and_query: path.to_string(),
                    entry_id: "test-endpoint".into(),
                })),
                _ => Err(NetguardError::Denied(netguard::DenyReason::HostNotAllowed)),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn loopback_policy_allows_only_its_origin() {
            let p = LoopbackPolicy { origin: "http://127.0.0.1:8080".into() };
            assert!(p.check("http://127.0.0.1:8080/stable/latest.json").is_ok());
            assert!(p.check("http://127.0.0.1:8081/x").is_err());
            assert!(p.check("http://127.0.0.1:80800/x").is_err());
            assert!(p.check("http://127.0.0.1:8080.evil.example/x").is_err());
            assert!(p.check("https://example.com/x").is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_built_per_channel() {
        let e = Endpoint::with_base("https://h.example/");
        assert_eq!(e.manifest_url(Channel::Stable), "https://h.example/stable/latest.json");
        assert_eq!(e.signature_url(Channel::Beta), "https://h.example/beta/latest.json.minisig");
    }

    #[test]
    fn compiled_base_is_used_only_when_it_is_a_plain_https_url() {
        let e = Endpoint::from_compiled(Some("https://h.example/project/"));
        assert_eq!(e.manifest_url(Channel::Beta), "https://h.example/project/beta/latest.json");
        for bad in ["", "http://h.example", "https://", "https:///x", "https://u@h.example", "https://h.example?x=1", "https://h.example/a b"] {
            assert!(Endpoint::from_compiled(Some(bad)).manifest_url(Channel::Stable).contains("TBD-"), "{bad:?}");
        }
        assert!(Endpoint::from_compiled(None).manifest_url(Channel::Stable).contains("TBD-"));
    }

    #[test]
    fn production_endpoint_is_refused_while_the_host_is_a_placeholder() {
        if COMPILED_BASE.is_some() {
            return; // a release-style build with the variable set is not inert by design
        }
        let e = Endpoint::production();
        assert!(e.manifest_url(Channel::Stable).contains("TBD-"));
        assert!(crate::policy::NetguardPolicy.check_pub(&e.manifest_url(Channel::Stable)).is_err());
    }
}
