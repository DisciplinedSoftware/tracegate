//! Where the publisher credential is kept: the system's credential store (Keychain on macOS,
//! Credential Manager on Windows, the Secret Service on Linux), never the workspace, a definition,
//! a log or a publication. Where no such store runs (a headless machine), the credential can come
//! from the `TRACEGATE_PUBLISHER_TOKEN` environment variable instead; it is not stored then.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

pub const ENV_VAR: &str = "TRACEGATE_PUBLISHER_TOKEN";
const SERVICE: &str = "tracegate";

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
    /// What keeps the secrets, for people: "the system's credential store".
    fn describe(&self) -> &'static str;
}

/// The operating system's credential store.
pub struct SystemStore;

impl SecretStore for SystemStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(SERVICE, key).map_err(unavailable)?;
        match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(unavailable(e)),
        }
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        keyring::Entry::new(SERVICE, key).and_then(|e| e.set_password(value)).map_err(unavailable)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        match keyring::Entry::new(SERVICE, key).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(unavailable(e)),
        }
    }
    fn describe(&self) -> &'static str {
        "the system's credential store"
    }
}

fn unavailable(e: keyring::Error) -> String {
    format!("the system's credential store cannot be used ({e}); set {ENV_VAR} for this desktop instead")
}

/// Secrets held in memory only: for tests, and for programs that embed the runtime.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        Ok(())
    }
    fn describe(&self) -> &'static str {
        "memory (not kept)"
    }
}

fn slot() -> &'static RwLock<Arc<dyn SecretStore>> {
    static STORE: OnceLock<RwLock<Arc<dyn SecretStore>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(Arc::new(SystemStore)))
}

/// The store in use.
pub fn store() -> Arc<dyn SecretStore> {
    slot().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Uses another store from now on (tests use a [`MemoryStore`]).
pub fn use_store(store: Arc<dyn SecretStore>) {
    *slot().write().unwrap_or_else(|e| e.into_inner()) = store;
}

/// The key of the publisher credential for a service.
pub fn key(service_url: &str) -> String {
    format!("publisher {}", service_url.trim_end_matches('/'))
}

/// The publisher credential for a service, and where it came from.
pub fn credential(service_url: &str) -> Result<Option<(String, &'static str)>, String> {
    if let Ok(v) = std::env::var(ENV_VAR)
        && !v.trim().is_empty()
    {
        return Ok(Some((v.trim().to_string(), "the environment")));
    }
    let store = store();
    Ok(store.get(&key(service_url))?.map(|v| (v, store.describe())))
}
