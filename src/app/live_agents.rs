//! MonoCode `features/sessions/model/liveAgents.ts`: the threads the
//! navigator's Agents section lists, across every project. A thread is listed
//! while its agent runs or waits on the user, and keeps its outcome after
//! it finishes until it is looked at.
//!
//! BenCode's own: a Bot's chat is listed as any thread, under the Bot's
//! name, and a run of one of its habits while it works or asks; either
//! opens the Bot's chat, where a habit's approval is answered. A habit's
//! run is gone once it ends, so what it posts is the Bot's chat's outcome.

use gpui::Context;
use std::sync::Arc;

use crate::app::BenCodeApp;
use crate::app::session_list::session_title;
use crate::db::{Block, SessionRow};
use crate::harness::DoneStatus;
use crate::ui::transcript::activity::tool_label;
use crate::ui::transcript::turns::is_tool;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAgent {
    pub id: String,
    pub cwd: String,
    pub title: String,
    pub harness: String,
    /// What the agent is doing: its last tool call, else "Working".
    pub activity: String,
    /// When the current turn started, and how long it took once done.
    pub started_at: Option<i64>,
    pub duration_ms: Option<i64>,
    pub needs_approval: bool,
    pub outcome: Option<DoneStatus>,
    /// The Bot whose chat (or habit's run) this is: it opens that chat.
    pub bot: Option<String>,
}

impl LiveAgent {
    pub fn done(&self) -> bool {
        self.outcome.is_some()
    }
}

/// What the app knows about a thread's run.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunFlags {
    pub busy: bool,
    pub needs_approval: bool,
    pub unseen_finished: Option<DoneStatus>,
}

pub(crate) fn outcome_label(outcome: DoneStatus) -> &'static str {
    match outcome {
        DoneStatus::Completed => "Done",
        DoneStatus::Cancelled => "Stopped",
        DoneStatus::Failed => "Failed",
    }
}

pub(crate) fn outcome_priority(outcome: DoneStatus) -> u8 {
    match outcome {
        DoneStatus::Completed => 0,
        DoneStatus::Cancelled => 1,
        DoneStatus::Failed => 2,
    }
}

/// MonoCode `toLiveAgent`, for a thread in flight or finished unseen.
pub fn live_agent(session: &SessionRow, flags: RunFlags) -> Option<LiveAgent> {
    // MonoCode `isInFlightSession`.
    let in_flight = flags.busy && !session.worktree_removed;
    let outcome = flags.unseen_finished.filter(|_| !in_flight);
    if !in_flight && outcome.is_none() {
        return None;
    }
    let turn = session
        .blocks
        .iter()
        .rev()
        .find(|block| block.role == "user");
    Some(LiveAgent {
        id: session.id.clone(),
        cwd: session.cwd.clone(),
        title: session_title(session),
        harness: session.harness.clone(),
        activity: outcome.map_or_else(
            || activity_label(&session.blocks, &session.cwd),
            |outcome| outcome_label(outcome).to_string(),
        ),
        started_at: turn.and_then(|block| block.started_at),
        duration_ms: turn
            .filter(|_| outcome.is_some())
            .and_then(|block| block.duration_ms),
        needs_approval: in_flight && flags.needs_approval,
        outcome,
        bot: None,
    })
}

/// A Bot's chat or a habit's run as the list shows it: under the Bot's
/// name (a run's thread is already titled "Bot · habit"), opening its chat.
pub fn bot_agent(agent: LiveAgent, bot: &str, name: Option<&str>) -> LiveAgent {
    LiveAgent {
        title: name.map_or(agent.title, str::to_string),
        bot: Some(bot.to_string()),
        ..agent
    }
}

/// MonoCode `compareLiveAgents`: those waiting on the user first, the
/// finished last, else the longest-running first.
pub fn sort_live_agents(agents: &mut [LiveAgent]) {
    agents.sort_by_key(|agent| {
        (
            !agent.needs_approval,
            agent.done(),
            agent.started_at.unwrap_or(i64::MAX),
        )
    });
}

/// MonoCode `formatLiveElapsed`: "12s", "3m 6s", "1h 4m".
pub fn format_live_elapsed(elapsed_ms: i64) -> String {
    let seconds = ((elapsed_ms as f64) / 1000.0).round().max(1.0) as i64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let (minutes, rest) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        return if rest == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {rest}s")
        };
    }
    let (hours, rest) = (minutes / 60, minutes % 60);
    if rest == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {rest}m")
    }
}

/// MonoCode `activityLabel` over `lastActivityBlock`: the latest tool call
/// (or a handoff being prepared) as the transcript titles it.
fn activity_label(blocks: &[Arc<Block>], cwd: &str) -> String {
    let preparing = |block: &Block| {
        block.role == "handoff"
            && block
                .extra
                .get("handoff")
                .and_then(|handoff| handoff.get("status"))
                .and_then(|status| status.as_str())
                == Some("preparing")
    };
    let Some(block) = blocks
        .iter()
        .rev()
        .find(|block| is_tool(block) || preparing(block))
    else {
        return "Working".to_string();
    };
    if preparing(block) {
        return "Preparing a handoff".to_string();
    }
    let (verb, target, _) = tool_label(block, cwd);
    match verb {
        Some(verb) if !target.is_empty() => format!("{verb} {target}"),
        Some(verb) => verb.to_string(),
        None => target,
    }
}

impl BenCodeApp {
    /// A turn ended in a thread not in view: it shows its outcome until
    /// looked at. A habit's run is dropped as it ends: what it posts marks
    /// the Bot's chat instead (`post_habit_message`).
    pub(crate) fn record_agent_outcome(&mut self, id: &str, outcome: DoneStatus) {
        if self.selected_session_id.as_deref() != Some(id)
            && !self.is_habit_run(id)
            && self.sessions.iter().any(|session| session.id == id)
        {
            self.unseen_agent_outcomes.insert(id.to_string(), outcome);
        }
    }

    /// MonoCode `liveAgentsFromSessions`; empty while the card is off.
    /// BenCode lists Bots' chats and habits' runs too (MonoCode's
    /// `excludedIds` leaves them to their rail rows).
    pub fn live_agents(&self) -> Vec<LiveAgent> {
        if self.live_agents_off {
            return Vec::new();
        }
        self.agents_listed(true)
    }

    /// The project threads in flight or finished unseen, whether or not the
    /// Agents section is on: what a bot's digest reads (never Bots' own).
    pub fn agents_in_flight(&self) -> Vec<LiveAgent> {
        self.agents_listed(false)
    }

    fn agents_listed(&self, bots: bool) -> Vec<LiveAgent> {
        let unseen = &self.unseen_agent_outcomes;
        let has_room_gate = self.rooms.runs.values().any(|r| r.waiting_gate().is_some());
        if self.runs.is_empty() && unseen.is_empty() && !has_room_gate {
            return Vec::new();
        }
        let mut agents: Vec<LiveAgent> = self
            .sessions
            .iter()
            .filter_map(|session| self.listed_agent(session, bots))
            .collect();
        sort_live_agents(&mut agents);
        agents
    }

    /// One thread's entry; a Bot's chat or a habit's run only with `bots`.
    fn listed_agent(&self, session: &SessionRow, bots: bool) -> Option<LiveAgent> {
        let owner = self.agent_bot(&session.id);
        if owner.is_some() && !bots {
            return None;
        }
        let mut agent = live_agent(session, self.run_flags(&session.id))?;
        if let Some(room_state) = self.rooms.runs.get(&session.id) {
            if let Some(gate) = room_state.waiting_gate() {
                agent.activity = format!("Gate: {}", gate.title);
            } else if let Some(bot_id) = room_state.active_bot_id.as_deref() {
                let name = crate::bots::rooms::bot_label(bot_id, &self.settings.bots);
                agent.activity = format!("@{name} · {}", agent.activity);
            }
        }
        let Some(bot_id) = owner else {
            return Some(agent);
        };
        // A habit's title names its habit. An item chat adds its ticket or PR
        // so concurrent runs for one Bot can be told apart.
        let name = self.bot_for_session(&session.id).map(|bot| {
            let name = bot.display_name();
            match (&session.bot_item_chat, &session.linked_work_item) {
                (Some(_), Some(item)) => format!("{name} · {}", item.identifier()),
                _ => name,
            }
        });
        Some(bot_agent(agent, &bot_id, name.as_deref()))
    }

    /// The Bot a thread works for: its own chat, or a run of its habit.
    pub(crate) fn agent_bot(&self, id: &str) -> Option<String> {
        self.bot_for_session(id)
            .map(|bot| bot.id.clone())
            .or_else(|| self.habit_run_bot(id))
    }

    /// MonoCode `onSelectLiveAgent`: leaves the open surface and shows the
    /// thread, in whichever project it belongs to; a Bot's chat or habit's
    /// run opens the Bot, never a tab.
    pub fn select_live_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(run) = self.habits.runs.get(id) {
            let chat = run.bot_session.clone();
            self.open_session(chat, cx);
            return;
        }
        self.open_session(id.to_string(), cx);
    }

    /// A stable list of the threads that can be opened to answer a request.
    pub(crate) fn waiting_agents(&self) -> Vec<LiveAgent> {
        let mut ids: Vec<String> = self
            .runs
            .iter()
            .filter(|(_, run)| run.pending_permission().is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for (id, state) in &self.rooms.runs {
            if state.waiting_gate().is_some() && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        let mut agents: Vec<_> = ids
            .iter()
            .filter_map(|id| self.sessions.iter().find(|session| session.id == *id))
            .filter_map(|session| self.listed_agent(session, true))
            .filter(|agent| agent.needs_approval)
            .collect();
        sort_live_agents(&mut agents);
        agents
    }

    pub(crate) fn select_waiting_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(request) = self.pending_permission_for(id) {
            let question = request.tool == crate::app::QUESTION_TOOL;
            self.select_live_agent(id, cx);
            // A habit's run asks in its Bot's chat, which ends on the request.
            let shown = match self.habits.runs.get(id) {
                Some(run) => run.bot_session.clone(),
                None => {
                    self.question_focus_wanted = question;
                    id.to_string()
                }
            };
            if let Some(view) = self.transcripts.get(&shown) {
                view.list.scroll_to_end();
            }
            self.redraw_thread(&shown, cx);
            return;
        }
        if self
            .rooms
            .runs
            .get(id)
            .is_some_and(|r| r.waiting_gate().is_some())
        {
            self.select_live_agent(id, cx);
            if let Some(view) = self.transcripts.get(id) {
                view.list.scroll_to_end();
            }
            self.redraw_thread(id, cx);
        }
    }

    pub(crate) fn select_next_waiting_agent(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self
            .waiting_agents()
            .into_iter()
            .map(|agent| agent.id)
            .collect();
        if let Some(id) = next_agent(&ids, self.selected_session_id.as_deref()) {
            self.select_waiting_agent(&id, cx);
        }
    }

    /// Go › Next Agent (BenCode's own): the Agents section's next thread
    /// after the one in view, those waiting on the user first, wrapping.
    pub fn select_next_live_agent(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.live_agents().into_iter().map(|a| a.id).collect();
        if let Some(id) = next_agent(&ids, self.selected_session_id.as_deref()) {
            self.select_live_agent(&id, cx);
        }
    }
}

/// The agent after `current` in the section's order, the first when the
/// thread in view is none of them.
fn next_agent(ids: &[String], current: Option<&str>) -> Option<String> {
    let at = current.and_then(|current| ids.iter().position(|id| id == current));
    let next = at.map_or(0, |at| (at + 1) % ids.len().max(1));
    ids.get(next).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn next_agent_steps_on_and_wraps() {
        let ids: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        assert_eq!(next_agent(&ids, None).as_deref(), Some("a"));
        assert_eq!(next_agent(&ids, Some("elsewhere")).as_deref(), Some("a"));
        assert_eq!(next_agent(&ids, Some("a")).as_deref(), Some("b"));
        assert_eq!(next_agent(&ids, Some("c")).as_deref(), Some("a"));
        assert_eq!(next_agent(&[], Some("a")), None);
    }

    fn session(id: &str, blocks: Vec<Arc<Block>>) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: "claude · Fix the rail".into(),
            cwd: "/repo".into(),
            harness: "claude".into(),
            blocks,
            ..Default::default()
        }
    }

    fn user(started_at: i64, duration_ms: Option<i64>) -> Arc<Block> {
        Arc::new(Block {
            started_at: Some(started_at),
            duration_ms,
            ..Block::new("u", "user", "go")
        })
    }

    fn tool(kind: &str, title: &str) -> Arc<Block> {
        Arc::new(Block {
            tool: Some(json!({ "kind": kind, "title": title })),
            ..Block::new("t", "tool", "")
        })
    }

    const BUSY: RunFlags = RunFlags {
        busy: true,
        needs_approval: false,
        unseen_finished: None,
    };

    #[test]
    fn idle_threads_are_not_listed() {
        assert_eq!(live_agent(&session("a", vec![]), RunFlags::default()), None);
    }

    #[test]
    fn a_running_thread_shows_its_last_tool_call() {
        let row = session(
            "a",
            vec![user(100, None), tool("read", "/repo/src/main.rs")],
        );
        let agent = live_agent(&row, BUSY).unwrap();
        assert_eq!(agent.title, "Fix the rail");
        assert_eq!(agent.activity, "Read src/main.rs");
        assert_eq!(agent.started_at, Some(100));
        assert_eq!(agent.duration_ms, None);
        assert!(!agent.done() && !agent.needs_approval);

        let fresh = live_agent(&session("b", vec![user(100, None)]), BUSY).unwrap();
        assert_eq!(fresh.activity, "Working");
    }

    #[test]
    fn a_finished_unseen_thread_is_done_with_its_duration() {
        let row = session(
            "a",
            vec![user(100, Some(24_000)), tool("search", "fn main")],
        );
        let flags = RunFlags {
            unseen_finished: Some(DoneStatus::Completed),
            ..Default::default()
        };
        let agent = live_agent(&row, flags).unwrap();
        assert!(agent.done());
        assert_eq!(agent.activity, "Done");
        assert_eq!(agent.duration_ms, Some(24_000));
    }

    #[test]
    fn a_bots_chat_goes_by_its_name_and_a_habit_run_by_its_own_title() {
        let mut row = session("chat", vec![user(100, None)]);
        row.title = "claude · Hello there".into();
        let chat = bot_agent(live_agent(&row, BUSY).unwrap(), "bot-1", Some("Pip"));
        assert_eq!(chat.title, "Pip");
        assert_eq!(chat.bot.as_deref(), Some("bot-1"));

        let mut row = session("habit-run-1", vec![user(100, None)]);
        row.title = "Pip · Look around".into();
        let run = bot_agent(live_agent(&row, BUSY).unwrap(), "bot-1", None);
        assert_eq!(run.title, "Pip · Look around");
        assert_eq!(live_agent(&row, BUSY).unwrap().bot, None);
    }

    #[test]
    fn a_thread_whose_worktree_is_gone_is_not_in_flight() {
        let mut row = session("a", vec![user(100, None)]);
        row.worktree_removed = true;
        assert_eq!(live_agent(&row, BUSY), None);
    }

    #[test]
    fn approvals_come_first_and_the_finished_last() {
        let agent = |id: &str, needs_approval: bool, done: bool, started_at: i64| LiveAgent {
            id: id.into(),
            cwd: String::new(),
            title: String::new(),
            harness: String::new(),
            activity: String::new(),
            started_at: Some(started_at),
            duration_ms: None,
            needs_approval,
            outcome: done.then_some(DoneStatus::Completed),
            bot: None,
        };
        let mut agents = vec![
            agent("done", false, true, 1),
            agent("late", false, false, 30),
            agent("early", false, false, 10),
            agent("ask", true, false, 50),
        ];
        sort_live_agents(&mut agents);
        let ids: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["ask", "early", "late", "done"]);
    }

    #[test]
    fn elapsed_times_grow_from_seconds_to_hours() {
        assert_eq!(format_live_elapsed(0), "1s");
        assert_eq!(format_live_elapsed(24_000), "24s");
        assert_eq!(format_live_elapsed(186_000), "3m 6s");
        assert_eq!(format_live_elapsed(120_000), "2m");
        assert_eq!(format_live_elapsed(3_840_000), "1h 4m");
        assert_eq!(format_live_elapsed(7_200_000), "2h");
    }
}
