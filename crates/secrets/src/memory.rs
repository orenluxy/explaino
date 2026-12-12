//! In-memory fake store for Linux tests and mock runs. Nothing touches disk.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::{SecretError, SecretKey, SecretStore, SecretString};

#[derive(Default)]
pub struct MemorySecretStore {
    map: Mutex<HashMap<String, SecretString>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Test helper: plant an entry under a raw target name, as an older app version might have.
    pub fn insert_raw(&self, target_name: &str, value: &str) {
        self.map.lock().unwrap().insert(target_name.to_owned(), SecretString::new(value));
    }

    pub fn len(&self) -> usize {
        self.map.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl SecretStore for MemorySecretStore {
    fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretError> {
        if value.is_empty() {
            return Err(SecretError::EmptyValue);
        }
        self.map.lock().unwrap().insert(key.target_name(), value.clone());
        Ok(())
    }

    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        Ok(self.map.lock().unwrap().get(&key.target_name()).cloned())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.map.lock().unwrap().remove(&key.target_name());
        Ok(())
    }

    fn list_keys_for_app(&self) -> Result<Vec<SecretKey>, SecretError> {
        let mut keys: Vec<SecretKey> =
            self.map.lock().unwrap().keys().filter_map(|n| SecretKey::from_target_name(n)).collect();
        keys.sort_by_key(|k| k.target_name());
        Ok(keys)
    }

    fn delete_all_for_app(&self) -> Result<usize, SecretError> {
        let mut map = self.map.lock().unwrap();
        let ours: Vec<String> = map
            .keys()
            .filter(|n| n.strip_prefix(crate::APP_PREFIX).is_some_and(|r| r.starts_with('/')))
            .cloned()
            .collect();
        for n in &ours {
            map.remove(n);
        }
        Ok(ours.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contracts::ProviderId;

    fn k(p: ProviderId, purpose: &str) -> SecretKey {
        SecretKey::new(p, purpose).unwrap()
    }

    #[test]
    fn set_get_overwrite_delete() {
        let s = MemorySecretStore::new();
        let key = k(ProviderId::Anthropic, "api_key");
        assert!(s.get(&key).unwrap().is_none());
        s.set(&key, &SecretString::new("one")).unwrap();
        assert_eq!(s.get(&key).unwrap().unwrap().expose(), "one");
        s.set(&key, &SecretString::new("two")).unwrap();
        assert_eq!(s.get(&key).unwrap().unwrap().expose(), "two");
        s.delete(&key).unwrap();
        assert!(s.get(&key).unwrap().is_none());
        s.delete(&key).unwrap(); // missing is fine
    }

    #[test]
    fn same_purpose_different_provider_is_separate() {
        let s = MemorySecretStore::new();
        s.set(&k(ProviderId::OpenAI, "api_key"), &SecretString::new("a")).unwrap();
        s.set(&k(ProviderId::Google, "api_key"), &SecretString::new("b")).unwrap();
        assert_eq!(s.get(&k(ProviderId::OpenAI, "api_key")).unwrap().unwrap().expose(), "a");
        assert_eq!(s.get(&k(ProviderId::Google, "api_key")).unwrap().unwrap().expose(), "b");
    }

    #[test]
    fn list_returns_only_our_wellformed_keys() {
        let s = MemorySecretStore::new();
        s.set(&k(ProviderId::OpenAI, "api_key"), &SecretString::new("a")).unwrap();
        s.set(&k(ProviderId::OpenRouter, "oauth_token"), &SecretString::new("b")).unwrap();
        s.insert_raw("other-app/openai/api_key", "x");
        s.insert_raw("screen-explain/garbage", "x");
        let keys = s.list_keys_for_app().unwrap();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn delete_all_removes_ours_including_malformed_and_spares_others() {
        let s = MemorySecretStore::new();
        s.set(&k(ProviderId::OpenAI, "api_key"), &SecretString::new("a")).unwrap();
        s.insert_raw("screen-explain/garbage", "x");
        s.insert_raw("other-app/openai/api_key", "x");
        assert_eq!(s.delete_all_for_app().unwrap(), 2);
        assert_eq!(s.len(), 1);
        assert!(s.list_keys_for_app().unwrap().is_empty());
    }

    #[test]
    fn empty_value_rejected() {
        let s = MemorySecretStore::new();
        assert_eq!(
            s.set(&k(ProviderId::OpenAI, "api_key"), &SecretString::new("")),
            Err(SecretError::EmptyValue)
        );
    }
}
