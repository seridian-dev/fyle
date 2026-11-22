//! Pure view model for the Account panel. Headless: the GUI only renders these values.

use super::organizations::Organization;
use super::{upsell_reason, usage_fraction, AccountState, UpsellReason};
use crate::auth::authorize_url::encode_component;

/// Upgrade destination opened from the upsell card.
pub const UPGRADE_URL: &str = "https://files.seridian.dev/upgrade?source=fyle";

#[derive(Debug, Clone, PartialEq)]
pub struct UsageView {
    /// 0.0..=1.0 for a progress bar.
    pub fraction: f32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsellCard {
    pub title: &'static str,
    pub body: String,
    pub button: &'static str,
    /// Upgrade page for the organization. Owners buy there; others are told to ask.
    pub url: String,
}

/// One organization row in the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerRow {
    pub id: String,
    pub name: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountView {
    pub headline: String,
    /// Organization name, shown only when signed in to one.
    pub organization: Option<String>,
    /// Plan label, shown only when signed in.
    pub plan: Option<String>,
    pub usage: Option<UsageView>,
    pub upsell: Option<UpsellCard>,
    /// Organizations to choose from; empty unless the user must pick one.
    pub picker: Vec<PickerRow>,
    /// Short status or error line.
    pub message: Option<String>,
    pub show_sign_in: bool,
    pub show_refresh: bool,
    pub show_switch: bool,
    pub show_sign_out: bool,
    pub busy: bool,
}

/// Human-readable size with one decimal above bytes, for example "1.5 GB".
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[must_use]
pub fn view_model(state: &AccountState) -> AccountView {
    let mut view = AccountView {
        headline: "Not signed in".to_owned(),
        organization: None,
        plan: None,
        usage: None,
        upsell: None,
        picker: Vec::new(),
        message: None,
        show_sign_in: false,
        show_refresh: false,
        show_switch: false,
        show_sign_out: false,
        busy: false,
    };
    match state {
        AccountState::SignedOut => view.show_sign_in = true,
        AccountState::SigningIn => {
            view.busy = true;
            view.message = Some("Finish signing in in your browser.".to_owned());
        }
        AccountState::Error(message) => {
            view.show_sign_in = true;
            view.message = Some(message.clone());
        }
        AccountState::ChooseOrganization { organizations, .. } => {
            view.headline = "Choose an organization".to_owned();
            view.picker = organizations
                .iter()
                .map(|org| PickerRow {
                    id: org.id.clone(),
                    name: org.name.clone(),
                    role: org.role.clone(),
                })
                .collect();
            view.message = Some("Choose the organization to use with Seridian Files.".to_owned());
            view.show_sign_out = true;
        }
        AccountState::SignedIn {
            email,
            organization,
            plan,
            used,
            limit,
            ..
        } => {
            view.headline = email.clone().unwrap_or_else(|| "Signed in".to_owned());
            view.organization = Some(organization.name.clone());
            view.plan = Some(plan.clone());
            view.usage = Some(UsageView {
                fraction: usage_fraction(*used, *limit),
                text: format!("{} of {} used", format_bytes(*used), format_bytes(*limit)),
            });
            view.upsell =
                upsell_reason(state).map(|reason| upsell_card(reason, *used, *limit, organization));
            view.show_refresh = true;
            view.show_switch = true;
            view.show_sign_out = true;
        }
    }
    view
}

/// Upgrade page for one organization. The slug is percent-encoded.
#[must_use]
pub fn upgrade_url(organization_slug: &str) -> String {
    format!("{UPGRADE_URL}&org={}", encode_component(organization_slug))
}

/// Only the owner can buy, so other members get the same page with a request to ask the owner.
const ASK_OWNER: &str = "Ask your organization owner to upgrade.";

fn upsell_card(
    reason: UpsellReason,
    used: u64,
    limit: u64,
    organization: &Organization,
) -> UpsellCard {
    let body = match reason {
        UpsellReason::NearLimit => {
            let percent = u128::from(used).saturating_mul(100);
            let percent = percent.checked_div(u128::from(limit)).unwrap_or(0);
            format!("You've used {percent}% of your storage.")
        }
        UpsellReason::OverLimit => "Your storage is full.".to_owned(),
        UpsellReason::FreePlan => "Sync your files across your devices.".to_owned(),
    };
    let owner = organization.is_owner();
    let body = if owner {
        body
    } else {
        format!("{body} {ASK_OWNER}")
    };
    UpsellCard {
        title: "Sync with Seridian Files",
        body,
        button: if owner { "Upgrade" } else { "View plans" },
        url: upgrade_url(&organization.slug),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::organizations::Organization;

    const GB: u64 = 1024 * 1024 * 1024;

    fn signed_in(
        email: Option<&str>,
        plan: &str,
        used: u64,
        limit: u64,
        can_upgrade: bool,
    ) -> AccountState {
        AccountState::SignedIn {
            email: email.map(str::to_owned),
            organization: org("org_1", "Acme", "owner"),
            plan: plan.to_owned(),
            used,
            limit,
            can_upgrade,
        }
    }

    #[test]
    fn sizes_are_formatted_with_binary_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(GB), "1.0 GB");
        assert_eq!(format_bytes(15 * GB), "15.0 GB");
    }

    #[test]
    fn signed_out_offers_sign_in_only() {
        let view = view_model(&AccountState::SignedOut);
        assert!(view.show_sign_in);
        assert!(!view.show_sign_out && !view.show_refresh && !view.busy);
        assert_eq!(view.usage, None);
        assert_eq!(view.upsell, None);
        assert_eq!(view.headline, "Not signed in");
    }

    #[test]
    fn signing_in_is_busy_and_hides_actions() {
        let view = view_model(&AccountState::SigningIn);
        assert!(view.busy);
        assert!(!view.show_sign_in);
        assert!(view.message.is_some());
    }

    #[test]
    fn error_keeps_sign_in_available_and_shows_the_message() {
        let view = view_model(&AccountState::Error("Could not reach Seridian.".to_owned()));
        assert!(view.show_sign_in);
        assert_eq!(view.message.as_deref(), Some("Could not reach Seridian."));
    }

    #[test]
    fn signed_in_shows_email_plan_usage_and_session_actions() {
        let view = view_model(&signed_in(
            Some("ada@example.com"),
            "plus",
            3 * GB,
            5 * GB,
            false,
        ));
        assert_eq!(view.headline, "ada@example.com");
        assert_eq!(view.plan.as_deref(), Some("plus"));
        let usage = view.usage.expect("usage");
        assert_eq!(usage.text, "3.0 GB of 5.0 GB used");
        assert!((usage.fraction - 0.6).abs() < 0.001);
        assert!(view.show_refresh && view.show_sign_out);
        assert!(!view.show_sign_in);
        assert_eq!(view.upsell, None);
    }

    #[test]
    fn signed_in_without_email_still_has_a_headline() {
        let view = view_model(&signed_in(None, "plus", 0, GB, false));
        assert_eq!(view.headline, "Signed in");
    }

    #[test]
    fn free_plan_card_uses_the_sync_title_and_upgrade_button() {
        let view = view_model(&signed_in(None, "free", GB, 15 * GB, true));
        let card = view.upsell.expect("upsell");
        assert_eq!(card.title, "Sync with Seridian Files");
        assert_eq!(card.button, "Upgrade");
        assert!(!card.body.is_empty());
    }

    #[test]
    fn near_limit_card_reports_whole_percent_used() {
        let view = view_model(&signed_in(None, "plus", 85, 100, true));
        let card = view.upsell.expect("upsell");
        assert!(card.body.contains("85%"), "{}", card.body);
    }

    #[test]
    fn over_limit_card_says_storage_is_full() {
        let view = view_model(&signed_in(None, "plus", 120, 100, true));
        let card = view.upsell.expect("upsell");
        assert!(card.body.to_lowercase().contains("full"), "{}", card.body);
    }

    #[test]
    fn no_card_when_upgrade_is_not_offered() {
        let view = view_model(&signed_in(None, "free", 2 * GB, GB, false));
        assert_eq!(view.upsell, None);
    }

    fn org(id: &str, name: &str, role: &str) -> Organization {
        Organization {
            id: id.to_owned(),
            name: name.to_owned(),
            slug: name.to_lowercase(),
            role: role.to_owned(),
        }
    }

    #[test]
    fn choosing_lists_each_organization_with_its_name_and_role() {
        let state = AccountState::ChooseOrganization {
            email: Some("ada@example.com".to_owned()),
            organizations: vec![
                org("org_1", "Acme", "owner"),
                org("org_2", "Beta Labs", "member"),
            ],
        };
        let view = view_model(&state);
        assert_eq!(
            view.picker,
            vec![
                PickerRow {
                    id: "org_1".to_owned(),
                    name: "Acme".to_owned(),
                    role: "owner".to_owned(),
                },
                PickerRow {
                    id: "org_2".to_owned(),
                    name: "Beta Labs".to_owned(),
                    role: "member".to_owned(),
                },
            ]
        );
        assert!(view.headline.to_lowercase().contains("choose"));
        assert_eq!(view.usage, None);
        assert_eq!(view.upsell, None);
        assert!(view.show_sign_out);
        assert!(!view.show_sign_in);
    }

    #[test]
    fn signed_in_shows_the_organization_name_and_a_switch_action() {
        let state = AccountState::SignedIn {
            email: None,
            organization: org("org_1", "Acme", "owner"),
            plan: "plus".to_owned(),
            used: 1,
            limit: GB,
            can_upgrade: false,
        };
        let view = view_model(&state);
        assert_eq!(view.organization.as_deref(), Some("Acme"));
        assert!(view.show_switch);
        assert!(view.picker.is_empty());
    }

    #[test]
    fn signed_out_and_error_states_have_no_picker_or_switch() {
        for state in [AccountState::SignedOut, AccountState::Error("x".to_owned())] {
            let view = view_model(&state);
            assert!(view.picker.is_empty());
            assert!(!view.show_switch);
            assert_eq!(view.organization, None);
        }
    }

    fn signed_in_with_role(role: &str, slug: &str, used: u64, limit: u64) -> AccountState {
        AccountState::SignedIn {
            email: None,
            organization: Organization {
                id: "org_1".to_owned(),
                name: "Acme".to_owned(),
                slug: slug.to_owned(),
                role: role.to_owned(),
            },
            plan: "free".to_owned(),
            used,
            limit,
            can_upgrade: true,
        }
    }

    const ASK_OWNER: &str = "Ask your organization owner to upgrade.";
    const ACME_LINK: &str = "https://files.seridian.dev/upgrade?source=fyle&org=acme";

    #[test]
    fn owner_gets_an_upgrade_button_for_the_organization_link() {
        let card = view_model(&signed_in_with_role("owner", "acme", GB, 15 * GB))
            .upsell
            .expect("upsell");
        assert_eq!(card.button, "Upgrade");
        assert_eq!(card.url, ACME_LINK);
        assert!(!card.body.contains(ASK_OWNER), "{}", card.body);
    }

    #[test]
    fn non_owner_is_asked_to_ask_the_owner_and_still_gets_the_same_link() {
        let card = view_model(&signed_in_with_role("member", "acme", GB, 15 * GB))
            .upsell
            .expect("upsell");
        assert!(card.body.contains(ASK_OWNER), "{}", card.body);
        assert_eq!(card.button, "View plans");
        assert_eq!(card.url, ACME_LINK);
    }

    #[test]
    fn non_owner_card_keeps_the_reason_and_adds_the_owner_hint() {
        let card = view_model(&signed_in_with_role("member", "acme", 85, 100))
            .upsell
            .expect("upsell");
        assert!(card.body.contains("85%"), "{}", card.body);
        assert!(card.body.contains(ASK_OWNER), "{}", card.body);
    }

    #[test]
    fn owner_role_is_recognised_regardless_of_case() {
        let card = view_model(&signed_in_with_role("OWNER", "acme", GB, 15 * GB))
            .upsell
            .expect("upsell");
        assert_eq!(card.button, "Upgrade");
        assert!(!card.body.contains(ASK_OWNER));
    }

    #[test]
    fn the_organization_slug_is_percent_encoded_in_the_link() {
        assert_eq!(upgrade_url("acme"), ACME_LINK);
        assert_eq!(
            upgrade_url("beta labs"),
            "https://files.seridian.dev/upgrade?source=fyle&org=beta%20labs"
        );
    }

    #[test]
    fn upgrade_url_is_the_documented_destination() {
        assert_eq!(
            UPGRADE_URL,
            "https://files.seridian.dev/upgrade?source=fyle"
        );
    }
}
