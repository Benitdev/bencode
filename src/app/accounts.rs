//! Provider accounts in the app (MonoCode `providerAccounts.ts`,
//! `UsageFooter`'s account callbacks and `App.tsx` `onSelectProviderAccount`):
//! which profile a thread runs under, switching, adding one through the
//! provider's browser sign-in (with its link and pasted code for a browser
//! elsewhere), and who each profile is signed in as; and
//! Settings › Accounts (`SettingsView.tsx` `ProviderAccountsSettings`):
//! rename and remove.

use std::collections::{HashMap, HashSet};

use gpui::Context;

use crate::app::tab_scope::is_blank_session;
use crate::app::{BenCodeApp, normalize_project_path};
use crate::db::SessionRow;
use crate::harness::HarnessKind;
use crate::harness::account_identity::{self, AccountIdentity};
use crate::harness::accounts::{
    self, AccountProfile, DEFAULT_ACCOUNT_ID, ProviderAccount, supports_accounts,
};
use crate::harness::login::{self, LoginCancel, LoginPrompt};
use crate::rate_limits::RateLimitProvider;

/// The providers Settings › Accounts lists (MonoCode
/// `PROVIDER_ACCOUNT_PROVIDERS`).
pub const ACCOUNT_PROVIDERS: [RateLimitProvider; 2] =
    [RateLimitProvider::Claude, RateLimitProvider::Codex];

/// MonoCode's notice when a thread's account no longer exists.
const REMOVED_ACCOUNT: &str = "This conversation uses a removed provider account. Switch accounts from the usage control to start a new conversation.";

/// A provider's browser sign-in, as the popover shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SignIn {
    #[default]
    Idle,
    Running,
    Complete,
    Failed(String),
}

/// Where an Add account form was sent from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccountForm {
    Popover,
    Settings,
}

/// Settings › Accounts' inline name field (MonoCode `AccountEditor`): a new
/// account of `provider`, or the rename of `account_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountEditor {
    pub provider: RateLimitProvider,
    pub account_id: Option<String>,
}

#[derive(Default)]
pub struct AccountsState {
    /// `(provider, id)` of the profile directories found on disk.
    on_disk: HashSet<(String, String)>,
    /// False until the startup read lands; nothing is called removed before.
    loaded: bool,
    /// Who each `(provider, id)` is signed in as; None is signed out.
    identities: HashMap<(String, String), Option<AccountIdentity>>,
    /// Settings › Accounts: the name field, while open.
    pub editor: Option<AccountEditor>,
    /// Settings is signing an account in or removing one; its buttons wait.
    pub working: Option<Working>,
    /// Why Settings' last add, rename or remove failed.
    pub error: Option<String>,
    /// The account the Remove confirmation asks about.
    pub pending_remove: Option<ProviderAccount>,
    /// The sign-in running, from any form; one at a time.
    pub login: Option<LoginRun>,
    login_runs: u64,
    /// Sessions whose provider files are being copied to another profile.
    transferring: HashSet<String>,
}

/// Where a sign-in was started, so only that form shows its link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginOrigin {
    /// The popover's Add account page.
    AddAccount,
    /// The popover's sign-in panel, for the chip's account.
    Reconnect,
    /// Settings › Accounts' Add account.
    Settings,
}

/// The one sign-in running: its link once the CLI prints it, and the code
/// pasted from that page.
pub struct LoginRun {
    pub origin: LoginOrigin,
    run: u64,
    cancel: LoginCancel,
    pub prompt: Option<LoginPrompt>,
    /// A code went to the CLI; it is checking it.
    pub code_sent: bool,
    pub code_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Working {
    Adding(RateLimitProvider),
    Removing(String, String),
}

impl AccountsState {
    pub fn identity(&self, account: &ProviderAccount) -> Option<&AccountIdentity> {
        self.identities
            .get(&(account.provider.clone(), account.id.clone()))?
            .as_ref()
    }
}

impl BenCodeApp {
    pub(crate) fn account_transfer_in_progress(&self, session_id: &str) -> bool {
        self.accounts.transferring.contains(session_id)
    }

    /// Reads the profiles on disk, off the UI thread.
    pub(crate) fn load_account_profiles(&mut self, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { accounts::profiles_on_disk() });
        cx.spawn(async move |this, cx| {
            let on_disk = task.await;
            let landed = this.update(cx, |app, cx| {
                app.accounts.on_disk = on_disk.into_iter().collect();
                app.accounts.loaded = true;
                // Profiles no list names show up now; a page already open
                // reads them too, or they would stay "Checking…".
                if let Some(provider) = app.usage.popover {
                    app.load_account_details(provider, false, cx);
                }
                if app.settings_open
                    && app.settings_tab == crate::ui::settings_modal::SettingsTab::Providers
                {
                    app.load_accounts_page(false, cx);
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("accounts after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// `provider`'s accounts, the default profile first. A profile found
    /// on disk that no list names still shows, so its threads keep running.
    pub fn provider_accounts(&self, provider: &str) -> Vec<ProviderAccount> {
        let mut listed = accounts::provider_accounts(provider, &self.settings.provider_accounts);
        let mut unnamed: Vec<&String> = self
            .accounts
            .on_disk
            .iter()
            .filter(|(owner, id)| owner == provider && !listed.iter().any(|a| &a.id == id))
            .map(|(_, id)| id)
            .collect();
        unnamed.sort();
        listed.extend(unnamed.into_iter().map(|id| ProviderAccount {
            id: id.clone(),
            provider: provider.to_string(),
            label: "Unnamed account".into(),
        }));
        listed
    }

    /// The key a project's account choice is saved under.
    pub(crate) fn account_project_key(&self, session: Option<&SessionRow>) -> String {
        normalize_project_path(session.map_or(self.current_cwd.as_str(), |s| s.cwd.as_str()))
    }

    /// The account `session` runs under: its own once it has one, else the
    /// one chosen for its project. Threads from before accounts existed
    /// belong to the default profile.
    pub fn session_account_id(&self, session: &SessionRow) -> String {
        if let Some(id) = &session.provider_account_id {
            return id.clone();
        }
        if session.blocks.iter().any(|block| block.role == "user") {
            return DEFAULT_ACCOUNT_ID.into();
        }
        accounts::selected_account_id(
            &self.settings.provider_account_selections,
            &self.account_project_key(Some(session)),
            &session.harness,
            &self.provider_accounts(&session.harness),
        )
    }

    /// The account `session` takes when its model moves to `harness`: the
    /// one chosen for its project on that harness, as a new thread would
    /// get. A started thread with none would fall back to the default
    /// account (`session_account_id`), not the one it had there. `None`
    /// for an empty thread, which follows the project's choice anyway.
    pub(crate) fn account_for_harness(
        &self,
        session: &SessionRow,
        harness: &str,
    ) -> Option<String> {
        if !supports_accounts(harness) || !session.blocks.iter().any(|block| block.role == "user") {
            return None;
        }
        Some(accounts::selected_account_id(
            &self.settings.provider_account_selections,
            &self.account_project_key(Some(session)),
            harness,
            &self.provider_accounts(harness),
        ))
    }

    /// Copies a local thread's provider files to the selected profile before
    /// changing its account. The callback receives whether it can resume there.
    pub(crate) fn carry_session_to_account(
        &mut self,
        session_id: &str,
        account_id: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        use crate::harness::{claude, codex};
        if self.account_transfer_in_progress(session_id)
            || self
                .thread(session_id)
                .is_some_and(|thread| thread.edit_rewinding)
        {
            return;
        }
        let job = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| {
                // A machine's turn runs with no account profile.
                if !supports_accounts(&s.harness) || crate::remote::is_remote(s.work_dir()) {
                    return None;
                }
                let id = s.provider_session_id.clone().filter(|id| !id.is_empty())?;
                Some((
                    s.harness.clone(),
                    s.work_dir().to_owned(),
                    self.session_account_id(s),
                    id,
                    s.blocks.last().cloned(),
                ))
            });
        let Some((provider, cwd, from_id, id, original_tail)) = job else {
            then(self, false, cx);
            return;
        };
        let session_id = session_id.to_owned();
        self.accounts.transferring.insert(session_id.clone());
        let account_id = account_id.to_owned();
        let from = AccountProfile::resolve(&provider, Some(&from_id));
        let to = AccountProfile::resolve(&provider, Some(&account_id));
        let expected = (provider.clone(), cwd.clone(), from_id, id.clone());
        let task = cx.background_executor().spawn(async move {
            if provider == "codex" {
                return codex::session_files::copy_session(
                    std::path::Path::new(&cwd),
                    from.as_ref(),
                    to.as_ref(),
                    &id,
                )
                .map_err(|err| format!("{err:#}"));
            }
            let from = claude::session_files::config_dir(from.as_ref())
                .ok_or("missing source Claude config folder")?;
            let to = claude::session_files::config_dir(to.as_ref())
                .ok_or("missing destination Claude config folder")?;
            claude::session_files::copy_session(&from, &to, &id)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(err) = &result {
                log::warn!(
                    "could not carry the {} session to the account: {err}",
                    expected.0
                );
            }
            let landed = this.update(cx, |app, cx| {
                app.accounts.transferring.remove(&session_id);
                let Some(session) = app.sessions.iter().find(|s| s.id == session_id) else {
                    return;
                };
                let (provider, cwd, from_id, id) = expected;
                cx.notify();
                // A turn, provider change or worktree change can invalidate the copy.
                if app.is_agent_running_in(&session_id)
                    || session.harness != provider
                    || session.work_dir() != cwd
                    || app.session_account_id(session) != from_id
                    || session.provider_session_id.as_deref() != Some(id.as_str())
                    || session.blocks.last().map(std::sync::Arc::as_ptr)
                        != original_tail.as_ref().map(std::sync::Arc::as_ptr)
                    || !app.account_exists(&provider, &account_id)
                {
                    return;
                }
                then(app, result.is_ok(), cx);
            });
            if let Err(err) = landed {
                log::debug!("session carried after app drop: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    /// Whether `provider` still has the account `id`.
    pub fn account_exists(&self, provider: &str, id: &str) -> bool {
        !self.accounts.loaded || self.provider_accounts(provider).iter().any(|a| a.id == id)
    }

    /// Gives a thread about to run its account, for good: provider thread
    /// ids are account-owned. Fails when that account was removed.
    pub(crate) fn pin_session_account(&mut self, session_id: &str) -> Result<(), String> {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return Ok(());
        };
        if !supports_accounts(&session.harness) {
            return Ok(());
        }
        let account_id = self.session_account_id(session);
        if !self.account_exists(&session.harness, &account_id) {
            return Err(REMOVED_ACCOUNT.into());
        }
        if session.provider_account_id.as_deref() != Some(account_id.as_str()) {
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                session.provider_account_id = Some(account_id);
            }
            self.persist_session(session_id);
        }
        Ok(())
    }

    /// MonoCode `selectAccount` + `onSelectProviderAccount`: remembers the
    /// choice for the project, and the active thread moves to the account
    /// in place (`move_thread_account`). Only a thread whose turn runs keeps
    /// its account, its process being the old one's; a new thread opens for
    /// the choice then.
    pub fn select_provider_account(
        &mut self,
        provider: &str,
        account_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.selected_session().is_some_and(|session| {
            session.harness == provider && self.account_transfer_in_progress(&session.id)
        }) {
            return;
        }
        if !self
            .provider_accounts(provider)
            .iter()
            .any(|a| a.id == account_id)
        {
            return;
        }
        let project = self.account_project_key(self.selected_session());
        self.update_provider_accounts(
            |_, selections| {
                selections
                    .entry(project)
                    .or_default()
                    .insert(provider.to_string(), account_id.to_string());
            },
            cx,
        );
        if let Some(kind) = HarnessKind::from_id(provider) {
            self.refresh_account_catalog_on_switch(kind, account_id, cx);
        }
        let Some(active) = self.selected_session().filter(|s| s.harness == provider) else {
            return;
        };
        let current = active
            .provider_account_id
            .clone()
            .unwrap_or_else(|| DEFAULT_ACCOUNT_ID.into());
        let (active_id, cwd) = (active.id.clone(), active.cwd.clone());
        let (model, harness) = (active.model.clone(), active.harness.clone());
        let empty = active.blocks.is_empty()
            && is_blank_session(active, self.is_agent_running_in(&active_id));
        if current == account_id && active.provider_account_id.is_some() {
            return;
        }
        if self.is_bot_session(&active_id) {
            // A Bot has one conversation: it moves to the account.
            if current != account_id || active.provider_account_id.is_none() {
                self.switch_bot_account(&active_id, account_id, cx);
            }
            return;
        }
        let running = self.is_agent_running_in(&active_id);
        if !empty && current == account_id {
            return;
        }
        if !empty && !running {
            self.move_thread_account(&active_id, account_id, cx);
            return;
        }
        let target = if empty {
            active_id
        } else {
            let id = self.create_session_row(&cwd, cx);
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
                session.model = model;
                session.harness = harness;
            }
            self.tabs.open(&id);
            self.sync_selection(cx);
            self.refocus_prompt(cx);
            id
        };
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == target) {
            session.provider_account_id = Some(account_id.to_string());
        }
        self.persist_session(&target);
        cx.notify();
    }

    /// MonoCode `switch_account`: an idle, started thread carries on as
    /// another account. A limited one resumes there
    /// (`switch_usage_limit_account`). Otherwise the session's files are
    /// carried to the account's profile and the session resumes on the
    /// next message; when they cannot be, the composer holds a Handoff card,
    /// so the new provider session starts with the conversation's recap.
    pub(crate) fn move_thread_account(
        &mut self,
        session_id: &str,
        account_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self
            .thread(session_id)
            .is_some_and(|thread| thread.usage_limit.is_some())
        {
            self.switch_usage_limit_account(session_id, account_id, cx);
            return;
        }
        let (sid, account) = (session_id.to_string(), account_id.to_string());
        self.carry_session_to_account(session_id, account_id, cx, move |app, carried, cx| {
            app.land_thread_account(&sid, &account, carried, cx)
        });
    }

    /// `move_thread_account` once the session's files are or are not on the
    /// account.
    fn land_thread_account(
        &mut self,
        session_id: &str,
        account_id: &str,
        carried: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::composer::{cards::ComposerCard, handoff::HandoffCard};
        // A turn started while the files were copied runs as the old account.
        if self.is_agent_running_in(session_id) {
            return;
        }
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        session.provider_account_id = Some(account_id.to_string());
        let card = (!carried && session.provider_session_id.is_some())
            .then(|| HarnessKind::from_id(&session.harness))
            .flatten()
            .map(|kind| {
                let request = session
                    .blocks
                    .iter()
                    .rev()
                    .find(|b| b.role == "user")
                    .and_then(|b| b.text.as_deref())
                    .unwrap_or("");
                HandoffCard::new(kind, kind, &session.blocks, request)
            });
        if !carried {
            session.provider_session_id = None;
            session.context_used = None;
            session.context_window = None;
        }
        self.persist_session(session_id);
        if let Some(card) = card {
            let thread = self.thread_mut(session_id);
            // A card the person put there already goes with the message.
            if thread.composer_card.is_none() {
                thread.composer_card = Some(ComposerCard::Handoff(card));
                self.sync_prompt_placeholder(cx);
            }
        }
        cx.notify();
    }

    /// The popover's Add account form: names a new profile, runs the
    /// provider's sign-in into it, and on success lists and selects it.
    pub fn add_provider_account(&mut self, provider: RateLimitProvider, cx: &mut Context<Self>) {
        let label = self.account_name_input.read(cx).text().to_string();
        self.sign_in_new_account(provider, &label, AccountForm::Popover, cx);
    }

    fn sign_in_new_account(
        &mut self,
        provider: RateLimitProvider,
        label: &str,
        form: AccountForm,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = HarnessKind::from_id(provider.id()) else {
            return;
        };
        if label.trim().is_empty()
            || self.usage.adding
            || self.accounts.working.is_some()
            || self.accounts.login.is_some()
        {
            return;
        }
        let account = accounts::new_account(
            provider.id(),
            label,
            self.provider_accounts(provider.id()).len(),
        );
        let Some(profile) = AccountProfile::resolve(&account.provider, Some(&account.id)) else {
            return;
        };
        match form {
            AccountForm::Popover => {
                self.usage.adding = true;
                self.usage.add_error = None;
            }
            AccountForm::Settings => {
                self.accounts.working = Some(Working::Adding(provider));
                self.accounts.error = None;
            }
        }
        cx.notify();
        let origin = match form {
            AccountForm::Popover => LoginOrigin::AddAccount,
            AccountForm::Settings => LoginOrigin::Settings,
        };
        let task = self.start_login(kind, Some(profile), true, origin, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |app, cx| {
                app.accounts.login = None;
                match form {
                    AccountForm::Popover => app.usage.adding = false,
                    AccountForm::Settings => app.accounts.working = None,
                }
                match result {
                    Ok(()) => {
                        let saved = account.clone();
                        app.update_provider_accounts(
                            |stored, _| {
                                stored
                                    .entry(saved.provider.clone())
                                    .or_default()
                                    .push(saved)
                            },
                            cx,
                        );
                        app.accounts
                            .on_disk
                            .insert((account.provider.clone(), account.id.clone()));
                        app.load_account_identities(&account.provider, cx);
                        app.load_rate_limits(provider, &account.id, false, cx);
                        app.force_refresh_model_catalog_for(kind, &account.id, cx);
                        match form {
                            AccountForm::Popover => {
                                app.select_provider_account(&account.provider, &account.id, cx);
                                app.account_name_input
                                    .update(cx, |input, cx| input.set_text("", cx));
                                app.close_usage_popover(cx);
                            }
                            AccountForm::Settings => app.accounts.editor = None,
                        }
                    }
                    Err(error) if error == login::CANCELLED => {}
                    Err(error) => match form {
                        AccountForm::Popover => app.usage.add_error = Some(error),
                        AccountForm::Settings => app.accounts.error = Some(error),
                    },
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("account sign-in after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Settings › Accounts opened: who each account is and its usage, read
    /// once; `force` (Refresh) reads the usage again.
    pub fn load_accounts_page(&mut self, force: bool, cx: &mut Context<Self>) {
        for provider in ACCOUNT_PROVIDERS {
            self.load_account_details(provider, force, cx);
        }
        if force {
            self.load_agy_accounts(cx);
        } else {
            self.ensure_agy_accounts(cx);
        }
    }

    /// Who each of `provider`'s accounts is, and the usage of the ones not
    /// read yet (all of them with `force`).
    pub fn load_account_details(
        &mut self,
        provider: RateLimitProvider,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if !supports_accounts(provider.id()) {
            return;
        }
        self.load_account_identities(provider.id(), cx);
        for account in self.provider_accounts(provider.id()) {
            self.load_rate_limits(provider, &account.id, force, cx);
        }
    }

    /// Opens Settings' name field to add an account of `provider`, or to
    /// rename `account`.
    pub fn open_account_editor(
        &mut self,
        provider: RateLimitProvider,
        account: Option<&ProviderAccount>,
        cx: &mut Context<Self>,
    ) {
        if self.accounts.working.is_some() {
            return;
        }
        self.accounts.error = None;
        self.agy_accounts.renaming = None;
        self.accounts.editor = Some(AccountEditor {
            provider,
            account_id: account.map(|account| account.id.clone()),
        });
        let label = account
            .map_or("", |account| account.label.as_str())
            .to_string();
        self.account_editor_input
            .update(cx, |input, cx| input.set_text(label, cx));
        crate::ui::composer::menus::focus_later(
            gpui::Focusable::focus_handle(self.account_editor_input.read(cx), cx),
            cx,
        );
        cx.notify();
    }

    pub fn close_account_editor(&mut self, cx: &mut Context<Self>) {
        if self.accounts.working.is_some() {
            return;
        }
        self.accounts.editor = None;
        self.accounts.error = None;
        self.agy_accounts.renaming = None;
        cx.notify();
    }

    /// The name field's Save, or Sign in and add.
    pub fn submit_account_editor(&mut self, cx: &mut Context<Self>) {
        if self.submit_agy_rename(cx) {
            return;
        }
        let Some(editor) = self.accounts.editor.clone() else {
            return;
        };
        let label = self.account_editor_input.read(cx).text().to_string();
        if label.trim().is_empty() || self.accounts.working.is_some() {
            return;
        }
        let Some(account_id) = editor.account_id else {
            self.sign_in_new_account(editor.provider, &label, AccountForm::Settings, cx);
            return;
        };
        let Some(account) = self
            .provider_accounts(editor.provider.id())
            .into_iter()
            .find(|account| account.id == account_id)
        else {
            self.accounts.editor = None;
            cx.notify();
            return;
        };
        self.update_provider_accounts(
            |stored, _| {
                accounts::rename_account(stored, &account, &label);
            },
            cx,
        );
        self.accounts.editor = None;
        cx.notify();
    }

    /// Remove asks first (MonoCode's warning dialog).
    pub fn request_remove_account(&mut self, account: ProviderAccount, cx: &mut Context<Self>) {
        if account.is_default() || self.accounts.working.is_some() {
            return;
        }
        self.accounts.pending_remove = Some(account);
        cx.notify();
    }

    pub fn cancel_remove_account(&mut self, cx: &mut Context<Self>) {
        self.accounts.pending_remove = None;
        cx.notify();
    }

    /// MonoCode `removeAccount`: stops the account's running turns, deletes
    /// its sign-in and profile directory, then forgets it. Its threads stay
    /// and say their account was removed.
    pub fn confirm_remove_account(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.pending_remove.take() else {
            return;
        };
        let Some(profile) = AccountProfile::resolve(&account.provider, Some(&account.id)) else {
            cx.notify();
            return;
        };
        let running: Vec<String> = self
            .runs
            .keys()
            .filter(|id| {
                self.sessions.iter().any(|session| {
                    &session.id == *id
                        && session.harness == account.provider
                        && self.session_account_id(session) == account.id
                })
            })
            .cloned()
            .collect();
        for session_id in running {
            self.stop_agent(&session_id, cx);
        }
        self.accounts.working = Some(Working::Removing(
            account.provider.clone(),
            account.id.clone(),
        ));
        self.accounts.error = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { profile.remove() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |app, cx| {
                app.accounts.working = None;
                match result {
                    Ok(()) => app.forget_account(&account, cx),
                    Err(error) => {
                        log::warn!("removing account {}: {error}", account.id);
                        app.accounts.error = Some(error);
                    }
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("account removal after app drop: {err:#}");
            }
        })
        .detach();
    }

    fn forget_account(&mut self, account: &ProviderAccount, cx: &mut Context<Self>) {
        self.update_provider_accounts(
            |stored, selections| {
                accounts::remove_account(stored, selections, &account.provider, &account.id)
            },
            cx,
        );
        let key = (account.provider.clone(), account.id.clone());
        self.accounts.on_disk.remove(&key);
        self.accounts.identities.remove(&key);
        if let Some(provider) = RateLimitProvider::from_harness(&account.provider) {
            self.usage_data
                .update(cx, |data, _| data.forget(provider, &account.id));
        }
        if let Some(kind) = HarnessKind::from_id(&account.provider) {
            self.forget_account_catalog(kind, &account.id);
        }
        if self
            .accounts
            .editor
            .as_ref()
            .is_some_and(|editor| editor.account_id.as_deref() == Some(account.id.as_str()))
        {
            self.accounts.editor = None;
        }
    }

    /// The popover's Manage accounts…: Settings › Providers.
    pub fn manage_accounts(&mut self, cx: &mut Context<Self>) {
        use crate::ui::settings_modal::SettingsTab;
        self.close_usage_popover(cx);
        self.open_settings_tab(SettingsTab::Providers, cx);
    }

    /// The sign-in panel's button: signs the chip's account in again,
    /// then reads its usage.
    pub fn reconnect_provider(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.usage_target().filter(|target| target.available) else {
            return;
        };
        let Some(kind) = HarnessKind::from_id(target.provider.id()) else {
            return;
        };
        if self.usage.sign_in == SignIn::Running || self.accounts.login.is_some() {
            return;
        }
        self.usage.sign_in = SignIn::Running;
        cx.notify();
        let profile = AccountProfile::resolve(target.provider.id(), Some(&target.account_id));
        let task = self.start_login(kind, profile, false, LoginOrigin::Reconnect, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |app, cx| {
                app.accounts.login = None;
                match result {
                    Ok(()) => {
                        app.usage.sign_in = SignIn::Complete;
                        app.load_rate_limits(target.provider, &target.account_id, true, cx);
                        app.load_account_identities(target.provider.id(), cx);
                        app.force_refresh_model_catalog_for(kind, &target.account_id, cx);
                    }
                    Err(error) if error == login::CANCELLED => app.usage.sign_in = SignIn::Idle,
                    Err(error) => app.usage.sign_in = SignIn::Failed(error),
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("sign-in after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Runs the provider's sign-in off the UI thread as the one
    /// `accounts.login`, whose link lands when the CLI prints it. The
    /// caller clears `accounts.login` when the task ends.
    fn start_login(
        &mut self,
        kind: HarnessKind,
        profile: Option<AccountProfile>,
        discard_on_failure: bool,
        origin: LoginOrigin,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), String>> {
        self.accounts.login_runs += 1;
        let run = self.accounts.login_runs;
        let cancel = LoginCancel::default();
        self.accounts.login = Some(LoginRun {
            origin,
            run,
            cancel: cancel.clone(),
            prompt: None,
            code_sent: false,
            code_error: None,
        });
        self.login_code_input
            .update(cx, |input, cx| input.set_text("", cx));
        let (prompt_tx, prompt_rx) = tokio::sync::oneshot::channel();
        cx.spawn(async move |this, cx| {
            // The sign-in ended without printing a link: nothing to show.
            let Ok(prompt) = prompt_rx.await else { return };
            let landed = this.update(cx, |app, cx| {
                if let Some(login) = app.accounts.login.as_mut().filter(|l| l.run == run) {
                    login.prompt = Some(prompt);
                    cx.notify();
                }
            });
            if let Err(err) = landed {
                log::debug!("sign-in link after app drop: {err:#}");
            }
        })
        .detach();
        cx.background_executor().spawn(async move {
            let result = login::login(kind, profile.as_ref(), &cancel, move |prompt| {
                if prompt_tx.send(prompt).is_err() {
                    log::debug!("sign-in link after its run ended");
                }
            });
            if result.is_err()
                && discard_on_failure
                && let Some(profile) = profile
            {
                profile.discard();
            }
            result
        })
    }

    /// Sends the code pasted from the sign-in page to the CLI.
    pub fn submit_login_code(&mut self, cx: &mut Context<Self>) {
        let code = self.login_code_input.read(cx).text().trim().to_string();
        let Some(login) = self.accounts.login.as_mut() else {
            return;
        };
        let Some(prompt) = login.prompt.clone().filter(|p| p.accepts_code) else {
            return;
        };
        if code.is_empty() || login.code_sent {
            return;
        }
        login.code_sent = true;
        login.code_error = None;
        let run = login.run;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { prompt.submit_code(&code) });
        cx.spawn(async move |this, cx| {
            let Err(error) = task.await else { return };
            let landed = this.update(cx, |app, cx| {
                if let Some(login) = app.accounts.login.as_mut().filter(|l| l.run == run) {
                    login.code_sent = false;
                    login.code_error = Some(error);
                    cx.notify();
                }
            });
            if let Err(err) = landed {
                log::debug!("sign-in code after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// Stops the sign-in that is waiting; its form goes back as it was.
    pub fn cancel_login(&mut self, cx: &mut Context<Self>) {
        if let Some(login) = &self.accounts.login {
            login.cancel.cancel();
            cx.notify();
        }
    }

    /// Reads who each of `provider`'s accounts is signed in as.
    pub fn load_account_identities(&mut self, provider: &str, cx: &mut Context<Self>) {
        let accounts = self.provider_accounts(provider);
        let provider = provider.to_string();
        let task = cx.background_executor().spawn(async move {
            accounts
                .into_iter()
                .map(|account| {
                    let profile = AccountProfile::resolve(&provider, Some(&account.id));
                    let identity = account_identity::read(&provider, profile.as_ref());
                    ((provider.clone(), account.id), identity)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let identities = task.await;
            let landed = this.update(cx, |app, cx| {
                app.accounts.identities.extend(identities);
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("account identities after app drop: {err:#}");
            }
        })
        .detach();
    }
}
