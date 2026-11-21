//! Authorization-code request URL with PKCE S256 and RFC 3986 percent-encoding.

use thiserror::Error;
use url::Url;

/// Scopes requested for sign-in. `offline_access` yields a refresh token;
/// `files:read` and `files:write` authorize the Seridian Files API.
pub const DEFAULT_SCOPES: &[&str] = &[
    "openid",
    "profile",
    "email",
    "offline_access",
    "files:read",
    "files:write",
];

/// Inputs for one authorization request. Borrowed; nothing is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorizationParams<'a> {
    pub authorization_endpoint: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub scopes: &'a [&'a str],
    pub state: &'a str,
    pub code_challenge: &'a str,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AuthorizeUrlError {
    #[error("authorization endpoint is not a valid URL")]
    InvalidEndpoint,
    #[error("authorization endpoint must use https (http is allowed only for loopback)")]
    InsecureEndpoint,
    #[error("required authorization parameter `{0}` is empty")]
    MissingParameter(&'static str),
    #[error("scopes must be non-empty and contain no spaces")]
    InvalidScope,
}

/// Build the authorization URL. Every value is percent-encoded per RFC 3986,
/// so spaces in scopes become `%20`.
pub fn build_authorization_url(
    params: &AuthorizationParams<'_>,
) -> Result<String, AuthorizeUrlError> {
    require_non_empty("client_id", params.client_id)?;
    require_non_empty("state", params.state)?;
    require_non_empty("code_challenge", params.code_challenge)?;
    require_non_empty("redirect_uri", params.redirect_uri)?;
    if params.scopes.is_empty()
        || params
            .scopes
            .iter()
            .any(|scope| scope.is_empty() || scope.contains(' '))
    {
        return Err(AuthorizeUrlError::InvalidScope);
    }

    let mut endpoint = Url::parse(params.authorization_endpoint)
        .map_err(|_| AuthorizeUrlError::InvalidEndpoint)?;
    let loopback = matches!(endpoint.host_str(), Some("127.0.0.1" | "localhost"));
    match endpoint.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(AuthorizeUrlError::InsecureEndpoint),
    }
    if endpoint.fragment().is_some() {
        return Err(AuthorizeUrlError::InvalidEndpoint);
    }

    let scope = params.scopes.join(" ");
    let pairs = [
        ("response_type", "code"),
        ("client_id", params.client_id),
        ("redirect_uri", params.redirect_uri),
        ("scope", scope.as_str()),
        ("state", params.state),
        ("code_challenge", params.code_challenge),
        ("code_challenge_method", "S256"),
    ];
    let encoded: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode_component(key), encode_component(value)))
        .collect();

    let existing = endpoint
        .query()
        .filter(|query| !query.is_empty())
        .map(|query| format!("{query}&"))
        .unwrap_or_default();
    endpoint.set_query(Some(&format!("{existing}{}", encoded.join("&"))));
    Ok(endpoint.into())
}

fn require_non_empty(name: &'static str, value: &str) -> Result<(), AuthorizeUrlError> {
    if value.is_empty() {
        Err(AuthorizeUrlError::MissingParameter(name))
    } else {
        Ok(())
    }
}

/// RFC 3986 unreserved characters pass through; every other byte becomes `%XX`.
pub(crate) fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    const ENDPOINT: &str = "https://accounts.seridian.dev/oauth/authorize";
    const REDIRECT: &str = "http://127.0.0.1:53124/callback";

    fn params<'a>(scopes: &'a [&'a str]) -> AuthorizationParams<'a> {
        AuthorizationParams {
            authorization_endpoint: ENDPOINT,
            client_id: "fyle-desktop",
            redirect_uri: REDIRECT,
            scopes,
            state: "state-abc",
            code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
        }
    }

    fn query_map(url: &str) -> std::collections::HashMap<String, String> {
        Url::parse(url)
            .expect("valid url")
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn default_scopes_request_identity_refresh_and_files_access() {
        assert_eq!(
            DEFAULT_SCOPES,
            &[
                "openid",
                "profile",
                "email",
                "offline_access",
                "files:read",
                "files:write"
            ]
        );
    }

    #[test]
    fn builds_code_flow_url_with_pkce_and_state() {
        let url = build_authorization_url(&params(DEFAULT_SCOPES)).expect("valid");
        assert!(url.starts_with(ENDPOINT), "{url}");
        let q = query_map(&url);
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["client_id"], "fyle-desktop");
        assert_eq!(q["redirect_uri"], REDIRECT);
        assert_eq!(
            q["scope"],
            "openid profile email offline_access files:read files:write"
        );
        assert_eq!(q["state"], "state-abc");
        assert_eq!(
            q["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q.len(), 7);
    }

    #[test]
    fn spaces_in_scope_and_colons_in_redirect_are_percent_encoded() {
        let url = build_authorization_url(&params(DEFAULT_SCOPES)).expect("valid");
        assert!(
            url.contains(
                "scope=openid%20profile%20email%20offline_access%20files%3Aread%20files%3Awrite"
            ),
            "{url}"
        );
        assert!(
            url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A53124%2Fcallback"),
            "{url}"
        );
        assert!(
            !url.contains('+'),
            "plus must not be used for spaces: {url}"
        );
    }

    #[test]
    fn reserved_characters_in_state_are_encoded_and_round_trip() {
        let mut p = params(DEFAULT_SCOPES);
        p.state = "a+b/c=d&e f";
        let url = build_authorization_url(&p).expect("valid");
        assert!(url.contains("state=a%2Bb%2Fc%3Dd%26e%20f"), "{url}");
        assert_eq!(query_map(&url)["state"], "a+b/c=d&e f");
    }

    #[test]
    fn existing_endpoint_query_is_preserved() {
        let mut p = params(DEFAULT_SCOPES);
        p.authorization_endpoint = "https://accounts.seridian.dev/oauth/authorize?prompt=login";
        let url = build_authorization_url(&p).expect("valid");
        assert!(url.contains("?prompt=login&response_type=code&"), "{url}");
        assert_eq!(query_map(&url)["prompt"], "login");
    }

    #[test]
    fn loopback_http_endpoint_is_allowed_for_local_development() {
        let mut p = params(DEFAULT_SCOPES);
        p.authorization_endpoint = "http://127.0.0.1:8080/authorize";
        assert!(build_authorization_url(&p).is_ok());
    }

    #[test]
    fn remote_http_endpoint_is_refused() {
        let mut p = params(DEFAULT_SCOPES);
        p.authorization_endpoint = "http://accounts.seridian.dev/authorize";
        assert_eq!(
            build_authorization_url(&p),
            Err(AuthorizeUrlError::InsecureEndpoint)
        );
    }

    #[test]
    fn malformed_endpoint_is_refused() {
        let mut p = params(DEFAULT_SCOPES);
        p.authorization_endpoint = "not a url";
        assert_eq!(
            build_authorization_url(&p),
            Err(AuthorizeUrlError::InvalidEndpoint)
        );
    }

    #[test]
    fn empty_required_values_are_refused() {
        let mut p = params(DEFAULT_SCOPES);
        p.client_id = "";
        assert_eq!(
            build_authorization_url(&p),
            Err(AuthorizeUrlError::MissingParameter("client_id"))
        );
        let mut p = params(DEFAULT_SCOPES);
        p.state = "";
        assert_eq!(
            build_authorization_url(&p),
            Err(AuthorizeUrlError::MissingParameter("state"))
        );
        let mut p = params(DEFAULT_SCOPES);
        p.code_challenge = "";
        assert_eq!(
            build_authorization_url(&p),
            Err(AuthorizeUrlError::MissingParameter("code_challenge"))
        );
        let mut p = params(DEFAULT_SCOPES);
        p.redirect_uri = "";
        assert_eq!(
            build_authorization_url(&p),
            Err(AuthorizeUrlError::MissingParameter("redirect_uri"))
        );
    }

    #[test]
    fn empty_scope_list_or_scope_with_space_is_refused() {
        assert_eq!(
            build_authorization_url(&params(&[])),
            Err(AuthorizeUrlError::InvalidScope)
        );
        assert_eq!(
            build_authorization_url(&params(&["openid profile"])),
            Err(AuthorizeUrlError::InvalidScope)
        );
    }
}
