//! Refresh-token storage in the operating system keychain (via the `keyring` crate).
//!
//! Compiled only with the `keychain` feature. Items use the service name
//! `dev.seridian.fyle`. The store never logs or formats the token itself.

use super::token_store::{RefreshToken, TokenStore, TokenStoreError};
use keyring::Entry;

/// Keychain service name for Fyle sign-in items.
pub const KEYCHAIN_SERVICE: &str = "dev.seridian.fyle";
/// Account name of the single refresh-token item.
pub const KEYCHAIN_ACCOUNT: &str = "seridian-account";

/// Stores the refresh token as the password of one keychain item.
pub struct KeychainTokenStore {
    entry: Entry,
}

impl KeychainTokenStore {
    /// Store bound to the production service and account names.
    pub fn new() -> Result<Self, TokenStoreError> {
        Self::with_names(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
    }

    /// Store bound to explicit names. Tests use this so they never touch the real item.
    pub fn with_names(service: &str, account: &str) -> Result<Self, TokenStoreError> {
        let entry = Entry::new(service, account).map_err(backend_error)?;
        Ok(Self { entry })
    }
}

/// Map a keyring read result. A missing item is an empty store, not an error.
pub fn map_get(result: keyring::Result<String>) -> Result<Option<RefreshToken>, TokenStoreError> {
    match result {
        Ok(value) if value.is_empty() => Ok(None),
        Ok(value) => RefreshToken::new(value).map(Some).map_err(|_| {
            TokenStoreError::Backend("keychain item is not a refresh token".to_owned())
        }),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(backend_error(error)),
    }
}

/// Map a keyring delete result. Deleting a missing item succeeds.
pub fn map_delete(result: keyring::Result<()>) -> Result<(), TokenStoreError> {
    match result {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(backend_error(error)),
    }
}

impl TokenStore for KeychainTokenStore {
    fn get_refresh_token(&self) -> Result<Option<RefreshToken>, TokenStoreError> {
        map_get(self.entry.get_password())
    }

    fn set_refresh_token(&self, token: RefreshToken) -> Result<(), TokenStoreError> {
        self.entry
            .set_password(token.expose())
            .map_err(backend_error)
    }

    fn clear_refresh_token(&self) -> Result<(), TokenStoreError> {
        map_delete(self.entry.delete_credential())
    }
}

/// Keyring error text names the failing platform call; it never contains the token.
fn backend_error(error: keyring::Error) -> TokenStoreError {
    TokenStoreError::Backend(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token_store::contract::assert_store_contract;

    #[test]
    fn production_names_match_the_documented_service() {
        assert_eq!(KEYCHAIN_SERVICE, "dev.seridian.fyle");
        assert_eq!(KEYCHAIN_ACCOUNT, "seridian-account");
    }

    #[test]
    fn missing_keychain_item_reads_as_signed_out() {
        assert_eq!(map_get(Err(keyring::Error::NoEntry)), Ok(None));
    }

    #[test]
    fn stored_password_becomes_a_refresh_token() {
        let token = map_get(Ok("rt-from-keychain".to_owned()))
            .expect("read")
            .expect("token");
        assert_eq!(token.expose(), "rt-from-keychain");
    }

    #[test]
    fn empty_stored_password_reads_as_signed_out() {
        assert_eq!(map_get(Ok(String::new())), Ok(None));
    }

    #[test]
    fn backend_read_failure_is_reported_without_a_token() {
        match map_get(Err(keyring::Error::PlatformFailure(Box::new(
            std::io::Error::other("platform down"),
        )))) {
            Err(TokenStoreError::Backend(message)) => assert!(!message.is_empty()),
            other => panic!("expected backend error, got {other:?}"),
        }
    }

    #[test]
    fn deleting_a_missing_item_succeeds() {
        assert_eq!(map_delete(Err(keyring::Error::NoEntry)), Ok(()));
        assert_eq!(map_delete(Ok(())), Ok(()));
    }

    #[test]
    fn delete_backend_failure_is_reported() {
        assert!(matches!(
            map_delete(Err(keyring::Error::PlatformFailure(Box::new(
                std::io::Error::other("platform down")
            )))),
            Err(TokenStoreError::Backend(_))
        ));
    }

    /// Runs the shared contract against the real OS keychain.
    /// Ignored by default: it writes to the keychain of the machine running it. It uses a
    /// dedicated test service so the production item is never touched. Run it manually with
    /// `cargo test --features keychain -- --ignored keychain_contract`.
    #[test]
    #[ignore = "touches the real OS keychain; run manually on a developer machine"]
    fn keychain_contract_against_the_os_keychain() {
        let store = KeychainTokenStore::with_names("dev.seridian.fyle.test", "contract-test")
            .expect("keychain available");
        assert_store_contract(&store);
    }
}
