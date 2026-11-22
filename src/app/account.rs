//! Account panel: Seridian sign-in, files usage and the upgrade card.
//!
//! Network and keychain work runs on a short-lived background thread and reports
//! one `AccountState` back over a channel. Rendering only reads the view model.
use crate::theme::colors;
use eframe::egui::{self, RichText};
use fyle::account::organizations::{fetch_organizations, select, Selection};
use fyle::account::view::view_model;
use fyle::account::{fetch_files_me, AccountError, AccountState};
use fyle::auth::config::{self, AuthConfig};
use fyle::auth::discovery::fetch_discovery;
use fyle::auth::flow::{self, SignInError, CALLBACK_TIMEOUT};
use fyle::auth::http::{HttpClient, UreqClient};
use fyle::auth::keychain::KeychainTokenStore;
use fyle::auth::token::{self, OAuthClient, TokenError};
use fyle::auth::token_store::TokenStore;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Instant;

/// Everything a background job needs. Cloned into each job.
#[derive(Clone)]
struct Deps {
    config: AuthConfig,
    config_dir: Option<PathBuf>,
    http: Arc<dyn HttpClient>,
    store: Arc<dyn TokenStore>,
}

#[derive(Clone)]
enum Action {
    SignIn,
    Refresh,
    SignOut,
    /// Open the upgrade page for the organization on the upsell card.
    Upgrade(String),
    /// Forget the saved organization and show the picker again.
    Switch,
    /// Save this organization as the choice and load its usage.
    Choose(String),
}

pub(super) struct AccountPanel {
    pub(super) open: bool,
    state: AccountState,
    config: Result<AuthConfig, String>,
    config_dir: Option<PathBuf>,
    store: Option<Arc<dyn TokenStore>>,
    http: Arc<dyn HttpClient>,
    job: Option<mpsc::Receiver<AccountState>>,
    restore_started: bool,
    notice: Option<String>,
}

impl AccountPanel {
    pub(super) fn new() -> Self {
        let dir = dirs::config_dir().map(|dir| dir.join("fyle"));
        let config = config::load(dir.as_deref(), &|key| std::env::var(key).ok())
            .map_err(|error| error.to_string());
        let config_dir = dir.clone();
        let store = KeychainTokenStore::new()
            .ok()
            .map(|store| Arc::new(store) as Arc<dyn TokenStore>);
        Self {
            open: false,
            state: AccountState::SignedOut,
            config,
            config_dir,
            store,
            http: Arc::new(UreqClient::new()),
            job: None,
            restore_started: false,
            notice: None,
        }
    }

    /// Show or hide the panel. The first open restores a saved session in the background.
    pub(super) fn toggle(&mut self) {
        self.open = !self.open;
        if self.open && !self.restore_started {
            self.restore_started = true;
            if let Ok(deps) = self.deps() {
                self.spawn(None, move || restore_job(&deps));
            }
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Collect the result of a finished background job.
    pub(super) fn poll(&mut self) {
        let Some(receiver) = &self.job else { return };
        match receiver.try_recv() {
            Ok(state) => {
                self.state = state;
                self.job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.state = AccountState::Error("Something went wrong. Try again.".to_owned());
                self.job = None;
            }
        }
    }

    /// Render the panel as a floating window while it is open.
    pub(super) fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let view = view_model(&self.state);
        let busy = self.is_busy();
        let notice = self.notice.clone();
        let mut action = None;
        let mut open = self.open;
        egui::Window::new("Account")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .show(ctx, |ui| {
                ui.label(RichText::new(&view.headline).strong().size(16.0));
                if let Some(organization) = &view.organization {
                    ui.label(
                        RichText::new(format!("Organization: {organization}")).color(colors::MUTED),
                    );
                }
                if let Some(plan) = &view.plan {
                    ui.label(RichText::new(format!("Plan: {plan}")).color(colors::MUTED));
                }
                if let Some(usage) = &view.usage {
                    ui.add(egui::ProgressBar::new(usage.fraction).text(usage.text.as_str()));
                }
                if let Some(card) = &view.upsell {
                    ui.separator();
                    ui.label(RichText::new(card.title).strong());
                    ui.label(card.body.as_str());
                    if ui.button(card.button).clicked() {
                        action = Some(Action::Upgrade(card.url.clone()));
                    }
                }
                for row in &view.picker {
                    let label = format!("{}  ·  {}", row.name, row.role);
                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                        action = Some(Action::Choose(row.id.clone()));
                    }
                }
                if let Some(message) = &view.message {
                    ui.label(RichText::new(message.as_str()).color(colors::MUTED));
                }
                if let Some(notice) = &notice {
                    ui.label(RichText::new(notice.as_str()).color(colors::AMBER));
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if view.show_sign_in
                        && ui
                            .add_enabled(!busy, egui::Button::new("Sign in with Seridian"))
                            .clicked()
                    {
                        action = Some(Action::SignIn);
                    }
                    if view.show_refresh
                        && ui
                            .add_enabled(!busy, egui::Button::new("Refresh"))
                            .clicked()
                    {
                        action = Some(Action::Refresh);
                    }
                    if view.show_switch
                        && ui
                            .add_enabled(!busy, egui::Button::new("Switch organization"))
                            .clicked()
                    {
                        action = Some(Action::Switch);
                    }
                    if view.show_sign_out
                        && ui
                            .add_enabled(!busy, egui::Button::new("Sign out"))
                            .clicked()
                    {
                        action = Some(Action::SignOut);
                    }
                });
            });
        self.open = open;
        if let Some(action) = action {
            self.run(action);
        }
    }

    fn run(&mut self, action: Action) {
        self.notice = None;
        match action {
            Action::Upgrade(url) => {
                if webbrowser::open(&url).is_err() {
                    self.notice = Some("Could not open your browser.".to_owned());
                }
            }
            Action::Switch => match self.deps() {
                Ok(mut deps) => {
                    // Ignore the saved choice for this run so the picker is offered again.
                    deps.config.saved_organization = None;
                    self.spawn(None, move || refresh_job(&deps));
                }
                Err(message) => self.state = AccountState::Error(message),
            },
            Action::Choose(organization_id) => match self.deps() {
                Ok(deps) => self.spawn(None, move || choose_job(deps, &organization_id)),
                Err(message) => self.state = AccountState::Error(message),
            },
            Action::SignIn => match self.deps() {
                Ok(deps) => self.spawn(Some(AccountState::SigningIn), move || sign_in_job(&deps)),
                Err(message) => self.state = AccountState::Error(message),
            },
            Action::Refresh => match self.deps() {
                Ok(deps) => self.spawn(None, move || refresh_job(&deps)),
                Err(message) => self.state = AccountState::Error(message),
            },
            Action::SignOut => match self.deps() {
                Ok(deps) => self.spawn(None, move || sign_out_job(&deps)),
                Err(message) => self.state = AccountState::Error(message),
            },
        }
    }

    fn deps(&self) -> Result<Deps, String> {
        let config = self
            .config
            .clone()
            .map_err(|error| format!("Account settings are invalid: {error}"))?;
        let store = self
            .store
            .clone()
            .ok_or_else(|| "Secure storage is unavailable on this device.".to_owned())?;
        Ok(Deps {
            config,
            config_dir: self.config_dir.clone(),
            http: Arc::clone(&self.http),
            store,
        })
    }

    /// Run `job` on a thread. A `Some` state is shown immediately while it runs.
    fn spawn(
        &mut self,
        while_running: Option<AccountState>,
        job: impl FnOnce() -> AccountState + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        if let Some(state) = while_running {
            self.state = state;
        }
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(job());
        });
        self.job = Some(receiver);
    }
}

fn sign_in_job(deps: &Deps) -> AccountState {
    let open = |url: &str| webbrowser::open(url).map_err(|error| error.to_string());
    match flow::sign_in(
        &deps.config,
        deps.http.as_ref(),
        deps.store.as_ref(),
        open,
        CALLBACK_TIMEOUT,
    ) {
        Ok(tokens) => account_state(deps, tokens.email, tokens.access.expose()),
        Err(error) => AccountState::Error(sign_in_message(&error)),
    }
}

/// Load the saved session without the browser: signed out when no token is stored.
fn restore_job(deps: &Deps) -> AccountState {
    match deps.store.get_refresh_token() {
        Ok(None) => AccountState::SignedOut,
        Ok(Some(_)) => refresh_job(deps),
        Err(_) => AccountState::Error("Secure storage could not be read.".to_owned()),
    }
}

fn refresh_job(deps: &Deps) -> AccountState {
    let discovery = match fetch_discovery(deps.http.as_ref(), &deps.config.issuer) {
        Ok(discovery) => discovery,
        Err(_) => return AccountState::Error("Could not reach Seridian.".to_owned()),
    };
    let client = OAuthClient::from_discovery(&discovery, &deps.config.client_id);
    match token::refresh(
        &client,
        deps.http.as_ref(),
        deps.store.as_ref(),
        Instant::now(),
    ) {
        Ok(tokens) => account_state(deps, tokens.email, tokens.access.expose()),
        Err(TokenError::SignInRequired) => AccountState::SignedOut,
        Err(_) => AccountState::Error("Could not refresh sign-in. Try again.".to_owned()),
    }
}

fn sign_out_job(deps: &Deps) -> AccountState {
    let discovery = fetch_discovery(deps.http.as_ref(), &deps.config.issuer).ok();
    match flow::sign_out(
        discovery.as_ref(),
        &deps.config.client_id,
        deps.http.as_ref(),
        deps.store.as_ref(),
    ) {
        Ok(()) => AccountState::SignedOut,
        Err(_) => AccountState::Error("Could not clear sign-in on this device.".to_owned()),
    }
}

/// Save the picked organization, then load it. The in-memory choice is updated too,
/// so the refresh that follows uses it without re-reading the file.
fn choose_job(mut deps: Deps, organization_id: &str) -> AccountState {
    let saved = deps
        .config_dir
        .as_deref()
        .map(|dir| config::save_organization(dir, organization_id).is_ok())
        .unwrap_or(false);
    if !saved {
        return AccountState::Error("Could not save your organization choice.".to_owned());
    }
    deps.config.saved_organization = Some(organization_id.to_owned());
    refresh_job(&deps)
}

/// Pick the organization for this account, then load its usage with the access token.
fn account_state(deps: &Deps, email: Option<String>, access: &str) -> AccountState {
    let api = deps.config.api_base.as_str();
    let organizations = match fetch_organizations(deps.http.as_ref(), api, access) {
        Ok(organizations) => organizations,
        Err(error) => return AccountState::Error(files_message(&error)),
    };
    match select(
        &organizations,
        deps.config.organization_override.as_deref(),
        deps.config.saved_organization.as_deref(),
    ) {
        Selection::Use(organization) => {
            match fetch_files_me(deps.http.as_ref(), api, &organization.id, access) {
                Ok(me) => AccountState::signed_in(email, organization, &me),
                Err(error) => AccountState::Error(files_message(&error)),
            }
        }
        Selection::Choose(organizations) => AccountState::ChooseOrganization {
            email,
            organizations,
        },
        Selection::NoOrganizations => AccountState::Error(
            "No organization on this account can use Seridian Files.".to_owned(),
        ),
        Selection::OverrideUnavailable => AccountState::Error(
            "The organization in FYLE_SERIDIAN_ORGANIZATION_ID is not available to this account."
                .to_owned(),
        ),
    }
}

fn sign_in_message(error: &SignInError) -> String {
    match error {
        SignInError::Discovery(_) => "Could not reach Seridian sign-in.".to_owned(),
        SignInError::Browser(_) => "Could not open your browser.".to_owned(),
        SignInError::Callback(fyle::auth::loopback::LoopbackError::Timeout) => {
            "Sign-in timed out. Try again.".to_owned()
        }
        SignInError::Callback(fyle::auth::loopback::LoopbackError::Provider(_)) => {
            "Sign-in was not completed.".to_owned()
        }
        SignInError::Token(_) => "Could not finish sign-in. Try again.".to_owned(),
        _ => "Could not start sign-in. Try again.".to_owned(),
    }
}

fn files_message(error: &AccountError) -> String {
    match error {
        AccountError::Unauthorized => "Sign in again to continue.".to_owned(),
        AccountError::Forbidden => "This account cannot use Seridian Files.".to_owned(),
        AccountError::MissingPermission => {
            "Sign in again to grant Seridian Files access.".to_owned()
        }
        AccountError::Http(_) => "Could not reach Seridian.".to_owned(),
        AccountError::Api(_) | AccountError::Malformed => {
            "Seridian Files is unavailable right now.".to_owned()
        }
    }
}
