//! The environment a run reads from: the list of probes.

use std::sync::Arc;

use secrets::SecretStore;

use crate::probes::{CredentialStoreProbe, HookProbe, StaticProbe};
#[cfg(not(windows))]
use crate::probes::UnsupportedProbe;
use crate::{Outcome, Probe};

pub trait Env {
    /// Probes in report order.
    fn probes(&self) -> Vec<Box<dyn Probe>>;
}

/// Checks only the app can answer. A `None` hook reports `unknown`.
#[derive(Default, Clone)]
pub struct AppHooks {
    /// Is the global hotkey registered right now? (shell hotkey registry)
    pub hotkey: Option<Arc<dyn Fn() -> Outcome + Send + Sync>>,
    /// Can UI Automation read a focused element? (capture::uia)
    pub uia: Option<Arc<dyn Fn() -> Outcome + Send + Sync>>,
    /// Does a one-shot screen capture return a frame of the expected size? (capture::screen)
    /// The hook must drop the pixels and report only dimensions.
    pub capture: Option<Arc<dyn Fn() -> Outcome + Send + Sync>>,
}

/// The real environment. On Windows the native probes read the OS; elsewhere they say `unknown`.
pub struct HostEnv {
    pub app_version: String,
    pub store: Arc<dyn SecretStore>,
    /// Name of the store, printed in the credential line (for example "windows credential manager").
    pub store_name: &'static str,
    pub hooks: AppHooks,
}

impl HostEnv {
    pub fn new(app_version: impl Into<String>, store: Arc<dyn SecretStore>, store_name: &'static str, hooks: AppHooks) -> Self {
        Self { app_version: app_version.into(), store, store_name, hooks }
    }

    /// The real app environment on Windows: the Credential Manager backend of the `secrets` crate.
    #[cfg(windows)]
    pub fn windows(app_version: impl Into<String>, hooks: AppHooks) -> Self {
        Self::new(app_version, Arc::new(secrets::WindowsCredentialStore::new()), "windows credential manager", hooks)
    }
}

#[cfg(not(windows))]
fn native(name: &'static str) -> Box<dyn Probe> {
    Box::new(UnsupportedProbe { name, reason: "not running on Windows".to_owned() })
}

impl Env for HostEnv {
    fn probes(&self) -> Vec<Box<dyn Probe>> {
        let hook = |name: &'static str, h: &Option<Arc<dyn Fn() -> Outcome + Send + Sync>>| -> Box<dyn Probe> {
            Box::new(HookProbe { name, hook: h.clone() })
        };
        let mut v: Vec<Box<dyn Probe>> = vec![
            Box::new(StaticProbe { name: "app_version", outcome: Outcome::ok(self.app_version.clone()) }),
            hook("hotkey", &self.hooks.hotkey),
            hook("uia", &self.hooks.uia),
            hook("capture", &self.hooks.capture),
            Box::new(CredentialStoreProbe::new(self.store.clone(), self.store_name)),
        ];
        #[cfg(windows)]
        v.extend(crate::win::probes());
        #[cfg(not(windows))]
        v.extend(["webview2", "smart_app_control", "monitors_dpi", "os_build", "locale", "time_zone"].map(native));
        v
    }
}

/// Test environment: a fixed list of probes.
pub struct FakeEnv {
    pub make: Box<dyn Fn() -> Vec<Box<dyn Probe>> + Send + Sync>,
}

impl Env for FakeEnv {
    fn probes(&self) -> Vec<Box<dyn Probe>> {
        (self.make)()
    }
}
