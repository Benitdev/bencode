//! Find in conversation (MonoCode `TranscriptFind` + `transcriptFind.ts`):
//! ⌘F opens a bar over the focused thread, Enter / ⌘G step through the
//! messages and tool calls that contain the query, Esc closes it. The
//! current match is revealed (its fold and phase open) and scrolled to just
//! under the bar.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use bencode_ui::buttons::IconButton;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, Context, Focusable, InteractiveElement, IntoElement, ListOffset, ParentElement,
    Styled, div,
};

use crate::ui::scale::px;
use serde_json::Value;

use super::turns::{self, Item, Row};
use crate::app::BenCodeApp;
use crate::db::Block;
use crate::ui::composer::focus_later;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// MonoCode scrolls the match to 42px under the top, clear of the bar.
const MATCH_TOP_GAP: f32 = 42.0;
/// About two frames: long enough for the match's neighbours to be measured.
const GAP_SETTLE: std::time::Duration = std::time::Duration::from_millis(32);

/// The open find bar: which thread it searches and the selected match.
pub struct FindState {
    pub session_id: String,
    pub active: usize,
    /// The list row last scrolled to; it is re-measured when the match
    /// moves on, since a long message shows in full only while current.
    shown_row: Option<usize>,
    /// The matches of the last search, reused while nothing it read changed.
    cache: std::cell::RefCell<Option<FindCache>>,
    /// The matching Markdown part of the active split prose block, reused
    /// across scroll and pane redraws while query, block, and parse stay the
    /// same.
    part_cache: std::cell::RefCell<Option<FindPartCache>>,
}

/// The matches last found, and for what: the query and a stamp of the
/// blocks' searchable text (cheap to recompute each frame).
struct FindCache {
    query: String,
    len: usize,
    stamp: u64,
    matches: Rc<Vec<usize>>,
}

struct FindPartCache {
    query: String,
    block: usize,
    parsed: Arc<super::markdown::ParsedMarkdown>,
    text_len: usize,
    part: Option<usize>,
}

/// Changes when a block's searchable text plausibly changed: the length of
/// each part `block_text` joins, and the tool's status.
fn find_stamp(blocks: &[Arc<Block>]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    for block in blocks {
        let tool = |key: &str| block.tool.as_ref().and_then(|t| t.get(key));
        let preview = |key: &str| tool("preview").and_then(|p| p.get(key));
        let image = |key: &str| block.extra.get("image").and_then(|i| i.get(key));
        let len = |value: Option<&Value>| value.and_then(Value::as_str).map(str::len);
        block.role.hash(&mut hasher);
        turns::text(block).len().hash(&mut hasher);
        tool("status").and_then(Value::as_str).hash(&mut hasher);
        for part in [
            tool("title"),
            image("name"),
            image("alt"),
            tool("detail"),
            preview("query"),
            preview("path"),
            preview("output"),
            preview("title"),
        ] {
            len(part).hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// MonoCode `transcriptBlockText`: the words a block shows, tool output
/// included.
pub fn block_text(block: &Block) -> String {
    let tool = |key: &str| block.tool.as_ref().and_then(|t| t.get(key));
    let preview = |key: &str| tool("preview").and_then(|p| p.get(key));
    let image = |key: &str| block.extra.get("image").and_then(|i| i.get(key));
    [
        Some(turns::text(block)).filter(|t| !t.trim().is_empty()),
        tool("title").and_then(Value::as_str),
        image("name").and_then(Value::as_str),
        image("alt").and_then(Value::as_str),
        tool("detail").and_then(Value::as_str),
        preview("query").and_then(Value::as_str),
        preview("path").and_then(Value::as_str),
        preview("output").and_then(Value::as_str),
        preview("title").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

/// MonoCode `findTranscriptBlocks`: the blocks a case-blind `query` hits.
pub fn find_blocks(blocks: &[Arc<Block>], query: &str) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            matches!(
                b.role.as_str(),
                "user" | "assistant" | "tool" | "tasks" | "plan" | "image"
            ) && block_text(b).to_lowercase().contains(&needle)
        })
        .map(|(ix, _)| ix)
        .collect()
}

/// Byte ranges of `query` in `text`, case-blind, for painting words.
pub fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    // Lowercasing can expand one source char into several chars (e.g. `İ` -> `i\u{0307}`);
    // track each source char's `[start, end)` byte span so ranges are always non-empty
    // and fall on UTF-8 char boundaries.
    let lower: Vec<(usize, usize, char)> = text
        .char_indices()
        .flat_map(|(at, c)| {
            let end = at + c.len_utf8();
            c.to_lowercase().map(move |l| (at, end, l))
        })
        .collect();
    let needle: Vec<char> = needle.chars().collect();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i + needle.len() <= lower.len() {
        if lower[i..i + needle.len()]
            .iter()
            .map(|(_, _, c)| *c)
            .eq(needle.iter().copied())
        {
            let start = lower[i].0;
            let end = lower[i + needle.len() - 1].1;
            if ranges.last().is_none_or(|r: &Range<usize>| r.end <= start) {
                ranges.push(start..end);
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
    ranges
}

/// Whether list row `row` draws block `block`.
pub fn row_shows(row: &Row, turns: &[turns::TurnLayout], block: usize) -> bool {
    match row {
        Row::Item { turn, item } | Row::FoldItem { turn, item, .. } => {
            match &turns[*turn].items[*item] {
                Item::Block(ix) => *ix == block,
                Item::Activity(group) | Item::Subagents(group) => group.contains(&block),
            }
        }
        Row::ActivityPhase {
            turn,
            item,
            phase,
            open,
            ..
        } => {
            let Some(p) = turns[*turn]
                .phases
                .get(*item)
                .and_then(|phases| phases.get(*phase))
            else {
                return false;
            };
            p.headline == Some(block) || (!*open && p.contains(block))
        }
        Row::ActivityStep {
            turn,
            item,
            phase,
            step,
            ..
        } => turns[*turn]
            .phases
            .get(*item)
            .and_then(|phases| phases.get(*phase))
            .and_then(|p| p.steps.get(*step))
            .is_some_and(|step| step.covers(block)),
        Row::ProseBlock { block: b, .. } | Row::Subagent { block: b, .. } => *b == block,
        _ => false,
    }
}

/// Whether `row` shows the active find match (`block`, and `part` when the
/// message is split into `Row::ProseBlock` rows).
pub fn row_shows_match(
    row: &Row,
    turns: &[turns::TurnLayout],
    block: usize,
    part: Option<usize>,
) -> bool {
    match row {
        Row::ProseBlock {
            block: b, part: p, ..
        } => *b == block && part.is_none_or(|target| target == *p),
        _ => row_shows(row, turns, block),
    }
}

/// The row index to scroll to for a find match in `block` (preferring `part`
/// when a long message is split into `Row::ProseBlock` rows).
pub fn find_target_row(
    rows: &[Row],
    turns: &[turns::TurnLayout],
    block: usize,
    part: Option<usize>,
) -> Option<usize> {
    rows.iter()
        .position(|row| row_shows_match(row, turns, block, part))
        .or_else(|| rows.iter().position(|row| row_shows(row, turns, block)))
}

impl BenCodeApp {
    pub fn find_query(&self, cx: &gpui::App) -> String {
        self.find_input.read(cx).text().to_string()
    }

    /// The query while the bar is open on `session_id`.
    pub fn find_query_for(&self, session_id: &str, cx: &gpui::App) -> Option<String> {
        let state = self.transcript_find.as_ref()?;
        (state.session_id == session_id).then(|| self.find_query(cx))
    }

    /// The selected match's block index in `session_id`, if any.
    pub fn find_current_block(&self, session_id: &str, cx: &gpui::App) -> Option<usize> {
        self.find_hits(session_id, cx).0
    }

    /// The selected match's block and the match count in `session_id`, from
    /// one scan of the thread (a pane works these out once per frame).
    pub fn find_hits(&self, session_id: &str, cx: &gpui::App) -> (Option<usize>, usize) {
        let Some(state) = self
            .transcript_find
            .as_ref()
            .filter(|state| state.session_id == session_id)
        else {
            return (None, 0);
        };
        let matches = self.cached_matches(session_id, cx);
        let current = matches
            .len()
            .checked_sub(1)
            .and_then(|last| matches.get(state.active.min(last)).copied());
        (current, matches.len())
    }

    /// The matching Markdown part inside `block` when `block` is split into
    /// `Row::ProseBlock` rows, cached across pane redraws while the query,
    /// active block, and parsed markdown stay unchanged.
    pub fn find_current_part(
        &self,
        session_id: &str,
        block: usize,
        cx: &gpui::App,
    ) -> Option<usize> {
        let state = self
            .transcript_find
            .as_ref()
            .filter(|state| state.session_id == session_id)?;
        let view = self.transcripts.get(session_id)?;
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        let b = session.blocks.get(block)?;
        let parsed = view.parsed_markdown_ref(&b.id)?;
        let text = turns::text(b);
        let input = self.find_input.read(cx);
        let query = input.text();
        let mut cache = state.part_cache.borrow_mut();
        if let Some(hit) = cache.as_ref().filter(|c| {
            c.block == block
                && c.text_len == text.len()
                && c.query == query
                && Arc::ptr_eq(&c.parsed, parsed)
        }) {
            return hit.part;
        }
        let part = parsed.first_matching_part(text, query);
        *cache = Some(FindPartCache {
            query: query.to_string(),
            block,
            parsed: Arc::clone(parsed),
            text_len: text.len(),
            part,
        });
        part
    }

    fn find_matches(&self, cx: &gpui::App) -> Rc<Vec<usize>> {
        match &self.transcript_find {
            Some(state) => self.cached_matches(&state.session_id, cx),
            None => Rc::default(),
        }
    }

    /// The blocks the query hits in `session_id`; searched again only when
    /// the query or the thread's text changed. Empty while the bar is
    /// closed or on another thread.
    fn cached_matches(&self, session_id: &str, cx: &gpui::App) -> Rc<Vec<usize>> {
        let Some(state) = self
            .transcript_find
            .as_ref()
            .filter(|state| state.session_id == session_id)
        else {
            return Rc::default();
        };
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return Rc::default();
        };
        let input = self.find_input.read(cx);
        let query = input.text();
        let (len, stamp) = (session.blocks.len(), find_stamp(&session.blocks));
        let mut cache = state.cache.borrow_mut();
        if let Some(hit) = cache
            .as_ref()
            .filter(|c| c.query == query && c.len == len && c.stamp == stamp)
        {
            return hit.matches.clone();
        }
        let matches = Rc::new(find_blocks(&session.blocks, query));
        *cache = Some(FindCache {
            query: query.to_string(),
            len,
            stamp,
            matches: matches.clone(),
        });
        matches
    }

    /// ⌘F: opens the bar on the focused thread with the last query selected.
    pub fn open_find(&mut self, cx: &mut Context<Self>) {
        if self.surface.is_some() {
            return;
        }
        let Some(session_id) = self.selected_session_id.clone() else {
            return;
        };
        let active = self
            .transcript_find
            .as_ref()
            .filter(|s| s.session_id == session_id)
            .map_or(0, |s| s.active);
        self.transcript_find = Some(FindState {
            session_id: session_id.clone(),
            active,
            shown_row: None,
            cache: Default::default(),
            part_cache: Default::default(),
        });
        let len = self.find_query(cx).len();
        self.find_input
            .update(cx, |input, cx| input.select(0..len, cx));
        focus_later(self.find_input.read(cx).focus_handle(cx), cx);
        self.reveal_find_match(cx);
        self.redraw_thread(&session_id, cx);
    }

    pub fn close_find(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.transcript_find.take() else {
            return false;
        };
        // A message shown in full while it was the match folds back.
        if let (Some(view), Some(row)) = (self.transcripts.get(&state.session_id), state.shown_row)
        {
            view.list.remeasure_items(row..row + 1);
        }
        self.refocus_prompt(cx);
        self.redraw_thread(&state.session_id, cx);
        true
    }

    /// Enter / ⌘G forward, ⇧Enter / ⇧⌘G back, wrapping.
    pub fn step_find(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.find_matches(cx).len();
        let Some(state) = self.transcript_find.as_mut() else {
            return;
        };
        if len == 0 {
            return;
        }
        state.active =
            (state.active.min(len - 1) as isize + delta).rem_euclid(len as isize) as usize;
        let session_id = state.session_id.clone();
        self.reveal_find_match(cx);
        self.redraw_thread(&session_id, cx);
    }

    /// The query changed: back to the first match.
    pub fn on_find_query_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.transcript_find.as_mut() {
            state.active = 0;
            let session_id = state.session_id.clone();
            self.reveal_find_match(cx);
            self.redraw_thread(&session_id, cx);
        }
    }

    /// MonoCode `navigateToBlock`: opens the match's fold and phase, then
    /// scrolls it under the bar.
    fn reveal_find_match(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.transcript_find.as_ref().map(|s| s.session_id.clone()) else {
            return;
        };
        let Some(block) = self.find_current_block(&session_id, cx) else {
            return;
        };
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        let running = self.is_agent_running_in(&session_id);
        let bot = self.is_bot_session(&session_id);
        let layouts = turns::layout_turns(&session.blocks, running, bot);
        if let Some(turn) = layouts.iter().find(|t| t.range.contains(&block)) {
            self.transcript_ui
                .open_folds
                .insert(turn.id(&session.blocks).to_string());
            if let Some(phase) = turn
                .phases
                .iter()
                .flatten()
                .find(|phase| phase.contains(block))
            {
                self.transcript_ui.set_phase_open(phase.id.clone(), true);
            }
        }
        self.sync_transcript_list_for(&session_id);
        let part = self.find_current_part(&session_id, block, cx);
        let Some(view) = self.transcripts.get(&session_id) else {
            return;
        };
        let Some(row) = find_target_row(&view.rows, &view.turns, block, part) else {
            return;
        };
        view.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(0.0),
        });
        // Rows above have no height until drawn, so the gap under the bar is
        // taken once the frame at `row` has measured its neighbours.
        let list = view.list.clone();
        let sid = session_id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GAP_SETTLE).await;
            let settled = this.update(cx, |this, cx| {
                if list.logical_scroll_top().item_ix == row {
                    list.scroll_by(px(-MATCH_TOP_GAP));
                    this.redraw_thread(&sid, cx);
                }
            });
            if let Err(err) = settled {
                log::debug!("find scroll after app drop: {err:#}");
            }
        })
        .detach();
        // Painting can unclamp a long message: retake the old and new rows.
        let previous = self
            .transcript_find
            .as_mut()
            .and_then(|s| s.shown_row.replace(row));
        for row in previous.into_iter().chain([row]) {
            view.list.remeasure_items(row..row + 1);
        }
    }

    /// MonoCode's find bar: top-right of the pane, 360px.
    pub fn render_find_bar(&self, session_id: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let query = self.find_query_for(session_id, cx)?;
        let colors = &cx.theme().colors;
        // Counted by the pane this frame, so the thread is scanned once.
        let matches = self
            .transcripts
            .get(session_id)
            .map_or(0, |view| view.find_count);
        let active = self.transcript_find.as_ref().map_or(0, |s| s.active);
        let count = if query.trim().is_empty() {
            String::new()
        } else if matches == 0 {
            "No results".into()
        } else {
            format!("{} of {matches}", active.min(matches - 1) + 1)
        };
        let button = |id: &'static str, tip: &'static str, icon: IconName, enabled: bool| {
            IconButton::new(id, icon)
                .size(ControlSize::Sm)
                .tooltip(tip)
                .disabled(!enabled)
        };
        Some(
            div()
                .absolute()
                .top_2()
                .right_3()
                .child(
                    div()
                        .id("transcript-find")
                        .w(px(360.0))
                        .flex()
                        .items_center()
                        .gap_1()
                        .p_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(colors.fg.fill(Fill::Strong))
                        .bg(colors.surface)
                        .shadow_lg()
                        .child(
                            div().ml_1().child(
                                Icon::new(IconName::Search)
                                    .size(IconSize::Xs)
                                    .color(colors.fg.ink(Ink::Secondary)),
                            ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(Text::Base.px())
                                .child(self.find_input.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(70.0))
                                .text_right()
                                .font_family(cx.theme().mono_family.clone())
                                .text_size(Text::Sm.px())
                                .text_color(colors.fg.ink(Ink::Secondary))
                                .child(count),
                        )
                        .child(
                            button(
                                "find-prev",
                                "Previous match",
                                IconName::ChevronUp,
                                matches > 0,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.step_find(-1, cx))),
                        )
                        .child(
                            button(
                                "find-next",
                                "Next match",
                                IconName::ChevronDown,
                                matches > 0,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.step_find(1, cx))),
                        )
                        .child(
                            button("find-close", "Close find", IconName::X, true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.close_find(cx);
                                }),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Paints `query`'s hits in `text`; the current block's first hit stands out
/// (MonoCode's `::highlight` match and current colours).
pub fn match_marks(
    text: &str,
    query: &str,
    current: bool,
    cx: &gpui::App,
) -> Vec<(Range<usize>, gpui::Hsla)> {
    let colors = &cx.theme().colors;
    match_ranges(text, query)
        .into_iter()
        .enumerate()
        .map(|(ix, range)| {
            let color = if current && ix == 0 {
                colors.accent.opacity(0.62)
            } else {
                colors.warning.opacity(0.46)
            };
            (range, color)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn block(id: &str, role: &str, text: &str) -> Arc<Block> {
        Arc::new(Block::new(id, role, text))
    }

    #[test]
    fn grouped_task_matches_land_on_the_same_step() {
        let mut blocks = vec![
            block("u", "user", "go"),
            block("r", "reasoning", "checking"),
        ];
        for i in 0..55 {
            let mut b = block(&format!("t{i}"), "tool", "");
            Arc::make_mut(&mut b).tool = Some(json!({
                "kind":"other","title":"Run manage_task","status":"completed","detail":format!("result-{i}")
            }));
            blocks.push(b);
        }
        let turns = turns::layout_turns(&blocks, true, false);
        let matches = find_blocks(&blocks, "manage_task");
        assert_eq!(matches.len(), 55);
        let phase = &turns[0].phases[1][0];
        assert!(matches.iter().all(|&ix| phase.contains(ix)));
        assert_eq!(find_blocks(&blocks, "result-17"), [19]);
        for collapsed in [false, true] {
            let rows = turns::build_rows_with(
                &blocks,
                &turns,
                &Default::default(),
                &Default::default(),
                collapsed,
                |_| 1,
                false,
            );
            let target = find_target_row(&rows, &turns, 56, None).unwrap();
            for &ix in &matches {
                assert_eq!(find_target_row(&rows, &turns, ix, None), Some(target));
            }
        }
    }

    #[test]
    fn the_find_stamp_follows_searchable_text() {
        let mut tool = block("t", "tool", "");
        Arc::make_mut(&mut tool).tool = Some(json!({ "title": "ls", "status": "in_progress" }));
        let blocks = [block("a", "assistant", "hello"), tool];
        let was = find_stamp(&blocks);
        assert_eq!(find_stamp(&blocks.clone()), was);

        let mut grown = blocks.clone();
        Arc::make_mut(&mut grown[0]).text = Some("hello there".into());
        assert_ne!(find_stamp(&grown), was);

        let mut finished = blocks.clone();
        Arc::make_mut(&mut finished[1]).tool =
            Some(json!({ "title": "ls", "status": "completed" }));
        assert_ne!(find_stamp(&finished), was);

        let mut answered = blocks.clone();
        Arc::make_mut(&mut answered[1]).tool = Some(
            json!({ "title": "ls", "status": "in_progress", "preview": { "output": "a.rs" } }),
        );
        assert_ne!(find_stamp(&answered), was);
    }

    #[test]
    fn finds_messages_and_tool_output_but_not_thinking() {
        let mut tool = block("t", "tool", "");
        Arc::make_mut(&mut tool).tool =
            Some(json!({ "title": "rg search", "preview": { "output": "Search module" } }));
        let blocks = [
            block("u", "user", "Check the SEARCH code"),
            block("r", "reasoning", "search thoughts"),
            tool,
            block("a", "assistant", "No match here"),
        ];
        assert_eq!(find_blocks(&blocks, " search "), [0, 2]);
        assert!(find_blocks(&blocks, "  ").is_empty());
    }

    #[test]
    fn match_ranges_are_case_blind_byte_ranges() {
        let text = "Điều này, điều kia";
        let ranges = match_ranges(text, "điều");
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[1].clone()], "điều");
        assert_eq!(match_ranges("aaaa", "aa"), [0..2, 2..4]);

        // Multi-char lowercasing (`İ` -> `i\u{0307}`) must still produce a
        // non-empty, char-boundary-aligned byte range.
        let turkish = "İstanbul İ";
        let hits = match_ranges(turkish, "i");
        assert_eq!(hits.len(), 2);
        for range in hits {
            assert!(!range.is_empty());
            assert_eq!(&turkish[range], "İ");
        }
    }

    #[test]
    fn find_target_row_lands_on_matching_prose_part() {
        let text = "Intro paragraph with nothing special.\n\nSecond section holds `NEEDLE` token.\n\nTail paragraph.";
        let parsed = super::super::markdown::ParsedMarkdown::parse(text);
        assert_eq!(parsed.blocks.len(), 3);
        let part = parsed.first_matching_part(text, "needle");
        assert_eq!(part, Some(1));
        assert_eq!(parsed.first_matching_part(text, "`needle`"), Some(1));

        let rows = vec![
            Row::ProseBlock {
                turn: 0,
                item: 0,
                block: 4,
                part: 0,
                last_part: false,
                folded: false,
                last_in_fold: false,
            },
            Row::ProseBlock {
                turn: 0,
                item: 0,
                block: 4,
                part: 1,
                last_part: false,
                folded: false,
                last_in_fold: false,
            },
            Row::ProseBlock {
                turn: 0,
                item: 0,
                block: 4,
                part: 2,
                last_part: true,
                folded: false,
                last_in_fold: false,
            },
        ];
        assert_eq!(find_target_row(&rows, &[], 4, part), Some(1));
        assert!(!row_shows_match(&rows[0], &[], 4, part));
        assert!(row_shows_match(&rows[1], &[], 4, part));
        assert!(!row_shows_match(&rows[2], &[], 4, part));
        // Without a specific part (or out-of-range), falls back to the first part.
        assert_eq!(find_target_row(&rows, &[], 4, None), Some(0));
        assert_eq!(find_target_row(&rows, &[], 4, Some(99)), Some(0));
    }
}
