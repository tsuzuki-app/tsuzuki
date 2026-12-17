//! Helpers shared by the tests that need a real engine or a secret store.

use crate::secrets::{SecretBackend, Secrets};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tsuzuki_core::{
    Anchor, HostError, InputSnapshot, InsertResult, Insertion, Notice, PlatformHost, TextDirection,
};

/// A host that never sees anything, so that a real engine can be created.
#[derive(Default)]
pub struct NoHost {
    pub secrets: Option<Arc<Secrets>>,
}

impl PlatformHost for NoHost {
    fn capture(&self, _: bool) -> Option<InputSnapshot> {
        None
    }
    fn insert(&self, _: Insertion) -> InsertResult {
        InsertResult::Inserted
    }
    fn show_pending(&self, _: Anchor) {}
    fn show_suggestion(&self, _: Anchor, _: String, _: TextDirection) {}
    fn hide(&self) {}
    fn notify(&self, _: Notice) {}
    fn secret_get(&self, endpoint: String) -> Option<String> {
        self.secrets.as_ref()?.get(&endpoint)
    }
    fn secret_set(&self, _: String, _: String) -> Result<(), HostError> {
        Ok(())
    }
}

/// A secret store in memory.
#[derive(Default)]
pub struct Memory(Mutex<HashMap<String, String>>);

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
