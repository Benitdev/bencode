//! Running an agent turn: spawning the harness, folding its events into the
//! session transcript, permission prompts and stop/cancel.
//!
//! `apply_event` is a pure reducer over `SessionRow` so transcript behaviour
//! is unit-tested without GPUI; `BenCodeApp` methods are thin glue around it.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, Focusable};
use serde_json::{Value, json};

use crate::app::git_actions::GitAction;
use crate::app::session_review::edit_paths;
use crate::app::thread_state::ThreadState;
use crate::app::{BenCodeApp, PermissionMode};
use crate::db::{Block, INTERRUPTED, RunStatus, SessionRow, TurnModel};
use crate::harness::Attachment;
use crate::harness::accounts::AccountProfile;
use crate::harness::events::TurnMetrics;
use crate::harness::patch::EditPatch;
use crate::harness::{
    self, AgentEvent, DoneStatus, HarnessKind, HarnessProcessHandle, PermissionPolicy,
    PermissionRequest, SpawnRequest, catalog, summarize_tool_input,
};
use crate::ui::composer::cards::ComposerCard;
use crate::ui::composer::handoff::HandoffCard;
use crate::ui::composer::mode_commands::{self, ModeCommand};

/// Maximum characters kept when naming a thread from its opening prompt.
/// Wide headers, tooltips and search rows truncate to their own pixel width;
/// this only caps pathological multi-kilobyte opening lines.
pub(crate) const TITLE_MAX_CHARS: usize = 200;
/// Previous 48-char cap kept so existing stored titles can be recognized and
/// displayed from the opening user prompt without mutating the database.
pub(crate) const LEGACY_TITLE_PREVIEW_CHARS: usize = 48;
const MAX_TOOL_OUTPUT_CHARS: usize = 4_000;
pub const STOPPED_NOTICE: &str = "Agent execution stopped by user.";
/// MonoCode `INTERRUPT_MESSAGE` (inFlight.ts), with BenCode's name.
const INTERRUPT_NOTICE: &str = "Turn interrupted when BenCode quit.";
/// A streaming turn is saved at most this often, so a crash or quit loses
/// seconds of output rather than the whole turn.
const STREAM_SAVE_INTERVAL: Duration = Duration::from_secs(3);
/// A finished tool is worth saving sooner, but not on every call of a fast loop.
const TOOL_SAVE_INTERVAL: Duration = Duration::from_millis(500);
pub const NEW_SESSION_TITLE: &str = "New AI Thread";

/// One in-flight agent turn; each thread runs its own. `id` guards against
/// late events from a run that was already stopped or superseded.
/// Per-turn harness/model/session override when a Bot speaks inside a Room
/// thread (`app/rooms.rs`), keeping each Bot's provider session isolated.
#[derive(Clone, Debug)]
pub struct RoomTurnOverride {
    pub bot_id: String,
    pub bot_name: String,
    pub handoff_from: Option<String>,
    pub handoff_from_name: Option<String>,
    pub harness: String,
    pub model: String,
    pub model_settings: Option<serde_json::Map<String, Value>>,
    pub provider_session_id: Option<String>,
    pub provider_account_id: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub system_prompt: Option<String>,
}

/// Speaker metadata attached to a live `AgentRun` during a Room turn.
#[derive(Clone, Debug)]
pub struct RoomSpeakerInfo {
    pub bot_id: String,
    pub bot_name: String,
    pub handoff_from: Option<String>,
    pub handoff_from_name: Option<String>,
    pub harness: String,
    pub model: String,
    pub stamped_handoff: bool,
}

/// What one turn sends: the text, attached files, and MonoCode Plan mode.
#[derive(Clone, Debug, Default)]
pub struct TurnInput {
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub plan: bool,
    /// A composer card (note, handoff) the turn is sent with.
    pub card: Option<Box<ComposerCard>>,
    /// What the agent reads instead of `text`, which the thread shows
    /// (MonoCode `ciRepair`: a one-line ask over the CI evidence).
    pub agent_prompt: Option<String>,
    /// Untrusted data appended after `/skill`, `@file`, and `@note/<slug>`
    /// expansion (e.g. external ticket/PR payloads in event-triggered runs).
    pub untrusted_suffix: Option<String>,
    /// Fields the message's block carries (MonoCode `appRequestId`,
    /// `internal`, `monoSessionCompletion`).
    pub extra: serde_json::Map<String, Value>,
    /// Sent with nobody there to answer (an automation, a bot's habit or
    /// its report): the turn is not offered the desktop.
    pub unattended: bool,
    /// Per-turn override when a Bot speaks in a Room thread.
    pub room_override: Option<RoomTurnOverride>,
}

/// Claude's clarifying-question tool, answered in the composer.
pub const QUESTION_TOOL: &str = "AskUserQuestion";

/// A follow-up written optimistically into a running turn while we wait for
/// the harness to confirm delivery; if the turn ends before taking it,
/// `finish_run` moves it onto the queue so the next turn answers it.
pub struct PendingSteer {
    pub block_id: String,
    pub input: TurnInput,
    pub ack: tokio::sync::oneshot::Receiver<bool>,
}

pub struct AgentRun {
    pub id: u64,
    pub handle: HarnessProcessHandle,
    /// FIFO queue of pending permission/question prompts for this turn.
    /// Parallel tool calls and concurrent subagents can ask before the user
    /// answers the first, so later prompts must queue rather than overwrite.
    pub pending_permissions: VecDeque<PermissionRequest>,
    pub computer_turn: Option<String>,
    pub browser_turn: Option<String>,
    /// Started without the user waiting on it (automation, habit, bot report).
    pub unattended: bool,
    /// How the turn ended, once the harness reports `Done`.
    pub outcome: Option<DoneStatus>,
    /// The automation run this turn carries out, closed when it ends.
    pub automation: Option<AutomationLink>,
    /// Full access: every tool is allowed at once, questions still ask.
    pub auto_approve: bool,
    /// Whether the harness takes a follow-up in the middle of this turn.
    pub can_steer: bool,
    /// Steered follow-ups sent during this turn, checked on exit for recovery.
    pub pending_steers: Vec<PendingSteer>,
    pub purpose: RunPurpose,
    /// A compaction the harness confirmed, with the context left after it.
    pub compacted: Option<Option<u64>>,
    /// The files of each edit tool still running, by call id.
    pub edit_paths: HashMap<String, Vec<String>>,
    /// The harness reports an edit once it is on disk, so its pre-edit
    /// state is the turn's start (`HarnessKind::reports_edits_after_applying`).
    pub edits_after_applying: bool,
    /// When this run last saved its thread (see `save_due`).
    pub last_saved: Instant,
    /// What the turn waits on after the agent yielded with tasks still
    /// running in the background (MonoCode `backgroundTasks`).
    pub background: Vec<String>,
    /// The provider answered (text or a tool call): it took the prompt,
    /// whatever status it ends with.
    pub answered: bool,
    /// A turn a machine runs (`remote::spawn`): quitting leaves it running
    /// there, and the next launch follows it again (`app/remote_runs.rs`).
    pub remote: Option<crate::app::remote_runs::RemoteRunRef>,
    /// Active Bot speaker when this run belongs to a Bot Room thread.
    pub room_speaker: Option<RoomSpeakerInfo>,
}

impl AgentRun {
    pub fn pending_permission(&self) -> Option<&PermissionRequest> {
        self.pending_permissions.front()
    }
}

/// The automation run a turn carries out: the row to close when it ends,
/// and what the Automations surface shows while it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationLink {
    pub run_id: String,
    pub automation_id: String,
    /// When the run started, epoch ms.
    pub started_at: i64,
}

/// What a run is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunPurpose {
    /// A user turn.
    #[default]
    Turn,
    /// `/compact`: shown as status lines, not as a turn.
    Compact,
}

/// What `start_run` sends.
struct RunRequest {
    prompt: String,
    attachments: Vec<Attachment>,
    plan: bool,
    purpose: RunPurpose,
    unattended: bool,
    room_override: Option<RoomTurnOverride>,
}

/// The command a harness compacts its context with, and MonoCode's
/// status lines around it.
const COMPACT_COMMAND: &str = "/compact";
const COMPACTING_NOTICE: &str = "Compacting context…";
const COMPACTED_NOTICE: &str = "Compacted context";

/// MonoCode's "Claude Code did not confirm context compaction", for
/// whichever harness the thread runs.
fn unconfirmed_compact(harness: &str) -> String {
    let label = harness::HarnessKind::from_id(harness).map_or(harness, |kind| kind.label());
    format!("{label} did not confirm context compaction")
}

/// MonoCode `canCompactHarnessContext` for the harnesses BenCode drives.
pub fn can_compact(harness: &str) -> bool {
    matches!(
        harness::HarnessKind::from_id(harness),
        Some(harness::HarnessKind::Claude | harness::HarnessKind::Grok)
    )
}

/// MonoCode's terminal automation-run status for a turn outcome.
fn automation_status(outcome: Option<DoneStatus>) -> RunStatus {
    match outcome {
        Some(DoneStatus::Completed) => RunStatus::Succeeded,
        Some(DoneStatus::Cancelled) => RunStatus::Cancelled,
        Some(DoneStatus::Failed) | None => RunStatus::Failed,
    }
}

/// What `on_agent_event` does with one event of a live run, decided without
/// GPUI so it can be tested.
#[derive(Debug, PartialEq)]
enum EventStep {
    /// The provider refused the turn on its usage limit.
    UsageLimited(Option<i64>),
    /// The harness confirmed a compaction.
    Compacted(Option<u64>),
    /// What the turn now waits on in the background.
    Background(Vec<String>),
    /// Full access: allow at once.
    AutoApprove(PermissionRequest),
    /// The user answers; a question for the focused thread takes the keys.
    Ask {
        request: PermissionRequest,
        focus_question: bool,
    },
    /// The harness cancelled a pending permission/question request.
    CancelPermission(String),
    /// Fold into the transcript, after the checkpoint call it needs.
    Apply {
        event: AgentEvent,
        /// The edited files, and whether the tool completed (capture) or
        /// is starting (prepare). Never empty.
        checkpoint: Option<(Vec<String>, bool)>,
        done: Option<DoneStatus>,
    },
}

/// MonoCode `trackSessionEdits` and the permission rules, for one event.
/// `running_edits` is the run's map of edit tools still running.
fn plan_event(
    auto_approve: bool,
    running_edits: &mut HashMap<String, Vec<String>>,
    focused: bool,
    event: AgentEvent,
) -> EventStep {
    let event = match event {
        AgentEvent::UsageLimited { resets_at } => return EventStep::UsageLimited(resets_at),
        AgentEvent::Compacted { tokens_after } => return EventStep::Compacted(tokens_after),
        AgentEvent::Background(tasks) => return EventStep::Background(tasks),
        AgentEvent::PermissionRequest(request) => {
            let question = request.tool == QUESTION_TOOL;
            // MonoCode full access answers everything but a question.
            if auto_approve && !question {
                return EventStep::AutoApprove(request);
            }
            return EventStep::Ask {
                request,
                focus_question: question && focused,
            };
        }
        AgentEvent::PermissionCancelled { request_id } => {
            return EventStep::CancelPermission(request_id);
        }
        event => event,
    };
    // MonoCode `trackSessionEdits`: snapshot a file when its edit tool
    // starts, and again once it completed.
    let edit = match &event {
        AgentEvent::ToolCallStart { id, name, input } if tool_kind(name) == "edit" => {
            let paths = edit_paths(input);
            running_edits.insert(id.clone(), paths.clone());
            Some((paths, false))
        }
        AgentEvent::ToolCallFinish { id, success, .. } => running_edits
            .remove(id)
            .filter(|_| *success)
            .map(|paths| (paths, true)),
        _ => None,
    };
    let done = match &event {
        AgentEvent::Done(status) => Some(*status),
        _ => None,
    };
    EventStep::Apply {
        event,
        checkpoint: edit.filter(|(paths, _)| !paths.is_empty()),
        done,
    }
}

/// Whether an event can redraw just its thread. The navigator's activity
/// label follows on the next clock step, and usage also redraws its chip.
/// A task snapshot can change a Bot's activity label immediately.
fn redraws_thread_only(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::TextDelta(_)
            | AgentEvent::ThinkingDelta(_)
            | AgentEvent::ToolCallStart { .. }
            | AgentEvent::ToolCallFinish { .. }
            | AgentEvent::AgentStep { .. }
            | AgentEvent::AgentModel { .. }
            | AgentEvent::Background(_)
            | AgentEvent::Status(_)
            | AgentEvent::Usage { .. }
            | AgentEvent::TurnMetrics(_)
    )
}

/// Whether this event should save the running thread now, given how long
/// ago the run last saved.
fn save_due(event: &AgentEvent, since_last_save: Duration) -> bool {
    match event {
        // The resume id and the turn's end must never wait.
        AgentEvent::SessionStarted { .. } | AgentEvent::Done(_) => true,
        AgentEvent::ToolCallFinish { .. } => since_last_save >= TOOL_SAVE_INTERVAL,
        _ => since_last_save >= STREAM_SAVE_INTERVAL,
    }
}

/// What a thread's queue does when its turn ends (MonoCode `canDispatchQueuedHead`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueueDispatch {
    /// Paused or usage-limited: wait for Resume.
    Wait,
    /// The head is being edited: send once the edit ends.
    Hold,
    Send,
}

fn queue_dispatch(paused: bool, usage_limited: bool, editing_head: bool) -> QueueDispatch {
    if paused || usage_limited {
        QueueDispatch::Wait
    } else if editing_head {
        // MonoCode holds the queue while its head is being edited.
        QueueDispatch::Hold
    } else {
        QueueDispatch::Send
    }
}

/// Takes the head of `session_id`'s queue; an edit further down moves up
/// with it.
fn pop_queue_head(
    queue: &mut Vec<TurnInput>,
    editing: &mut Option<(String, usize)>,
    session_id: &str,
) -> Option<TurnInput> {
    if queue.is_empty() {
        return None;
    }
    let next = queue.remove(0);
    if let Some((sid, ix)) = editing
        && sid == session_id
    {
        *ix = ix.saturating_sub(1);
    }
    Some(next)
}

/// Moves any steered follow-ups the finished run never took out of the
/// transcript and onto the front of the thread's queue so `send_next_queued`
/// runs them as their own turn.
fn recover_unaccepted_steers(
    pending_steers: Vec<PendingSteer>,
    mut session: Option<&mut SessionRow>,
    queue: &mut Vec<TurnInput>,
    editing: &mut Option<(String, usize)>,
    session_id: &str,
) -> usize {
    let mut recovered = Vec::new();
    for mut pending in pending_steers {
        if matches!(pending.ack.try_recv(), Ok(true)) {
            continue;
        }
        if let Some(session) = session.as_deref_mut()
            && let Some(ix) = session
                .blocks
                .iter()
                .rposition(|b| b.id == pending.block_id)
        {
            let removed = session.blocks.remove(ix);
            if let Some(metrics) = removed.extra.get("turnMetrics").cloned()
                && let Some(prev_user) = session.blocks[..ix]
                    .iter_mut()
                    .rev()
                    .find(|b| b.role == "user")
                && !prev_user.extra.contains_key("turnMetrics")
            {
                Arc::make_mut(prev_user)
                    .extra
                    .insert("turnMetrics".into(), metrics);
            }
        }
        recovered.push(pending.input);
    }
    let count = recovered.len();
    if count > 0 {
        queue.splice(0..0, recovered);
        if let Some((sid, ix)) = editing
            && sid == session_id
        {
            *ix += count;
        }
    }
    count
}

/// Takes the item at `ix`; an emptied queue is unpaused.
fn take_queued(thread: &mut ThreadState, ix: usize) -> Option<TurnInput> {
    if ix >= thread.queue.len() {
        return None;
    }
    let input = thread.queue.remove(ix);
    if thread.queue.is_empty() {
        thread.queue_paused = false;
    }
    Some(input)
}

/// How a `/compact` run ended.
#[derive(Debug, PartialEq, Eq)]
enum CompactEnd {
    /// Confirmed, with the context left when the harness reported it.
    Confirmed(Option<i64>),
    Unconfirmed,
    /// Stopped by the user: no notice.
    Cancelled,
}

fn compact_end(compacted: Option<Option<u64>>, outcome: Option<DoneStatus>) -> CompactEnd {
    match compacted {
        Some(tokens) => CompactEnd::Confirmed(tokens.and_then(|t| i64::try_from(t).ok())),
        None if outcome == Some(DoneStatus::Cancelled) => CompactEnd::Cancelled,
        None => CompactEnd::Unconfirmed,
    }
}

impl PermissionMode {
    pub fn policy(self) -> PermissionPolicy {
        match self {
            Self::Supervised => PermissionPolicy::Ask,
            Self::AutoAcceptEdits => PermissionPolicy::AcceptEdits,
            Self::Auto => PermissionPolicy::Auto,
            Self::FullAccess => PermissionPolicy::AutoApprove,
        }
    }
}

impl BenCodeApp {
    /// Whether any thread has an agent running.
    pub fn is_agent_running(&self) -> bool {
        !self.runs.is_empty()
    }

    /// Whether the agent is running in this particular thread.
    pub fn is_agent_running_in(&self, session_id: &str) -> bool {
        self.runs.contains_key(session_id)
    }

    /// The permission prompt owned by this thread's run, if any. Scoped so an
    /// Approve click in one tab can never answer another thread's agent.
    /// The background tasks a thread's turn waits on, once its agent yielded.
    pub fn background_tasks_for(&self, session_id: &str) -> &[String] {
        self.runs
            .get(session_id)
            .map_or(&[], |run| run.background.as_slice())
    }

    pub fn pending_permission_for(&self, session_id: &str) -> Option<&PermissionRequest> {
        self.runs.get(session_id)?.pending_permission()
    }

    /// Prompts waiting for this thread's current turn to end.
    pub fn queued_prompts(&self, session_id: &str) -> &[TurnInput] {
        self.thread(session_id)
            .map_or(&[], |thread| thread.queue.as_slice())
    }

    /// MonoCode's paused queue: the agent was stopped with messages waiting.
    pub fn queue_paused(&self, session_id: &str) -> bool {
        self.thread(session_id)
            .is_some_and(|thread| thread.queue_paused && !thread.queue.is_empty())
    }

    /// MonoCode `onResumeQueue`: the agent continues where it was stopped,
    /// then the queue drains after that turn.
    pub fn resume_queue(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let was_paused = self
            .threads
            .get_mut(session_id)
            .is_some_and(|thread| std::mem::take(&mut thread.queue_paused));
        if self.is_agent_running_in(session_id) || !was_paused {
            return;
        }
        self.send_prompt(
            session_id,
            crate::ui::composer::usage_limit::CONTINUE_PROMPT,
            cx,
        );
        cx.notify();
    }

    /// Edit on a queued message: its text goes into the inline field.
    pub fn start_queue_edit(&mut self, session_id: &str, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.queued_prompts(session_id).get(ix) else {
            return;
        };
        let text = item.text.clone();
        self.queue_editing = Some((session_id.to_string(), ix));
        self.queue_edit_input.update(cx, |input, cx| {
            input.set_text(text.clone(), cx);
            input.select(text.len()..text.len(), cx);
        });
        crate::ui::composer::focus_later(self.queue_edit_input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// Enter / ✓: keeps the edit (an empty message without files is not kept).
    pub fn save_queue_edit(&mut self, cx: &mut Context<Self>) {
        let Some((session_id, ix)) = self.queue_editing.clone() else {
            return;
        };
        let text = self.queue_edit_input.read(cx).text().trim().to_string();
        if let Some(item) = self
            .threads
            .get_mut(&session_id)
            .and_then(|thread| thread.queue.get_mut(ix))
        {
            if text.is_empty() && item.attachments.is_empty() {
                return;
            }
            item.text = text;
        }
        self.end_queue_edit(&session_id, cx);
    }

    /// Esc / ✕: leaves the message as it was.
    pub fn cancel_queue_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((session_id, _)) = self.queue_editing.clone() else {
            return false;
        };
        self.end_queue_edit(&session_id, cx);
        true
    }

    fn end_queue_edit(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.queue_editing = None;
        self.refocus_prompt(cx);
        let held = self
            .threads
            .get_mut(session_id)
            .is_some_and(|thread| std::mem::take(&mut thread.queue_held));
        if held {
            self.send_next_queued(session_id, cx);
        }
        cx.notify();
    }

    fn adjust_queue_editing_after_remove(&mut self, session_id: &str, ix: usize) {
        if let Some((sid, edited)) = self.queue_editing.as_mut()
            && sid == session_id
        {
            if *edited == ix {
                self.queue_editing = None;
            } else if *edited > ix {
                *edited -= 1;
            }
        }
    }

    pub fn remove_queued_prompt(&mut self, session_id: &str, ix: usize, cx: &mut Context<Self>) {
        let taken = self
            .threads
            .get_mut(session_id)
            .and_then(|thread| take_queued(thread, ix));
        if taken.is_some() {
            self.adjust_queue_editing_after_remove(session_id, ix);
            cx.notify();
        }
    }

    /// MonoCode `canSaveDraft`: the agent is idle, the thread holds no
    /// draft yet, and no card waits in the composer.
    pub fn can_save_draft(&self, session_id: Option<&str>) -> bool {
        let Some(id) = session_id else {
            return true;
        };
        !self.is_agent_running_in(id)
            && !self.thread(id).is_some_and(|t| t.composer_card.is_some())
            && !self.sessions.iter().any(|s| {
                s.id == id
                    && s.blocks
                        .iter()
                        .any(|b| b.extra.get("draft").and_then(Value::as_bool) == Some(true))
            })
    }

    /// MonoCode `hasValue`: text, attached files or a card.
    pub fn composer_has_value(&self, cx: &gpui::App) -> bool {
        !self.prompt_input.read(cx).text().trim().is_empty()
            || self.has_composer_card()
            || self
                .selected_session_id
                .as_ref()
                .is_some_and(|id| self.thread(id).is_some_and(|t| !t.attachments.is_empty()))
    }

    /// The composer's button: Stop when the focused thread is running and
    /// nothing is typed; otherwise Send (which queues while running).
    pub fn handle_send_or_stop(&mut self, cx: &mut Context<Self>) {
        let typed = self.composer_has_value(cx);
        match self.selected_session_id.clone() {
            Some(id) if self.is_agent_running_in(&id) && !typed => self.stop_agent(&id, cx),
            _ => self.submit_prompt(cx),
        }
    }

    /// Sends the composer text to the focused thread. While that thread's
    /// agent is busy the message steers its turn, or waits in the queue
    /// where it cannot.
    pub fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        self.submit_prompt_as(false, cx);
    }

    /// ⌘↩: the other way (MonoCode `enqueue_follow_up_inverted`). While the
    /// agent is busy the message waits for its own turn rather than steering.
    pub fn submit_prompt_queued(&mut self, cx: &mut Context<Self>) {
        self.submit_prompt_as(true, cx);
    }

    pub(crate) fn submit_prompt_as(&mut self, queued: bool, cx: &mut Context<Self>) {
        let typed = self.prompt_input.read(cx).text().trim().to_string();
        // MonoCode runs a lone `/compact` and opens the `/mcp` picker
        // instead of sending them; a lone `/clear` starts a fresh thread.
        match mode_commands::standalone_command(&typed) {
            // The text stays when the thread cannot compact now (MonoCode
            // `if (!onCompactContext?.()) return`).
            Some(mode_commands::Command::Compact) => {
                if let Some(id) = self.selected_session_id.clone()
                    && !self.is_agent_running_in(&id)
                    && !self.worktree_removed(&id)
                {
                    self.prompt_input
                        .update(cx, |input, cx| input.set_text("", cx));
                    self.compact_context(&id, cx);
                }
                return;
            }
            // As `/compact`, the text stays while the thread cannot clear
            // (a turn runs; a Bot's chat rotates its threads itself).
            Some(mode_commands::Command::Clear) => {
                if let Some(id) = self.selected_session_id.clone()
                    && !self.is_agent_running_in(&id)
                    && self.bot_for_session(&id).is_none()
                {
                    self.prompt_input
                        .update(cx, |input, cx| input.set_text("", cx));
                    self.clear_session(&id, cx);
                }
                return;
            }
            Some(mode_commands::Command::AddToFolder) => {
                self.prompt_input
                    .update(cx, |input, cx| input.set_text("", cx));
                self.open_folder_picker(cx);
                return;
            }
            Some(mode_commands::Command::Mcp) => {
                self.prompt_input
                    .update(cx, |input, cx| input.set_text("", cx));
                self.open_mcp_picker(Some(0), cx);
                return;
            }
            // MonoCode `git_action_command`: the git pill's ask, also while
            // it is hidden; a skill of that name is sent as one instead. As
            // `/compact`, the text stays while the agent cannot be asked.
            Some(command @ (mode_commands::Command::Stage | mode_commands::Command::Commit))
                if !self
                    .integrations
                    .skills
                    .iter()
                    .any(|skill| skill.name == command.name()) =>
            {
                if let Some(id) = self.selected_session_id.clone()
                    && self.git_actions_ready(&id)
                {
                    self.prompt_input
                        .update(cx, |input, cx| input.set_text("", cx));
                    let action = match command {
                        mode_commands::Command::Stage => GitAction::Stage,
                        _ => GitAction::Commit,
                    };
                    self.git_action_command(action, cx);
                }
                return;
            }
            _ => {}
        }
        // MonoCode `consumeSessionFolderCommand`: a leading `/add-to-folder`
        // files the thread first; the rest stays to send after.
        if self.selected_session_id.is_some()
            && let Some(rest) = typed
                .strip_prefix("/add-to-folder")
                .filter(|rest| rest.starts_with(char::is_whitespace))
        {
            let rest = rest.trim_start().to_string();
            let caret = rest.len();
            self.set_prompt(rest, caret, cx);
            self.open_folder_picker(cx);
            return;
        }
        // A leading `/plan` or `/draft` acts as its mode and is not sent;
        // `/draft` only where a draft can be saved (MonoCode `canSaveDraft`).
        let can_draft = self.can_save_draft(self.selected_session_id.as_deref());
        let (command, text) = match mode_commands::strip_leading_mode(&typed) {
            (Some(ModeCommand::Draft), _) if !can_draft => (None, typed.clone()),
            stripped => stripped,
        };
        if self.selected_session_id.is_none() {
            if text.is_empty() {
                return;
            }
            self.create_new_session(cx);
            if let Some(id) = self.selected_session_id.clone() {
                self.adopt_draft_workspace(&id);
            }
        }
        let Some(session_id) = self.selected_session_id.clone() else {
            return;
        };
        if self.defer_send_for_attachments(&session_id) {
            self.thread_mut(&session_id).queue_after_attach = queued;
            return;
        }
        // Preserve the prompt while a resend, worktree or account is being prepared.
        if self
            .thread(&session_id)
            .is_some_and(|t| t.edit_rewinding || t.preparing_worktree)
            || self.worktree_removed(&session_id)
            || self.account_transfer_in_progress(&session_id)
        {
            return;
        }
        let centred = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_some_and(|s| !s.blocks.iter().any(|b| b.role == "user"));
        let has_files = self
            .thread(&session_id)
            .is_some_and(|t| !t.attachments.is_empty());
        let has_card = self
            .thread(&session_id)
            .is_some_and(|t| t.composer_card.is_some());
        // A card sends even without a message (MonoCode "Use this note.").
        if text.is_empty() && !has_files && !has_card {
            return;
        }
        // MonoCode `composeInboxMessage`: an Inbox card becomes the start of
        // the message the thread shows and the agent reads.
        let card = self
            .threads
            .get_mut(&session_id)
            .and_then(|t| t.composer_card.take());
        let (text, card) = match card {
            Some(ComposerCard::Inbox(card)) => (
                crate::ui::composer::inbox_card::compose_inbox_message(&card, &text),
                None,
            ),
            card => (text, card),
        };
        let input = TurnInput {
            text: self.take_mcp_context(text),
            attachments: self
                .threads
                .get_mut(&session_id)
                .map(|t| std::mem::take(&mut t.attachments))
                .unwrap_or_default(),
            plan: self.thread(&session_id).is_some_and(|t| t.plan_mode)
                || command == Some(ModeCommand::Plan),
            card: card.map(Box::new),
            agent_prompt: None,
            untrusted_suffix: None,
            extra: Default::default(),
            unattended: false,
            room_override: None,
        };
        self.sync_prompt_placeholder(cx);
        self.prompt_input
            .update(cx, |input, cx| input.set_text("", cx));
        if let Some(thread) = self.threads.get_mut(&session_id) {
            thread.draft = None;
        }
        // MonoCode records the model on send too, so ⌘. offers threads that
        // never changed model.
        if let Some(model) = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.model.clone())
            .filter(|m| self.recent_models.first() != Some(m))
        {
            self.record_recent_model(&model, cx);
        }
        if centred {
            self.launch_dock_motion(&session_id);
        }
        // MonoCode clears Plan after each send; Draft stays chosen until a
        // draft is saved.
        let drafting = self.threads.get_mut(&session_id).is_some_and(|t| {
            t.plan_mode = false;
            std::mem::take(&mut t.draft_mode)
        }) && can_draft;
        if drafting || command == Some(ModeCommand::Draft) {
            // A draft keeps the card in its text (MonoCode `onSaveDraft`).
            let input = TurnInput {
                text: input
                    .card
                    .as_deref()
                    .map_or_else(|| input.text.clone(), |card| card.agent_prompt(&input.text)),
                card: None,
                ..input
            };
            self.save_draft(&session_id, input, cx);
            return;
        }
        if self.editing_last_turn.as_deref() == Some(session_id.as_str()) {
            self.resend_edited(&session_id, input, typed, cx);
            return;
        }
        if self.new_worktrees.contains_key(&session_id) && !self.is_agent_running_in(&session_id) {
            self.send_in_new_worktree(&session_id, input, typed, cx);
            return;
        }
        if self.is_agent_running_in(&session_id) {
            // MonoCode's default follow-up: steer into the running turn
            // (Plan waits for its own turn); harnesses that cannot, queue.
            let sent = if queued {
                Err(Box::new(input))
            } else {
                self.steer(&session_id, input, cx)
            };
            if let Err(input) = sent {
                self.thread_mut(&session_id).queue.push(*input);
            }
            cx.notify();
            return;
        }
        self.send_turn(&session_id, input, cx);
    }

    /// Writes `input` into the running turn, showing it in the transcript.
    /// Gives it back when this thread's agent cannot take it mid-turn.
    pub fn steer(
        &mut self,
        session_id: &str,
        input: TurnInput,
        cx: &mut Context<Self>,
    ) -> Result<(), Box<TurnInput>> {
        if !self.can_steer(session_id) {
            return Err(Box::new(input));
        }
        // Plan and card turns wait for their own turn.
        if input.plan || input.card.is_some() {
            return Err(Box::new(input));
        }
        let prompt = self.apply_skills(&input.text);
        let Some(ack) = self
            .runs
            .get(session_id)
            .and_then(|run| run.handle.steer_with_ack(&prompt, &input.attachments))
        else {
            return Err(Box::new(input));
        };
        let block_id = if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
        {
            start_turn(session, &input.text, now_ms(), &input.attachments);
            session.blocks.last().map(|b| b.id.clone())
        } else {
            None
        };
        if let Some(block_id) = block_id
            && let Some(run) = self.runs.get_mut(session_id)
        {
            run.pending_steers.push(PendingSteer {
                block_id,
                input,
                ack,
            });
        }
        self.persist_session(session_id);
        cx.notify();
        Ok(())
    }

    /// The queue row's Steer: that message goes into the running turn now,
    /// or, with the agent idle, starts a turn of its own (MonoCode).
    pub fn steer_queued(&mut self, session_id: &str, ix: usize, cx: &mut Context<Self>) {
        let Some(input) = self
            .threads
            .get_mut(session_id)
            .and_then(|thread| take_queued(thread, ix))
        else {
            return;
        };
        if !self.is_agent_running_in(session_id) {
            self.adjust_queue_editing_after_remove(session_id, ix);
            self.send_turn(session_id, input, cx);
            cx.notify();
            return;
        }
        if let Err(input) = self.steer(session_id, input, cx) {
            self.thread_mut(session_id).queue.insert(ix, *input);
        } else {
            self.adjust_queue_editing_after_remove(session_id, ix);
        }
        cx.notify();
    }

    /// Whether this thread's running agent takes follow-ups mid-turn.
    /// Once the harness has reported `Done`, new follow-ups must queue for
    /// the next turn while the child finishes exiting.
    pub fn can_steer(&self, session_id: &str) -> bool {
        self.runs
            .get(session_id)
            .is_some_and(|run| run.can_steer && run.outcome.is_none())
    }

    /// MonoCode Draft: keeps the message in the thread without starting the
    /// agent; it can be sent or removed from the transcript later.
    fn save_draft(&mut self, session_id: &str, input: TurnInput, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        let now = now_ms();
        start_turn(session, &input.text, now, &input.attachments);
        if let Some(block) = session.blocks.last_mut().map(Arc::make_mut) {
            block.extra.insert("draft".into(), json!(true));
            if input.plan {
                block.extra.insert("plan".into(), json!(true));
            }
        }
        self.persist_session(session_id);
        cx.notify();
    }

    /// Sends a saved draft: it leaves the transcript and runs as a turn.
    pub fn send_draft(&mut self, session_id: &str, block_id: &str, cx: &mut Context<Self>) {
        let Some(input) = self.take_draft(session_id, block_id) else {
            return;
        };
        if self.is_agent_running_in(session_id) {
            self.thread_mut(session_id).queue.push(input);
            cx.notify();
        } else {
            self.send_turn(session_id, input, cx);
        }
    }

    pub fn remove_draft(&mut self, session_id: &str, block_id: &str, cx: &mut Context<Self>) {
        if self.take_draft(session_id, block_id).is_some() {
            self.persist_session(session_id);
            cx.notify();
        }
    }

    fn take_draft(&mut self, session_id: &str, block_id: &str) -> Option<TurnInput> {
        let session = self.sessions.iter_mut().find(|s| s.id == session_id)?;
        let ix = session.blocks.iter().position(|b| b.id == block_id)?;
        let block = Arc::unwrap_or_clone(session.blocks.remove(ix));
        let attachments = block
            .extra
            .get("attachments")
            .and_then(Value::as_array)
            .map(|files| {
                files
                    .iter()
                    .filter_map(Attachment::from_block_json)
                    .collect()
            })
            .unwrap_or_default();
        Some(TurnInput {
            plan: block.extra.get("plan").and_then(Value::as_bool) == Some(true),
            text: block.text.unwrap_or_default(),
            attachments,
            card: None,
            agent_prompt: None,
            untrusted_suffix: None,
            extra: Default::default(),
            unattended: false,
            room_override: None,
        })
    }

    /// Starts a turn of plain `prompt` in `session_id` (retries).
    pub fn send_prompt(&mut self, session_id: &str, prompt: &str, cx: &mut Context<Self>) {
        let input = TurnInput {
            text: prompt.to_string(),
            ..Default::default()
        };
        self.send_turn(session_id, input, cx);
    }

    /// Starts a turn of `input` in `session_id`.
    /// Why a turn cannot start in `session_id`, if it cannot.
    pub(crate) fn turn_blocked(&self, session_id: &str) -> Option<&'static str> {
        if self.worktree_removed(session_id) {
            Some("has no working copy")
        } else if !self.sessions.iter().any(|s| s.id == session_id) {
            Some("is not loaded")
        } else {
            None
        }
    }

    pub fn send_turn(&mut self, session_id: &str, input: TurnInput, cx: &mut Context<Self>) {
        if input.room_override.is_none() && self.is_room_run(session_id) {
            self.send_room_user_message(session_id, input, cx);
            return;
        }
        if let Some(why) = self.turn_blocked(session_id) {
            log::warn!("thread {session_id} {why}; turn not sent");
            return;
        }
        // Before the prompt lands: a thread with a user block and no account
        // reads as one from before accounts, and would run as the default.
        let pinned = if input.room_override.is_some() {
            Ok(())
        } else {
            self.pin_session_account(session_id)
        };
        // Another agent picked mid-thread starts with the recap
        // (`transfer.rs`); a Bot briefs its own, a card or a prompt of its
        // own says what the agent reads.
        let transfer = (input.room_override.is_none()
            && input.card.is_none()
            && input.agent_prompt.is_none()
            && !self.is_bot_session(session_id))
        .then(|| self.sessions.iter().find(|s| s.id == session_id))
        .flatten()
        .and_then(|session| {
            let transfer = super::transfer::pending_transfer(session)?;
            let to = crate::harness::HarnessKind::from_id(&session.harness)?;
            let card = crate::ui::composer::handoff::HandoffCard::new(
                transfer.from,
                to,
                &session.blocks,
                &input.text,
            );
            Some((transfer, card))
        });
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        start_turn(session, &input.text, now_ms(), &input.attachments);
        if let (Some((transfer, _)), Some(block)) = (&transfer, session.blocks.last_mut()) {
            log::info!("thread {session_id}: {}", transfer.label());
            Arc::make_mut(block)
                .extra
                .insert(super::transfer::TRANSFER_FROM.into(), transfer.to_extra());
        }
        if let (Some(card), Some(block)) = (&input.card, session.blocks.last_mut()) {
            card.stamp(Arc::make_mut(block));
        }
        if let Some(block) = session
            .blocks
            .last_mut()
            .filter(|b| b.role == "user")
            .map(Arc::make_mut)
        {
            block
                .extra
                .extend(input.extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        if let Some(thread) = self.threads.get_mut(session_id) {
            thread.usage_limit = None;
            if !input.unattended && input.room_override.is_none() {
                thread.queue_paused = false;
            }
        }
        // MonoCode `dismissNoticesForContinuedSession`.
        self.dismiss_due_reminder(session_id, cx);
        // Expand `/skill`, `@file`, and `@note/<slug>` only on the user's own
        // typed prompt (never on prior transcript recaps inside `<handoff>`,
        // card payloads, room `<room_delta>` context, or untrusted external
        // `<event>` blocks). Room turns already expanded user directives once
        // before wrapping `<room>` / `<room_delta>`.
        let typed = input.agent_prompt.as_deref().unwrap_or(&input.text);
        let expanded = if input.room_override.is_some() {
            typed.to_string()
        } else {
            let expanded = self.apply_skills(typed);
            let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
                return;
            };
            // MonoCode `applyFileMentionsToTurn`, against this thread's folder.
            let expanded = if self.project_files.root == session.work_dir() {
                let index = self.project_files.mentions.borrow().clone();
                crate::ui::composer::mentions::spell_out_mentions(&expanded, &index)
            } else {
                expanded
            };
            // MonoCode `applyNotesToTurn`: `@note/slug` brings the note along.
            super::notes::apply_notes_to_turn(&expanded, &self.notes.items)
        };
        let agent_prompt = match (&input.agent_prompt, &input.card, transfer) {
            (Some(_), _, _) => expanded,
            (None, Some(card), _) => card.agent_prompt(&expanded),
            (None, None, Some((_, card))) => card.agent_prompt(&expanded),
            (None, None, None) => expanded,
        };
        // Append untrusted external event payloads only after local directive
        // expansion so external ticket/PR text can never invoke `/skill` or
        // inline private `@note/<slug>` entries.
        let has_untrusted_suffix = input.untrusted_suffix.is_some();
        let agent_prompt = match input.untrusted_suffix {
            Some(suffix) if agent_prompt.trim().is_empty() => suffix,
            Some(suffix) => format!("{}\n\n{suffix}", agent_prompt.trim_end()),
            None => agent_prompt,
        };
        // MonoCode `monoTurn`: a Bot reads who it is ahead of the message.
        let agent_prompt = self.apply_bot_context(session_id, agent_prompt, cx);
        self.persist_session(session_id);
        let request = RunRequest {
            prompt: agent_prompt,
            attachments: input.attachments,
            plan: input.plan,
            purpose: RunPurpose::Turn,
            unattended: input.unattended,
            room_override: input.room_override,
        };
        self.start_run(session_id, request, pinned, cx);
        let link_source = if has_untrusted_suffix {
            typed
        } else {
            &input.text
        };
        self.link_first_work_item(session_id, link_source, cx);
    }

    /// MonoCode `onCompactContext`: the agent summarises the older context
    /// (Claude's `/compact`, Grok's own request) as a turn of its own,
    /// shown only as status lines.
    pub fn compact_context(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.is_agent_running_in(session_id) {
            return;
        }
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        if super::thread_fork::pending_history(session).is_some() {
            push_notice(
                session,
                "Send a message before compacting this new thread.",
                now_ms(),
            );
            self.persist_session(session_id);
            cx.notify();
            return;
        }
        if !can_compact(&session.harness) {
            let harness = harness::HarnessKind::from_id(&session.harness)
                .map_or(session.harness.clone(), |kind| kind.label().to_string());
            push_notice(
                session,
                &format!("{harness} does not support manual context compaction."),
                now_ms(),
            );
            self.persist_session(session_id);
            cx.notify();
            return;
        }
        push_notice(session, COMPACTING_NOTICE, now_ms());
        self.persist_session(session_id);
        let request = RunRequest {
            prompt: COMPACT_COMMAND.to_string(),
            attachments: Vec::new(),
            plan: false,
            purpose: RunPurpose::Compact,
            unattended: false,
            room_override: None,
        };
        let pinned = self.pin_session_account(session_id);
        self.start_run(session_id, request, pinned, cx);
    }

    /// Spawns the thread's harness for `request` and follows its events; a
    /// failure to start (`pinned` included) lands in the transcript.
    fn start_run(
        &mut self,
        session_id: &str,
        request: RunRequest,
        pinned: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let mode = request
            .room_override
            .as_ref()
            .and_then(|o| o.permission_mode)
            .unwrap_or_else(|| {
                self.session_permission_mode(self.sessions.iter().find(|s| s.id == session_id))
            });
        // A Bot's turn reaches the app through `bencode app`.
        let app = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.work_dir().to_string())
            .and_then(|cwd| self.app_access_for(session_id, &cwd));
        if app.is_some() && !self.is_room_run(session_id) {
            // A session a Bot started is watched for silence while it works.
            self.follow_worker_turn(session_id, cx);
        }
        // A Bot's standing rules, for a harness that holds them.
        let system_prompt = request
            .room_override
            .as_ref()
            .and_then(|o| o.system_prompt.clone())
            .or_else(|| self.bot_system_prompt(session_id));
        let mcp_read_only = self.room_mcp_read_only(session_id);
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        let remote = crate::remote::is_remote(session.work_dir());
        #[cfg(target_os = "macos")]
        let computer = (request.purpose == RunPurpose::Turn
            && !request.plan
            && !remote
            && !request.unattended
            && !self.is_habit_run(session_id))
        .then(|| self.computer_use_launch())
        .flatten();
        #[cfg(not(target_os = "macos"))]
        let computer: Option<(bencode_core::mcp::McpLaunch, String)> = None;
        let computer_turn = computer.as_ref().map(|(_, token)| token.clone());
        let browser = (request.purpose == RunPurpose::Turn
            && !remote
            && !request.unattended
            && !self.is_habit_run(session_id))
        .then(|| self.browser_mcp_launch())
        .flatten();
        let browser_turn = browser.as_ref().map(|(_, token)| token.clone());
        let spawn = pinned
            .and_then(|()| {
                spawn_request_with_override(
                    session,
                    request.room_override.as_ref(),
                    &request.prompt,
                    mode,
                    self.claude_hooks_disabled,
                )
            })
            .map(|spawn| SpawnRequest {
                fresh_prompt: (request.purpose == RunPurpose::Turn
                    && request.room_override.is_none()
                    && spawn.resume_id.is_some()
                    && spawn.harness.may_start_over())
                .then(|| fresh_prompt(spawn.harness, &session.blocks, &request.prompt)),
                attachments: request.attachments.clone(),
                plan: request.plan,
                compact: request.purpose == RunPurpose::Compact,
                // The app's tools and connections live on this computer.
                mcp_servers: if request.purpose == RunPurpose::Turn && !remote {
                    [
                        browser.map(|(launch, _)| launch),
                        self.backlog_mcp_launch(mcp_read_only),
                        self.jira_mcp_launch(mcp_read_only),
                        computer.map(|(launch, _)| launch),
                    ]
                    .into_iter()
                    .flatten()
                    .collect()
                } else {
                    Vec::new()
                },
                computer_turn: computer_turn.clone(),
                browser_turn: browser_turn.clone(),
                app,
                system_prompt,
                ..spawn
            });
        let edits_after_applying = spawn
            .as_ref()
            .is_ok_and(|spawn| spawn.harness.reports_edits_after_applying());
        // The local harness waits for its baseline off the UI thread.
        let baseline = if spawn.is_ok()
            && request.purpose == RunPurpose::Turn
            && !self.is_bot_session(session_id)
            && !self.is_habit_run(session_id)
            && !remote
        {
            self.checkpoints
                .begin_turn(session_id, session.work_dir(), edits_after_applying)
        } else {
            None
        };
        let blocks_before = session.blocks.len();
        let started = spawn.and_then(|spawn| {
            let label = spawn.harness.label();
            if remote {
                crate::remote::spawn::spawn(&spawn).map(|turn| {
                    let remote = crate::app::remote_runs::RemoteRunRef {
                        machine: turn.machine,
                        run: turn.run,
                    };
                    (turn.handle, turn.events, Some(remote))
                })
            } else {
                let (handle, events) = harness::spawn_in_background_after(spawn, baseline);
                Ok((handle, events, None))
            }
            .map_err(|err| format!("Failed to start {label}: {err:#}"))
        });
        match started {
            Ok((handle, events, remote)) => {
                let auto_approve = mode == PermissionMode::FullAccess && !request.plan;
                let steers = handle.can_steer();
                self.track_run(session_id.to_string(), handle, events, auto_approve, cx);
                if let Some(run) = self.runs.get_mut(session_id) {
                    run.computer_turn = computer_turn;
                    run.browser_turn = browser_turn;
                    run.unattended = request.unattended;
                    run.can_steer = steers && request.purpose == RunPurpose::Turn;
                    run.edits_after_applying = edits_after_applying;
                    run.purpose = request.purpose;
                    run.remote = remote.clone();
                    run.room_speaker = request.room_override.as_ref().map(|o| RoomSpeakerInfo {
                        bot_id: o.bot_id.clone(),
                        bot_name: o.bot_name.clone(),
                        handoff_from: o.handoff_from.clone(),
                        handoff_from_name: o.handoff_from_name.clone(),
                        harness: o.harness.clone(),
                        model: o.model.clone(),
                        stamped_handoff: false,
                    });
                }
                if let Some(remote) = remote {
                    self.remember_remote_run(
                        session_id,
                        remote,
                        blocks_before,
                        request.purpose,
                        auto_approve,
                        cx,
                    );
                }
                self.sync_in_flight();
            }
            Err(message) => {
                log::error!("{message}");
                self.record_agent_outcome(session_id, DoneStatus::Failed);
                self.drop_bot_context(session_id);
                self.note_bot_turn_end(session_id, Some(DoneStatus::Failed));
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    let now = now_ms();
                    push_notice(session, &message, now);
                    finish_turn(session, now);
                }
                self.persist_session(session_id);
                if self.is_room_run(session_id) {
                    self.on_room_turn_failed(session_id, &message, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn track_run(
        &mut self,
        session_id: String,
        handle: HarnessProcessHandle,
        mut events: harness::EventRx,
        auto_approve: bool,
        cx: &mut Context<Self>,
    ) {
        self.unseen_agent_outcomes.remove(&session_id);
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.runs.insert(
            session_id.clone(),
            AgentRun {
                id: run_id,
                handle,
                pending_permissions: VecDeque::new(),
                computer_turn: None,
                browser_turn: None,
                unattended: false,
                outcome: None,
                automation: None,
                auto_approve,
                can_steer: false,
                pending_steers: Vec::new(),
                purpose: RunPurpose::Turn,
                compacted: None,
                edit_paths: HashMap::new(),
                edits_after_applying: false,
                last_saved: Instant::now(),
                background: Vec::new(),
                answered: false,
                remote: None,
                room_speaker: None,
            },
        );

        cx.spawn(async move |this, cx| {
            while let Some(first) = events.recv().await {
                // Coalesce bursts of deltas into one update and one re-render.
                let mut batch = vec![first];
                while let Ok(next) = events.try_recv() {
                    batch.push(next);
                }
                let thread_only = batch.iter().all(redraws_thread_only);
                // A usage report also moves the usage chip.
                let usage = batch
                    .iter()
                    .any(|event| matches!(event, AgentEvent::Usage { .. }));
                let applied = this.update(cx, |app, cx| {
                    for event in batch {
                        if let Some(request) = app.on_agent_event(&session_id, run_id, event) {
                            app.announce_input(&session_id, &request, cx);
                        }
                    }
                    if !thread_only {
                        #[cfg(target_os = "macos")]
                        if app
                            .current_run(&session_id, run_id)
                            .is_some_and(|run| run.outcome.is_some())
                        {
                            app.end_computer_use(run_id, cx);
                        }
                        cx.notify();
                        return None;
                    }
                    app.redraw_thread(&session_id, cx);
                    if usage {
                        app.redraw_regions(
                            &[
                                crate::ui::region::Region::Rail,
                                crate::ui::region::Region::CompactRail,
                            ],
                            cx,
                        );
                    }
                    // The floating chat follows the app's notifies.
                    app.is_bot_session(&session_id)
                        .then(|| app.bot_float_window())
                        .flatten()
                });
                match applied {
                    Ok(Some(float)) => {
                        let stepped = float.update(cx, |float, _, cx| {
                            if float.refresh(cx) {
                                cx.notify();
                            }
                        });
                        if let Err(err) = stepped {
                            log::debug!("floating chat closed during an agent update: {err:#}");
                        }
                    }
                    Ok(None) => {}
                    Err(_) => return,
                }
            }
            if let Err(err) = this.update(cx, |app, cx| app.finish_run(&session_id, run_id, cx)) {
                log::debug!("agent run ended after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// The live run of `session_id`, if it is still `run_id`.
    fn current_run(&mut self, session_id: &str, run_id: u64) -> Option<&mut AgentRun> {
        self.runs.get_mut(session_id).filter(|run| run.id == run_id)
    }

    /// Folds one event in; returns a permission request the user now has
    /// to answer, for its notification.
    fn on_agent_event(
        &mut self,
        session_id: &str,
        run_id: u64,
        event: AgentEvent,
    ) -> Option<PermissionRequest> {
        let focused = self.selected_session_id.as_deref() == Some(session_id);
        // A Bot works from the home folder, across projects: there is no
        // one checkout to snapshot, so its turns have no review card. Nor
        // does a turn on a machine.
        let bot = self.is_bot_session(session_id);
        let run = self.current_run(session_id, run_id)?;
        let tracked = !bot && run.remote.is_none();
        let from_turn_start = run.edits_after_applying;
        let save = save_due(&event, run.last_saved.elapsed());
        run.answered |= matches!(
            event,
            AgentEvent::TextDelta(_) | AgentEvent::ToolCallStart { .. }
        );
        match plan_event(run.auto_approve, &mut run.edit_paths, focused, event) {
            EventStep::UsageLimited(resets_at) => self.record_usage_limit(session_id, resets_at),
            EventStep::Compacted(tokens_after) => run.compacted = Some(tokens_after),
            EventStep::Background(tasks) => run.background = tasks,
            EventStep::AutoApprove(request) => {
                if !run.handle.respond_permission(&request, true) {
                    log::warn!("harness rejected auto-approval for {}", request.request_id);
                }
            }
            EventStep::Ask {
                request,
                focus_question,
            } => {
                if !run
                    .pending_permissions
                    .iter()
                    .any(|p| p.request_id == request.request_id)
                {
                    run.pending_permissions.push_back(request.clone());
                }
                run.last_saved = Instant::now();
                // The form takes the keys, as MonoCode focuses its options.
                if focus_question && run.pending_permissions.len() == 1 {
                    self.question_focus_wanted = true;
                }
                // The user may walk away while the prompt waits.
                self.persist_session(session_id);
                return Some(request);
            }
            EventStep::CancelPermission(request_id) => {
                let was_front = run
                    .pending_permissions
                    .front()
                    .is_some_and(|req| req.request_id == request_id);
                run.pending_permissions
                    .retain(|req| req.request_id != request_id);
                let next_is_question = run
                    .pending_permissions
                    .front()
                    .is_some_and(|req| req.tool == QUESTION_TOOL);
                if was_front {
                    if let Some(thread) = self.threads.get_mut(session_id) {
                        thread.question_ui = None;
                    }
                    if next_is_question && focused {
                        self.question_focus_wanted = true;
                    }
                }
            }
            EventStep::Apply {
                event,
                checkpoint,
                done,
            } => {
                if let Some(status) = done {
                    run.outcome = Some(status);
                    run.browser_turn = None;
                }
                if save {
                    run.last_saved = Instant::now();
                }
                let room_speaker = run.room_speaker.clone();
                let mut stamped_handoff = false;
                if let Some(ref speaker) = room_speaker
                    && let AgentEvent::SessionStarted {
                        provider_session_id,
                        ..
                    } = event
                {
                    self.record_room_provider_session(
                        session_id,
                        &speaker.bot_id,
                        provider_session_id,
                    );
                } else if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
                {
                    if let Some((paths, completed)) = checkpoint.filter(|_| tracked) {
                        let cwd = session.work_dir();
                        if completed {
                            self.checkpoints.capture(session_id, cwd, paths);
                        } else {
                            self.checkpoints
                                .prepare(session_id, cwd, paths, from_turn_start);
                        }
                    }
                    let before = session.blocks.len();
                    apply_event(session, event, now_ms());
                    if let Some(ref speaker) = room_speaker
                        && session.blocks.len() > before
                    {
                        let mut first_handoff = !speaker.stamped_handoff;
                        for block in &mut session.blocks[before..] {
                            let b = Arc::make_mut(block);
                            if matches!(b.role.as_str(), "assistant" | "reasoning" | "tool") {
                                b.extra.insert(
                                    crate::bots::rooms::SPEAKER_KEY.into(),
                                    json!(speaker.bot_id),
                                );
                                b.extra.insert(
                                    crate::bots::rooms::SPEAKER_NAME_KEY.into(),
                                    json!(speaker.bot_name),
                                );
                                if b.role == "assistant" {
                                    b.turn_model = Some(TurnModel {
                                        harness: Some(speaker.harness.clone()),
                                        id: Some(speaker.model.clone()),
                                        name: Some(catalog::label_for(&speaker.model)),
                                    });
                                    if first_handoff {
                                        if let Some(ref from) = speaker.handoff_from {
                                            b.extra.insert(
                                                crate::bots::rooms::HANDOFF_FROM_KEY.into(),
                                                json!(from),
                                            );
                                        }
                                        if let Some(ref from_name) = speaker.handoff_from_name {
                                            b.extra.insert(
                                                crate::bots::rooms::HANDOFF_FROM_NAME_KEY.into(),
                                                json!(from_name),
                                            );
                                        }
                                        first_handoff = false;
                                        stamped_handoff = true;
                                    }
                                }
                            }
                        }
                    }
                }
                if stamped_handoff
                    && let Some(run) = self.current_run(session_id, run_id)
                    && let Some(speaker) = run.room_speaker.as_mut()
                {
                    speaker.stamped_handoff = true;
                }
                if save {
                    self.persist_session(session_id);
                }
            }
        }
        None
    }

    fn finish_run(&mut self, session_id: &str, run_id: u64, cx: &mut Context<Self>) {
        if self.current_run(session_id, run_id).is_none() {
            return;
        }
        let Some(mut run) = self.runs.remove(session_id) else {
            return;
        };
        self.prune_transcripts();
        #[cfg(target_os = "macos")]
        self.end_computer_use(run.id, cx);
        if run.remote.is_some() {
            self.forget_remote_run(session_id, cx);
        }
        self.sync_in_flight();
        if run.remote.is_none() {
            self.find_codex_limit_reset(session_id, cx);
            // The turn spent the account's usage (a remote one, its machine's).
            self.reload_turn_usage(session_id, cx);
        }
        if self.is_habit_run(session_id) {
            let completed = run.outcome == Some(DoneStatus::Completed);
            self.habit_run_settled(session_id, completed, cx);
            return;
        }
        self.record_agent_outcome(session_id, run.outcome.unwrap_or(DoneStatus::Failed));
        let mut compacted = false;
        if run.purpose == RunPurpose::Compact
            && let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
        {
            match compact_end(run.compacted, run.outcome) {
                CompactEnd::Confirmed(tokens) => {
                    push_notice(session, COMPACTED_NOTICE, now_ms());
                    if let Some(tokens) = tokens {
                        session.context_used = Some(tokens);
                    }
                    compacted = true;
                }
                CompactEnd::Unconfirmed => {
                    let notice = unconfirmed_compact(&session.harness);
                    push_notice(session, &notice, now_ms());
                }
                CompactEnd::Cancelled => {}
            }
        }
        if !run.pending_steers.is_empty() {
            let pending = std::mem::take(&mut run.pending_steers);
            let session = self.sessions.iter_mut().find(|s| s.id == session_id);
            let thread = self.threads.entry(session_id.to_string()).or_default();
            let recovered = recover_unaccepted_steers(
                pending,
                session,
                &mut thread.queue,
                &mut self.queue_editing,
                session_id,
            );
            if recovered > 0 {
                thread.queue_paused = false;
                log::info!(
                    "thread {session_id}: recovered {recovered} follow-up(s) sent as the turn ended"
                );
            }
        }
        self.persist_session(session_id);
        let is_room = self.is_room_run(session_id);
        if !is_room {
            self.close_automation_run(&run, automation_status(run.outcome), cx);
        }
        if run.purpose == RunPurpose::Turn {
            // A turn that ended badly after the provider answered it still
            // reached the provider, context and all.
            let accepted = run.outcome == Some(DoneStatus::Completed) || run.answered;
            self.record_bot_context(session_id, accepted, cx);
            // The provider compacted on its own, mid-turn.
            compacted |= run.compacted.is_some();
        }
        if compacted {
            self.forget_bot_context(session_id, cx);
        }
        if is_room && run.purpose == RunPurpose::Turn {
            let accepted = run.outcome == Some(DoneStatus::Completed) || run.answered;
            let room_continues = self.on_room_turn_settled(session_id, run.outcome, accepted, cx);
            self.workspace_mut(cx, |cache| cache.turn_ended.insert(session_id.to_string()));
            self.refresh_workspace(cx);
            self.load_session_review(session_id, cx);
            self.refresh_git_actions(session_id, cx);
            if !room_continues {
                self.announce_turn_finished(session_id, cx);
                self.send_next_queued(session_id, cx);
            }
            cx.notify();
            return;
        }
        if run.purpose == RunPurpose::Turn {
            self.note_bot_reply(session_id, cx);
            self.note_bot_turn_end(session_id, run.outcome);
            self.announce_turn_finished(session_id, cx);
            self.session_turn_settled(session_id, run.outcome, cx);
        }
        // The agent has most likely edited files, and may have switched branch.
        self.workspace_mut(cx, |cache| cache.turn_ended.insert(session_id.to_string()));
        self.refresh_workspace(cx);
        self.load_session_review(session_id, cx);
        self.refresh_git_actions(session_id, cx);
        self.send_next_queued(session_id, cx);
        cx.notify();
    }

    /// Starts the oldest queued prompt of a thread whose turn just ended
    /// (MonoCode `canDispatchQueuedHead`).
    fn send_next_queued(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.is_agent_running_in(session_id) {
            return;
        }
        let editing_head = self
            .queue_editing
            .as_ref()
            .is_some_and(|(sid, ix)| sid == session_id && *ix == 0);
        let (paused, usage_limited, queued) =
            self.thread(session_id).map_or((false, false, false), |t| {
                (t.queue_paused, t.usage_limit.is_some(), !t.queue.is_empty())
            });
        match queue_dispatch(paused, usage_limited, editing_head) {
            QueueDispatch::Wait => return,
            QueueDispatch::Hold => {
                self.thread_mut(session_id).queue_held = true;
                return;
            }
            QueueDispatch::Send => {}
        }
        // The head stays queued; Resume sends it once the thread can run.
        if let Some(why) = self.turn_blocked(session_id) {
            if queued {
                log::warn!("thread {session_id} {why}; queued prompt kept");
                self.thread_mut(session_id).queue_paused = true;
            }
            return;
        }
        let Some(next) = self.threads.get_mut(session_id).and_then(|thread| {
            pop_queue_head(&mut thread.queue, &mut self.queue_editing, session_id)
        }) else {
            return;
        };
        self.send_turn(session_id, next, cx);
    }

    /// Stops a thread's agent. Its queue is kept, but nothing is sent until
    /// the user sends again (MonoCode pauses the queue on interrupt).
    pub fn stop_agent(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(mut run) = self.runs.remove(session_id) else {
            return;
        };
        self.prune_transcripts();
        #[cfg(target_os = "macos")]
        self.end_computer_use(run.id, cx);
        run.handle.cancel();
        self.sync_in_flight();
        self.forget_remote_run(session_id, cx);
        if self.is_habit_run(session_id) {
            self.habit_run_settled(session_id, false, cx);
            return;
        }
        self.record_agent_outcome(session_id, DoneStatus::Cancelled);
        self.drop_bot_context(session_id);
        self.note_bot_turn_end(session_id, None);
        if self.is_room_run(session_id) {
            self.on_room_turn_stopped(session_id, cx);
        } else {
            self.close_automation_run(&run, RunStatus::Cancelled, cx);
        }
        self.session_turn_stopped(session_id, cx);
        if !run.pending_steers.is_empty() {
            let pending = std::mem::take(&mut run.pending_steers);
            let session = self.sessions.iter_mut().find(|s| s.id == session_id);
            let thread = self.threads.entry(session_id.to_string()).or_default();
            recover_unaccepted_steers(
                pending,
                session,
                &mut thread.queue,
                &mut self.queue_editing,
                session_id,
            );
        }
        if let Some(thread) = self.threads.get_mut(session_id)
            && !thread.queue.is_empty()
        {
            thread.queue_paused = true;
        }
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            let now = now_ms();
            cancel_open_tools(session);
            push_notice(session, STOPPED_NOTICE, now);
            finish_turn(session, now);
        }
        self.persist_session(session_id);
        self.workspace_mut(cx, |cache| cache.turn_ended.insert(session_id.to_string()));
        self.refresh_workspace(cx);
        cx.notify();
    }

    /// Links the running turn of `session_id` to an automation run row.
    pub fn attach_automation_run(&mut self, session_id: &str, link: AutomationLink) {
        if let Some(run) = self.runs.get_mut(session_id) {
            run.automation = Some(link);
        }
    }

    /// ⌘Q: quits at once unless agents are running (MonoCode asks then)
    /// or automation edits are unsaved.
    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.runs.is_empty() && !self.automation_edits_unsaved(cx) {
            cx.quit();
            return;
        }
        self.quit_confirm_open = true;
        cx.notify();
    }

    /// Quit or window close: stops every run, marks its turn interrupted,
    /// saves it, and waits for the writer. The in-flight list is left as
    /// it is, for the next launch to resume. Needs no `cx`: it also runs
    /// from `on_release`.
    pub(crate) fn interrupt_runs_for_quit(&mut self) {
        #[cfg(target_os = "macos")]
        self.computer_use.revoke();
        let runs: Vec<(String, AgentRun)> = self.runs.drain().collect();
        for (session_id, run) in &runs {
            // A machine's turn goes on there; the next launch follows it
            // again from its record (`remote_runs.rs`).
            if run.remote.is_some() {
                self.persist_session(session_id);
                continue;
            }
            run.handle.cancel();
            // Recorded as the next launch's recovery would, so it shows as
            // interrupted, not as stopped by the user.
            self.write_automation_run_end(run, RunStatus::Cancelled, Some(INTERRUPTED));
            if let Some(session) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                mark_turn_interrupted(session, now_ms());
            }
            self.persist_session(session_id);
        }
        // MonoCode: each stopped child gets its SIGTERM grace before BenCode
        // goes (Claude may be saving a refreshed sign-in), at most once
        // over for all of them.
        let deadline = std::time::Instant::now() + crate::harness::process::RETIRE_GRACE;
        for (session_id, run) in &runs {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if run.remote.is_none() && !run.handle.wait_ended(left) {
                log::warn!("thread {session_id}: its agent was still stopping at quit");
            }
        }
        // Without runs too: other saves may still be queued.
        if let Some(writer) = &self.db_writer
            && !writer.flush(Duration::from_secs(3))
        {
            log::error!("quit before every thread was saved");
        }
    }

    /// Closes the automation run `run` carried out, then reloads the
    /// Automations list, its cards and badge, once that has landed.
    fn close_automation_run(&mut self, run: &AgentRun, status: RunStatus, cx: &mut Context<Self>) {
        let error = (status == RunStatus::Failed).then_some("The agent turn failed.");
        if self.write_automation_run_end(run, status, error) {
            // Queued behind the write, so it reads it.
            self.refresh_automations(cx);
        }
    }

    /// Queues the end of the automation run `run` carried out, if any.
    fn write_automation_run_end(
        &self,
        run: &AgentRun,
        status: RunStatus,
        error: Option<&'static str>,
    ) -> bool {
        let Some(link) = &run.automation else {
            return false;
        };
        let run_id = link.run_id.clone();
        self.db_write("close automation run", move |db| {
            db.finish_automation_run(&run_id, status, error)
        });
        true
    }

    /// Answers the permission prompt of `session_id`'s run.
    /// Replies to the agent's `AskUserQuestion`: `Some(input)` allows the
    /// tool with the answers filled in, `None` skips it.
    pub fn answer_question(
        &mut self,
        session_id: &str,
        request_id: &str,
        answered: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.runs.get_mut(session_id) else {
            return;
        };
        if !run
            .pending_permissions
            .front()
            .is_some_and(|req| req.request_id == request_id)
        {
            return;
        }
        let Some(mut request) = run.pending_permissions.pop_front() else {
            return;
        };
        let allow = answered.is_some();
        if let Some(input) = answered {
            request.input = input;
        }
        if !run.handle.respond_permission(&request, allow) {
            log::warn!("harness rejected the answer to {}", request.request_id);
        }
        let next_is_question = run
            .pending_permissions
            .front()
            .is_some_and(|next| next.tool == QUESTION_TOOL);
        if let Some(thread) = self.threads.get_mut(session_id) {
            thread.question_ui = None;
        }
        if next_is_question && self.selected_session_id.as_deref() == Some(session_id) {
            self.question_focus_wanted = true;
        }
        cx.notify();
    }

    pub fn answer_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.runs.get_mut(session_id) else {
            return;
        };
        if !run
            .pending_permissions
            .front()
            .is_some_and(|req| req.request_id == request_id)
        {
            return;
        }
        let Some(request) = run.pending_permissions.pop_front() else {
            return;
        };
        if !run.handle.respond_permission(&request, allow) {
            log::warn!(
                "harness rejected permission reply for {}",
                request.request_id
            );
        }
        let next_is_question = run
            .pending_permissions
            .front()
            .is_some_and(|next| next.tool == QUESTION_TOOL);
        if next_is_question && self.selected_session_id.as_deref() == Some(session_id) {
            self.question_focus_wanted = true;
        }
        cx.notify();
    }

    /// Saves one session to SQLite: queued on the writer thread, so the UI
    /// does not wait for it. Errors are logged, not swallowed.
    pub fn persist_session(&self, session_id: &str) {
        // A habit's run is never kept (MonoCode `ephemeral`).
        if self.is_habit_run(session_id) {
            return;
        }
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        match &self.db_writer {
            // A snapshot: the transcript keeps changing while the write waits.
            Some(writer) => writer.save(session.clone()),
            None => {
                if let Err(err) = self.db.upsert_session(session) {
                    log::error!("failed to save session {session_id}: {err:#}");
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn spawn_request(
    session: &SessionRow,
    prompt: &str,
    mode: PermissionMode,
    disable_hooks: bool,
) -> Result<SpawnRequest, String> {
    spawn_request_with_override(session, None, prompt, mode, disable_hooks)
}

fn spawn_request_with_override(
    session: &SessionRow,
    room_override: Option<&RoomTurnOverride>,
    prompt: &str,
    mode: PermissionMode,
    disable_hooks: bool,
) -> Result<SpawnRequest, String> {
    let harness_id = room_override
        .map(|o| o.harness.as_str())
        .unwrap_or(&session.harness);
    let model = room_override
        .map(|o| o.model.as_str())
        .unwrap_or(&session.model);
    let model_settings = room_override
        .map(|o| o.model_settings.as_ref())
        .unwrap_or(session.model_settings.as_ref());
    let resume_id = room_override
        .map(|o| o.provider_session_id.clone())
        .unwrap_or_else(|| session.provider_session_id.clone())
        .filter(|id| !id.is_empty());
    let account_id = room_override
        .map(|o| o.provider_account_id.as_deref())
        .unwrap_or(session.provider_account_id.as_deref());
    let harness = HarnessKind::from_id(harness_id)
        .ok_or_else(|| format!("BenCode cannot drive the `{harness_id}` harness yet."))?;
    Ok(SpawnRequest {
        harness,
        cwd: session.work_dir().to_string(),
        prompt: super::thread_fork::with_history(session, prompt),
        model: catalog::cli_model_id(model),
        permission: mode.policy(),
        resume_id,
        disable_hooks,
        attachments: Vec::new(),
        plan: false,
        compact: false,
        settings: catalog::resolved_settings(model, model_settings),
        // On a machine the CLI runs under that machine's own sign-in.
        account: if crate::remote::is_remote(session.work_dir()) {
            None
        } else {
            AccountProfile::resolve(harness_id, account_id)
        },
        computer_turn: None,
        browser_turn: None,
        mcp_servers: Vec::new(),
        app: None,
        system_prompt: None,
        fresh_prompt: None,
    })
}

pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn turn_model(session: &SessionRow) -> TurnModel {
    TurnModel {
        harness: Some(session.harness.clone()),
        id: Some(session.model.clone()),
        name: Some(catalog::label_for(&session.model)),
    }
}

/// Appends the user's prompt and names the thread after it if still untitled.
pub fn start_turn(session: &mut SessionRow, prompt: &str, now: i64, files: &[Attachment]) {
    let base_id = format!("usr-{now}");
    let id = if session.blocks.iter().any(|b| b.id == base_id) {
        format!("{base_id}-{}", session.blocks.len())
    } else {
        base_id
    };
    let mut block = Block::new(id, "user", prompt);
    block.started_at = Some(now);
    block.turn_model = Some(turn_model(session));
    if !files.is_empty() {
        let kept: Vec<Value> = files.iter().map(Attachment::to_block_json).collect();
        block.extra.insert("attachments".into(), Value::Array(kept));
    }
    session.blocks.push(block.into());
    session.updated_at = now;

    if session.title.is_empty() || session.title == NEW_SESSION_TITLE {
        session.title = title_from_prompt(prompt);
    }
}

pub(crate) fn title_from_prompt(prompt: &str) -> String {
    let first_line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| prompt.trim());
    match first_line.char_indices().nth(TITLE_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", first_line[..cut].trim_end()),
        None => first_line.to_string(),
    }
}

/// MonoCode `applyTurnMetrics`: the latest user block's `turnMetrics`
/// takes every count the provider reported, keeping the others.
fn record_turn_metrics(session: &mut SessionRow, metrics: &TurnMetrics) {
    let Some(user) = session
        .blocks
        .iter_mut()
        .rev()
        .find(|b| b.role == "user")
        .map(Arc::make_mut)
    else {
        return;
    };
    let entry = user
        .extra
        .entry("turnMetrics")
        .or_insert_with(|| Value::Object(Default::default()));
    if !entry.is_object() {
        *entry = Value::Object(Default::default());
    }
    let Some(stored) = entry.as_object_mut() else {
        return;
    };
    let counts = [
        ("inputTokens", metrics.input_tokens),
        ("outputTokens", metrics.output_tokens),
        ("cacheReadTokens", metrics.cache_read_tokens),
        ("cacheWriteTokens", metrics.cache_write_tokens),
    ];
    for (key, value) in counts {
        if let Some(value) = value {
            stored.insert(key.into(), value.into());
        }
    }
    if let Some(percent) = metrics.cache_hit_percent {
        stored.insert("cacheHitPercent".into(), json!(percent));
    }
}

/// Records how long the latest user turn took, as MonoCode does.
fn finish_turn(session: &mut SessionRow, now: i64) {
    if let Some(user) = session.blocks.iter_mut().rev().find(|b| b.role == "user")
        && let Some(started) = user.started_at
    {
        Arc::make_mut(user).duration_ms = Some(now.saturating_sub(started));
    }
}

/// Tool rows still running become cancelled: their turn is over.
pub(super) fn cancel_open_tools(session: &mut SessionRow) {
    for block in &mut session.blocks {
        let open = block
            .tool
            .as_ref()
            .and_then(|tool| tool.get("status"))
            .and_then(Value::as_str)
            .is_some_and(|status| {
                matches!(
                    status.to_ascii_lowercase().as_str(),
                    "in_progress" | "pending" | "running"
                )
            });
        if let Some(tool) = open
            .then(|| Arc::make_mut(block).tool.as_mut())
            .flatten()
            .and_then(Value::as_object_mut)
        {
            tool.insert("status".into(), json!("cancelled"));
        }
    }
}

/// MonoCode `markTurnInterrupted` (inFlight.ts): open tools become
/// cancelled and the turn ends with an interrupt notice (once).
pub(super) fn mark_turn_interrupted(session: &mut SessionRow, now: i64) {
    cancel_open_tools(session);
    let noted = session
        .blocks
        .last()
        .is_some_and(|b| b.role == "system" && b.text.as_deref() == Some(INTERRUPT_NOTICE));
    if !noted {
        let mut block = Block::new(
            format!("sys-{now}-{}", session.blocks.len()),
            "system",
            INTERRUPT_NOTICE,
        );
        block.extra.insert("notice".into(), json!("interrupt"));
        session.blocks.push(block.into());
    }
    finish_turn(session, now);
}

/// MonoCode `appendStatus`: a row in the work trail, not a notice.
fn push_status(session: &mut SessionRow, text: &str, now: i64) {
    let mut block = Block::new(
        format!("sys-{now}-{}", session.blocks.len()),
        "system",
        text,
    );
    block.started_at = Some(now);
    session.blocks.push(block.into());
}

fn push_notice(session: &mut SessionRow, message: &str, now: i64) {
    push_notice_of(session, message, "error", now);
}

fn push_notice_of(session: &mut SessionRow, message: &str, kind: &str, now: i64) {
    let mut block = Block::new(
        format!("sys-{now}-{}", session.blocks.len()),
        "system",
        message,
    );
    block.extra.insert("notice".into(), json!(kind));
    session.blocks.push(block.into());
}

/// The message for a harness that lost the thread's session, so the new
/// one picks the thread up from a Handoff recap instead of starting blank.
fn fresh_prompt(harness: HarnessKind, blocks: &[Arc<Block>], prompt: &str) -> String {
    HandoffCard::new(harness, harness, blocks, prompt).agent_prompt(prompt)
}

/// What the reader sees when the harness lost the thread's session: the
/// new one knows only the recap BenCode sent with the message.
fn started_over_notice(agent: &str) -> String {
    format!(
        "{agent} could not restore this thread's earlier conversation, so it started a new session with a recap of the thread. Details the recap leaves out are lost."
    )
}

/// Folds one harness event into the transcript.
pub fn apply_event(session: &mut SessionRow, event: AgentEvent, now: i64) {
    session.updated_at = now;
    match event {
        AgentEvent::SessionStarted {
            provider_session_id,
            started_over,
        } => {
            super::thread_fork::session_started(session);
            session.provider_session_id = Some(provider_session_id);
            if started_over {
                let agent =
                    HarnessKind::from_id(&session.harness).map_or("The agent", |kind| kind.label());
                let notice = started_over_notice(agent);
                push_notice_of(session, &notice, "started-over", now);
            }
        }
        AgentEvent::TextDelta(delta) => append_text(session, "assistant", &delta, now),
        AgentEvent::ThinkingDelta(delta) => append_text(session, "reasoning", &delta, now),
        AgentEvent::ToolCallStart { id, name, input } => {
            start_tool(session, &id, &name, &input, now)
        }
        AgentEvent::ToolCallFinish {
            id,
            output,
            success,
            patch,
        } => finish_tool(session, &id, &output, success, patch.as_ref()),
        AgentEvent::Usage {
            total_tokens,
            context_window,
            ..
        } => {
            session.context_used = i64::try_from(total_tokens).ok();
            // The CLI's own window wins over the catalog's guess.
            if let Some(window) = context_window.and_then(|w| i64::try_from(w).ok()) {
                session.context_window = Some(window);
            }
            // The ring appears with the first report for Claude (whose
            // window arrives only on the final result); other harnesses
            // supply their own model window.
            if session.context_window.is_none() {
                session.context_window = crate::harness::catalog::default_context_window(
                    &session.model,
                    session.model_settings.as_ref(),
                );
            }
        }
        AgentEvent::Tasks(items) => crate::app::task_list::upsert(session, &items, now),
        AgentEvent::AgentStep { call_id, step } => {
            crate::app::subagents::record_step(session, &call_id, &step)
        }
        AgentEvent::AgentModel { call_id, model } => {
            crate::app::subagents::record_model(session, &call_id, &model)
        }
        AgentEvent::Status(text) => push_status(session, &text, now),
        AgentEvent::TurnMetrics(metrics) => record_turn_metrics(session, &metrics),
        // Kept by the run and the app rather than the transcript.
        AgentEvent::Compacted { .. }
        | AgentEvent::UsageLimited { .. }
        | AgentEvent::Background(_) => {}
        AgentEvent::Error(message) => push_notice(session, &message, now),
        AgentEvent::Done(status) => {
            finish_turn(session, now);
            if status == DoneStatus::Failed {
                log::warn!("agent turn in session {} failed", session.id);
            }
        }
        // Held by the app until the user answers; never persisted.
        AgentEvent::PermissionRequest(_) | AgentEvent::PermissionCancelled { .. } => {}
    }
}

/// Streams into the trailing block of `role`, or opens a new one.
fn append_text(session: &mut SessionRow, role: &str, delta: &str, now: i64) {
    if let Some(last) = session
        .blocks
        .last_mut()
        .filter(|b| b.role == role && b.tool.is_none())
    {
        let last = Arc::make_mut(last);
        last.text.get_or_insert_with(String::new).push_str(delta);
        return;
    }
    let prefix = if role == "assistant" { "ast" } else { "rsn" };
    let mut block = Block::new(
        format!("{prefix}-{now}-{}", session.blocks.len()),
        role,
        delta,
    );
    block.started_at = Some(now);
    if role == "assistant" {
        block.turn_model = Some(turn_model(session));
    }
    session.blocks.push(block.into());
}

fn tool_block_mut<'a>(session: &'a mut SessionRow, call_id: &str) -> Option<&'a mut Block> {
    session
        .blocks
        .iter_mut()
        .rev()
        .find(|b| {
            b.tool.as_ref().is_some_and(|t| {
                t.get("callId").and_then(Value::as_str) == Some(call_id)
                    && t.get("status").and_then(Value::as_str) == Some("in_progress")
            })
        })
        .map(Arc::make_mut)
}

fn start_tool(session: &mut SessionRow, call_id: &str, name: &str, input: &Value, now: i64) {
    let title = summarize_tool_input(name, input);
    let kind = tool_kind(name);
    // BenCode's own field, MonoCode ignores it: the files an edit touches,
    // which the git pill checks for the thread's own changes.
    let paths = if kind == "edit" {
        edit_paths(input)
    } else {
        Vec::new()
    };
    if let Some(existing) = tool_block_mut(session, call_id) {
        if let Some(tool) = existing.tool.as_mut().and_then(Value::as_object_mut) {
            tool.insert("kind".into(), json!(kind));
            tool.insert("title".into(), json!(title));
            if !paths.is_empty() {
                tool.insert("paths".into(), json!(paths));
            }
        }
        return;
    }
    // Codex restarts item numbering (`item_0`, …) on resumed turns: keep each
    // block's element id unique when a call id repeats in a later turn.
    let base_id = format!("tool-{call_id}");
    let block_id = if session.blocks.iter().any(|b| b.id == base_id) {
        format!("{base_id}-{now}-{}", session.blocks.len())
    } else {
        base_id
    };
    let mut block = Block::new(block_id, "tool", "");
    block.started_at = Some(now);
    let mut tool = json!({
        "callId": call_id,
        "kind": kind,
        "title": title,
        "status": "in_progress",
    });
    if !paths.is_empty() {
        tool["paths"] = json!(paths);
    }
    block.tool = Some(tool);
    session.blocks.push(block.into());
}

fn finish_tool(
    session: &mut SessionRow,
    call_id: &str,
    output: &str,
    success: bool,
    patch: Option<&EditPatch>,
) {
    let Some(block) = tool_block_mut(session, call_id) else {
        log::debug!("result for unknown tool call {call_id}");
        return;
    };
    let Some(tool) = block.tool.as_mut().and_then(Value::as_object_mut) else {
        return;
    };
    tool.insert(
        "status".into(),
        json!(if success { "completed" } else { "failed" }),
    );
    if !output.is_empty() {
        tool.insert(
            "detail".into(),
            json!(truncate(output, MAX_TOOL_OUTPUT_CHARS)),
        );
    }
    // BenCode's own field; MonoCode ignores it.
    if let Some(patch) = patch {
        match serde_json::to_value(patch) {
            Ok(value) => {
                tool.insert("patch".into(), value);
            }
            Err(err) => log::warn!("could not keep the patch of {call_id}: {err}"),
        }
    }
}

/// MonoCode's tool `kind` vocabulary, which the transcript keys icons off.
pub(super) fn tool_kind(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "bash" | "shell" | "run_command" | "exec" => "execute",
        "edit"
        | "edit_file"
        | "multiedit"
        | "write"
        | "write_file"
        | "notebookedit"
        | "write_to_file"
        | "replace_file_content" => "edit",
        "read" | "read_file" | "view_file" => "read",
        "grep" | "glob" | "websearch" | "grep_search" | "find_by_name" | "search_web" => "search",
        "task" | "agent" | "invoke_subagent" => "agent",
        "skill" => "skill",
        _ => "other",
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}\n… (truncated)", &text[..cut]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionRow {
        SessionRow {
            id: "s1".into(),
            title: NEW_SESSION_TITLE.into(),
            cwd: "/tmp".into(),
            harness: "claude".into(),
            model: "claude:opus".into(),
            ..Default::default()
        }
    }

    fn roles(session: &SessionRow) -> Vec<&str> {
        session.blocks.iter().map(|b| b.role.as_str()).collect()
    }

    #[test]
    fn start_turn_adds_user_block_and_titles_thread() {
        let mut s = session();
        start_turn(&mut s, "Fix the login bug\nwith details", 10, &[]);
        assert_eq!(roles(&s), ["user"]);
        assert_eq!(s.title, "Fix the login bug");
        assert_eq!(
            s.blocks[0].turn_model.as_ref().unwrap().name.as_deref(),
            Some("Opus")
        );

        let long_prompt = "Ở monocode gpui, khi setting ảnh background ở chat pane thì nền bị tối hơn so với phần còn lại";
        assert_eq!(title_from_prompt(long_prompt), long_prompt);
        let huge = "a".repeat(TITLE_MAX_CHARS + 20);
        let cut = title_from_prompt(&huge);
        assert!(cut.ends_with('…'));
        assert_eq!(cut.chars().count(), TITLE_MAX_CHARS + 1);
    }

    #[test]
    fn deltas_stream_into_separate_reasoning_and_assistant_blocks() {
        let mut s = session();
        start_turn(&mut s, "hi", 1, &[]);
        for event in [
            AgentEvent::ThinkingDelta("think ".into()),
            AgentEvent::ThinkingDelta("more".into()),
            AgentEvent::TextDelta("Hel".into()),
            AgentEvent::TextDelta("lo".into()),
        ] {
            apply_event(&mut s, event, 2);
        }
        assert_eq!(roles(&s), ["user", "reasoning", "assistant"]);
        assert_eq!(s.blocks[1].text.as_deref(), Some("think more"));
        assert_eq!(s.blocks[2].text.as_deref(), Some("Hello"));
    }

    #[test]
    fn tool_calls_become_tool_blocks_and_split_text() {
        let mut s = session();
        apply_event(&mut s, AgentEvent::TextDelta("Let me look.".into()), 1);
        let start = AgentEvent::ToolCallStart {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
        };
        apply_event(&mut s, start.clone(), 2);
        apply_event(&mut s, start, 2); // duplicate announcement is ignored
        apply_event(
            &mut s,
            AgentEvent::ToolCallFinish {
                id: "t1".into(),
                output: "a.rs".into(),
                success: true,
                patch: None,
            },
            3,
        );
        apply_event(&mut s, AgentEvent::TextDelta("Done.".into()), 4);

        assert_eq!(roles(&s), ["assistant", "tool", "assistant"]);
        let tool = s.blocks[1].tool.as_ref().unwrap();
        assert_eq!(tool["kind"], "execute");
        assert_eq!(tool["title"], "ls");
        assert_eq!(tool["status"], "completed");
        assert_eq!(tool["detail"], "a.rs");
    }

    #[test]
    fn a_session_started_over_is_noticed() {
        let mut s = session();
        s.harness = "antigravity".into();
        s.provider_session_id = Some("old".into());
        apply_event(
            &mut s,
            AgentEvent::SessionStarted {
                provider_session_id: "new".into(),
                started_over: true,
            },
            1,
        );
        assert_eq!(s.provider_session_id.as_deref(), Some("new"));
        assert_eq!(roles(&s), ["system"]);
        assert_eq!(s.blocks[0].extra["notice"], "started-over");
        assert_eq!(
            s.blocks[0].text.as_deref(),
            Some(started_over_notice("Antigravity").as_str())
        );
    }

    #[test]
    fn a_fresh_prompt_carries_the_thread_and_the_message() {
        let mut s = session();
        start_turn(&mut s, "fix the branch picker", 1, &[]);
        apply_event(&mut s, AgentEvent::TextDelta("Fixed it.".into()), 2);
        start_turn(&mut s, "commit", 3, &[]);
        let prompt = fresh_prompt(HarnessKind::Antigravity, &s.blocks, "commit");
        assert!(prompt.contains("fix the branch picker"), "{prompt}");
        assert!(prompt.contains("Fixed it."), "{prompt}");
        assert!(prompt.contains("commit"), "{prompt}");
    }

    #[test]
    fn session_started_and_usage_update_session() {
        let mut s = session();
        apply_event(
            &mut s,
            AgentEvent::SessionStarted {
                provider_session_id: "abc".into(),
                started_over: false,
            },
            1,
        );
        apply_event(
            &mut s,
            AgentEvent::Usage {
                input_tokens: 5,
                output_tokens: 5,
                total_tokens: 10,
                context_window: None,
            },
            1,
        );
        assert_eq!(s.provider_session_id.as_deref(), Some("abc"));
        assert_eq!(s.context_used, Some(10));
        assert_eq!(s.context_window, Some(200_000));

        // Non-Claude models never fall back to Claude's 200K window.
        let mut codex = session();
        codex.harness = "codex".into();
        codex.model = "codex:gpt-6.2-sol".into();
        apply_event(
            &mut codex,
            AgentEvent::Usage {
                input_tokens: 5,
                output_tokens: 5,
                total_tokens: 10,
                context_window: None,
            },
            1,
        );
        assert_eq!(codex.context_window, None);
        apply_event(
            &mut codex,
            AgentEvent::Usage {
                input_tokens: 150_000,
                output_tokens: 8_483,
                total_tokens: 158_483,
                context_window: Some(475_000),
            },
            2,
        );
        assert_eq!(codex.context_used, Some(158_483));
        assert_eq!(codex.context_window, Some(475_000));
    }

    #[test]
    fn errors_become_system_notices_and_done_records_duration() {
        let mut s = session();
        start_turn(&mut s, "hi", 100, &[]);
        apply_event(&mut s, AgentEvent::Error("boom".into()), 150);
        apply_event(&mut s, AgentEvent::Done(DoneStatus::Failed), 400);
        assert_eq!(roles(&s), ["user", "system"]);
        assert_eq!(s.blocks[1].extra["notice"], "error");
        assert_eq!(s.blocks[0].duration_ms, Some(300));
    }

    #[test]
    fn spawn_request_maps_model_policy_and_resume() {
        let mut s = session();
        s.provider_session_id = Some("resume-me".into());
        let req = spawn_request(&s, "go", PermissionMode::Supervised, false).unwrap();
        assert_eq!(req.harness, HarnessKind::Claude);
        assert_eq!(req.model.as_deref(), Some("opus"));
        assert_eq!(req.permission, PermissionPolicy::Ask);
        assert_eq!(req.resume_id.as_deref(), Some("resume-me"));

        s.harness = "pi".into();
        assert!(spawn_request(&s, "go", PermissionMode::FullAccess, false).is_err());
    }

    #[test]
    fn automation_status_maps_turn_outcomes() {
        assert_eq!(
            automation_status(Some(DoneStatus::Completed)),
            RunStatus::Succeeded
        );
        assert_eq!(
            automation_status(Some(DoneStatus::Cancelled)),
            RunStatus::Cancelled
        );
        assert_eq!(automation_status(None), RunStatus::Failed);
    }

    #[test]
    fn long_output_is_truncated_on_char_boundary() {
        let text = "ü".repeat(MAX_TOOL_OUTPUT_CHARS + 5);
        assert!(truncate(&text, MAX_TOOL_OUTPUT_CHARS).ends_with("(truncated)"));
    }

    fn permission(tool: &str) -> AgentEvent {
        AgentEvent::PermissionRequest(PermissionRequest {
            request_id: "r1".into(),
            tool: tool.into(),
            description: String::new(),
            input: json!({}),
        })
    }

    #[test]
    fn thread_updates_keep_shared_events_on_the_app() {
        let thread_updates = [
            AgentEvent::AgentModel {
                call_id: "agent".into(),
                model: "haiku".into(),
            },
            AgentEvent::Background(vec!["Review".into()]),
            AgentEvent::Background(Vec::new()),
            AgentEvent::TurnMetrics(TurnMetrics::default()),
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 1,
                total_tokens: 2,
                context_window: Some(100),
            },
        ];
        assert!(thread_updates.iter().all(redraws_thread_only));

        for shared_update in [
            permission("Bash"),
            permission(QUESTION_TOOL),
            AgentEvent::Tasks(Vec::new()),
            AgentEvent::UsageLimited { resets_at: None },
            AgentEvent::SessionStarted {
                provider_session_id: "provider-id".into(),
                started_over: false,
            },
            AgentEvent::Compacted { tokens_after: None },
            AgentEvent::Error("test error".into()),
            AgentEvent::Done(DoneStatus::Completed),
        ] {
            assert!(
                !thread_updates
                    .iter()
                    .chain([&shared_update])
                    .all(redraws_thread_only)
            );
        }
    }

    #[test]
    fn an_edit_keeps_what_it_changed() {
        let mut s = session();
        apply_event(
            &mut s,
            edit_start("e1", "Edit", json!({"file_path": "/r/a.rs"})),
            1,
        );
        let patch = EditPatch {
            hunks: vec![crate::harness::patch::PatchHunk {
                old_start: 3,
                new_start: 3,
                lines: vec!["-a".into(), "+b".into()],
            }],
            added: 1,
            removed: 1,
            created: false,
            omitted: 0,
        };
        apply_event(
            &mut s,
            AgentEvent::ToolCallFinish {
                id: "e1".into(),
                output: String::new(),
                success: true,
                patch: Some(patch.clone()),
            },
            2,
        );
        let kept = &s.blocks[0].tool.as_ref().unwrap()["patch"];
        assert_eq!(
            serde_json::from_value::<EditPatch>(kept.clone()).unwrap(),
            patch
        );
    }

    #[test]
    fn reused_call_id_in_later_turn_does_not_overwrite_finished_tool() {
        let mut s = session();
        apply_event(
            &mut s,
            edit_start(
                "item_28",
                "Edit",
                json!({ "changes": [{ "path": "/repo/src/a.rs", "kind": "update" }] }),
            ),
            1,
        );
        apply_event(&mut s, tool_finish("item_28", true), 2);
        // A resumed Codex turn restarts numbering from item_0 and reuses item_28.
        apply_event(
            &mut s,
            edit_start("item_28", "Bash", json!({ "command": "cargo test" })),
            3,
        );
        apply_event(&mut s, tool_finish("item_28", true), 4);

        assert_eq!(s.blocks.len(), 2);
        assert_ne!(s.blocks[0].id, s.blocks[1].id);
        let first = s.blocks[0].tool.as_ref().unwrap();
        assert_eq!(first["kind"], "edit");
        assert_eq!(first["title"], "/repo/src/a.rs");
        assert_eq!(first["paths"], json!(["/repo/src/a.rs"]));
        let second = s.blocks[1].tool.as_ref().unwrap();
        assert_eq!(second["kind"], "execute");
        assert_eq!(second["title"], "cargo test");
        assert_eq!(second["status"], "completed");
    }

    fn edit_start(id: &str, name: &str, input: Value) -> AgentEvent {
        AgentEvent::ToolCallStart {
            id: id.into(),
            name: name.into(),
            input,
        }
    }

    fn tool_finish(id: &str, success: bool) -> AgentEvent {
        AgentEvent::ToolCallFinish {
            id: id.into(),
            output: String::new(),
            success,
            patch: None,
        }
    }

    /// The checkpoint an applied event asks for.
    fn checkpoint_of(step: EventStep) -> Option<(Vec<String>, bool)> {
        match step {
            EventStep::Apply { checkpoint, .. } => checkpoint,
            other => panic!("not applied: {other:?}"),
        }
    }

    #[test]
    fn usage_limit_and_compaction_skip_the_transcript() {
        let mut edits = HashMap::new();
        let limited = AgentEvent::UsageLimited { resets_at: Some(5) };
        assert_eq!(
            plan_event(false, &mut edits, true, limited),
            EventStep::UsageLimited(Some(5))
        );
        let compacted = AgentEvent::Compacted {
            tokens_after: Some(9),
        };
        assert_eq!(
            plan_event(false, &mut edits, true, compacted),
            EventStep::Compacted(Some(9))
        );
    }

    #[test]
    fn full_access_approves_all_but_questions() {
        let mut edits = HashMap::new();
        assert!(matches!(
            plan_event(true, &mut edits, true, permission("Bash")),
            EventStep::AutoApprove(_)
        ));
        assert!(matches!(
            plan_event(true, &mut edits, true, permission(QUESTION_TOOL)),
            EventStep::Ask {
                focus_question: true,
                ..
            }
        ));
        assert!(matches!(
            plan_event(true, &mut edits, false, permission(QUESTION_TOOL)),
            EventStep::Ask {
                focus_question: false,
                ..
            }
        ));
    }

    #[test]
    fn supervised_permissions_ask_without_focus() {
        let mut edits = HashMap::new();
        assert!(matches!(
            plan_event(false, &mut edits, true, permission("Bash")),
            EventStep::Ask {
                focus_question: false,
                ..
            }
        ));
    }

    #[test]
    fn edit_tools_prepare_then_capture() {
        let mut edits = HashMap::new();
        let start = edit_start("t1", "Edit", json!({"file_path": "/r/a.rs"}));
        let step = plan_event(false, &mut edits, true, start);
        assert!(matches!(step, EventStep::Apply { done: None, .. }));
        assert_eq!(
            checkpoint_of(step),
            Some((vec!["/r/a.rs".to_string()], false))
        );
        assert!(edits.contains_key("t1"));

        let step = plan_event(false, &mut edits, true, tool_finish("t1", true));
        assert_eq!(
            checkpoint_of(step),
            Some((vec!["/r/a.rs".to_string()], true))
        );
        assert!(edits.is_empty());
    }

    #[test]
    fn a_failed_edit_captures_nothing() {
        let mut edits = HashMap::new();
        let start = edit_start("t1", "Edit", json!({"file_path": "/r/a.rs"}));
        drop(plan_event(false, &mut edits, true, start));
        let step = plan_event(false, &mut edits, true, tool_finish("t1", false));
        assert_eq!(checkpoint_of(step), None);
        assert!(edits.is_empty());
    }

    #[test]
    fn non_edit_tools_and_pathless_edits_take_no_checkpoint() {
        let mut edits = HashMap::new();
        let bash = edit_start("t1", "Bash", json!({"command": "ls"}));
        assert_eq!(
            checkpoint_of(plan_event(false, &mut edits, true, bash)),
            None
        );
        assert!(edits.is_empty());

        // An edit that names no file is still tracked until it finishes.
        let write = edit_start("t2", "Write", json!({}));
        assert_eq!(
            checkpoint_of(plan_event(false, &mut edits, true, write)),
            None
        );
        assert_eq!(edits.get("t2"), Some(&Vec::new()));

        let unknown = tool_finish("nope", true);
        assert_eq!(
            checkpoint_of(plan_event(false, &mut edits, true, unknown)),
            None
        );
    }

    #[test]
    fn done_reports_its_status() {
        let mut edits = HashMap::new();
        let done = AgentEvent::Done(DoneStatus::Completed);
        assert!(matches!(
            plan_event(false, &mut edits, true, done),
            EventStep::Apply {
                done: Some(DoneStatus::Completed),
                ..
            }
        ));
        let text = AgentEvent::TextDelta("x".into());
        assert!(matches!(
            plan_event(false, &mut edits, true, text),
            EventStep::Apply {
                done: None,
                checkpoint: None,
                ..
            }
        ));
    }

    #[test]
    fn recorded_claude_edit_turn_prepares_and_captures() {
        use crate::harness::process::LineParser;

        let lines = [
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/r/a.rs","old_string":"x","new_string":"y"}}]},"parent_tool_use_id":null}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"ok"}],"is_error":false}]},"parent_tool_use_id":null}"#,
        ];
        let mut parser = crate::harness::claude::ClaudeParser::default();
        let mut edits = HashMap::new();
        let mut checkpoints = Vec::new();
        for line in lines {
            for event in parser.parse_line(line) {
                if let EventStep::Apply {
                    checkpoint: Some(checkpoint),
                    ..
                } = plan_event(false, &mut edits, true, event)
                {
                    checkpoints.push(checkpoint);
                }
            }
        }
        let path = vec!["/r/a.rs".to_string()];
        assert_eq!(checkpoints, [(path.clone(), false), (path, true)]);
    }

    fn queued(text: &str) -> TurnInput {
        TurnInput {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn queue_dispatch_waits_holds_or_sends() {
        assert_eq!(queue_dispatch(true, false, false), QueueDispatch::Wait);
        assert_eq!(queue_dispatch(false, true, false), QueueDispatch::Wait);
        assert_eq!(queue_dispatch(false, false, true), QueueDispatch::Hold);
        // A pause wins over an edit of the head.
        assert_eq!(queue_dispatch(true, false, true), QueueDispatch::Wait);
        assert_eq!(queue_dispatch(false, false, false), QueueDispatch::Send);
    }

    #[test]
    fn popping_the_head_drops_an_empty_queue_and_moves_the_edit_up() {
        let mut queue = vec![queued("a"), queued("b")];
        let mut editing = Some(("s1".to_string(), 1));
        let head = pop_queue_head(&mut queue, &mut editing, "s1").unwrap();
        assert_eq!(head.text, "a");
        assert_eq!(editing, Some(("s1".to_string(), 0)));
        assert_eq!(queue.len(), 1);

        let head = pop_queue_head(&mut queue, &mut editing, "s1").unwrap();
        assert_eq!(head.text, "b");
        assert!(queue.is_empty());

        let before = editing.clone();
        assert!(pop_queue_head(&mut queue, &mut editing, "s1").is_none());
        assert_eq!(editing, before);

        // An edit in another thread's queue stays where it is.
        let mut queue = vec![queued("a")];
        let mut editing = Some(("other".to_string(), 2));
        assert!(pop_queue_head(&mut queue, &mut editing, "s1").is_some());
        assert_eq!(editing, Some(("other".to_string(), 2)));
    }

    #[test]
    fn taking_the_last_item_unpauses() {
        let mut thread = ThreadState {
            queue: vec![queued("a")],
            queue_paused: true,
            ..Default::default()
        };
        assert!(take_queued(&mut thread, 5).is_none());
        assert_eq!(thread.queue.len(), 1);
        assert!(thread.queue_paused);

        assert!(take_queued(&mut thread, 0).is_some());
        assert!(thread.queue.is_empty());
        assert!(!thread.queue_paused);
    }

    #[test]
    fn compaction_end_states() {
        use DoneStatus::{Cancelled, Completed, Failed};
        assert_eq!(
            compact_end(Some(Some(1289)), Some(Completed)),
            CompactEnd::Confirmed(Some(1289))
        );
        assert_eq!(compact_end(Some(None), None), CompactEnd::Confirmed(None));
        assert_eq!(compact_end(None, Some(Cancelled)), CompactEnd::Cancelled);
        assert_eq!(compact_end(None, Some(Failed)), CompactEnd::Unconfirmed);
        assert_eq!(compact_end(None, None), CompactEnd::Unconfirmed);
    }

    #[test]
    fn session_started_and_done_save_at_once() {
        let started = AgentEvent::SessionStarted {
            provider_session_id: "p1".into(),
            started_over: false,
        };
        assert!(save_due(&started, Duration::ZERO));
        assert!(save_due(
            &AgentEvent::Done(DoneStatus::Completed),
            Duration::ZERO
        ));
    }

    #[test]
    fn streaming_text_saves_every_few_seconds() {
        let text = AgentEvent::TextDelta("x".into());
        assert!(!save_due(&text, Duration::from_secs(1)));
        assert!(save_due(&text, Duration::from_secs(3)));
        let thinking = AgentEvent::ThinkingDelta("x".into());
        assert!(!save_due(&thinking, Duration::from_millis(2900)));
    }

    #[test]
    fn finished_tools_save_sooner() {
        let finish = tool_finish("t1", true);
        assert!(!save_due(&finish, Duration::from_millis(100)));
        assert!(save_due(&finish, Duration::from_millis(500)));
    }

    fn tool_status(session: &SessionRow, call_id: &str) -> String {
        let block = session
            .blocks
            .iter()
            .find(|b| b.id == format!("tool-{call_id}"))
            .unwrap();
        block.tool.as_ref().unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn interrupt_cancels_open_tools_and_adds_one_notice() {
        let mut s = session();
        start_turn(&mut s, "go", 10, &[]);
        apply_event(
            &mut s,
            edit_start("t1", "Bash", json!({"command": "ls"})),
            11,
        );
        mark_turn_interrupted(&mut s, 20);
        mark_turn_interrupted(&mut s, 21);
        assert_eq!(tool_status(&s, "t1"), "cancelled");
        let notices: Vec<&Arc<Block>> = s
            .blocks
            .iter()
            .filter(|b| b.text.as_deref() == Some(INTERRUPT_NOTICE))
            .collect();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].extra["notice"], "interrupt");
    }

    #[test]
    fn interrupt_keeps_finished_tools() {
        let mut s = session();
        start_turn(&mut s, "go", 10, &[]);
        apply_event(
            &mut s,
            edit_start("t1", "Bash", json!({"command": "ls"})),
            11,
        );
        apply_event(&mut s, tool_finish("t1", true), 12);
        mark_turn_interrupted(&mut s, 20);
        assert_eq!(tool_status(&s, "t1"), "completed");
    }

    #[test]
    fn recover_unaccepted_steers_requeues_orphaned_messages_and_preserves_metrics() {
        let mut s = session();
        start_turn(&mut s, "initial", 10, &[]);
        apply_event(&mut s, AgentEvent::TextDelta("Commit and push?".into()), 11);

        // Accepted steer stays in the transcript.
        start_turn(&mut s, "accepted steer", 20, &[]);
        let accepted_id = s.blocks.last().unwrap().id.clone();
        let (ack_ok_tx, ack_ok_rx) = tokio::sync::oneshot::channel();
        ack_ok_tx.send(true).unwrap();

        // Two unaccepted steers (one dropped, one explicit false), with turn 1
        // metrics stamped onto the first orphaned block.
        start_turn(&mut s, "commit push", 20, &[]);
        let orphan_1 = s.blocks.last().unwrap().id.clone();
        assert_ne!(accepted_id, orphan_1);
        apply_event(
            &mut s,
            AgentEvent::TurnMetrics(TurnMetrics {
                input_tokens: Some(12),
                output_tokens: Some(34),
                ..Default::default()
            }),
            21,
        );
        let (ack_drop_tx, ack_drop_rx) = tokio::sync::oneshot::channel::<bool>();
        drop(ack_drop_tx);

        start_turn(&mut s, "also tag", 22, &[]);
        let orphan_2 = s.blocks.last().unwrap().id.clone();
        let (ack_false_tx, ack_false_rx) = tokio::sync::oneshot::channel();
        ack_false_tx.send(false).unwrap();

        let mut queue = vec![TurnInput {
            text: "already queued".into(),
            ..Default::default()
        }];
        let mut editing = Some(("s1".to_string(), 0));
        let pending = vec![
            PendingSteer {
                block_id: accepted_id.clone(),
                input: TurnInput {
                    text: "accepted steer".into(),
                    ..Default::default()
                },
                ack: ack_ok_rx,
            },
            PendingSteer {
                block_id: orphan_1.clone(),
                input: TurnInput {
                    text: "commit push".into(),
                    ..Default::default()
                },
                ack: ack_drop_rx,
            },
            PendingSteer {
                block_id: orphan_2.clone(),
                input: TurnInput {
                    text: "also tag".into(),
                    ..Default::default()
                },
                ack: ack_false_rx,
            },
        ];

        let recovered =
            recover_unaccepted_steers(pending, Some(&mut s), &mut queue, &mut editing, "s1");
        assert_eq!(recovered, 2);
        let texts: Vec<&str> = queue.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, ["commit push", "also tag", "already queued"]);
        // Active queue edit shifted past the two prepended follow-ups.
        assert_eq!(editing, Some(("s1".to_string(), 2)));
        // Orphaned user blocks were removed while the accepted steer remains.
        assert!(s.blocks.iter().any(|b| b.id == accepted_id));
        assert!(!s.blocks.iter().any(|b| b.id == orphan_1));
        assert!(!s.blocks.iter().any(|b| b.id == orphan_2));
        // Metrics moved back onto the preceding user block.
        let prev_user = s
            .blocks
            .iter()
            .find(|b| b.id == accepted_id)
            .expect("accepted steer");
        assert_eq!(prev_user.extra["turnMetrics"]["outputTokens"], 34);
    }
}
