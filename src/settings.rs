//! BenCode's own preferences (MonoCode keeps these in webview storage, not in
//! its SQLite DB). Stored as JSON under `~/Library/Application Support/BenCode`.
//! Unknown keys round-trip, so newer builds' settings survive older ones.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const FILE_NAME: &str = "settings.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    /// Follow the OS appearance (MonoCode "System").
    System,
}

/// Access mode for new threads, in MonoCode's `RuntimeMode` ids. Older
/// BenCode files said `confirm` / `read-only`; both now mean Supervised.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionPreference {
    #[default]
    #[serde(alias = "confirm", alias = "read-only")]
    Supervised,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub theme: ThemePreference,
    /// Model key in `harness:model` form; `None` picks the first installed harness.
    pub default_model: Option<String>,
    pub permission_mode: PermissionPreference,
    /// MonoCode "Claude Code hooks" switched off: Claude runs with
    /// `disableAllHooks`. Hooks are on by default.
    pub claude_hooks_disabled: bool,
    /// MonoCode `monocode.composerRunner` switched off: no figure runs on
    /// the composer during a turn. On by default.
    pub composer_mascot_off: bool,
    /// MonoCode `monocode.liveAgentsEnabled` switched off: no Working
    /// agents card. On by default.
    pub live_agents_off: bool,
    /// MonoCode "Collapse tool groups": tool groups stay closed, even while
    /// they run, until clicked open. Off by default.
    pub collapse_tool_groups: bool,
    /// MonoCode "Fold finished work" switched off: a finished reply keeps
    /// its text and tool groups inline instead of under "worked for". Off
    /// by default: work folds.
    pub finished_work_unfolded: bool,
    /// Resume the turns a quit, restart or crash cut off at launch, without
    /// asking. Off by default: BenCode asks.
    pub resume_interrupted_auto: bool,
    /// Deleting a thread also deletes the CLI's own session, so it cannot
    /// be resumed outside BenCode. The delete dialog's last choice.
    pub delete_cli_sessions: bool,
    /// Settings › General › "Archive old threads": a thread with no new
    /// message for this many days is archived (`app/thread_sweep.rs`).
    /// `None`, the default, archives nothing. BenCode's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_threads_after_days: Option<u32>,
    /// MonoCode `monocode.sounds` switched off. On by default.
    pub sounds_off: bool,
    /// MonoCode `monocode.soundsEnabledAt`: when sounds were last turned on.
    pub sounds_enabled_at: Option<i64>,
    /// MonoCode `monocode.notifications`. Off until the user opts in.
    pub notifications: bool,
    /// Let a local agent request desktop access for its current turn.
    pub computer_use: bool,
    /// MonoCode `monocode.sidebarOpacity` (0.15–1); `None` is the default.
    pub sidebar_opacity: Option<f32>,
    /// MonoCode `monocode.bodyGlass` switched off. On by default.
    pub body_glass_off: bool,
    /// MonoCode `monocode.inboxSeen`: each Inbox item's `updatedAt` (ms)
    /// when last read, and whether the first list was taken as read.
    pub inbox_seen: std::collections::BTreeMap<String, i64>,
    pub inbox_seen_seeded: bool,
    /// The Inbox list column's width; `None` is the default.
    pub inbox_list_width: Option<f32>,
    /// The Inbox list's grouping, sort and folded groups.
    pub inbox_list: crate::ui::inbox_view::ListPrefs,
    /// CI repairs sent from the Inbox, oldest first.
    pub inbox_repairs: Vec<crate::ui::inbox_view::Repair>,
    /// The language an Inbox comment's Translate uses (the last picked)
    /// and the model translations run on.
    pub inbox_translate_language: crate::work_items::translate::Language,
    /// `harness:model`; `None` is `translate::DEFAULT_MODEL`.
    pub inbox_translate_model: Option<String>,
    /// Opening an Inbox item translates it into that language (a turn
    /// each). Off until the user opts in.
    pub inbox_translate_always: bool,
    /// The model commit messages and pull request text are written on,
    /// `harness:model`; `None` is `git::text::DEFAULT_MODEL`.
    pub git_text_model: Option<String>,
    /// Backlog project ids left out of the Inbox.
    pub backlog_hidden_projects: Vec<String>,
    /// The folder "Send to agent" starts in, by Backlog project key.
    pub backlog_project_folders: std::collections::BTreeMap<String, String>,
    /// Also expose Backlog's built-in Git/PR MCP tools (off by default to keep
    /// the combined MCP schemas under Antigravity's eager tool budget).
    pub backlog_mcp_git: bool,
    /// Jira project ids left out of the Inbox.
    pub jira_hidden_projects: Vec<String>,
    /// The folder "Send to agent" starts in, by Jira project key.
    pub jira_project_folders: std::collections::BTreeMap<String, String>,
    /// The `gh` account a project's GitHub commands run as, by project
    /// folder; a project left out is on Automatic.
    pub github_accounts: std::collections::BTreeMap<String, String>,
    /// MonoCode `monocode.themeHue` / `themeSaturation` /
    /// `themeDarkLightness`; `None` is the default.
    pub theme_hue: Option<f32>,
    pub theme_saturation: Option<f32>,
    pub theme_dark_lightness: Option<f32>,
    /// MonoCode `monocode.accentColor`: `#rrggbb`; `None` is Default.
    pub accent_color: Option<String>,
    /// MonoCode `monocode.diffPalette`.
    pub diff_palette: crate::ui::appearance::DiffPalette,
    /// MonoCode `monocode.showExcludedFiles`.
    pub show_excluded_files: bool,
    /// MonoCode `monocode.uiScale` (0.5–2); `None` is 100%.
    pub ui_scale: Option<f32>,
    /// MonoCode `monocode.chatBackgroundPath`: BenCode's saved copy of the
    /// image (under its own `backgrounds` folder), and how often it changed.
    pub chat_background_path: Option<String>,
    pub chat_background_revision: u64,
    /// MonoCode `monocode.chatBackgroundEmptyOpacity` / `SessionOpacity`
    /// (0.05–0.65); `None` is the default.
    pub chat_background_empty_opacity: Option<f32>,
    pub chat_background_session_opacity: Option<f32>,
    /// MonoCode `monocode.chatBackgroundScope`.
    pub chat_background_scope: crate::ui::appearance::ChatBackgroundScope,
    /// MonoCode `monocode.newThreadBackgroundEffect`.
    pub new_thread_background_effect: crate::ui::appearance::BackgroundEffect,
    /// MonoCode `monocode.collapsedProjectRailMode`.
    pub collapsed_project_rail_mode: crate::ui::appearance::CollapsedRailMode,
    /// MonoCode `monocode.changesView`: the Changes panel as a tree.
    pub changes_tree: bool,
    /// Reviews show the old file beside the new one. BenCode's own
    /// (MonoCode's `monocode.diffViewer` picks its editor diff instead).
    pub diff_split: bool,
    /// MonoCode `monocode.fileViewMode`: markdown files open as source.
    pub file_source_view: bool,
    /// The file pane sits left of the chat instead of right.
    pub file_pane_left: bool,
    /// The inspector, Changes or the Explorer at the workspace's right, is
    /// shown (BenCode's own).
    pub inspector_open: bool,
    pub inspector_mode: crate::app::InspectorMode,
    /// The inspector's width; `None` is the default.
    pub inspector_width: Option<f32>,
    /// MonoCode `monocode.favoriteModels`: starred model keys.
    pub favorite_models: Vec<String>,
    /// MonoCode recent model choices, newest first (⌘. menu).
    pub recent_models: Vec<String>,
    /// MonoCode `monocode.lastModelSettings`: the last effort / fast / …
    /// chosen, carried to new threads and other models that accept them.
    pub last_model_settings: Map<String, Value>,
    /// MonoCode `monocode.sessionFolders`: each project's sidebar folders.
    pub session_folders:
        std::collections::BTreeMap<String, Vec<crate::app::session_folders::SessionFolder>>,
    /// MonoCode `monocode.sessionSidebarFilters`.
    pub session_sidebar_filters: crate::app::session_list::SessionFilters,
    /// MonoCode `monocode.pinnedSessionsCollapsed`: projects whose Pinned
    /// group is folded.
    pub pinned_sessions_collapsed: std::collections::BTreeMap<String, bool>,
    /// MonoCode `monocode.reminderSessionsCollapsed`.
    pub reminder_sessions_collapsed: std::collections::BTreeMap<String, bool>,
    /// Each project's terminal dock side, size and shown state (MonoCode
    /// keeps them on its `ProjectTerminalDock`); projects with the default,
    /// hidden bottom dock are left out.
    pub terminal_docks: std::collections::BTreeMap<String, crate::ui::terminal_pane::DockLayout>,
    /// Each project's dock tabs, by their terminal host session, so a
    /// restart shows them again (`ui/terminal_pane/sessions.rs`).
    pub terminal_sessions:
        std::collections::BTreeMap<String, Vec<crate::ui::terminal_pane::SavedTerminal>>,
    /// MonoCode `monocode.pinnedProjects`: projects on the rail's Pinned
    /// list, in rail order.
    pub pinned_projects: Vec<String>,
    /// BenCode's own (MonoCode GPUI keeps them in its workspace): the
    /// focused thread of each pinned title-bar tab, in strip order, opened
    /// pinned at launch.
    pub pinned_tabs: Vec<String>,
    /// The external editor files and workspaces open in, by
    /// `external_editor` id; `None` (or one no longer installed) is the
    /// first one found.
    pub default_editor: Option<String>,
    /// Account profiles added here, in MonoCode's
    /// `monocode.providerAccounts.v1` shape (MonoCode's own are read from
    /// its storage and are not copied in).
    pub provider_accounts: crate::harness::accounts::StoredAccounts,
    /// MonoCode `monocode.providerAccountSelections.v1`.
    pub provider_account_selections: crate::harness::accounts::StoredSelections,
    /// MonoCode `monocode:mono-roster`: the Bots, in rail order. Bots were
    /// Bots until BenCode named them its own, so their keys keep the old
    /// name and the settings written before still read.
    #[serde(rename = "monos")]
    pub bots: Vec<crate::bots::Bot>,
    /// Named teams of Bots that collaborate in one shared thread and worktree
    /// (`bots/rooms.rs`). BenCode's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bot_rooms: Vec<crate::bots::rooms::BotRoom>,
    /// The floating Bot chat's width and height as last left, before the
    /// interface scale; `None` is the default. BenCode's own.
    #[serde(rename = "monoFloatSize")]
    pub bot_float_size: Option<[f32; 2]>,
    /// MonoCode `monocode.monosEnabled` switched off: no Bots on the rail.
    /// On by default.
    #[serde(rename = "monosOff")]
    pub bots_off: bool,
    /// MonoCode `monocode.railMonosPinned`: each Bot at the top of the
    /// icon rail, above a divider. Off by default.
    #[serde(rename = "railMonosPinned")]
    pub rail_bots_pinned: bool,
    /// The navigator lists the Bots as rows; folded (the default) they
    /// are faces in their section's header. BenCode's own.
    #[serde(rename = "navigatorMonosExpanded")]
    pub navigator_bots_expanded: bool,
    /// MonoCode `monocode.monoMenuBarIcon` switched off: no Bots icon in
    /// the macOS menu bar. On by default.
    #[serde(rename = "monoMenuBarOff")]
    pub bot_menu_bar_off: bool,
    /// MonoCode `saveOpenMono`: the Bot in view when BenCode last closed,
    /// opened again at launch.
    #[serde(rename = "openMono")]
    pub open_bot: Option<String>,
    /// MonoCode `MonoSidebar`'s `rememberedWidth`: the Overview's width
    /// before the interface scale; `None` is the default. MonoCode keeps it
    /// for the launch only.
    #[serde(rename = "monoOverviewWidth")]
    pub bot_overview_width: Option<f32>,
    /// The shortcut that summons a bot from any app (`app/summon.rs`):
    /// `None` is ⌥Space, `"off"` none. BenCode's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summon_key: Option<String>,
    /// Settings › Connections: the machines agents run on (MonoCode keeps
    /// them in `remote-machines.json`, with a device token BenCode has no
    /// need of: SSH signs in).
    pub remote_machines: Vec<crate::remote::Machine>,
    /// Automations › Pause all: until when (epoch ms) every due run is
    /// skipped instead of started. BenCode's own.
    pub automations_paused_until: Option<i64>,
    /// When (epoch ms) the Automations overview was last looked at: what
    /// finished or failed since is new. BenCode's own.
    pub automations_seen_at: Option<i64>,
    /// The project rail's order, width, archive, groups, appearance and
    /// notification mutes, under MonoCode's names (see `ui::rail::model`).
    /// Declared before `extra` so its keys are not also kept as unknown.
    #[serde(flatten)]
    pub rail: crate::ui::rail::model::RailPrefs,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `~/Library/Application Support/BenCode` on macOS, `~/.config/bencode` elsewhere.
pub fn settings_dir() -> Option<PathBuf> {
    bencode_core::paths::data_dir()
}

/// Reads settings; a missing file yields defaults, a corrupt one is logged
/// and replaced by defaults rather than blocking startup.
pub fn load_from(dir: &Path) -> AppSettings {
    let path = dir.join(FILE_NAME);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return AppSettings::default(),
        Err(err) => {
            log::warn!("cannot read {}: {err}", path.display());
            return AppSettings::default();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|err| {
        log::warn!("ignoring corrupt {}: {err}", path.display());
        AppSettings::default()
    })
}

/// Writes atomically: a temp file in the same directory, then rename.
pub fn save_to(dir: &Path, settings: &AppSettings) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let json = serde_json::to_string_pretty(settings)?;
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    std::fs::write(&tmp, json).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(FILE_NAME)).context("replacing settings.json")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bencode-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn missing_file_gives_defaults_and_save_round_trips() {
        let dir = temp_dir("roundtrip");
        assert_eq!(load_from(&dir), AppSettings::default());
        let settings = AppSettings {
            theme: ThemePreference::Light,
            default_model: Some("claude:opus".into()),
            permission_mode: PermissionPreference::AutoAcceptEdits,
            claude_hooks_disabled: true,
            composer_mascot_off: true,
            live_agents_off: true,
            collapse_tool_groups: true,
            finished_work_unfolded: true,
            resume_interrupted_auto: true,
            delete_cli_sessions: true,
            archive_threads_after_days: Some(30),
            sounds_off: true,
            sounds_enabled_at: Some(42),
            notifications: true,
            computer_use: true,
            sidebar_opacity: Some(0.6),
            body_glass_off: true,
            inbox_seen: std::collections::BTreeMap::from([("o/r:issue:1".to_string(), 5)]),
            inbox_seen_seeded: true,
            inbox_list_width: Some(400.0),
            inbox_list: crate::ui::inbox_view::ListPrefs {
                group: crate::ui::inbox_view::GroupBy::Due,
                sort: crate::ui::inbox_view::SortBy::Priority,
                collapsed: vec!["needs-you".into(), "due:later".into()],
            },
            inbox_translate_language: crate::work_items::translate::Language::Japanese,
            inbox_translate_model: Some("codex:gpt-5.5".into()),
            inbox_translate_always: true,
            git_text_model: Some("codex:gpt-5.5".into()),
            backlog_hidden_projects: vec!["12".to_string()],
            backlog_project_folders: std::collections::BTreeMap::from([(
                "WEB".to_string(),
                "/p".to_string(),
            )]),
            backlog_mcp_git: true,
            jira_hidden_projects: vec!["10001".to_string()],
            jira_project_folders: std::collections::BTreeMap::from([(
                "ENG".to_string(),
                "/p".to_string(),
            )]),
            github_accounts: std::collections::BTreeMap::from([(
                "/p".to_string(),
                "work-me".to_string(),
            )]),
            changes_tree: true,
            diff_split: true,
            file_source_view: true,
            file_pane_left: true,
            inspector_open: true,
            inspector_mode: crate::app::InspectorMode::Files,
            inspector_width: Some(380.0),
            theme_hue: Some(210.0),
            theme_saturation: Some(12.0),
            theme_dark_lightness: Some(4.0),
            accent_color: Some("#8b5cf6".into()),
            diff_palette: crate::ui::appearance::DiffPalette::HighContrast,
            show_excluded_files: true,
            ui_scale: Some(1.2),
            chat_background_path: Some("/tmp/backgrounds/chat-background.png".into()),
            chat_background_revision: 3,
            chat_background_empty_opacity: Some(0.4),
            chat_background_session_opacity: Some(0.1),
            chat_background_scope: crate::ui::appearance::ChatBackgroundScope::Empty,
            new_thread_background_effect: crate::ui::appearance::BackgroundEffect::GradientBlur,
            collapsed_project_rail_mode: crate::ui::appearance::CollapsedRailMode::Hidden,
            inbox_repairs: vec![crate::ui::inbox_view::Repair {
                item_key: "o/r:pr:7".into(),
                head_oid: "abc".into(),
                checks: vec!["test".into()],
                session_id: "s1".into(),
            }],
            favorite_models: vec!["claude:opus".into()],
            recent_models: Vec::new(),
            last_model_settings: Map::new(),
            session_folders: std::collections::BTreeMap::from([(
                "/repo".to_string(),
                vec![crate::app::session_folders::SessionFolder {
                    id: "f1".into(),
                    name: "Bugs".into(),
                    session_ids: vec!["s1".into()],
                    collapsed: true,
                    ..Default::default()
                }],
            )]),
            session_sidebar_filters: crate::app::session_list::SessionFilters {
                show_archived: true,
                hidden_harnesses: vec!["codex".into()],
                time: crate::app::session_list::TimeFilter::Week,
                status: crate::app::session_list::StatusFilter {
                    working: true,
                    ..Default::default()
                },
            },
            pinned_sessions_collapsed: std::collections::BTreeMap::from([(
                "/repo".to_string(),
                true,
            )]),
            reminder_sessions_collapsed: std::collections::BTreeMap::from([(
                "/repo".to_string(),
                true,
            )]),
            terminal_docks: std::collections::BTreeMap::from([(
                "/repo".to_string(),
                crate::ui::terminal_pane::DockLayout {
                    side: crate::ui::terminal_pane::DockSide::Left,
                    size: 400.0,
                    open: true,
                },
            )]),
            terminal_sessions: std::collections::BTreeMap::from([(
                "/repo".to_string(),
                vec![crate::ui::terminal_pane::SavedTerminal {
                    session: "t1".into(),
                    cwd: "/repo".into(),
                    in_tab: true,
                }],
            )]),
            pinned_projects: vec!["/repo".into()],
            pinned_tabs: vec!["s1".into()],
            default_editor: Some("zed".into()),
            provider_accounts: [(
                "claude".to_string(),
                vec![crate::harness::accounts::ProviderAccount {
                    id: "account-1".into(),
                    provider: "claude".into(),
                    label: "Work".into(),
                }],
            )]
            .into(),
            provider_account_selections: [(
                "/repo".to_string(),
                [("claude".to_string(), "account-1".to_string())].into(),
            )]
            .into(),
            bots: vec![crate::bots::Bot {
                id: "mono-1".into(),
                session_id: Some("s9".into()),
                name: Some("Ada".into()),
                mascot: "crab".into(),
                color_index: 3,
                projects: vec!["/repo".into()],
                handed: Some(crate::bots::Handed {
                    provider: Some("p1".into()),
                    context_hash: "abc".into(),
                    memory_hash: "def".into(),
                }),
                ..Default::default()
            }],
            bot_rooms: vec![crate::bots::rooms::BotRoom {
                id: "room-1".into(),
                name: "Squad".into(),
                members: vec![
                    crate::bots::rooms::RoomMember {
                        bot_id: "mono-1".into(),
                        role: "Coder".into(),
                    },
                    crate::bots::rooms::RoomMember {
                        bot_id: "mono-2".into(),
                        role: "Reviewer".into(),
                    },
                ],
                entry_bot_id: "mono-1".into(),
                turn_budget: 6,
                require_gate_before_external: true,
                ..Default::default()
            }],
            bot_float_size: Some([480.0, 620.0]),
            bots_off: true,
            rail_bots_pinned: true,
            navigator_bots_expanded: true,
            bot_menu_bar_off: true,
            open_bot: Some("mono-1".into()),
            bot_overview_width: Some(520.0),
            summon_key: Some("ctrl-alt-space".into()),
            remote_machines: vec![crate::remote::Machine {
                id: "3f2a91bc-0d1e-77aa".into(),
                name: "Mac mini".into(),
                target: "me@mini".into(),
                port: Some(2222),
            }],
            automations_paused_until: Some(1_793_000_000_000),
            automations_seen_at: Some(1_792_000_000_000),
            rail: crate::ui::rail::model::RailPrefs {
                project_rail_order: vec!["/repo".into()],
                project_rail_width: Some(240.0),
                ..Default::default()
            }
            .with_new_group("g1".into())
            .with_assignment("/repo", Some("g1"))
            .with_label("/repo", "Repo"),
            extra: Map::new(),
        };
        save_to(&dir, &settings).unwrap();
        assert_eq!(load_from(&dir), settings);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bots_keep_the_keys_monos_were_saved_under() {
        let dir = temp_dir("bots");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(FILE_NAME),
            r#"{"monos":[{"id":"mono-1","mascot":"crab","colorIndex":2,"projects":[]}],
                "openMono":"mono-1","monosOff":true,"monoMenuBarOff":true,
                "railMonosPinned":true,"navigatorMonosExpanded":true,
                "monoOverviewWidth":420.0,"monoFloatSize":[440.0,620.0]}"#,
        )
        .unwrap();
        let loaded = load_from(&dir);
        assert_eq!(loaded.bots[0].id, "mono-1");
        assert_eq!(loaded.open_bot.as_deref(), Some("mono-1"));
        assert!(loaded.bots_off && loaded.bot_menu_bar_off);
        assert!(loaded.rail_bots_pinned && loaded.navigator_bots_expanded);
        assert_eq!(loaded.bot_overview_width, Some(420.0));
        assert_eq!(loaded.bot_float_size, Some([440.0, 620.0]));
        assert!(loaded.extra.is_empty(), "{:?}", loaded.extra);
        save_to(&dir, &loaded).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        for key in [
            "\"monos\"",
            "\"openMono\"",
            "\"monosOff\"",
            "\"monoMenuBarOff\"",
            "\"railMonosPinned\"",
            "\"navigatorMonosExpanded\"",
            "\"monoOverviewWidth\"",
            "\"monoFloatSize\"",
        ] {
            assert!(text.contains(key), "missing persisted key {key} in {text}");
        }
        assert!(!text.contains("\"bots\""), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_file_falls_back_and_unknown_keys_survive() {
        let dir = temp_dir("extra");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "{not json").unwrap();
        assert_eq!(load_from(&dir), AppSettings::default());

        std::fs::write(dir.join(FILE_NAME), r#"{"theme":"light","futureKey":42}"#).unwrap();
        let loaded = load_from(&dir);
        assert_eq!(loaded.theme, ThemePreference::Light);
        save_to(&dir, &loaded).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(text.contains("futureKey"), "{text}");
        // Rail keys are read into `rail`, not kept twice as unknown.
        std::fs::write(dir.join(FILE_NAME), r#"{"projectRailOrder":["/a"]}"#).unwrap();
        let loaded = load_from(&dir);
        assert_eq!(loaded.rail.project_rail_order, ["/a"]);
        assert!(loaded.extra.is_empty(), "{:?}", loaded.extra);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn legacy_permission_values_read_as_supervised() {
        for legacy in ["confirm", "read-only", "supervised"] {
            let parsed: PermissionPreference =
                serde_json::from_value(Value::String(legacy.into())).unwrap();
            assert_eq!(parsed, PermissionPreference::Supervised, "{legacy}");
        }
        let full: PermissionPreference =
            serde_json::from_value(Value::String("full-access".into())).unwrap();
        assert_eq!(full, PermissionPreference::FullAccess);
    }
}
