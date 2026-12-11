//! A session a Bot starts (MonoCode `sessions.start`,
//! `monoSpawnedSessions.ts`): planned from what it asked for, launched in
//! the background, and recorded as a card on the turn that started it.

use std::collections::HashSet;
use std::sync::Arc;

use gpui::Context;
use serde_json::{Map, Value, json};

use crate::app::agent::TurnInput;
use crate::app::app_calls::Caller;
use crate::app::{BenCodeApp, PermissionMode};
use crate::app_cli::input::{flag, is_id, optional, required};
use crate::app_cli::server::AppCall;
use crate::bots::board::TaskRef;
use crate::db::{Block, SessionRow};
use crate::harness::accounts::{ProviderAccount, supports_accounts};
use crate::harness::{HarnessKind, catalog};

/// MonoCode `MonoSpawnedSession`: what a launch card shows.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnedSession {
    pub session_id: String,
    pub cwd: String,
    pub title: String,
    pub harness: String,
    pub model: String,
}

fn is_valid_spawned(session_id: &str, cwd: &str, harness: &str, model: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 512
        && session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !cwd.trim().is_empty()
        && HarnessKind::from_id(harness).is_some()
        && !model.trim().is_empty()
}

/// The launch cards on one block (MonoCode `sanitizeMonoSpawnedSessions`).
pub fn spawned_sessions(block: &Block) -> Vec<SpawnedSession> {
    let mut out: Vec<SpawnedSession> = Vec::new();
    let Some(list) = block
        .extra
        .get("monoSpawnedSessions")
        .and_then(Value::as_array)
    else {
        return out;
    };
    for item in list {
        let Ok(entry) = serde_json::from_value::<SpawnedSession>(item.clone()) else {
            continue;
        };
        if is_valid_spawned(&entry.session_id, &entry.cwd, &entry.harness, &entry.model)
            && !out.iter().any(|known| known.session_id == entry.session_id)
        {
            out.push(entry);
        }
    }
    out
}

/// Zero-allocation count of valid, unique launch cards on `block`
/// (matching `spawned_sessions(block).len()`); read per user block per
/// frame by `LayoutKey::new`, so duplicates are found by looking back over
/// the (short) list rather than through a set.
pub fn spawned_sessions_count(block: &Block) -> usize {
    let Some(list) = block
        .extra
        .get("monoSpawnedSessions")
        .and_then(Value::as_array)
    else {
        return 0;
    };
    (0..list.len())
        .filter(|&i| {
            valid_spawned_id(&list[i])
                .is_some_and(|id| !list[..i].iter().any(|e| valid_spawned_id(e) == Some(id)))
        })
        .count()
}

/// A launch card's session id, when the card is whole and valid.
fn valid_spawned_id(item: &Value) -> Option<&str> {
    let obj = item.as_object()?;
    let field = |key| obj.get(key).and_then(Value::as_str);
    let (session_id, cwd, harness, model) = (
        field("sessionId")?,
        field("cwd")?,
        field("harness")?,
        field("model")?,
    );
    field("title")?;
    is_valid_spawned(session_id, cwd, harness, model).then_some(session_id)
}

/// Whether a block holds launch cards (cheap).
pub fn has_spawned(block: &Block) -> bool {
    block
        .extra
        .get("monoSpawnedSessions")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty())
}

/// MonoCode `recordMonoSpawnedSession`: on the turn's message, once.
fn record_spawned(blocks: &mut [Arc<Block>], launched: &SpawnedSession) -> bool {
    let Some(anchor) = blocks
        .iter_mut()
        .rev()
        .find(|block| {
            block.role == "user"
                && block.extra.get("internal").and_then(Value::as_bool) != Some(true)
        })
        .or(None)
    else {
        return false;
    };
    let mut list = spawned_sessions(anchor);
    if list
        .iter()
        .any(|entry| entry.session_id == launched.session_id)
    {
        return true;
    }
    list.push(launched.clone());
    match serde_json::to_value(&list) {
        Ok(value) => {
            Arc::make_mut(anchor)
                .extra
                .insert("monoSpawnedSessions".into(), value);
            true
        }
        Err(err) => {
            log::error!("launch card not recorded: {err}");
            false
        }
    }
}

/// MonoCode `LaunchedSessionState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchedState {
    Working,
    Input,
    Draft,
    Failed,
    Stopped,
    Done,
}

impl LaunchedState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Input => "Needs input",
            Self::Draft => "Draft",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Done => "Done",
        }
    }
}

fn launch_harness(input: &Map<String, Value>, source: &str) -> Option<HarnessKind> {
    match input.get("harness") {
        Some(value) => HarnessKind::from_id(value.as_str()?),
        None => input
            .get("model")
            .and_then(Value::as_str)
            .and_then(|key| catalog::harness_of(key.trim()))
            .or_else(|| HarnessKind::from_id(source)),
    }
}

fn accepts_launch_options(model: &catalog::ModelOption, input: &Map<String, Value>) -> bool {
    let accepts = |s: &catalog::ModelSetting, value: &Value| {
        value
            .as_str()
            .is_some_and(|v| s.options.iter().any(|(id, _)| id == v))
    };
    input.get("effort").is_none_or(|v| {
        model
            .settings
            .iter()
            .any(|s| s.is_effort() && accepts(s, v))
    }) && input
        .get("modelSettings")
        .and_then(Value::as_object)
        .is_none_or(|values| {
            values
                .iter()
                .all(|(key, v)| model.settings.iter().any(|s| &s.id == key && accepts(s, v)))
        })
}

fn reported_launch_model(
    kind: HarnessKind,
    account: &str,
    key: Option<&str>,
    input: &Map<String, Value>,
) -> bool {
    catalog::has_account_models(kind, Some(account))
        && key.is_none_or(|key| {
            catalog::models_for_account(kind, Some(account))
                .iter()
                .any(|model| model.key == key && accepts_launch_options(model, input))
        })
}

/// Prefer the project's profile, then the Bot's own, then registration order.
fn spawn_account(
    kind: HarnessKind,
    mut accounts: Vec<ProviderAccount>,
    project: &str,
    source: Option<&str>,
    model: Option<&str>,
    input: &Map<String, Value>,
) -> Result<String, String> {
    if let Some(selected) = optional(input.get("accountId"), "accountId", 80)? {
        return accounts
            .iter()
            .any(|a| a.id == selected)
            .then_some(selected)
            .ok_or_else(|| {
                format!(
                    "Unknown {} account; run models.list for account IDs",
                    kind.id()
                )
            });
    }
    let Some(model) = model else {
        return Ok(project.to_string());
    };
    accounts.sort_by_key(|a| (a.id != project, Some(a.id.as_str()) != source));
    let matched = accounts
        .into_iter()
        .find(|a| reported_launch_model(kind, &a.id, Some(model), input));
    Ok(matched.map_or_else(|| project.to_string(), |a| a.id))
}

impl BenCodeApp {
    /// MonoCode `sessions.start`: a new session in one of its projects, in
    /// the background, with the Bot's model unless another is asked for.
    pub(crate) fn start_session(
        &mut self,
        caller: Caller,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let mut input = input;
        if let Some(subsessions) = self
            .bot(&caller.bot)
            .and_then(|bot| bot.subsessions.as_ref())
        {
            subsessions.fill(&mut input);
        }
        let cwd = match self.require_project(&caller, &input) {
            Ok(cwd) => cwd,
            Err(error) => return call.fail(error, true),
        };
        let workspace =
            super::bot_workspace(&caller.bot).filter(|w| crate::app::same_project_path(w, &cwd));
        if workspace.is_some()
            && (input.get("workspaceMode").and_then(Value::as_str) == Some("worktree")
                || input.contains_key("worktreeCwd")
                || input.contains_key("worktreeBase"))
        {
            return call.fail("Choose an assigned repository for a worktree launch", true);
        }
        input.insert("project".into(), json!(cwd));
        let pending_kind = self
            .sessions
            .iter()
            .find(|s| s.id == caller.session)
            .and_then(|s| {
                let kind = launch_harness(&input, &s.harness)?;
                if !supports_accounts(kind.id()) || crate::remote::is_remote(&cwd) {
                    return None;
                }
                let account = input.get("accountId").and_then(Value::as_str).map_or_else(
                    || self.project_account_id(kind, &cwd),
                    |id| id.trim().to_owned(),
                );
                let model = input
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .or_else(|| (kind.id() == s.harness).then_some(s.model.as_str()));
                (!reported_launch_model(kind, &account, model, &input)).then_some(kind)
            });
        let pending = self.refresh_bot_catalogs(pending_kind, cx);
        if workspace.is_none() && pending.is_empty() {
            return self.start_with_catalogs(caller, input, call, cx);
        }
        let caller_run = self.runs.get(&caller.session).map(|run| run.id);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            if let Some(dir) = workspace {
                let created = executor
                    .spawn(async move { std::fs::create_dir_all(dir) })
                    .await;
                if let Err(err) = created {
                    return call.fail(format!("Could not create the bot workspace: {err}"), true);
                }
            }
            Self::wait_for_bot_catalogs(pending, executor).await;
            if let Err(err) = this.update(cx, |app, cx| {
                if caller_run.is_some()
                    && app.runs.get(&caller.session).map(|run| run.id) != caller_run
                {
                    return call.fail(
                        "The calling turn ended before the session could start",
                        false,
                    );
                }
                app.start_with_catalogs(caller, input, call, cx);
            }) {
                log::debug!("Bot session launch after app drop: {err:#}");
            }
        })
        .detach();
    }

    fn start_with_catalogs(
        &mut self,
        caller: Caller,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let request_id = call.request.request_id.clone();
        let plan = match self.plan_start(&caller, &input, &request_id) {
            Ok(plan) => plan,
            Err(error) => return call.fail(error, true),
        };
        // The receipt names the session: a retry finds the one it made.
        if let Some(existing) = self.sessions.iter().find(|s| s.id == plan.id) {
            let value = json!({
                "id": existing.id,
                "cwd": existing.cwd,
                "harness": existing.harness,
                "model": existing.model,
                "accountId": existing.provider_account_id,
                "submitted": !plan.draft,
                "draft": plan.draft,
            });
            if let Some(task) = &plan.task {
                self.link_board_task(&caller.bot, &task.id, &plan.id, cx);
            }
            return call.answer(value);
        }
        if plan.new_worktree {
            let (cwd, base) = (
                plan.cwd.clone(),
                plan.worktree_base.clone().unwrap_or_else(|| "HEAD".into()),
            );
            let seed = {
                use std::hash::{BuildHasher, RandomState};
                RandomState::new().hash_one(&plan.id)
            };
            let branch = crate::ui::composer::new_worktree::temporary_branch_name(seed);
            let task = cx.background_executor().spawn(async move {
                crate::git::worktrees::create_worktree(&cwd, &branch, &base, false)
            });
            cx.spawn(async move |this, cx| {
                let created = task.await;
                let landed = this.update(cx, |this, cx| match created {
                    Ok(tree) => {
                        let mut plan = plan;
                        plan.worktree = Some((tree.path, tree.branch));
                        this.launch_session(caller, plan, call, cx);
                    }
                    Err(err) => call.fail(format!("Could not create the worktree: {err:#}"), true),
                });
                if let Err(err) = landed {
                    log::debug!("worktree for a bot's session after app drop: {err:#}");
                }
            })
            .detach();
            return;
        }
        if let Some((path, _)) = &plan.worktree
            && !crate::app::same_project_path(path, &plan.cwd)
            && !crate::app::same_project_path(&self.workspace(cx).cwd, &plan.cwd)
        {
            let cwd = plan.cwd.clone();
            let target = path.clone();
            let task = cx.background_executor().spawn(async move {
                crate::git::worktrees::list_worktrees(&cwd).map(|trees| {
                    trees.iter().any(|tree| {
                        crate::app::same_project_path(&tree.path, &target) && !tree.missing
                    })
                })
            });
            cx.spawn(async move |this, cx| {
                let allowed = task.await.unwrap_or(false);
                let landed = this.update(cx, |this, cx| {
                    if allowed {
                        this.launch_session(caller, plan, call, cx);
                    } else {
                        call.fail(
                            "Worktree is unavailable in this project; run worktrees.list",
                            true,
                        );
                    }
                });
                if let Err(err) = landed {
                    log::debug!("worktree check for a bot's session after app drop: {err:#}");
                }
            })
            .detach();
            return;
        }
        self.launch_session(caller, plan, call, cx);
    }

    /// MonoCode `startLaunch`: the launch checked against the catalog.
    fn plan_start(
        &self,
        caller: &Caller,
        input: &Map<String, Value>,
        request_id: &str,
    ) -> Result<StartPlan, String> {
        if !is_id(request_id) {
            return Err("request ID must use letters, digits, underscores or hyphens".into());
        }
        let cwd = self.require_project(caller, input)?;
        let prompt = required(input.get("prompt"), "prompt", 240_000)?;
        let draft = flag(input.get("draft"), "draft", false)?;
        let source = self
            .sessions
            .iter()
            .find(|s| s.id == caller.session)
            .ok_or_else(|| "The calling conversation is not loaded".to_string())?;
        let kind = launch_harness(input, &source.harness)
            .ok_or("Unknown harness; run models.list for available providers")?;
        let harness = kind.id().to_string();
        if !self
            .harnesses
            .iter()
            .any(|info| info.id == kind.id() && info.available)
        {
            return Err(format!("{harness} is not available in BenCode"));
        }
        let project_account = self.project_account_id(kind, &cwd);
        let requested = optional(input.get("model"), "model", 512)?;
        let target_model = requested
            .as_deref()
            .or_else(|| (harness == source.harness).then_some(source.model.as_str()));
        let local_accounts = supports_accounts(&harness) && !crate::remote::is_remote(&cwd);
        let account = if local_accounts {
            let source_account =
                (harness == source.harness).then(|| self.session_account_id(source));
            spawn_account(
                kind,
                self.bot_model_accounts(kind),
                &project_account,
                source_account.as_deref(),
                target_model,
                input,
            )?
        } else {
            if let Some(id) = optional(input.get("accountId"), "accountId", 80)?
                && (id != crate::harness::accounts::DEFAULT_ACCOUNT_ID
                    || crate::remote::is_remote(&cwd))
            {
                return Err("accountId requires a local harness with provider accounts".into());
            }
            project_account
        };
        let models = catalog::models_for_account(kind, Some(&account));
        let model = match target_model {
            Some(model) if models.iter().any(|m| m.key == model) => model.to_string(),
            // Older threads may have a working model that has never been cataloged.
            Some(model)
                if requested.is_none()
                    && !input.contains_key("accountId")
                    && (!local_accounts || !catalog::has_account_models(kind, Some(&account))) =>
            {
                model.to_string()
            }
            Some(model) => {
                return Err(format!(
                    "{model} is unavailable on {harness} account {account}; run models.list for model and account IDs"
                ));
            }
            None => models
                .first()
                .map(|m| m.key.clone())
                .ok_or("Unknown model; run models.list for exact model IDs")?,
        };
        let mut settings: Map<String, Value> = if harness == source.harness && model == source.model
        {
            source.model_settings.clone().unwrap_or_default()
        } else {
            Map::new()
        };
        if let Some(raw) = input.get("modelSettings") {
            let raw = raw.as_object().ok_or_else(|| {
                "modelSettings must be an object of setting IDs and values".to_string()
            })?;
            settings.extend(raw.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let mut effort_key: Option<String> = None;
        if let Some(effort) = input.get("effort") {
            let setting = catalog::effort_setting_for(&model, Some(&account))
                .ok_or_else(|| format!("{model} does not expose an effort setting"))?;
            effort_key = Some(setting.id.clone());
            settings.insert(setting.id, json!(required(Some(effort), "effort", 128)?));
        }
        let known = catalog::find_for_account(&model, Some(&account))
            .map(|m| m.settings)
            .unwrap_or_default();
        for (key, value) in &settings {
            let ok = known.iter().any(|setting| {
                &setting.id == key
                    && value
                        .as_str()
                        .is_some_and(|value| setting.options.iter().any(|(v, _)| v == value))
            });
            let caller_provided = input
                .get("modelSettings")
                .and_then(|m| m.get(key))
                .is_some()
                || effort_key.as_deref() == Some(key.as_str());
            if !ok && caller_provided {
                return Err(format!(
                    "Invalid model setting {key}; run models.list for allowed values"
                ));
            }
        }
        let settings = catalog::merge_settings_for(&model, Some(&account), Some(&settings));
        let runtime_mode = match input.get("runtimeMode") {
            None => source
                .runtime_mode
                .clone()
                .unwrap_or_else(|| PermissionMode::Supervised.id().into()),
            Some(value) => {
                let id = value.as_str().unwrap_or("");
                PermissionMode::from_id(id)
                    .ok_or_else(|| {
                        format!(
                            "runtimeMode must be one of: {}",
                            PermissionMode::ALL
                                .iter()
                                .map(|m| m.id())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?
                    .id()
                    .to_string()
            }
        };
        flag(input.get("reveal"), "reveal", false)?;
        let mode = input
            .get("workspaceMode")
            .and_then(Value::as_str)
            .unwrap_or("current");
        if input.get("workspaceMode").is_some_and(|v| !v.is_string())
            || !matches!(mode, "current" | "worktree")
        {
            return Err("workspaceMode must be current or worktree".into());
        }
        let worktree_base = optional(input.get("worktreeBase"), "worktreeBase", 512)?;
        if worktree_base.is_some() && mode != "worktree" {
            return Err("worktreeBase requires workspaceMode worktree".into());
        }
        let worktree_cwd = optional(input.get("worktreeCwd"), "worktreeCwd", 512)?;
        if worktree_cwd.is_some() && mode != "current" {
            return Err("worktreeCwd requires workspaceMode current".into());
        }
        let placement = input
            .get("placement")
            .and_then(Value::as_str)
            .unwrap_or("tab");
        if !matches!(placement, "tab" | "right" | "down") {
            return Err("placement must be tab, right or down".into());
        }
        if input.get("besideSessionId").is_some() && placement == "tab" {
            return Err("besideSessionId requires placement right or down".into());
        }
        let report = self.wants_report(caller, input, true)?;
        // Set by `board.start` only: its task is linked once launched, and
        // named in the completion report.
        let task = optional(input.get("taskId"), "taskId", 256)?.map(|id| TaskRef {
            id,
            title: input
                .get("taskTitle")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            retry_of: input
                .get("retryOf")
                .and_then(Value::as_str)
                .map(String::from),
        });
        let silence_minutes =
            crate::bots::coordination::silence_minutes(input.get("silenceMinutes"))?;
        let bot = self.bot(&caller.bot);
        Ok(StartPlan {
            id: format!("app-{}-{request_id}", caller.session),
            cwd,
            prompt,
            draft,
            harness,
            model,
            settings,
            account: local_accounts.then_some(account),
            runtime_mode,
            new_worktree: mode == "worktree",
            worktree_base,
            worktree: worktree_cwd.map(|path| (path, None)),
            report,
            task,
            silence_minutes,
            shown: bot.is_some_and(|m| m.show_started_sessions_in_sidebar),
            folder: bot
                .filter(|m| m.show_started_sessions_in_sidebar && m.use_sidebar_folders)
                .map(|m| {
                    (
                        m.display_name(),
                        crate::app::session_folders::to_hex(self.bot_color(m)),
                    )
                }),
        })
    }

    fn launch_session(
        &mut self,
        caller: Caller,
        plan: StartPlan,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        if let Some(account) = &plan.account
            && !self.account_exists(&plan.harness, account)
        {
            return call.fail(
                "The selected provider account was removed before launch",
                true,
            );
        }
        // A checkout named by path must be one of the project's.
        if let Some((path, _)) = &plan.worktree
            && !plan.new_worktree
        {
            let known = self
                .workspace(cx)
                .worktrees
                .iter()
                .any(|tree| crate::app::same_project_path(&tree.path, path) && !tree.missing)
                || crate::app::same_project_path(path, &plan.cwd);
            if !known && crate::app::same_project_path(&self.workspace(cx).cwd, &plan.cwd) {
                return call.fail(
                    "Worktree is unavailable in this project; run worktrees.list",
                    true,
                );
            }
        }
        let now = crate::app::now_ms();
        let mut row = SessionRow {
            id: plan.id.clone(),
            title: crate::app::agent::NEW_SESSION_TITLE.to_string(),
            cwd: plan.cwd.clone(),
            harness: plan.harness.clone(),
            model: plan.model.clone(),
            provider_account_id: plan.account.clone(),
            created_at: now,
            updated_at: now,
            runtime_mode: Some(plan.runtime_mode.clone()),
            model_settings: Some(plan.settings.clone()),
            sidebar_hidden: !plan.shown,
            ..Default::default()
        };
        if let Some((path, branch)) = &plan.worktree
            && !crate::app::same_project_path(path, &plan.cwd)
        {
            row.worktree_cwd = Some(path.clone());
            row.branch = branch.clone();
        }
        let launched = SpawnedSession {
            session_id: row.id.clone(),
            cwd: row.cwd.clone(),
            title: crate::app::session_list::display_title(&row.title, &row.harness),
            harness: row.harness.clone(),
            model: row.model.clone(),
        };
        self.sessions.push(row);
        self.persist_session(&plan.id);
        let hidden = !plan.shown;
        let id = plan.id.clone();
        self.db_write("hide a bot's session", move |db| {
            db.set_session_sidebar_hidden(&id, hidden)
        });
        if let Some((name, color)) = &plan.folder {
            self.file_in_bot_folder(&plan.cwd, &plan.id, name, color, cx);
        }
        if plan.draft {
            self.thread_mut(&plan.id).draft = Some(plan.prompt.clone());
        } else {
            let mut extra = Map::new();
            extra.insert("appRequestId".into(), json!(plan.id));
            // From a Bot's chat it is a worker: it may report back
            // (`workers.rs`), and its agent reads how after the prompt. Not
            // on a machine, which has no `bencode app`.
            let reaches_app = self.app_access.socket.is_some()
                && !crate::remote::is_remote(&plan.cwd)
                && plan
                    .worktree
                    .as_ref()
                    .is_none_or(|(path, _)| !crate::remote::is_remote(path));
            let worker = (caller.own && reaches_app)
                .then(|| self.bot(&caller.bot))
                .flatten()
                .map(|bot| {
                    super::workers::launch_extra(
                        &bot.id,
                        self.bots
                            .item_chats
                            .owner(&caller.session)
                            .map(|_| caller.session.as_str()),
                        &bot.display_name(),
                        plan.silence_minutes,
                        &plan.prompt,
                    )
                });
            let agent_prompt = worker.map(|(tag, prompt)| {
                extra.insert(crate::bots::coordination::WORKER_KEY.into(), tag);
                prompt
            });
            self.send_turn(
                &plan.id,
                TurnInput {
                    text: plan.prompt.clone(),
                    agent_prompt,
                    extra,
                    // A habit's or unattended bot turn's launch has nobody to approve the desktop.
                    unattended: !caller.own
                        || self
                            .runs
                            .get(&caller.session)
                            .is_some_and(|run| run.unattended),
                    ..Default::default()
                },
                cx,
            );
            if plan.report {
                self.watch_session(
                    &caller,
                    &plan.id,
                    &plan.id,
                    &plan.cwd,
                    &plan.prompt,
                    plan.task.clone(),
                );
                if !self.is_agent_running_in(&plan.id) {
                    self.session_turn_settled(
                        &plan.id,
                        Some(crate::harness::DoneStatus::Failed),
                        cx,
                    );
                }
            }
        }
        self.record_launch(&caller, launched);
        if let Some(task) = &plan.task {
            self.link_board_task(&caller.bot, &task.id, &plan.id, cx);
        }
        let mut out = json!({
            "id": plan.id,
            "cwd": plan.cwd,
            "harness": plan.harness,
            "model": plan.model,
            "accountId": plan.account,
            "submitted": !plan.draft,
            "draft": plan.draft,
        });
        if plan.report {
            out["notifyOnComplete"] = json!(true);
        }
        call.answer(out);
        cx.notify();
    }

    /// MonoCode `fileInMonoFolder`: into the folder named after it, made in
    /// its colour the first time.
    fn file_in_bot_folder(
        &mut self,
        cwd: &str,
        session: &str,
        name: &str,
        color: &str,
        cx: &mut Context<Self>,
    ) {
        use crate::app::session_folders::{FolderTarget, place_session};
        let folders = self.session_folders.get(cwd).cloned().unwrap_or_default();
        let next = match folders.iter().find(|f| f.name == name) {
            Some(own) => place_session(&folders, session, &FolderTarget::Existing(own.id.clone())),
            None => {
                let mut next =
                    place_session(&folders, session, &FolderTarget::New(name.to_string()));
                if let Some(made) = next.iter_mut().find(|f| f.name == name) {
                    made.custom_color = Some(color.to_string());
                }
                next
            }
        };
        self.session_folders.insert(cwd.to_string(), next);
        self.save_settings(cx);
    }

    /// The card a launch leaves on the Bot's turn; a habit's run keeps it
    /// for its report (MonoCode `noteHabitRunLaunch`).
    fn record_launch(&mut self, caller: &Caller, launched: SpawnedSession) {
        if !caller.own {
            if let Some(run) = self.habits.runs.get_mut(&caller.session)
                && let Ok(value) = serde_json::to_value(&launched)
                && !run
                    .launches
                    .iter()
                    .any(|known| known.get("sessionId") == value.get("sessionId"))
            {
                run.launches.push(value);
            }
            return;
        }
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == caller.session) else {
            return;
        };
        if record_spawned(&mut session.blocks, &launched) {
            self.persist_session(&caller.session);
        }
    }

    /// A follow-up to a session already known in the chat puts its card on
    /// this turn too (MonoCode's `sessions.send` receipt).
    pub(super) fn note_launch(&mut self, caller: &Caller, session_id: &str) {
        let Some(target) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        let launched = SpawnedSession {
            session_id: target.id.clone(),
            cwd: target.cwd.clone(),
            title: crate::app::session_list::display_title(&target.title, &target.harness),
            harness: target.harness.clone(),
            model: target.model.clone(),
        };
        self.record_launch(caller, launched);
    }
}

/// What `sessions.start` was asked for, checked.
struct StartPlan {
    id: String,
    cwd: String,
    prompt: String,
    draft: bool,
    harness: String,
    model: String,
    settings: Map<String, Value>,
    account: Option<String>,
    runtime_mode: String,
    new_worktree: bool,
    worktree_base: Option<String>,
    /// The checkout it runs in: (path, branch).
    worktree: Option<(String, Option<String>)>,
    report: bool,
    /// The board task it starts (`board.start`).
    task: Option<TaskRef>,
    /// How long it may stay quiet before its Bot hears (0: never).
    silence_minutes: u64,
    shown: bool,
    folder: Option<(String, String)>,
}

/// The sessions a set of blocks started, in order (MonoCode
/// `monoSpawnedSessions` over the chat).
pub fn chat_launches(blocks: &[Arc<Block>]) -> Vec<SpawnedSession> {
    let mut seen = HashSet::new();
    blocks
        .iter()
        .filter(|b| has_spawned(b))
        .flat_map(|b| spawned_sessions(b))
        .filter(|entry| seen.insert(entry.session_id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_routes_the_model_and_effort_to_a_matching_local_account() {
        let kind = HarnessKind::Codex;
        let key = "codex:bot-launch-test-sol";
        let ids = [
            "spawn-test-project",
            "spawn-test-source",
            "spawn-test-secondary",
        ];
        struct Cleanup([&'static str; 3]);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for id in self.0 {
                    catalog::forget_account_models(HarnessKind::Codex, id);
                }
            }
        }
        let _clean = Cleanup(ids);
        let accounts: Vec<_> = ids
            .iter()
            .map(|id| ProviderAccount {
                id: id.to_string(),
                label: id.to_string(),
                provider: kind.id().into(),
            })
            .collect();
        for id in &ids[1..] {
            let levels = if *id == ids[1] {
                &[("low", "Low")][..]
            } else {
                &[("low", "Low"), ("high", "High")][..]
            };
            catalog::set_account_models(
                kind,
                Some(id),
                vec![catalog::ModelOption {
                    key: key.into(),
                    native: "bot-launch-test-sol".into(),
                    label: "Sol".into(),
                    provider: None,
                    harness: kind,
                    settings: vec![catalog::ModelSetting::select(
                        "effort", "Effort", "low", levels,
                    )],
                }],
            );
        }
        let choose = |project: &str, value: Value| {
            spawn_account(
                kind,
                accounts.clone(),
                project,
                Some(ids[1]),
                Some(key),
                value.as_object().unwrap(),
            )
        };
        assert_eq!(choose(ids[0], json!({})).unwrap(), ids[1]);
        assert_eq!(choose(ids[2], json!({})).unwrap(), ids[2]);
        assert_eq!(choose(ids[0], json!({"effort":"high"})).unwrap(), ids[2]);
        assert_eq!(choose(ids[0], json!({"accountId":ids[2]})).unwrap(), ids[2]);
        assert!(choose(ids[0], json!({"accountId":"missing"})).is_err());
        assert_eq!(
            launch_harness(json!({"model":key}).as_object().unwrap(), "claude"),
            Some(kind)
        );
    }

    #[test]
    fn launches_land_on_the_message_once() {
        let mut blocks: Vec<Arc<Block>> = vec![
            Block::new("u1", "user", "go").into(),
            Block::new("a1", "assistant", "ok").into(),
        ];
        let launched = SpawnedSession {
            session_id: "app-m-r1".into(),
            cwd: "/src/app".into(),
            title: "Claude".into(),
            harness: "claude".into(),
            model: "claude:opus".into(),
        };
        assert!(record_spawned(&mut blocks, &launched));
        assert!(record_spawned(&mut blocks, &launched));
        assert_eq!(spawned_sessions(&blocks[0]), vec![launched.clone()]);
        assert_eq!(spawned_sessions_count(&blocks[0]), 1);
        assert_eq!(chat_launches(&blocks), vec![launched]);
    }

    #[test]
    fn spawned_sessions_count_matches_deserialized_len() {
        let mut block = Block::new("u1", "user", "go");
        block.extra.insert(
            "monoSpawnedSessions".into(),
            serde_json::json!([
                // valid
                {"sessionId": "s1", "cwd": "/a", "title": "A", "harness": "claude", "model": "claude:opus"},
                // duplicate
                {"sessionId": "s1", "cwd": "/a", "title": "A", "harness": "claude", "model": "claude:opus"},
                // invalid harness
                {"sessionId": "s2", "cwd": "/a", "title": "B", "harness": "nope", "model": "m"},
                // missing title
                {"sessionId": "s3", "cwd": "/a", "harness": "claude", "model": "claude:opus"},
                // valid second
                {"sessionId": "s4_ok-2", "cwd": "/b", "title": "B", "harness": "codex", "model": "codex:gpt-5"}
            ]),
        );
        assert_eq!(spawned_sessions(&block).len(), 2);
        assert_eq!(spawned_sessions_count(&block), 2);
    }
}
