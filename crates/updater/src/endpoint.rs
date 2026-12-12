//! Where the manifest lives. Production: the host of the declared `update-check` entry, which is a
//! `TBD-` placeholder until the domain is decided, so netguard refuses every request and the client
//! stays inert. The test override exists only under the cargo feature `test-endpoint`.

use crate::manifest::Channel;

pub const UPDATE_ENTRY_ID: &str = "update-check";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    base: String,
}

impl Endpoint {
    /// `https://<host of the update-check entry>`. Falls back to a refused placeholder if the entry is missing.
    pub fn production() -> Endpoint {
        let host = netguard::declaration()
            .ok()
            .and_then(|d| d.entries.iter().find(|e| e.id == UPDATE_ENTRY_ID))
            .map(|e| e.host.clone())
            .unwrap_or_else(|| "TBD-update-host".to_string());
        Endpoint { base: format!("https://{host}") }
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
    fn production_endpoint_is_refused_while_the_host_is_a_placeholder() {
        let e = Endpoint::production();
        assert!(e.manifest_url(Channel::Stable).contains("TBD-"));
        assert!(crate::policy::NetguardPolicy.check_pub(&e.manifest_url(Channel::Stable)).is_err());
    }
}
