//! API keys in Windows Credential Manager.
//!
//! A key is stored per request address under the target name `Tsuzuki:<endpoint URL>`. Keys are
//! only stored and used for HTTPS addresses.

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS,
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};

/// Where secrets are kept. The real one is Credential Manager; tests use memory.
pub trait SecretBackend: Send + Sync {
    fn read(&self, target: &str) -> Option<String>;
    fn write(&self, target: &str, secret: &str) -> Result<(), String>;
    /// Removes a secret. Removing one that is not there succeeds.
    fn delete(&self, target: &str) -> Result<(), String>;
}

pub struct CredentialManager;

/// The largest secret Credential Manager accepts, in bytes (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
const MAX_BLOB: usize = 2560;

impl SecretBackend for CredentialManager {
    fn read(&self, target: &str) -> Option<String> {
        unsafe {
            let mut credential = std::ptr::null_mut();
            CredReadW(
                &HSTRING::from(target),
                CRED_TYPE_GENERIC,
                None,
                &mut credential,
            )
            .ok()?;
            let secret = {
                let credential = &*credential;
                let bytes = std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                );
                key_from_utf16(bytes)
            };
            CredFree(credential as *const _);
            secret
        }
    }

    fn write(&self, target: &str, secret: &str) -> Result<(), String> {
        let blob = secret
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<u8>>();
        if blob.len() > MAX_BLOB {
            return Err("The API key is too long for Credential Manager.".into());
        }
        let mut target = target.encode_utf16().collect::<Vec<u16>>();
        target.push(0);
        let mut user = "Tsuzuki".encode_utf16().collect::<Vec<u16>>();
        user.push(0);
        let mut blob = blob;
        let credential = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&credential, 0) }
            .map_err(|error| format!("Could not save the API key: {error}"))
    }

    fn delete(&self, target: &str) -> Result<(), String> {
        match unsafe { CredDeleteW(&HSTRING::from(target), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
            Err(error) => Err(format!("Could not remove the saved secret: {error}")),
        }
    }
}

pub struct Secrets {
    backend: Box<dyn SecretBackend>,
}

/// A key is only ever stored or sent over HTTPS.
pub fn check_endpoint(endpoint: &str) -> Result<(), String> {
    if endpoint.starts_with("https://") {
        Ok(())
    } else {
        Err(
            "API keys can only be saved or sent over HTTPS. Local http addresses need no key."
                .into(),
        )
    }
}

fn target_name(endpoint: &str) -> String {
    format!("Tsuzuki:{endpoint}")
}

impl Secrets {
    pub fn new(backend: Box<dyn SecretBackend>) -> Self {
        Self { backend }
    }

    pub fn credential_manager() -> Self {
        Self::new(Box::new(CredentialManager))
    }

    /// The key for an endpoint.
    pub fn get(&self, endpoint: &str) -> Option<String> {
        check_endpoint(endpoint).ok()?;
        self.backend.read(&target_name(endpoint))
    }

    pub fn set(&self, endpoint: &str, key: &str) -> Result<(), String> {
        check_endpoint(endpoint)?;
        let key = key.trim();
        if key.is_empty() {
            return Err("Enter a non-empty API key.".into());
        }
        self.backend.write(&target_name(endpoint), key)
    }

    /// Removes the key of an endpoint. Removing one that does not exist succeeds.
    pub fn delete(&self, endpoint: &str) -> Result<(), String> {
        check_endpoint(endpoint)?;
        self.backend.delete(&target_name(endpoint))
    }

    /// Whether a key exists for the endpoint, without handing it out.
    pub fn exists(&self, endpoint: &str) -> bool {
        self.get(endpoint).is_some()
    }
}

/// Turns the UTF-16LE bytes of a stored key into the key text.
pub fn key_from_utf16(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect::<Vec<_>>();
    let key = String::from_utf16(&units).ok()?;
    let key = key.trim().to_owned();
    (!key.is_empty()).then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<HashMap<String, String>>>);

    impl SecretBackend for Memory {
        fn read(&self, target: &str) -> Option<String> {
            self.0.lock().unwrap().get(target).cloned()
        }
        fn write(&self, target: &str, secret: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(target.into(), secret.into());
            Ok(())
        }
        fn delete(&self, target: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(target);
            Ok(())
        }
    }

    const ENDPOINT: &str = "https://api.openai.com/v1/chat/completions";

    fn store() -> (Secrets, Memory) {
        let memory = Memory::default();
        let secrets = Secrets::new(Box::new(memory.clone()));
        (secrets, memory)
    }

    #[test]
    fn keys_are_stored_per_https_address() {
        let (secrets, memory) = store();
        assert_eq!(secrets.get(ENDPOINT), None);
        secrets.set(ENDPOINT, "  sk-test  ").unwrap();
        assert_eq!(secrets.get(ENDPOINT).as_deref(), Some("sk-test"));
        assert!(secrets.exists(ENDPOINT));
        assert!(memory.read(&format!("Tsuzuki:{ENDPOINT}")).is_some());
        assert_eq!(secrets.get("https://other.example/v1/messages"), None);
        assert!(secrets.set(ENDPOINT, "   ").is_err());
    }

    #[test]
    fn a_key_can_be_removed_and_removing_a_missing_one_is_fine() {
        let (secrets, memory) = store();
        secrets.set(ENDPOINT, "sk-test").unwrap();
        secrets.delete(ENDPOINT).unwrap();
        assert_eq!(secrets.get(ENDPOINT), None);
        assert!(memory.0.lock().unwrap().is_empty());
        secrets.delete(ENDPOINT).unwrap();
        assert!(secrets.delete("http://localhost/v1").is_err());
    }

    #[test]
    fn http_addresses_never_hold_a_key() {
        let (secrets, memory) = store();
        for endpoint in [
            "http://localhost:8000/v1/chat/completions",
            "http://example.com/v1",
        ] {
            assert!(secrets.set(endpoint, "sk-test").is_err());
            assert_eq!(secrets.get(endpoint), None);
        }
        assert!(memory.0.lock().unwrap().is_empty());
    }

    #[test]
    fn key_text_is_read_from_utf16() {
        let utf16 = "sk-test"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(key_from_utf16(&utf16).as_deref(), Some("sk-test"));
        assert_eq!(key_from_utf16(&[1]), None);
        assert_eq!(key_from_utf16(&[]), None);
        assert_eq!(key_from_utf16(&[0x20, 0x00]), None);
    }

    #[test]
    fn credential_manager_round_trip() {
        let target = format!("Tsuzuki:test-{}", std::process::id());
        let backend = CredentialManager;
        if backend.write(&target, "sk-roundtrip-ß").is_err() {
            eprintln!("skipped: Credential Manager is not available");
            return;
        }
        assert_eq!(backend.read(&target).as_deref(), Some("sk-roundtrip-ß"));
        assert!(backend.write(&target, &"k".repeat(2000)).is_err());
        // Remove the test entry again.
        unsafe {
            let _ = windows::Win32::Security::Credentials::CredDeleteW(
                &HSTRING::from(target.as_str()),
                CRED_TYPE_GENERIC,
                None,
            );
        }
        assert_eq!(backend.read(&target), None);
    }
}
