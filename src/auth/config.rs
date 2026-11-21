//! Sign-in configuration: issuer, API base and client id. Headless.
//!
//! Precedence: environment variable, then the config file, then the built-in
//! placeholder constant. Both URLs must pass the transport rule (https, or
//! loopback http for development). Environment reads are the only global access
//! here, and nothing writes to the environment.

use super::http::check_transport_url;
use serde::Deserialize;
use std::path::Path;
use thiserror::Error;

/// Production issuer. PLACEHOLDER: confirm before release.
pub const DEFAULT_ISSUER: &str = "https://auth.seridian.dev";
/// Production API base. PLACEHOLDER: confirm before release.
pub const DEFAULT_API_BASE: &str = "https://api.seridian.dev";
/// Public OAuth client id for Fyle desktop. PLACEHOLDER: register with the issuer.
pub const DEFAULT_CLIENT_ID: &str = "fyle-desktop";

pub const ENV_ISSUER: &str = "FYLE_SERIDIAN_ISSUER";
pub const ENV_API_BASE: &str = "FYLE_SERIDIAN_API_BASE";
pub const ENV_ORGANIZATION_ID: &str = "FYLE_SERIDIAN_ORGANIZATION_ID";
/// File name inside the Fyle configuration directory.
pub const CONFIG_FILE_NAME: &str = "account.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    pub issuer: String,
    pub api_base: String,
    pub client_id: String,
    /// Organization whose plan and usage the account panel shows.
    pub organization_id: Option<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("account settings file is not valid JSON")]
    MalformedFile,
    #[error("account settings file could not be read")]
    Unreadable,
    #[error("{0} is not a valid URL")]
    InvalidUrl(&'static str),
    #[error("{0} must use https (http is allowed only for loopback)")]
    InsecureUrl(&'static str),
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct FileSettings {
    issuer: Option<String>,
    api_base: Option<String>,
    organization_id: Option<String>,
}

/// Build the configuration from an optional file body and an environment lookup.
pub fn resolve(
    file_json: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<AuthConfig, ConfigError> {
    let file = match file_json {
        Some(text) => {
            serde_json::from_str::<FileSettings>(text).map_err(|_| ConfigError::MalformedFile)?
        }
        None => FileSettings::default(),
    };
    let pick = |key: &str, file_value: &Option<String>| -> Option<String> {
        env(key)
            .filter(|value| !value.trim().is_empty())
            .or_else(|| file_value.clone().filter(|value| !value.trim().is_empty()))
    };
    let issuer = clean_url(
        pick(ENV_ISSUER, &file.issuer).unwrap_or_else(|| DEFAULT_ISSUER.to_owned()),
        "issuer",
    )?;
    let api_base = clean_url(
        pick(ENV_API_BASE, &file.api_base).unwrap_or_else(|| DEFAULT_API_BASE.to_owned()),
        "api base",
    )?;
    Ok(AuthConfig {
        issuer,
        api_base,
        client_id: DEFAULT_CLIENT_ID.to_owned(),
        organization_id: pick(ENV_ORGANIZATION_ID, &file.organization_id),
    })
}

/// Read `<config_dir>/account.json` when present, then resolve.
pub fn load(
    config_dir: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<AuthConfig, ConfigError> {
    let file_json = match config_dir.map(|dir| dir.join(CONFIG_FILE_NAME)) {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(ConfigError::Unreadable),
        },
        None => None,
    };
    resolve(file_json.as_deref(), env)
}

/// Trim, drop trailing slashes, and require a URL without query or fragment that passes the transport rule.
fn clean_url(value: String, name: &'static str) -> Result<String, ConfigError> {
    let trimmed = value.trim().trim_end_matches('/').to_owned();
    let parsed = url::Url::parse(&trimmed).map_err(|_| ConfigError::InvalidUrl(name))?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConfigError::InvalidUrl(name));
    }
    check_transport_url(&trimmed).map_err(|_| ConfigError::InsecureUrl(name))?;
    Ok(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    fn no_env() -> impl Fn(&str) -> Option<String> {
        env_from(&[])
    }

    #[test]
    fn defaults_are_the_placeholder_production_values() {
        let config = resolve(None, &no_env()).expect("defaults");
        assert_eq!(config.issuer, DEFAULT_ISSUER);
        assert_eq!(config.api_base, DEFAULT_API_BASE);
        assert_eq!(config.client_id, DEFAULT_CLIENT_ID);
        assert_eq!(config.organization_id, None);
        assert_eq!(DEFAULT_ISSUER, "https://auth.seridian.dev");
        assert_eq!(DEFAULT_API_BASE, "https://api.seridian.dev");
    }

    #[test]
    fn file_values_override_defaults() {
        let file = r#"{"issuer":"https://id.example.test","apiBase":"https://api.example.test","organizationId":"org_1"}"#;
        let config = resolve(Some(file), &no_env()).expect("file");
        assert_eq!(config.issuer, "https://id.example.test");
        assert_eq!(config.api_base, "https://api.example.test");
        assert_eq!(config.organization_id.as_deref(), Some("org_1"));
    }

    #[test]
    fn environment_overrides_the_file() {
        let file = r#"{"issuer":"https://from-file.example"}"#;
        let env = env_from(&[
            (ENV_ISSUER, "https://from-env.example"),
            (ENV_ORGANIZATION_ID, "org_env"),
        ]);
        let config = resolve(Some(file), &env).expect("env");
        assert_eq!(config.issuer, "https://from-env.example");
        assert_eq!(config.organization_id.as_deref(), Some("org_env"));
    }

    #[test]
    fn trailing_slashes_are_removed_from_urls() {
        let env = env_from(&[(ENV_API_BASE, "https://api.example.test/")]);
        let config = resolve(None, &env).expect("env");
        assert_eq!(config.api_base, "https://api.example.test");
    }

    #[test]
    fn empty_environment_values_fall_back_to_the_file_or_default() {
        let file = r#"{"apiBase":"https://api.example.test"}"#;
        let env = env_from(&[(ENV_API_BASE, ""), (ENV_ORGANIZATION_ID, "")]);
        let config = resolve(Some(file), &env).expect("resolved");
        assert_eq!(config.api_base, "https://api.example.test");
        assert_eq!(config.organization_id, None);
    }

    #[test]
    fn malformed_file_is_reported() {
        assert_eq!(
            resolve(Some("{not json"), &no_env()),
            Err(ConfigError::MalformedFile)
        );
    }

    #[test]
    fn remote_plaintext_issuer_is_refused() {
        let env = env_from(&[(ENV_ISSUER, "http://auth.example.test")]);
        assert_eq!(resolve(None, &env), Err(ConfigError::InsecureUrl("issuer")));
    }

    #[test]
    fn loopback_issuer_is_allowed_for_development() {
        let env = env_from(&[(ENV_ISSUER, "http://127.0.0.1:8080")]);
        assert_eq!(
            resolve(None, &env).expect("loopback").issuer,
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn invalid_or_query_bearing_urls_are_refused() {
        let env = env_from(&[(ENV_API_BASE, "not a url")]);
        assert_eq!(
            resolve(None, &env),
            Err(ConfigError::InvalidUrl("api base"))
        );
        let env = env_from(&[(ENV_ISSUER, "https://auth.example.test/?x=1")]);
        assert_eq!(resolve(None, &env), Err(ConfigError::InvalidUrl("issuer")));
    }

    #[test]
    fn load_uses_defaults_when_no_file_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = load(Some(dir.path()), &no_env()).expect("defaults");
        assert_eq!(config.issuer, DEFAULT_ISSUER);
    }

    #[test]
    fn load_reads_the_settings_file_from_the_config_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            r#"{"organizationId":"org_disk"}"#,
        )
        .expect("write");
        let config = load(Some(dir.path()), &no_env()).expect("file");
        assert_eq!(config.organization_id.as_deref(), Some("org_disk"));
    }

    #[test]
    fn load_without_a_config_directory_uses_defaults() {
        let config = load(None, &no_env()).expect("defaults");
        assert_eq!(config.api_base, DEFAULT_API_BASE);
    }
}
