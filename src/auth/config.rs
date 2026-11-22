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
    /// Organization forced by `FYLE_SERIDIAN_ORGANIZATION_ID`. Skips the picker when set.
    pub organization_override: Option<String>,
    /// Organization chosen in the Account panel, stored as `organizationId` in `account.json`.
    pub saved_organization: Option<String>,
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
    #[error("account settings file could not be written")]
    WriteFailed,
    #[error("organization id is empty")]
    InvalidOrganization,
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
        organization_override: env(ENV_ORGANIZATION_ID).filter(|value| !value.trim().is_empty()),
        saved_organization: file
            .organization_id
            .filter(|value| !value.trim().is_empty()),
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

/// Store the chosen organization as `organizationId`, keeping every other key.
pub fn save_organization(config_dir: &Path, organization_id: &str) -> Result<(), ConfigError> {
    let id = organization_id.trim();
    if id.is_empty() {
        return Err(ConfigError::InvalidOrganization);
    }
    let path = config_dir.join(CONFIG_FILE_NAME);
    // A file that is not a JSON object is refused, never overwritten: it may hold other settings.
    let mut settings = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => return Err(ConfigError::MalformedFile),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(_) => return Err(ConfigError::Unreadable),
    };
    settings.insert(
        "organizationId".to_owned(),
        serde_json::Value::String(id.to_owned()),
    );
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(settings))
        .map_err(|_| ConfigError::WriteFailed)?;
    std::fs::create_dir_all(config_dir).map_err(|_| ConfigError::WriteFailed)?;
    // Write a sibling temporary file and rename it over the old one, so a crash never leaves half a file.
    let temporary = config_dir.join(format!("{CONFIG_FILE_NAME}.tmp"));
    std::fs::write(&temporary, text.as_bytes()).map_err(|_| ConfigError::WriteFailed)?;
    std::fs::rename(&temporary, &path).map_err(|_| {
        let _ = std::fs::remove_file(&temporary);
        ConfigError::WriteFailed
    })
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
        assert_eq!(config.organization_override, None);
        assert_eq!(config.saved_organization, None);
        assert_eq!(DEFAULT_ISSUER, "https://auth.seridian.dev");
        assert_eq!(DEFAULT_API_BASE, "https://api.seridian.dev");
    }

    #[test]
    fn file_values_override_defaults() {
        let file = r#"{"issuer":"https://id.example.test","apiBase":"https://api.example.test","organizationId":"org_1"}"#;
        let config = resolve(Some(file), &no_env()).expect("file");
        assert_eq!(config.issuer, "https://id.example.test");
        assert_eq!(config.api_base, "https://api.example.test");
        assert_eq!(config.saved_organization.as_deref(), Some("org_1"));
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
        assert_eq!(config.organization_override.as_deref(), Some("org_env"));
        assert_eq!(config.saved_organization, None);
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
        assert_eq!(config.organization_override, None);
    }

    #[test]
    fn saved_choice_is_not_mistaken_for_an_override() {
        let file = r#"{"organizationId":"org_saved"}"#;
        let config = resolve(Some(file), &no_env()).expect("file");
        assert_eq!(config.saved_organization.as_deref(), Some("org_saved"));
        assert_eq!(config.organization_override, None);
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
        assert_eq!(config.saved_organization.as_deref(), Some("org_disk"));
    }

    #[test]
    fn saving_keeps_the_other_settings_and_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join(CONFIG_FILE_NAME),
            r#"{"issuer":"https://id.example.test","apiBase":"https://api.example.test"}"#,
        )
        .expect("write");
        save_organization(dir.path(), "org_chosen").expect("saved");
        let config = load(Some(dir.path()), &no_env()).expect("reloaded");
        assert_eq!(config.saved_organization.as_deref(), Some("org_chosen"));
        assert_eq!(config.issuer, "https://id.example.test");
        assert_eq!(config.api_base, "https://api.example.test");
    }

    #[test]
    fn saving_replaces_the_previous_choice() {
        let dir = tempfile::tempdir().expect("tempdir");
        save_organization(dir.path(), "org_first").expect("first");
        save_organization(dir.path(), "org_second").expect("second");
        let config = load(Some(dir.path()), &no_env()).expect("reloaded");
        assert_eq!(config.saved_organization.as_deref(), Some("org_second"));
    }

    #[test]
    fn saving_creates_the_config_directory_when_missing() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("fyle");
        save_organization(&dir, "org_new").expect("saved");
        assert!(dir.join(CONFIG_FILE_NAME).is_file());
    }

    #[test]
    fn a_malformed_file_is_not_overwritten() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(CONFIG_FILE_NAME);
        std::fs::write(&path, "{not json").expect("write");
        assert_eq!(
            save_organization(dir.path(), "org_x"),
            Err(ConfigError::MalformedFile)
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{not json");
    }

    #[test]
    fn blank_organization_ids_are_refused_without_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            save_organization(dir.path(), "   "),
            Err(ConfigError::InvalidOrganization)
        );
        assert!(!dir.path().join(CONFIG_FILE_NAME).exists());
    }

    #[test]
    fn load_without_a_config_directory_uses_defaults() {
        let config = load(None, &no_env()).expect("defaults");
        assert_eq!(config.api_base, DEFAULT_API_BASE);
    }
}
