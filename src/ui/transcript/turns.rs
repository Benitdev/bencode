//! How a thread's blocks become transcript rows, ported from MonoCode's
//! `transcriptActivity.ts` and the turn loop in `AgentTranscript.tsx`.
//!
//! A turn is the user's message, the agent's work, and its answer. Tool calls
//! and reasoning form activity groups; work the agent has already answered
//! for folds behind one status line ("Claude worked for 1m 4s"). Pure data,
//! so the layout is unit-tested without GPUI.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use serde_json::Value;

use crate::db::Block;

/// Tool kinds as MonoCode groups them for summaries and icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkKind {
    Edit,
    Research,
    Run,
    Agent,
    Other,
    Think,
    Note,
}

/// MonoCode `WORK_KIND_ORDER`: ties go to the earlier kind.
const WORK_KIND_ORDER: [WorkKind; 5] = [
    WorkKind::Edit,
    WorkKind::Research,
    WorkKind::Run,
    WorkKind::Agent,
    WorkKind::Other,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolState {
    Pending,
    Done,
    Failed,
}

fn tool_str<'a>(block: &'a Block, key: &str) -> Option<&'a str> {
    block.tool.as_ref()?.get(key).and_then(Value::as_str)
}

#[inline]
pub fn is_blank(text: &str) -> bool {
    let bytes = text.as_bytes();
    if let Some(&first) = bytes.first()
        && first.is_ascii()
        && !first.is_ascii_whitespace()
    {
        return false;
    }
    text.trim().is_empty()
}

pub fn text(block: &Block) -> &str {
    block.text.as_deref().unwrap_or("")
}

pub fn is_tool(block: &Block) -> bool {
    block.role == "tool" || block.role == "approval"
}

pub fn is_thinking(block: &Block) -> bool {
    block.role == "reasoning" && !is_blank(text(block))
}

pub fn is_prose(block: &Block) -> bool {
    block.role == "assistant" && !is_blank(text(block))
}

/// An error, interruption, or Room approval gate the reader must see.
pub fn is_notice(block: &Block) -> bool {
    block.role == "system"
        && (block.extra.contains_key("notice")
            || block.extra.contains_key(crate::bots::rooms::GATE_KEY))
}

pub fn tool_state(block: &Block) -> ToolState {
    match tool_str(block, "status").unwrap_or("") {
        "completed" | "success" => ToolState::Done,
        "failed" | "error" => ToolState::Failed,
        _ => ToolState::Pending,
    }
}

pub fn tool_kind(block: &Block) -> WorkKind {
    match tool_str(block, "kind").unwrap_or("") {
        "edit" => WorkKind::Edit,
        "read" | "search" => WorkKind::Research,
        "execute" => WorkKind::Run,
        "agent" => WorkKind::Agent,
        _ => WorkKind::Other,
    }
}

/// MonoCode `formatMetricCount`: compact, one decimal from a thousand up
/// (`950`, `1.2K`, `3.4M`).
pub fn format_metric_count(value: f64) -> String {
    let n = value.max(0.0).round();
    let (scaled, suffix) = match n {
        n if n >= 1e12 => (n / 1e12, "T"),
        n if n >= 1e9 => (n / 1e9, "B"),
        n if n >= 1e6 => (n / 1e6, "M"),
        n if n >= 1e3 => (n / 1e3, "K"),
        n => return format!("{n}"),
    };
    let text = format!("{:.1}", (scaled * 10.0).round() / 10.0);
    format!("{}{suffix}", text.trim_end_matches(".0"))
}

/// MonoCode `TurnMetricsBadge` text: a headline (cache hit, output rate)
/// and a detail line (input · output · cached). `None` when the turn has
/// no metrics.
pub fn turn_metrics_text(metrics: &Value, elapsed_ms: Option<i64>) -> Option<(String, String)> {
    let count = |key: &str| {
        metrics
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
    };
    let (input, output, read, write, hit) = (
        count("inputTokens"),
        count("outputTokens"),
        count("cacheReadTokens"),
        count("cacheWriteTokens"),
        count("cacheHitPercent"),
    );
    let spent = [input, output, read, write]
        .iter()
        .any(|n| n.is_some_and(|n| n > 0.0));
    if hit.is_none() && !spent {
        return None;
    }
    let rate = output
        .zip(elapsed_ms.filter(|ms| *ms > 0))
        .map(|(out, ms)| out / (ms as f64 / 1000.0));
    let headline = [
        hit.map(|h| format!("Cache hit {}%", h.round())),
        rate.map(|r| format!("Output {} tok/s", format_metric_count(r))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let detail = [
        input.map(|n| format!("{} input", format_metric_count(n))),
        output.map(|n| format!("{} output", format_metric_count(n))),
        read.map(|n| format!("{} cached", format_metric_count(n))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let headline = if headline.is_empty() {
        "Turn tokens".to_string()
    } else {
        headline
    };
    Some((headline, detail))
}

/// The raw tool `kind` string (`read`, `search`, `execute`, …).
pub fn tool_kind_name(block: &Block) -> &str {
    tool_str(block, "kind").unwrap_or("")
}

/// What a tool call targets: a path, a query or a command line.
pub fn tool_target(block: &Block) -> &str {
    tool_str(block, "title").unwrap_or("").trim()
}

/// The output a failed call left, shown when its row is expanded.
pub fn tool_detail(block: &Block) -> Option<&str> {
    tool_str(block, "detail")
        .map(str::trim)
        .filter(|d| !d.is_empty())
}

/// MonoCode `isSubagentBlock`: the call that spawned a subagent. One still
/// waiting on approval stays in the work, where its controls are.
pub fn is_subagent(block: &Block) -> bool {
    block.role == "tool" && tool_kind(block) == WorkKind::Agent
}

/// MonoCode `isActivityBlock`: work that folds — calls, thinking, status rows.
fn is_activity(block: &Block) -> bool {
    is_thinking(block) || is_tool(block) || (block.role == "system" && !is_notice(block))
}

/// Blocks a turn never shows: empty prose and empty reasoning.
fn is_ignored(block: &Block) -> bool {
    matches!(block.role.as_str(), "assistant" | "reasoning") && is_blank(text(block))
}

/// One entry of a turn: a block on its own, a run of activity, or the
/// subagents a live turn keeps in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Block(usize),
    Activity(Vec<usize>),
    Subagents(Vec<usize>),
}

/// Blocks split at each user message (MonoCode `groupTurns`), as index ranges.
/// As a Bot's chat when `bot` (MonoCode `groupMonoTurns`): a habit's
/// post is a turn of its own.
fn group_turns_as(blocks: &[Arc<Block>], bot: bool) -> Vec<Range<usize>> {
    let mut turns: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    for (ix, block) in blocks.iter().enumerate() {
        let habit = bot && super::bot::habit_post(block).is_some();
        // MonoCode `groupMonoChatTurns`: the Bot's own follow-up, once the
        // sessions it started report back, continues the message above it,
        // unless it opens a new stretch of the conversation.
        let follow_up = bot
            && super::bot::is_completion_prompt(block)
            && ix > start
            && super::bot::habit_post(&blocks[start]).is_none()
            && block.started_at.is_none_or(|at| {
                !super::bot::opens_new_stretch(at, latest_start(&blocks[start..ix]))
            });
        if (block.role == "user" || habit) && ix > start && !follow_up {
            turns.push(start..ix);
            start = ix;
        }
        if habit {
            turns.push(ix..ix + 1);
            start = ix + 1;
        }
    }
    if start < blocks.len() {
        turns.push(start..blocks.len());
    }
    turns
}

/// MonoCode `monoTurnLatestStart`: when the latest run in a turn started.
fn latest_start(turn: &[Arc<Block>]) -> Option<i64> {
    turn.iter()
        .filter(|block| block.role == "user")
        .filter_map(|block| block.started_at)
        .chain(
            turn.first()
                .and_then(|b| super::bot::habit_post(b))
                .map(|(_, _, at)| at),
        )
        .max()
}

/// MonoCode `groupTurnItems`: runs of activity fold into one item; prose,
/// the user message and notices stand alone. While the turn is live its
/// subagents keep rows of their own: that is where the reader watches, and
/// the work around them folds and re-folds meanwhile. Once it settles they
/// are work like any other call, except one that failed.
/// Only the blocks `shown` keeps are grouped (a Bot's chat leaves out the
/// replies that became reactions, and the work before them).
pub fn group_items(
    blocks: &[Arc<Block>],
    range: Range<usize>,
    live: bool,
    shown: impl Fn(usize) -> bool,
) -> Vec<Item> {
    let mut items = Vec::new();
    let mut activity: Vec<usize> = Vec::new();
    for ix in range {
        let block = &blocks[ix];
        // A message the app wrote for the agent is not the user's.
        let internal = block.role == "user"
            && block.extra.get("internal").and_then(Value::as_bool) == Some(true);
        if is_ignored(block) || internal || !shown(ix) {
            continue;
        }
        if is_subagent(block) && (live || tool_state(block) == ToolState::Failed) {
            if !activity.is_empty() {
                items.push(Item::Activity(std::mem::take(&mut activity)));
            }
            match items.last_mut() {
                Some(Item::Subagents(run)) => run.push(ix),
                _ => items.push(Item::Subagents(vec![ix])),
            }
            continue;
        }
        if is_activity(block) {
            activity.push(ix);
            continue;
        }
        if !activity.is_empty() {
            items.push(Item::Activity(std::mem::take(&mut activity)));
        }
        items.push(Item::Block(ix));
    }
    if !activity.is_empty() {
        items.push(Item::Activity(activity));
    }
    items
}

fn item_is_prose(blocks: &[Arc<Block>], item: &Item) -> bool {
    matches!(item, Item::Block(ix) if is_prose(&blocks[*ix]))
}

fn is_foldable(blocks: &[Arc<Block>], item: &Item) -> bool {
    matches!(item, Item::Activity(_)) || item_is_prose(blocks, item)
}

/// MonoCode `foldableWork`: from the first work to the last activity group the
/// agent has already written prose after. Inclusive item indexes.
pub fn foldable_work(blocks: &[Arc<Block>], items: &[Item]) -> Option<(usize, usize)> {
    let mut answered = false;
    let mut end = None;
    for (ix, item) in items.iter().enumerate().rev() {
        match item {
            Item::Activity(_) if answered => {
                end = Some(ix);
                break;
            }
            Item::Block(_) if item_is_prose(blocks, item) => answered = true,
            _ => {}
        }
    }
    let end = end?;
    let mut start = end;
    while start > 0 && is_foldable(blocks, &items[start - 1]) {
        start -= 1;
    }
    Some((start, end))
}

/// Where the fold line sits when nothing has folded yet: the first work.
pub fn first_foldable(blocks: &[Arc<Block>], items: &[Item]) -> Option<usize> {
    items.iter().position(|item| is_foldable(blocks, item))
}

/// MonoCode `lastActivityIndex`.
pub fn last_activity(items: &[Item]) -> Option<usize> {
    items
        .iter()
        .rposition(|item| matches!(item, Item::Activity(_)))
}

/// A run of reasoning before any output: MonoCode shows "Thinking…" instead.
pub fn is_initial_thinking(blocks: &[Arc<Block>], items: &[Item], at: usize) -> bool {
    let first_work = items.iter().position(|item| match item {
        Item::Block(ix) => !matches!(blocks[*ix].role.as_str(), "user" | "system"),
        Item::Activity(_) | Item::Subagents(_) => true,
    });
    let only_thinking = matches!(
        &items[at],
        Item::Activity(ixs) if ixs.iter().all(|ix| is_thinking(&blocks[*ix]))
    );
    first_work == Some(at) && only_thinking
}

/// One labelled stretch of an activity group (MonoCode `ActivityPhase`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phase {
    pub id: String,
    pub kind: WorkKind,
    /// The agent's own line titling the group, if it wrote one.
    pub headline: Option<usize>,
    pub steps: Vec<PhaseStep>,
}

impl Phase {
    pub fn contains(&self, block: usize) -> bool {
        self.headline == Some(block) || self.steps.iter().any(|step| step.covers(block))
    }
}

/// The final block represents the step. Only ignored whitespace may fall
/// between its members, so the source span and the visible count can differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseStep {
    first: usize,
    pub block: usize,
    count: usize,
}

impl PhaseStep {
    fn new(block: usize) -> Self {
        Self {
            first: block,
            block,
            count: 1,
        }
    }

    pub fn covers(self, block: usize) -> bool {
        (self.first..=self.block).contains(&block)
    }
}

fn open_phase(
    phases: &mut Vec<Phase>,
    blocks: &[Arc<Block>],
    kind: WorkKind,
    headline: Option<usize>,
    ix: usize,
) {
    phases.push(Phase {
        id: blocks[ix].id.clone(),
        kind,
        headline,
        steps: Vec::new(),
    });
}

fn work_kind_slot(kind: WorkKind) -> Option<usize> {
    match kind {
        WorkKind::Edit => Some(0),
        WorkKind::Research => Some(1),
        WorkKind::Run => Some(2),
        WorkKind::Agent => Some(3),
        WorkKind::Other => Some(4),
        WorkKind::Think | WorkKind::Note => None,
    }
}

fn dominant_from_counts(counts: &[usize; 5]) -> Option<WorkKind> {
    let mut best: Option<(WorkKind, usize)> = None;
    for (slot, &kind) in WORK_KIND_ORDER.iter().enumerate() {
        let n = counts[slot];
        if n > 0 && best.is_none_or(|(_, top)| n > top) {
            best = Some((kind, n));
        }
    }
    best.map(|(kind, _)| kind)
}

// Older ACP transcripts only have the generic title. Keep the raw blocks
// intact and coalesce only contiguous successes with the same title.
fn completed_task_action(block: &Block) -> Option<&str> {
    if block.role != "tool" || tool_kind_name(block) != "other" {
        return None;
    }
    let title = tool_target(block);
    (matches!(
        title,
        "Run manage_task" | "Manage task: status" | "Manage task: list"
    ) && tool_state(block) == ToolState::Done)
        .then_some(title)
}

impl PhaseStep {
    pub(super) fn task_run_label(self, blocks: &[Arc<Block>]) -> Option<String> {
        let label = match completed_task_action(&blocks[self.block])? {
            "Manage task: status" => "Checked task status",
            "Manage task: list" => "Listed background tasks",
            _ => "Managed background tasks",
        };
        Some(if self.count == 1 {
            label.to_string()
        } else {
            format!("{label} ×{}", self.count)
        })
    }
}

/// MonoCode `buildActivityPhases`: thinking and tool calls group under the
/// prose that introduced them; each new paragraph after work opens a phase.
pub fn build_phases(blocks: &[Arc<Block>], group: &[usize]) -> Vec<Phase> {
    let mut phases: Vec<Phase> = Vec::new();
    let mut counts = [0usize; 5];
    for &ix in group {
        let block = &blocks[ix];
        if is_thinking(block) {
            if phases.is_empty() {
                open_phase(&mut phases, blocks, WorkKind::Think, None, ix);
                counts = [0; 5];
            }
            phases
                .last_mut()
                .expect("opened")
                .steps
                .push(PhaseStep::new(ix));
        } else if is_prose(block) {
            let narrating = phases
                .last()
                .is_some_and(|p| matches!(p.kind, WorkKind::Think | WorkKind::Note));
            match phases.last_mut() {
                Some(phase) if narrating && phase.headline.is_none() => {
                    phase.headline = Some(ix);
                    phase.kind = WorkKind::Note;
                }
                Some(phase) if narrating => phase.steps.push(PhaseStep::new(ix)),
                _ => {
                    open_phase(&mut phases, blocks, WorkKind::Note, Some(ix), ix);
                    counts = [0; 5];
                }
            }
        } else {
            if phases.is_empty() {
                let kind = if is_tool(block) {
                    tool_kind(block)
                } else {
                    WorkKind::Note
                };
                open_phase(&mut phases, blocks, kind, None, ix);
                counts = [0; 5];
            }
            let phase = phases.last_mut().expect("opened");
            if let Some(last) = phase.steps.last_mut()
                && let Some(title) = completed_task_action(block)
                && completed_task_action(&blocks[last.block]) == Some(title)
                && blocks[last.block + 1..ix].iter().all(|b| is_ignored(b))
            {
                last.block = ix;
                last.count += 1;
                continue;
            }
            phase.steps.push(PhaseStep::new(ix));
            if is_tool(block)
                && let Some(slot) = work_kind_slot(tool_kind(block))
            {
                counts[slot] += 1;
            }
            if let Some(kind) = dominant_from_counts(&counts) {
                phase.kind = kind;
            }
        }
    }
    phases
}

fn leaf(path: &str) -> &str {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

fn files_label(paths: &HashSet<&str>) -> String {
    match paths.iter().next() {
        Some(only) if paths.len() == 1 => leaf(only).to_string(),
        _ => format!("{} files", paths.len()),
    }
}

/// "Ran a command", "Running 3 commands", per MonoCode `workSummary`.
fn counted(now: bool, one: [&str; 2], many: [&str; 2], noun: &str, n: usize) -> String {
    let ix = usize::from(!now);
    if n == 1 {
        one[ix].to_string()
    } else {
        format!("{} {n} {noun}", many[ix])
    }
}

fn research_summary(tools: &[&Block], now: bool) -> String {
    let reads: HashSet<&str> = tools
        .iter()
        .filter(|b| tool_kind_name(b) == "read")
        .map(|b| tool_target(b))
        .collect();
    let read_calls = tools.iter().filter(|b| tool_kind_name(b) == "read").count();
    let searches = tools.len() - read_calls;
    let pick = |live: &str, done: &str| if now { live } else { done }.to_string();
    match (reads.is_empty(), searches) {
        (false, 0) => format!("{} {}", pick("Reading", "Read"), files_label(&reads)),
        (true, _) => pick("Searching the project", "Searched the project"),
        _ => pick("Exploring the project", "Explored the project"),
    }
}

fn kind_summary(kind: WorkKind, tools: &[&Block], now: bool) -> String {
    let n = tools.len();
    match kind {
        WorkKind::Edit => {
            let files: HashSet<&str> = tools.iter().map(|b| tool_target(b)).collect();
            let verb = if now { "Editing" } else { "Edited" };
            format!("{verb} {}", files_label(&files))
        }
        WorkKind::Research => research_summary(tools, now),
        WorkKind::Run => counted(
            now,
            ["Running a command", "Ran a command"],
            ["Running", "Ran"],
            "commands",
            n,
        ),
        WorkKind::Agent => counted(
            now,
            ["Running a subagent", "Ran a subagent"],
            ["Running", "Ran"],
            "subagents",
            n,
        ),
        _ => counted(
            now,
            ["Running a tool", "Ran a tool"],
            ["Running", "Ran"],
            "tools",
            n,
        ),
    }
}

/// MonoCode `workSummaryLine`: one clause per kind of work, in the order the
/// agent first did it; the clause for the call in flight is present tense.
pub fn work_summary(blocks: &[Arc<Block>], steps: &[usize], live: bool) -> String {
    summarize_steps(blocks, steps.iter().copied(), live)
}

fn summarize_steps(
    blocks: &[Arc<Block>],
    steps: impl Iterator<Item = usize>,
    live: bool,
) -> String {
    let mut buckets: [Vec<&Block>; 5] = Default::default();
    let mut order: Vec<usize> = Vec::with_capacity(5);
    let mut last_slot: Option<usize> = None;
    for ix in steps {
        let block = &*blocks[ix];
        if !is_tool(block) {
            continue;
        }
        let slot = work_kind_slot(tool_kind(block)).unwrap_or(4);
        if buckets[slot].is_empty() {
            order.push(slot);
        }
        buckets[slot].push(block);
        last_slot = Some(slot);
    }
    if order.is_empty() {
        return if live { "Thinking" } else { "Thought" }.to_string();
    }
    let running = live.then_some(last_slot).flatten();
    order
        .into_iter()
        .map(|slot| kind_summary(WORK_KIND_ORDER[slot], &buckets[slot], running == Some(slot)))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// MonoCode `proseSummary`: the first paragraph as one plain line.
pub fn prose_summary(text: &str) -> String {
    let mut in_code = false;
    let mut paragraph: Vec<&str> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        if trimmed.is_empty() {
            if paragraph.is_empty() {
                continue;
            }
            break;
        }
        paragraph.push(trimmed.trim_start_matches(['#', '>', '-', '*', '+', ' ']));
    }
    paragraph
        .join(" ")
        .replace(['`', '*'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// MonoCode `activityPhaseTitle`.
pub fn phase_title(blocks: &[Arc<Block>], phase: &Phase, live: bool) -> String {
    if let Some(ix) = phase.headline {
        let summary = prose_summary(text(&blocks[ix]));
        return if summary.is_empty() {
            "Working".to_string()
        } else {
            summary
        };
    }
    summarize_steps(blocks, phase.steps.iter().map(|s| s.block), live)
}

/// MonoCode `formatElapsed`: "12s", "1m 4s", "3m".
pub fn format_elapsed(elapsed_ms: i64) -> String {
    let secs = ((elapsed_ms as f64) / 1000.0).round().max(1.0) as i64;
    if secs < 60 {
        return format!("{secs}s");
    }
    let (minutes, seconds) = (secs / 60, secs % 60);
    if seconds == 0 {
        format!("{minutes}m")
    } else {
        format!("{minutes}m {seconds}s")
    }
}

/// MonoCode `formatWorkingDuration`: "Opus working for 12s" while live,
/// "Opus worked for 1m 4s" once done.
pub fn working_duration(elapsed_ms: Option<i64>, model: Option<&str>, done: bool) -> String {
    let who = model.map(str::trim).filter(|m| !m.is_empty());
    let verb = match (done, who.is_some()) {
        (true, true) => "worked",
        (true, false) => "Worked",
        (false, true) => "working",
        (false, false) => "Working",
    };
    let subject = who.map_or(String::new(), |w| format!("{w} "));
    match elapsed_ms {
        Some(ms) => format!("{subject}{verb} for {}", format_elapsed(ms)),
        None if done => format!("{subject}{verb}"),
        None => format!("{subject}{verb}…"),
    }
}

/// Zero-allocation check matching `!turn_copy_text(blocks, range).is_empty()`.
///
/// `range` was taken when the footer was drawn; the thread may have been
/// cut since (an edit, a rollback, a reset), so it is read, never indexed.
pub fn has_turn_copy_text(blocks: &[Arc<Block>], range: Range<usize>) -> bool {
    (blocks.get(range).unwrap_or_default().iter())
        .any(|b| b.role == "assistant" && !text(b).trim().is_empty())
}

/// MonoCode `turnCopyText`: the prose a turn produced, paragraphs apart.
pub fn turn_copy_text(blocks: &[Arc<Block>], range: Range<usize>) -> String {
    (blocks.get(range).unwrap_or_default().iter())
        .filter(|b| b.role == "assistant")
        .map(|b| text(b).trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One row of the virtualized transcript list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    /// MonoCode `DaySeparator`: "Today 19:39" over a Bot's turn that opens
    /// a new stretch of the conversation.
    Day { turn: usize },
    /// An item of turn `turn` outside any fold.
    Item { turn: usize, item: usize },
    /// The turn's status line: live clock, or "worked for" with the fold toggle.
    FoldLine { turn: usize },
    /// An item inside an open fold, drawn on the fold's rail.
    FoldItem {
        turn: usize,
        item: usize,
        last: bool,
    },
    /// Header row of an activity phase (collapsible group of steps).
    ActivityPhase {
        turn: usize,
        item: usize,
        phase: usize,
        folded: bool,
        open: bool,
        top_gap: bool,
        last_in_fold: bool,
    },
    /// One step of an open activity phase, or a lone step with no phase header.
    ActivityStep {
        turn: usize,
        item: usize,
        phase: usize,
        step: usize,
        folded: bool,
        lone: bool,
        top_gap: bool,
        last_in_fold: bool,
    },
    /// One top-level markdown block of a settled multi-block prose message.
    ProseBlock {
        turn: usize,
        item: usize,
        block: usize,
        part: usize,
        folded: bool,
        last_part: bool,
        last_in_fold: bool,
    },
    /// One subagent run row inside `Item::Subagents(group)`.
    Subagent {
        turn: usize,
        item: usize,
        block: usize,
        folded: bool,
        last_in_fold: bool,
    },
    /// Header row of an open subagent's activity phase.
    SubagentPhase {
        turn: usize,
        item: usize,
        block: usize,
        phase: usize,
        open: bool,
        folded: bool,
        in_activity_phase: bool,
        top_gap: bool,
        last_in_subagent: bool,
        last_in_fold: bool,
    },
    /// One step of an open subagent's activity phase, or a lone step.
    SubagentStep {
        turn: usize,
        item: usize,
        block: usize,
        phase: usize,
        step: usize,
        lone: bool,
        folded: bool,
        in_activity_phase: bool,
        top_gap: bool,
        last_in_subagent: bool,
        last_in_fold: bool,
    },
    /// Final report text under an open subagent run.
    SubagentReport {
        turn: usize,
        item: usize,
        block: usize,
        folded: bool,
        in_activity_phase: bool,
        last_in_fold: bool,
    },
    /// MonoCode `data-artifact-results`: the cards of what a Bot's
    /// settled turn wrote.
    Artifacts { turn: usize },
    /// What a settled turn leaves under its answer.
    Footer { turn: usize },
    /// The permission prompt after the last block.
    Trailer,
    /// Blank space stretching the last turn to the viewport after a send,
    /// so its prompt sits at the top (MonoCode `.transcript-turn-anchor`).
    Spacer,
}

/// What a row shows, so the reader's row can be found again after the rows
/// change: its turn, where in the turn, and whether it is that very content.
/// MonoCode's `anchor_turn`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowSource {
    turn: usize,
    /// The row's order within its turn: the first block it draws.
    at: usize,
    /// Order within a single block (e.g., markdown block index for split prose).
    sub: usize,
    kind: RowKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    Day,
    /// An item, folded open or not: the same content on the fold's rail.
    Content,
    Line,
    /// Comes after every block.
    Close(u8),
}

fn first_block(item: &Item) -> usize {
    match item {
        Item::Block(ix) => *ix,
        Item::Activity(blocks) | Item::Subagents(blocks) => blocks.first().copied().unwrap_or(0),
    }
}

fn phase_first_block(phase: &Phase) -> usize {
    phase
        .headline
        .or_else(|| phase.steps.first().map(|s| s.first))
        .unwrap_or(0)
}

/// The source of `row`; `None` for the rows at the end of the list, which
/// hold no content of a turn.
pub fn row_source(row: &Row, turns: &[TurnLayout]) -> Option<RowSource> {
    let (turn, at, sub, kind) = match *row {
        Row::Day { turn } => (turn, 0, 0, RowKind::Day),
        Row::Item { turn, item } | Row::FoldItem { turn, item, .. } => (
            turn,
            first_block(turns.get(turn)?.items.get(item)?),
            0,
            RowKind::Content,
        ),
        Row::ActivityPhase {
            turn, item, phase, ..
        } => {
            let p = turns.get(turn)?.phases.get(item)?.get(phase)?;
            (turn, phase_first_block(p), 0, RowKind::Content)
        }
        Row::ActivityStep {
            turn,
            item,
            phase,
            step,
            ..
        } => {
            let p = turns.get(turn)?.phases.get(item)?.get(phase)?;
            let at = p
                .steps
                .get(step)
                .map(|s| s.block)
                .unwrap_or_else(|| phase_first_block(p));
            (turn, at, 1, RowKind::Content)
        }
        Row::ProseBlock {
            turn, block, part, ..
        } => (turn, block, part, RowKind::Content),
        Row::Subagent { turn, block, .. } => (turn, block, 0, RowKind::Content),
        Row::SubagentPhase {
            turn, block, phase, ..
        } => (turn, block, phase + 1, RowKind::Content),
        Row::SubagentStep {
            turn,
            block,
            phase,
            step,
            ..
        } => (turn, block, (phase + 1) * 1024 + step + 1, RowKind::Content),
        Row::SubagentReport { turn, block, .. } => (turn, block, usize::MAX, RowKind::Content),
        // The line stands where its fold starts.
        Row::FoldLine { turn } => {
            let layout = turns.get(turn)?;
            let start = layout.fold.map_or(layout.items.len(), |(start, _)| start);
            let at = layout
                .items
                .get(start)
                .map_or(layout.range.end, first_block);
            (turn, at, 0, RowKind::Line)
        }
        Row::Artifacts { turn } => (turn, usize::MAX, 0, RowKind::Close(0)),
        Row::Footer { turn } => (turn, usize::MAX, 0, RowKind::Close(1)),
        Row::Trailer | Row::Spacer => return None,
    };
    Some(RowSource {
        turn,
        at,
        sub,
        kind,
    })
}

/// Where the reader on `source` belongs in the new `rows`, and whether it is
/// the same content (the offset within it still means something). When their
/// row folded away, as tool calls do into the work line once the answer
/// arrives, they stay in that turn: the nearest row at or above it, else the
/// first below. `None` when the turn is gone.
pub fn reader_row(source: &RowSource, rows: &[Row], turns: &[TurnLayout]) -> Option<(usize, bool)> {
    let sources: Vec<(usize, RowSource)> = rows
        .iter()
        .enumerate()
        .filter_map(|(ix, row)| Some((ix, row_source(row, turns)?)))
        .filter(|(_, row)| row.turn == source.turn)
        .collect();
    if let Some((ix, _)) = sources.iter().find(|(_, row)| row == source) {
        return Some((*ix, true));
    }
    sources
        .iter()
        .rfind(|(_, row)| (row.at, row.sub) <= (source.at, source.sub))
        .or_else(|| sources.first())
        .map(|(ix, _)| (*ix, false))
}

/// The layout of one turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnLayout {
    pub range: Range<usize>,
    pub items: Vec<Item>,
    /// Precomputed phases for each item in `items` (empty for non-activity items).
    pub phases: Vec<Vec<Phase>>,
    /// The item index of the turn's active (not-yet-done) activity group, if any.
    pub active_activity: Option<usize>,
    pub fold: Option<(usize, usize)>,
    /// Whether this turn is the one the agent is working on.
    pub live: bool,
    /// The turn's user message block.
    pub user: Option<usize>,
    /// Laid out as a Bot's chat: the line where its work starts, and no
    /// line or footer for a turn the Bot answered with a reaction.
    pub bot: bool,
    /// The emoji a Bot answered the message with (MonoCode `monoReaction`).
    pub reaction: Option<String>,
    /// When the message was sent, on a Bot's turn that opens a new stretch
    /// of the conversation (ms): the day pill over it.
    pub stamp: Option<i64>,
    /// A habit's post, standing as its own turn (MonoCode `monoHabit`).
    pub habit: Option<usize>,
}

impl TurnLayout {
    /// Turn id for remembering whether its fold is open.
    pub fn id<'a>(&self, blocks: &'a [Arc<Block>]) -> &'a str {
        &blocks[self.range.start].id
    }

    /// How long the turn worked: a Bot's merged turn adds up its runs
    /// (MonoCode `sumDurations`).
    pub fn duration_ms(&self, blocks: &[Arc<Block>]) -> Option<i64> {
        if !self.bot {
            return self.user.and_then(|ix| blocks[ix].duration_ms);
        }
        self.range
            .clone()
            .filter(|&ix| blocks[ix].role == "user")
            .filter_map(|ix| blocks[ix].duration_ms)
            .reduce(|a, b| a + b)
    }

    /// The sessions the turn started (MonoCode `monoSpawnedSessions`), on
    /// its messages or a habit's post.
    pub fn launches(&self, blocks: &[Arc<Block>]) -> Vec<crate::app::bot_sessions::SpawnedSession> {
        crate::app::bot_sessions::chat_launches(&blocks[self.range.clone()])
    }

    /// When the turn's last run finished.
    pub fn finished_at(&self, blocks: &[Arc<Block>]) -> Option<i64> {
        if let Some(at) = self.habit_at(blocks) {
            return Some(at);
        }
        self.range
            .clone()
            .filter(|&ix| blocks[ix].role == "user")
            .filter_map(|ix| Some(blocks[ix].started_at? + blocks[ix].duration_ms?))
            .max()
    }

    pub fn started_at(&self, blocks: &[Arc<Block>]) -> Option<i64> {
        self.user
            .and_then(|ix| blocks[ix].started_at)
            .or_else(|| self.habit_at(blocks))
    }

    /// When a habit's post was posted.
    pub fn habit_at(&self, blocks: &[Arc<Block>]) -> Option<i64> {
        super::bot::habit_post(&blocks[self.habit?]).map(|(_, _, at)| at)
    }

    /// The block a turn's artifact cards are kept on: its message, or the
    /// habit's post.
    pub fn cards_block(&self) -> Option<usize> {
        self.user.or(self.habit)
    }

    /// The model the turn ran on, from the user message's provenance.
    pub fn model_name<'a>(&self, blocks: &'a [Arc<Block>]) -> Option<&'a str> {
        let user = &blocks[self.user?];
        user.turn_model.as_ref()?.name.as_deref()
    }

    /// The harness the turn ran on.
    pub fn harness<'a>(&self, blocks: &'a [Arc<Block>]) -> Option<&'a str> {
        let user = &blocks[self.user?];
        user.turn_model.as_ref()?.harness.as_deref()
    }

    /// MonoCode `showFoldLine`.
    pub fn shows_fold_line(&self, blocks: &[Arc<Block>]) -> bool {
        if self.reacted_only(blocks) {
            return false;
        }
        self.live
            || self.duration_ms(blocks).is_some()
            || self.fold.is_some()
            || self.habit.is_some()
    }

    /// MonoCode `TurnDuration` under a settled turn: one that took time, or
    /// a habit's post.
    pub fn shows_footer(&self, blocks: &[Arc<Block>]) -> bool {
        !self.live
            && (self.duration_ms(blocks).is_some() || self.habit.is_some())
            && !self.reacted_only(blocks)
    }

    /// MonoCode `reactedOnly`: a Bot's reaction answered the message, and
    /// nothing else is left to show.
    pub fn reacted_only(&self, blocks: &[Arc<Block>]) -> bool {
        self.reaction.is_some()
            && !self.live
            && self
                .items
                .iter()
                .all(|item| matches!(item, Item::Block(ix) if blocks[*ix].role == "user"))
    }

    /// Whether activity item `item` renders folded back to its headers.
    pub fn activity_done(&self, item: usize) -> bool {
        self.active_activity != Some(item)
    }
}

/// What `layout_turns` and `build_rows` read, folded into a few words, so a
/// frame whose thread kept its shape can keep last frame's rows. No
/// allocation: it runs every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutKey {
    len: usize,
    fingerprint: u64,
    running: bool,
    trailer: bool,
    unfolded: bool,
    phase_rev: u64,
    collapse_tool_groups: bool,
    markdown_rev: u64,
    subagent_hash: u64,
}

impl LayoutKey {
    /// `bot`: the thread is laid out as a Bot's chat, whose reactions and
    /// day pills change the rows too.
    pub fn new(
        blocks: &[Arc<Block>],
        running: bool,
        trailer: bool,
        open: &HashSet<String>,
        bot: bool,
    ) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        bot.hash(&mut hasher);
        let last_turn_start = if running {
            blocks.iter().rposition(|b| b.role == "user").unwrap_or(0)
        } else {
            blocks.len()
        };
        let last_turn_has_prose = running && blocks[last_turn_start..].iter().any(|b| is_prose(b));
        let mut last_turn_pending = false;
        for (ix, block) in blocks.iter().enumerate() {
            if bot {
                if block.role == "assistant" {
                    let said = text(block);
                    crate::bots::bot_reaction(said).is_some().hash(&mut hasher);
                    if running && ix + 1 == blocks.len() {
                        crate::bots::partial_reaction(said).hash(&mut hasher);
                    }
                } else if block.role == "user" {
                    block.started_at.hash(&mut hasher);
                    crate::app::bot_sessions::spawned_sessions_count(block).hash(&mut hasher);
                    (block.extra.get("draft").and_then(Value::as_bool) == Some(true))
                        .hash(&mut hasher);
                }
            }
            block.role.hash(&mut hasher);
            if bot {
                super::bot::habit_post(block).hash(&mut hasher);
                crate::app_cli::artifacts::has_cards(block).hash(&mut hasher);
                crate::app_cli::cards::has_choices(block).hash(&mut hasher);
            }
            text_is_blank_hash(text(block), &mut hasher);
            if block.role == "system" {
                is_notice(block).hash(&mut hasher);
            }
            block.duration_ms.is_some().hash(&mut hasher);
            if is_tool(block) {
                let kind = tool_kind(block);
                // ACP updates can refine a tool's `kind` in place (`Other` ->
                // `Edit`), which changes its phase icon or promotes it to a subagent.
                kind.hash(&mut hasher);
                if kind == WorkKind::Other {
                    completed_task_action(block).hash(&mut hasher);
                }
                let state = tool_state(block);
                // A failed run keeps its own row once the turn settles.
                (block.role == "tool" && kind == WorkKind::Agent && state == ToolState::Failed)
                    .hash(&mut hasher);
                if last_turn_has_prose && ix >= last_turn_start && state == ToolState::Pending {
                    last_turn_pending = true;
                }
            }
            if ix == 0 || block.role == "user" {
                // Turn starts: fold state and prompt identity.
                block.id.hash(&mut hasher);
                open.contains(&block.id).hash(&mut hasher);
                (block.extra.get("internal").and_then(Value::as_bool) == Some(true))
                    .hash(&mut hasher);
            }
        }
        if last_turn_has_prose {
            last_turn_pending.hash(&mut hasher);
        }
        Self {
            len: blocks.len(),
            fingerprint: hasher.finish(),
            running,
            trailer,
            unfolded: false,
            phase_rev: 0,
            collapse_tool_groups: false,
            markdown_rev: 0,
            subagent_hash: 0,
        }
    }

    /// The layout was `unfold`ed (Settings › Chat › Fold finished work off).
    pub fn unfolded(self, unfolded: bool) -> Self {
        Self { unfolded, ..self }
    }

    /// Phase expand/collapse state that decides which step rows are emitted.
    pub fn phases(self, phase_rev: u64, collapse_tool_groups: bool) -> Self {
        Self {
            phase_rev,
            collapse_tool_groups,
            ..self
        }
    }

    /// Bumps when background markdown splitting adds new `Row::ProseBlock`s.
    pub fn markdown_rev(self, markdown_rev: u64) -> Self {
        Self {
            markdown_rev,
            ..self
        }
    }

    /// Open subagent trail state and step counts for virtualized subagent rows.
    pub fn subagents(
        mut self,
        blocks: &[Arc<Block>],
        subagent_open: &HashMap<String, bool>,
    ) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        for (ix, block) in blocks.iter().enumerate() {
            if !is_subagent(block) {
                continue;
            }
            let state = tool_state(block);
            let open = subagent_open
                .get(&block.id)
                .copied()
                .unwrap_or(state == ToolState::Failed);
            if open {
                ix.hash(&mut hasher);
                state.hash(&mut hasher);
                crate::app::subagents::steps_fingerprint(block).hash(&mut hasher);
            }
        }
        self.subagent_hash = hasher.finish();
        self
    }
}

#[inline]
fn text_is_blank_hash(s: &str, hasher: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    is_blank(s).hash(hasher);
}

/// MonoCode "Fold finished work" switched off: every turn keeps its work
/// inline, under its "worked for" line, instead of folded behind it.
pub fn unfold(turns: &mut [TurnLayout]) {
    for turn in turns {
        turn.fold = None;
    }
}

/// Lays out every turn of a thread. `running` marks the last turn live.
/// A block property that changes the rows (not just how one draws) must
/// also go into `LayoutKey::new`, or the list keeps stale rows.
///
/// As a Bot's chat when `bot` (MonoCode `AgentTranscript`
/// with `daySeparators` and `monoReactionBlocks`): a reply that is only a
/// reaction moves onto the message it answers, taking the work before it
/// (but its notices) out of the turn, and a message that opens a new
/// stretch of the conversation is stamped with its day.
pub fn layout_turns(blocks: &[Arc<Block>], running: bool, bot: bool) -> Vec<TurnLayout> {
    let reactions = bot.then(|| super::bot::bot_reactions(blocks, running));
    let shown: Option<Vec<bool>> = reactions.as_ref().map(|reactions| {
        let mut shown = vec![false; blocks.len()];
        for &ix in &reactions.kept {
            shown[ix] = true;
        }
        shown
    });
    let turns = group_turns_as(blocks, bot);
    let count = turns.len();
    let mut previous_at = None;
    let mut layouts = Vec::with_capacity(count);
    for (ix, range) in turns.into_iter().enumerate() {
        let live = running && ix + 1 == count;
        let items = group_items(blocks, range.clone(), live, |at| {
            shown.as_ref().is_none_or(|shown| shown[at])
        });
        let phases = items
            .iter()
            .map(|item| match item {
                Item::Activity(group) => build_phases(blocks, group),
                Item::Block(_) | Item::Subagents(_) => Vec::new(),
            })
            .collect();
        let active_activity = if live {
            last_activity(&items).filter(|&last| {
                let answering = items[last + 1..]
                    .iter()
                    .any(|item| item_is_prose(blocks, item));
                !answering
                    || range.clone().any(|ix| {
                        is_tool(&blocks[ix]) && tool_state(&blocks[ix]) == ToolState::Pending
                    })
            })
        } else {
            None
        };
        let fold = foldable_work(blocks, &items);
        let user = range.clone().find(|i| blocks[*i].role == "user");
        let habit =
            Some(range.start).filter(|&ix| bot && super::bot::habit_post(&blocks[ix]).is_some());
        let reaction = reactions
            .as_ref()
            .zip(user)
            .and_then(|(reactions, user)| reactions.on(user))
            .map(str::to_string);
        let mut stamp = None;
        let posted = habit
            .and_then(|ix| super::bot::habit_post(&blocks[ix]))
            .map(|(_, _, at)| at);
        if let Some(at) = user
            .filter(|_| bot)
            .map(|user| &blocks[user])
            .filter(|block| {
                super::bot::is_message(block) || super::bot::is_completion_prompt(block)
            })
            .and_then(|block| block.started_at)
            .or(posted)
        {
            if super::bot::opens_new_stretch(at, previous_at) {
                stamp = Some(at);
            }
            previous_at = Some(at);
        }
        layouts.push(TurnLayout {
            live,
            range,
            items,
            phases,
            active_activity,
            fold,
            user,
            bot,
            reaction,
            stamp,
            habit,
        });
    }
    layouts
}

/// Virtualization layout info for an open subagent block.
pub struct SubagentLayout<'a> {
    pub phases: &'a [Phase],
    pub has_report: bool,
    pub active: bool,
}

/// How a row meets a rail:
/// the spine runs down the rows and each entry branches off it on a curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rail {
    /// The spine runs through, and this row branches off it.
    Branch,
    /// The row branches off where the spine ends.
    Last,
    /// The spine runs past a row that is part of the entry above.
    Through,
    /// Below the last branch: no spine.
    Off,
}

impl Rail {
    /// A branch for an entry, the last when nothing branches after it.
    pub fn branch(more: bool) -> Self {
        if more { Self::Branch } else { Self::Last }
    }

    /// A row inside an entry: the spine runs on only to a later branch.
    pub fn through(more: bool) -> Self {
        if more { Self::Through } else { Self::Off }
    }
}

/// The rails a virtualized row sits on: its turn's open fold, and the
/// activity phase it is a step of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowRails {
    pub fold: Option<Rail>,
    pub phase: Option<Rail>,
}

/// The turn of a row drawn inside its turn's open fold.
fn folded_turn(row: &Row) -> Option<usize> {
    match row {
        Row::FoldItem { turn, .. } => Some(*turn),
        Row::ActivityPhase { turn, folded, .. }
        | Row::ActivityStep { turn, folded, .. }
        | Row::ProseBlock { turn, folded, .. }
        | Row::Subagent { turn, folded, .. }
        | Row::SubagentPhase { turn, folded, .. }
        | Row::SubagentStep { turn, folded, .. }
        | Row::SubagentReport { turn, folded, .. } => folded.then_some(*turn),
        _ => None,
    }
}

/// A row that starts an entry of a fold, and so branches off its rail.
fn heads_fold_entry(row: &Row) -> bool {
    match row {
        Row::FoldItem { .. } | Row::ActivityPhase { .. } | Row::Subagent { .. } => true,
        Row::ActivityStep { lone, .. } => *lone,
        Row::ProseBlock { part, .. } => *part == 0,
        _ => false,
    }
}

/// A row of an open subagent drawn under the activity step that ran it.
fn under_phase_step(row: &Row) -> bool {
    matches!(
        row,
        Row::SubagentPhase {
            in_activity_phase: true,
            ..
        } | Row::SubagentStep {
            in_activity_phase: true,
            ..
        } | Row::SubagentReport {
            in_activity_phase: true,
            ..
        }
    )
}

/// Computes the rails every row sits on in a single O(n) backward pass: a
/// fold's spine ends at its last entry, and a phase's ends at its last step.
pub fn compute_row_rails(rows: &[Row]) -> Vec<RowRails> {
    let mut out = vec![RowRails::default(); rows.len()];
    let mut cur_fold_turn: Option<usize> = None;
    let mut fold_more = false;
    // The `(turn, item)` of the next non-`under_phase_step` row if it is an
    // `ActivityStep { lone: false }`.
    let mut next_phase_step: Option<(usize, usize)> = None;

    for (ix, row) in rows.iter().enumerate().rev() {
        let fold = match folded_turn(row) {
            Some(turn) => {
                if cur_fold_turn != Some(turn) {
                    cur_fold_turn = Some(turn);
                    fold_more = false;
                }
                let is_head = heads_fold_entry(row);
                let rail = if is_head {
                    Rail::branch(fold_more)
                } else {
                    Rail::through(fold_more)
                };
                fold_more |= is_head;
                Some(rail)
            }
            None => {
                cur_fold_turn = None;
                fold_more = false;
                None
            }
        };
        let phase = match row {
            Row::ActivityStep {
                turn,
                item,
                lone: false,
                ..
            } => Some(Rail::branch(next_phase_step == Some((*turn, *item)))),
            Row::SubagentPhase {
                turn,
                item,
                in_activity_phase: true,
                ..
            }
            | Row::SubagentStep {
                turn,
                item,
                in_activity_phase: true,
                ..
            }
            | Row::SubagentReport {
                turn,
                item,
                in_activity_phase: true,
                ..
            } => Some(Rail::through(next_phase_step == Some((*turn, *item)))),
            _ => None,
        };
        if !under_phase_step(row) {
            next_phase_step = match row {
                Row::ActivityStep {
                    turn,
                    item,
                    lone: false,
                    ..
                } => Some((*turn, *item)),
                _ => None,
            };
        }
        out[ix] = RowRails { fold, phase };
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn emit_subagent_children(
    t: usize,
    i: usize,
    block_ix: usize,
    folded: bool,
    in_activity_phase: bool,
    last_in_fold_after: bool,
    sub: SubagentLayout<'_>,
    phase_open: &HashMap<String, bool>,
    collapse_tool_groups: bool,
    rows: &mut Vec<Row>,
) {
    let last_phase_ix = sub.phases.len().saturating_sub(1);
    let start_len = rows.len();
    for (phase_ix, phase) in sub.phases.iter().enumerate() {
        let phase_active = sub.active && phase_ix == last_phase_ix;
        let top_gap = phase_ix > 0;
        if phase.headline.is_none() && phase.steps.len() == 1 {
            rows.push(Row::SubagentStep {
                turn: t,
                item: i,
                block: block_ix,
                phase: phase_ix,
                step: 0,
                lone: true,
                folded,
                in_activity_phase,
                top_gap,
                last_in_subagent: false,
                last_in_fold: false,
            });
            continue;
        }
        let open = phase_open
            .get(&phase.id)
            .copied()
            .unwrap_or(phase_active && !collapse_tool_groups);
        rows.push(Row::SubagentPhase {
            turn: t,
            item: i,
            block: block_ix,
            phase: phase_ix,
            open,
            folded,
            in_activity_phase,
            top_gap,
            last_in_subagent: false,
            last_in_fold: false,
        });
        if open {
            for step_ix in 0..phase.steps.len() {
                rows.push(Row::SubagentStep {
                    turn: t,
                    item: i,
                    block: block_ix,
                    phase: phase_ix,
                    step: step_ix,
                    lone: false,
                    folded,
                    in_activity_phase,
                    top_gap: false,
                    last_in_subagent: false,
                    last_in_fold: false,
                });
            }
        }
    }
    if sub.has_report {
        rows.push(Row::SubagentReport {
            turn: t,
            item: i,
            block: block_ix,
            folded,
            in_activity_phase,
            last_in_fold: false,
        });
    }
    if rows.len() > start_len {
        match rows.last_mut() {
            Some(
                Row::SubagentPhase {
                    last_in_subagent,
                    last_in_fold,
                    ..
                }
                | Row::SubagentStep {
                    last_in_subagent,
                    last_in_fold,
                    ..
                },
            ) => {
                *last_in_subagent = true;
                *last_in_fold = last_in_fold_after;
            }
            Some(Row::SubagentReport { last_in_fold, .. }) => {
                *last_in_fold = last_in_fold_after;
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_item_rows<'a>(
    blocks: &[Arc<Block>],
    t: usize,
    turn: &TurnLayout,
    i: usize,
    folded: bool,
    last_fold: bool,
    phase_open: &HashMap<String, bool>,
    collapse_tool_groups: bool,
    prose_parts: &mut impl FnMut(usize, usize) -> usize,
    subagent_info: &mut impl FnMut(usize) -> Option<SubagentLayout<'a>>,
    rows: &mut Vec<Row>,
) {
    match &turn.items[i] {
        Item::Activity(_) => {
            if !folded && turn.live && is_initial_thinking(blocks, &turn.items, i) {
                rows.push(Row::Item { turn: t, item: i });
                return;
            }
            let done = folded || turn.activity_done(i);
            let phases = &turn.phases[i];
            let last_phase_ix = phases.len().saturating_sub(1);
            for (phase_ix, phase) in phases.iter().enumerate() {
                let active = !done && phase_ix == last_phase_ix;
                let top_gap = phase_ix > 0;
                let is_last_phase = phase_ix == last_phase_ix;
                if phase.headline.is_none() && phase.steps.len() == 1 {
                    let block_ix = phase.steps[0].block;
                    let sub = is_subagent(&blocks[block_ix])
                        .then(|| subagent_info(block_ix))
                        .flatten();
                    let has_children = sub.is_some();
                    rows.push(Row::ActivityStep {
                        turn: t,
                        item: i,
                        phase: phase_ix,
                        step: 0,
                        folded,
                        lone: true,
                        top_gap,
                        last_in_fold: folded && is_last_phase && !has_children,
                    });
                    if let Some(sub) = sub {
                        emit_subagent_children(
                            t,
                            i,
                            block_ix,
                            folded,
                            false,
                            folded && is_last_phase,
                            sub,
                            phase_open,
                            collapse_tool_groups,
                            rows,
                        );
                    }
                    continue;
                }
                let open = phase_open
                    .get(&phase.id)
                    .copied()
                    .unwrap_or(active && !collapse_tool_groups);
                rows.push(Row::ActivityPhase {
                    turn: t,
                    item: i,
                    phase: phase_ix,
                    folded,
                    open,
                    top_gap,
                    last_in_fold: folded && is_last_phase && !open,
                });
                if open {
                    let last_step_ix = phase.steps.len().saturating_sub(1);
                    for (step_ix, step) in phase.steps.iter().enumerate() {
                        let block_ix = step.block;
                        let sub = is_subagent(&blocks[block_ix])
                            .then(|| subagent_info(block_ix))
                            .flatten();
                        let has_children = sub.is_some();
                        let is_last_step = step_ix == last_step_ix;
                        rows.push(Row::ActivityStep {
                            turn: t,
                            item: i,
                            phase: phase_ix,
                            step: step_ix,
                            folded,
                            lone: false,
                            top_gap: false,
                            last_in_fold: folded && is_last_phase && is_last_step && !has_children,
                        });
                        if let Some(sub) = sub {
                            emit_subagent_children(
                                t,
                                i,
                                block_ix,
                                folded,
                                true,
                                folded && is_last_phase && is_last_step,
                                sub,
                                phase_open,
                                collapse_tool_groups,
                                rows,
                            );
                        }
                    }
                }
            }
        }
        Item::Block(ix) => {
            let live = !folded && turn.live && *ix + 1 == blocks.len();
            if !live && is_prose(&blocks[*ix]) {
                let parts = prose_parts(t, *ix);
                if parts > 1 {
                    for part in 0..parts {
                        let last_part = part + 1 == parts;
                        rows.push(Row::ProseBlock {
                            turn: t,
                            item: i,
                            block: *ix,
                            part,
                            folded,
                            last_part,
                            last_in_fold: folded && last_part,
                        });
                    }
                    return;
                }
            }
            if folded {
                rows.push(Row::FoldItem {
                    turn: t,
                    item: i,
                    last: last_fold,
                });
            } else {
                rows.push(Row::Item { turn: t, item: i });
            }
        }
        Item::Subagents(group) => {
            let last_g = group.len().saturating_sub(1);
            for (g_ix, &block_ix) in group.iter().enumerate() {
                let sub = subagent_info(block_ix);
                let is_last = g_ix == last_g;
                rows.push(Row::Subagent {
                    turn: t,
                    item: i,
                    block: block_ix,
                    folded,
                    last_in_fold: folded && last_fold && is_last && sub.is_none(),
                });
                if let Some(sub) = sub {
                    emit_subagent_children(
                        t,
                        i,
                        block_ix,
                        folded,
                        false,
                        folded && last_fold && is_last,
                        sub,
                        phase_open,
                        collapse_tool_groups,
                        rows,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn turn_rows<'a>(
    blocks: &[Arc<Block>],
    t: usize,
    turn: &TurnLayout,
    open: bool,
    phase_open: &HashMap<String, bool>,
    collapse_tool_groups: bool,
    prose_parts: &mut impl FnMut(usize, usize) -> usize,
    subagent_info: &mut impl FnMut(usize) -> Option<SubagentLayout<'a>>,
    rows: &mut Vec<Row>,
) {
    if turn.stamp.is_some() {
        rows.push(Row::Day { turn: t });
    }
    let show_line = turn.shows_fold_line(blocks);
    // Subagents kept out of the fold still come after the line, as work.
    let first_run = turn
        .items
        .iter()
        .position(|item| matches!(item, Item::Subagents(_)));
    let line_at = turn
        .fold
        .map(|(start, _)| start)
        .or_else(|| first_foldable(blocks, &turn.items))
        .unwrap_or(turn.items.len())
        .min(first_run.unwrap_or(usize::MAX))
        // A Bot signs its turn before anything it says (MonoCode
        // `MonoTurnHeader`, from the first token on).
        .min(if turn.bot {
            turn.items
                .iter()
                .position(|item| !matches!(item, Item::Block(ix) if blocks[*ix].role == "user"))
                .unwrap_or(turn.items.len())
        } else {
            usize::MAX
        });
    for i in 0..turn.items.len() {
        if i == line_at && show_line {
            rows.push(Row::FoldLine { turn: t });
        }
        match turn.fold {
            Some((start, end)) if (start..=end).contains(&i) => {
                if open {
                    emit_item_rows(
                        blocks,
                        t,
                        turn,
                        i,
                        true,
                        i == end,
                        phase_open,
                        collapse_tool_groups,
                        prose_parts,
                        subagent_info,
                        rows,
                    );
                }
            }
            _ => emit_item_rows(
                blocks,
                t,
                turn,
                i,
                false,
                false,
                phase_open,
                collapse_tool_groups,
                prose_parts,
                subagent_info,
                rows,
            ),
        }
    }
    if line_at >= turn.items.len() && show_line {
        rows.push(Row::FoldLine { turn: t });
    }
    if turn.bot
        && !turn.live
        && (turn.cards_block().is_some_and(|at| {
            crate::app_cli::artifacts::has_cards(&blocks[at])
                || crate::app_cli::cards::has_choices(&blocks[at])
        }) || !turn.launches(blocks).is_empty())
    {
        rows.push(Row::Artifacts { turn: t });
    }
    if turn.shows_footer(blocks) {
        rows.push(Row::Footer { turn: t });
    }
}

/// The list rows for `turns` with virtualized prose parts and open subagent
/// trails.
#[allow(clippy::too_many_arguments)]
pub fn build_rows_full<'a>(
    blocks: &[Arc<Block>],
    turns: &[TurnLayout],
    open: &HashSet<String>,
    phase_open: &HashMap<String, bool>,
    collapse_tool_groups: bool,
    mut prose_parts: impl FnMut(usize, usize) -> usize,
    mut subagent_info: impl FnMut(usize) -> Option<SubagentLayout<'a>>,
    trailer: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for (t, turn) in turns.iter().enumerate() {
        turn_rows(
            blocks,
            t,
            turn,
            open.contains(turn.id(blocks)),
            phase_open,
            collapse_tool_groups,
            &mut prose_parts,
            &mut subagent_info,
            &mut rows,
        );
    }
    if trailer {
        rows.push(Row::Trailer);
    }
    rows
}

/// The list rows for `turns`; `open` holds the ids of turns whose fold the
/// user opened, `phase_open` overrides which activity phases are expanded,
/// and `prose_parts` reports how many virtualized top-level markdown blocks
/// a settled prose block splits into.
#[cfg(test)]
pub fn build_rows_with(
    blocks: &[Arc<Block>],
    turns: &[TurnLayout],
    open: &HashSet<String>,
    phase_open: &HashMap<String, bool>,
    collapse_tool_groups: bool,
    mut prose_parts: impl FnMut(usize) -> usize,
    trailer: bool,
) -> Vec<Row> {
    build_rows_full(
        blocks,
        turns,
        open,
        phase_open,
        collapse_tool_groups,
        |_, ix| prose_parts(ix),
        |_| None,
        trailer,
    )
}

/// The list rows for `turns` with default phase/prose settings (for tests and
/// callers that do not track per-phase expansion or split prose).
#[cfg(test)]
pub fn build_rows(
    blocks: &[Arc<Block>],
    turns: &[TurnLayout],
    open: &HashSet<String>,
    trailer: bool,
) -> Vec<Row> {
    let phases = HashMap::new();
    build_rows_with(blocks, turns, open, &phases, false, |_| 1, trailer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase_row(phase: usize, open: bool) -> Row {
        Row::ActivityPhase {
            turn: 0,
            item: 0,
            phase,
            folded: true,
            open,
            top_gap: phase > 0,
            last_in_fold: false,
        }
    }

    fn step_row(phase: usize, step: usize, lone: bool) -> Row {
        Row::ActivityStep {
            turn: 0,
            item: 0,
            phase,
            step,
            folded: true,
            lone,
            top_gap: false,
            last_in_fold: false,
        }
    }

    fn rails(rows: &[Row]) -> Vec<RowRails> {
        compute_row_rails(rows)
    }

    #[test]
    fn a_folds_spine_ends_at_its_last_entry() {
        use Rail::*;
        let rows = vec![
            Row::FoldLine { turn: 0 },
            phase_row(0, false),
            phase_row(1, true),
            step_row(1, 0, false),
            step_row(1, 1, false),
            Row::Footer { turn: 0 },
        ];
        let fold: Vec<_> = rails(&rows).iter().map(|r| r.fold).collect();
        assert_eq!(
            fold,
            [None, Some(Branch), Some(Last), Some(Off), Some(Off), None]
        );
    }

    #[test]
    fn a_phases_spine_ends_at_its_last_step() {
        use Rail::*;
        let rows = vec![
            phase_row(0, true),
            step_row(0, 0, false),
            step_row(0, 1, false),
            phase_row(1, false),
            step_row(2, 0, true),
        ];
        let got = rails(&rows);
        let phase: Vec<_> = got.iter().map(|r| r.phase).collect();
        assert_eq!(phase, [None, Some(Branch), Some(Last), None, None]);
        let fold: Vec<_> = got.iter().map(|r| r.fold).collect();
        assert_eq!(
            fold,
            [
                Some(Branch),
                Some(Through),
                Some(Through),
                Some(Branch),
                Some(Last)
            ]
        );
    }

    #[test]
    fn a_subagent_under_a_step_carries_the_phase_spine_to_the_next_step() {
        use Rail::*;
        let child = Row::SubagentStep {
            turn: 0,
            item: 0,
            block: 3,
            phase: 0,
            step: 0,
            lone: true,
            folded: true,
            in_activity_phase: true,
            top_gap: false,
            last_in_subagent: true,
            last_in_fold: false,
        };
        let rows = vec![
            phase_row(0, true),
            step_row(0, 0, false),
            child.clone(),
            step_row(0, 1, false),
            child,
        ];
        let phase: Vec<_> = rails(&rows).iter().map(|r| r.phase).collect();
        assert_eq!(
            phase,
            [None, Some(Branch), Some(Through), Some(Last), Some(Off)]
        );
    }

    #[test]
    fn metric_counts_read_like_intl_compact() {
        assert_eq!(format_metric_count(950.0), "950");
        assert_eq!(format_metric_count(1000.0), "1K");
        assert_eq!(format_metric_count(12_345.0), "12.3K");
        assert_eq!(format_metric_count(1_250_000.0), "1.3M");
        assert_eq!(format_metric_count(-3.0), "0");
    }

    #[test]
    fn metrics_badge_text() {
        let metrics = json!({ "inputTokens": 1200, "outputTokens": 500, "cacheReadTokens": 90000, "cacheHitPercent": 98.4 });
        let (headline, detail) = turn_metrics_text(&metrics, Some(10_000)).unwrap();
        assert_eq!(headline, "Cache hit 98% · Output 50 tok/s");
        assert_eq!(detail, "1.2K input · 500 output · 90K cached");
        let (bare, _) = turn_metrics_text(&json!({ "inputTokens": 3 }), None).unwrap();
        assert_eq!(bare, "Turn tokens");
        assert!(turn_metrics_text(&json!({ "inputTokens": 0 }), None).is_none());
    }
    use serde_json::json;

    #[test]
    fn copy_text_of_a_turn_cut_since_it_was_drawn_is_empty() {
        let blocks = vec![block("user", "hi"), block("assistant", "hello")];
        assert_eq!(turn_copy_text(&blocks, 0..2), "hello");
        assert_eq!(turn_copy_text(&blocks, 1..5), "");
        assert!(!has_turn_copy_text(&blocks, 3..4));
    }

    fn block(role: &str, text: &str) -> Arc<Block> {
        Arc::new(Block::new(format!("{role}-{text}"), role, text))
    }

    fn tool(kind: &str, title: &str, status: &str) -> Arc<Block> {
        let mut b = Block::new(format!("tool-{title}-{kind}"), "tool", "");
        b.tool = Some(json!({"kind": kind, "title": title, "status": status}));
        Arc::new(b)
    }

    #[test]
    fn a_live_turn_keeps_its_subagents_out_of_the_fold() {
        let blocks = vec![
            block("user", "review"),
            tool("read", "a.rs", "completed"),
            tool("agent", "Correctness review", "in_progress"),
            tool("agent", "Style review", "in_progress"),
            block("assistant", "Waiting for the reviews."),
        ];
        let live = layout_turns(&blocks, true, false);
        assert_eq!(
            live[0].items,
            vec![
                Item::Block(0),
                Item::Activity(vec![1]),
                Item::Subagents(vec![2, 3]),
                Item::Block(4),
            ]
        );
        // Settled, they are work like any call; a failed one stays out.
        let mut settled = blocks.clone();
        Arc::make_mut(&mut settled[2]).tool.as_mut().unwrap()["status"] = json!("completed");
        Arc::make_mut(&mut settled[3]).tool.as_mut().unwrap()["status"] = json!("failed");
        let done = layout_turns(&settled, false, false);
        assert_eq!(
            done[0].items,
            vec![
                Item::Block(0),
                Item::Activity(vec![1, 2]),
                Item::Subagents(vec![3]),
                Item::Block(4),
            ]
        );
    }

    fn finished_user(text: &str) -> Arc<Block> {
        let mut b = Arc::unwrap_or_clone(block("user", text));
        b.started_at = Some(1_000);
        b.duration_ms = Some(64_000);
        Arc::new(b)
    }

    #[test]
    fn work_folds_behind_the_answer() {
        let blocks = vec![
            finished_user("fix it"),
            block("reasoning", "Looking"),
            tool("read", "src/a.rs", "completed"),
            tool("edit", "src/a.rs", "completed"),
            block("assistant", "Done."),
        ];
        let turns = layout_turns(&blocks, false, false);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].items.len(), 3);
        assert_eq!(turns[0].fold, Some((1, 1)));
        let rows = build_rows(&blocks, &turns, &HashSet::new(), false);
        assert_eq!(
            rows,
            vec![
                Row::Item { turn: 0, item: 0 },
                Row::FoldLine { turn: 0 },
                Row::Item { turn: 0, item: 2 },
                Row::Footer { turn: 0 },
            ]
        );
        let open: HashSet<String> = [blocks[0].id.clone()].into_iter().collect();
        let rows = build_rows(&blocks, &turns, &open, false);
        assert!(rows.contains(&Row::ActivityPhase {
            turn: 0,
            item: 1,
            phase: 0,
            folded: true,
            open: false,
            top_gap: false,
            last_in_fold: true,
        }));
    }

    #[test]
    fn live_work_stays_open_with_the_line_above_it() {
        let blocks = vec![
            block("user", "go"),
            tool("execute", "cargo test", "in_progress"),
        ];
        let turns = layout_turns(&blocks, true, false);
        assert!(turns[0].live && turns[0].fold.is_none());
        let rows = build_rows(&blocks, &turns, &HashSet::new(), true);
        assert_eq!(
            rows,
            vec![
                Row::Item { turn: 0, item: 0 },
                Row::FoldLine { turn: 0 },
                Row::ActivityStep {
                    turn: 0,
                    item: 1,
                    phase: 0,
                    step: 0,
                    folded: false,
                    lone: true,
                    top_gap: false,
                    last_in_fold: false,
                },
                Row::Trailer,
            ]
        );
        assert!(!turns[0].activity_done(1));
    }

    #[test]
    fn open_activity_phase_virtualizes_each_step_as_its_own_row() {
        let mut blocks = vec![block("user", "audit repo")];
        for i in 0..500 {
            let kind = if i % 3 == 0 { "read" } else { "execute" };
            blocks.push(tool(kind, &format!("cmd-{i}"), "completed"));
        }
        let turns = layout_turns(&blocks, true, false);
        assert_eq!(turns[0].phases[1].len(), 1);
        assert_eq!(turns[0].phases[1][0].steps.len(), 500);
        // Live phase opens by default when collapse_tool_groups is false:
        // 1 user + 1 fold line + 1 phase header + 500 step rows = 503 rows.
        let rows = build_rows_with(
            &blocks,
            &turns,
            &HashSet::new(),
            &HashMap::new(),
            false,
            |_| 1,
            false,
        );
        assert_eq!(rows.len(), 503);
        assert!(matches!(
            rows[2],
            Row::ActivityPhase {
                turn: 0,
                item: 1,
                phase: 0,
                open: true,
                ..
            }
        ));
        assert!(matches!(
            rows[3],
            Row::ActivityStep {
                turn: 0,
                item: 1,
                phase: 0,
                step: 0,
                lone: false,
                ..
            }
        ));
        assert!(matches!(
            rows[502],
            Row::ActivityStep {
                turn: 0,
                item: 1,
                phase: 0,
                step: 499,
                lone: false,
                ..
            }
        ));
        // Collapsing the phase drops all 500 step rows, keeping only the header.
        let closed_rows = build_rows_with(
            &blocks,
            &turns,
            &HashSet::new(),
            &HashMap::new(),
            true,
            |_| 1,
            false,
        );
        assert_eq!(closed_rows.len(), 3);
        // Reader anchored on step 250 stays on the phase header when collapsed.
        let src = row_source(&rows[253], &turns).unwrap();
        let (landed, kept) = reader_row(&src, &closed_rows, &turns).unwrap();
        assert!(!kept);
        assert_eq!(landed, 2);
    }

    #[test]
    fn settled_multi_block_prose_splits_into_virtual_rows() {
        let blocks = vec![finished_user("explain"), block("assistant", "a\n\nb\n\nc")];
        let turns = layout_turns(&blocks, false, false);
        let rows = build_rows_with(
            &blocks,
            &turns,
            &HashSet::new(),
            &HashMap::new(),
            false,
            |ix| if ix == 1 { 3 } else { 1 },
            false,
        );
        assert_eq!(
            rows,
            vec![
                Row::Item { turn: 0, item: 0 },
                Row::FoldLine { turn: 0 },
                Row::ProseBlock {
                    turn: 0,
                    item: 1,
                    block: 1,
                    part: 0,
                    folded: false,
                    last_part: false,
                    last_in_fold: false,
                },
                Row::ProseBlock {
                    turn: 0,
                    item: 1,
                    block: 1,
                    part: 1,
                    folded: false,
                    last_part: false,
                    last_in_fold: false,
                },
                Row::ProseBlock {
                    turn: 0,
                    item: 1,
                    block: 1,
                    part: 2,
                    folded: false,
                    last_part: true,
                    last_in_fold: false,
                },
                Row::Footer { turn: 0 },
            ]
        );
        // Reader anchored on part 1 stays on part 1 across relayouts.
        let src = row_source(&rows[3], &turns).unwrap();
        assert_eq!(reader_row(&src, &rows, &turns), Some((3, true)));
    }

    #[test]
    fn summaries_follow_monocode_wording() {
        let blocks = vec![
            tool("read", "src/a.rs", "completed"),
            tool("read", "src/b.rs", "completed"),
            tool("execute", "ls", "completed"),
            tool("execute", "pwd", "in_progress"),
            tool("edit", "src/a.rs", "completed"),
        ];
        let steps: Vec<usize> = (0..blocks.len()).collect();
        assert_eq!(
            work_summary(&blocks, &steps, false),
            "Read 2 files · Ran 2 commands · Edited a.rs"
        );
        assert_eq!(
            work_summary(&blocks, &steps[..4], true),
            "Read 2 files · Running 2 commands"
        );
        assert_eq!(work_summary(&blocks, &[], false), "Thought");
    }

    #[test]
    fn durations_read_like_monocode() {
        assert_eq!(format_elapsed(400), "1s");
        assert_eq!(format_elapsed(64_000), "1m 4s");
        assert_eq!(format_elapsed(180_000), "3m");
        assert_eq!(
            working_duration(Some(12_000), Some("Opus"), false),
            "Opus working for 12s"
        );
        assert_eq!(
            working_duration(Some(64_000), None, true),
            "Worked for 1m 4s"
        );
        assert_eq!(working_duration(None, Some("Opus"), false), "Opus working…");
    }

    #[test]
    fn live_task_completion_invalidates_rows_without_prose() {
        let check = |state| tool("other", "Manage task: status", state);
        let mut blocks = [check("completed"), check("in_progress")];
        let key =
            |blocks: &[Arc<Block>]| LayoutKey::new(blocks, true, false, &HashSet::new(), false);
        let pending = key(&blocks);
        blocks[1] = check("completed");
        assert_ne!(pending, key(&blocks));
        let turns = layout_turns(&blocks, true, false);
        let rows = build_rows(&blocks, &turns, &HashSet::new(), false);
        assert!(
            rows.iter()
                .any(|r| matches!(r, Row::ActivityStep { lone: true, .. }))
        );
        let done = key(&blocks);
        blocks[1] = tool("other", "Manage task: kill", "completed");
        assert_ne!(done, key(&blocks));
    }

    #[test]
    fn task_counts_follow_the_group_and_skip_only_blank_prose() {
        let check = || tool("other", "Manage task: list", "completed");
        let blocks = [
            check(),
            check(),
            block("assistant", " "),
            block("reasoning", " "),
            check(),
        ];
        let phases = build_phases(&blocks, &[1, 4]);
        let steps = &phases[0].steps;
        assert_eq!(steps.len(), 1);
        assert_eq!(
            steps[0].task_run_label(&blocks).as_deref(),
            Some("Listed background tasks ×2")
        );
        assert!(!phases[0].contains(0));
        assert_eq!(build_phases(&blocks, &[0, 4])[0].steps.len(), 2);
    }

    #[test]
    fn repeated_task_checks_keep_one_step_per_run_and_preserve_errors() {
        let mut blocks: Vec<_> = (0..55)
            .map(|_| tool("other", "Run manage_task", "completed"))
            .collect();
        blocks.extend([
            tool("other", "Run manage_task", "failed"),
            tool("other", "Manage task: status", "completed"),
            tool("other", "Manage task: status", "completed"),
            tool("other", "Manage task: kill", "completed"),
            tool("other", "Run manage_task", "completed"),
            tool("other", "Run manage_task", "in_progress"),
        ]);
        let phases = build_phases(&blocks, &(0..blocks.len()).collect::<Vec<_>>());
        let steps = &phases[0].steps;
        assert_eq!(
            steps.iter().map(|s| s.block).collect::<Vec<_>>(),
            [54, 55, 57, 58, 59, 60]
        );
        assert_eq!(
            steps[0].task_run_label(&blocks).unwrap(),
            "Managed background tasks ×55"
        );
        assert_eq!(
            steps[2].task_run_label(&blocks).unwrap(),
            "Checked task status ×2"
        );
        assert_eq!(steps[3].task_run_label(&blocks), None);
    }

    #[test]
    fn phases_take_the_agents_words_as_titles() {
        let blocks = vec![
            block("reasoning", "hmm"),
            block("assistant", "Let me check the tests"),
            tool("execute", "cargo test", "completed"),
        ];
        let phases = build_phases(&blocks, &[0, 1, 2]);
        assert_eq!(phases.len(), 1);
        assert_eq!(phases[0].headline, Some(1));
        assert_eq!(phases[0].kind, WorkKind::Run);
        assert_eq!(
            phase_title(&blocks, &phases[0], false),
            "Let me check the tests"
        );
        assert_eq!(
            prose_summary("```\ncode\n```\n# Title\nmore\n\nnext"),
            "Title more"
        );
    }

    fn layout(blocks: &[Arc<Block>], open: &HashSet<String>) -> (Vec<TurnLayout>, Vec<Row>) {
        let turns = layout_turns(blocks, false, false);
        let rows = build_rows(blocks, &turns, open, false);
        (turns, rows)
    }

    fn key(blocks: &[Arc<Block>]) -> LayoutKey {
        LayoutKey::new(blocks, false, false, &HashSet::new(), false)
    }

    #[test]
    fn unfolded_work_stays_inline_under_its_line() {
        let mut blocks = vec![
            finished_user("go"),
            block("assistant", "Let me look."),
            tool("execute", "ls", "completed"),
            block("assistant", "Done."),
        ];
        Arc::make_mut(&mut blocks[0]).duration_ms = Some(5);
        let open = HashSet::new();
        let folded = layout_turns(&blocks, false, false);
        assert!(folded[0].fold.is_some());
        let folded_rows = build_rows(&blocks, &folded, &open, false);

        let mut turns = folded.clone();
        unfold(&mut turns);
        assert!(turns[0].fold.is_none());
        let rows = build_rows(&blocks, &turns, &open, false);
        // The work is drawn, not hidden behind the line, which stays.
        assert!(rows.len() > folded_rows.len());
        assert!(rows.contains(&Row::FoldLine { turn: 0 }));
        assert!(!rows.iter().any(|r| matches!(r, Row::FoldItem { .. })));

        let key = LayoutKey::new(&blocks, false, false, &open, false);
        assert_ne!(key.unfolded(true), key);
    }

    #[test]
    fn the_reader_stays_in_their_turn_when_their_row_folds_away() {
        // Live: the turn's commentary and tool calls are rows of their own.
        let live = vec![
            finished_user("first"),
            block("assistant", "First answer."),
            block("user", "second"),
            block("assistant", "Let me look."),
            tool("execute", "ls", "completed"),
        ];
        let open = HashSet::new();
        let live_turns = layout_turns(&live, true, false);
        let live_rows = build_rows(&live, &live_turns, &open, false);
        let reading = live_rows
            .iter()
            .position(|row| {
                row_source(row, &live_turns)
                    .is_some_and(|s| s.turn == 1 && s.kind == RowKind::Content && s.at == 3)
            })
            .expect("the commentary has a row while the turn runs");
        let source = row_source(&live_rows[reading], &live_turns).unwrap();

        // Settled: both fold into the work line above the answer.
        let mut settled = live.clone();
        Arc::make_mut(&mut settled[2]).duration_ms = Some(5);
        settled.push(block("assistant", "Second answer."));
        let turns = layout_turns(&settled, false, false);
        let rows = build_rows(&settled, &turns, &open, false);
        let (ix, kept) = reader_row(&source, &rows, &turns).expect("the turn is still there");
        assert!(!kept);
        let landed = row_source(&rows[ix], &turns).unwrap();
        assert_eq!(landed.turn, 1, "not the previous turn's reply");
        assert!(
            landed.at <= 3,
            "on what stands at or above the row, not the answer: {landed:?}"
        );
    }

    #[test]
    fn the_reader_keeps_a_row_still_there() {
        let blocks = vec![
            finished_user("a"),
            block("assistant", "One."),
            finished_user("b"),
            block("assistant", "Two."),
        ];
        let open = HashSet::new();
        let (turns, rows) = layout(&blocks, &open);
        let source = row_source(rows.last().unwrap(), &turns).unwrap();
        assert_eq!(
            reader_row(&source, &rows, &turns),
            Some((rows.len() - 1, true))
        );
    }

    #[test]
    fn a_gone_turn_leaves_the_reader_to_the_list() {
        let blocks = vec![finished_user("a"), block("assistant", "One.")];
        let open = HashSet::new();
        let (turns, rows) = layout(&blocks, &open);
        let source = RowSource {
            turn: 9,
            at: 0,
            sub: 0,
            kind: RowKind::Content,
        };
        assert_eq!(reader_row(&source, &rows, &turns), None);
        assert_eq!(row_source(&Row::Spacer, &turns), None);
    }

    #[test]
    fn layout_key_ignores_streamed_text() {
        let before = vec![finished_user("a"), block("assistant", "hi")];
        let mut after = before.clone();
        Arc::make_mut(&mut after[1]).text = Some("hi there".into());
        assert_eq!(key(&before), key(&after));
        let open = HashSet::new();
        assert_eq!(layout(&before, &open), layout(&after, &open));
    }

    #[test]
    fn layout_key_ignores_tool_status() {
        let before = vec![finished_user("a"), tool("execute", "ls", "pending")];
        let after = vec![finished_user("a"), tool("execute", "ls", "completed")];
        assert_eq!(key(&before), key(&after));
        let open = HashSet::new();
        assert_eq!(layout(&before, &open).1, layout(&after, &open).1);
    }

    #[test]
    fn layout_key_sees_shape_changes() {
        let base = vec![
            block("user", "a"),
            block("assistant", ""),
            block("system", "s"),
        ];
        let none = HashSet::new();
        let was = key(&base);

        let mut pushed = base.clone();
        pushed.push(block("assistant", "more"));
        assert_ne!(key(&pushed), was);

        let mut written = base.clone();
        Arc::make_mut(&mut written[1]).text = Some("x".into());
        assert_ne!(key(&written), was);

        let mut finished = base.clone();
        Arc::make_mut(&mut finished[0]).duration_ms = Some(5);
        assert_ne!(key(&finished), was);

        let mut noticed = base.clone();
        Arc::make_mut(&mut noticed[2])
            .extra
            .insert("notice".into(), json!("error"));
        assert_ne!(key(&noticed), was);

        let open = HashSet::from([base[0].id.clone()]);
        assert_ne!(LayoutKey::new(&base, false, false, &open, false), was);
        assert_ne!(LayoutKey::new(&base, true, false, &none, false), was);
        assert_ne!(LayoutKey::new(&base, false, true, &none, false), was);
    }

    #[test]
    fn layout_key_sees_acp_tool_kind_updates() {
        let before = vec![block("user", "edit"), tool("other", "apply", "in_progress")];
        let after = vec![block("user", "edit"), tool("edit", "apply", "in_progress")];
        assert_ne!(
            LayoutKey::new(&before, true, false, &HashSet::new(), false),
            LayoutKey::new(&after, true, false, &HashSet::new(), false),
        );
        let turns_before = layout_turns(&before, true, false);
        let turns_after = layout_turns(&after, true, false);
        assert_eq!(turns_before[0].phases[1][0].kind, WorkKind::Other);
        assert_eq!(turns_after[0].phases[1][0].kind, WorkKind::Edit);
    }

    #[test]
    fn equal_keys_mean_equal_layouts() {
        let open = HashSet::new();
        let pairs = [
            (
                vec![finished_user("a"), block("assistant", "hi")],
                vec![finished_user("a"), block("assistant", "hi there")],
            ),
            (
                vec![
                    finished_user("a"),
                    tool("execute", "ls", "pending"),
                    block("assistant", "ok"),
                ],
                vec![
                    finished_user("a"),
                    tool("execute", "ls", "completed"),
                    block("assistant", "ok"),
                ],
            ),
        ];
        for (a, b) in pairs {
            assert_eq!(key(&a), key(&b));
            assert_eq!(layout(&a, &open), layout(&b, &open));
        }
    }

    #[test]
    fn a_bots_reaction_moves_onto_the_message_it_answers() {
        let mut thanks = finished_user("thanks");
        Arc::make_mut(&mut thanks).started_at = None;
        let blocks = vec![
            thanks,
            tool("read", "a.rs", "completed"),
            block("assistant", "<reaction>👍</reaction>"),
        ];
        let turns = layout_turns(&blocks, false, true);
        assert_eq!(turns[0].reaction.as_deref(), Some("👍"));
        assert_eq!(turns[0].items, vec![Item::Block(0)]);
        // Nothing but the message is left: no line, no footer.
        let rows = build_rows(&blocks, &turns, &HashSet::new(), false);
        assert_eq!(rows, vec![Row::Item { turn: 0, item: 0 }]);
        // Another thread keeps the reply as it was.
        let plain = layout_turns(&blocks, false, false);
        assert_eq!(plain[0].reaction, None);
        assert_eq!(plain[0].items.len(), 3);
    }

    #[test]
    fn a_bots_turn_is_signed_before_its_reply() {
        let blocks = vec![finished_user("hi"), block("assistant", "Hello")];
        let turns = layout_turns(&blocks, false, true);
        let rows = build_rows(&blocks, &turns, &HashSet::new(), false);
        assert_eq!(
            rows[..2],
            [Row::Day { turn: 0 }, Row::Item { turn: 0, item: 0 }]
        );
        assert_eq!(rows[2], Row::FoldLine { turn: 0 });
        assert_eq!(rows[3], Row::Item { turn: 0, item: 1 });
        // A notice before the reply comes after the pill too.
        let mut stopped = block("system", "Retrying.");
        Arc::make_mut(&mut stopped)
            .extra
            .insert("notice".into(), json!("error"));
        let blocks = vec![finished_user("hi"), stopped, block("assistant", "Hello")];
        let turns = layout_turns(&blocks, false, true);
        let rows = build_rows(&blocks, &turns, &HashSet::new(), false);
        assert_eq!(rows[2], Row::FoldLine { turn: 0 });
        let plain = layout_turns(&blocks, false, false);
        let rows = build_rows(&blocks, &plain, &HashSet::new(), false);
        assert_eq!(rows[1], Row::Item { turn: 0, item: 1 });
    }

    #[test]
    fn a_bot_stamps_only_the_turns_that_open_a_stretch() {
        let at = |text: &str, ms: i64| {
            let mut user = finished_user(text);
            Arc::make_mut(&mut user).started_at = Some(ms);
            user
        };
        let noon = 1_760_443_200_000;
        let blocks = vec![
            at("a", noon),
            block("assistant", "A"),
            at("b", noon + 60_000),
            block("assistant", "B"),
            at("c", noon + 2 * super::super::bot::STRETCH_GAP_MS),
        ];
        let stamps: Vec<Option<i64>> = layout_turns(&blocks, false, true)
            .iter()
            .map(|turn| turn.stamp)
            .collect();
        assert_eq!(
            stamps,
            [
                Some(noon),
                None,
                Some(noon + 2 * super::super::bot::STRETCH_GAP_MS)
            ]
        );
        assert!(
            layout_turns(&blocks, false, false)
                .iter()
                .all(|t| t.stamp.is_none())
        );
    }

    #[test]
    fn a_reaction_landing_changes_a_bots_layout_key() {
        let mut blocks = vec![finished_user("thanks"), block("assistant", "<reaction>👍")];
        let none = HashSet::new();
        let was = LayoutKey::new(&blocks, false, false, &none, true);
        Arc::make_mut(&mut blocks[1]).text = Some("<reaction>👍</reaction>".into());
        assert_ne!(LayoutKey::new(&blocks, false, false, &none, true), was);
        assert_ne!(
            LayoutKey::new(&blocks, false, false, &none, false),
            LayoutKey::new(&blocks, false, false, &none, true)
        );
    }

    #[test]
    fn open_subagent_state_change_updates_layout_key() {
        let mut agent = Arc::new(Block {
            id: "agent-1".into(),
            role: "tool".into(),
            text: Some("Researcher".into()),
            turn_model: None,
            tool: Some(json!({
                "kind": "agent",
                "status": "running",
                "steps": [{"id": "s1", "kind": "read", "text": "Read foo", "detail": ""}]
            })),
            second_opinion: None,
            extra: Default::default(),
            started_at: None,
            duration_ms: None,
        });
        let blocks_running = vec![finished_user("go"), agent.clone()];
        Arc::make_mut(&mut agent).tool = Some(json!({
            "kind": "agent",
            "status": "completed",
            "steps": [{"id": "s1", "kind": "read", "text": "Read foo", "detail": ""}]
        }));
        let blocks_done = vec![finished_user("go"), agent];

        let open = HashMap::from([("agent-1".to_string(), true)]);
        let none = HashSet::new();
        let key_running = LayoutKey::new(&blocks_running, true, false, &none, false)
            .subagents(&blocks_running, &open);
        let key_done =
            LayoutKey::new(&blocks_done, true, false, &none, false).subagents(&blocks_done, &open);
        assert_ne!(key_running, key_done);
    }
}
