//! Organizations the signed-in user may use with Seridian Files. Headless: no GUI imports.
//!
//! `GET /v1/me/organizations` returns the caller's organizations that have Files
//! access, each with the caller's role there. The account state uses the list to
//! pick an organization and to decide whether the upgrade card is for an owner.

use super::{error_code, AccountError};
use crate::auth::http::{check_transport_url, HttpClient, HttpResponse};
use serde::Deserialize;

/// One organization the caller can use with Seridian Files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Organization {
    pub id: String,
    pub name: String,
    pub slug: String,
    /// Role reported by the server, for example "owner" or "member".
    pub role: String,
}

impl Organization {
    /// Only the owner can buy a plan. The comparison ignores ASCII case.
    #[must_use]
    pub fn is_owner(&self) -> bool {
        self.role.eq_ignore_ascii_case("owner")
    }
}

/// What the account does once the organization list is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Use this organization for Seridian Files.
    Use(Organization),
    /// The user must pick one of these in the Account panel.
    Choose(Vec<Organization>),
    /// The account has no organization with Seridian Files.
    NoOrganizations,
    /// `FYLE_SERIDIAN_ORGANIZATION_ID` names an organization this account cannot use.
    OverrideUnavailable,
}

/// Pick the organization in this order: the environment override, the saved choice
/// (when it is still in the list), the only organization, and otherwise a picker.
/// A saved choice that no longer appears is ignored rather than failing.
#[must_use]
pub fn select(
    organizations: &[Organization],
    override_id: Option<&str>,
    saved_id: Option<&str>,
) -> Selection {
    let find = |id: &str| organizations.iter().find(|org| org.id == id).cloned();
    if let Some(id) = override_id {
        return find(id).map_or(Selection::OverrideUnavailable, Selection::Use);
    }
    if let Some(org) = saved_id.and_then(find) {
        return Selection::Use(org);
    }
    match organizations {
        [] => Selection::NoOrganizations,
        [only] => Selection::Use(only.clone()),
        many => Selection::Choose(many.to_vec()),
    }
}

#[derive(Deserialize)]
struct Envelope {
    data: Option<Vec<OrganizationWire>>,
}

#[derive(Deserialize)]
struct OrganizationWire {
    id: String,
    name: String,
    slug: String,
    role: String,
}

/// Fetch the organizations the bearer token may use with Seridian Files.
///
/// 401 means the sign-in is no longer valid. 403 means the token lacks the
/// `files:read` scope, which is a different fix, so the two are kept apart.
pub fn fetch_organizations(
    http: &dyn HttpClient,
    api_base: &str,
    access_token: &str,
) -> Result<Vec<Organization>, AccountError> {
    let url = format!("{}/v1/me/organizations", api_base.trim_end_matches('/'));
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
    organizations_from_response(&response)
}

fn organizations_from_response(response: &HttpResponse) -> Result<Vec<Organization>, AccountError> {
    match response.status {
        200 => {
            let envelope: Envelope =
                serde_json::from_slice(&response.body).map_err(|_| AccountError::Malformed)?;
            let items = envelope.data.ok_or(AccountError::Malformed)?;
            Ok(items
                .into_iter()
                .map(|item| Organization {
                    id: item.id,
                    name: item.name,
                    slug: item.slug,
                    role: item.role,
                })
                .collect())
        }
        401 => Err(AccountError::Unauthorized),
        403 => Err(AccountError::MissingPermission),
        _ => Err(AccountError::Api(error_code(&response.body))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::http::HttpError;
    use crate::auth::test_support::FakeHttp;

    const API: &str = "https://api.seridian.dev";
    const ORGS_URL: &str = "https://api.seridian.dev/v1/me/organizations";

    fn org(id: &str, name: &str, slug: &str, role: &str) -> Organization {
        Organization {
            id: id.to_owned(),
            name: name.to_owned(),
            slug: slug.to_owned(),
            role: role.to_owned(),
        }
    }

    // ---- fetch_organizations ----

    #[test]
    fn success_returns_each_organization_in_server_order() {
        let http = FakeHttp::new();
        http.reply(
            ORGS_URL,
            200,
            r#"{"data":[
                {"id":"org_1","name":"Acme","slug":"acme","role":"owner"},
                {"id":"org_2","name":"Beta Labs","slug":"beta-labs","role":"member"}
            ]}"#,
        );
        let orgs = fetch_organizations(&http, API, "tok-1").expect("organizations");
        assert_eq!(
            orgs,
            vec![
                org("org_1", "Acme", "acme", "owner"),
                org("org_2", "Beta Labs", "beta-labs", "member"),
            ]
        );
    }

    #[test]
    fn request_is_a_bearer_get_to_the_organizations_endpoint() {
        let http = FakeHttp::new();
        http.reply(ORGS_URL, 200, r#"{"data":[]}"#);
        fetch_organizations(&http, API, "tok-9").expect("organizations");
        let request = &http.requests()[0];
        assert_eq!(request.method, "GET");
        assert_eq!(request.url, ORGS_URL);
        assert!(request
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer tok-9"));
    }

    #[test]
    fn trailing_slash_on_the_api_base_is_tolerated() {
        let http = FakeHttp::new();
        http.reply(ORGS_URL, 200, r#"{"data":[]}"#);
        fetch_organizations(&http, "https://api.seridian.dev/", "t").expect("organizations");
        assert_eq!(http.requests()[0].url, ORGS_URL);
    }

    #[test]
    fn empty_list_is_a_valid_answer_not_an_error() {
        let http = FakeHttp::new();
        http.reply(ORGS_URL, 200, r#"{"data":[]}"#);
        assert_eq!(fetch_organizations(&http, API, "t"), Ok(Vec::new()));
    }

    #[test]
    fn unauthorized_means_sign_in_is_required() {
        let http = FakeHttp::new();
        http.reply(
            ORGS_URL,
            401,
            r#"{"error":{"code":"expired","message":"token expired"}}"#,
        );
        assert_eq!(
            fetch_organizations(&http, API, "t"),
            Err(AccountError::Unauthorized)
        );
    }

    #[test]
    fn forbidden_means_the_permission_is_missing_not_the_sign_in() {
        let http = FakeHttp::new();
        http.reply(
            ORGS_URL,
            403,
            r#"{"error":{"code":"insufficient_scope","message":"files:read required"}}"#,
        );
        let error = fetch_organizations(&http, API, "t").expect_err("forbidden");
        assert_eq!(error, AccountError::MissingPermission);
        assert_ne!(error, AccountError::Unauthorized);
        assert!(
            error.to_string().to_lowercase().contains("permission"),
            "{error}"
        );
    }

    #[test]
    fn other_errors_expose_only_the_code() {
        let http = FakeHttp::new();
        http.reply(
            ORGS_URL,
            500,
            r#"{"error":{"code":"internal","message":"db password hunter2"}}"#,
        );
        let error = fetch_organizations(&http, API, "t").expect_err("error");
        assert_eq!(error, AccountError::Api("internal".to_owned()));
        assert!(!error.to_string().contains("hunter2"));
    }

    #[test]
    fn a_body_without_the_data_envelope_is_malformed() {
        let http = FakeHttp::new();
        http.reply(ORGS_URL, 200, r#"{"organizations":[]}"#);
        assert_eq!(
            fetch_organizations(&http, API, "t"),
            Err(AccountError::Malformed)
        );
    }

    #[test]
    fn an_organization_missing_a_field_is_malformed() {
        let http = FakeHttp::new();
        http.reply(
            ORGS_URL,
            200,
            r#"{"data":[{"id":"org_1","name":"Acme","slug":"acme"}]}"#,
        );
        assert_eq!(
            fetch_organizations(&http, API, "t"),
            Err(AccountError::Malformed)
        );
    }

    #[test]
    fn transport_failures_are_reported() {
        let http = FakeHttp::new();
        http.fail(ORGS_URL, HttpError::Transport("offline".to_owned()));
        assert_eq!(
            fetch_organizations(&http, API, "t"),
            Err(AccountError::Http(HttpError::Transport(
                "offline".to_owned()
            )))
        );
    }

    #[test]
    fn plaintext_remote_api_base_is_refused_without_a_request() {
        let http = FakeHttp::new();
        assert!(matches!(
            fetch_organizations(&http, "http://api.seridian.dev", "t"),
            Err(AccountError::Http(HttpError::InsecureUrl))
        ));
        assert!(http.requests().is_empty());
    }

    // ---- selection ----

    fn two() -> Vec<Organization> {
        vec![
            org("org_1", "Acme", "acme", "owner"),
            org("org_2", "Beta Labs", "beta-labs", "member"),
        ]
    }

    #[test]
    fn a_single_organization_is_used_without_a_picker() {
        let only = vec![org("org_1", "Acme", "acme", "member")];
        assert_eq!(
            select(&only, None, None),
            Selection::Use(org("org_1", "Acme", "acme", "member"))
        );
    }

    #[test]
    fn several_organizations_without_a_saved_choice_need_a_picker() {
        assert_eq!(select(&two(), None, None), Selection::Choose(two()));
    }

    #[test]
    fn a_saved_choice_that_is_still_listed_is_used() {
        assert_eq!(
            select(&two(), None, Some("org_2")),
            Selection::Use(org("org_2", "Beta Labs", "beta-labs", "member"))
        );
    }

    #[test]
    fn a_stale_saved_choice_is_ignored_and_the_picker_returns() {
        assert_eq!(
            select(&two(), None, Some("org_gone")),
            Selection::Choose(two())
        );
    }

    #[test]
    fn a_stale_saved_choice_falls_back_to_the_only_organization() {
        let only = vec![org("org_1", "Acme", "acme", "owner")];
        assert_eq!(
            select(&only, None, Some("org_gone")),
            Selection::Use(org("org_1", "Acme", "acme", "owner"))
        );
    }

    #[test]
    fn the_environment_override_beats_the_saved_choice_and_skips_the_picker() {
        assert_eq!(
            select(&two(), Some("org_1"), Some("org_2")),
            Selection::Use(org("org_1", "Acme", "acme", "owner"))
        );
    }

    #[test]
    fn an_override_outside_the_account_is_unavailable_not_silently_replaced() {
        assert_eq!(
            select(&two(), Some("org_other"), Some("org_2")),
            Selection::OverrideUnavailable
        );
        let only = vec![org("org_1", "Acme", "acme", "owner")];
        assert_eq!(
            select(&only, Some("org_other"), None),
            Selection::OverrideUnavailable
        );
    }

    #[test]
    fn an_account_without_organizations_has_nothing_to_select() {
        assert_eq!(select(&[], None, None), Selection::NoOrganizations);
        assert_eq!(select(&[], None, Some("org_1")), Selection::NoOrganizations);
        assert_eq!(
            select(&[], Some("org_1"), None),
            Selection::OverrideUnavailable
        );
    }

    // ---- ownership ----

    #[test]
    fn only_the_owner_role_is_owner_regardless_of_case() {
        assert!(org("o", "A", "a", "owner").is_owner());
        assert!(org("o", "A", "a", "Owner").is_owner());
        assert!(org("o", "A", "a", "OWNER").is_owner());
        assert!(!org("o", "A", "a", "member").is_owner());
        assert!(!org("o", "A", "a", "admin").is_owner());
        assert!(!org("o", "A", "a", "").is_owner());
    }
}
