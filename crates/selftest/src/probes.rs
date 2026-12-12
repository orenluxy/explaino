//! Probe building blocks that work on every platform.

use std::sync::{Arc, Mutex};

use contracts::ProviderId;
use secrets::{SecretKey, SecretStore, SecretString};

use crate::{Outcome, Probe};

/// A check that reports a fixed value (app version).
pub struct StaticProbe {
    pub name: &'static str,
    pub outcome: Outcome,
}

impl Probe for StaticProbe {
    fn name(&self) -> &'static str {
        self.name
    }
    fn run(&self) -> Outcome {
        self.outcome.clone()
    }
}

/// A check that cannot run here. Always `unknown`, with the reason.
pub struct UnsupportedProbe {
    pub name: &'static str,
    pub reason: String,
}

impl Probe for UnsupportedProbe {
    fn name(&self) -> &'static str {
        self.name
    }
    fn run(&self) -> Outcome {
        Outcome::unknown(self.reason.clone())
    }
}

/// A check the app supplies (hotkey registry, UIA, capture). The closure belongs to the Tauri layer.
pub struct HookProbe {
    pub name: &'static str,
    pub hook: Option<Arc<dyn Fn() -> Outcome + Send + Sync>>,
}

impl Probe for HookProbe {
    fn name(&self) -> &'static str {
        self.name
    }
    fn run(&self) -> Outcome {
        match &self.hook {
            Some(f) => f(),
            None => Outcome::unknown("the app has not connected this check yet"),
        }
    }
}

/// Only one credential probe runs at a time in the process. A second run would delete the first run's entry.
static CREDENTIAL_PROBE_LOCK: Mutex<()> = Mutex::new(());

/// Write, read back and delete one throw-away entry in the credential store.
/// The value is a fixed word, never a user secret. A stale entry from a crashed run is removed first.
/// Cleanup runs even when the read fails. `backend` names the store that answered (it is printed in the detail).
pub struct CredentialStoreProbe {
    store: Arc<dyn SecretStore>,
    backend: &'static str,
}

const PROBE_VALUE: &str = "selftest-probe-value";

impl CredentialStoreProbe {
    pub fn new(store: Arc<dyn SecretStore>, backend: &'static str) -> Self {
        Self { store, backend }
    }
}

impl Probe for CredentialStoreProbe {
    fn name(&self) -> &'static str {
        "credential_store"
    }
    fn run(&self) -> Outcome {
        // Blocking lock: a second run waits for the first. If the first is stuck, the run timeout reports `unknown`.
        let _guard = CREDENTIAL_PROBE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let backend = self.backend;
        let key = match SecretKey::new(ProviderId::OpenAI, "selftest") {
            Ok(k) => k,
            Err(e) => return Outcome::unknown(format!("could not build the probe key: {e}")),
        };
        // A crashed earlier run may have left the entry behind. Failure here is not final: set below decides.
        let _ = self.store.delete(&key);
        let value = SecretString::new(PROBE_VALUE);
        if let Err(e) = self.store.set(&key, &value) {
            return Outcome::fail(format!("{backend}: write failed: {e}"));
        }
        let read = self.store.get(&key);
        let deleted = self.store.delete(&key);
        let problem = match read {
            Err(e) => Some(format!("{backend}: read failed: {e}")),
            Ok(None) => Some(format!("{backend}: read back nothing after a write")),
            Ok(Some(v)) if v.expose() != PROBE_VALUE => Some(format!("{backend}: read back a different value")),
            Ok(Some(_)) => None,
        };
        match (problem, deleted) {
            (Some(p), _) => Outcome::fail(p),
            (None, Err(e)) => Outcome::fail(format!("{backend}: cleanup failed: {e}")),
            (None, Ok(())) => Outcome::ok(format!("{backend}: write, read and delete round trip works")),
        }
    }
}

/// Test double: returns a fixed outcome, or panics on purpose.
pub struct FakeProbe {
    pub name: &'static str,
    pub outcome: Option<Outcome>,
}

impl Probe for FakeProbe {
    fn name(&self) -> &'static str {
        self.name
    }
    fn run(&self) -> Outcome {
        match &self.outcome {
            Some(o) => o.clone(),
            None => panic!("fake probe panics on purpose"),
        }
    }
}
