//! Bot Rooms: several Bots (potentially on different harnesses, models and
//! accounts) collaborating sequentially inside one shared thread and worktree.
//!
//! Pure data model, persistence helpers, `@mention` parsing and `<room>` /
//! `<room_delta>` prompt builders; runtime dispatch lives in `app/rooms.rs`.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bots::{Bot, Handed};
use crate::db::Block;

/// Default maximum turns across all Bots per triggered run or user prompt.
pub const DEFAULT_TURN_BUDGET: u32 = 6;
pub const MIN_TURN_BUDGET: u32 = 1;
pub const MAX_TURN_BUDGET: u32 = 20;
pub const MIN_MEMBERS: usize = 2;
pub const MAX_MEMBERS: usize = 6;
/// Max characters of unseen transcript delta handed to a Bot in one turn.
const DELTA_MAX_CHARS: usize = 12_000;
/// Subfolder under BenCode's data directory storing per-session room runs.
const ROOM_RUNS_DIR: &str = "room-runs";

/// Block `extra` keys shared between `app/rooms.rs`, `app/agent.rs` and the
/// transcript renderer.
pub const SPEAKER_KEY: &str = "roomSpeaker";
pub const SPEAKER_NAME_KEY: &str = "roomSpeakerName";
pub const HANDOFF_FROM_KEY: &str = "roomHandoffFrom";
pub const HANDOFF_FROM_NAME_KEY: &str = "roomHandoffFromName";
pub const TURN_PROMPT_KEY: &str = "roomTurnPrompt";
pub const GATE_KEY: &str = "roomGate";

/// One Bot's seat in a [`BotRoom`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomMember {
    pub bot_id: String,
    /// Optional short role note for this room (e.g. "Implement & test",
    /// "Review diff & edge cases"). Added to `<room>` without editing SOUL.md.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
}

/// A named team of Bots stored in `settings.json` (`botRooms`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BotRoom {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub members: Vec<RoomMember>,
    /// The member who speaks first when no `@Name` is given (e.g. on triggers).
    pub entry_bot_id: String,
    /// Maximum Bot turns per trigger or user prompt before pausing for input.
    pub turn_budget: u32,
    /// Keep Backlog/Jira MCP read-only and instruct Bots to stop at a
    /// `room.gate` before pushing, creating PRs or commenting externally.
    pub require_gate_before_external: bool,
    /// Reserved for a persistent interactive Room chat on the rail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for BotRoom {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            members: Vec::new(),
            entry_bot_id: String::new(),
            turn_budget: DEFAULT_TURN_BUDGET,
            require_gate_before_external: true,
            session_id: None,
            extra: Map::new(),
        }
    }
}

impl BotRoom {
    pub fn clamped_budget(&self) -> u32 {
        self.turn_budget.clamp(MIN_TURN_BUDGET, MAX_TURN_BUDGET)
    }

    pub fn display_name(&self) -> &str {
        let trimmed = self.name.trim();
        if trimmed.is_empty() {
            "Unnamed Room"
        } else {
            trimmed
        }
    }

    /// Entry Bot if it is still a member, else the first member.
    pub fn effective_entry_bot_id(&self) -> Option<&str> {
        if self
            .members
            .iter()
            .any(|m| m.bot_id == self.entry_bot_id && !m.bot_id.is_empty())
        {
            Some(self.entry_bot_id.as_str())
        } else {
            self.members.first().map(|m| m.bot_id.as_str())
        }
    }

    pub fn validate(&self, roster: &[Bot]) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Room name cannot be empty.".into());
        }
        if self.members.len() < MIN_MEMBERS {
            return Err(format!("Pick at least {MIN_MEMBERS} bots for a room."));
        }
        if self.members.len() > MAX_MEMBERS {
            return Err(format!("A room can hold at most {MAX_MEMBERS} bots."));
        }
        let mut seen = std::collections::HashSet::new();
        for member in &self.members {
            if !roster.iter().any(|b| b.id == member.bot_id) {
                return Err(format!("Bot `{}` no longer exists.", member.bot_id));
            }
            if !seen.insert(member.bot_id.as_str()) {
                return Err("Each bot can only join a room once.".into());
            }
        }
        if self.effective_entry_bot_id().is_none() {
            return Err("Choose an entry bot.".into());
        }
        Ok(())
    }
}

/// Per-member provider session and context tracking inside one Room thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemberSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_account_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handed: Option<Handed>,
    /// Number of blocks in `SessionRow.blocks` already seen by this Bot.
    pub last_seen_block_idx: usize,
    /// True once the Bot has received the full `<room>` roster & rules brief.
    pub briefed: bool,
}

#[derive(Serialize)]
struct PersistedAttachment<'a> {
    id: &'a str,
    name: &'a str,
    path: &'a str,
    mime_type: &'a str,
    size: u64,
    data: Option<&'a str>,
}

/// Serializes queued attachments without inline base64 image payloads so
/// `room-runs/<id>.json` never balloons with multi-megabyte image data.
fn serialize_attachments_without_data<S>(
    attachments: &[crate::harness::Attachment],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    use serde::ser::SerializeSeq;
    let mut seq = serializer.serialize_seq(Some(attachments.len()))?;
    for att in attachments {
        seq.serialize_element(&PersistedAttachment {
            id: &att.id,
            name: &att.name,
            path: &att.path,
            mime_type: &att.mime_type,
            size: att.size,
            data: None,
        })?;
    }
    seq.end()
}

/// One queued turn waiting for the current Bot to finish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRoomTurn {
    pub bot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_bot_id: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_suffix: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "serialize_attachments_without_data"
    )]
    pub attachments: Vec<crate::harness::Attachment>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan: bool,
}

impl QueuedRoomTurn {
    /// Clones this turn without copying inline base64 attachment payloads,
    /// avoiding multi-megabyte allocations on the UI thread when persisting.
    pub fn clone_for_disk(&self) -> Self {
        Self {
            bot_id: self.bot_id.clone(),
            from_bot_id: self.from_bot_id.clone(),
            message: self.message.clone(),
            untrusted_suffix: self.untrusted_suffix.clone(),
            attachments: self
                .attachments
                .iter()
                .map(|att| crate::harness::Attachment {
                    id: att.id.clone(),
                    name: att.name.clone(),
                    path: att.path.clone(),
                    mime_type: att.mime_type.clone(),
                    size: att.size,
                    data: None,
                })
                .collect(),
            plan: self.plan,
        }
    }
}

/// Automation link persisted with the room run so it closes only when the
/// entire squad settles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedAutomationLink {
    pub run_id: String,
    pub automation_id: String,
    pub started_at: i64,
}

/// Human approval gate placed by a Bot (`room.gate`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomGate {
    pub gate_id: String,
    pub bot_id: String,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<RoomGateResolution>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomGateResolution {
    pub choice: String,
    pub approved: bool,
    pub at: i64,
}

/// Lifecycle state of a Room thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RoomRunStatus {
    Running,
    WaitingGate {
        gate: RoomGate,
    },
    BudgetReached,
    Done {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Failed {
        error: String,
    },
}

/// Full runtime & persisted state for a Room thread, keyed by `session_id`
/// in `<data_dir>/room-runs/<session_id>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomRunState {
    pub session_id: String,
    pub room_id: String,
    pub room_name: String,
    pub members: Vec<RoomMember>,
    pub entry_bot_id: String,
    #[serde(default)]
    pub member_state: BTreeMap<String, MemberSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_bot_id: Option<String>,
    #[serde(default)]
    pub queue: VecDeque<QueuedRoomTurn>,
    pub turns_used: u32,
    pub turn_budget: u32,
    pub status: RoomRunStatus,
    /// True when started by an Automation trigger; preserved across every
    /// hand-off so Browser/Computer Use MCP stay disabled and external tracker
    /// MCPs stay read-only until a user approves a gate.
    #[serde(default)]
    pub unattended: bool,
    #[serde(default = "default_true")]
    pub require_gate_before_external: bool,
    /// Set to true once the user explicitly approves a `room.gate` or manually
    /// unlocks writes in this Room thread.
    #[serde(default)]
    pub external_writes_approved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<PersistedAutomationLink>,
    /// Set by `room.done` during the active turn so settlement knows the squad
    /// finished cleanly even if the queue is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_done: Option<String>,
    /// Set by `room.gate` during the active turn; takes effect when the turn
    /// settles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_gate: Option<RoomGate>,
}

fn default_true() -> bool {
    true
}

impl RoomRunState {
    pub fn new(
        session_id: String,
        room: &BotRoom,
        turn_budget_override: Option<u32>,
        unattended: bool,
        automation: Option<PersistedAutomationLink>,
    ) -> Self {
        let turn_budget = turn_budget_override
            .unwrap_or_else(|| room.clamped_budget())
            .clamp(MIN_TURN_BUDGET, MAX_TURN_BUDGET);
        let entry_bot_id = room
            .effective_entry_bot_id()
            .unwrap_or_default()
            .to_string();
        Self {
            session_id,
            room_id: room.id.clone(),
            room_name: room.display_name().to_string(),
            members: room.members.clone(),
            entry_bot_id,
            member_state: BTreeMap::new(),
            active_bot_id: None,
            queue: VecDeque::new(),
            turns_used: 0,
            turn_budget,
            status: RoomRunStatus::Running,
            unattended,
            require_gate_before_external: room.require_gate_before_external,
            external_writes_approved: false,
            automation,
            pending_done: None,
            pending_gate: None,
        }
    }

    /// Clones `self` for background disk persistence without copying inline
    /// base64 image payloads from queued attachments.
    pub fn clone_for_disk(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            room_id: self.room_id.clone(),
            room_name: self.room_name.clone(),
            members: self.members.clone(),
            entry_bot_id: self.entry_bot_id.clone(),
            member_state: self.member_state.clone(),
            active_bot_id: self.active_bot_id.clone(),
            queue: self
                .queue
                .iter()
                .map(QueuedRoomTurn::clone_for_disk)
                .collect(),
            turns_used: self.turns_used,
            turn_budget: self.turn_budget,
            status: self.status.clone(),
            unattended: self.unattended,
            require_gate_before_external: self.require_gate_before_external,
            external_writes_approved: self.external_writes_approved,
            automation: self.automation.clone(),
            pending_done: self.pending_done.clone(),
            pending_gate: self.pending_gate.clone(),
        }
    }

    /// Whether external tracker MCP servers (Backlog, Jira) must stay in
    /// read-only mode for turns in this Room thread.
    pub fn mcp_read_only(&self) -> bool {
        self.unattended && self.require_gate_before_external && !self.external_writes_approved
    }

    /// Remaining turns available in the current budget (including queued).
    pub fn remaining_budget(&self) -> u32 {
        self.turn_budget
            .saturating_sub(self.turns_used.saturating_add(self.queue.len() as u32))
    }

    /// Ensures at least `extra` turns remain above `turns_used` when the user
    /// explicitly sends a follow-up, approves a gate, or extends the budget.
    /// Unlike the autonomous per-wave cap (`MAX_TURN_BUDGET`), explicit user
    /// actions never get hard-locked once a thread crosses 20 lifetime turns.
    pub fn grant_turns(&mut self, extra: u32) {
        let needed = self.turns_used.saturating_add(extra.max(1));
        if self.turn_budget < needed {
            self.turn_budget = needed;
        }
    }

    pub fn waiting_gate(&self) -> Option<&RoomGate> {
        match &self.status {
            RoomRunStatus::WaitingGate { gate } => Some(gate),
            _ => None,
        }
    }

    pub fn member_mut(&mut self, bot_id: &str) -> &mut MemberSession {
        self.member_state.entry(bot_id.to_string()).or_default()
    }

    /// Resolves a Bot member by id or display name (case-insensitive, stripping
    /// leading `@` and spaces).
    pub fn resolve_member(&self, query: &str, roster: &[Bot]) -> Option<String> {
        let needle = query.trim().trim_start_matches('@').trim();
        if needle.is_empty() {
            return None;
        }
        let lower = needle.to_ascii_lowercase();
        // Exact id match first.
        if let Some(m) = self.members.iter().find(|m| m.bot_id == needle) {
            return Some(m.bot_id.clone());
        }
        // Display name or handle match.
        for member in &self.members {
            if let Some(bot) = roster.iter().find(|b| b.id == member.bot_id) {
                let name = bot.display_name();
                if name.eq_ignore_ascii_case(needle)
                    || crate::bots::triggers::mention_handle(&name) == lower
                {
                    return Some(member.bot_id.clone());
                }
            }
        }
        None
    }
}

/// Extracts `@BotName` mentions from a user message in order of appearance,
/// deduplicated, matching members of `members` against `roster`.
pub fn parse_user_mentions(text: &str, members: &[RoomMember], roster: &[Bot]) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let boundary = text[..i]
                .chars()
                .next_back()
                .is_none_or(|ch| !ch.is_alphanumeric());
            if boundary {
                let rest = &text[i + 1..];
                let token_end = rest
                    .find(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '-'))
                    .unwrap_or(rest.len());
                let token = &rest[..token_end];
                if !token.is_empty() {
                    let lower = token.to_ascii_lowercase();
                    for member in members {
                        let matched =
                            roster
                                .iter()
                                .find(|b| b.id == member.bot_id)
                                .is_some_and(|bot| {
                                    let name = bot.display_name();
                                    name.eq_ignore_ascii_case(token)
                                        || crate::bots::triggers::mention_handle(&name) == lower
                                        || bot.id == token
                                });
                        if matched {
                            if !found.contains(&member.bot_id) {
                                found.push(member.bot_id.clone());
                            }
                            break;
                        }
                    }
                }
                i += 1 + token_end;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// Validates and enqueues a `room.mention` hand-off from `from_bot_id` to
/// `target_query`.
pub fn enqueue_handoff(
    state: &mut RoomRunState,
    from_bot_id: &str,
    target_query: &str,
    message: &str,
    roster: &[Bot],
) -> Result<(String, String), String> {
    let target_id = state.resolve_member(target_query, roster).ok_or_else(|| {
        let names: Vec<String> = state
            .members
            .iter()
            .map(|m| bot_label(&m.bot_id, roster))
            .collect();
        format!(
            "No member `{target_query}` in room `{}`. Members: {}",
            state.room_name,
            names.join(", ")
        )
    })?;
    if target_id == from_bot_id {
        return Err("You cannot mention yourself in a room hand-off.".into());
    }
    if state.pending_gate.is_some() {
        return Err("A gate is already queued for this turn; wait for the user first.".into());
    }
    if state.pending_done.is_some() {
        return Err("This room run is already marked done.".into());
    }
    if state.remaining_budget() == 0 {
        return Err(format!(
            "Turn budget reached ({}/{}). Summarize your work and stop, or call `room.gate` to ask the user.",
            state.turns_used, state.turn_budget
        ));
    }
    if state.queue.back().is_some_and(|q| q.bot_id == target_id) {
        return Err(format!(
            "`{}` is already queued next.",
            bot_label(&target_id, roster)
        ));
    }
    let clean_msg = message.trim().to_string();
    state.queue.push_back(QueuedRoomTurn {
        bot_id: target_id.clone(),
        from_bot_id: Some(from_bot_id.to_string()),
        message: if clean_msg.is_empty() {
            "Your turn to continue.".into()
        } else {
            clean_msg
        },
        untrusted_suffix: None,
        attachments: Vec::new(),
        plan: false,
    });
    let target_name = bot_label(&target_id, roster);
    Ok((target_id, target_name))
}

pub fn bot_label(bot_id: &str, roster: &[Bot]) -> String {
    roster
        .iter()
        .find(|b| b.id == bot_id)
        .map(Bot::display_name)
        .unwrap_or_else(|| bot_id.to_string())
}

/// Builds the `<room>` standing/turn brief for `bot_id`.
pub fn build_room_brief(
    state: &RoomRunState,
    bot_id: &str,
    work_dir: &str,
    branch: Option<&str>,
    roster: &[Bot],
    first_brief: bool,
) -> String {
    let my_name = bot_label(bot_id, roster);
    let next_turn = state.turns_used + 1;
    let remaining_after = state.turn_budget.saturating_sub(next_turn);
    let mut lines = Vec::new();
    lines.push("<room>".to_string());
    lines.push(format!(
        "Room: {} (Turn {next_turn} of {}; {remaining_after} hand-offs remaining after this turn)",
        state.room_name, state.turn_budget
    ));
    lines.push(format!("You are: @{my_name}"));
    lines.push(format!(
        "Shared working copy: {work_dir}{}",
        branch.map_or_else(String::new, |b| format!(" (branch `{b}`)"))
    ));
    if first_brief {
        lines.push("Members:".to_string());
        for member in &state.members {
            let name = bot_label(&member.bot_id, roster);
            let you = if member.bot_id == bot_id {
                " (you)"
            } else {
                ""
            };
            let role = if member.role.trim().is_empty() {
                String::new()
            } else {
                format!(" — {}", member.role.trim())
            };
            lines.push(format!("- @{name}{you}{role}"));
        }
        lines.push(String::new());
        lines.push("Coordination rules (via `bencode app`):".to_string());
        lines.push(
            "- All members work sequentially in the same git worktree. Leave files clean before handing off."
                .to_string(),
        );
        lines.push(
            "- To hand off to another member: `bencode app room.mention --json '{\"bot\":\"<Name>\",\"message\":\"<concise hand-off>\"}'`"
                .to_string(),
        );
        lines.push(
            "- To pause and ask the user for approval (e.g. before pushing, opening a PR, or commenting on Jira/Backlog): `bencode app room.gate --json '{\"title\":\"...\",\"summary\":\"...\",\"choices\":[\"Approve\",\"Stop\"]}'`"
                .to_string(),
        );
        lines.push(
            "- When the squad's work is finished with no further hand-off needed: `bencode app room.done --json '{\"summary\":\"...\"}'`"
                .to_string(),
        );
        lines.push(
            "- Do not spawn extra worktrees or sub-sessions; collaborate directly in this worktree."
                .to_string(),
        );
    }
    if state.mcp_read_only() {
        lines.push(
            "MCP write lock: Backlog & Jira MCP servers are strictly READ-ONLY until the user approves a `room.gate`. By policy, also stop at a `room.gate` before running `git push`, creating a PR, or posting external comments."
                .to_string(),
        );
    }
    lines.push("</room>".to_string());
    lines.join("\n")
}

/// Builds a concise `<room_delta>` summary of transcript messages since
/// `since_block_idx` for the speaking Bot.
pub fn build_room_delta(blocks: &[std::sync::Arc<Block>], since_block_idx: usize) -> String {
    if since_block_idx >= blocks.len() {
        return String::new();
    }
    let mut parts = Vec::new();
    for block in &blocks[since_block_idx..] {
        if block.extra.get("internal").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        match block.role.as_str() {
            "user" => {
                let text = block.text.as_deref().unwrap_or("").trim();
                if !text.is_empty() {
                    parts.push(format!("[User]: {text}"));
                }
            }
            "assistant" => {
                let text = block.text.as_deref().unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                let speaker = block
                    .extra
                    .get(SPEAKER_NAME_KEY)
                    .and_then(Value::as_str)
                    .or_else(|| block.extra.get(SPEAKER_KEY).and_then(Value::as_str))
                    .unwrap_or("Assistant");
                parts.push(format!("[@{speaker}]: {text}"));
            }
            "system" => {
                if let Some(gate) = block.extra.get(GATE_KEY)
                    && let Ok(gate) = serde_json::from_value::<RoomGate>(gate.clone())
                    && let Some(res) = gate.resolved
                {
                    parts.push(format!("[Gate resolved: {} -> {}]", gate.title, res.choice));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    let joined = parts.join("\n\n");
    let total_chars = joined.chars().count();
    let truncated: String = if total_chars > DELTA_MAX_CHARS {
        let kept: String = joined.chars().skip(total_chars - DELTA_MAX_CHARS).collect();
        format!("[truncated earlier room messages]\n{kept}")
    } else {
        joined
    };
    format!("<room_delta>\n{truncated}\n</room_delta>")
}

/// Path of the persisted `RoomRunState` JSON file for `session_id`.
pub fn run_file_path(data_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty()
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains("..")
    {
        return None;
    }
    Some(
        data_dir
            .join(ROOM_RUNS_DIR)
            .join(format!("{session_id}.json")),
    )
}

/// Atomically writes `state` to `<data_dir>/room-runs/<session_id>.json`
/// using a unique temp file so concurrent callers never collide on `.tmp`.
pub fn save_run_state(data_dir: &Path, state: &RoomRunState) -> anyhow::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let path = run_file_path(data_dir, &state.session_id)
        .ok_or_else(|| anyhow::anyhow!("invalid room session id: {}", state.session_id))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(
        "{}.{}.{}.json.tmp",
        state.session_id,
        std::process::id(),
        seq
    ));
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Loads all saved `RoomRunState` files under `<data_dir>/room-runs/`.
pub fn load_all_run_states(data_dir: &Path) -> Vec<RoomRunState> {
    let dir = data_dir.join(ROOM_RUNS_DIR);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        match std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<RoomRunState>(&raw).ok())
        {
            Some(state) => out.push(state),
            None => log::warn!("skipping unreadable room run state: {}", path.display()),
        }
    }
    out
}

/// Removes the persisted state file when a thread is deleted.
pub fn delete_run_state(data_dir: &Path, session_id: &str) -> std::io::Result<()> {
    if let Some(path) = run_file_path(data_dir, session_id)
        && path.exists()
    {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Derives a clean branch name for an event-triggered worktree, e.g.
/// `mc/proj-123-ab12cd34` when a ticket key is known.
pub fn ticket_branch_name(ticket_key: Option<&str>, fallback: &str) -> String {
    let Some(raw) = ticket_key else {
        return fallback.to_string();
    };
    let slug: String = raw
        .trim()
        .chars()
        .filter_map(|c| {
            if c.is_ascii_alphanumeric() {
                Some(c.to_ascii_lowercase())
            } else if c == '-' || c == '_' {
                Some('-')
            } else {
                None
            }
        })
        .take(32)
        .collect();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return fallback.to_string();
    }
    let leaf = fallback.rsplit('/').next().unwrap_or(fallback);
    let suffix: String = leaf
        .rsplit('-')
        .next()
        .unwrap_or(leaf)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let suffix = if suffix.is_empty() {
        "run"
    } else {
        suffix.as_str()
    };
    format!("mc/{slug}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot(id: &str, name: &str) -> Bot {
        Bot {
            id: id.into(),
            name: Some(name.into()),
            ..Default::default()
        }
    }

    fn sample_room() -> (BotRoom, Vec<Bot>) {
        let roster = vec![bot("b1", "Coder"), bot("b2", "Reviewer")];
        let room = BotRoom {
            id: "room-1".into(),
            name: "Backend Squad".into(),
            description: "Code and review".into(),
            members: vec![
                RoomMember {
                    bot_id: "b1".into(),
                    role: "Implement & test".into(),
                },
                RoomMember {
                    bot_id: "b2".into(),
                    role: "Review diff".into(),
                },
            ],
            entry_bot_id: "b1".into(),
            turn_budget: 6,
            require_gate_before_external: true,
            session_id: None,
            extra: Map::new(),
        };
        (room, roster)
    }

    #[test]
    fn room_validation_enforces_members_and_roster() {
        let (mut room, roster) = sample_room();
        assert!(room.validate(&roster).is_ok());

        room.members.truncate(1);
        assert!(room.validate(&roster).is_err());

        room.members.push(RoomMember {
            bot_id: "b1".into(),
            role: String::new(),
        });
        assert!(room.validate(&roster).is_err());
    }

    #[test]
    fn parses_mentions_in_order_and_deduplicates() {
        let (room, roster) = sample_room();
        let mentioned = parse_user_mentions(
            "Hey @Reviewer check what @coder wrote and tell @Reviewer again",
            &room.members,
            &roster,
        );
        assert_eq!(mentioned, vec!["b2".to_string(), "b1".to_string()]);
    }

    #[test]
    fn handoff_respects_budget_and_blocks_self_mention() {
        let (room, roster) = sample_room();
        let mut state = RoomRunState::new("s1".into(), &room, Some(2), true, None);
        assert!(state.mcp_read_only());

        assert!(enqueue_handoff(&mut state, "b1", "Coder", "self", &roster).is_err());

        state.turns_used = 1;
        let (target_id, name) =
            enqueue_handoff(&mut state, "b1", "@Reviewer", "Please check", &roster).unwrap();
        assert_eq!(target_id, "b2");
        assert_eq!(name, "Reviewer");
        assert_eq!(state.remaining_budget(), 0);

        // Budget exhausted now.
        assert!(enqueue_handoff(&mut state, "b2", "Coder", "Fix", &roster).is_err());
    }

    #[test]
    fn mcp_read_only_unlocks_after_gate_approval() {
        let (room, _) = sample_room();
        let mut state = RoomRunState::new("s1".into(), &room, None, true, None);
        assert!(state.mcp_read_only());
        state.external_writes_approved = true;
        assert!(!state.mcp_read_only());
    }

    #[test]
    fn ticket_branch_name_formats_cleanly() {
        // Real `temporary_branch_name` format (`mc/<8-char token>` without dashes).
        assert_eq!(
            ticket_branch_name(Some("PROJ-123"), "mc/ab12cd34"),
            "mc/proj-123-ab12cd34"
        );
        assert_eq!(
            ticket_branch_name(Some("PROJ-123"), "mc/happy-otter"),
            "mc/proj-123-otter"
        );
        assert_eq!(ticket_branch_name(None, "mc/ab12cd34"), "mc/ab12cd34");
    }

    #[test]
    fn roundtrips_run_state_on_disk() {
        let dir = std::env::temp_dir().join(format!("bencode-room-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (room, _) = sample_room();
        let mut state = RoomRunState::new("sess-abc".into(), &room, None, true, None);
        state.queue.push_back(QueuedRoomTurn {
            bot_id: "b1".into(),
            from_bot_id: None,
            message: "check screenshot".into(),
            untrusted_suffix: Some("<event>data</event>".into()),
            attachments: vec![crate::harness::Attachment {
                id: "att-1".into(),
                name: "shot.png".into(),
                path: "/tmp/shot.png".into(),
                mime_type: "image/png".into(),
                size: 1234,
                data: Some("BASE64_IMAGE_DATA_SHOULD_NOT_PERSIST".into()),
            }],
            plan: true,
        });
        save_run_state(&dir, &state).unwrap();
        state.turns_used = 2;
        save_run_state(&dir, &state).unwrap();
        let raw = std::fs::read_to_string(run_file_path(&dir, "sess-abc").unwrap()).unwrap();
        assert!(
            !raw.contains("BASE64_IMAGE_DATA_SHOULD_NOT_PERSIST"),
            "inline attachment base64 data must not be written to disk"
        );
        let loaded = load_all_run_states(&dir);
        assert_eq!(loaded, vec![state.clone_for_disk()]);
        assert_eq!(loaded[0].queue[0].attachments[0].data, None);
        assert_eq!(loaded[0].queue[0].attachments[0].path, "/tmp/shot.png");
        // No leftover `.tmp` files remain after atomic saves.
        let leftover: Vec<_> = std::fs::read_dir(dir.join(ROOM_RUNS_DIR))
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("tmp"))
            .collect();
        assert!(leftover.is_empty(), "leftover tmp files: {leftover:?}");
        delete_run_state(&dir, "sess-abc").unwrap();
        assert!(load_all_run_states(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grant_turns_never_hard_locks_at_max_turn_budget() {
        let (room, _) = sample_room();
        let mut state = RoomRunState::new("s1".into(), &room, Some(MAX_TURN_BUDGET), true, None);
        state.turns_used = MAX_TURN_BUDGET;
        assert_eq!(state.remaining_budget(), 0);
        state.grant_turns(2);
        assert_eq!(state.turn_budget, MAX_TURN_BUDGET + 2);
        assert_eq!(state.remaining_budget(), 2);
    }

    #[test]
    fn room_delta_truncates_earlier_messages_and_keeps_latest() {
        let blocks = vec![
            std::sync::Arc::new(Block::new("1", "user", "EARLY_MARKER ".repeat(1_200))),
            std::sync::Arc::new(Block::new("2", "assistant", "LATEST_HANDOFF_TOKEN")),
        ];
        let delta = build_room_delta(&blocks, 0);
        assert!(delta.contains("[truncated earlier room messages]"));
        assert!(
            delta.contains("LATEST_HANDOFF_TOKEN"),
            "latest hand-off must survive truncation"
        );
    }

    #[test]
    fn parse_user_mentions_respects_unicode_word_boundaries() {
        let (room, roster) = sample_room();
        assert!(parse_user_mentions("héllo@Reviewer", &room.members, &roster).is_empty());
        assert_eq!(
            parse_user_mentions("chào @Reviewer!", &room.members, &roster),
            vec!["b2".to_string()]
        );
    }
}
