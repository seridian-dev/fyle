//! Refresh-token storage behind a trait. `MemoryTokenStore` serves tests and headless
//! use; `keychain::KeychainTokenStore` (feature `keychain`) stores the token in the OS
//! keychain. Every implementation must pass `contract::assert_store_contract`.

use std::sync::Mutex;
use thiserror::Error;

/// A refresh token. Debug output is redacted so it cannot reach logs by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshToken(String);

impl RefreshToken {
    pub fn new(value: impl Into<String>) -> Result<Self, TokenStoreError> {
        let value = value.into();
        if value.is_empty() {
            Err(TokenStoreError::EmptyToken)
        } else {
            Ok(Self(value))
        }
    }

    /// The raw token, for the one request that presents it. Do not log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RefreshToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RefreshToken(<redacted>)")
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TokenStoreError {
    #[error("refresh token must not be empty")]
    EmptyToken,
    #[error("token store lock was poisoned by an earlier panic")]
    Poisoned,
    #[error("token store backend failed: {0}")]
    Backend(String),
}

/// Persist at most one refresh token for the signed-in account.
pub trait TokenStore: Send + Sync {
    fn get_refresh_token(&self) -> Result<Option<RefreshToken>, TokenStoreError>;
    fn set_refresh_token(&self, token: RefreshToken) -> Result<(), TokenStoreError>;
    fn clear_refresh_token(&self) -> Result<(), TokenStoreError>;
}

/// Process-local store. Tokens are lost when the process exits.
#[derive(Debug, Default)]
pub struct MemoryTokenStore {
    slot: Mutex<Option<RefreshToken>>,
}

impl MemoryTokenStore {
    fn slot(&self) -> Result<std::sync::MutexGuard<'_, Option<RefreshToken>>, TokenStoreError> {
        self.slot.lock().map_err(|_| TokenStoreError::Poisoned)
    }
}

impl TokenStore for MemoryTokenStore {
    fn get_refresh_token(&self) -> Result<Option<RefreshToken>, TokenStoreError> {
        Ok(self.slot()?.clone())
    }

    fn set_refresh_token(&self, token: RefreshToken) -> Result<(), TokenStoreError> {
        *self.slot()? = Some(token);
        Ok(())
    }

    fn clear_refresh_token(&self) -> Result<(), TokenStoreError> {
        *self.slot()? = None;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod contract {
    use super::*;

    /// Contract every TokenStore implementation must satisfy.
    pub(crate) fn assert_store_contract(store: &dyn TokenStore) {
        assert_eq!(
            store.get_refresh_token().expect("get"),
            None,
            "starts empty"
        );
        store.clear_refresh_token().expect("clearing empty is ok");

        let first = RefreshToken::new("rt-first").expect("non-empty");
        store.set_refresh_token(first.clone()).expect("set");
        assert_eq!(store.get_refresh_token().expect("get"), Some(first));

        let second = RefreshToken::new("rt-second").expect("non-empty");
        store.set_refresh_token(second.clone()).expect("overwrite");
        assert_eq!(store.get_refresh_token().expect("get"), Some(second));

        store.clear_refresh_token().expect("clear");
        assert_eq!(store.get_refresh_token().expect("get"), None);
        store.clear_refresh_token().expect("clear is idempotent");
    }
}

#[cfg(test)]
mod tests {
    use super::contract::assert_store_contract;
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn memory_store_satisfies_contract() {
        assert_store_contract(&MemoryTokenStore::default());
    }

    #[test]
    fn refresh_token_rejects_empty_value() {
        assert_eq!(RefreshToken::new(""), Err(TokenStoreError::EmptyToken));
    }

    #[test]
    fn refresh_token_debug_is_redacted() {
        let token = RefreshToken::new("super-secret-value").expect("non-empty");
        let rendered = format!("{token:?}");
        assert!(!rendered.contains("super-secret-value"), "{rendered}");
        assert_eq!(token.expose(), "super-secret-value");
    }

    #[test]
    fn separate_memory_stores_do_not_share_tokens() {
        let a = MemoryTokenStore::default();
        let b = MemoryTokenStore::default();
        a.set_refresh_token(RefreshToken::new("only-in-a").expect("non-empty"))
            .expect("set");
        assert_eq!(b.get_refresh_token().expect("get"), None);
    }

    #[test]
    fn shared_store_is_visible_across_threads() {
        let store: Arc<dyn TokenStore> = Arc::new(MemoryTokenStore::default());
        let writer = Arc::clone(&store);
        thread::spawn(move || {
            writer
                .set_refresh_token(RefreshToken::new("from-thread").expect("non-empty"))
                .expect("set");
        })
        .join()
        .expect("writer thread");
        assert_eq!(
            store
                .get_refresh_token()
                .expect("get")
                .map(|t| t.expose().to_owned()),
            Some("from-thread".to_owned())
        );
    }

    #[test]
    fn poisoned_lock_is_reported_not_panicked() {
        let store = Arc::new(MemoryTokenStore::default());
        let poisoner = Arc::clone(&store);
        let _ = thread::spawn(move || {
            let _guard = poisoner.slot.lock().expect("lock");
            panic!("poison the lock");
        })
        .join();
        assert_eq!(store.get_refresh_token(), Err(TokenStoreError::Poisoned));
        assert_eq!(
            store.set_refresh_token(RefreshToken::new("x").expect("non-empty")),
            Err(TokenStoreError::Poisoned)
        );
    }
}
