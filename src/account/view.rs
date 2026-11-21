//! Pure view model for the Account panel. Headless: the GUI only renders these values.

use super::{upsell_reason, usage_fraction, AccountState, UpsellReason};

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountView {
    pub headline: String,
    /// Plan label, shown only when signed in.
    pub plan: Option<String>,
    pub usage: Option<UsageView>,
    pub upsell: Option<UpsellCard>,
    /// Short status or error line.
    pub message: Option<String>,
    pub show_sign_in: bool,
    pub show_refresh: bool,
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
        plan: None,
        usage: None,
        upsell: None,
        message: None,
        show_sign_in: false,
        show_refresh: false,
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
        AccountState::SignedIn {
            email,
            plan,
            used,
            limit,
            ..
        } => {
            view.headline = email.clone().unwrap_or_else(|| "Signed in".to_owned());
            view.plan = Some(plan.clone());
            view.usage = Some(UsageView {
                fraction: usage_fraction(*used, *limit),
                text: format!("{} of {} used", format_bytes(*used), format_bytes(*limit)),
            });
            view.upsell = upsell_reason(state).map(|reason| upsell_card(reason, *used, *limit));
            view.show_refresh = true;
            view.show_sign_out = true;
        }
    }
    view
}

fn upsell_card(reason: UpsellReason, used: u64, limit: u64) -> UpsellCard {
    let body = match reason {
        UpsellReason::NearLimit => {
            let percent = u128::from(used).saturating_mul(100);
            let percent = percent.checked_div(u128::from(limit)).unwrap_or(0);
            format!("You've used {percent}% of your storage.")
        }
        UpsellReason::OverLimit => "Your storage is full.".to_owned(),
        UpsellReason::FreePlan => "Sync your files across your devices.".to_owned(),
    };
    UpsellCard {
        title: "Sync with Seridian Files",
        body,
        button: "Upgrade",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn upgrade_url_is_the_documented_destination() {
        assert_eq!(
            UPGRADE_URL,
            "https://files.seridian.dev/upgrade?source=fyle"
        );
    }
}
