//! Which URLs the client may request. Production: netguard's embedded declaration.

use netguard::{Guard, NetguardError, ValidUrl};
use std::ops::Deref;

/// A URL that netguard accepted. Only this crate can make one (the constructor is private to the crate),
/// and `Fetch::get` accepts nothing else, so no request can skip the allowlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedUrl(ValidUrl);

impl CheckedUrl {
    pub(crate) fn new(v: ValidUrl) -> CheckedUrl {
        CheckedUrl(v)
    }
}

impl Deref for CheckedUrl {
    type Target = ValidUrl;
    fn deref(&self) -> &ValidUrl {
        &self.0
    }
}

mod sealed {
    pub trait Sealed {}
}
#[cfg_attr(not(feature = "test-endpoint"), allow(unused_imports))]
pub(crate) use sealed::Sealed;

/// Every request URL passes through this first. Sealed: only policies defined in this crate exist.
pub trait UrlPolicy: sealed::Sealed {
    fn check(&self, url: &str) -> Result<CheckedUrl, NetguardError>;
}

/// The embedded declaration and this build's channel (`netguard::check_url`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NetguardPolicy;

impl sealed::Sealed for NetguardPolicy {}
impl UrlPolicy for NetguardPolicy {
    fn check(&self, url: &str) -> Result<CheckedUrl, NetguardError> {
        netguard::check_url(url).map(CheckedUrl::new)
    }
}

/// A specific guard (tests build one from a test declaration).
impl sealed::Sealed for Guard {}
impl UrlPolicy for Guard {
    fn check(&self, url: &str) -> Result<CheckedUrl, NetguardError> {
        self.check_url(url).map(CheckedUrl::new)
    }
}

#[cfg(test)]
impl NetguardPolicy {
    pub(crate) fn check_pub(&self, url: &str) -> Result<CheckedUrl, NetguardError> {
        UrlPolicy::check(self, url)
    }
}
