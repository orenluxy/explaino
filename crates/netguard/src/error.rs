use thiserror::Error;

/// Why a connection is refused. Stable names: tests and logs match on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    /// The URL or host text is not well formed (empty, space, backslash, bad port, `%`, ...).
    Malformed,
    /// A scheme other than the entry's (plain `http` to a provider, `ftp`, ...).
    Scheme,
    /// `user:pass@host` or `api.openai.com@evil.com`.
    UserInfo,
    /// A host with non-ASCII characters (look-alike letters). Only the ASCII punycode form is considered.
    NonAscii,
    /// `host.` with a trailing dot.
    TrailingDot,
    /// An IPv4/IPv6 literal, or a numeric form such as `2130706433` or `0x7f.1`.
    IpLiteral,
    /// `localhost` and `*.localhost`.
    Localhost,
    /// Host is not in the declaration.
    HostNotAllowed,
    /// Host matches an entry whose address is not decided yet (`TBD-...`).
    PlaceholderHost,
    /// Host matches an entry that this build channel does not include.
    ChannelExcluded,
    /// Right host, wrong port.
    Port,
}

impl std::fmt::Display for DenyReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            DenyReason::Malformed => "malformed",
            DenyReason::Scheme => "scheme",
            DenyReason::UserInfo => "userinfo",
            DenyReason::NonAscii => "non-ascii",
            DenyReason::TrailingDot => "trailing-dot",
            DenyReason::IpLiteral => "ip-literal",
            DenyReason::Localhost => "localhost",
            DenyReason::HostNotAllowed => "host-not-allowed",
            DenyReason::PlaceholderHost => "placeholder-host",
            DenyReason::ChannelExcluded => "channel-excluded",
            DenyReason::Port => "port",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetguardError {
    #[error("connection refused by netguard: {0}")]
    Denied(DenyReason),
    #[error("netguard declaration is invalid: {0}")]
    Declaration(String),
}
