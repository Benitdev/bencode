//! Settings › Integrations. GitHub: the accounts `gh` is signed in with
//! and the one each project runs as (BenCode's own; state and logic in
//! `app/github_accounts.rs`). Nulab Backlog (shaped after MonoCode's
//! `JiraSettings.tsx`): connect with the space's address and a personal
//! API key, pick which projects the Inbox lists, disconnect behind one
//! confirmation. State and logic: `app/backlog.rs`. Inbox: the model
//! items and comments are translated with (`ui/inbox_view/translate.rs`).

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::data_display::{Badge, Tone};
use bencode_ui::forms::{Choice, Input, PasswordInput, Select, Switch};
use bencode_ui::overlays::Dialog;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, div, relative};

use crate::app::BenCodeApp;
use crate::backlog::Account as BacklogAccount;
use crate::jira::Account as JiraAccount;
use crate::ui::app_callback::{app_callback, app_callback_with, on_value};
use crate::ui::scale::px;
use crate::ui::settings_modal::SettingsTab;
use crate::ui::settings_parts::{SettingsGroup, SettingsPage, SettingsRow, icon_tile};
use crate::ui::sidebar_popovers::pretty_path;
use crate::ui::tokens::{Ink, Text, Tone as _};

/// The connection form's fields.
const FIELD_WIDTH: f32 = 280.0;
/// The account select's value for Automatic: a colon is never in a GitHub
/// login, and a `Select` value cannot be empty.
const AUTOMATIC: &str = ":automatic";

impl BenCodeApp {
    pub(crate) fn render_settings_integrations(&self, cx: &Context<Self>) -> SettingsPage {
        let page = SettingsTab::Integrations.page();
        #[cfg(target_os = "macos")]
        let page = page.group(self.render_computer_use_settings(cx));
        let page = page.group(self.render_github_accounts(cx));
        let page = match self.render_github_projects(cx) {
            Some(group) => page.group(group),
            None => page,
        };
        let page = match &self.backlog.account {
            Some(account) => page
                .group(self.render_backlog_connection(account, cx))
                .group(self.render_backlog_projects(cx)),
            None => page.group(self.render_backlog_form(cx)),
        };
        let page = match &self.jira.account {
            Some(account) => page
                .group(self.render_jira_connection(account, cx))
                .group(self.render_jira_projects(cx)),
            None => page.group(self.render_jira_form(cx)),
        };
        page.group(self.render_inbox_translation(cx))
            .group(self.render_git_text(cx))
    }

    /// The model the Changes panel's ✨ and Create PR write on.
    fn render_git_text(&self, cx: &Context<Self>) -> SettingsGroup {
        SettingsGroup::new("Source control").row(
            SettingsRow::new("Commit and pull request model")
                .description(
                    "The model ✨ in Changes writes commit messages on, and Create PR its title \
                     and description: one turn on your own sign-in, from any installed agent. \
                     A small model answers in seconds.",
                )
                .control(self.render_git_text_model(cx)),
        )
    }

    /// The model Translate runs on, from any installed harness, and
    /// whether opening an item translates it.
    fn render_inbox_translation(&self, cx: &Context<Self>) -> SettingsGroup {
        let translations = &self.inbox(cx).translations;
        let language = translations.language.label();
        let always = Switch::new("inbox-translate-always", translations.always).on_change(
            app_callback_with(cx, |this, on, cx| {
                this.set_inbox_translate_always(on, cx);
                this.play_cue(crate::sounds::Cue::Switch);
            }),
        );
        SettingsGroup::new("Inbox")
            .row(
                SettingsRow::new("Translation model")
                    .description(
                        "The model an item's or a comment's Translate runs on, one turn on your \
                         own sign-in. A small model answers in seconds. Translations are kept, \
                         and shown again while the text is unchanged.",
                    )
                    .control(self.render_translate_model(cx)),
            )
            .row(
                SettingsRow::new(format!("Always translate into {language}"))
                    .description(format!(
                        "Opening an item whose title or description is not in {language} \
                         translates it: one turn on the model above for each item opened, unless \
                         a kept translation still matches. Comments stay on their own Translate. \
                         The item's Translate menu picks the language."
                    ))
                    .control(always),
            )
    }

    /// The accounts `gh` is signed in with.
    fn render_github_accounts(&self, cx: &Context<Self>) -> SettingsGroup {
        let fg = cx.theme().colors.fg;
        let group = SettingsGroup::new("GitHub accounts").description(
            "The accounts the GitHub CLI is signed in with. Add one with `gh auth login` in a \
             terminal; BenCode keeps no token of its own.",
        );
        match &self.github.accounts {
            None => group.note("Reading accounts…"),
            Some(Err(err)) => {
                group.row(SettingsRow::new("Could not read gh's accounts").error(err.clone()))
            }
            Some(Ok(accounts)) if accounts.is_empty() => {
                group.note("Not signed in. Run `gh auth login` in a terminal to connect GitHub.")
            }
            Some(Ok(accounts)) => group.rows(accounts.iter().map(|account| {
                let row = SettingsRow::new(account.login.clone()).leading(icon_tile(
                    Icon::new(IconName::User)
                        .size(IconSize::Sm)
                        .color(fg.ink(Ink::Secondary)),
                    fg,
                ));
                if account.active {
                    row.description("Projects on Automatic try this account first.")
                        .control(Badge::new("Active in gh").tone(Tone::Success).dot())
                } else {
                    row
                }
            })),
        }
    }

    /// Each rail project's account, once there are two to pick from.
    fn render_github_projects(&self, cx: &Context<Self>) -> Option<SettingsGroup> {
        let accounts = self
            .github
            .accounts
            .as_ref()?
            .as_ref()
            .ok()
            .filter(|accounts| accounts.len() > 1)?;
        let group = SettingsGroup::new("GitHub account by project").description(
            "The account a project's Inbox, pull requests, comments and merges run as. Automatic \
             uses the active account, or another one when the active one cannot see the repository.",
        );
        Some(
            group.rows(
                self.rail_order()
                    .into_iter()
                    .enumerate()
                    .map(|(ix, project)| {
                        let chosen = self.github.choices.get(&project).cloned();
                        let choices = std::iter::once(Choice::new(AUTOMATIC, "Automatic")).chain(
                            accounts
                                .iter()
                                .map(|a| Choice::new(a.login.clone(), a.login.clone())),
                        );
                        let picked = project.clone();
                        SettingsRow::new(self.rail_project_label(&project))
                            .description(pretty_path(&project))
                            .control(
                                Select::new(("github-project-account", ix), choices)
                                    .label("GitHub account")
                                    .size(ControlSize::Sm)
                                    .selected(chosen.unwrap_or_else(|| AUTOMATIC.to_string()))
                                    .on_change(on_value(cx, move |this, login, cx| {
                                        let login = Some(login)
                                            .filter(|l| *l != AUTOMATIC)
                                            .map(str::to_string);
                                        this.set_project_github_account(&picked, login, cx)
                                    })),
                            )
                    }),
            ),
        )
    }

    fn backlog_group(&self) -> SettingsGroup {
        SettingsGroup::new("Backlog")
            .description("Open issues of a Nulab Backlog space show in the Inbox, beside GitHub's.")
    }

    /// Not connected: the space, the key, Connect.
    fn render_backlog_form(&self, cx: &Context<Self>) -> SettingsGroup {
        let busy = self.backlog.busy || !self.backlog.loaded;
        let typed = !self.backlog_space_input.read(cx).text().trim().is_empty()
            && !self.backlog_key_input.read(cx).text().trim().is_empty();
        let field = |input: AnyElement| div().w(px(FIELD_WIDTH)).child(input);
        let connect = SettingsRow::new("Access");
        let connect = match self.backlog.error.clone() {
            Some(error) => connect.error(error),
            None => connect.description(
                "BenCode reads issues and comments, and posts the comments and status changes \
                 you make in the Inbox.",
            ),
        };
        self.backlog_group()
            .row(
                SettingsRow::new("Space")
                    .description(
                        "Your space's address, like yourspace.backlog.com or yourspace.backlog.jp",
                    )
                    .control(field(
                        Input::new(&self.backlog_space_input).into_any_element(),
                    )),
            )
            .row(
                SettingsRow::new("API key")
                    .description(
                        "From Backlog › Personal settings › API. Saved on this Mac, in a file only \
                         your account can read.",
                    )
                    .control(field(
                        PasswordInput::new(&self.backlog_key_input).into_any_element(),
                    )),
            )
            .row(
                connect.control(
                    Button::new("backlog-connect", "Connect")
                        .primary()
                        .loading_with(self.backlog.busy, crate::ui::spinner::loading_icon)
                        .disabled(busy || !typed)
                        .on_click(cx.listener(|this, _, _, cx| this.connect_backlog(cx))),
                ),
            )
    }

    /// Connected: who and where, and Disconnect.
    fn render_backlog_connection(
        &self,
        account: &BacklogAccount,
        cx: &Context<Self>,
    ) -> SettingsGroup {
        let who = if account.user_name.is_empty() {
            account.space.clone()
        } else {
            format!("{} · {}", account.user_name, account.space)
        };
        let row = SettingsRow::new("Connected");
        let row = match &self.backlog.error {
            Some(err) => row.error(format!("{who}\n{err}")),
            None => row.description(who),
        };
        self.backlog_group()
            .row(
                row.control(
                    Button::new("backlog-disconnect", "Disconnect")
                        .variant(ButtonVariant::Outline)
                        .size(ControlSize::Sm)
                        .disabled(self.backlog.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.backlog_disconnect_open = true;
                            cx.notify();
                        })),
                ),
            )
            .row(
                SettingsRow::new("Git & pull request tools")
                    .description(
                        "Offer Backlog's built-in Git repository and pull request tools to agents. \
                         Leave off if your repositories live on GitHub.",
                    )
                    .control(
                        Switch::new("backlog-mcp-git", self.backlog.mcp_git).on_change(
                            app_callback_with(cx, |this, on, cx| {
                                this.set_backlog_mcp_git(on, cx);
                                this.play_cue(crate::sounds::Cue::Switch);
                            }),
                        ),
                    ),
            )
    }

    /// The space's projects, each with a switch for the Inbox.
    fn render_backlog_projects(&self, cx: &Context<Self>) -> SettingsGroup {
        let group = SettingsGroup::new("Backlog projects")
            .description("Projects whose open issues the Inbox lists.");
        let projects = match &self.backlog.projects {
            None => return group.live_note("backlog-projects-status", "Loading projects…"),
            Some(Err(err)) => {
                return group.row(SettingsRow::new("Could not list projects").error(err.clone()));
            }
            Some(Ok(projects)) if projects.is_empty() => {
                return group.note("No projects in this space.");
            }
            Some(Ok(projects)) => projects,
        };
        group.rows(projects.iter().map(|project| {
            let shown = !self.backlog.hidden_projects.contains(&project.id);
            let id = project.id.clone();
            SettingsRow::new(project.name.clone())
                .aside(project.key.clone())
                .control(
                    Switch::new(
                        SharedString::from(format!("backlog-project-{}", project.id)),
                        shown,
                    )
                    .on_change(app_callback_with(cx, move |this, on, cx| {
                        this.set_backlog_project_shown(&id, on, cx);
                        this.play_cue(crate::sounds::Cue::Switch);
                    })),
                )
        }))
    }

    /// Disconnect's confirmation: the key is deleted.
    pub fn render_backlog_disconnect(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.backlog_disconnect_open {
            return None;
        }
        let space = self
            .backlog
            .account
            .as_ref()
            .map(|a| a.space.clone())
            .unwrap_or_default();
        let close = app_callback(cx, |this, cx| {
            this.backlog_disconnect_open = false;
            cx.notify();
        });
        let confirm = app_callback(cx, |this, cx| {
            this.backlog_disconnect_open = false;
            this.disconnect_backlog(cx);
        });
        let dialog = Dialog::new("backlog-disconnect-dialog", "Disconnect Backlog", close)
            .child(
                div()
                    .text_size(Text::Md.px())
                    .line_height(relative(1.5))
                    .text_color(cx.theme().colors.fg.ink(Ink::Muted))
                    .child(format!(
                        "Disconnect {space}? The saved API key is deleted and its issues leave the \
                         Inbox. Threads started from them stay."
                    )),
            )
            .action(|close| {
                Button::new("backlog-disconnect-cancel", "Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, window, cx| close(window, cx))
            })
            .action(move |_| {
                Button::new("backlog-disconnect-confirm", "Disconnect")
                    .variant(ButtonVariant::Danger)
                    .on_click(move |_, window, cx| confirm(window, cx))
            });
        Some(dialog.into_any_element())
    }

    fn jira_group(&self) -> SettingsGroup {
        SettingsGroup::new("Jira").description(
            "Open issues of a Jira Cloud site show in the Inbox, and agents reach Jira through \
             built-in MCP tools while connected.",
        )
    }

    /// Not connected: site, Atlassian email, API token, Connect + token link.
    fn render_jira_form(&self, cx: &Context<Self>) -> SettingsGroup {
        let busy = self.jira.busy || !self.jira.loaded;
        let typed = !self.jira_site_input.read(cx).text().trim().is_empty()
            && !self.jira_email_input.read(cx).text().trim().is_empty()
            && !self.jira_token_input.read(cx).text().trim().is_empty();
        let field = |input: AnyElement| div().w(px(FIELD_WIDTH)).child(input);
        let connect = SettingsRow::new("Access");
        let connect = match self.jira.error.clone() {
            Some(error) => connect.error(error),
            None => connect.description(
                "BenCode reads issues and comments, and posts the comments and status transitions \
                 you make in the Inbox.",
            ),
        };
        let actions = gpui::component::h_flex()
            .gap_2()
            .child(
                Button::new("jira-create-token", "Create API token")
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Sm)
                    .on_click(|_, _, cx| {
                        cx.open_url("https://id.atlassian.com/manage-profile/security/api-tokens")
                    }),
            )
            .child(
                Button::new("jira-connect", "Connect")
                    .primary()
                    .loading_with(self.jira.busy, crate::ui::spinner::loading_icon)
                    .disabled(busy || !typed)
                    .on_click(cx.listener(|this, _, _, cx| this.connect_jira(cx))),
            );
        self.jira_group()
            .row(
                SettingsRow::new("Jira site")
                    .description("Your site's address, like yourteam.atlassian.net")
                    .control(field(Input::new(&self.jira_site_input).into_any_element())),
            )
            .row(
                SettingsRow::new("Atlassian email")
                    .description("The email address of your Atlassian account")
                    .control(field(Input::new(&self.jira_email_input).into_any_element())),
            )
            .row(
                SettingsRow::new("API token")
                    .description(
                        "An API token without scopes from your Atlassian account security \
                         settings. Saved on this Mac, in a file only your account can read.",
                    )
                    .control(field(
                        PasswordInput::new(&self.jira_token_input).into_any_element(),
                    )),
            )
            .row(connect.control(actions))
    }

    /// Connected: who and where, and Disconnect.
    fn render_jira_connection(&self, account: &JiraAccount, cx: &Context<Self>) -> SettingsGroup {
        let who = if account.display_name.is_empty() {
            format!("{} · {}", account.email, account.site)
        } else {
            format!(
                "{} ({}) · {}",
                account.display_name, account.email, account.site
            )
        };
        let row = SettingsRow::new("Connected");
        let row = match &self.jira.error {
            Some(err) => row.error(format!("{who}\n{err}")),
            None => row.description(who),
        };
        self.jira_group().row(
            row.control(
                Button::new("jira-disconnect", "Disconnect")
                    .variant(ButtonVariant::Outline)
                    .size(ControlSize::Sm)
                    .disabled(self.jira.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jira_disconnect_open = true;
                        cx.notify();
                    })),
            ),
        )
    }

    /// The site's projects, each with a switch for the Inbox.
    fn render_jira_projects(&self, cx: &Context<Self>) -> SettingsGroup {
        let group = SettingsGroup::new("Jira projects")
            .description("Projects whose open issues the Inbox lists.")
            .row(
                SettingsRow::new("Refresh projects")
                    .description("Reload accessible projects from Jira.")
                    .control(
                        self.refresh_control(
                            "jira-projects-refresh",
                            None,
                            self.jira.projects_loading,
                            cx,
                        )
                        .button("Refresh", |this, _, _, cx| {
                            this.load_jira_projects(true, cx);
                        })
                        .variant(ButtonVariant::Outline),
                    ),
            );
        let projects = match &self.jira.projects {
            None => return group.live_note("jira-projects-status", "Loading projects…"),
            Some(Err(err)) => {
                return group.row(SettingsRow::new("Could not list projects").error(err.clone()));
            }
            Some(Ok(projects)) if projects.is_empty() => {
                return group.note("No projects found on this Jira site.");
            }
            Some(Ok(projects)) => projects,
        };
        group.rows(projects.iter().map(|project| {
            let shown = !self.jira.hidden_projects.contains(&project.id);
            let id = project.id.clone();
            SettingsRow::new(project.name.clone())
                .aside(project.key.clone())
                .control(
                    Switch::new(
                        SharedString::from(format!("jira-project-{}", project.id)),
                        shown,
                    )
                    .on_change(app_callback_with(cx, move |this, on, cx| {
                        this.set_jira_project_shown(&id, on, cx);
                        this.play_cue(crate::sounds::Cue::Switch);
                    })),
                )
        }))
    }

    /// Disconnect's confirmation: the token is deleted.
    pub fn render_jira_disconnect(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.jira_disconnect_open {
            return None;
        }
        let site = self
            .jira
            .account
            .as_ref()
            .map(|a| a.site.clone())
            .unwrap_or_default();
        let close = app_callback(cx, |this, cx| {
            this.jira_disconnect_open = false;
            cx.notify();
        });
        let confirm = app_callback(cx, |this, cx| {
            this.jira_disconnect_open = false;
            this.disconnect_jira(cx);
        });
        let dialog = Dialog::new("jira-disconnect-dialog", "Disconnect Jira", close)
            .child(
                div()
                    .text_size(Text::Md.px())
                    .line_height(relative(1.5))
                    .text_color(cx.theme().colors.fg.ink(Ink::Muted))
                    .child(format!(
                        "Disconnect {site}? The saved API token is deleted and its issues leave \
                         the Inbox. Threads started from them stay."
                    )),
            )
            .action(|close| {
                Button::new("jira-disconnect-cancel", "Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, window, cx| close(window, cx))
            })
            .action(move |_| {
                Button::new("jira-disconnect-confirm", "Disconnect")
                    .variant(ButtonVariant::Danger)
                    .on_click(move |_, window, cx| confirm(window, cx))
            });
        Some(dialog.into_any_element())
    }
}
