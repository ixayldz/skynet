//! API keys in the OS credential store (`docs/10-CONFIG.md` §3).
//!
//! The credential store uses the service name [`KEYRING_SERVICE`] and the vendor id as the
//! username. Environment variables win over stored keys; callers resolve in that order.
//! Values are never logged, formatted or written to files.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use thiserror::Error;

/// Service name of every Skynet credential (`Skynet/<vendor>`).
pub const KEYRING_SERVICE: &str = "Skynet";

/// A credential store failure. Messages never contain the secret value.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SecretError {
    /// The credential store is not available or could not be read.
    #[error("cannot access the Windows Credential Manager: {0}")]
    Unavailable(String),
    /// The stored credential is malformed or cannot be decoded.
    #[error("the stored credential is invalid: {0}")]
    Invalid(String),
}

impl SecretError {
    fn from_keyring(error: keyring::Error) -> Self {
        match error {
            keyring::Error::NoStorageAccess(err) | keyring::Error::PlatformFailure(err) => {
                Self::Unavailable(err.to_string())
            }
            other => Self::Invalid(other.to_string()),
        }
    }
}

/// A place where API keys can be stored.
pub trait SecretStore {
    /// Returns the stored key for `user`, or `None` when there is no entry.
    ///
    /// # Errors
    /// Returns [`SecretError`] when the store cannot be accessed or the entry is malformed.
    fn get(&self, user: &str) -> Result<Option<String>, SecretError>;

    /// Stores (or replaces) the key of `user`.
    ///
    /// # Errors
    /// Returns [`SecretError`] when the store cannot be written.
    fn set(&self, user: &str, secret: &str) -> Result<(), SecretError>;

    /// Removes the key of `user`; a missing entry is not an error.
    ///
    /// # Errors
    /// Returns [`SecretError`] when the store cannot be updated.
    fn delete(&self, user: &str) -> Result<(), SecretError>;
}

/// The Windows Credential Manager, with entries named `Skynet/<user>`.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyringStore;

struct Service(&'static str);

const CURRENT: Service = Service(KEYRING_SERVICE);
const LEGACY: Service = Service("Jarvis");

impl SecretStore for KeyringStore {
    fn get(&self, user: &str) -> Result<Option<String>, SecretError> {
        stores().get(user)
    }

    fn set(&self, user: &str, secret: &str) -> Result<(), SecretError> {
        stores().set(user, secret)
    }

    fn delete(&self, user: &str) -> Result<(), SecretError> {
        stores().delete(user)
    }
}

struct Compatible<'a> {
    current: &'a dyn SecretStore,
    legacy: &'a dyn SecretStore,
}

fn stores() -> Compatible<'static> {
    Compatible {
        current: &CURRENT,
        legacy: &LEGACY,
    }
}

impl SecretStore for Compatible<'_> {
    fn get(&self, user: &str) -> Result<Option<String>, SecretError> {
        match self.current.get(user)? {
            Some(secret) => Ok(Some(secret)),
            None => self.legacy.get(user),
        }
    }

    fn set(&self, user: &str, secret: &str) -> Result<(), SecretError> {
        if self.current.get(user)?.is_none() && self.legacy.get(user)?.is_some() {
            return self.legacy.set(user, secret);
        }
        self.current.set(user, secret)
    }

    fn delete(&self, user: &str) -> Result<(), SecretError> {
        // Remove the fallback first so a failed delete can't expose an older key.
        if self.legacy.get(user)?.is_some() {
            self.legacy.delete(user)?;
        }
        self.current.delete(user)
    }
}

impl SecretStore for Service {
    fn get(&self, user: &str) -> Result<Option<String>, SecretError> {
        let entry = keyring::Entry::new(self.0, user).map_err(SecretError::from_keyring)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(SecretError::from_keyring(error)),
        }
    }

    fn set(&self, user: &str, secret: &str) -> Result<(), SecretError> {
        let entry = keyring::Entry::new(self.0, user).map_err(SecretError::from_keyring)?;
        entry
            .set_password(secret)
            .map_err(SecretError::from_keyring)
    }

    fn delete(&self, user: &str) -> Result<(), SecretError> {
        let entry = keyring::Entry::new(self.0, user).map_err(SecretError::from_keyring)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(SecretError::from_keyring(error)),
        }
    }
}

/// In-memory store for tests and scripted runs.
#[derive(Debug, Default)]
pub struct MemoryStore {
    entries: Mutex<BTreeMap<String, String>>,
}

impl MemoryStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, user: &str) -> Result<Option<String>, SecretError> {
        let entries = self.lock();
        Ok(entries.get(user).cloned())
    }

    fn set(&self, user: &str, secret: &str) -> Result<(), SecretError> {
        let mut entries = self.lock();
        entries.insert(user.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, user: &str) -> Result<(), SecretError> {
        let mut entries = self.lock();
        entries.remove(user);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_credentials_are_updated_in_place_and_never_resurface_after_delete() {
        let current = MemoryStore::new();
        let legacy = MemoryStore::new();
        let store = Compatible {
            current: &current,
            legacy: &legacy,
        };
        legacy.set("test", "old").unwrap();
        assert_eq!(store.get("test").unwrap().as_deref(), Some("old"));
        store.set("test", "updated").unwrap();
        assert_eq!(legacy.get("test").unwrap().as_deref(), Some("updated"));
        assert_eq!(current.get("test").unwrap(), None);
        current.set("test", "new").unwrap();
        assert_eq!(store.get("test").unwrap().as_deref(), Some("new"));
        store.delete("test").unwrap();
        assert_eq!(store.get("test").unwrap(), None);
        store.set("test", "fresh").unwrap();
        assert_eq!(current.get("test").unwrap().as_deref(), Some("fresh"));
        assert_eq!(legacy.get("test").unwrap(), None);
    }

    #[test]
    fn memory_store_round_trips_and_deletes() {
        let store = MemoryStore::new();
        assert_eq!(store.get("deepseek"), Ok(None));
        store.set("deepseek", "sk-test").unwrap();
        assert_eq!(store.get("deepseek"), Ok(Some("sk-test".to_owned())));
        store.set("deepseek", "sk-new").unwrap();
        assert_eq!(store.get("deepseek"), Ok(Some("sk-new".to_owned())));
        store.delete("deepseek").unwrap();
        assert_eq!(store.get("deepseek"), Ok(None));
        store.delete("missing").unwrap();
    }

    #[test]
    fn error_messages_do_not_contain_key_material() {
        let error = SecretError::Invalid("bad encoding".to_owned());
        assert!(!error.to_string().contains("sk-"));
        assert!(error.to_string().contains("bad encoding"));
    }
}
