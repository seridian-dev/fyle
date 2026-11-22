//! End-to-end sign-in and sign-out orchestration. Headless.
//!
//! The browser is passed in as a closure, so the library never launches one.
//! The GUI supplies `webbrowser::open`; tests supply a closure that plays the
//! provider's redirect over a real loopback socket.

use super::authorize_url::{build_authorization_url, AuthorizationParams, DEFAULT_SCOPES};
use super::config::AuthConfig;
use super::discovery::Discovery;
use super::discovery::{fetch_discovery, DiscoveryError};
use super::http::HttpClient;
use super::loopback::{LoopbackError, LoopbackRedirect};
use super::pkce::{generate_code_verifier, s256_challenge, PkceError, MAX_VERIFIER_LEN};
use super::token::{exchange_code, revoke_refresh_token, OAuthClient, TokenError, TokenSet};
use super::token_store::{TokenStore, TokenStoreError};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use std::time::{Duration, Instant};
use thiserror::Error;

/// How long the browser has to complete sign-in before the attempt is abandoned.
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Error)]
pub enum SignInError {
    #[error("could not read the sign-in configuration: {0}")]
    Discovery(#[from] DiscoveryError),
    #[error("could not start sign-in")]
    Authorize(super::authorize_url::AuthorizeUrlError),
    #[error("could not create a sign-in value")]
    Pkce(#[from] PkceError),
    #[error("could not open the browser")]
    Browser(String),
    #[error("sign-in did not complete: {0}")]
    Callback(#[from] LoopbackError),
    #[error("token exchange failed: {0}")]
    Token(#[from] TokenError),
}

/// Run the whole sign-in: discovery, PKCE, loopback redirect, browser, code exchange.
/// On success the rotated refresh token is in `store` and the returned tokens are in memory.
pub fn sign_in(
    config: &AuthConfig,
    http: &dyn HttpClient,
    store: &dyn TokenStore,
    open_browser: impl FnOnce(&str) -> Result<(), String>,
    timeout: Duration,
) -> Result<TokenSet, SignInError> {
    let discovery = fetch_discovery(http, &config.issuer)?;
    let client = OAuthClient::from_discovery(&discovery, &config.client_id);
    let verifier = generate_code_verifier(MAX_VERIFIER_LEN)?;
    let challenge = s256_challenge(&verifier);
    let state = generate_state()?;
    let redirect = LoopbackRedirect::bind()
        .map_err(|error| SignInError::Callback(LoopbackError::Io(error)))?;
    let redirect_uri = redirect.redirect_uri();
    let authorization_url = build_authorization_url(&AuthorizationParams {
        authorization_endpoint: &discovery.authorization_endpoint,
        client_id: &config.client_id,
        redirect_uri: &redirect_uri,
        scopes: DEFAULT_SCOPES,
        state: &state,
        code_challenge: &challenge,
    })
    .map_err(SignInError::Authorize)?;
    open_browser(&authorization_url).map_err(SignInError::Browser)?;
    let code = redirect.wait_for_code(&state, timeout)?;
    Ok(exchange_code(
        &client,
        http,
        store,
        code.as_str(),
        &verifier,
        &redirect_uri,
        Instant::now(),
    )?)
}

/// Revoke the refresh token at the provider when possible, then clear the local store.
/// Revocation failures are ignored: the local sign-out always completes.
pub fn sign_out(
    discovery: Option<&Discovery>,
    client_id: &str,
    http: &dyn HttpClient,
    store: &dyn TokenStore,
) -> Result<(), TokenStoreError> {
    // Revocation is best effort: the local sign-out must complete even if the network is down.
    let token = store.get_refresh_token().unwrap_or(None);
    if let (Some(discovery), Some(token)) = (discovery, token) {
        let client = OAuthClient::from_discovery(discovery, client_id);
        let _ = revoke_refresh_token(&client, http, &token);
    }
    store.clear_refresh_token()
}

/// Fresh random state value for the authorization request (32 bytes, base64url).
pub fn generate_state() -> Result<String, PkceError> {
    let mut bytes = [0_u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| PkceError::Entropy)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::http::HttpError;
    use crate::auth::test_support::FakeHttp;
    use crate::auth::token_store::{MemoryTokenStore, RefreshToken};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Mutex;
    use std::thread;

    const ISSUER: &str = "https://auth.seridian.dev";
    const DISCOVERY_URL: &str = "https://auth.seridian.dev/.well-known/openid-configuration";
    const TOKEN_URL: &str = "https://auth.seridian.dev/oauth/token";
    const REVOKE_URL: &str = "https://auth.seridian.dev/oauth/revoke";

    fn config() -> AuthConfig {
        AuthConfig {
            issuer: ISSUER.to_owned(),
            api_base: "https://api.seridian.dev".to_owned(),
            client_id: "fyle-desktop".to_owned(),
            organization_override: None,
            saved_organization: Some("org_1".to_owned()),
        }
    }

    fn discovery_document() -> String {
        format!(
            r#"{{"issuer":"{ISSUER}","authorization_endpoint":"{ISSUER}/oauth/authorize",
            "token_endpoint":"{TOKEN_URL}","revocation_endpoint":"{REVOKE_URL}",
            "code_challenge_methods_supported":["S256"]}}"#
        )
    }

    fn provider_with_tokens(refresh: &str) -> FakeHttp {
        let http = FakeHttp::new();
        http.reply(DISCOVERY_URL, 200, &discovery_document());
        http.reply(
            TOKEN_URL,
            200,
            &format!(
                r#"{{"access_token":"at-1","token_type":"Bearer","expires_in":3600,"refresh_token":"{refresh}"}}"#
            ),
        );
        http
    }

    /// Plays the provider's redirect: reads the authorization URL, then calls back over
    /// the loopback socket with `callback_query` appended. Records the PKCE challenge.
    fn browser_redirecting<'a>(
        challenge: &'a Mutex<Option<String>>,
        callback_query: &'static str,
    ) -> impl FnOnce(&str) -> Result<(), String> + 'a {
        move |authorization_url: &str| {
            let url = url::Url::parse(authorization_url).map_err(|e| e.to_string())?;
            let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
            *challenge.lock().expect("lock") = params.get("code_challenge").cloned();
            let redirect = url::Url::parse(&params["redirect_uri"]).map_err(|e| e.to_string())?;
            let port = redirect.port().expect("port");
            let state = params["state"].clone();
            let query = callback_query.replace("STATE", &state);
            thread::spawn(move || {
                let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
                write!(
                    stream,
                    "GET /callback?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
                )
                .expect("write");
                let mut sink = String::new();
                let _ = stream.read_to_string(&mut sink);
            });
            Ok(())
        }
    }

    fn form_value(form: &[(String, String)], key: &str) -> Option<String> {
        form.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn sign_in_completes_the_pkce_loopback_flow() {
        let http = provider_with_tokens("rt-1");
        let store = MemoryTokenStore::default();
        let challenge = Mutex::new(None);
        let tokens = sign_in(
            &config(),
            &http,
            &store,
            browser_redirecting(&challenge, "code=the-code&state=STATE"),
            Duration::from_secs(10),
        )
        .expect("signed in");

        assert_eq!(tokens.access.expose(), "at-1");
        assert_eq!(
            store
                .get_refresh_token()
                .expect("get")
                .map(|t| t.expose().to_owned()),
            Some("rt-1".to_owned())
        );
        let token_request = http
            .requests()
            .into_iter()
            .find(|r| r.url == TOKEN_URL)
            .expect("token request");
        assert_eq!(
            form_value(&token_request.form, "code").as_deref(),
            Some("the-code")
        );
        let verifier = form_value(&token_request.form, "code_verifier").expect("verifier");
        assert_eq!(
            Some(s256_challenge(&verifier)),
            challenge.lock().expect("lock").clone(),
            "the verifier must match the challenge sent to the browser"
        );
        assert!(verifier.len() >= 43 && verifier.len() <= MAX_VERIFIER_LEN);
    }

    #[test]
    fn sign_in_without_a_callback_times_out() {
        let http = provider_with_tokens("rt-1");
        let store = MemoryTokenStore::default();
        let result = sign_in(
            &config(),
            &http,
            &store,
            |_| Ok(()),
            Duration::from_millis(200),
        );
        assert!(matches!(
            result,
            Err(SignInError::Callback(LoopbackError::Timeout))
        ));
        assert_eq!(store.get_refresh_token().expect("get"), None);
    }

    #[test]
    fn browser_failure_is_reported() {
        let http = provider_with_tokens("rt-1");
        let store = MemoryTokenStore::default();
        let result = sign_in(
            &config(),
            &http,
            &store,
            |_| Err("no browser".to_owned()),
            Duration::from_secs(5),
        );
        assert!(matches!(result, Err(SignInError::Browser(message)) if message == "no browser"));
    }

    #[test]
    fn unreachable_discovery_stops_before_the_browser_opens() {
        let http = FakeHttp::new();
        http.fail(DISCOVERY_URL, HttpError::Transport("dns".to_owned()));
        let store = MemoryTokenStore::default();
        let result = sign_in(
            &config(),
            &http,
            &store,
            |_| panic!("browser must not open"),
            Duration::from_secs(5),
        );
        assert!(matches!(result, Err(SignInError::Discovery(_))));
    }

    #[test]
    fn provider_error_for_the_expected_state_fails_sign_in() {
        let http = provider_with_tokens("rt-1");
        let store = MemoryTokenStore::default();
        let challenge = Mutex::new(None);
        let result = sign_in(
            &config(),
            &http,
            &store,
            browser_redirecting(&challenge, "error=access_denied&state=STATE"),
            Duration::from_secs(10),
        );
        assert!(matches!(
            result,
            Err(SignInError::Callback(LoopbackError::Provider(code))) if code == "access_denied"
        ));
        assert!(http.requests().iter().all(|r| r.url != TOKEN_URL));
    }

    #[test]
    fn sign_out_revokes_then_clears_the_local_token() {
        let http = FakeHttp::new();
        http.reply(REVOKE_URL, 200, "");
        let store = MemoryTokenStore::default();
        store
            .set_refresh_token(RefreshToken::new("rt-9").expect("token"))
            .expect("set");
        let discovery = Discovery {
            issuer: ISSUER.to_owned(),
            authorization_endpoint: format!("{ISSUER}/oauth/authorize"),
            token_endpoint: TOKEN_URL.to_owned(),
            revocation_endpoint: Some(REVOKE_URL.to_owned()),
        };
        sign_out(Some(&discovery), "fyle-desktop", &http, &store).expect("signed out");
        assert_eq!(store.get_refresh_token().expect("get"), None);
        let revoke = http
            .requests()
            .into_iter()
            .find(|r| r.url == REVOKE_URL)
            .expect("revoke");
        assert_eq!(form_value(&revoke.form, "token").as_deref(), Some("rt-9"));
    }

    #[test]
    fn sign_out_clears_locally_even_when_revocation_fails() {
        let http = FakeHttp::new();
        http.fail(REVOKE_URL, HttpError::Transport("offline".to_owned()));
        let store = MemoryTokenStore::default();
        store
            .set_refresh_token(RefreshToken::new("rt-9").expect("token"))
            .expect("set");
        let discovery = Discovery {
            issuer: ISSUER.to_owned(),
            authorization_endpoint: format!("{ISSUER}/oauth/authorize"),
            token_endpoint: TOKEN_URL.to_owned(),
            revocation_endpoint: Some(REVOKE_URL.to_owned()),
        };
        sign_out(Some(&discovery), "fyle-desktop", &http, &store).expect("signed out");
        assert_eq!(store.get_refresh_token().expect("get"), None);
    }

    #[test]
    fn sign_out_without_discovery_still_clears_the_store() {
        let http = FakeHttp::new();
        let store = MemoryTokenStore::default();
        store
            .set_refresh_token(RefreshToken::new("rt-9").expect("token"))
            .expect("set");
        sign_out(None, "fyle-desktop", &http, &store).expect("signed out");
        assert_eq!(store.get_refresh_token().expect("get"), None);
        assert!(http.requests().is_empty());
    }

    #[test]
    fn generated_state_is_unique_base64url_and_long_enough() {
        let a = generate_state().expect("state");
        let b = generate_state().expect("state");
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn authorization_request_uses_the_default_scopes() {
        assert!(DEFAULT_SCOPES.contains(&"offline_access"));
        let params = AuthorizationParams {
            authorization_endpoint: "https://auth.seridian.dev/oauth/authorize",
            client_id: "fyle-desktop",
            redirect_uri: "http://127.0.0.1:1/callback",
            scopes: DEFAULT_SCOPES,
            state: "s",
            code_challenge: "c",
        };
        assert!(build_authorization_url(&params)
            .expect("url")
            .contains("offline_access"));
    }
}
