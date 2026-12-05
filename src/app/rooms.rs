//! Bot Rooms runtime: CRUD for room definitions (`settings.bot_rooms`),
//! multi-Bot turn orchestration on a shared worktree (`RoomRunState`),
//! `bencode app room.*` handlers, human approval gates (`room.gate`), and
//! interactive `@Bot` user follow-ups.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use bencode_ui::forms::TextInput;
use gpui::{Context, Entity, Window};
use serde_json::{Map, Value, json};

use super::agent::{RoomTurnOverride, TurnInput, start_turn};
use super::app_calls::Caller;
use super::{BenCodeApp, PermissionMode, now_ms, text_input, unique_id};
use crate::app_cli::server::AppCall;
use crate::bots::rooms::{
    BotRoom, DEFAULT_TURN_BUDGET, GATE_KEY, MAX_MEMBERS, MAX_TURN_BUDGET, MIN_TURN_BUDGET,
    PersistedAutomationLink, QueuedRoomTurn, RoomGate, RoomGateResolution, RoomMember,
    RoomRunState, RoomRunStatus, SPEAKER_KEY, TURN_PROMPT_KEY, bot_label, build_room_brief,
    build_room_delta, delete_run_state, enqueue_handoff, load_all_run_states, parse_user_mentions,
    save_run_state,
};
use crate::db::{Block, LinkedWorkItem, RunStatus};
use crate::harness::{DoneStatus, catalog};
use crate::ui::region::Region;

/// Draft state for the New / Edit Bot Room dialog.
pub struct RoomEditorState {
    /// `None` while creating a new room; `Some(id)` while editing.
    pub id: Option<String>,
    pub name_input: Entity<TextInput>,
    pub description_input: Entity<TextInput>,
    pub members: Vec<RoomMember>,
    pub role_inputs: HashMap<String, Entity<TextInput>>,
    pub entry_bot_id: String,
    pub turn_budget: u32,
    pub require_gate_before_external: bool,
    pub error: Option<String>,
}

enum RoomPersistOp {
    Save(PathBuf, Box<RoomRunState>),
    Delete(PathBuf, String),
}

struct BotRuntime {
    harness: String,
    model: String,
    model_settings: Option<Map<String, Value>>,
    provider_account_id: Option<String>,
    permission_mode: Option<PermissionMode>,
}

/// App-level state for Bot Rooms.
#[derive(Default)]
pub struct RoomsState {
    /// Active and historical room runs keyed by `session_id`.
    pub runs: HashMap<String, RoomRunState>,
    /// Currently open New / Edit Room dialog, if any.
    pub editor: Option<RoomEditorState>,
    /// Room id waiting on delete confirmation.
    pub pending_delete: Option<String>,
    /// `(bot_id, soul_hash, memory_hash)` carried by the currently running
    /// turn of `session_id`, recorded into `MemberSession.handed` on settle.
    pending_handed: HashMap<String, (String, String, String)>,
    /// Single FIFO writer channel so successive room-state saves/deletes
    /// always land on disk in exact call order.
    persist_tx: Option<mpsc::Sender<RoomPersistOp>>,
}

impl RoomsState {
    fn send_persist(&mut self, op: RoomPersistOp) {
        if self.persist_tx.is_none() {
            let (tx, rx) = mpsc::channel::<RoomPersistOp>();
            if let Err(err) = std::thread::Builder::new()
                .name("bencode-room-writer".into())
                .spawn(move || {
                    for op in rx {
                        match op {
                            RoomPersistOp::Save(data_dir, state) => {
                                if let Err(err) = save_run_state(&data_dir, &state) {
                                    log::error!(
                                        "could not save room run state {}: {err:#}",
                                        state.session_id
                                    );
                                }
                            }
                            RoomPersistOp::Delete(data_dir, id) => {
                                if let Err(err) = delete_run_state(&data_dir, &id) {
                                    log::warn!("could not delete room run state {id}: {err:#}");
                                }
                            }
                        }
                    }
                })
            {
                log::error!("could not start room state writer thread: {err:#}");
                return;
            }
            self.persist_tx = Some(tx);
        }
        if let Some(tx) = &self.persist_tx
            && let Err(err) = tx.send(op)
        {
            log::error!("room state writer channel closed: {err}");
        }
    }
}

/// Restrictiveness rank for [`PermissionMode`]; higher is more permissive.
fn permission_rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Supervised => 0,
        PermissionMode::AutoAcceptEdits => 1,
        PermissionMode::Auto => 2,
        PermissionMode::FullAccess => 3,
    }
}

/// Caps `requested` so a Bot inside a Room can never escalate above the
/// thread / automation's configured `ceiling`.
pub(crate) fn cap_permission_mode(
    requested: PermissionMode,
    ceiling: PermissionMode,
) -> PermissionMode {
    if permission_rank(requested) <= permission_rank(ceiling) {
        requested
    } else {
        ceiling
    }
}

impl BenCodeApp {
    /// Loads persisted room run states off the UI thread at launch.
    pub(crate) fn load_room_runs(&mut self, cx: &mut Context<Self>) {
        let Some(data_dir) = crate::storage::data_dir() else {
            return;
        };
        let task = cx
            .background_executor()
            .spawn(async move { load_all_run_states(&data_dir) });
        cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let landed = this.update(cx, |app, cx| {
                let mut changed = false;
                for mut state in loaded {
                    // Keep all persisted room runs even when their thread is
                    // older than the initial launch window and loaded lazily
                    // later; deleted threads clean up their file in
                    // `remove_room_run_state`.
                    if app.rooms.runs.contains_key(&state.session_id) {
                        continue;
                    }
                    // A turn left `Running` across a restart is no longer live;
                    // clear its active speaker so the user can resume or reply.
                    if state.status == RoomRunStatus::Running
                        && !app.is_agent_running_in(&state.session_id)
                    {
                        state.active_bot_id = None;
                        state.queue.clear();
                        state.status = RoomRunStatus::Done {
                            summary: Some("Interrupted when BenCode restarted.".into()),
                        };
                    }
                    app.rooms.runs.insert(state.session_id.clone(), state);
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            });
            if let Err(err) = landed {
                log::debug!("room runs loaded after app drop: {err:#}");
            }
        })
        .detach();
    }

    pub(crate) fn persist_room_run(&mut self, session_id: &str) {
        let Some(state) = self
            .rooms
            .runs
            .get(session_id)
            .map(RoomRunState::clone_for_disk)
        else {
            return;
        };
        let Some(data_dir) = crate::storage::data_dir() else {
            return;
        };
        self.rooms
            .send_persist(RoomPersistOp::Save(data_dir, Box::new(state)));
    }

    pub(crate) fn remove_room_run_state(&mut self, session_id: &str) {
        self.rooms.runs.remove(session_id);
        self.rooms.pending_handed.remove(session_id);
        let Some(data_dir) = crate::storage::data_dir() else {
            return;
        };
        self.rooms
            .send_persist(RoomPersistOp::Delete(data_dir, session_id.to_string()));
    }

    pub fn room_by_id(&self, id: &str) -> Option<&BotRoom> {
        self.settings.bot_rooms.iter().find(|r| r.id == id)
    }

    pub fn is_room_run(&self, session_id: &str) -> bool {
        self.rooms.runs.contains_key(session_id)
    }

    pub fn room_active_bot(&self, session_id: &str) -> Option<&str> {
        self.rooms
            .runs
            .get(session_id)
            .and_then(|r| r.active_bot_id.as_deref())
    }

    pub fn room_mcp_read_only(&self, session_id: &str) -> bool {
        self.rooms
            .runs
            .get(session_id)
            .is_some_and(RoomRunState::mcp_read_only)
    }

    pub(crate) fn record_room_provider_session(
        &mut self,
        session_id: &str,
        bot_id: &str,
        provider_session_id: String,
    ) {
        if let Some(state) = self.rooms.runs.get_mut(session_id) {
            state.member_mut(bot_id).provider_session_id = Some(provider_session_id);
        }
    }

    // -------------------------------------------------------------------------
    // Room Editor CRUD (UI dialog)
    // -------------------------------------------------------------------------

    pub fn open_new_room_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name_input = text_input(window, cx, "Backend Squad");
        let description_input = text_input(window, cx, "e.g. Codex implements, Claude reviews");
        // Pre-select the first two bots if available for quick setup.
        let mut members = Vec::new();
        let mut role_inputs = HashMap::new();
        for (ix, bot) in self.settings.bots.iter().take(2).enumerate() {
            let role = match ix {
                0 => "Implement & test",
                _ => "Review diff & edge cases",
            };
            let input = text_input(window, cx, "Role in this room (optional)");
            input.update(cx, |field, cx| field.set_text(role, cx));
            role_inputs.insert(bot.id.clone(), input);
            members.push(RoomMember {
                bot_id: bot.id.clone(),
                role: role.to_string(),
            });
        }
        let entry_bot_id = members
            .first()
            .map(|m| m.bot_id.clone())
            .unwrap_or_default();
        self.rooms.editor = Some(RoomEditorState {
            id: None,
            name_input,
            description_input,
            members,
            role_inputs,
            entry_bot_id,
            turn_budget: DEFAULT_TURN_BUDGET,
            require_gate_before_external: true,
            error: None,
        });
        cx.notify();
    }

    pub fn open_edit_room_editor(
        &mut self,
        room_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.room_by_id(room_id).cloned() else {
            return;
        };
        let name_input = text_input(window, cx, "Backend Squad");
        name_input.update(cx, |field, cx| field.set_text(&room.name, cx));
        let description_input = text_input(window, cx, "e.g. Codex implements, Claude reviews");
        description_input.update(cx, |field, cx| field.set_text(&room.description, cx));
        let mut role_inputs = HashMap::new();
        for member in &room.members {
            let input = text_input(window, cx, "Role in this room (optional)");
            input.update(cx, |field, cx| field.set_text(&member.role, cx));
            role_inputs.insert(member.bot_id.clone(), input);
        }
        let turn_budget = room.clamped_budget();
        self.rooms.editor = Some(RoomEditorState {
            id: Some(room.id),
            name_input,
            description_input,
            members: room.members,
            role_inputs,
            entry_bot_id: room.entry_bot_id,
            turn_budget,
            require_gate_before_external: room.require_gate_before_external,
            error: None,
        });
        cx.notify();
    }

    pub fn close_room_editor(&mut self, cx: &mut Context<Self>) {
        self.rooms.editor = None;
        cx.notify();
    }

    pub fn toggle_room_editor_member(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Create input outside mutable borrow of `self.rooms.editor` if needed.
        let needs_input = self.rooms.editor.as_ref().is_some_and(|ed| {
            !ed.members.iter().any(|m| m.bot_id == bot_id)
                && ed.members.len() < MAX_MEMBERS
                && !ed.role_inputs.contains_key(bot_id)
        });
        let new_input = needs_input.then(|| text_input(window, cx, "Role in this room (optional)"));
        let Some(editor) = self.rooms.editor.as_mut() else {
            return;
        };
        if let Some(pos) = editor.members.iter().position(|m| m.bot_id == bot_id) {
            editor.members.remove(pos);
            if editor.entry_bot_id == bot_id {
                editor.entry_bot_id = editor
                    .members
                    .first()
                    .map(|m| m.bot_id.clone())
                    .unwrap_or_default();
            }
        } else if editor.members.len() < MAX_MEMBERS {
            if let Some(input) = new_input {
                editor.role_inputs.insert(bot_id.to_string(), input);
            }
            editor.members.push(RoomMember {
                bot_id: bot_id.to_string(),
                role: String::new(),
            });
            if editor.entry_bot_id.is_empty() {
                editor.entry_bot_id = bot_id.to_string();
            }
        }
        editor.error = None;
        cx.notify();
    }

    pub fn set_room_editor_entry(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        if let Some(editor) = self.rooms.editor.as_mut() {
            editor.entry_bot_id = bot_id.to_string();
            cx.notify();
        }
    }

    pub fn step_room_editor_budget(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some(editor) = self.rooms.editor.as_mut() {
            let next = (editor.turn_budget as i32 + delta)
                .clamp(MIN_TURN_BUDGET as i32, MAX_TURN_BUDGET as i32)
                as u32;
            editor.turn_budget = next;
            cx.notify();
        }
    }

    pub fn set_room_editor_gate(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(editor) = self.rooms.editor.as_mut() {
            editor.require_gate_before_external = on;
            cx.notify();
        }
    }

    pub fn save_room_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.rooms.editor.as_ref() else {
            return;
        };
        let name = editor.name_input.read(cx).text().trim().to_string();
        let description = editor.description_input.read(cx).text().trim().to_string();
        let members: Vec<RoomMember> = editor
            .members
            .iter()
            .map(|m| {
                let role = editor
                    .role_inputs
                    .get(&m.bot_id)
                    .map(|input| input.read(cx).text().trim().to_string())
                    .unwrap_or_else(|| m.role.clone());
                RoomMember {
                    bot_id: m.bot_id.clone(),
                    role,
                }
            })
            .collect();
        let existing_extra = editor
            .id
            .as_deref()
            .and_then(|id| self.room_by_id(id))
            .map(|r| (r.session_id.clone(), r.extra.clone()))
            .unwrap_or_default();
        let room = BotRoom {
            id: editor.id.clone().unwrap_or_else(|| unique_id("room")),
            name,
            description,
            members,
            entry_bot_id: editor.entry_bot_id.clone(),
            turn_budget: editor.turn_budget.clamp(MIN_TURN_BUDGET, MAX_TURN_BUDGET),
            require_gate_before_external: editor.require_gate_before_external,
            session_id: existing_extra.0,
            extra: existing_extra.1,
        };
        if let Err(err) = room.validate(&self.settings.bots) {
            if let Some(editor) = self.rooms.editor.as_mut() {
                editor.error = Some(err);
            }
            cx.notify();
            return;
        }
        self.rooms.editor = None;
        self.update_bot_rooms(
            |rooms| {
                if let Some(slot) = rooms.iter_mut().find(|existing| existing.id == room.id) {
                    *slot = room;
                } else {
                    rooms.push(room);
                }
            },
            cx,
        );
    }

    pub fn request_delete_room(&mut self, room_id: &str, cx: &mut Context<Self>) {
        self.rooms.pending_delete = Some(room_id.to_string());
        cx.notify();
    }

    pub fn confirm_delete_room(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.rooms.pending_delete.take() else {
            return;
        };
        self.update_bot_rooms(|rooms| rooms.retain(|r| r.id != id), cx);
    }

    // -------------------------------------------------------------------------
    // Room Run Orchestration (Automation Trigger & User Messages)
    // -------------------------------------------------------------------------

    /// Starts a multi-Bot Room run for an Automation (scheduled, manual or
    /// Backlog/Jira/GitHub event trigger) on the thread `session_id` (which
    /// already has its shared worktree and linked work item).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_room_automation_run(
        &mut self,
        auto_id: &str,
        room_id: &str,
        turn_budget_override: Option<u32>,
        session_id: &str,
        run_id: &str,
        display_text: String,
        prompt_text: String,
        untrusted_suffix: Option<String>,
        link: Option<LinkedWorkItem>,
        cx: &mut Context<Self>,
    ) {
        let Some(room) = self.room_by_id(room_id).cloned() else {
            let reason = format!("Bot Room `{room_id}` no longer exists.");
            log::warn!("automation {auto_id}: {reason}");
            let run = run_id.to_string();
            self.db_write("close automation run", move |db| {
                db.finish_automation_run(&run, RunStatus::Failed, Some(&reason))
            });
            self.refresh_automations(cx);
            return;
        };
        if let Err(err) = room.validate(&self.settings.bots) {
            log::warn!("automation {auto_id}: room `{}` invalid: {err}", room.name);
            let run = run_id.to_string();
            self.db_write("close automation run", move |db| {
                db.finish_automation_run(&run, RunStatus::Failed, Some(&err))
            });
            self.refresh_automations(cx);
            return;
        }
        if let Some(link) = link {
            let unlinked = self
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .is_some_and(|s| s.linked_work_item.is_none());
            if unlinked {
                self.set_session_link(session_id, Some(link), cx);
            }
        }
        let now = now_ms();
        let persisted_link = PersistedAutomationLink {
            run_id: run_id.to_string(),
            automation_id: auto_id.to_string(),
            started_at: now,
        };
        let mut state = RoomRunState::new(
            session_id.to_string(),
            &room,
            turn_budget_override,
            true,
            Some(persisted_link),
        );
        // Show the initial trigger / instruction block cleanly in the thread.
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            start_turn(session, &display_text, now, &[]);
        }
        self.persist_session(session_id);

        let expanded_prompt = self.expand_room_user_directives(session_id, &prompt_text);
        let entry = state.entry_bot_id.clone();
        state.queue.push_back(QueuedRoomTurn {
            bot_id: entry,
            from_bot_id: None,
            message: expanded_prompt,
            untrusted_suffix,
            attachments: Vec::new(),
            plan: false,
        });
        self.rooms.runs.insert(session_id.to_string(), state);
        self.persist_room_run(session_id);

        let (run, thread) = (run_id.to_string(), session_id.to_string());
        self.db_write("start automation run", move |db| {
            db.start_automation_run(&run, &thread, now)
        });
        self.dispatch_next_room_turn(session_id, cx);
        self.refresh_automations(cx);
    }

    /// Expands `/skill`, `@file`, and `@note/<slug>` on a user-authored or
    /// automation-authored prompt (never on `<room_delta>` or untrusted ticket
    /// payloads).
    fn expand_room_user_directives(&self, session_id: &str, typed: &str) -> String {
        let expanded = self.apply_skills(typed);
        let expanded = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .filter(|s| self.project_files.root == s.work_dir())
            .map(|_| {
                let index = self.project_files.mentions.borrow().clone();
                crate::ui::composer::mentions::spell_out_mentions(&expanded, &index)
            })
            .unwrap_or(expanded);
        super::notes::apply_notes_to_turn(&expanded, &self.notes.items)
    }

    /// Handles a user message typed into the composer of an existing Room
    /// thread: queues it if a Bot is currently running, else routes to
    /// `@BotName` mentions in order (or defaults to the gate speaker / last
    /// speaker / entry Bot), preserving attachments, card, plan mode,
    /// `agent_prompt` and `untrusted_suffix`.
    pub(crate) fn send_room_user_message(
        &mut self,
        session_id: &str,
        input: TurnInput,
        cx: &mut Context<Self>,
    ) {
        if self.is_agent_running_in(session_id) {
            self.thread_mut(session_id).queue.push(input);
            cx.notify();
            return;
        }
        if let Some(why) = self.turn_blocked(session_id) {
            log::warn!("room thread {session_id} {why}; prompt kept in paused queue");
            let thread = self.thread_mut(session_id);
            thread.queue.push(input);
            thread.queue_paused = true;
            cx.notify();
            return;
        }
        let Some(state) = self.rooms.runs.get(session_id).cloned() else {
            return;
        };
        let now = now_ms();
        // Resolve any open gate as superseded by user feedback (external write
        // lock stays as-is unless user explicitly clicks Approve).
        if let Some(gate) = state.waiting_gate().cloned() {
            self.stamp_gate_resolution(
                session_id,
                &gate.gate_id,
                RoomGateResolution {
                    choice: "User replied".into(),
                    approved: false,
                    at: now,
                },
            );
        }
        let mentioned = parse_user_mentions(&input.text, &state.members, &self.settings.bots);
        let targets: Vec<String> = if !mentioned.is_empty() {
            mentioned
        } else if let Some(gate) = state.waiting_gate() {
            vec![gate.bot_id.clone()]
        } else {
            let last_speaker = self
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .and_then(|s| {
                    s.blocks.iter().rev().find_map(|b| {
                        b.extra
                            .get(SPEAKER_KEY)
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                })
                .filter(|id| state.members.iter().any(|m| m.bot_id == *id));
            vec![last_speaker.unwrap_or_else(|| state.entry_bot_id.clone())]
        };

        // Expand user directives and compose any composer card before queueing.
        let typed = input.agent_prompt.as_deref().unwrap_or(&input.text);
        let expanded = self.expand_room_user_directives(session_id, typed);
        let effective_message = match (&input.agent_prompt, &input.card) {
            (Some(_), _) => expanded,
            (None, Some(card)) => card.agent_prompt(&expanded),
            (None, None) => expanded,
        };

        // Append the user's visible message once to the transcript, keeping
        // card metadata, extra fields and attachments intact.
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            start_turn(session, &input.text, now, &input.attachments);
            if let Some(block) = session
                .blocks
                .last_mut()
                .filter(|b| b.role == "user")
                .map(Arc::make_mut)
            {
                if let Some(card) = &input.card {
                    card.stamp(block);
                }
                block
                    .extra
                    .extend(input.extra.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
        self.persist_session(session_id);

        if let Some(run_state) = self.rooms.runs.get_mut(session_id) {
            // Interactive follow-up: ensure enough budget for the addressed bots
            // plus a few hand-offs.
            let needed = run_state.turns_used + targets.len().max(2) as u32;
            if run_state.turn_budget < needed {
                run_state.turn_budget = needed.min(MAX_TURN_BUDGET);
            }
            // User is actively steering now; keep external write lock unless
            // explicitly unlocked or interactive.
            run_state.status = RoomRunStatus::Running;
            run_state.pending_done = None;
            run_state.pending_gate = None;
            for target in targets {
                run_state.queue.push_back(QueuedRoomTurn {
                    bot_id: target,
                    from_bot_id: None,
                    message: effective_message.clone(),
                    untrusted_suffix: input.untrusted_suffix.clone(),
                    attachments: input.attachments.clone(),
                    plan: input.plan,
                });
            }
        }
        self.persist_room_run(session_id);
        self.dispatch_next_room_turn(session_id, cx);
    }

    /// Pops the next queued Bot turn for `session_id` and launches it via
    /// `send_turn` with a `RoomTurnOverride`.
    pub(crate) fn dispatch_next_room_turn(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.is_agent_running_in(session_id) {
            return;
        }
        let next = match self.rooms.runs.get_mut(session_id) {
            Some(state) => {
                if state.turns_used >= state.turn_budget {
                    state.status = RoomRunStatus::BudgetReached;
                    state.active_bot_id = None;
                    state.queue.clear();
                    self.persist_room_run(session_id);
                    self.finish_room_automation_run(session_id, RunStatus::Succeeded, None, cx);
                    cx.notify();
                    return;
                }
                state.queue.pop_front()
            }
            None => return,
        };
        let Some(turn) = next else {
            return;
        };
        let Some(bot) = self.bot(&turn.bot_id).cloned() else {
            self.fail_room_run(
                session_id,
                format!("Member bot `{}` was deleted.", turn.bot_id),
                cx,
            );
            return;
        };
        if let Some(why) = self.turn_blocked(session_id) {
            self.fail_room_run(
                session_id,
                format!("Could not start @{}: {why}", bot.display_name()),
                cx,
            );
            return;
        }
        let Some((work_dir, branch, blocks_snapshot, session_mode)) =
            self.sessions.iter().find(|s| s.id == session_id).map(|s| {
                (
                    s.work_dir().to_string(),
                    s.branch.clone(),
                    s.blocks.clone(),
                    self.session_permission_mode(Some(s)),
                )
            })
        else {
            self.fail_room_run(
                session_id,
                "The room thread is no longer loaded.".into(),
                cx,
            );
            return;
        };
        let BotRuntime {
            harness,
            model,
            model_settings,
            provider_account_id: account_id,
            permission_mode: bot_mode,
        } = self.resolve_bot_runtime(&bot, &work_dir);
        // Never allow a Bot's own session mode to escalate above the thread or
        // automation's configured permission mode.
        let permission_mode =
            bot_mode.map_or(session_mode, |mode| cap_permission_mode(mode, session_mode));

        let state = self.rooms.runs.get(session_id).cloned().unwrap();
        let member_session = state.member_state.get(&bot.id).cloned().unwrap_or_default();
        let provider_session_id = member_session.provider_session_id.clone();

        // Build Bot standing context (`SOUL.md` + `MEMORY.md`) once per
        // provider session (or when hashes change).
        let files = self.bot_turn_files(&bot.id);
        let rules_in_system = crate::bots::system_instructions_supported(&harness);
        let app_cli = self
            .app_access
            .socket
            .is_some()
            .then(crate::app_cli::command);
        let system_prompt = if rules_in_system {
            Some(crate::bots::bot_rules(
                &bot.display_name(),
                &self.bot_projects(&bot),
                app_cli.as_deref(),
            ))
        } else {
            None
        };
        let (soul, memory) = self.bot_context_parts(
            &bot,
            &files,
            self.app_access.socket.is_some(),
            rules_in_system,
        );
        let soul_hash = crate::bots::context_hash(&soul);
        let memory_hash = files.memory_hash.clone();
        let plan = crate::bots::plan_context(
            member_session.handed.as_ref(),
            provider_session_id.as_deref().filter(|s| !s.is_empty()),
            &soul_hash,
            &memory_hash,
        );
        let standing_ctx = if plan.any() {
            self.rooms.pending_handed.insert(
                session_id.to_string(),
                (bot.id.clone(), soul_hash, memory_hash),
            );
            crate::bots::turn_context(plan, &soul, &memory)
        } else {
            String::new()
        };

        let room_brief = build_room_brief(
            &state,
            &bot.id,
            &work_dir,
            branch.as_deref(),
            &self.settings.bots,
            !member_session.briefed,
        );
        let delta = build_room_delta(&blocks_snapshot, member_session.last_seen_block_idx);
        let handoff_note = match &turn.from_bot_id {
            Some(from_id) => format!(
                "Hand-off from @{}: {}",
                bot_label(from_id, &self.settings.bots),
                turn.message
            ),
            None => turn.message.clone(),
        };

        let agent_prompt = [standing_ctx, room_brief, delta, handoff_note]
            .into_iter()
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        // Mark this bot active before `send_turn` so `app_access_for` sees
        // `room_active_bot(session_id) == Some(&bot.id)`!
        if let Some(run_state) = self.rooms.runs.get_mut(session_id) {
            run_state.active_bot_id = Some(bot.id.clone());
            run_state.turns_used += 1;
            run_state.status = RoomRunStatus::Running;
            run_state.pending_done = None;
            run_state.pending_gate = None;
            run_state.member_mut(&bot.id).briefed = true;
            run_state.member_mut(&bot.id).provider_account_id = account_id.clone();
        }
        self.persist_room_run(session_id);

        let mut extra = Map::new();
        extra.insert("internal".into(), Value::Bool(true));
        extra.insert(TURN_PROMPT_KEY.into(), Value::Bool(true));
        extra.insert(SPEAKER_KEY.into(), json!(bot.id));

        let handoff_from_name = turn
            .from_bot_id
            .as_deref()
            .map(|id| bot_label(id, &self.settings.bots));

        let input = TurnInput {
            text: format!("@{} turn", bot.display_name()),
            attachments: turn.attachments,
            plan: turn.plan,
            agent_prompt: Some(agent_prompt),
            untrusted_suffix: turn.untrusted_suffix,
            extra,
            unattended: state.unattended,
            room_override: Some(RoomTurnOverride {
                bot_id: bot.id.clone(),
                bot_name: bot.display_name(),
                handoff_from: turn.from_bot_id,
                handoff_from_name,
                harness,
                model,
                model_settings,
                provider_session_id,
                provider_account_id: account_id,
                permission_mode: Some(permission_mode),
                system_prompt,
            }),
            ..Default::default()
        };
        self.send_turn(session_id, input, cx);

        // Guard against any quiet early return inside `send_turn`: if no live
        // run started and the room wasn't already transitioned to Failed,
        // settle it cleanly so it never stays stuck in `Running`.
        if !self.is_agent_running_in(session_id)
            && self
                .rooms
                .runs
                .get(session_id)
                .is_some_and(|s| s.status == RoomRunStatus::Running)
        {
            self.fail_room_run(
                session_id,
                format!("Could not start @{} turn.", bot.display_name()),
                cx,
            );
        }
    }

    /// Resolves runtime config for a Bot from its own session (falling back to
    /// the app default, never forcing a higher permission mode when the Bot has
    /// no session yet).
    fn resolve_bot_runtime(&self, bot: &crate::bots::Bot, cwd: &str) -> BotRuntime {
        if let Some(session_id) = bot.session_id.as_deref()
            && let Some(session) = self.sessions.iter().find(|s| s.id == session_id)
            && !session.harness.is_empty()
            && !session.model.is_empty()
        {
            let permission_mode = session
                .runtime_mode
                .as_deref()
                .and_then(PermissionMode::from_id);
            let provider_account_id = session.provider_account_id.clone().or_else(|| {
                crate::harness::HarnessKind::from_id(&session.harness)
                    .map(|kind| self.project_account_id(kind, cwd))
                    .filter(|id| !id.is_empty())
            });
            return BotRuntime {
                harness: session.harness.clone(),
                model: session.model.clone(),
                model_settings: session.model_settings.clone(),
                provider_account_id,
                permission_mode,
            };
        }
        let model = self
            .settings
            .default_model
            .clone()
            .filter(|m| catalog::harness_of(m).is_some())
            .unwrap_or_else(|| catalog::default_model(&self.harnesses).key);
        let harness = catalog::harness_of(&model)
            .map(|h| h.id().to_string())
            .unwrap_or_else(|| "claude".to_string());
        let provider_account_id = crate::harness::HarnessKind::from_id(&harness)
            .map(|kind| self.project_account_id(kind, cwd))
            .filter(|id| !id.is_empty());
        BotRuntime {
            harness,
            model,
            model_settings: None,
            provider_account_id,
            permission_mode: None,
        }
    }

    /// Called when one Bot's turn in a Room thread finishes. Returns `true` if
    /// the Room dispatched another turn or is still waiting on a gate.
    pub(crate) fn on_room_turn_settled(
        &mut self,
        session_id: &str,
        outcome: Option<DoneStatus>,
        accepted: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let block_count = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map_or(0, |s| s.blocks.len());

        // Record handed SOUL/MEMORY hashes for the speaking Bot.
        let carried = self.rooms.pending_handed.remove(session_id);
        let Some(state) = self.rooms.runs.get_mut(session_id) else {
            return false;
        };
        let finished_bot = state.active_bot_id.take();
        if let Some(ref bot_id) = finished_bot {
            let member = state.member_mut(bot_id);
            member.last_seen_block_idx = block_count;
            if accepted
                && let Some((carried_bot, soul_hash, memory_hash)) = carried
                && carried_bot == *bot_id
            {
                member.handed = Some(crate::bots::Handed {
                    provider: member.provider_session_id.clone(),
                    context_hash: soul_hash,
                    memory_hash,
                });
            }
        }

        // Failure / cancellation stops the squad cleanly.
        if matches!(
            outcome,
            Some(DoneStatus::Failed | DoneStatus::Cancelled) | None
        ) {
            let status = match outcome {
                Some(DoneStatus::Cancelled) => RunStatus::Cancelled,
                _ => RunStatus::Failed,
            };
            let err = if status == RunStatus::Cancelled {
                "Room turn cancelled."
            } else {
                "A bot turn in the room failed."
            };
            state.queue.clear();
            state.pending_gate = None;
            state.pending_done = None;
            state.status = if status == RunStatus::Cancelled {
                RoomRunStatus::Done {
                    summary: Some(err.into()),
                }
            } else {
                RoomRunStatus::Failed { error: err.into() }
            };
            self.persist_room_run(session_id);
            self.finish_room_automation_run(session_id, status, Some(err), cx);
            return false;
        }

        // Gate requested during the turn takes priority and pauses the squad.
        if let Some(gate) = state.pending_gate.take() {
            state.queue.clear();
            state.status = RoomRunStatus::WaitingGate { gate: gate.clone() };
            self.persist_room_run(session_id);
            self.push_room_gate_block(session_id, &gate);
            self.persist_session(session_id);
            cx.notify();
            return true;
        }

        // Explicit `room.done`.
        if let Some(summary) = state.pending_done.take() {
            state.queue.clear();
            state.status = RoomRunStatus::Done {
                summary: (!summary.is_empty()).then_some(summary),
            };
            self.persist_room_run(session_id);
            self.finish_room_automation_run(session_id, RunStatus::Succeeded, None, cx);
            return false;
        }

        // More hand-offs queued?
        if !state.queue.is_empty() {
            if state.turns_used >= state.turn_budget {
                state.queue.clear();
                state.status = RoomRunStatus::BudgetReached;
                self.persist_room_run(session_id);
                self.finish_room_automation_run(session_id, RunStatus::Succeeded, None, cx);
                return false;
            }
            self.persist_room_run(session_id);
            self.dispatch_next_room_turn(session_id, cx);
            return true;
        }

        // No further mention -> natural completion.
        state.status = RoomRunStatus::Done { summary: None };
        self.persist_room_run(session_id);
        self.finish_room_automation_run(session_id, RunStatus::Succeeded, None, cx);
        false
    }

    pub(crate) fn on_room_turn_failed(
        &mut self,
        session_id: &str,
        error: &str,
        cx: &mut Context<Self>,
    ) {
        self.fail_room_run(session_id, error.to_string(), cx);
    }

    pub(crate) fn on_room_turn_stopped(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.rooms.pending_handed.remove(session_id);
        if let Some(state) = self.rooms.runs.get_mut(session_id) {
            state.active_bot_id = None;
            state.queue.clear();
            state.pending_gate = None;
            state.pending_done = None;
            state.status = RoomRunStatus::Done {
                summary: Some("Stopped by user.".into()),
            };
        }
        self.persist_room_run(session_id);
        self.finish_room_automation_run(
            session_id,
            RunStatus::Cancelled,
            Some("Stopped by user."),
            cx,
        );
    }

    fn fail_room_run(&mut self, session_id: &str, error: String, cx: &mut Context<Self>) {
        self.rooms.pending_handed.remove(session_id);
        if let Some(state) = self.rooms.runs.get_mut(session_id) {
            state.active_bot_id = None;
            state.queue.clear();
            state.pending_gate = None;
            state.pending_done = None;
            state.status = RoomRunStatus::Failed {
                error: error.clone(),
            };
        }
        self.persist_room_run(session_id);
        self.finish_room_automation_run(session_id, RunStatus::Failed, Some(&error), cx);
        cx.notify();
    }

    fn finish_room_automation_run(
        &mut self,
        session_id: &str,
        status: RunStatus,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self
            .rooms
            .runs
            .get_mut(session_id)
            .and_then(|s| s.automation.take())
        else {
            return;
        };
        let run_id = link.run_id;
        let err = error.map(str::to_string);
        self.db_write("close room automation run", move |db| {
            db.finish_automation_run(&run_id, status, err.as_deref())
        });
        self.persist_room_run(session_id);
        self.refresh_automations(cx);
    }

    // -------------------------------------------------------------------------
    // Gate Resolution & Budget Extension (UI actions)
    // -------------------------------------------------------------------------

    /// Resolves an open `room.gate` from the UI Gate Card.
    /// When `approve` is true, unlocks Backlog/Jira MCP writes for this room
    /// run and resumes the Bot that placed the gate.
    pub fn resolve_room_gate(
        &mut self,
        session_id: &str,
        gate_id: &str,
        choice: &str,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        let now = now_ms();
        let Some(gate) = self
            .rooms
            .runs
            .get(session_id)
            .and_then(RoomRunState::waiting_gate)
            .filter(|g| g.gate_id == gate_id)
            .cloned()
        else {
            return;
        };
        let resolution = RoomGateResolution {
            choice: choice.to_string(),
            approved: approve,
            at: now,
        };
        self.stamp_gate_resolution(session_id, gate_id, resolution);
        self.persist_session(session_id);

        if !approve {
            if let Some(state) = self.rooms.runs.get_mut(session_id) {
                state.status = RoomRunStatus::Done {
                    summary: Some(format!("Stopped at gate: {choice}")),
                };
            }
            self.persist_room_run(session_id);
            self.finish_room_automation_run(
                session_id,
                RunStatus::Cancelled,
                Some("Stopped at gate by user."),
                cx,
            );
            self.redraw_regions(&[Region::Rail, Region::CompactRail], cx);
            self.redraw_thread(session_id, cx);
            cx.notify();
            return;
        }

        if let Some(state) = self.rooms.runs.get_mut(session_id) {
            state.external_writes_approved = true;
            state.status = RoomRunStatus::Running;
            if state.turns_used >= state.turn_budget {
                state.turn_budget = (state.turns_used + 2).min(MAX_TURN_BUDGET);
            }
            state.queue.push_back(QueuedRoomTurn {
                bot_id: gate.bot_id.clone(),
                from_bot_id: None,
                message: format!(
                    "User approved gate \"{}\" (choice: \"{choice}\"). Backlog & Jira MCP writes are now unlocked for this room run, and you have approval to proceed with the gated step.",
                    gate.title
                ),
                untrusted_suffix: None,
                attachments: Vec::new(),
                plan: false,
            });
        }
        self.persist_room_run(session_id);
        self.dispatch_next_room_turn(session_id, cx);
        cx.notify();
    }

    /// Extends a paused `BudgetReached` room run by 2 turns and resumes the
    /// last speaker (or entry Bot).
    pub fn continue_room_budget(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.is_agent_running_in(session_id) {
            return;
        }
        let target = {
            let Some(state) = self.rooms.runs.get_mut(session_id) else {
                return;
            };
            state.turn_budget = (state.turn_budget + 2).min(MAX_TURN_BUDGET);
            state.status = RoomRunStatus::Running;
            state.entry_bot_id.clone()
        };
        let last_speaker = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| {
                s.blocks.iter().rev().find_map(|b| {
                    b.extra
                        .get(SPEAKER_KEY)
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
            })
            .unwrap_or(target);
        if let Some(state) = self.rooms.runs.get_mut(session_id) {
            state.queue.push_back(QueuedRoomTurn {
                bot_id: last_speaker,
                from_bot_id: None,
                message: "The user extended the room turn budget by +2 turns. Continue from where you left off."
                    .into(),
                untrusted_suffix: None,
                attachments: Vec::new(),
                plan: false,
            });
        }
        self.persist_room_run(session_id);
        self.dispatch_next_room_turn(session_id, cx);
    }

    fn push_room_gate_block(&mut self, session_id: &str, gate: &RoomGate) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        let now = now_ms();
        let mut block = Block::new(
            format!("gate-{now}-{}", session.blocks.len()),
            "system",
            format!("Approval needed: {}", gate.title),
        );
        block.started_at = Some(now);
        if let Ok(val) = serde_json::to_value(gate) {
            block.extra.insert(GATE_KEY.into(), val);
        }
        session.blocks.push(block.into());
    }

    fn stamp_gate_resolution(
        &mut self,
        session_id: &str,
        gate_id: &str,
        resolution: RoomGateResolution,
    ) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        for block in session.blocks.iter_mut().rev() {
            if let Some(raw) = block.extra.get(GATE_KEY)
                && let Ok(mut gate) = serde_json::from_value::<RoomGate>(raw.clone())
                && gate.gate_id == gate_id
            {
                gate.resolved = Some(resolution);
                if let Ok(val) = serde_json::to_value(&gate) {
                    Arc::make_mut(block).extra.insert(GATE_KEY.into(), val);
                }
                break;
            }
        }
    }

    // -------------------------------------------------------------------------
    // `bencode app room.*` handlers
    // -------------------------------------------------------------------------

    pub(crate) fn room_call(
        &mut self,
        caller: Caller,
        action: &str,
        input: Map<String, Value>,
        call: AppCall,
    ) {
        let session_id = caller.session;
        let bot_id = caller.bot;
        match action {
            "room.mention" => {
                let target = input
                    .get("bot")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if target.is_empty() {
                    call.fail("`bot` is required (member name or id).", true);
                    return;
                }
                let message = input.get("message").and_then(Value::as_str).unwrap_or("");
                let roster = self.settings.bots.clone();
                let res = self
                    .rooms
                    .runs
                    .get_mut(&session_id)
                    .ok_or_else(|| "This thread is not an active Bot Room run.".to_string())
                    .and_then(|state| enqueue_handoff(state, &bot_id, target, message, &roster));
                match res {
                    Ok((target_id, target_name)) => {
                        let remaining = self
                            .rooms
                            .runs
                            .get(&session_id)
                            .map_or(0, RoomRunState::remaining_budget);
                        self.persist_room_run(&session_id);
                        call.answer(json!({
                            "queued": true,
                            "botId": target_id,
                            "botName": target_name,
                            "remainingBudget": remaining,
                        }));
                    }
                    Err(err) => call.fail(err, true),
                }
            }
            "room.gate" => {
                let title = input
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if title.is_empty() {
                    call.fail("`title` is required for `room.gate`.", true);
                    return;
                }
                let summary = input
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let choices: Vec<String> = input
                    .get("choices")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .take(4)
                            .map(str::to_string)
                            .collect()
                    })
                    .filter(|v: &Vec<String>| !v.is_empty())
                    .unwrap_or_else(|| vec!["Approve & Continue".into(), "Stop".into()]);
                let gate = RoomGate {
                    gate_id: unique_id("gate"),
                    bot_id: bot_id.clone(),
                    title: title.to_string(),
                    summary,
                    choices,
                    resolved: None,
                };
                if let Some(state) = self.rooms.runs.get_mut(&session_id) {
                    state.pending_gate = Some(gate.clone());
                    self.persist_room_run(&session_id);
                    call.answer(json!({
                        "gateId": gate.gate_id,
                        "status": "queued_for_turn_end",
                        "note": "Finish your reply cleanly; the room will pause for the user's decision."
                    }));
                } else {
                    call.fail("This thread is not an active Bot Room run.", true);
                }
            }
            "room.done" => {
                let summary = input
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if let Some(state) = self.rooms.runs.get_mut(&session_id) {
                    state.pending_done = Some(summary);
                    state.queue.clear();
                    self.persist_room_run(&session_id);
                    call.answer(json!({ "done": true }));
                } else {
                    call.fail("This thread is not an active Bot Room run.", true);
                }
            }
            "room.status" => {
                let Some(state) = self.rooms.runs.get(&session_id) else {
                    call.fail("This thread is not an active Bot Room run.", true);
                    return;
                };
                let members: Vec<Value> = state
                    .members
                    .iter()
                    .map(|m| {
                        json!({
                            "botId": m.bot_id,
                            "name": bot_label(&m.bot_id, &self.settings.bots),
                            "role": m.role,
                        })
                    })
                    .collect();
                call.answer(json!({
                    "roomName": state.room_name,
                    "members": members,
                    "turnsUsed": state.turns_used,
                    "turnBudget": state.turn_budget,
                    "remainingBudget": state.remaining_budget(),
                    "mcpReadOnly": state.mcp_read_only(),
                    "externalWritesApproved": state.external_writes_approved,
                }));
            }
            _ => call.fail(format!("Unknown room action: {action}"), true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_permission_mode_never_escalates_above_ceiling() {
        assert_eq!(
            cap_permission_mode(PermissionMode::Auto, PermissionMode::Supervised),
            PermissionMode::Supervised
        );
        assert_eq!(
            cap_permission_mode(PermissionMode::FullAccess, PermissionMode::AutoAcceptEdits),
            PermissionMode::AutoAcceptEdits
        );
        assert_eq!(
            cap_permission_mode(PermissionMode::Supervised, PermissionMode::Auto),
            PermissionMode::Supervised
        );
        assert_eq!(
            cap_permission_mode(PermissionMode::Auto, PermissionMode::FullAccess),
            PermissionMode::Auto
        );
    }
}
