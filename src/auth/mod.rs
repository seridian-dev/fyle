//! Seridian account sign-in building blocks. Headless: no GUI imports.
//!
//! The OAuth/OIDC flow is assembled from these parts: PKCE values, a loopback
//! redirect listener, the authorization URL and a refresh-token store.

pub mod authorize_url;
pub mod config;
pub mod discovery;
pub mod flow;
pub mod http;
#[cfg(feature = "keychain")]
pub mod keychain;
pub mod loopback;
pub mod pkce;
#[cfg(test)]
pub(crate) mod test_support;
pub mod token;
pub mod token_store;
