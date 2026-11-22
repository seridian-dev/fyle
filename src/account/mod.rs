//! Seridian account state and the Seridian Files usage view. Headless: no GUI imports.
//!
//! The GUI renders an [`AccountState`]. [`upsell_reason`] is pure policy that decides
//! whether the upgrade card appears, so it is tested without a window.

use crate::auth::authorize_url::encode_component;
pub mod organizations;
pub mod view;

use crate::auth::http::{check_transport_url, HttpClient, HttpError, HttpResponse};
use organizations::Organization;
use serde::Deserialize;
use thiserror::Error;

/// Usage at or above this share of the limit shows the near-limit upsell.
pub const NEAR_LIMIT_PERCENT: u128 = 80;

/// Plan and usage returned by `GET /v1/files/me`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesMe {
    pub plan: String,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub can_upgrade: bool,
}

/// What the account panel shows. `email` is optional because it comes from the
/// ID token, which may be absent after a refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    SignedOut,
    SigningIn,
    SignedIn {
        email: Option<String>,
        organization: Organization,
        plan: String,
        used: u64,
        limit: u64,
        can_upgrade: bool,
    },
    /// The account has several organizations and the user must pick one.
    ChooseOrganization {
        email: Option<String>,
        organizations: Vec<Organization>,
    },
    /// A short, user-facing message. It never contains tokens or raw server text.
    Error(String),
}

impl AccountState {
    /// Combine the signed-in identity with the files view.
    #[must_use]
    pub fn signed_in(email: Option<String>, organization: Organization, me: &FilesMe) -> Self {
        Self::SignedIn {
            email,
            organization,
            plan: me.plan.clone(),
            used: me.used_bytes,
            limit: me.limit_bytes,
            can_upgrade: me.can_upgrade,
        }
    }
}

/// Why the upgrade card is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsellReason {
    NearLimit,
    OverLimit,
    FreePlan,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AccountError {
    #[error("sign-in is no longer valid")]
    Unauthorized,
    #[error("this account cannot use Seridian Files")]
    Forbidden,
    #[error("sign-in is missing the Seridian Files permission")]
    MissingPermission,
    #[error("Seridian Files returned an error (code {0})")]
    Api(String),
    #[error("Seridian Files response was not understood")]
    Malformed,
    #[error("could not reach Seridian: {0}")]
    Http(HttpError),
}

#[derive(Deserialize)]
struct Envelope {
    data: Option<FilesMeWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilesMeWire {
    plan: String,
    used_bytes: u64,
    limit_bytes: u64,
    can_upgrade: bool,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: Option<ErrorBody>,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: Option<String>,
}

/// Fetch the plan and usage for one organization with a bearer access token.
pub fn fetch_files_me(
    http: &dyn HttpClient,
    api_base: &str,
    organization_id: &str,
    access_token: &str,
) -> Result<FilesMe, AccountError> {
    let url = format!(
        "{}/v1/files/me?organizationId={}",
        api_base.trim_end_matches('/'),
        encode_component(organization_id)
    );
    check_transport_url(&url).map_err(AccountError::Http)?;
    let bearer = format!("Bearer {access_token}");
    let response = http
        .get(
            &url,
            &[
                ("Accept", "application/json"),
                ("Authorization", bearer.as_str()),
            ],
        )
        .map_err(AccountError::Http)?;
    files_me_from_response(&response)
}

/// Pure policy for the upgrade card. Only shown when the server allows an upgrade.
/// Priority: over limit, then near limit, then free plan.
#[must_use]
pub fn upsell_reason(state: &AccountState) -> Option<UpsellReason> {
    let AccountState::SignedIn {
        plan,
        used,
        limit,
        can_upgrade,
        ..
    } = state
    else {
        return None;
    };
    if !can_upgrade {
        return None;
    }
    // A zero limit means the server sent no quota, so usage cannot be judged.
    if *limit > 0 {
        if used >= limit {
            return Some(UpsellReason::OverLimit);
        }
        if u128::from(*used) * 100 >= u128::from(*limit) * NEAR_LIMIT_PERCENT {
            return Some(UpsellReason::NearLimit);
        }
    }
    plan.eq_ignore_ascii_case("free")
        .then_some(UpsellReason::FreePlan)
}

/// Share of the quota used, clamped to 0.0..=1.0, for a usage bar. No quota gives 0.0.
#[must_use]
pub fn usage_fraction(used: u64, limit: u64) -> f32 {
    if limit == 0 {
        return 0.0;
    }
    (used as f64 / limit as f64).clamp(0.0, 1.0) as f32
}

fn files_me_from_response(response: &HttpResponse) -> Result<FilesMe, AccountError> {
    match response.status {
        200 => {
            let envelope: Envelope =
                serde_json::from_slice(&response.body).map_err(|_| AccountError::Malformed)?;
            let wire = envelope.data.ok_or(AccountError::Malformed)?;
            Ok(FilesMe {
                plan: wire.plan,
                used_bytes: wire.used_bytes,
                limit_bytes: wire.limit_bytes,
                can_upgrade: wire.can_upgrade,
            })
        }
        401 => Err(AccountError::Unauthorized),
        403 => Err(AccountError::Forbidden),
        _ => Err(AccountError::Api(error_code(&response.body))),
    }
}

/// Only the machine-readable code is kept, and only if it is short and plain.
fn error_code(body: &[u8]) -> String {
    serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.error)
        .and_then(|error| error.code)
        .filter(|code| {
            !code.is_empty()
                && code.len() <= 64
                && code
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::test_support::FakeHttp;

    const API: &str = "https://api.seridian.dev";
    const FILES_URL_PREFIX: &str = "https://api.seridian.dev/v1/files/me?organizationId=";

    fn ok_body(plan: &str, used: u64, limit: u64, can_upgrade: bool) -> String {
        format!(
            r#"{{"data":{{"plan":"{plan}","usedBytes":{used},"limitBytes":{limit},"canUpgrade":{can_upgrade}}}}}"#
        )
    }

    fn test_org() -> Organization {
        Organization {
            id: "org_1".to_owned(),
            name: "Acme".to_owned(),
            slug: "acme".to_owned(),
            role: "owner".to_owned(),
        }
    }

    fn signed_in(plan: &str, used: u64, limit: u64, can_upgrade: bool) -> AccountState {
        AccountState::SignedIn {
            email: Some("ada@example.com".to_owned()),
            organization: test_org(),
            plan: plan.to_owned(),
            used,
            limit,
            can_upgrade,
        }
    }

    const GB: u64 = 1024 * 1024 * 1024;

    // ---- fetch_files_me ----

    #[test]
    fn fetch_sends_bearer_token_and_escaped_organization_id() {
        let http = FakeHttp::new();
        let url = format!("{FILES_URL_PREFIX}org%20a%2Fb");
        http.reply(&url, 200, &ok_body("free", 5, 10, true));
        fetch_files_me(&http, API, "org a/b", "tok-123").expect("fetched");
        let request = &http.requests()[0];
        assert_eq!(request.method, "GET");
        assert_eq!(request.url, url);
        assert!(request
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer tok-123"));
    }

    #[test]
    fn fetch_tolerates_a_trailing_slash_on_the_api_base() {
        let http = FakeHttp::new();
        http.reply(
            &format!("{FILES_URL_PREFIX}org-1"),
            200,
            &ok_body("free", 0, 1, true),
        );
        fetch_files_me(&http, "https://api.seridian.dev/", "org-1", "t").expect("fetched");
        assert_eq!(http.requests()[0].url, format!("{FILES_URL_PREFIX}org-1"));
    }

    #[test]
    fn fetch_parses_the_documented_envelope() {
        let http = FakeHttp::new();
        http.reply(
            &format!("{FILES_URL_PREFIX}org-1"),
            200,
            &ok_body("plus", 3 * GB, 5 * GB, false),
        );
        let me = fetch_files_me(&http, API, "org-1", "t").expect("fetched");
        assert_eq!(
            me,
            FilesMe {
                plan: "plus".to_owned(),
                used_bytes: 3 * GB,
                limit_bytes: 5 * GB,
                can_upgrade: false,
            }
        );
    }

    #[test]
    fn unauthorized_and_forbidden_are_distinct() {
        let http = FakeHttp::new();
        let url = format!("{FILES_URL_PREFIX}org-1");
        http.reply(&url, 401, r#"{"error":{"code":"expired","message":"x"}}"#);
        assert_eq!(
            fetch_files_me(&http, API, "org-1", "t"),
            Err(AccountError::Unauthorized)
        );
        http.reply(&url, 403, r#"{"error":{"code":"forbidden","message":"x"}}"#);
        assert_eq!(
            fetch_files_me(&http, API, "org-1", "t"),
            Err(AccountError::Forbidden)
        );
    }

    #[test]
    fn other_errors_expose_only_the_code_not_the_message() {
        let http = FakeHttp::new();
        http.reply(
            &format!("{FILES_URL_PREFIX}org-1"),
            500,
            r#"{"error":{"code":"internal","message":"stack trace with secret-abc"}}"#,
        );
        let error = fetch_files_me(&http, API, "org-1", "t").expect_err("error");
        assert_eq!(error, AccountError::Api("internal".to_owned()));
        assert!(!error.to_string().contains("secret-abc"));
    }

    #[test]
    fn malformed_bodies_are_reported() {
        let http = FakeHttp::new();
        let url = format!("{FILES_URL_PREFIX}org-1");
        http.reply(&url, 200, "<html>");
        assert_eq!(
            fetch_files_me(&http, API, "org-1", "t"),
            Err(AccountError::Malformed)
        );
        http.reply(&url, 200, r#"{"nodata":true}"#);
        assert_eq!(
            fetch_files_me(&http, API, "org-1", "t"),
            Err(AccountError::Malformed)
        );
    }

    #[test]
    fn transport_failures_are_reported() {
        let http = FakeHttp::new();
        http.fail(
            &format!("{FILES_URL_PREFIX}org-1"),
            HttpError::Transport("offline".to_owned()),
        );
        assert_eq!(
            fetch_files_me(&http, API, "org-1", "t"),
            Err(AccountError::Http(HttpError::Transport(
                "offline".to_owned()
            )))
        );
    }

    #[test]
    fn plaintext_remote_api_base_is_refused_without_a_request() {
        let http = FakeHttp::new();
        assert!(matches!(
            fetch_files_me(&http, "http://api.seridian.dev", "org-1", "t"),
            Err(AccountError::Http(HttpError::InsecureUrl))
        ));
        assert!(http.requests().is_empty());
    }

    // ---- upsell policy ----

    #[test]
    fn no_upsell_when_signed_out_signing_in_or_in_error() {
        assert_eq!(upsell_reason(&AccountState::SignedOut), None);
        assert_eq!(upsell_reason(&AccountState::SigningIn), None);
        assert_eq!(upsell_reason(&AccountState::Error("x".to_owned())), None);
    }

    #[test]
    fn free_plan_gets_the_free_plan_upsell_when_it_can_upgrade() {
        assert_eq!(
            upsell_reason(&signed_in("free", GB, 15 * GB, true)),
            Some(UpsellReason::FreePlan)
        );
        assert_eq!(
            upsell_reason(&signed_in("Free", 0, 15 * GB, true)),
            Some(UpsellReason::FreePlan)
        );
    }

    #[test]
    fn paid_plan_below_eighty_percent_has_no_upsell() {
        // 79.9 % of 100 units: 799 used of 1000 is still below the threshold.
        assert_eq!(upsell_reason(&signed_in("plus", 799, 1000, true)), None);
    }

    #[test]
    fn exactly_eighty_percent_is_near_limit() {
        assert_eq!(
            upsell_reason(&signed_in("plus", 800, 1000, true)),
            Some(UpsellReason::NearLimit)
        );
    }

    #[test]
    fn reaching_the_limit_is_over_limit() {
        assert_eq!(
            upsell_reason(&signed_in("plus", 1000, 1000, true)),
            Some(UpsellReason::OverLimit)
        );
        assert_eq!(
            upsell_reason(&signed_in("plus", 1001, 1000, true)),
            Some(UpsellReason::OverLimit)
        );
    }

    #[test]
    fn over_limit_outranks_free_plan_and_near_limit_outranks_free_plan() {
        assert_eq!(
            upsell_reason(&signed_in("free", 2 * GB, GB, true)),
            Some(UpsellReason::OverLimit)
        );
        assert_eq!(
            upsell_reason(&signed_in("free", 900, 1000, true)),
            Some(UpsellReason::NearLimit)
        );
    }

    #[test]
    fn no_upsell_when_the_server_says_upgrade_is_not_available() {
        assert_eq!(upsell_reason(&signed_in("free", 2 * GB, GB, false)), None);
        assert_eq!(upsell_reason(&signed_in("free", 0, GB, false)), None);
    }

    #[test]
    fn zero_limit_means_no_quota_information_and_no_usage_upsell() {
        assert_eq!(upsell_reason(&signed_in("plus", 5, 0, true)), None);
    }

    #[test]
    fn huge_values_do_not_overflow_the_threshold_check() {
        // Half of u64::MAX is below 80 % of u64::MAX, so no usage upsell, and no overflow panic.
        assert_eq!(
            upsell_reason(&signed_in("plus", u64::MAX / 2, u64::MAX, true)),
            None
        );
        assert_eq!(
            upsell_reason(&signed_in("plus", u64::MAX, u64::MAX, true)),
            Some(UpsellReason::OverLimit)
        );
    }

    #[test]
    fn signed_in_state_is_built_from_identity_and_files_view() {
        let me = FilesMe {
            plan: "free".to_owned(),
            used_bytes: 1,
            limit_bytes: 2,
            can_upgrade: true,
        };
        assert_eq!(
            AccountState::signed_in(None, test_org(), &me),
            AccountState::SignedIn {
                email: None,
                organization: test_org(),
                plan: "free".to_owned(),
                used: 1,
                limit: 2,
                can_upgrade: true,
            }
        );
    }

    // ---- usage bar ----

    #[test]
    fn usage_fraction_is_clamped_and_handles_missing_quota() {
        assert_eq!(usage_fraction(0, 0), 0.0);
        assert_eq!(usage_fraction(5, 0), 0.0);
        assert_eq!(usage_fraction(1, 4), 0.25);
        assert_eq!(usage_fraction(3, 2), 1.0);
        assert_eq!(usage_fraction(0, 10), 0.0);
    }
}
