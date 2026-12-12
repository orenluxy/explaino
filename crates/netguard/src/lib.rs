//! Outbound host allowlist and CSP connect-src generation; owns netguard/declaration.json. Owner: S10.
//!
//! The webview never talks to the network. Its CSP is `connect-src ipc: http://ipc.localhost`
//! (`webview_connect_src()`). All network I/O happens in Rust, and every request URL goes through
//! `netguard::check(url)` first. The allowlist is the embedded `netguard/declaration.json`, the same
//! file the public "what the app sends" page is generated from.

mod declaration;
mod error;
mod guard;

pub use declaration::{
    Channel, Declaration, Entry, PortRange, Scheme, Text, KNOWN_PROVIDERS,
};
pub use error::{DenyReason, NetguardError};
pub use guard::{Decision, Guard, ValidUrl};

use std::sync::OnceLock;

/// The declaration compiled into the binary.
pub const DECLARATION_JSON: &str = include_str!("../../../netguard/declaration.json");

/// The CSP `connect-src` value for the webview. Fixed: it must equal the value in
/// `src-tauri/tauri.conf.json`.
pub const WEBVIEW_CONNECT_SRC: &str = "ipc: http://ipc.localhost";

pub fn webview_connect_src() -> &'static str {
    WEBVIEW_CONNECT_SRC
}

/// The channel this binary was built for: `store` feature = Microsoft Store build.
pub const fn build_channel() -> Channel {
    if cfg!(feature = "store") {
        Channel::Store
    } else {
        Channel::Direct
    }
}

fn default_guard() -> Result<&'static Guard, NetguardError> {
    static G: OnceLock<Result<Guard, NetguardError>> = OnceLock::new();
    G.get_or_init(|| Declaration::parse(DECLARATION_JSON).map(|d| Guard::new(d, build_channel())))
        .as_ref()
        .map_err(Clone::clone)
}

/// Call before EVERY outbound request: `let url = netguard::check(&url_string)?;` then send to `url.url`.
pub fn check(url: &str) -> Result<ValidUrl, NetguardError> {
    default_guard()?.check_url(url)
}

/// Same as `check` (the name asked for in the task).
pub fn check_url(url: &str) -> Result<ValidUrl, NetguardError> {
    check(url)
}

/// Decide on already-split parts, with the embedded declaration and this build's channel.
/// A broken embedded declaration denies everything.
pub fn is_allowed(host: &str, scheme: &str, port: u16) -> Decision {
    match default_guard() {
        Ok(g) => g.is_allowed(host, scheme, port),
        Err(_) => Decision::Deny(DenyReason::HostNotAllowed),
    }
}

/// CSP `connect-src` generated from the embedded declaration for `channel`.
pub fn csp_connect_src(channel: Channel) -> Result<String, NetguardError> {
    let d = Declaration::parse(DECLARATION_JSON)?;
    Ok(Guard::new(d, channel).csp_connect_src())
}

/// The embedded declaration, parsed and validated.
pub fn declaration() -> Result<&'static Declaration, NetguardError> {
    default_guard().map(Guard::declaration)
}
