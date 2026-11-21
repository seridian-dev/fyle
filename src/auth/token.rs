//! Authorization-code exchange, refresh-token rotation and revocation. Headless.
//!
//! Rules this module enforces:
//! - Public client: no client secret is ever sent; PKCE verifier is sent on exchange.
//! - Refresh tokens rotate. The rotated token is written to the store before the
//!   response is turned into an access token, and the old token is never cleared
//!   on a failed write.
//! - `invalid_grant` clears the store and requires sign-in again (the server
//!   revokes the session on reuse).
//! - Access tokens live in memory only and count as expired 60 s early.

use super::discovery::Discovery;
use super::http::{HttpClient, HttpError, HttpResponse};
use super::token_store::{RefreshToken, TokenStore, TokenStoreError};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::Deserialize;
use std::time::{Duration, Instant};
use thiserror::Error;

/// An access token counts as expired this long before its real expiry.
pub const EXPIRY_SKEW: Duration = Duration::from_secs(60);

/// Access token held in memory. Debug output is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken {
    value: String,
    expires_at: Instant,
}

impl AccessToken {
    /// The bearer value, for an API request. Do not log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.value
    }

    /// True only when the token stays valid for longer than [`EXPIRY_SKEW`].
    #[must_use]
    pub fn is_usable_at(&self, now: Instant) -> bool {
        self.expires_at
            .checked_duration_since(now)
            .is_some_and(|left| left > EXPIRY_SKEW)
    }
}

impl std::fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccessToken(<redacted>)")
    }
}

/// Endpoints and identifiers for one public client, taken from discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthClient {
    pub issuer: String,
    pub token_endpoint: String,
    pub revocation_endpoint: Option<String>,
    pub client_id: String,
}

impl OAuthClient {
    #[must_use]
    pub fn from_discovery(discovery: &Discovery, client_id: &str) -> Self {
        Self {
            issuer: discovery.issuer.clone(),
            token_endpoint: discovery.token_endpoint.clone(),
            revocation_endpoint: discovery.revocation_endpoint.clone(),
            client_id: client_id.to_owned(),
        }
    }
}

/// Result of a successful exchange or refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSet {
    pub access: AccessToken,
    /// Display email from a validated ID token, when one was returned.
    pub email: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TokenError {
    #[error("sign-in is required")]
    SignInRequired,
    #[error("token endpoint returned HTTP status {0}")]
    Server(u16),
    #[error("token response is malformed")]
    Malformed,
    #[error("identity token does not match this issuer and client")]
    IdTokenMismatch,
    #[error("token request failed: {0}")]
    Http(HttpError),
    #[error("token store failed: {0}")]
    Store(TokenStoreError),
    #[error("provider does not offer token revocation")]
    RevocationUnavailable,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
    id_token: Option<String>,
}

#[derive(Deserialize)]
struct OAuthErrorBody {
    error: Option<String>,
}

#[derive(Deserialize)]
struct IdClaims {
    iss: Option<String>,
    aud: Option<Audience>,
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

/// Exchange an authorization code (with its PKCE verifier) for tokens.
/// The rotated refresh token is stored before this returns.
pub fn exchange_code(
    client: &OAuthClient,
    http: &dyn HttpClient,
    store: &dyn TokenStore,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    now: Instant,
) -> Result<TokenSet, TokenError> {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client.client_id.as_str()),
        ("code_verifier", code_verifier),
    ];
    let response = token_request(client, http, &form)?;
    if response.status != 200 {
        return Err(token_failure(&response));
    }
    let parsed = parse_success(&response)?;
    let rotated = rotated_refresh_token(&parsed)?;
    // Validate identity before anything is persisted, so a rejected sign-in leaves no token behind.
    let email = match parsed.id_token.as_deref() {
        Some(id_token) => identity_email(client, id_token)?,
        None => None,
    };
    let access = access_token(&parsed, now)?;
    store
        .set_refresh_token(rotated)
        .map_err(TokenError::Store)?;
    Ok(TokenSet { access, email })
}

/// Refresh the access token with the stored refresh token and rotate it.
pub fn refresh(
    client: &OAuthClient,
    http: &dyn HttpClient,
    store: &dyn TokenStore,
    now: Instant,
) -> Result<TokenSet, TokenError> {
    let current = store
        .get_refresh_token()
        .map_err(TokenError::Store)?
        .ok_or(TokenError::SignInRequired)?;
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", current.expose()),
        ("client_id", client.client_id.as_str()),
    ];
    let response = token_request(client, http, &form)?;
    if response.status != 200 {
        if is_invalid_grant(&response) {
            store.clear_refresh_token().map_err(TokenError::Store)?;
            return Err(TokenError::SignInRequired);
        }
        return Err(TokenError::Server(response.status));
    }
    let parsed = parse_success(&response)?;
    let rotated = rotated_refresh_token(&parsed)?;
    // Persist the rotated token first; the old one is replaced only by this successful write.
    store
        .set_refresh_token(rotated)
        .map_err(TokenError::Store)?;
    let access = access_token(&parsed, now)?;
    // The rotated token is already saved, so a bad ID token only drops the display email.
    let email = parsed
        .id_token
        .as_deref()
        .and_then(|id_token| identity_email(client, id_token).ok())
        .flatten();
    Ok(TokenSet { access, email })
}

/// Revoke a refresh token at the provider. Callers treat failure as best-effort.
pub fn revoke_refresh_token(
    client: &OAuthClient,
    http: &dyn HttpClient,
    token: &RefreshToken,
) -> Result<(), TokenError> {
    let endpoint = client
        .revocation_endpoint
        .as_deref()
        .ok_or(TokenError::RevocationUnavailable)?;
    let form = [
        ("token", token.expose()),
        ("token_type_hint", "refresh_token"),
        ("client_id", client.client_id.as_str()),
    ];
    let response = http
        .post_form(endpoint, &form, &[("Accept", "application/json")])
        .map_err(TokenError::Http)?;
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(TokenError::Server(response.status))
    }
}

/// Return the cached access token while usable; otherwise run `refresh` and cache its result.
pub fn ensure_access_token(
    cache: &mut Option<AccessToken>,
    now: Instant,
    refresh: impl FnOnce() -> Result<AccessToken, TokenError>,
) -> Result<AccessToken, TokenError> {
    if let Some(token) = cache.as_ref().filter(|token| token.is_usable_at(now)) {
        return Ok(token.clone());
    }
    let fresh = refresh()?;
    *cache = Some(fresh.clone());
    Ok(fresh)
}

/// POST a form to the token endpoint and return the raw response.
fn token_request(
    client: &OAuthClient,
    http: &dyn HttpClient,
    form: &[(&str, &str)],
) -> Result<HttpResponse, TokenError> {
    http.post_form(
        &client.token_endpoint,
        form,
        &[("Accept", "application/json")],
    )
    .map_err(TokenError::Http)
}

fn is_invalid_grant(response: &HttpResponse) -> bool {
    serde_json::from_slice::<OAuthErrorBody>(&response.body)
        .ok()
        .and_then(|body| body.error)
        .is_some_and(|error| error == "invalid_grant")
}

/// Map a non-200 token response to the error the caller should act on.
fn token_failure(response: &HttpResponse) -> TokenError {
    if is_invalid_grant(response) {
        TokenError::SignInRequired
    } else {
        TokenError::Server(response.status)
    }
}

fn parse_success(response: &HttpResponse) -> Result<TokenResponse, TokenError> {
    serde_json::from_slice(&response.body).map_err(|_| TokenError::Malformed)
}

/// A rotated refresh token is mandatory: the server rotates on every use.
fn rotated_refresh_token(parsed: &TokenResponse) -> Result<RefreshToken, TokenError> {
    let value = parsed
        .refresh_token
        .as_deref()
        .ok_or(TokenError::Malformed)?;
    RefreshToken::new(value).map_err(|_| TokenError::Malformed)
}

fn access_token(parsed: &TokenResponse, now: Instant) -> Result<AccessToken, TokenError> {
    let bearer = parsed
        .token_type
        .as_deref()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("bearer"));
    let value = parsed
        .access_token
        .as_deref()
        .filter(|value| !value.is_empty());
    let expires_in = parsed.expires_in.ok_or(TokenError::Malformed)?;
    match value {
        Some(value) if bearer => Ok(AccessToken {
            value: value.to_owned(),
            expires_at: now + Duration::from_secs(expires_in),
        }),
        _ => Err(TokenError::Malformed),
    }
}

/// Read the display email from an ID token received directly from the token endpoint over TLS.
/// Its signature is not verified here (OIDC Core 3.1.3.7); issuer and audience are checked.
fn identity_email(client: &OAuthClient, id_token: &str) -> Result<Option<String>, TokenError> {
    let parts: Vec<&str> = id_token.split('.').collect();
    if parts.len() != 3 {
        return Err(TokenError::Malformed);
    }
    let payload = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| TokenError::Malformed)?;
    let claims: IdClaims = serde_json::from_slice(&payload).map_err(|_| TokenError::Malformed)?;
    let issuer_matches = claims
        .iss
        .as_deref()
        .is_some_and(|iss| iss.trim_end_matches('/') == client.issuer.trim_end_matches('/'));
    let audience_matches = match &claims.aud {
        Some(Audience::One(aud)) => *aud == client.client_id,
        Some(Audience::Many(auds)) => auds.contains(&client.client_id),
        None => false,
    };
    if !issuer_matches || !audience_matches {
        return Err(TokenError::IdTokenMismatch);
    }
    Ok(claims.email.filter(|email| !email.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::discovery::Discovery;
    use crate::auth::test_support::FakeHttp;
    use crate::auth::token_store::MemoryTokenStore;
    use std::cell::Cell;

    const ISSUER: &str = "https://auth.seridian.dev";
    const TOKEN_URL: &str = "https://auth.seridian.dev/oauth/token";
    const REVOKE_URL: &str = "https://auth.seridian.dev/oauth/revoke";
    const CLIENT_ID: &str = "fyle-desktop";
    const REDIRECT: &str = "http://127.0.0.1:53124/callback";

    fn client() -> OAuthClient {
        OAuthClient::from_discovery(
            &Discovery {
                issuer: ISSUER.to_owned(),
                authorization_endpoint: "https://auth.seridian.dev/oauth/authorize".to_owned(),
                token_endpoint: TOKEN_URL.to_owned(),
                revocation_endpoint: Some(REVOKE_URL.to_owned()),
            },
            CLIENT_ID,
        )
    }

    fn id_token(iss: &str, aud: &str, email: Option<&str>) -> String {
        let payload = match email {
            Some(email) => format!(r#"{{"iss":"{iss}","aud":"{aud}","email":"{email}"}}"#),
            None => format!(r#"{{"iss":"{iss}","aud":"{aud}"}}"#),
        };
        format!("eyJhbGciOiJub25lIn0.{}.", URL_SAFE_NO_PAD.encode(payload))
    }

    fn token_body(
        access: &str,
        expires_in: u64,
        refresh: Option<&str>,
        id: Option<&str>,
    ) -> String {
        let mut fields = vec![
            format!(r#""access_token":"{access}""#),
            r#""token_type":"Bearer""#.to_owned(),
            format!(r#""expires_in":{expires_in}"#),
        ];
        if let Some(refresh) = refresh {
            fields.push(format!(r#""refresh_token":"{refresh}""#));
        }
        if let Some(id) = id {
            fields.push(format!(r#""id_token":"{id}""#));
        }
        format!("{{{}}}", fields.join(","))
    }

    fn store_with(token: &str) -> MemoryTokenStore {
        let store = MemoryTokenStore::default();
        store
            .set_refresh_token(RefreshToken::new(token).expect("non-empty"))
            .expect("set");
        store
    }

    fn stored(store: &dyn TokenStore) -> Option<String> {
        store
            .get_refresh_token()
            .expect("get")
            .map(|t| t.expose().to_owned())
    }

    /// Store whose writes always fail, to prove the old token is kept.
    struct FailingWriteStore {
        inner: MemoryTokenStore,
    }

    impl TokenStore for FailingWriteStore {
        fn get_refresh_token(&self) -> Result<Option<RefreshToken>, TokenStoreError> {
            self.inner.get_refresh_token()
        }
        fn set_refresh_token(&self, _token: RefreshToken) -> Result<(), TokenStoreError> {
            Err(TokenStoreError::Backend("disk full".to_owned()))
        }
        fn clear_refresh_token(&self) -> Result<(), TokenStoreError> {
            self.inner.clear_refresh_token()
        }
    }

    fn form_value<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
        form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    // ---- code exchange ----

    #[test]
    fn exchange_posts_pkce_form_without_client_secret() {
        let http = FakeHttp::new();
        http.reply(
            TOKEN_URL,
            200,
            &token_body("at-1", 3600, Some("rt-1"), None),
        );
        let store = MemoryTokenStore::default();
        exchange_code(
            &client(),
            &http,
            &store,
            "code-xyz",
            "verifier-abc",
            REDIRECT,
            Instant::now(),
        )
        .expect("exchange");
        let request = &http.requests()[0];
        assert_eq!(request.method, "POST");
        assert_eq!(
            form_value(&request.form, "grant_type"),
            Some("authorization_code")
        );
        assert_eq!(form_value(&request.form, "code"), Some("code-xyz"));
        assert_eq!(
            form_value(&request.form, "code_verifier"),
            Some("verifier-abc")
        );
        assert_eq!(form_value(&request.form, "redirect_uri"), Some(REDIRECT));
        assert_eq!(form_value(&request.form, "client_id"), Some(CLIENT_ID));
        assert_eq!(
            request.form.len(),
            5,
            "no client_secret or extra fields: {:?}",
            request.form
        );
    }

    #[test]
    fn exchange_stores_rotated_refresh_token_and_returns_usable_access_token() {
        let http = FakeHttp::new();
        http.reply(
            TOKEN_URL,
            200,
            &token_body("at-1", 3600, Some("rt-1"), None),
        );
        let store = MemoryTokenStore::default();
        let now = Instant::now();
        let set =
            exchange_code(&client(), &http, &store, "c", "v", REDIRECT, now).expect("exchange");
        assert_eq!(set.access.expose(), "at-1");
        assert!(set.access.is_usable_at(now));
        assert_eq!(stored(&store).as_deref(), Some("rt-1"));
    }

    #[test]
    fn exchange_without_refresh_token_fails_and_stores_nothing() {
        let http = FakeHttp::new();
        http.reply(TOKEN_URL, 200, &token_body("at-1", 3600, None, None));
        let store = MemoryTokenStore::default();
        assert_eq!(
            exchange_code(&client(), &http, &store, "c", "v", REDIRECT, Instant::now()),
            Err(TokenError::Malformed)
        );
        assert_eq!(stored(&store), None);
    }

    #[test]
    fn exchange_rejects_id_token_for_another_issuer_or_audience() {
        let store = MemoryTokenStore::default();
        for bad in [
            id_token("https://evil.example", CLIENT_ID, Some("a@b.c")),
            id_token(ISSUER, "some-other-app", Some("a@b.c")),
        ] {
            let http = FakeHttp::new();
            http.reply(
                TOKEN_URL,
                200,
                &token_body("at", 3600, Some("rt"), Some(&bad)),
            );
            assert_eq!(
                exchange_code(&client(), &http, &store, "c", "v", REDIRECT, Instant::now()),
                Err(TokenError::IdTokenMismatch)
            );
        }
        assert_eq!(
            stored(&store),
            None,
            "nothing persisted for a rejected sign-in"
        );
    }

    #[test]
    fn exchange_returns_email_from_a_valid_id_token() {
        let http = FakeHttp::new();
        let id = id_token(ISSUER, CLIENT_ID, Some("ada@example.com"));
        http.reply(
            TOKEN_URL,
            200,
            &token_body("at", 3600, Some("rt"), Some(&id)),
        );
        let store = MemoryTokenStore::default();
        let set = exchange_code(&client(), &http, &store, "c", "v", REDIRECT, Instant::now())
            .expect("exchange");
        assert_eq!(set.email.as_deref(), Some("ada@example.com"));
    }

    #[test]
    fn invalid_grant_on_exchange_requires_sign_in() {
        let http = FakeHttp::new();
        http.reply(TOKEN_URL, 400, r#"{"error":"invalid_grant"}"#);
        let store = MemoryTokenStore::default();
        assert_eq!(
            exchange_code(&client(), &http, &store, "c", "v", REDIRECT, Instant::now()),
            Err(TokenError::SignInRequired)
        );
    }

    // ---- refresh and rotation ----

    #[test]
    fn refresh_without_a_stored_token_requires_sign_in_without_network() {
        let http = FakeHttp::new();
        let store = MemoryTokenStore::default();
        assert_eq!(
            refresh(&client(), &http, &store, Instant::now()),
            Err(TokenError::SignInRequired)
        );
        assert!(http.requests().is_empty());
    }

    #[test]
    fn refresh_sends_refresh_grant_and_stores_the_rotated_token() {
        let http = FakeHttp::new();
        http.reply(
            TOKEN_URL,
            200,
            &token_body("at-2", 3600, Some("rt-2"), None),
        );
        let store = store_with("rt-1");
        let now = Instant::now();
        let set = refresh(&client(), &http, &store, now).expect("refresh");
        assert_eq!(set.access.expose(), "at-2");
        assert_eq!(stored(&store).as_deref(), Some("rt-2"));
        let request = &http.requests()[0];
        assert_eq!(
            form_value(&request.form, "grant_type"),
            Some("refresh_token")
        );
        assert_eq!(form_value(&request.form, "refresh_token"), Some("rt-1"));
        assert_eq!(form_value(&request.form, "client_id"), Some(CLIENT_ID));
        assert!(form_value(&request.form, "client_secret").is_none());
    }

    #[test]
    fn failed_rotation_write_keeps_the_old_refresh_token_and_returns_no_access() {
        let http = FakeHttp::new();
        http.reply(
            TOKEN_URL,
            200,
            &token_body("at-2", 3600, Some("rt-2"), None),
        );
        let store = FailingWriteStore {
            inner: store_with("rt-1"),
        };
        assert_eq!(
            refresh(&client(), &http, &store, Instant::now()),
            Err(TokenError::Store(TokenStoreError::Backend(
                "disk full".to_owned()
            )))
        );
        assert_eq!(
            stored(&store),
            Some("rt-1".to_owned()),
            "old token must not be dropped"
        );
    }

    #[test]
    fn invalid_grant_on_refresh_clears_store_and_requires_sign_in() {
        let http = FakeHttp::new();
        http.reply(TOKEN_URL, 400, r#"{"error":"invalid_grant"}"#);
        let store = store_with("rt-stale");
        assert_eq!(
            refresh(&client(), &http, &store, Instant::now()),
            Err(TokenError::SignInRequired)
        );
        assert_eq!(stored(&store), None);
    }

    #[test]
    fn server_errors_on_refresh_keep_the_stored_token() {
        let http = FakeHttp::new();
        http.reply(TOKEN_URL, 503, "");
        let store = store_with("rt-1");
        assert_eq!(
            refresh(&client(), &http, &store, Instant::now()),
            Err(TokenError::Server(503))
        );
        assert_eq!(stored(&store).as_deref(), Some("rt-1"));
    }

    #[test]
    fn refresh_response_without_rotated_token_keeps_the_old_one() {
        let http = FakeHttp::new();
        http.reply(TOKEN_URL, 200, &token_body("at-2", 3600, None, None));
        let store = store_with("rt-1");
        assert_eq!(
            refresh(&client(), &http, &store, Instant::now()),
            Err(TokenError::Malformed)
        );
        assert_eq!(stored(&store).as_deref(), Some("rt-1"));
    }

    #[test]
    fn refresh_rejects_non_bearer_token_type() {
        let http = FakeHttp::new();
        http.reply(
            TOKEN_URL,
            200,
            r#"{"access_token":"at","token_type":"mac","expires_in":3600,"refresh_token":"rt-2"}"#,
        );
        let store = store_with("rt-1");
        assert_eq!(
            refresh(&client(), &http, &store, Instant::now()),
            Err(TokenError::Malformed)
        );
    }

    // ---- access token expiry and caching ----

    #[test]
    fn access_token_counts_as_expired_inside_the_sixty_second_skew() {
        let http = FakeHttp::new();
        http.reply(TOKEN_URL, 200, &token_body("at", 120, Some("rt-2"), None));
        let store = store_with("rt-1");
        let now = Instant::now();
        let token = refresh(&client(), &http, &store, now)
            .expect("refresh")
            .access;
        assert!(token.is_usable_at(now), "120 s left is usable");
        assert!(
            token.is_usable_at(now + Duration::from_secs(59)),
            "61 s left is still usable"
        );
        assert!(
            !token.is_usable_at(now + Duration::from_secs(60)),
            "exactly the skew window is expired"
        );
        assert!(!token.is_usable_at(now + Duration::from_secs(600)));
    }

    #[test]
    fn access_token_debug_is_redacted() {
        let http = FakeHttp::new();
        http.reply(
            TOKEN_URL,
            200,
            &token_body("very-secret-access", 3600, Some("rt"), None),
        );
        let store = MemoryTokenStore::default();
        let set = exchange_code(&client(), &http, &store, "c", "v", REDIRECT, Instant::now())
            .expect("exchange");
        let rendered = format!("{:?}", set.access);
        assert!(!rendered.contains("very-secret-access"), "{rendered}");
    }

    #[test]
    fn ensure_reuses_a_usable_cached_token_without_refreshing() {
        let now = Instant::now();
        let mut cache = Some(AccessToken {
            value: "cached".to_owned(),
            expires_at: now + Duration::from_secs(3600),
        });
        let token =
            ensure_access_token(&mut cache, now, || panic!("must not refresh")).expect("cached");
        assert_eq!(token.expose(), "cached");
    }

    #[test]
    fn ensure_refreshes_when_the_cached_token_is_inside_the_skew() {
        let now = Instant::now();
        let mut cache = Some(AccessToken {
            value: "old".to_owned(),
            expires_at: now + Duration::from_secs(30),
        });
        let refreshed = Cell::new(false);
        let token = ensure_access_token(&mut cache, now, || {
            refreshed.set(true);
            Ok(AccessToken {
                value: "new".to_owned(),
                expires_at: now + Duration::from_secs(3600),
            })
        })
        .expect("refreshed");
        assert!(refreshed.get());
        assert_eq!(token.expose(), "new");
        assert_eq!(cache.as_ref().map(AccessToken::expose), Some("new"));
    }

    // ---- revocation ----

    #[test]
    fn revoke_posts_token_with_hint_and_client_id() {
        let http = FakeHttp::new();
        http.reply(REVOKE_URL, 200, "");
        let token = RefreshToken::new("rt-9").expect("non-empty");
        revoke_refresh_token(&client(), &http, &token).expect("revoked");
        let request = &http.requests()[0];
        assert_eq!(request.url, REVOKE_URL);
        assert_eq!(form_value(&request.form, "token"), Some("rt-9"));
        assert_eq!(
            form_value(&request.form, "token_type_hint"),
            Some("refresh_token")
        );
        assert_eq!(form_value(&request.form, "client_id"), Some(CLIENT_ID));
    }

    #[test]
    fn revoke_without_an_endpoint_is_reported() {
        let mut no_revoke = client();
        no_revoke.revocation_endpoint = None;
        let http = FakeHttp::new();
        let token = RefreshToken::new("rt").expect("non-empty");
        assert_eq!(
            revoke_refresh_token(&no_revoke, &http, &token),
            Err(TokenError::RevocationUnavailable)
        );
        assert!(http.requests().is_empty());
    }

    #[test]
    fn revoke_server_error_is_reported() {
        let http = FakeHttp::new();
        http.reply(REVOKE_URL, 500, "");
        let token = RefreshToken::new("rt").expect("non-empty");
        assert_eq!(
            revoke_refresh_token(&client(), &http, &token),
            Err(TokenError::Server(500))
        );
    }
}
