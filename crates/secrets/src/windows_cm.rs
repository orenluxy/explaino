//! Windows Credential Manager backend (generic credentials, per-user, local machine persistence).
//!
//! Compiled only on Windows. It cannot run on Linux; CI runs `windows_integration` below.
//! The value is stored as raw UTF-8 bytes in the credential blob. Credentials are NOT part of an
//! MSIX package, so they survive an uninstall: "delete everything" must run before (PLAN 22.2).

use windows::core::{HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW,
    CRED_ENUMERATE_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};

use crate::{SecretError, SecretKey, SecretStore, SecretString, APP_PREFIX};

/// Credential Manager limit for a blob is 5 * 512 bytes.
const MAX_BLOB: usize = 2560;
const USER_NAME: &str = "screen-explain";

#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsCredentialStore;

impl WindowsCredentialStore {
    pub fn new() -> Self {
        Self
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn backend(e: windows::core::Error) -> SecretError {
    SecretError::Backend { code: e.code().0 as u32 }
}

fn is_not_found(e: &windows::core::Error) -> bool {
    e.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
}

fn read_target_name(c: &CREDENTIALW) -> Option<String> {
    if c.TargetName.is_null() {
        return None;
    }
    // SAFETY: the OS returns a NUL-terminated wide string that lives until CredFree.
    unsafe { c.TargetName.to_string().ok() }
}

/// Enumerate raw target names that start with `screen-explain/`.
fn enumerate_names() -> Result<Vec<String>, SecretError> {
    let filter = wide(&format!("{APP_PREFIX}/*"));
    let mut count: u32 = 0;
    let mut creds: *mut *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: out-pointers are valid; on success `creds` points to `count` credential pointers
    // owned by the OS until CredFree.
    let res = unsafe {
        CredEnumerateW(PCWSTR(filter.as_ptr()), Some(CRED_ENUMERATE_FLAGS(0)), &mut count, &mut creds)
    };
    match res {
        Ok(()) => {}
        Err(e) if is_not_found(&e) => return Ok(Vec::new()),
        Err(e) => return Err(backend(e)),
    }
    let mut names = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        // SAFETY: i < count, entries are valid until CredFree.
        let cred = unsafe { &**creds.add(i) };
        if let Some(n) = read_target_name(cred) {
            names.push(n);
        }
    }
    // SAFETY: `creds` came from CredEnumerateW.
    unsafe { CredFree(creds as *const _) };
    Ok(names)
}

fn delete_name(name: &str) -> Result<(), SecretError> {
    let target = wide(name);
    // SAFETY: `target` is NUL-terminated and outlives the call.
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(e) if is_not_found(&e) => Ok(()),
        Err(e) => Err(backend(e)),
    }
}

impl SecretStore for WindowsCredentialStore {
    fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretError> {
        if value.is_empty() {
            return Err(SecretError::EmptyValue);
        }
        let bytes = value.expose().as_bytes();
        if bytes.len() > MAX_BLOB {
            return Err(SecretError::ValueTooLarge);
        }
        let mut target = wide(&key.target_name());
        let mut user = wide(USER_NAME);
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            UserName: PWSTR(user.as_mut_ptr()),
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: all pointers are valid for the call; CredWriteW copies the data.
        unsafe { CredWriteW(&cred, 0) }.map_err(backend)
    }

    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        let target = wide(&key.target_name());
        let mut out: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated name and out-pointer.
        let res = unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut out) };
        match res {
            Ok(()) => {}
            Err(e) if is_not_found(&e) => return Ok(None),
            Err(e) => return Err(backend(e)),
        }
        // SAFETY: on success `out` points to a credential owned by the OS until CredFree.
        let value = unsafe {
            let c = &*out;
            let slice = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
            };
            let v = String::from_utf8(slice.to_vec());
            CredFree(out as *const _);
            v
        };
        // A non-UTF-8 blob was not written by us. Report it as a backend failure, never its bytes.
        value.map(|v| Some(SecretString::new(v))).map_err(|_| SecretError::Backend { code: 0 })
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        delete_name(&key.target_name())
    }

    fn list_keys_for_app(&self) -> Result<Vec<SecretKey>, SecretError> {
        let mut keys: Vec<SecretKey> =
            enumerate_names()?.iter().filter_map(|n| SecretKey::from_target_name(n)).collect();
        keys.sort_by_key(|k| k.target_name());
        Ok(keys)
    }

    fn delete_all_for_app(&self) -> Result<usize, SecretError> {
        let names = enumerate_names()?;
        for n in &names {
            delete_name(n)?;
        }
        Ok(names.len())
    }
}

/// Runs in Windows CI only. Writes, reads, overwrites, lists and deletes real Credential Manager
/// entries under a throwaway purpose name, and always cleans up.
#[cfg(all(windows, test))]
mod windows_integration {
    use super::*;
    use contracts::ProviderId;

    #[test]
    fn write_read_list_delete_roundtrip() {
        let store = WindowsCredentialStore::new();
        let key = SecretKey::new(ProviderId::OpenRouter, "ci-test-entry").unwrap();
        store.delete(&key).unwrap(); // clean slate; missing is fine
        assert!(store.get(&key).unwrap().is_none());

        store.set(&key, &SecretString::new("sk-ci-test-value-ä")).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "sk-ci-test-value-ä");

        store.set(&key, &SecretString::new("second")).unwrap();
        assert_eq!(store.get(&key).unwrap().unwrap().expose(), "second");

        assert!(store.list_keys_for_app().unwrap().contains(&key));

        store.delete(&key).unwrap();
        assert!(store.get(&key).unwrap().is_none());
        assert!(!store.list_keys_for_app().unwrap().contains(&key));
        store.delete(&key).unwrap(); // deleting twice is fine
    }

    #[test]
    fn delete_all_for_app_removes_entries() {
        let store = WindowsCredentialStore::new();
        let a = SecretKey::new(ProviderId::Google, "ci-test-a").unwrap();
        let b = SecretKey::new(ProviderId::DeepSeek, "ci-test-b").unwrap();
        store.set(&a, &SecretString::new("1")).unwrap();
        store.set(&b, &SecretString::new("2")).unwrap();
        assert!(store.delete_all_for_app().unwrap() >= 2);
        assert!(store.get(&a).unwrap().is_none());
        assert!(store.get(&b).unwrap().is_none());
    }
}
