//! Applies `settings.json` at startup and writes it back, off the UI thread,
//! whenever a persisted preference changes.

use bencode_ui::theme::{Mode, Theme};
use gpui::{Context, WindowAppearance};

use crate::app::{BenCodeApp, PermissionMode};
use crate::harness::catalog;
use crate::settings::{self, AppSettings, PermissionPreference, ThemePreference};
use crate::ui::appearance::{
    self, AppearancePrefs, AppearanceTokens, ChatBackgroundPrefs, CollapsedRailMode, DiffPalette,
    ThemeTint, UserAccent,
};

impl From<PermissionPreference> for PermissionMode {
    fn from(pref: PermissionPreference) -> Self {
        match pref {
            PermissionPreference::Supervised => Self::Supervised,
            PermissionPreference::AutoAcceptEdits => Self::AutoAcceptEdits,
            PermissionPreference::Auto => Self::Auto,
            PermissionPreference::FullAccess => Self::FullAccess,
        }
    }
}

impl From<PermissionMode> for PermissionPreference {
    fn from(mode: PermissionMode) -> Self {
        match mode {
            PermissionMode::Supervised => Self::Supervised,
            PermissionMode::AutoAcceptEdits => Self::AutoAcceptEdits,
            PermissionMode::Auto => Self::Auto,
            PermissionMode::FullAccess => Self::FullAccess,
        }
    }
}

/// The palette for `pref`; `system_dark` is what the OS currently shows.
pub fn theme_mode(pref: ThemePreference, system_dark: bool) -> Mode {
    match pref {
        ThemePreference::Dark => Mode::Dark,
        ThemePreference::Light => Mode::Light,
        ThemePreference::System if system_dark => Mode::Dark,
        ThemePreference::System => Mode::Light,
    }
}

pub fn is_dark_appearance(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

const RECENT_MODELS_KEPT: usize = 6;

/// The Appearance choices in `saved`, each within its range (MonoCode's
/// `load*` functions).
pub fn appearance_prefs(saved: &AppSettings) -> AppearancePrefs {
    let defaults = AppearancePrefs::default();
    AppearancePrefs {
        tint: ThemeTint {
            hue: saved.theme_hue.unwrap_or(appearance::HUE_DEFAULT),
            saturation: saved
                .theme_saturation
                .unwrap_or(appearance::SATURATION_DEFAULT),
            dark_lightness: saved
                .theme_dark_lightness
                .unwrap_or(appearance::DARK_LIGHTNESS_DEFAULT),
        }
        .clamped(),
        accent_color: saved
            .accent_color
            .as_deref()
            .filter(|hex| appearance::parse_hex(hex).is_some())
            .map(str::to_lowercase),
        diff_palette: saved.diff_palette,
        show_excluded_files: saved.show_excluded_files,
        ui_scale: saved
            .ui_scale
            .map_or(defaults.ui_scale, appearance::normalize_ui_scale),
        chat_background: ChatBackgroundPrefs {
            path: saved
                .chat_background_path
                .clone()
                .filter(|path| !path.is_empty()),
            revision: saved.chat_background_revision,
            empty_opacity: saved.chat_background_empty_opacity.map_or(
                defaults.chat_background.empty_opacity,
                appearance::clamp_background_opacity,
            ),
            session_opacity: saved.chat_background_session_opacity.map_or(
                defaults.chat_background.session_opacity,
                appearance::clamp_background_opacity,
            ),
            scope: saved.chat_background_scope,
            effect: saved.new_thread_background_effect,
        },
        collapsed_rail: saved.collapsed_project_rail_mode,
    }
}

/// Where `settings.json` is in being written (`write_settings`).
#[derive(Default)]
pub struct SettingsWrite {
    in_flight: bool,
    /// The state changed again while a write was running.
    pending: bool,
}

impl BenCodeApp {
    /// Seeds app state from saved preferences; unknown model keys are ignored.
    pub fn apply_settings(&mut self, saved: AppSettings, cx: &mut gpui::App) {
        // Live catalogs arrive after startup, so any harness-prefixed key
        // is kept rather than only the built-in ones.
        if let Some(model) = saved
            .default_model
            .as_deref()
            .filter(|key| catalog::is_model_key(key))
        {
            self.selected_model = model.to_string();
        }
        self.permission_mode = saved.permission_mode.into();
        self.theme_preference = saved.theme;
        self.claude_hooks_disabled = saved.claude_hooks_disabled;
        self.composer_mascot_off = saved.composer_mascot_off;
        self.live_agents_off = saved.live_agents_off;
        self.collapse_tool_groups = saved.collapse_tool_groups;
        self.finished_work_unfolded = saved.finished_work_unfolded;
        self.resume_interrupted_auto = saved.resume_interrupted_auto;
        self.alerts.sounds = !saved.sounds_off;
        self.alerts.sounds_enabled_at = saved.sounds_enabled_at;
        self.alerts.notifications = saved.notifications;
        self.computer_use_enabled = saved.computer_use;
        self.sidebar_opacity = saved.sidebar_opacity.map_or(
            crate::ui::glass::OPACITY_DEFAULT,
            crate::ui::glass::clamp_opacity,
        );
        self.body_glass = !saved.body_glass_off;
        self.inbox_mut(cx, |inbox| {
            inbox.seen = saved.inbox_seen.clone();
            inbox.seen_seeded = saved.inbox_seen_seeded;
            inbox.repairs = saved.inbox_repairs.clone();
            inbox.translations.language = saved.inbox_translate_language;
            inbox.translations.model = saved.inbox_translate_model.clone();
            inbox.translations.always = saved.inbox_translate_always;
            inbox.list_prefs = saved.inbox_list.clone();
        });
        self.changes_ui.text_model = saved.git_text_model.clone();
        self.backlog.hidden_projects = saved.backlog_hidden_projects.clone();
        self.backlog.project_folders = saved.backlog_project_folders.clone();
        self.backlog.mcp_git = saved.backlog_mcp_git;
        self.jira.hidden_projects = saved.jira_hidden_projects.clone();
        self.jira.project_folders = saved.jira_project_folders.clone();
        self.github.choices = saved.github_accounts.clone();
        crate::github_accounts::set_choices(self.github.choices.clone());
        self.changes_ui.tree = saved.changes_tree;
        self.diff_split = saved.diff_split;
        self.file_pane_left = saved.file_pane_left;
        self.inspector_open = saved.inspector_open;
        self.inspector_mode = saved.inspector_mode;
        self.inspector_width = crate::ui::inspector::saved_width(saved.inspector_width);
        self.editor.default_view_mode = if saved.file_source_view {
            crate::ui::editor_pane::FileViewMode::Source
        } else {
            crate::ui::editor_pane::FileViewMode::Preview
        };
        self.terminals_mut(cx, |docks| {
            docks.layouts = saved.terminal_docks.clone();
            docks.saved = saved.terminal_sessions.clone();
        });
        if let Some(width) = saved.inbox_list_width {
            self.inbox_mut(cx, |inbox| inbox.list_width = width);
        }
        self.bots.overview.width =
            saved
                .bot_overview_width
                .map_or(crate::app::bot_overview::DEFAULT_WIDTH, |w| {
                    w.clamp(
                        crate::app::bot_overview::MIN_WIDTH,
                        crate::app::bot_overview::MAX_WIDTH,
                    )
                });
        self.favorite_models = saved.favorite_models.clone();
        self.recent_models = saved.recent_models.clone();
        self.last_model_settings = saved.last_model_settings.clone();
        self.session_folders = saved.session_folders.clone();
        self.sessions_ui.filters = saved.session_sidebar_filters.clone();
        self.sessions_ui.pinned_collapsed = saved.pinned_sessions_collapsed.clone();
        self.sessions_ui.reminders_collapsed = saved.reminder_sessions_collapsed.clone();
        self.appearance = appearance_prefs(&saved);
        crate::ui::scale::set_ui_scale(self.appearance.ui_scale);
        self.settings = saved;
    }

    fn current_settings(&self, cx: &gpui::App) -> AppSettings {
        AppSettings {
            theme: self.theme_preference,
            default_model: Some(self.selected_model.clone()),
            permission_mode: self.permission_mode.into(),
            claude_hooks_disabled: self.claude_hooks_disabled,
            composer_mascot_off: self.composer_mascot_off,
            live_agents_off: self.live_agents_off,
            collapse_tool_groups: self.collapse_tool_groups,
            finished_work_unfolded: self.finished_work_unfolded,
            resume_interrupted_auto: self.resume_interrupted_auto,
            sounds_off: !self.alerts.sounds,
            sounds_enabled_at: self.alerts.sounds_enabled_at,
            notifications: self.alerts.notifications,
            computer_use: self.computer_use_enabled,
            sidebar_opacity: Some(self.sidebar_opacity)
                .filter(|o| (o - crate::ui::glass::OPACITY_DEFAULT).abs() > f32::EPSILON),
            body_glass_off: !self.body_glass,
            inbox_seen: self.inbox(cx).seen.clone(),
            inbox_seen_seeded: self.inbox(cx).seen_seeded,
            inbox_repairs: self.inbox(cx).repairs.clone(),
            inbox_translate_language: self.inbox(cx).translations.language,
            inbox_translate_model: self.inbox(cx).translations.model.clone(),
            inbox_translate_always: self.inbox(cx).translations.always,
            git_text_model: self.changes_ui.text_model.clone(),
            inbox_list: self.inbox(cx).list_prefs.clone(),
            backlog_hidden_projects: self.backlog.hidden_projects.clone(),
            backlog_project_folders: self.backlog.project_folders.clone(),
            backlog_mcp_git: self.backlog.mcp_git,
            jira_hidden_projects: self.jira.hidden_projects.clone(),
            jira_project_folders: self.jira.project_folders.clone(),
            github_accounts: self.github.choices.clone(),
            changes_tree: self.changes_ui.tree,
            diff_split: self.diff_split,
            file_pane_left: self.file_pane_left,
            inspector_open: self.inspector_open,
            inspector_mode: self.inspector_mode,
            inspector_width: Some(self.inspector_width)
                .filter(|width| *width != crate::ui::inspector::INSPECTOR_DEFAULT_WIDTH),
            file_source_view: self.editor.default_view_mode
                == crate::ui::editor_pane::FileViewMode::Source,
            theme_hue: Some(self.appearance.tint.hue).filter(|v| *v != appearance::HUE_DEFAULT),
            theme_saturation: Some(self.appearance.tint.saturation)
                .filter(|v| *v != appearance::SATURATION_DEFAULT),
            theme_dark_lightness: Some(self.appearance.tint.dark_lightness)
                .filter(|v| *v != appearance::DARK_LIGHTNESS_DEFAULT),
            accent_color: self.appearance.accent_color.clone(),
            diff_palette: self.appearance.diff_palette,
            show_excluded_files: self.appearance.show_excluded_files,
            ui_scale: Some(self.appearance.ui_scale).filter(|v| *v != appearance::UI_SCALE_DEFAULT),
            chat_background_path: self.appearance.chat_background.path.clone(),
            chat_background_revision: self.appearance.chat_background.revision,
            chat_background_empty_opacity: Some(self.appearance.chat_background.empty_opacity)
                .filter(|v| *v != appearance::CHAT_BACKGROUND_OPACITY_DEFAULT),
            chat_background_session_opacity: Some(self.appearance.chat_background.session_opacity)
                .filter(|v| *v != appearance::CHAT_BACKGROUND_OPACITY_DEFAULT),
            chat_background_scope: self.appearance.chat_background.scope,
            new_thread_background_effect: self.appearance.chat_background.effect,
            collapsed_project_rail_mode: self.appearance.collapsed_rail,
            terminal_docks: self.terminals(cx).layouts.clone(),
            terminal_sessions: self.saved_terminals(cx),
            inbox_list_width: Some(self.inbox(cx).list_width)
                .filter(|w| *w != crate::ui::inbox_view::DEFAULT_LIST_WIDTH),
            favorite_models: self.favorite_models.clone(),
            recent_models: self.recent_models.clone(),
            last_model_settings: self.last_model_settings.clone(),
            session_folders: self.session_folders.clone(),
            session_sidebar_filters: self.sessions_ui.filters.clone(),
            pinned_sessions_collapsed: self.sessions_ui.pinned_collapsed.clone(),
            reminder_sessions_collapsed: self.sessions_ui.reminders_collapsed.clone(),
            pinned_projects: self.settings.pinned_projects.clone(),
            pinned_tabs: (self.tabs.tabs().iter())
                .filter(|tab| tab.pinned)
                .map(|tab| tab.focused.clone())
                .collect(),
            default_editor: self.settings.default_editor.clone(),
            delete_cli_sessions: self.settings.delete_cli_sessions,
            archive_threads_after_days: self.settings.archive_threads_after_days,
            provider_accounts: self.settings.provider_accounts.clone(),
            provider_account_selections: self.settings.provider_account_selections.clone(),
            bots: self.settings.bots.clone(),
            bot_rooms: self.settings.bot_rooms.clone(),
            bot_float_size: self.settings.bot_float_size,
            bots_off: self.settings.bots_off,
            rail_bots_pinned: self.settings.rail_bots_pinned,
            navigator_bots_expanded: self.settings.navigator_bots_expanded,
            bot_menu_bar_off: self.settings.bot_menu_bar_off,
            open_bot: self.settings.open_bot.clone(),
            summon_key: self.settings.summon_key.clone(),
            bot_overview_width: Some(self.bots.overview.width)
                .filter(|w| *w != crate::app::bot_overview::DEFAULT_WIDTH),
            remote_machines: self.settings.remote_machines.clone(),
            automations_paused_until: self.settings.automations_paused_until,
            automations_seen_at: self.settings.automations_seen_at,
            rail: self.settings.rail.clone(),
            extra: self.settings.extra.clone(),
        }
    }

    /// Persists preferences if they differ from what was last saved.
    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        let next = self.current_settings(cx);
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
    }

    /// MonoCode `savePinnedProjects`.
    pub fn set_pinned_projects(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.pinned_projects = paths;
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        cx.notify();
    }

    /// Settings › General › External editors: where files and workspaces open.
    pub fn set_default_editor(&mut self, editor_id: &str, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.default_editor = Some(editor_id.to_string());
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        cx.notify();
    }

    /// Saves a change to the account profiles and each project's choice.
    pub fn update_provider_accounts(
        &mut self,
        update: impl FnOnce(
            &mut crate::harness::accounts::StoredAccounts,
            &mut crate::harness::accounts::StoredSelections,
        ),
        cx: &mut Context<Self>,
    ) {
        let mut next = self.current_settings(cx);
        update(
            &mut next.provider_accounts,
            &mut next.provider_account_selections,
        );
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        cx.notify();
    }

    /// Saves a change to the Bot roster.
    pub fn update_bots(
        &mut self,
        update: impl FnOnce(&mut Vec<crate::bots::Bot>),
        cx: &mut Context<Self>,
    ) {
        let mut next = self.current_settings(cx);
        update(&mut next.bots);
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        self.sync_bot_menu_bar(cx);
        cx.notify();
    }

    /// Updates `settings.bot_rooms` and persists `settings.json` when changed.
    pub fn update_bot_rooms(
        &mut self,
        update: impl FnOnce(&mut Vec<crate::bots::rooms::BotRoom>),
        cx: &mut Context<Self>,
    ) {
        let mut next = self.current_settings(cx);
        update(&mut next.bot_rooms);
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        cx.notify();
    }

    /// MonoCode `saveOpenMono`: the Bot in view, opened again at launch.
    pub(crate) fn save_open_bot(&mut self, cx: &mut Context<Self>) {
        let open = self.bots.view.clone();
        if self.settings.open_bot == open {
            return;
        }
        let mut next = self.current_settings(cx);
        next.open_bot = open;
        self.write_settings(next, cx);
    }

    /// MonoCode `saveMonosEnabled`: Bots shown on the rail, or hidden
    /// (closing the one in view).
    pub fn set_bots_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.close_bot_view(cx);
        }
        let mut next = self.current_settings(cx);
        next.bots_off = !on;
        if next != self.settings {
            self.write_settings(next, cx);
        }
        self.sync_bot_menu_bar(cx);
        // No bots, no shortcut summoning one.
        self.register_summon_key();
        cx.notify();
    }

    /// The navigator's Bots as rows, or as faces in their header.
    pub fn toggle_navigator_bots(&mut self, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.navigator_bots_expanded = !next.navigator_bots_expanded;
        self.write_settings(next, cx);
        cx.notify();
    }

    /// MonoCode `saveRailMonosPinned`.
    pub fn set_rail_bots_pinned(&mut self, on: bool, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.rail_bots_pinned = on;
        if next != self.settings {
            self.write_settings(next, cx);
        }
        cx.notify();
    }

    /// Settings › Bots › Menu bar icon.
    pub fn set_bot_menu_bar(&mut self, on: bool, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.bot_menu_bar_off = !on;
        if next != self.settings {
            self.write_settings(next, cx);
        }
        self.sync_bot_menu_bar(cx);
        cx.notify();
    }

    /// Settings › Bots' summon shortcut: a shortcut's id
    /// (`app/summon.rs`), or `SUMMON_OFF`.
    pub fn set_summon_key(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        let default = crate::app::summon::SUMMON_KEYS[0].id;
        next.summon_key = (id != default).then(|| id.to_string());
        if next != self.settings {
            self.write_settings(next, cx);
        }
        self.register_summon_key();
        cx.notify();
    }

    /// Automations › Pause all: every due run is skipped until `until`
    /// (epoch ms); `None` resumes them.
    pub fn set_automations_paused_until(&mut self, until: Option<i64>, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.automations_paused_until = until;
        if next != self.settings {
            self.write_settings(next, cx);
        }
        cx.notify();
    }

    /// The Automations overview was looked at, at `at` (epoch ms).
    pub fn set_automations_seen_at(&mut self, at: i64, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.automations_seen_at = Some(at);
        if next != self.settings {
            self.write_settings(next, cx);
        }
    }

    /// Saves the size the floating Bot chat was left at.
    pub fn set_bot_float_size(&mut self, size: [f32; 2], cx: &mut Context<Self>) {
        if self.settings.bot_float_size == Some(size) {
            return;
        }
        let mut next = self.current_settings(cx);
        next.bot_float_size = Some(size);
        self.write_settings(next, cx);
    }

    /// Saves the rail's state as `update` returns it from the current one
    /// (MonoCode writes each of these to storage as it changes).
    pub fn update_rail_prefs(
        &mut self,
        update: impl FnOnce(&crate::ui::rail::model::RailPrefs) -> crate::ui::rail::model::RailPrefs,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.current_settings(cx);
        next.rail = update(&next.rail);
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        cx.notify();
    }

    /// One write at a time, the latest state last: a slider drag saves on
    /// every step, and two writes racing on the temp file could leave an
    /// older or a torn `settings.json`.
    fn write_settings(&mut self, next: AppSettings, cx: &mut Context<Self>) {
        self.settings = next;
        if self.settings_write.in_flight {
            self.settings_write.pending = true;
            return;
        }
        self.start_settings_write(cx);
    }

    fn start_settings_write(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = settings::settings_dir() else {
            return;
        };
        self.settings_write.in_flight = true;
        let next = self.settings.clone();
        let task = cx.background_executor().spawn(async move {
            if let Err(err) = settings::save_to(&dir, &next) {
                log::error!("failed to save settings: {err:#}");
            }
        });
        cx.spawn(async move |this, cx| {
            task.await;
            let landed = this.update(cx, |this, cx| {
                this.settings_write.in_flight = false;
                if std::mem::take(&mut this.settings_write.pending) {
                    this.start_settings_write(cx);
                }
            });
            if let Err(err) = landed {
                log::debug!("settings saved after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// MonoCode `toggleFavorite`: stars or unstars a model.
    pub fn toggle_favorite_model(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.favorite_models.iter().position(|k| k == key) {
            self.favorite_models.remove(ix);
        } else {
            self.favorite_models.push(key.to_string());
        }
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode `saveLastModelSettings`: `fill` only adds settings not
    /// remembered yet; otherwise `settings` win.
    pub fn save_last_model_settings(
        &mut self,
        settings: &serde_json::Map<String, serde_json::Value>,
        fill: bool,
        cx: &mut Context<Self>,
    ) {
        for (id, value) in settings {
            if !value.is_string() || (fill && self.last_model_settings.contains_key(id)) {
                continue;
            }
            self.last_model_settings.insert(id.clone(), value.clone());
        }
        self.save_settings(cx);
    }

    /// MonoCode `preferredModelSettings`: the model's defaults, then
    /// `current`, then the last settings chosen, as far as the model takes them.
    pub fn preferred_model_settings(
        &self,
        key: &str,
        current: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut wanted = current.cloned().unwrap_or_default();
        wanted.extend(self.last_model_settings.clone());
        catalog::merge_settings(key, Some(&wanted))
    }

    /// MonoCode `recordRecentModelChoice`: newest first, a few kept.
    pub fn record_recent_model(&mut self, key: &str, cx: &mut Context<Self>) {
        self.recent_models.retain(|k| k != key);
        self.recent_models.insert(0, key.to_string());
        self.recent_models.truncate(RECENT_MODELS_KEPT);
        self.save_settings(cx);
    }

    /// Sets the focused thread's access mode and remembers it for new
    /// threads. Applies from the next turn, as in MonoCode.
    pub fn set_permission_mode(&mut self, mode: PermissionMode, cx: &mut Context<Self>) {
        self.permission_mode = mode;
        if let Some(id) = self.selected_session_id.clone()
            && let Some(session) = self.sessions.iter_mut().find(|s| s.id == id)
        {
            session.runtime_mode = Some(mode.id().to_string());
            self.persist_session(&id);
        }
        self.save_settings(cx);
        cx.notify();
    }

    /// Access mode of a thread: its stored mode, else the default for new
    /// threads.
    pub fn session_permission_mode(
        &self,
        session: Option<&crate::db::SessionRow>,
    ) -> PermissionMode {
        session
            .and_then(|s| s.runtime_mode.as_deref())
            .and_then(PermissionMode::from_id)
            .unwrap_or(self.permission_mode)
    }

    /// Light, Dark or System (MonoCode Appearance › Theme).
    pub fn set_theme_preference(&mut self, pref: ThemePreference, cx: &mut Context<Self>) {
        self.theme_preference = pref;
        let system_dark = is_dark_appearance(cx.window_appearance());
        Theme::set_mode(theme_mode(pref, system_dark), cx);
        self.save_settings(cx);
        cx.notify();
    }

    /// Re-applies the palette when the OS appearance changes under System.
    pub fn on_system_appearance_changed(
        &mut self,
        appearance: WindowAppearance,
        cx: &mut Context<Self>,
    ) {
        if self.theme_preference == ThemePreference::System {
            Theme::set_mode(
                theme_mode(ThemePreference::System, is_dark_appearance(appearance)),
                cx,
            );
            cx.notify();
        }
    }

    /// MonoCode Appearance › "Composer mascot"; a running ember leaves.
    pub fn set_composer_mascot(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.composer_mascot_off = !enabled;
        self.save_settings(cx);
        cx.notify();
    }

    /// Settings › "Agents section" (MonoCode's "Working agents").
    pub fn set_live_agents(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.live_agents_off = !enabled;
        self.save_settings(cx);
        cx.notify();
    }

    /// Settings › Chat › "Collapse tool groups" (MonoCode's): a group the
    /// reader opened or closed keeps that.
    pub fn set_collapse_tool_groups(&mut self, on: bool, cx: &mut Context<Self>) {
        self.collapse_tool_groups = on;
        self.transcript_ui.reflow += 1;
        self.save_settings(cx);
        cx.notify();
    }

    /// Settings › Chat › "Fold finished work" (MonoCode's).
    pub fn set_fold_finished_work(&mut self, on: bool, cx: &mut Context<Self>) {
        self.finished_work_unfolded = !on;
        self.save_settings(cx);
        cx.notify();
    }

    /// The delete dialog's "Also delete the CLI's session".
    pub fn set_delete_cli_sessions(&mut self, on: bool, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.delete_cli_sessions = on;
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        cx.notify();
    }

    /// Settings › General › "Archive old threads": `None` archives none.
    pub fn set_archive_threads_after_days(&mut self, days: Option<u32>, cx: &mut Context<Self>) {
        let mut next = self.current_settings(cx);
        next.archive_threads_after_days = days;
        if next == self.settings {
            return;
        }
        self.write_settings(next, cx);
        // Turned on or shortened: sweep now rather than in a few hours.
        self.sweep_old_threads(cx);
        cx.notify();
    }

    /// Settings › General › "Resume interrupted chats".
    pub fn set_resume_interrupted_auto(&mut self, on: bool, cx: &mut Context<Self>) {
        self.resume_interrupted_auto = on;
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode Appearance › Translucency › "Sidebar opacity".
    pub fn set_sidebar_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        self.sidebar_opacity = crate::ui::glass::clamp_opacity(opacity);
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode `onTint` / `onDarkLightness`: rebuilds the palettes.
    pub fn set_theme_tint(&mut self, tint: ThemeTint, cx: &mut Context<Self>) {
        let tint = tint.clamped();
        if tint == self.appearance.tint {
            return;
        }
        self.appearance.tint = tint;
        self.apply_palettes(cx);
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode `onAccentColor`: `None` is Default.
    pub fn set_accent_color(&mut self, color: Option<String>, cx: &mut Context<Self>) {
        let color = color
            .filter(|hex| appearance::parse_hex(hex).is_some())
            .map(|hex| hex.to_lowercase());
        self.appearance.accent_color = color;
        self.apply_palettes(cx);
        self.apply_appearance_tokens(cx);
    }

    /// Rebuilds the palettes from the colours shown, at once (a slider
    /// drag must not cross-fade on every step).
    fn apply_palettes(&mut self, cx: &mut Context<Self>) {
        let (tint, accent) = self.shown_colors();
        crate::ui::theme::set_palettes(&tint, accent.as_deref().and_then(UserAccent::parse), cx);
        self.shown_colors = Some((tint, accent));
    }

    /// The colours the window shows: the current project's own (MonoCode
    /// GPUI `ProjectTheme`), else Appearance's.
    pub(crate) fn shown_colors(&self) -> (ThemeTint, Option<String>) {
        match self.settings.rail.theme(&self.current_cwd) {
            Some(theme) => (theme.tint(), theme.accent_color.clone()),
            None => (self.appearance.tint, self.appearance.accent_color.clone()),
        }
    }

    /// What views read beyond the palette, with the shown accent.
    fn shown_tokens(&self) -> AppearanceTokens {
        AppearanceTokens {
            user_accent: self.shown_colors().1.as_deref().and_then(UserAccent::parse),
            ..self.appearance.tokens()
        }
    }

    /// After the current project changed: its colours (or Appearance's),
    /// unless they are those shown already. At once: a fade repaints every
    /// region afresh each of its frames (no view cache holds over a palette
    /// change), the longest thread included, where one switch repaints once.
    pub(crate) fn follow_project_colors(&mut self, cx: &mut Context<Self>) {
        if self.shown_colors.as_ref() == Some(&self.shown_colors()) {
            return;
        }
        self.apply_palettes(cx);
        AppearanceTokens::set(self.shown_tokens(), cx);
    }

    /// The project menu's Theme colors: `None` gives `path` Appearance's
    /// colours back. The open project shows each change at once.
    pub fn set_project_theme(
        &mut self,
        path: &str,
        theme: Option<crate::ui::rail::model::ProjectTheme>,
        cx: &mut Context<Self>,
    ) {
        self.update_rail_prefs(|prefs| prefs.with_theme(path, theme), cx);
        if crate::app::same_project_path(path, &self.current_cwd) {
            self.apply_palettes(cx);
            AppearanceTokens::set(self.shown_tokens(), cx);
        }
        cx.notify();
    }

    /// MonoCode `onDiffPalette`.
    pub fn set_diff_palette(&mut self, palette: DiffPalette, cx: &mut Context<Self>) {
        self.appearance.diff_palette = palette;
        self.apply_appearance_tokens(cx);
    }

    /// Reviews side by side (else unified), in every open review.
    pub fn set_diff_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.diff_split = split;
        for doc in self.diff_docs.values_mut() {
            doc.set_split(split, cx);
        }
        self.forget_diff_selection(None, cx);
        self.save_settings(cx);
        cx.notify();
    }

    fn apply_appearance_tokens(&mut self, cx: &mut Context<Self>) {
        AppearanceTokens::set(self.shown_tokens(), cx);
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode `onShowExcludedFiles`.
    pub fn set_show_excluded_files(&mut self, on: bool, cx: &mut Context<Self>) {
        self.appearance.show_excluded_files = on;
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode `onCollapsedProjectRailMode`.
    pub fn set_collapsed_rail_mode(&mut self, mode: CollapsedRailMode, cx: &mut Context<Self>) {
        self.appearance.collapsed_rail = mode;
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode `onUiScale` (and ⌘= / ⌘- / ⌘0): the window's rem follows
    /// on the next frame (`apply_ui_scale`).
    pub fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let scale = appearance::normalize_ui_scale(scale);
        if scale == self.appearance.ui_scale {
            return;
        }
        self.appearance.ui_scale = scale;
        crate::ui::scale::set_ui_scale(scale);
        // Rows were measured at the old scale.
        for view in self.transcripts.values() {
            view.list.remeasure();
        }
        for doc in self.diff_docs.values() {
            doc.remeasure();
        }
        self.notes.list.remeasure();
        self.automations.list.remeasure();
        self.save_settings(cx);
        cx.refresh_windows();
        cx.notify();
    }

    /// MonoCode `zoomInUiScale` / `zoomOutUiScale`: one step either way.
    pub fn step_ui_scale(&mut self, steps: f32, cx: &mut Context<Self>) {
        self.set_ui_scale(
            self.appearance.ui_scale + steps * appearance::UI_SCALE_STEP,
            cx,
        );
    }

    /// Sizes the window's rem for the interface scale, for bencode-ui's components
    /// (the views' own lengths go through `ui::scale::px`).
    pub fn apply_ui_scale(&self, window: &mut gpui::Window) {
        let rem = crate::ui::scale::px(appearance::REM);
        if window.rem_size() != rem {
            window.set_rem_size(rem);
        }
    }

    /// MonoCode `restoreDefaults`: every Appearance choice BenCode has.
    pub fn restore_appearance_defaults(&mut self, cx: &mut Context<Self>) {
        self.set_theme_preference(ThemePreference::default(), cx);
        self.set_sidebar_opacity(crate::ui::glass::OPACITY_DEFAULT, cx);
        self.set_body_glass(true, cx);
        if self.appearance.chat_background.path.is_some() {
            self.clear_chat_background(cx);
        }
        let mut defaults = AppearancePrefs::default();
        // Not a choice: it tells one saved image from the next.
        defaults.chat_background.revision = self.appearance.chat_background.revision;
        self.set_theme_tint(defaults.tint, cx);
        self.set_ui_scale(defaults.ui_scale, cx);
        self.appearance = defaults;
        // The accent went back to Default too.
        self.apply_palettes(cx);
        self.apply_appearance_tokens(cx);
    }

    /// Moves the file pane to the other side of the chat; each keeps its width.
    pub fn swap_file_pane_side(&mut self, cx: &mut Context<Self>) {
        self.file_pane_left = !self.file_pane_left;
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode Appearance › Translucency › "Main pane glass".
    pub fn set_body_glass(&mut self, on: bool, cx: &mut Context<Self>) {
        self.body_glass = on;
        self.save_settings(cx);
        cx.notify();
    }

    /// MonoCode Advanced › "Claude Code hooks"; applies from the next turn.
    pub fn set_claude_hooks(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.claude_hooks_disabled = !enabled;
        self.save_settings(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_modes_round_trip_through_preferences() {
        for mode in PermissionMode::ALL {
            let pref: PermissionPreference = mode.into();
            assert_eq!(PermissionMode::from(pref), mode);
        }
        assert_eq!(theme_mode(ThemePreference::Light, true), Mode::Light);
        assert_eq!(theme_mode(ThemePreference::System, true), Mode::Dark);
        assert_eq!(theme_mode(ThemePreference::System, false), Mode::Light);
    }
}
