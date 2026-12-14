//! Active thread: header, a virtualized transcript and the composer.
//!
//! Only visible rows are laid out (`gpui::list`), and only the streaming tail
//! is re-measured, so a long thread stays cheap while tokens arrive.

pub(crate) mod activity;
pub mod blocks;
pub mod bot;
mod bot_activity;
mod edit_patch;
pub mod find;
pub mod git_actions;
pub mod markdown;
mod outline;
pub mod outline_model;
mod provider_switch;
mod rail;
mod review_card;
mod room;
pub mod selection;
mod selection_ui;
mod subagents;
mod task_list;
pub mod turns;
mod user_link;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::theme::{ActiveTheme, ControlSize};
use gpui::{
    AnyElement, Context, FollowMode, IntoElement, ListAlignment, ListOffset, ListState,
    ParentElement, Pixels, SharedString, Styled, Window, canvas, div, prelude::*,
};

use crate::app::BenCodeApp;
use crate::db::{Block, SessionRow};
use crate::ui::motion::cubic_bezier;
use crate::ui::scale::px;
use crate::ui::tokens::{Ink, Text, Tone as _};
use blocks::MESSAGE_MAX_WIDTH;
use turns::{Row, TurnLayout};

/// Rows near the end that may still change height while an agent runs.
const LIVE_TAIL_ROWS: usize = 3;
const LIST_OVERDRAW: f32 = 200.0;
/// Only split long prose blocks synchronously in the most recent turns when
/// opening a thread; older turns pre-parse on a background thread.
const EAGER_SPLIT_TAIL_TURNS: usize = 4;
/// The spacer under a sent prompt before the list has ever been laid out.
const UNMEASURED_GAP: f32 = 2000.0;

/// MonoCode `riseIntoAnchor`: a sent prompt fades in while it slides from
/// the upper viewport to its row, then the rest of its turn fades up.
const PROMPT_RISE: Duration = Duration::from_millis(560);
const PROMPT_FADE: Duration = Duration::from_millis(480);
const PROMPT_REVEAL: Duration = Duration::from_millis(320);
/// Where the prompt starts, as a fraction of the viewport from the top.
const PROMPT_RISE_FROM: f32 = 0.3;
const PROMPT_REVEAL_LIFT: f32 = 10.0;
/// Fallback slide distance when the viewport hasn't been measured yet (~30% of a typical viewport).
const PROMPT_FALLBACK_RISE: f32 = 160.0;

/// The heights of the last turn's rows as they were last painted, by row
/// rather than by index: opening or closing a fold shifts the indices, and
/// the spacer must be sized for the new rows in the same frame.
type RowHeights = Rc<RefCell<HashMap<Row, Pixels>>>;

/// What is needed to size the spacer that stretches the last turn to the
/// viewport (MonoCode `.transcript-turn-anchor`).
#[derive(Clone)]
struct AnchorProbe {
    list: ListState,
    heights: RowHeights,
    /// The turn's rows, without the spacer after them.
    turn: Range<usize>,
    /// Shared slice of the turn's rows, rebuilt only when `anchor_rows` changes.
    rows: Rc<[Row]>,
    /// Where the measured viewport height is kept for the rows (see
    /// `TranscriptView::last_viewport_height`).
    last_viewport_height: Rc<Cell<Pixels>>,
}

impl AnchorProbe {
    /// The room the turn leaves in the viewport. Rows never painted count
    /// as nothing: they lie past a viewport the painted ones already fill.
    fn gap(&self) -> Pixels {
        let viewport = self.list.viewport_bounds().size.height;
        if viewport <= px(0.0) {
            return px(UNMEASURED_GAP);
        }
        self.last_viewport_height.set(viewport);
        let heights = self.heights.borrow();
        let mut turn = px(0.0);
        for row in self.rows.iter() {
            if let Some(&h) = heights.get(row) {
                turn += h;
                if turn >= viewport {
                    return px(0.0);
                }
            }
        }
        (viewport - turn).max(px(0.0))
    }
}

/// Settled prose messages at least this long are parsed once and split into
/// per-block list rows so scrolling across huge replies only lays out and
/// paints the visible markdown blocks.
const SPLIT_MARKDOWN_MIN_BYTES: usize = 1024;

struct CachedMarkdown {
    text: String,
    parsed: Arc<markdown::ParsedMarkdown>,
}

struct CachedSubagent {
    fingerprint: u64,
    raw_len: usize,
    steps_rev: Option<u64>,
    active: bool,
    failed: bool,
    state: turns::ToolState,
    steps: Vec<Arc<Block>>,
    phases: Vec<turns::Phase>,
    report: Option<String>,
}

fn prose_parts_or_defer(
    block: &Block,
    turn_ix: usize,
    turns_len: usize,
    can_defer_md: bool,
    cache: &mut HashMap<String, CachedMarkdown>,
    pending_set: &mut HashSet<String>,
    pending_md: &mut Vec<(String, String)>,
) -> usize {
    let text = turns::text(block);
    if text.len() < SPLIT_MARKDOWN_MIN_BYTES || crate::bots::bot_reaction(text).is_some() {
        return 1;
    }
    if let Some(entry) = cache.get(&block.id)
        && entry.text == text
    {
        pending_set.remove(&block.id);
        return entry.parsed.blocks.len().max(1);
    }
    if can_defer_md && turn_ix + EAGER_SPLIT_TAIL_TURNS < turns_len {
        if pending_set.insert(block.id.clone()) {
            pending_md.push((block.id.clone(), text.to_string()));
        }
        return 1;
    }
    let parsed = Arc::new(markdown::ParsedMarkdown::parse(text));
    let parts = parsed.blocks.len().max(1);
    pending_set.remove(&block.id);
    cache.insert(
        block.id.clone(),
        CachedMarkdown {
            text: text.to_string(),
            parsed,
        },
    );
    parts
}

fn apply_background_markdown_batch(
    markdown_cache: &mut HashMap<String, CachedMarkdown>,
    pending_markdown: &mut HashSet<String>,
    markdown_rev: &mut u64,
    parsed_items: Vec<(String, String, Arc<markdown::ParsedMarkdown>)>,
) -> bool {
    let mut needs_relayout = false;
    for (id, text, parsed) in parsed_items {
        pending_markdown.remove(&id);
        if markdown_cache
            .get(&id)
            .is_none_or(|entry| entry.text != text)
        {
            markdown_cache.insert(id, CachedMarkdown { text, parsed });
        }
        needs_relayout = true;
    }
    if needs_relayout {
        *markdown_rev = markdown_rev.wrapping_add(1);
    }
    needs_relayout
}

/// Scroll and measurement state for the transcript list.
pub struct TranscriptView {
    pub list: ListState,
    pub session_id: Option<String>,
    /// The thread laid out as turns, and the list rows drawn from them.
    pub turns: Vec<TurnLayout>,
    pub rows: Vec<Row>,
    /// Pre-computed rail connectors for each row in `rows` (O(1) lookup at render).
    rails: Vec<turns::RowRails>,
    /// Pre-parsed markdown blocks for long settled prose messages, by block id.
    markdown_cache: HashMap<String, CachedMarkdown>,
    markdown_rev: u64,
    pending_markdown: HashSet<String>,
    /// Pre-computed phases and step blocks for currently open subagent runs.
    subagent_cache: HashMap<String, CachedSubagent>,
    /// The thread's shape the rows were built for.
    pub layout_key: Option<turns::LayoutKey>,
    /// The block of the current find match, worked out once per frame
    /// rather than per row (each lookup scans the whole thread).
    pub find_block: Option<usize>,
    /// The specific markdown part inside `find_block` holding the match when
    /// that reply was split into `Row::ProseBlock`s.
    pub find_part: Option<usize>,
    /// How many blocks match the find query, counted with `find_block`.
    pub find_count: usize,
    /// Whether the last sync saw the agent running, so the tail is measured
    /// once more when the turn settles (its text stops revealing).
    live: bool,
    /// The last turn's user block, to notice a send.
    prompt: Option<String>,
    /// Whether the last turn is stretched to the viewport so its prompt
    /// sits at the top. Set by a send and kept until the thread is closed,
    /// like MonoCode's `anchorTurn`.
    anchored: bool,
    /// The last turn's rows while it is stretched; the spacer comes next.
    anchor_rows: Option<Range<usize>>,
    /// Cached slice of `rows[anchor_rows]` so scroll frames clone an `Rc`
    /// instead of a `Vec<Row>`.
    anchor_snapshot: Option<Rc<[Row]>>,
    /// The spacer's height.
    gap: Pixels,
    /// Whether the spacer fills the viewport this frame. `gap` comes from
    /// the last paint, so a row that shrinks (a phase or message closed)
    /// would leave the rows short of the viewport, and the list would pull
    /// the turn above into view for a frame. While `hold` lays the list out
    /// from the prompt, the extra room only overflows below the fold.
    slack: bool,
    /// `TranscriptUiState::reflow` as of the last sync.
    reflow: u64,
    /// Whether the scroll top is held on the prompt. The spacer is sized
    /// from the last paint, so while the turn is shorter than the viewport
    /// the list is laid out from the prompt down: a stale spacer then only
    /// overflows below the fold instead of pushing the prompt off the top.
    hold: bool,
    heights: RowHeights,
    /// When the last prompt was sent, while it rises into place.
    rise: Option<Instant>,
    /// The session review card as last measured (`SessionReview::stamp`).
    review_stamp: u64,
    /// The viewport height as last measured by `AnchorProbe::gap`. Rows must
    /// read this rather than `list.viewport_bounds()`: the list holds its
    /// state mutably borrowed while it lays them out, so reading it there
    /// panics.
    last_viewport_height: Rc<Cell<Pixels>>,
    /// The prompt outline at the right edge (`outline.rs`).
    pub outline: outline::OutlineState,
}

/// MonoCode `NEAR_END_PX`.
const NEAR_END: f32 = 16.0;

impl Default for TranscriptView {
    fn default() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Bottom, px(LIST_OVERDRAW)),
            session_id: None,
            turns: Vec::new(),
            rows: Vec::new(),
            rails: Vec::new(),
            markdown_cache: HashMap::new(),
            markdown_rev: 0,
            pending_markdown: HashSet::new(),
            subagent_cache: HashMap::new(),
            layout_key: None,
            find_block: None,
            find_part: None,
            find_count: 0,
            live: false,
            prompt: None,
            anchored: false,
            anchor_rows: None,
            anchor_snapshot: None,
            gap: px(0.0),
            slack: false,
            reflow: 0,
            hold: false,
            heights: RowHeights::default(),
            rise: None,
            review_stamp: 0,
            last_viewport_height: Rc::new(Cell::new(px(0.0))),
            outline: Default::default(),
        }
    }
}

impl TranscriptView {
    pub(super) fn parsed_markdown(&self, block_id: &str) -> Option<Arc<markdown::ParsedMarkdown>> {
        self.parsed_markdown_ref(block_id).cloned()
    }

    pub(super) fn parsed_markdown_ref(
        &self,
        block_id: &str,
    ) -> Option<&Arc<markdown::ParsedMarkdown>> {
        self.markdown_cache.get(block_id).map(|entry| &entry.parsed)
    }

    fn anchor_probe(&self) -> Option<AnchorProbe> {
        let turn = self.anchor_rows.clone()?;
        let rows = self.anchor_snapshot.clone()?;
        Some(AnchorProbe {
            list: self.list.clone(),
            heights: self.heights.clone(),
            rows,
            turn,
            last_viewport_height: self.last_viewport_height.clone(),
        })
    }

    /// MonoCode's `distanceToEnd <= NEAR_END_PX`: the list follows its tail,
    /// holds the sent prompt, or its last row ends within 16px of the bottom.
    pub fn near_end(&self) -> bool {
        if self.list.is_following_tail() || self.hold {
            return true;
        }
        let Some(last) = self.rows.len().checked_sub(1) else {
            return true;
        };
        self.list
            .bounds_for_item(last)
            .is_some_and(|b| b.bottom() <= self.list.viewport_bounds().bottom() + px(NEAR_END))
    }

    /// Sizes the spacer and keeps the prompt at the top of the viewport
    /// until its turn outgrows it; from then on the list follows the tail,
    /// as MonoCode pins the stretched turn to the bottom.
    fn anchor_turn(&mut self, sent: bool) {
        let Some(probe) = self.anchor_probe() else {
            self.hold = false;
            return;
        };
        let spacer = probe.turn.end;
        if sent {
            self.heights.borrow_mut().clear();
        }
        let gap = probe.gap();
        let top = self.list.logical_scroll_top();
        let at_prompt = top.item_ix == probe.turn.start && top.offset_in_item == px(0.0);
        let at_end = self.list.is_following_tail() || top.item_ix > spacer;
        if gap == px(0.0) {
            if self.hold && (at_prompt || at_end) {
                self.list.set_follow_mode(FollowMode::Tail);
            }
            self.hold = false;
        } else {
            // A reader who scrolled away is left alone until they return.
            self.hold = sent || at_end || (self.hold && at_prompt);
            if self.hold {
                self.list.scroll_to(ListOffset {
                    item_ix: probe.turn.start,
                    offset_in_item: px(0.0),
                });
            }
        }
        if gap != self.gap {
            self.gap = gap;
            self.list.remeasure_items(spacer..spacer + 1);
        }
    }

    fn spacer_height(&self) -> Pixels {
        if self.slack {
            self.gap.max(self.last_viewport_height.get())
        } else {
            self.gap
        }
    }

    /// How far below its place row `ix` is drawn and how opaque, while the
    /// sent prompt rises.
    fn rise_motion(&self, ix: usize) -> Option<(Pixels, f32)> {
        let turn = self
            .anchor_rows
            .as_ref()
            .filter(|turn| turn.contains(&ix))?;
        let elapsed = self.rise?.elapsed();
        let progress = |of: Duration| (elapsed.as_secs_f32() / of.as_secs_f32()).min(1.0);
        if ix == turn.start {
            let vh = self.last_viewport_height.get();
            let from = if vh > px(0.0) {
                vh * PROMPT_RISE_FROM
            } else {
                px(PROMPT_FALLBACK_RISE)
            };
            let rise = cubic_bezier(0.22, 1.0, 0.36, 1.0)(progress(PROMPT_RISE));
            // The fade gets its own gentler curve (CSS `ease-out`).
            let fade = cubic_bezier(0.0, 0.0, 0.58, 1.0)(progress(PROMPT_FADE));
            return Some((from * (1.0 - rise), fade));
        }
        // The rest of the turn waits until the prompt lands.
        let Some(landed) = elapsed.checked_sub(PROMPT_RISE) else {
            return Some((px(0.0), 0.0));
        };
        let reveal = cubic_bezier(0.22, 1.0, 0.36, 1.0)(
            (landed.as_secs_f32() / PROMPT_REVEAL.as_secs_f32()).min(1.0),
        );
        Some((px(PROMPT_REVEAL_LIFT) * (1.0 - reveal), reveal))
    }

    /// Asks for another frame when this one's paint changed what the
    /// spacer should be; it goes after the list so the rows are measured.
    pub fn anchor_check(&self) -> Option<impl IntoElement + use<>> {
        let probe = self.anchor_probe()?;
        let (gap, hold, slack) = (self.gap, self.hold, self.slack);
        Some(
            canvas(
                move |_, window, _| {
                    let next = probe.gap();
                    if slack || (next - gap).abs() > px(0.5) || (hold && next == px(0.0)) {
                        window.request_animation_frame();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0(),
        )
    }
}

/// Start index of the last turn's rows (`last`), scanning backwards past
/// trailing `Row::Trailer` / `Row::Spacer` entries.
fn last_turn_start(rows: &[Row], last: usize) -> Option<usize> {
    let mut i = rows.len();
    while i > 0 && row_turn(&rows[i - 1]).is_none() {
        i -= 1;
    }
    let end = i;
    while i > 0 && row_turn(&rows[i - 1]) == Some(last) {
        i -= 1;
    }
    (i < end).then_some(i)
}

/// The turn a row belongs to; the trailer and spacer follow the last one.
pub(super) fn row_turn(row: &Row) -> Option<usize> {
    match row {
        Row::Day { turn }
        | Row::Item { turn, .. }
        | Row::FoldLine { turn }
        | Row::FoldItem { turn, .. }
        | Row::ActivityPhase { turn, .. }
        | Row::ActivityStep { turn, .. }
        | Row::ProseBlock { turn, .. }
        | Row::Subagent { turn, .. }
        | Row::SubagentPhase { turn, .. }
        | Row::SubagentStep { turn, .. }
        | Row::SubagentReport { turn, .. }
        | Row::Artifacts { turn }
        | Row::Footer { turn } => Some(*turn),
        Row::Trailer | Row::Spacer => None,
    }
}

/// What the transcript remembers the user opened (MonoCode keeps these in
/// component state): folds, phases, failed tool output, long patches and
/// messages.
#[derive(Default)]
pub struct TranscriptUiState {
    pub open_folds: HashSet<String>,
    pub phase_open: HashMap<String, bool>,
    /// Bumped whenever `phase_open` changes so `LayoutKey` notices phase
    /// expand/collapse in O(1) without hashing `phase_open` per block.
    pub phase_rev: u64,
    pub open_tool_errors: HashSet<String>,
    /// Edits whose whole patch the reader opened, by block id.
    pub open_patches: HashSet<String>,
    /// Subagent rows the reader opened or closed, by block id; a failed
    /// run opens itself until then.
    pub subagent_open: HashMap<String, bool>,
    pub expanded_messages: HashSet<String>,
    /// Bumped by a toggle that changes a row's height but not the rows
    /// (phases, thoughts, tool errors, long messages), so the transcript
    /// can make room for the row to shrink (`TranscriptView::slack`).
    pub reflow: u64,
    /// Copy buttons showing their check.
    pub copied: HashSet<String>,
}

impl TranscriptUiState {
    pub fn set_phase_open(&mut self, id: String, open: bool) {
        self.phase_open.insert(id, open);
        self.phase_rev += 1;
        self.reflow += 1;
    }

    pub fn open_phases(&mut self, ids: impl IntoIterator<Item = String>) {
        let mut changed = false;
        for id in ids {
            if self.phase_open.insert(id, true) != Some(true) {
                changed = true;
            }
        }
        if changed {
            self.phase_rev += 1;
            self.reflow += 1;
        }
    }
}

/// The fold line's clock ticks once a second while an agent runs.
const CLOCK_TICK: std::time::Duration = std::time::Duration::from_secs(1);

/// What one tick of `start_clock` does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClockStep {
    /// Whether to notify `MarkLayer` on this tick.
    step_marks: bool,
    /// How long to sleep before the next tick.
    wait: std::time::Duration,
    /// Whether a newly drawn `Pace::Busy` mark should wake the sleep early.
    arm_busy_wake: bool,
}

fn clock_step(
    running: bool,
    watched: bool,
    busy_marks: bool,
    still: bool,
    idle: Option<std::time::Duration>,
    woken_by_busy: bool,
    until_frame: std::time::Duration,
) -> ClockStep {
    let active_busy = !still && busy_marks;
    let idle = (!running && !still).then_some(idle).flatten();
    let step_marks = !woken_by_busy && (running || active_busy || idle.is_some());
    let wait = if running {
        if watched {
            crate::ui::spinner::WATCHED_FRAME
        } else {
            until_frame
        }
    } else if active_busy {
        idle.map_or(until_frame, |next| until_frame.min(next))
    } else if let Some(next) = idle {
        next.min(CLOCK_TICK)
    } else {
        CLOCK_TICK
    };
    let arm_busy_wake = !running && !active_busy && !still && wait > crate::ui::spinner::FRAME;
    ClockStep {
        step_marks,
        wait,
        arm_busy_wake,
    }
}

impl BenCodeApp {
    /// Steps the busy marks (`ui/spinner.rs`) while any agent runs or any
    /// drawn region holds a `Pace::Busy` mark (such as a pull request's
    /// running checks in the Inbox): a step on every spinner frame (80ms),
    /// and smoothly (`WATCHED_FRAME`) while a running thread is in view. A
    /// step redraws the mark layer (`ui/marks.rs`) and the floating chat,
    /// never a region; the regions that show a run's time redraw once a
    /// second. Usage-limit countdowns tick once a second.
    pub fn start_clock(&mut self, cx: &mut Context<Self>) {
        crate::ui::marks::arm_busy_wake(true);
        cx.spawn(async move |this, cx| {
            let mut wait = CLOCK_TICK;
            let mut arm_wake = true;
            let mut last_second = Instant::now();
            loop {
                let woken_by_busy = if arm_wake {
                    tokio::select! {
                        _ = cx.background_executor().timer(wait) => false,
                        _ = crate::ui::marks::wait_for_busy() => true,
                    }
                } else {
                    cx.background_executor().timer(wait).await;
                    false
                };
                let ticked = this.update(cx, |app, cx| {
                    let second = last_second.elapsed() >= CLOCK_TICK;
                    let countdown = if second {
                        last_second = Instant::now();
                        app.tick_usage_limits(cx)
                    } else {
                        false
                    };
                    let running = app.is_agent_running();
                    // The menu bar's dot, for a bot that needs you.
                    app.sync_bot_menu_bar_alert();
                    let still = crate::ui::spinner::still(cx);
                    let busy_marks = crate::ui::marks::has_busy();
                    // Bots' figures move at rest (one that needs you, a
                    // finished turn's sparks, the greeting's breath), at
                    // their own steps.
                    let idle = (!running && !still)
                        .then(|| app.idle_figure_wake())
                        .flatten();
                    // Thread art has a slower cadence than busy marks. Never
                    // wake the floating chat for a main-window decoration.
                    let sky = (!running && !still && !busy_marks)
                        .then(|| crate::ui::harness_sky::next_frame(app.alerts.window_active))
                        .flatten();
                    let watched = app.alerts.window_active && app.running_thread_in_view();
                    let step = clock_step(
                        running,
                        watched,
                        busy_marks,
                        still,
                        idle.into_iter().chain(sky).min(),
                        woken_by_busy,
                        crate::ui::spinner::until_step(crate::ui::spinner::FRAME),
                    );
                    if countdown {
                        cx.notify();
                    } else {
                        if step.step_marks {
                            // The marks move on the layer (`ui/marks.rs`); the
                            // shell's own (a Bot's settings dialog) are drawn
                            // with it.
                            app.step_marks(cx);
                        }
                        // What the regions show of a run's time ("Working
                        // for 12s", a habit's run) moves once a second.
                        if running && second {
                            app.redraw_run_clocks(cx);
                        }
                    }
                    crate::ui::marks::arm_busy_wake(step.arm_busy_wake);
                    // The floating chat follows the app's notifies; a step
                    // that did not notify the app reaches it here.
                    let float = (!countdown && !woken_by_busy && (running || idle.is_some()))
                        .then(|| app.bot_float_window())
                        .flatten();
                    (step.wait, step.arm_busy_wake, float)
                });
                match ticked {
                    Ok((next, next_arm, float)) => {
                        wait = next;
                        arm_wake = next_arm;
                        if let Some(float) = float {
                            let stepped = float.update(cx, |float, _, cx| {
                                if float.refresh(cx) {
                                    cx.notify();
                                }
                            });
                            if let Err(err) = stepped {
                                log::debug!("floating chat closed before its step: {err:#}");
                            }
                        }
                    }
                    Err(_) => return,
                }
            }
        })
        .detach();
    }

    /// Whether a thread the workspace shows (a pane of the active tab, or
    /// the Bot in view) has its agent at work.
    fn running_thread_in_view(&self) -> bool {
        if self.surface.is_some() {
            return false;
        }
        if let Some(id) = self.bot_view_session() {
            return self.is_agent_running_in(id)
                || self
                    .bot_shown_session()
                    .is_some_and(|shown| self.is_agent_running_in(shown));
        }
        self.tabs
            .active()
            .is_some_and(|tab| tab.leaf_ids().iter().any(|id| self.is_agent_running_in(id)))
    }

    /// Gets or creates the transcript view for a given session.
    pub fn transcript_view_for(&mut self, session_id: &str) -> &mut TranscriptView {
        self.transcripts.entry(session_id.to_string()).or_default()
    }

    /// Lays the thread out as turns and keeps the list's rows in step. Rows
    /// before the first change keep their measurements; the live tail is
    /// re-measured while the agent streams.
    pub fn sync_transcript_list_for(&mut self, session_id: &str) {
        self.sync_transcript_list_inner(session_id, None);
    }

    /// Syncs the transcript list while allowing long settled prose blocks in
    /// older turns to parse off the main thread.
    pub fn sync_transcript_list_with_cx(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.sync_transcript_list_inner(session_id, Some(cx));
    }

    fn sync_transcript_list_inner(&mut self, session_id: &str, cx: Option<&mut Context<Self>>) {
        let running = self.is_agent_running_in(session_id);
        // A habit's run asks in its Bot's chat too.
        let relays = self.habit_runs_asking(session_id);
        let waiting = self.pending_permission_for(session_id).is_some() || !relays.is_empty();
        // The review card takes the trailer row once the turn has settled,
        // and the git pill under it.
        let review = !waiting && self.session_review_shown(session_id);
        let git_pill = !waiting && self.git_pill_shown(session_id);
        let is_room = self.is_room_run(session_id);
        let review_stamp = self
            .checkpoints
            .reviews
            .get(session_id)
            .map_or(0, |review| review.stamp)
            ^ self.room_trailer_stamp(session_id)
            ^ {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::hash::DefaultHasher::new();
                relays.hash(&mut hasher);
                if relays.is_empty() {
                    0
                } else {
                    hasher.finish()
                }
            }
            ^ self
                .git_offers(session_id)
                .first()
                .filter(|_| git_pill)
                .map_or(0, |action| 1u64 << (40 + *action as u8));
        let bot = self.is_bot_session(session_id);
        let session = self.sessions.iter().find(|s| s.id == session_id);
        let open = &self.transcript_ui.open_folds;
        let phase_open = &self.transcript_ui.phase_open;
        let phase_rev = self.transcript_ui.phase_rev;
        let collapse_tool_groups = self.collapse_tool_groups;
        let reflow = self.transcript_ui.reflow;
        let trailer = waiting || review || git_pill || is_room;
        // A Bot's chat keeps its shape; the setting is the threads'.
        let unfolded = self.finished_work_unfolded && !bot;
        let md_rev = self
            .transcripts
            .get(session_id)
            .map_or(0, |view| view.markdown_rev);
        let key = session.map(|s| {
            turns::LayoutKey::new(&s.blocks, running, trailer, open, bot)
                .unfolded(unfolded)
                .phases(phase_rev, collapse_tool_groups)
                .markdown_rev(md_rev)
                .subagents(&s.blocks, &self.transcript_ui.subagent_open)
        });
        let view = self.transcripts.entry(session_id.to_string()).or_default();
        let fresh = view.session_id.as_deref() != Some(session_id);
        let relayout = fresh || key.is_none() || view.layout_key != key;
        let reshaped = relayout || view.review_stamp != review_stamp || view.reflow != reflow;
        view.reflow = reflow;
        view.layout_key = key;
        let can_defer_md = cx.is_some();
        let mut pending_md: Vec<(String, String)> = Vec::new();
        let (sent, turns_len) = if relayout {
            // The row being read, before the rows change. Only a reader who
            // scrolled away: a following list and a held prompt place themselves.
            let top = view.list.logical_scroll_top();
            let reader = (!fresh && !view.hold && !view.list.is_following_tail())
                .then(|| view.rows.get(top.item_ix))
                .flatten()
                .and_then(|row| turns::row_source(row, &view.turns));
            let (turns, mut rows) = match session {
                Some(s) => {
                    let mut turns = turns::layout_turns(&s.blocks, running, bot);
                    if unfolded {
                        turns::unfold(&mut turns);
                    }
                    let mut open_subagent_ids = std::collections::HashSet::new();
                    for turn in &turns {
                        for item in &turn.items {
                            let block_indices: &[usize] = match item {
                                turns::Item::Activity(group) | turns::Item::Subagents(group) => {
                                    group
                                }
                                turns::Item::Block(_) => &[],
                            };
                            for &block_ix in block_indices {
                                let block = &s.blocks[block_ix];
                                if !turns::is_subagent(block)
                                    || !subagents::subagent_is_open(
                                        block,
                                        &self.transcript_ui.subagent_open,
                                    )
                                {
                                    continue;
                                }
                                open_subagent_ids.insert(block.id.clone());
                                let state = turns::tool_state(block);
                                let failed = state == turns::ToolState::Failed;
                                let active = turn.live && state == turns::ToolState::Pending;
                                let fingerprint = crate::app::subagents::steps_fingerprint(block);
                                let unchanged =
                                    view.subagent_cache.get(&block.id).is_some_and(|cached| {
                                        cached.fingerprint == fingerprint
                                            && cached.active == active
                                            && cached.failed == failed
                                            && cached.state == state
                                    });
                                if unchanged {
                                    continue;
                                }
                                let raw_steps = crate::app::subagents::steps_slice(block);
                                let current_rev = crate::app::subagents::steps_rev(block);
                                let mut updated_cached = None;
                                if let Some(existing) = view.subagent_cache.get_mut(&block.id)
                                    && existing.raw_len > 0
                                    && raw_steps.len() > existing.raw_len
                                    && existing.steps_rev.zip(current_rev).is_some_and(
                                        |(old, new)| {
                                            new == old.saturating_add(
                                                (raw_steps.len() - existing.raw_len) as u64,
                                            )
                                        },
                                    )
                                {
                                    for val in &raw_steps[existing.raw_len..] {
                                        if let Some(step) =
                                            crate::app::subagents::parse_step_value(val)
                                        {
                                            existing.steps.push(Arc::new(
                                                crate::app::subagents::step_block(&step),
                                            ));
                                        }
                                    }
                                    let all: Vec<usize> = (0..existing.steps.len()).collect();
                                    existing.phases = turns::build_phases(&existing.steps, &all);
                                    existing.fingerprint = fingerprint;
                                    existing.raw_len = raw_steps.len();
                                    existing.steps_rev = current_rev;
                                    existing.active = active;
                                    existing.failed = failed;
                                    existing.state = state;
                                    existing.report = subagents::subagent_report(block);
                                    updated_cached = Some(());
                                }
                                if updated_cached.is_none() {
                                    let steps: Vec<Arc<Block>> =
                                        crate::app::subagents::steps(block)
                                            .iter()
                                            .map(|step| {
                                                Arc::new(crate::app::subagents::step_block(step))
                                            })
                                            .collect();
                                    let all: Vec<usize> = (0..steps.len()).collect();
                                    let phases = turns::build_phases(&steps, &all);
                                    let report = subagents::subagent_report(block);
                                    view.subagent_cache.insert(
                                        block.id.clone(),
                                        CachedSubagent {
                                            fingerprint,
                                            raw_len: raw_steps.len(),
                                            steps_rev: current_rev,
                                            active,
                                            failed,
                                            state,
                                            steps,
                                            phases,
                                            report,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    view.subagent_cache
                        .retain(|id, _| open_subagent_ids.contains(id));

                    let cache = &mut view.markdown_cache;
                    let pending_set = &mut view.pending_markdown;
                    let subagent_cache = &view.subagent_cache;
                    let turns_len = turns.len();
                    let rows = turns::build_rows_full(
                        &s.blocks,
                        &turns,
                        open,
                        phase_open,
                        collapse_tool_groups,
                        |turn_ix, ix| {
                            prose_parts_or_defer(
                                &s.blocks[ix],
                                turn_ix,
                                turns_len,
                                can_defer_md,
                                cache,
                                pending_set,
                                &mut pending_md,
                            )
                        },
                        |ix| {
                            subagent_cache.get(&s.blocks[ix].id).map(|cached| {
                                turns::SubagentLayout {
                                    phases: &cached.phases,
                                    has_report: cached.report.is_some(),
                                    active: cached.active,
                                }
                            })
                        },
                        trailer,
                    );
                    (turns, rows)
                }
                None => (Vec::new(), Vec::new()),
            };
            let prompt = session.and_then(|s| Some(s.blocks[turns.last()?.user?].id.as_str()));
            // MonoCode stretches the last turn after a send, and on opening a
            // thread whose agent is at work.
            let sent = !fresh && prompt.is_some() && view.prompt.as_deref() != prompt;
            if view.prompt.as_deref() != prompt {
                view.prompt = prompt.map(str::to_string);
            }
            view.anchored |= sent || (fresh && running);
            let last = turns.len().saturating_sub(1);
            view.anchor_rows = last_turn_start(&rows, last)
                .filter(|_| view.anchored && prompt.is_some())
                .map(|start| start..rows.len());
            view.anchor_snapshot = view
                .anchor_rows
                .as_ref()
                .and_then(|range| rows.get(range.clone()))
                .map(Rc::from);
            if view.anchor_rows.is_some() {
                rows.push(Row::Spacer);
            }
            let count = rows.len();
            if fresh {
                view.list.reset(count);
                view.list.set_follow_mode(FollowMode::Tail);
                view.list.scroll_to_end();
                view.session_id = Some(session_id.to_string());
            } else {
                let old = view.rows.len();
                let prefix = view
                    .rows
                    .iter()
                    .zip(&rows)
                    .take_while(|(a, b)| a == b)
                    .count();
                let max_suffix = old.min(count).saturating_sub(prefix);
                let suffix = view.rows[old - max_suffix..]
                    .iter()
                    .rev()
                    .zip(rows[count - max_suffix..].iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                let old_end = old - suffix;
                let new_end = count - suffix;
                if prefix < old_end || prefix < new_end {
                    view.list.splice(prefix..old_end, new_end - prefix);
                    // A splice over the reader's row drops them at its start.
                    if let Some(source) =
                        reader.filter(|_| (prefix..old_end).contains(&top.item_ix))
                        && let Some((item_ix, kept)) = turns::reader_row(&source, &rows, &turns)
                    {
                        view.list.scroll_to(ListOffset {
                            item_ix,
                            offset_in_item: if kept { top.offset_in_item } else { px(0.0) },
                        });
                    }
                }
            }
            let len = turns.len();
            // The spacer is sized from these rows, so they go in first.
            view.turns = turns;
            view.rails = turns::compute_row_rails(&rows);
            view.rows = rows;
            (sent, len)
        } else {
            // Same shape: update spacer in place without cloning `view.rows` or diffing.
            let had_spacer = view.rows.last() == Some(&Row::Spacer);
            if had_spacer {
                view.rows.pop();
                view.rails.pop();
            }
            let prompt = session.and_then(|s| Some(s.blocks[view.turns.last()?.user?].id.as_str()));
            let sent = prompt.is_some() && view.prompt.as_deref() != prompt;
            if view.prompt.as_deref() != prompt {
                view.prompt = prompt.map(str::to_string);
            }
            view.anchored |= sent;
            let last = view.turns.len().saturating_sub(1);
            let next_anchor = last_turn_start(&view.rows, last)
                .filter(|_| view.anchored && prompt.is_some())
                .map(|start| start..view.rows.len());
            if next_anchor != view.anchor_rows || view.anchor_snapshot.is_none() {
                view.anchor_snapshot = next_anchor
                    .as_ref()
                    .and_then(|range| view.rows.get(range.clone()))
                    .map(Rc::from);
                view.anchor_rows = next_anchor;
            }
            let want_spacer = view.anchor_rows.is_some();
            if want_spacer {
                view.rows.push(Row::Spacer);
                view.rails.push(turns::RowRails::default());
            }
            if had_spacer != want_spacer {
                if want_spacer {
                    let at = view.rows.len() - 1;
                    view.list.splice(at..at, 1);
                } else {
                    let at = view.rows.len();
                    view.list.splice(at..at + 1, 0);
                }
            }
            (sent, view.turns.len())
        };
        let count = view.rows.len();
        if !fresh {
            if running || view.live {
                view.list
                    .remeasure_items(count.saturating_sub(LIVE_TAIL_ROWS)..count);
            } else if view.review_stamp != review_stamp
                && let Some(trailer) = view.rows.iter().rposition(|row| *row == Row::Trailer)
            {
                // The card gained or lost rows.
                view.list.remeasure_items(trailer..trailer + 1);
            }
        }
        view.review_stamp = review_stamp;
        // A thread opened on its first prompt starts there, not at the tail.
        let introduce = sent || (fresh && running && turns_len == 1);
        view.anchor_turn(introduce);
        let slack = reshaped && view.hold;
        if slack != view.slack {
            view.slack = slack;
            if let Some(turn) = &view.anchor_rows {
                view.list.remeasure_items(turn.end..turn.end + 1);
            }
        }
        if introduce && view.anchor_rows.is_some() {
            view.rise = Some(Instant::now());
        } else if view
            .rise
            .is_some_and(|sent| sent.elapsed() >= PROMPT_RISE + PROMPT_REVEAL)
        {
            view.rise = None;
        }
        view.live = running;
        if !pending_md.is_empty()
            && let Some(cx) = cx
        {
            let sid = session_id.to_string();
            cx.spawn(async move |this, cx| {
                let parsed_items = cx
                    .background_executor()
                    .spawn(async move {
                        pending_md
                            .into_iter()
                            .map(|(id, text)| {
                                let parsed = Arc::new(markdown::ParsedMarkdown::parse(&text));
                                (id, text, parsed)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                if let Err(err) = this.update(cx, |this, cx| {
                    let Some(view) = this.transcripts.get_mut(&sid) else {
                        return;
                    };
                    if apply_background_markdown_batch(
                        &mut view.markdown_cache,
                        &mut view.pending_markdown,
                        &mut view.markdown_rev,
                        parsed_items,
                    ) {
                        this.redraw_thread(&sid, cx);
                    }
                }) {
                    log::debug!("background markdown parse dropped after app drop: {err:#}");
                }
            })
            .detach();
        }
    }

    /// Returns cached `ParsedMarkdown` for a settled long prose block, parsing
    /// once and caching it so the renderer and list layout share one parse.
    fn shared_prose_markdown(
        &mut self,
        session_id: &str,
        ix: usize,
    ) -> Option<Arc<markdown::ParsedMarkdown>> {
        let row = self.transcripts.get(session_id)?.rows.get(ix)?;
        let (turn, item, folded) = match *row {
            Row::Item { turn, item } => (turn, item, false),
            Row::FoldItem { turn, item, .. } => (turn, item, true),
            _ => return None,
        };
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        let turns::Item::Block(block_ix) = self
            .transcripts
            .get(session_id)?
            .turns
            .get(turn)?
            .items
            .get(item)?
        else {
            return None;
        };
        let block = &session.blocks[*block_ix];
        let turn_live = self.transcripts.get(session_id)?.turns.get(turn)?.live;
        let live = !folded && turn_live && *block_ix + 1 == session.blocks.len();
        if live || !turns::is_prose(block) {
            return None;
        }
        let text = turns::text(block);
        if text.len() < SPLIT_MARKDOWN_MIN_BYTES || crate::bots::bot_reaction(text).is_some() {
            return None;
        }
        let view = self.transcripts.get_mut(session_id)?;
        if let Some(entry) = view.markdown_cache.get(&block.id)
            && entry.text == text
        {
            return Some(entry.parsed.clone());
        }
        let parsed = Arc::new(markdown::ParsedMarkdown::parse(text));
        view.pending_markdown.remove(&block.id);
        view.markdown_cache.insert(
            block.id.clone(),
            CachedMarkdown {
                text: text.to_string(),
                parsed: parsed.clone(),
            },
        );
        view.markdown_rev = view.markdown_rev.wrapping_add(1);
        Some(parsed)
    }

    pub fn render_transcript_row_for(
        &mut self,
        session_id: &str,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shared_prose = self.shared_prose_markdown(session_id, ix);
        let Some(view) = self.transcripts.get(session_id) else {
            return div().into_any_element();
        };
        let (Some(row), Some(session)) = (
            view.rows.get(ix),
            self.sessions.iter().find(|s| s.id == session_id),
        ) else {
            return div().into_any_element();
        };
        let turn_of = |t: usize| &view.turns[t];
        let rails = view.rails.get(ix).copied().unwrap_or_default();
        // Markdown cannot paint single words, so the row of the current find
        // match is tinted instead (user messages paint their words).
        let find_hit = view.find_block.is_some_and(|block| {
            session.blocks.get(block).is_some_and(|b| b.role != "user")
                && find::row_shows_match(row, &view.turns, block, view.find_part)
        });
        let content = match row {
            Row::Day { turn } => match turn_of(*turn).stamp {
                Some(at) => bot::day_separator(("transcript-day", ix), at, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Row::Item { turn, item } => {
                // Right under the turn's status line, as under its work.
                let after_line = ix
                    .checked_sub(1)
                    .and_then(|prev| view.rows.get(prev))
                    .is_some_and(|prev| matches!(prev, Row::FoldLine { .. }));
                self.render_turn_item_with_parsed(
                    session,
                    turn_of(*turn),
                    *item,
                    after_line,
                    shared_prose,
                    cx,
                )
            }
            Row::FoldLine { turn } => self.render_fold_line(session, turn_of(*turn), cx),
            Row::FoldItem { turn, item, .. } => {
                let rail = rails.fold.unwrap_or(turns::Rail::Through);
                self.render_fold_item_with_parsed(
                    session,
                    turn_of(*turn),
                    *item,
                    rail,
                    shared_prose,
                    cx,
                )
            }
            Row::ActivityPhase {
                turn,
                item,
                phase,
                folded,
                open,
                top_gap,
                last_in_fold,
            } => self.render_activity_phase_row(
                session,
                turn_of(*turn),
                *item,
                *phase,
                *folded,
                *open,
                *top_gap,
                *last_in_fold,
                rails,
                cx,
            ),
            Row::ActivityStep {
                turn,
                item,
                phase,
                step,
                folded,
                lone,
                top_gap,
                last_in_fold,
            } => self.render_activity_step_row(
                session,
                turn_of(*turn),
                *item,
                *phase,
                *step,
                *folded,
                *lone,
                *top_gap,
                *last_in_fold,
                rails,
                cx,
            ),
            Row::Subagent {
                turn,
                block,
                folded,
                last_in_fold,
                ..
            } => {
                let active = !*folded && turn_of(*turn).live;
                let mut trail = activity::Trail::of(session);
                trail.virtualized = true;
                let body = self.render_subagent_header_row(trail, *block, active, cx);
                Self::wrap_activity_row(body, rails.fold, false, *last_in_fold, cx)
            }
            Row::SubagentPhase {
                block,
                phase,
                open,
                top_gap,
                last_in_subagent,
                last_in_fold,
                ..
            } => {
                let block_ref = &session.blocks[*block];
                if let Some(cached) = view.subagent_cache.get(&block_ref.id) {
                    let phase_active = cached.active && *phase + 1 == cached.phases.len();
                    let row = self.render_subagent_phase_row(
                        activity::Trail::of(session),
                        &cached.steps,
                        &cached.phases,
                        *block,
                        *phase,
                        phase_active,
                        *open,
                        cx,
                    );
                    Self::wrap_subagent_child(
                        row,
                        rails,
                        *top_gap,
                        *last_in_subagent,
                        *last_in_fold,
                        cx,
                    )
                } else {
                    div().into_any_element()
                }
            }
            Row::SubagentStep {
                block,
                phase,
                step,
                lone,
                top_gap,
                last_in_subagent,
                last_in_fold,
                ..
            } => {
                let block_ref = &session.blocks[*block];
                if let Some(cached) = view.subagent_cache.get(&block_ref.id) {
                    let phase_active = cached.active && *phase + 1 == cached.phases.len();
                    let row = self.render_subagent_step_row(
                        activity::Trail::of(session),
                        &cached.steps,
                        &cached.phases,
                        *block,
                        *phase,
                        *step,
                        *lone,
                        phase_active,
                        cx,
                    );
                    Self::wrap_subagent_child(
                        row,
                        rails,
                        *top_gap,
                        *last_in_subagent,
                        *last_in_fold,
                        cx,
                    )
                } else {
                    div().into_any_element()
                }
            }
            Row::SubagentReport {
                block,
                last_in_fold,
                ..
            } => {
                let block_ref = &session.blocks[*block];
                if let Some(cached) = view.subagent_cache.get(&block_ref.id)
                    && let Some(report) = cached.report.as_deref()
                {
                    let row = self.render_subagent_report_body(
                        activity::Trail::of(session),
                        *block,
                        &block_ref.id,
                        report,
                        cached.failed,
                        cx,
                    );
                    Self::wrap_subagent_child(row, rails, false, true, *last_in_fold, cx)
                } else {
                    div().into_any_element()
                }
            }
            Row::ProseBlock {
                turn,
                item,
                block,
                part,
                last_part,
                ..
            } => {
                let after_line = ix
                    .checked_sub(1)
                    .and_then(|prev| view.rows.get(prev))
                    .is_some_and(|prev| matches!(prev, Row::FoldLine { .. }));
                let parsed = view
                    .markdown_cache
                    .get(&session.blocks[*block].id)
                    .map(|entry| entry.parsed.clone())
                    .unwrap_or_else(|| {
                        Arc::new(markdown::ParsedMarkdown::parse(turns::text(
                            &session.blocks[*block],
                        )))
                    });
                self.render_prose_part(
                    session,
                    turn_of(*turn),
                    *item,
                    *block,
                    *part,
                    rails.fold,
                    *last_part,
                    after_line,
                    parsed,
                    cx,
                )
            }
            Row::Artifacts { turn } => self.render_turn_artifacts(session, turn_of(*turn), cx),
            Row::Footer { turn } => self.render_turn_footer(session, turn_of(*turn), cx),
            Row::Trailer => self.render_trailer(session, cx),
            Row::Spacer => div().h(view.spacer_height()).into_any_element(),
        };
        // The stretched turn's rows report their height for the spacer.
        let measure = view
            .anchor_rows
            .as_ref()
            .filter(|turn| turn.contains(&ix))
            .map(|_| {
                let (heights, row) = (view.heights.clone(), row.clone());
                canvas(
                    move |bounds, _, _| {
                        heights.borrow_mut().insert(row.clone(), bounds.size.height);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            });
        let motion = view.rise_motion(ix);
        if motion.is_some() {
            window.request_animation_frame();
        }
        div()
            .relative()
            .when_some(motion, |el, (below, opacity)| {
                el.top(below).opacity(opacity)
            })
            .w_full()
            .flex()
            .justify_center()
            .px_2()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .max_w(px(MESSAGE_MAX_WIDTH))
                    .when(find_hit, |el| {
                        el.rounded(px(8.0))
                            .bg(cx.theme().colors.accent.opacity(0.1))
                    })
                    .child(content),
            )
            .children(measure)
            .into_any_element()
    }

    /// The permission prompt, inline under the work like MonoCode's
    /// `ApprovalControls`: what the agent wants, then Allow / Deny.
    pub fn render_trailer(&self, session: &SessionRow, cx: &Context<Self>) -> AnyElement {
        let relays: Vec<AnyElement> = self
            .habit_runs_asking(&session.id)
            .into_iter()
            .filter_map(|(run, habit)| self.render_habit_approval(&run, &habit, cx))
            .collect();
        if !relays.is_empty() {
            return div()
                .children(self.render_permission_prompt(&session.id, cx))
                .children(relays)
                .into_any_element();
        }
        let room_bar = self.render_room_status_bar(&session.id, cx);
        if let Some(prompt) = self.render_permission_prompt(&session.id, cx) {
            return div().children(room_bar).child(prompt).into_any_element();
        }
        // A question is answered in the composer's form.
        let review = self
            .session_review_shown(&session.id)
            .then(|| self.render_session_review(&session.id, cx));
        div()
            .children(room_bar)
            .children(review)
            .children(self.render_git_pill(&session.id, cx))
            .into_any_element()
    }

    /// MonoCode's relayed approval: what a habit's hidden run asks for, in
    /// its Bot's chat, under the habit's name.
    pub fn render_habit_approval(
        &self,
        run: &str,
        habit: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let prompt = self.render_permission_prompt(run, cx)?;
        let fg = cx.theme().colors.fg;
        Some(
            div()
                .pt_1()
                .child(
                    div()
                        .px_4()
                        .text_size(Text::Sm.px())
                        .text_color(fg.ink(Ink::Muted))
                        .child(format!("{habit} · habit")),
                )
                .child(prompt)
                .into_any_element(),
        )
    }

    /// MonoCode `ApprovalControls` under what the agent asks to do, for
    /// any transcript that draws a thread's pending approval (the floating
    /// chat's `MonoWorkApprovals` too). None while nothing waits, or while
    /// what waits is a question.
    pub fn render_permission_prompt(
        &self,
        session_id: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let request = self
            .pending_permission_for(session_id)
            .filter(|r| r.tool != crate::app::QUESTION_TOOL)?;
        let colors = &cx.theme().colors;
        let (allow_id, deny_id) = (session_id.to_string(), session_id.to_string());
        let button = |id: &str, label: &'static str, primary: bool| {
            Button::new(SharedString::from(format!("{id}-{session_id}")), label)
                .size(ControlSize::Sm)
                .variant(if primary {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Subtle
                })
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .px_4()
                .py_1()
                .child(
                    div()
                        .text_size(Text::Lg.px())
                        .text_color(colors.fg.ink(Ink::Body))
                        .child(format!("Allow {}?", request.tool)),
                )
                .when(!request.description.is_empty(), |el| {
                    el.child(
                        div()
                            .font_family(cx.theme().mono_family.clone())
                            .text_size(Text::Base.px())
                            .text_color(colors.fg.ink(Ink::Secondary))
                            .child(request.description.clone()),
                    )
                })
                .child({
                    let allow_req = request.request_id.clone();
                    let deny_req = request.request_id.clone();
                    div()
                        .flex()
                        .gap_2()
                        .child(button("perm-allow", "Allow", true).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.answer_permission(&allow_id, &allow_req, true, cx)
                            },
                        )))
                        .child(button("perm-deny", "Deny", false).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.answer_permission(&deny_id, &deny_req, false, cx)
                            },
                        )))
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::time::Duration;

    use std::sync::Arc;

    use super::{
        Block, CLOCK_TICK, CachedMarkdown, ClockStep, SPLIT_MARKDOWN_MIN_BYTES,
        apply_background_markdown_batch, clock_step, markdown, prose_parts_or_defer,
    };
    use crate::ui::spinner::{FRAME, WATCHED_FRAME};

    #[test]
    fn clock_steps_for_busy_marks_even_with_no_agent_running() {
        let step_wait = Duration::from_millis(41);
        assert_eq!(
            clock_step(false, false, true, false, None, false, step_wait),
            ClockStep {
                step_marks: true,
                wait: step_wait,
                arm_busy_wake: false,
            }
        );
        // Woken right after the first paint of a new busy mark: wait until
        // the next 80ms frame edge instead of redrawing the same frame twice.
        assert_eq!(
            clock_step(false, false, true, false, None, true, step_wait),
            ClockStep {
                step_marks: false,
                wait: step_wait,
                arm_busy_wake: false,
            }
        );
    }

    #[test]
    fn clock_stays_idle_without_busy_marks_and_arms_early_wake() {
        let step_wait = FRAME;
        assert_eq!(
            clock_step(false, false, false, false, None, false, step_wait),
            ClockStep {
                step_marks: false,
                wait: CLOCK_TICK,
                arm_busy_wake: true,
            }
        );
        let idle = Duration::from_millis(500);
        assert_eq!(
            clock_step(false, false, false, false, Some(idle), false, step_wait),
            ClockStep {
                step_marks: true,
                wait: idle,
                arm_busy_wake: true,
            }
        );
        // A busy mark overrides a slower idle figure schedule.
        assert_eq!(
            clock_step(false, false, true, false, Some(idle), false, step_wait),
            ClockStep {
                step_marks: true,
                wait: step_wait,
                arm_busy_wake: false,
            }
        );
    }

    #[test]
    fn clock_honours_reduced_motion_and_running_agents() {
        let step_wait = Duration::from_millis(60);
        assert_eq!(
            clock_step(
                false,
                false,
                true,
                true,
                Some(Duration::from_millis(200)),
                false,
                step_wait
            ),
            ClockStep {
                step_marks: false,
                wait: CLOCK_TICK,
                arm_busy_wake: false,
            }
        );
        assert_eq!(
            clock_step(true, true, true, false, None, false, step_wait),
            ClockStep {
                step_marks: true,
                wait: WATCHED_FRAME,
                arm_busy_wake: false,
            }
        );
        assert_eq!(
            clock_step(true, false, true, false, None, false, step_wait),
            ClockStep {
                step_marks: true,
                wait: step_wait,
                arm_busy_wake: false,
            }
        );
    }

    #[test]
    fn pending_older_markdown_never_parses_synchronously_or_queues_twice() {
        let block = Block {
            id: "old-prose".into(),
            role: "assistant".into(),
            text: Some("word ".repeat(SPLIT_MARKDOWN_MIN_BYTES)),
            turn_model: None,
            tool: None,
            second_opinion: None,
            extra: Default::default(),
            started_at: None,
            duration_ms: None,
        };
        let mut cache = HashMap::new();
        let mut pending_set = HashSet::new();
        let mut batch1 = Vec::new();
        let parts1 = prose_parts_or_defer(
            &block,
            0,
            10,
            true,
            &mut cache,
            &mut pending_set,
            &mut batch1,
        );
        assert_eq!(parts1, 1);
        assert_eq!(batch1.len(), 1);
        assert!(cache.is_empty());
        assert!(pending_set.contains("old-prose"));

        // Second relayout while batch1 is still running: must still defer and not re-queue.
        let mut batch2 = Vec::new();
        let parts2 = prose_parts_or_defer(
            &block,
            0,
            10,
            true,
            &mut cache,
            &mut pending_set,
            &mut batch2,
        );
        assert_eq!(parts2, 1);
        assert!(batch2.is_empty());
        assert!(cache.is_empty());
    }

    #[test]
    fn background_markdown_batch_bumps_rev_even_if_renderer_cached_block_first() {
        let text = "word ".repeat(SPLIT_MARKDOWN_MIN_BYTES);
        let parsed = Arc::new(markdown::ParsedMarkdown::parse(&text));
        let mut cache = HashMap::from([(
            "old-prose".to_string(),
            CachedMarkdown {
                text: text.clone(),
                parsed: parsed.clone(),
            },
        )]);
        let mut pending = HashSet::from(["old-prose".to_string()]);
        let mut rev = 0;

        let relayout = apply_background_markdown_batch(
            &mut cache,
            &mut pending,
            &mut rev,
            vec![("old-prose".to_string(), text, parsed)],
        );
        assert!(relayout);
        assert_eq!(rev, 1);
        assert!(pending.is_empty());
    }
}
