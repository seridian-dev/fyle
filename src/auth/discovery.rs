//! OpenID Connect discovery for the Seridian issuer. Headless.
//!
//! Fetches `<issuer>/.well-known/openid-configuration` and keeps only what the
//! sign-in flow needs. The issuer in the document must match the configured
//! issuer exactly, and every endpoint must be https (loopback http for dev).

use super::http::{check_transport_url, HttpClient, HttpError};
use serde::Deserialize;
use thiserror::Error;

/// Endpoints the sign-in and account flows use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub revocation_endpoint: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DiscoveryError {
    #[error("discovery request failed: {0}")]
    Http(HttpError),
    #[error("discovery returned HTTP status {0}")]
    Status(u16),
    #[error("discovery document is malformed or lacks a required endpoint")]
    Malformed,
    #[error("discovery issuer does not match the configured issuer")]
    IssuerMismatch,
    #[error("discovery endpoint `{0}` must use https")]
    InsecureEndpoint(&'static str),
    #[error("provider does not advertise PKCE S256")]
    NoS256,
}

#[derive(Deserialize)]
struct RawDocument {
    issuer: Option<String>,
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
    revocation_endpoint: Option<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
}

/// Well-known discovery URL for an issuer, tolerating a trailing slash.
#[must_use]
pub fn discovery_url(issuer: &str) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    )
}

/// Fetch and validate the discovery document for `issuer`.
pub fn fetch_discovery(http: &dyn HttpClient, issuer: &str) -> Result<Discovery, DiscoveryError> {
    let url = discovery_url(issuer);
    let response = http
        .get(&url, &[("Accept", "application/json")])
        .map_err(DiscoveryError::Http)?;
    if response.status != 200 {
        return Err(DiscoveryError::Status(response.status));
    }
    parse_discovery(issuer, &response.body)
}

/// Parse and validate a discovery document against the configured issuer.
pub fn parse_discovery(issuer: &str, body: &[u8]) -> Result<Discovery, DiscoveryError> {
    let raw: RawDocument = serde_json::from_slice(body).map_err(|_| DiscoveryError::Malformed)?;

    let document_issuer = raw.issuer.ok_or(DiscoveryError::Malformed)?;
    if document_issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err(DiscoveryError::IssuerMismatch);
    }

    let methods = raw
        .code_challenge_methods_supported
        .ok_or(DiscoveryError::NoS256)?;
    if !methods.iter().any(|method| method == "S256") {
        return Err(DiscoveryError::NoS256);
    }

    let authorization_endpoint = secure_endpoint(
        raw.authorization_endpoint
            .ok_or(DiscoveryError::Malformed)?,
        "authorization_endpoint",
    )?;
    let token_endpoint = secure_endpoint(
        raw.token_endpoint.ok_or(DiscoveryError::Malformed)?,
        "token_endpoint",
    )?;
    let revocation_endpoint = raw
        .revocation_endpoint
        .map(|endpoint| secure_endpoint(endpoint, "revocation_endpoint"))
        .transpose()?;

    Ok(Discovery {
        issuer: document_issuer,
        authorization_endpoint,
        token_endpoint,
        revocation_endpoint,
    })
}

fn secure_endpoint(endpoint: String, name: &'static str) -> Result<String, DiscoveryError> {
    check_transport_url(&endpoint).map_err(|_| DiscoveryError::InsecureEndpoint(name))?;
    Ok(endpoint)
}

#[cfg(test)]
mod tests {
    use super::super::http::HttpError;
    use super::super::test_support::FakeHttp;
    use super::*;

    const ISSUER: &str = "https://auth.seridian.dev";

    fn document(overrides: &[(&str, &str)]) -> String {
        let mut fields = [
            ("issuer", "\"https://auth.seridian.dev\""),
            (
                "authorization_endpoint",
                "\"https://auth.seridian.dev/oauth/authorize\"",
            ),
            (
                "token_endpoint",
                "\"https://auth.seridian.dev/oauth/token\"",
            ),
            (
                "revocation_endpoint",
                "\"https://auth.seridian.dev/oauth/revoke\"",
            ),
            ("code_challenge_methods_supported", "[\"S256\"]"),
        ];
        for (key, value) in overrides {
            if let Some(field) = fields.iter_mut().find(|(name, _)| name == key) {
                field.1 = value;
            }
        }
        let body: Vec<String> = fields
            .iter()
            .map(|(k, v)| format!("\"{k}\": {v}"))
            .collect();
        format!("{{{}}}", body.join(", "))
    }

    #[test]
    fn parses_required_endpoints_and_revocation() {
        let found = parse_discovery(ISSUER, document(&[]).as_bytes()).expect("valid");
        assert_eq!(found.issuer, ISSUER);
        assert_eq!(
            found.authorization_endpoint,
            "https://auth.seridian.dev/oauth/authorize"
        );
        assert_eq!(
            found.token_endpoint,
            "https://auth.seridian.dev/oauth/token"
        );
        assert_eq!(
            found.revocation_endpoint.as_deref(),
            Some("https://auth.seridian.dev/oauth/revoke")
        );
    }

    #[test]
    fn revocation_endpoint_is_optional() {
        let body = r#"{"issuer":"https://auth.seridian.dev",
            "authorization_endpoint":"https://auth.seridian.dev/a",
            "token_endpoint":"https://auth.seridian.dev/t",
            "code_challenge_methods_supported":["S256"]}"#;
        let found = parse_discovery(ISSUER, body.as_bytes()).expect("valid");
        assert_eq!(found.revocation_endpoint, None);
    }

    #[test]
    fn fetch_uses_well_known_path_and_tolerates_trailing_slash() {
        let http = FakeHttp::new();
        http.reply(
            "https://auth.seridian.dev/.well-known/openid-configuration",
            200,
            &document(&[]),
        );
        let found = fetch_discovery(&http, "https://auth.seridian.dev/").expect("valid");
        assert_eq!(
            found.token_endpoint,
            "https://auth.seridian.dev/oauth/token"
        );
        let requests = http.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://auth.seridian.dev/.well-known/openid-configuration"
        );
        assert_eq!(requests[0].method, "GET");
    }

    #[test]
    fn issuer_must_match_the_configured_issuer() {
        let body = document(&[("issuer", "\"https://evil.example\"")]);
        assert_eq!(
            parse_discovery(ISSUER, body.as_bytes()),
            Err(DiscoveryError::IssuerMismatch)
        );
    }

    #[test]
    fn missing_issuer_is_malformed() {
        let body = r#"{"authorization_endpoint":"https://a","token_endpoint":"https://t",
            "code_challenge_methods_supported":["S256"]}"#;
        assert_eq!(
            parse_discovery(ISSUER, body.as_bytes()),
            Err(DiscoveryError::Malformed)
        );
    }

    #[test]
    fn remote_plaintext_endpoints_are_refused() {
        let body = document(&[("token_endpoint", "\"http://auth.seridian.dev/oauth/token\"")]);
        assert_eq!(
            parse_discovery(ISSUER, body.as_bytes()),
            Err(DiscoveryError::InsecureEndpoint("token_endpoint"))
        );
    }

    #[test]
    fn loopback_http_endpoints_are_allowed_for_development() {
        let body = r#"{"issuer":"http://127.0.0.1:8080",
            "authorization_endpoint":"http://127.0.0.1:8080/a",
            "token_endpoint":"http://127.0.0.1:8080/t",
            "code_challenge_methods_supported":["S256"]}"#;
        assert!(parse_discovery("http://127.0.0.1:8080", body.as_bytes()).is_ok());
    }

    #[test]
    fn missing_token_endpoint_is_malformed() {
        let body = r#"{"issuer":"https://auth.seridian.dev",
            "authorization_endpoint":"https://auth.seridian.dev/a",
            "code_challenge_methods_supported":["S256"]}"#;
        assert_eq!(
            parse_discovery(ISSUER, body.as_bytes()),
            Err(DiscoveryError::Malformed)
        );
    }

    #[test]
    fn provider_without_s256_is_refused() {
        let plain = document(&[("code_challenge_methods_supported", "[\"plain\"]")]);
        assert_eq!(
            parse_discovery(ISSUER, plain.as_bytes()),
            Err(DiscoveryError::NoS256)
        );
        let absent = r#"{"issuer":"https://auth.seridian.dev",
            "authorization_endpoint":"https://auth.seridian.dev/a",
            "token_endpoint":"https://auth.seridian.dev/t"}"#;
        assert_eq!(
            parse_discovery(ISSUER, absent.as_bytes()),
            Err(DiscoveryError::NoS256)
        );
    }

    #[test]
    fn non_json_body_is_malformed() {
        assert_eq!(
            parse_discovery(ISSUER, b"<html>not json</html>"),
            Err(DiscoveryError::Malformed)
        );
    }

    #[test]
    fn non_200_status_is_reported() {
        let http = FakeHttp::new();
        http.reply(
            "https://auth.seridian.dev/.well-known/openid-configuration",
            503,
            "",
        );
        assert_eq!(
            fetch_discovery(&http, ISSUER),
            Err(DiscoveryError::Status(503))
        );
    }

    #[test]
    fn transport_failure_is_reported() {
        let http = FakeHttp::new();
        http.fail(
            "https://auth.seridian.dev/.well-known/openid-configuration",
            HttpError::Transport("dns".to_owned()),
        );
        assert_eq!(
            fetch_discovery(&http, ISSUER),
            Err(DiscoveryError::Http(HttpError::Transport("dns".to_owned())))
        );
    }
}
