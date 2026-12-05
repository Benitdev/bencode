//! `bencode app` on the app (MonoCode `App.tsx`'s agent-app host and
//! `handleAgentApp`): the socket the CLI reaches, the credential each
//! Bot's turn carries, and every call, checked for who sent it and then
//! handed to its domain: `artifacts.rs`, `app_cli/memory.rs` (soul and
//! memory), `app_cli/notes.rs`, `habits.rs`, `bot_board.rs` and
//! `bot_sessions/` (sessions, worktrees, folders) and `bot_cards.rs`.
//!
//! A token belongs to one conversation and works only while a turn of it
//! runs (MonoCode `APP_TURN_INACTIVE`): a Bot's own chat, a run of one
//! of its habits, or a session its chat started, which reaches `report.*`
//! only (`bot_sessions/workers.rs`).

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{Context, Subscription};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::app::BenCodeApp;
use crate::app_cli::server::{self, AppCall};
use bencode_core::harness::{AppAccess, HarnessKind, catalog};

/// MonoCode `APP_TURN_INACTIVE`.
const TURN_INACTIVE: &str = "BenCode app access is inactive: it works only during a bot's \
    running turn. Retrying this request now will not enable access.";

pub struct AppAccessState {
    /// Where `bencode app` reaches this app; None when the socket could not
    /// be opened.
    pub(crate) socket: Option<PathBuf>,
    /// Each conversation's credential, made at its first turn.
    tokens: HashMap<String, String>,
    _subscriptions: Vec<Subscription>,
}

impl AppAccessState {
    pub fn new(cx: &mut Context<BenCodeApp>) -> Self {
        let (calls_tx, mut calls_rx) = mpsc::unbounded_channel::<AppCall>();
        let socket = match server::listen(calls_tx) {
            Ok(path) => Some(path),
            Err(err) => {
                log::error!("app access is off: {err:#}");
                None
            }
        };
        cx.spawn(async move |this, cx| {
            while let Some(call) = calls_rx.recv().await {
                if this
                    .update(cx, |this, cx| this.handle_app_call(call, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut subscriptions = Vec::new();
        if let Some(path) = socket.clone() {
            subscriptions.push(cx.on_app_quit(move |_, _| {
                server::remove(&path);
                async {}
            }));
        }
        Self {
            socket,
            tokens: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }
}

/// Who a call comes from: the Bot it works for, and whether it is that
/// Bot's own conversation (else a habit's run or a Bot Room run).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Caller {
    pub session: String,
    pub bot: String,
    pub own: bool,
    /// Set when the Bot is speaking inside a multi-Bot Room thread.
    pub room_session: Option<String>,
}

impl BenCodeApp {
    /// What a turn of `session_id` carries for `bencode app`: a Bot's own
    /// conversation or a habit's run (MonoCode: "App access is always
    /// enabled in this thread"), on this computer.
    ///
    /// Never for a turn on a machine: `bencode app` reaches a Unix socket
    /// here, and the host's SSH stdio carries no forward for it (a frame
    /// change, `PROTOCOL_VERSION`); the token would also sit in an
    /// environment other users of that machine may read. A Bot's chat and
    /// its habits' runs work from this computer's home folder, so they keep
    /// it, and their context names the projects on a machine as out of their
    /// tools' reach (`bots::projects_brief`).
    pub(crate) fn app_access_for(&mut self, session_id: &str, cwd: &str) -> Option<AppAccess> {
        if !self.has_app_access(session_id) {
            return None;
        }
        if crate::remote::is_remote(cwd) {
            log::warn!("a bot's turn on a machine runs without bencode app");
            return None;
        }
        let socket = self
            .app_access
            .socket
            .as_ref()?
            .to_string_lossy()
            .into_owned();
        let token = self
            .app_access
            .tokens
            .entry(session_id.to_string())
            .or_insert_with(|| crate::app_cli::random_hex(32))
            .clone();
        Some(AppAccess { socket, token })
    }

    /// Whether `session_id`'s turns get `bencode app`, while the socket is
    /// open: a worker's for `report.*` alone.
    pub(crate) fn has_app_access(&self, session_id: &str) -> bool {
        self.app_access.socket.is_some()
            && (self.app_caller(session_id).is_some() || self.worker_link(session_id).is_some())
    }

    /// MonoCode `monoOf`: the Bot a session works for.
    pub(crate) fn app_caller(&self, session_id: &str) -> Option<Caller> {
        if let Some(bot) = self.bot_for_session(session_id) {
            return Some(Caller {
                session: session_id.to_string(),
                bot: bot.id.clone(),
                own: true,
                room_session: None,
            });
        }
        if let Some(bot) = self.room_active_bot(session_id) {
            return Some(Caller {
                session: session_id.to_string(),
                bot: bot.to_string(),
                own: false,
                room_session: Some(session_id.to_string()),
            });
        }
        let bot = self.habit_run_bot(session_id)?;
        Some(Caller {
            session: session_id.to_string(),
            bot,
            own: false,
            room_session: None,
        })
    }

    /// One `bencode app` call: whose turn sent it, then the action.
    fn handle_app_call(&mut self, call: AppCall, cx: &mut Context<Self>) {
        let session = self
            .app_access
            .tokens
            .iter()
            .find(|(_, token)| crate::mcp::bridge::token_matches(token, &call.request.token))
            .map(|(session, _)| session.clone());
        let caller = session
            .as_deref()
            .and_then(|session| self.app_caller(session));
        // A session a Bot started, never one of the Bot's own.
        let worker = match &caller {
            None => session
                .as_deref()
                .and_then(|session| self.worker_link(session)),
            Some(_) => None,
        };
        let Some(running) = caller
            .as_ref()
            .map(|c| c.session.clone())
            .or_else(|| worker.as_ref().map(|w| w.session.clone()))
        else {
            call.fail("Connection revoked or unauthorized", false);
            return;
        };
        if !self.is_agent_running_in(&running) {
            call.fail(TURN_INACTIVE, false);
            return;
        }
        let action = call.request.action.clone();
        // A worker is never a habit's run: `running` is the caller's run.
        if self.habit_run_read_only(&running) && !crate::bots::habits::read_only_allows(&action) {
            call.fail(
                "This habit only looks: it cannot change anything. Suggest the work in your \
                 report, or with chat.card choices, instead.",
                true,
            );
            return;
        }
        let input = match call.request.input.as_object() {
            Some(input) => input.clone(),
            None => {
                call.fail("Input must be a JSON object", true);
                return;
            }
        };
        if let Err(error) = crate::app_cli::input::check_fields(&action, &input) {
            call.fail(error, true);
            return;
        }
        let Some(caller) = caller else {
            if let Some(worker) = worker {
                self.worker_call(worker, &action, input, call, cx);
            }
            return;
        };
        let domain = action.split('.').next().unwrap_or("");
        if caller.room_session.is_some() {
            match domain {
                "room" => {
                    self.room_call(caller, &action, input, call);
                    return;
                }
                "soul" if action == "soul.read" => {
                    self.bot_file_call(caller, &action, input, call, cx);
                    return;
                }
                "memory" if matches!(action.as_str(), "memory.read" | "memory.search") => {
                    self.bot_file_call(caller, &action, input, call, cx);
                    return;
                }
                "artifacts" | "notes" => {}
                _ => {
                    call.fail(
                        format!(
                            "Action `{action}` is disabled inside a Bot Room run; collaborate in the shared worktree using `room.mention`, `room.gate`, `room.done`, or `room.status`."
                        ),
                        true,
                    );
                    return;
                }
            }
        }
        match domain {
            "room" => call.fail(
                "`room.*` actions are only available inside a Bot Room run",
                true,
            ),
            "artifacts" => self.artifact_call(caller.session, call, cx),
            "soul" if !caller.own => {
                call.fail("Only a bot's own conversation can manage its soul", true)
            }
            "soul" | "memory" => self.bot_file_call(caller, &action, input, call, cx),
            "notes" => self.notes_call(caller, &action, &input, call, cx),
            "models" => {
                // What a thread it starts would list: its project's accounts.
                let cwd = self
                    .sessions
                    .iter()
                    .find(|s| s.id == caller.session)
                    .map(|s| s.cwd.clone())
                    .unwrap_or_default();
                call.answer(models_listing(&self.harnesses, |kind| {
                    self.project_account_id(kind, &cwd)
                }))
            }
            "habits" if !caller.own => {
                call.fail("Only a bot's own conversation can manage its habits", true)
            }
            "habits" => self.habits_call(caller, &action, input, call, cx),
            "board" if !caller.own => {
                call.fail("Only a bot's own conversation can manage its board", true)
            }
            "board" => self.board_call(caller, &action, input, call, cx),
            "sessions" | "worktrees" | "folders" => {
                self.bot_sessions_call(caller, &action, input, call, cx)
            }
            "chat" => self.chat_card_call(caller, input, call, cx),
            "report" => call.fail(
                "Only a session a bot started reports to it; answer with sessions.answer",
                false,
            ),
            _ => call.fail(format!("Unknown app action: {action}"), true),
        }
    }

    /// `soul.*` and `memory.*`: the Bot's files, off the UI thread; the
    /// views reload them after a change.
    fn bot_file_call(
        &mut self,
        caller: Caller,
        action: &str,
        input: Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = crate::app::bot_files::bot_files_dir(&caller.bot) else {
            call.fail("This bot's folder is unavailable", true);
            return;
        };
        let action = action.to_string();
        let writes = !matches!(
            action.as_str(),
            "soul.read" | "memory.read" | "memory.search"
        );
        let task = cx.background_executor().spawn(async move {
            if action.starts_with("soul.") {
                crate::app_cli::memory::soul(&dir, &action, &input)
            } else {
                crate::app_cli::memory::memory(&dir, &action, &input, jiff::Zoned::now())
            }
        });
        let bot = caller.bot;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let ok = result.is_ok();
            match result {
                Ok(value) => call.answer(value),
                Err(error) => call.fail(error, true),
            }
            if !(ok && writes) {
                return;
            }
            let landed = this.update(cx, |this, cx| this.bot_files_changed(&bot, cx));
            if let Err(err) = landed {
                log::debug!("bot files changed after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// `notes.*`, on the database thread.
    fn notes_call(
        &mut self,
        caller: Caller,
        action: &str,
        input: &Map<String, Value>,
        call: AppCall,
        cx: &mut Context<Self>,
    ) {
        let parsed = match crate::app_cli::notes::parse(action, input) {
            Ok(parsed) => parsed,
            Err(error) => {
                call.fail(error, true);
                return;
            }
        };
        let writes = matches!(parsed, crate::app_cli::notes::Call::Write(_));
        // A Bot works from the home folder, no one project.
        let cwd = self
            .sessions
            .iter()
            .find(|s| s.id == caller.session)
            .map(|s| s.work_dir().to_string())
            .filter(|cwd| {
                !self.is_bot_session(&caller.session) && crate::app::notes::is_project_folder(cwd)
            });
        let request_id = call.request.request_id.clone();
        self.db_then(
            cx,
            move |db| {
                crate::app_cli::notes::run(
                    db,
                    &parsed,
                    &caller.session,
                    cwd.as_deref(),
                    &request_id,
                )
            },
            move |this, result, cx| {
                match result {
                    Ok(value) => call.answer(value),
                    Err(err) => call.fail(format!("{err:#}"), true),
                }
                if writes {
                    this.reload_notes(cx);
                }
            },
        );
    }
}

/// MonoCode `models.list`: the permission modes and every harness's
/// models with their settings, from the catalog of `account_for`'s account.
fn models_listing(
    installed: &[bencode_core::harness::HarnessInfo],
    account_for: impl Fn(HarnessKind) -> String,
) -> Value {
    let modes: Vec<Value> = crate::ui::composer::permission_modes()
        .iter()
        .map(|(mode, label, hint, _)| json!({ "id": mode.id(), "label": label, "description": hint }))
        .collect();
    let harnesses: Vec<Value> = crate::harness::ALL_HARNESSES
        .iter()
        .map(|kind: &HarnessKind| {
            let available = installed
                .iter()
                .any(|info| info.id == kind.id() && info.available);
            let account = account_for(*kind);
            let models: Vec<Value> = catalog::models_for_account(*kind, Some(&account))
                .iter()
                .map(|model| {
                    let settings: Vec<Value> = model
                        .settings
                        .iter()
                        .map(|setting| {
                            json!({
                                "id": setting.id,
                                "label": setting.label,
                                "default": setting.default,
                                "options": setting
                                    .options
                                    .iter()
                                    .map(|(value, label)| json!({ "value": value, "label": label }))
                                    .collect::<Vec<_>>(),
                            })
                        })
                        .collect();
                    json!({ "id": model.key, "name": model.label, "settings": settings })
                })
                .collect();
            json!({ "id": kind.id(), "available": available, "models": models })
        })
        .collect();
    json!({ "runtimeModes": modes, "harnesses": harnesses })
}
