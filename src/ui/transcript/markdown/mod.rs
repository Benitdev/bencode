//! MonoCode `AgentMarkdown` (`src/features/sessions/ui/AgentMarkdown.tsx`
//! and the `.agent-markdown` rules in `src/styles/index.css`): the agent's
//! prose at 78% ink with bold words at full strength, inline code as chips
//! that open the file they name, fenced code in a rounded shell with its
//! language or path and a copy button, and Streamdown's block spacing.
//! A closed `mermaid` fence draws as its diagram (MonoCode `MermaidBlock`)
//! and display math as its formula, both through bencode-ui.
//!
//! bencode-ui's `MarkdownRenderer` paints every paragraph at full ink with fixed
//! gaps, so the transcript draws its own blocks from `parse`.

mod parse;

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bencode_ui::documents::Diagram;
use bencode_ui::forms::code_highlights;
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, IconSize, Syntax};
use bencode_ui::typography::Latex;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, CursorStyle, ElementId, Font, FontStyle, FontWeight, Hsla,
    MouseMoveEvent, SharedString, StrikethroughStyle, StyledText, TextRun, UnderlineStyle, Window,
    div,
};

use crate::ui::scale::px;
use pulldown_cmark::Alignment;
use unicode_segmentation::UnicodeSegmentation;

pub use parse::{Block, Drawing, Fence, Inline, Span, inline_file, link_file, parse};

use super::selection::{SegCtx, restyle};
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};
use crate::ui::transcript::selection::OwnsPress;
use bencode_ui::selection::{Joint, SegKey};

/// Opens a file a reply names: its path as written and the line, if any.
pub type OnOpenFile = Rc<dyn Fn(&str, Option<u64>, &mut Window, &mut App)>;

/// Which of MonoCode's three inks the prose takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// The answer: `.agent-markdown`, prose at 78%, emphasis at 100%.
    Answer,
    /// A note inside a work fold: `.zen-fold-prose`, one notch quieter.
    Fold,
    /// Thinking: `.agent-reasoning`, prose at 48%, emphasis at 62%.
    Reasoning,
}

impl Tone {
    /// Prose and emphasis ink as fractions of the text colour.
    fn inks(self) -> (f32, f32) {
        match self {
            Tone::Answer => (0.78, 1.0),
            Tone::Fold => (0.65, 0.8),
            Tone::Reasoning => (0.48, 0.62),
        }
    }
}

/// Streamdown's `text-sm leading-6`.
const BODY_SIZE: f32 = 14.0;
/// The widest a note's image is drawn (the transcript's column).
const NOTE_IMAGE: f32 = 800.0;
const BODY_LEADING: f32 = 24.0;
/// The code shell's body: 12px on 20px lines.
const CODE_SIZE: f32 = 12.0;
const CODE_LEADING: f32 = 20.0;
/// How long the code copy button shows its check (MonoCode: 1.5s).
const COPIED_FOR: Duration = Duration::from_millis(1500);
/// Graphemes a live reply reveals per second when it keeps up, and the
/// longest a backlog takes to show (as bencode-ui's `StreamingMarkdown`).
const PACE: f32 = 90.0;
const CATCH_UP: Duration = Duration::from_millis(350);
/// Graphemes at the live edge that fade in (MonoCode `word-fading`), and
/// how long they take to reach full ink once the reveal catches up.
const FADE_TAIL: usize = 28;
const FADE_SETTLE: Duration = Duration::from_millis(300);
/// Padding painted around a code span, inside its chip: a narrow no-break
/// space, so a line never breaks between the chip and its punctuation.
const CHIP_PAD: &str = "\u{202F}";

/// Pre-parsed markdown blocks and each block's starting `SegKey::seq`, so a
/// long settled transcript message can virtualize each top-level block as its
/// own list row without re-parsing on scroll or breaking cross-block selection.
pub struct ParsedMarkdown {
    pub blocks: Vec<Block>,
    pub seq_offsets: Vec<usize>,
    pub source_ranges: Vec<Range<usize>>,
}

fn block_segment_count(block: &Block) -> usize {
    match block {
        Block::Paragraph(_) | Block::Heading(..) | Block::Code(_) => 1,
        Block::Quote(inner) => inner.iter().map(block_segment_count).sum(),
        Block::List { items, .. } => items
            .iter()
            .flat_map(|item| &item.blocks)
            .map(block_segment_count)
            .sum(),
        Block::Table { head, rows, .. } => head.len() + rows.iter().map(Vec::len).sum::<usize>(),
        Block::Rule | Block::Image { .. } => 0,
    }
}

fn collect_block_segments(
    block: &Block,
    joint: Joint,
    block_ix: usize,
    seq: &mut usize,
    out: &mut Vec<(SegKey, Joint, String)>,
) {
    match block {
        Block::Paragraph(inline) | Block::Heading(_, inline) => {
            out.push((
                SegKey {
                    block: block_ix,
                    seq: *seq,
                },
                joint,
                inline.text.clone(),
            ));
            *seq += 1;
        }
        Block::Quote(inner) => {
            for (ix, child) in inner.iter().enumerate() {
                let child_joint = if ix == 0 { joint } else { Joint::Block };
                collect_block_segments(child, child_joint, block_ix, seq, out);
            }
        }
        Block::Code(fence) => {
            if fence.drawing().is_none() {
                out.push((
                    SegKey {
                        block: block_ix,
                        seq: *seq,
                    },
                    joint,
                    fence.code.trim_end_matches('\n').to_string(),
                ));
            }
            *seq += 1;
        }
        Block::List { items, .. } => {
            for (ix, item) in items.iter().enumerate() {
                let item_joint = if ix == 0 { joint } else { Joint::Line };
                for (bix, child) in item.blocks.iter().enumerate() {
                    let child_joint = if bix == 0 { item_joint } else { Joint::Block };
                    collect_block_segments(child, child_joint, block_ix, seq, out);
                }
            }
        }
        Block::Table { head, rows, .. } => {
            for (row_ix, row) in std::iter::once(head.as_slice())
                .chain(rows.iter().map(Vec::as_slice))
                .enumerate()
            {
                for (col_ix, cell) in row.iter().enumerate() {
                    let cell_joint = match (row_ix, col_ix) {
                        (0, 0) => joint,
                        (_, 0) => Joint::Line,
                        _ => Joint::Cell,
                    };
                    out.push((
                        SegKey {
                            block: block_ix,
                            seq: *seq,
                        },
                        cell_joint,
                        cell.text.clone(),
                    ));
                    *seq += 1;
                }
            }
        }
        Block::Rule | Block::Image { .. } => {}
    }
}

fn first_match_byte(text: &str, needle: &str) -> Option<usize> {
    if text.is_ascii() && needle.is_ascii() {
        return text.to_ascii_lowercase().find(needle);
    }
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.is_empty() {
        return None;
    }
    let lower: Vec<(usize, char)> = text
        .char_indices()
        .flat_map(|(at, c)| c.to_lowercase().map(move |l| (at, l)))
        .collect();
    lower
        .windows(needle_chars.len())
        .find(|w| w.iter().map(|(_, c)| *c).eq(needle_chars.iter().copied()))
        .map(|w| w[0].0)
}

impl ParsedMarkdown {
    pub fn parse(source: &str) -> Self {
        let (blocks, source_ranges) = parse::parse_with_ranges(source);
        let mut seq_offsets = Vec::with_capacity(blocks.len());
        let mut seq = 0;
        for block in &blocks {
            seq_offsets.push(seq);
            seq += block_segment_count(block);
        }
        Self {
            blocks,
            seq_offsets,
            source_ranges,
        }
    }

    /// Plain-text selection segments for every top-level block, matching the
    /// exact `SegKey`s and `Joint`s that `AgentMarkdown::parsed_part` registers
    /// when drawn. Used as a copy fallback for undrawn parts of a split reply.
    pub fn segments(&self, block_ix: usize) -> Vec<(SegKey, Joint, String)> {
        self.segments_from(block_ix, 0)
    }

    /// Like [`segments`], offsetting every segment's `seq` by `seq_base` to
    /// match a `SegCtx::with_seq_base(seq_base)` draw.
    pub fn segments_from(&self, block_ix: usize, seq_base: usize) -> Vec<(SegKey, Joint, String)> {
        let mut out = Vec::new();
        for (part, block) in self.blocks.iter().enumerate() {
            let mut seq = seq_base.saturating_add(self.seq_offsets[part]);
            collect_block_segments(block, Joint::Block, block_ix, &mut seq, &mut out);
        }
        out
    }

    /// Index of the first top-level block whose raw Markdown source matches
    /// `query` (case-insensitive, using the same raw-source matching as
    /// `find::find_blocks`), for scrolling Find directly to the matching part.
    pub fn first_matching_part(&self, source: &str, query: &str) -> Option<usize> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        if let Some(part) = self.source_ranges.iter().position(|range| {
            source
                .get(range.clone())
                .is_some_and(|slice| slice.to_lowercase().contains(&needle))
        }) {
            return Some(part);
        }
        let offset = first_match_byte(source, &needle)?;
        self.source_ranges
            .iter()
            .position(|range| range.end > offset)
            .or_else(|| self.source_ranges.len().checked_sub(1))
    }
}

/// The agent's markdown as MonoCode draws it.
#[derive(IntoElement)]
pub struct AgentMarkdown {
    id: ElementId,
    source: SharedString,
    /// When set, draws all blocks of a pre-parsed settled message without re-parsing.
    parsed_all: Option<Arc<ParsedMarkdown>>,
    /// When set, draws only `parsed.blocks[part]` with its pre-computed gap
    /// and selection offset, skipping parsing and reveal.
    part: Option<(Arc<ParsedMarkdown>, usize)>,
    live: Option<Duration>,
    tone: Tone,
    on_open_file: Option<OnOpenFile>,
    select: Option<SegCtx>,
}

impl AgentMarkdown {
    pub fn new(id: impl Into<ElementId>, source: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            parsed_all: None,
            part: None,
            live: None,
            tone: Tone::Answer,
            on_open_file: None,
            select: None,
        }
    }

    /// Draws all blocks of an already-parsed settled message.
    pub fn parsed(id: impl Into<ElementId>, parsed: Arc<ParsedMarkdown>) -> Self {
        Self {
            id: id.into(),
            source: SharedString::default(),
            parsed_all: Some(parsed),
            part: None,
            live: None,
            tone: Tone::Answer,
            on_open_file: None,
            select: None,
        }
    }

    /// Draws one pre-parsed top-level block of a settled message.
    pub fn parsed_part(id: impl Into<ElementId>, parsed: Arc<ParsedMarkdown>, part: usize) -> Self {
        Self {
            id: id.into(),
            source: SharedString::default(),
            parsed_all: None,
            part: Some((parsed, part)),
            live: None,
            tone: Tone::Answer,
            on_open_file: None,
            select: None,
        }
    }

    /// The text joins the transcript's selection (MonoCode `user-select:
    /// text` on `.agent-transcript`).
    pub fn selectable(mut self, ctx: SegCtx) -> Self {
        self.select = Some(ctx);
        self
    }

    /// While more may arrive: the text reveals at a steady pace and its
    /// edge fades in. `arriving` is how long the text has been coming in,
    /// which tells a reply that has just begun from one drawn again.
    pub fn live(mut self, arriving: Option<Duration>) -> Self {
        self.live = arriving;
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// Code spans and links that name a workspace file open it here.
    pub fn on_open_file(mut self, open: OnOpenFile) -> Self {
        self.on_open_file = Some(open);
        self
    }
}

/// How far a live reveal has come, when it last moved, and when it caught
/// up with the text that has arrived.
#[derive(Clone, Copy)]
struct Reveal {
    shown: f32,
    at: Instant,
    settled: Option<Instant>,
    /// The text length `total` was counted for, so a frame that shows the
    /// same text does not walk its graphemes again.
    counted: usize,
    total: usize,
}

/// The blocks last parsed for an element and the text they came from, so a
/// frame that shows the same text does not parse it again.
struct Parsed {
    text: String,
    blocks: Rc<Vec<Block>>,
}

/// The cached blocks when `shown` is the text they were parsed from.
fn cached_blocks(cache: &Parsed, shown: &str) -> Option<Rc<Vec<Block>>> {
    (cache.text == shown).then(|| cache.blocks.clone())
}

impl Reveal {
    /// Where a reveal starts for text that has been `arriving` this long.
    /// The progress lives in element state, which is lost whenever the row
    /// is not drawn (scrolled away, behind work opened above it), so text
    /// older than a backlog takes to show has been read already: it starts
    /// caught up, its fade over, rather than again from the first word
    /// (MonoCode: a reply hidden and shown again never replays).
    fn start(arriving: Duration, now: Instant) -> Self {
        let seen = arriving > CATCH_UP;
        Self {
            // Clamped to the text's length when it is first counted.
            shown: if seen { f32::MAX } else { 0.0 },
            at: now,
            settled: seen.then(|| now.checked_sub(FADE_SETTLE)).flatten(),
            counted: usize::MAX,
            total: 0,
        }
    }
}

/// The byte offset after `shown` graphemes of `text`.
fn reveal_end(text: &str, shown: usize, total: usize) -> usize {
    if shown >= total {
        return text.len();
    }
    text.grapheme_indices(true)
        .nth(shown)
        .map_or(text.len(), |(at, _)| at)
}

/// Graphemes shown after `elapsed`: a steady pace, faster when far behind.
fn advanced(shown: f32, total: usize, elapsed: Duration) -> f32 {
    let behind = total as f32 - shown;
    if behind <= 0.0 {
        return total as f32;
    }
    let rate = PACE.max(behind / CATCH_UP.as_secs_f32());
    (shown + rate * elapsed.as_secs_f32()).min(total as f32)
}

/// The byte length of `text` a live reply shows this frame, and how
/// strongly its edge is faded (1 while revealing, easing to 0 once caught
/// up). Asks for frames until both settle.
fn revealed(
    id: &ElementId,
    text: &str,
    arriving: Duration,
    window: &mut Window,
    cx: &mut App,
) -> (usize, f32) {
    let now = Instant::now();
    let state = window.use_keyed_state((id.clone(), "reveal"), cx, |_, _| {
        Reveal::start(arriving, now)
    });
    let Reveal {
        shown,
        at,
        settled,
        counted,
        total,
    } = *state.read(cx);
    // A streamed reply only grows, so the same length is the same text.
    let total = if counted == text.len() {
        total
    } else {
        text.graphemes(true).count()
    };
    let still = cx.theme().reduced_motion;
    let shown = if still {
        total as f32
    } else {
        advanced(
            shown.min(total as f32),
            total,
            now.saturating_duration_since(at),
        )
    };
    let settled = if (shown as usize) < total {
        None
    } else {
        Some(settled.unwrap_or(now))
    };
    state.update(cx, |reveal, _| {
        *reveal = Reveal {
            shown,
            at: now,
            settled,
            counted: text.len(),
            total,
        }
    });
    let fade = match settled {
        _ if still => 0.0,
        None => 1.0,
        Some(since) => {
            1.0 - (now.saturating_duration_since(since).as_secs_f32() / FADE_SETTLE.as_secs_f32())
                .min(1.0)
        }
    };
    if fade > 0.0 {
        window.request_animation_frame();
    }
    (reveal_end(text, shown as usize, total), fade)
}

/// The fonts and inks one render draws with.
struct Look {
    tone: Tone,
    fg: Hsla,
    body: Hsla,
    strong: Hsla,
    link: Hsla,
    /// `hover:text-sky-300` (the theme's link blue on light).
    link_hover: Hsla,
    chip: Hsla,
    shell_bg: Hsla,
    shell_border: Hsla,
    font: Font,
    mono_font: Font,
}

impl Look {
    fn new(tone: Tone, window: &Window, cx: &App) -> Self {
        let theme = cx.theme();
        let fg = theme.colors.fg;
        let (body, strong) = tone.inks();
        let font = window.text_style().font();
        let mono_font = Font {
            family: theme.mono_family.clone(),
            ..font.clone()
        };
        let link = crate::ui::tokens::link_color(theme);
        let link_hover = crate::ui::tokens::link_hover_color(theme);
        let fold = tone != Tone::Answer;
        Self {
            tone,
            fg,
            body: fg.opacity(body),
            strong: fg.opacity(strong),
            link,
            link_hover,
            chip: fg.fill(Fill::Selected),
            shell_bg: fg.opacity(if fold { 0.04 } else { 0.06 }),
            shell_border: fg.opacity(if fold { 0.08 } else { 0.10 }),
            font,
            mono_font,
        }
    }
}

/// What a click on a stretch of inline text opens.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Url(String),
    File(String, Option<u64>),
}

/// Inline text laid out for `StyledText`: the text as painted (code spans
/// padded inside their chips), its runs, and its clickable stretches.
struct Laid {
    text: String,
    runs: Vec<TextRun>,
    targets: Vec<(Range<usize>, Target)>,
}

/// The style a stretch of inline text takes from the spans over it.
#[derive(Default)]
struct Mix {
    strong: bool,
    emphasis: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
}

/// Lays `inline` out with `base` ink; `fade` (0 to 1) dims its last
/// graphemes, the live edge of a streaming reply.
fn lay_out(inline: &Inline, base: Hsla, italic: bool, fade: f32, look: &Look) -> Laid {
    let source = &inline.text;
    let mut cuts: Vec<usize> = vec![0, source.len()];
    for (range, _) in &inline.spans {
        cuts.push(range.start.min(source.len()));
        cuts.push(range.end.min(source.len()));
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut laid = Laid {
        text: String::with_capacity(source.len() + 8),
        runs: Vec::new(),
        targets: Vec::new(),
    };
    let push = |laid: &mut Laid, text: &str, mix: &Mix| {
        if text.is_empty() {
            return;
        }
        let mut font = if mix.code {
            look.mono_font.clone()
        } else {
            look.font.clone()
        };
        if mix.strong {
            font.weight = FontWeight::SEMIBOLD;
        }
        if mix.emphasis || italic {
            font.style = FontStyle::Italic;
        }
        let color = if mix.link.is_some() {
            look.link
        } else if mix.code {
            if look.tone == Tone::Answer {
                look.fg
            } else {
                look.strong
            }
        } else if mix.strong || mix.emphasis {
            look.strong
        } else {
            base
        };
        laid.text.push_str(text);
        laid.runs.push(TextRun {
            len: text.len(),
            font,
            color,
            background_color: mix.code.then_some(look.chip),
            underline: None,
            strikethrough: mix.strike.then(|| StrikethroughStyle {
                thickness: px(1.0),
                color: Some(color),
            }),
        });
    };

    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end || !source.is_char_boundary(start) || !source.is_char_boundary(end) {
            continue;
        }
        let mut mix = Mix::default();
        let mut code_span = None;
        for (range, span) in &inline.spans {
            if range.start <= start && end <= range.end {
                match span {
                    Span::Strong => mix.strong = true,
                    Span::Emphasis => mix.emphasis = true,
                    Span::Strike => mix.strike = true,
                    Span::Code => {
                        mix.code = true;
                        code_span = Some(range.clone());
                    }
                    Span::Link(url) => mix.link = Some(url.clone()),
                }
            }
        }
        let opens = code_span.as_ref().is_some_and(|range| range.start == start);
        let closes = code_span.as_ref().is_some_and(|range| range.end == end);
        let from = laid.text.len();
        if opens {
            push(&mut laid, CHIP_PAD, &mix);
        }
        push(&mut laid, &source[start..end], &mix);
        if closes {
            push(&mut laid, CHIP_PAD, &mix);
        }
        let to = laid.text.len();
        let target = match (&mix.link, &code_span) {
            (Some(url), _) => Some(match link_file(url) {
                Some((path, line)) => Target::File(path, line),
                None => Target::Url(url.clone()),
            }),
            (None, Some(range)) => {
                inline_file(&source[range.clone()]).map(|(path, line)| Target::File(path, line))
            }
            (None, None) => None,
        };
        if let Some(target) = target {
            match laid.targets.last_mut() {
                Some((range, last)) if range.end == from && *last == target => range.end = to,
                _ => laid.targets.push((from..to, target)),
            }
        }
    }
    if fade > 0.0 {
        fade_tail(&mut laid, fade);
    }
    laid
}

/// Ramps the last `FADE_TAIL` graphemes from full ink down to a quarter at
/// full `strength`, splitting runs where the ramp crosses them.
fn fade_tail(laid: &mut Laid, strength: f32) {
    // From the end: a paragraph is walked once a frame while it reveals.
    let mut starts: Vec<usize> = laid
        .text
        .grapheme_indices(true)
        .rev()
        .take(FADE_TAIL)
        .map(|(at, _)| at)
        .collect();
    starts.reverse();
    let count = starts.len();
    let Some(&from) = starts.first() else {
        return;
    };
    let mut runs = Vec::with_capacity(laid.runs.len() + count);
    let mut at = 0;
    for run in laid.runs.drain(..) {
        let end = at + run.len;
        if end <= from {
            runs.push(run);
            at = end;
            continue;
        }
        let mut cut = at;
        if at < from {
            runs.push(TextRun {
                len: from - at,
                ..run.clone()
            });
            cut = from;
        }
        for (ix, &g) in starts.iter().enumerate() {
            if g < cut || g >= end {
                continue;
            }
            let next = starts
                .get(ix + 1)
                .copied()
                .unwrap_or(laid.text.len())
                .min(end);
            let alpha = 1.0 - 0.75 * strength * (ix + 1) as f32 / count as f32;
            runs.push(TextRun {
                len: next - g,
                color: run.color.opacity(run.color.a * alpha),
                ..run.clone()
            });
        }
        at = end;
    }
    laid.runs = runs;
}

/// Opens what a click on a reply's link or file chip names.
fn open_target(target: &Target, open: &Option<OnOpenFile>, window: &mut Window, cx: &mut App) {
    match target {
        // A dev server on this machine opens beside the chat.
        Target::Url(url) if crate::browser::is_local_url(url) => window.dispatch_action(
            Box::new(crate::app::commands::OpenInBrowser(url.clone())),
            cx,
        ),
        Target::Url(url) if crate::browser::is_web_url(url) => {
            crate::browser::open_web_url(url, cx)
        }
        Target::Url(url) => log::debug!("markdown: ignoring link {url}"),
        Target::File(path, line) => match open {
            Some(open) => open(path, *line, window, cx),
            None => log::debug!("markdown: no file opener for {path}"),
        },
    }
}

/// The link under `position`, by its place in `targets`.
fn target_at(
    layout: &gpui::TextLayout,
    targets: &[(Range<usize>, Target)],
    position: gpui::Point<gpui::Pixels>,
) -> Option<usize> {
    let ix = layout.index_for_position(position).ok()?;
    targets.iter().position(|(range, _)| range.contains(&ix))
}

/// MonoCode `hover:text-sky-300 hover:underline` on the hovered link.
fn hover_link(runs: &mut Vec<TextRun>, range: &Range<usize>, color: Hsla) {
    restyle(runs, range, |run| {
        run.color = color;
        run.underline = Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(color),
            wavy: false,
        });
    });
}

/// Runs of `base` over `len` bytes, coloured where `highlights` say (a
/// lexer's spans; where two overlap, the first keeps the bytes they
/// share). One pass: restyling the runs span by span remade them all for
/// each span, some 20ms a frame for a 200-line block.
fn highlighted_runs(
    len: usize,
    base: &TextRun,
    highlights: impl IntoIterator<Item = (Range<usize>, Hsla)>,
) -> Vec<TextRun> {
    if len == 0 {
        return Vec::new();
    }
    let mut spans: Vec<(Range<usize>, Hsla)> = highlights
        .into_iter()
        .map(|(range, color)| (range.start.min(len)..range.end.min(len), color))
        .filter(|(range, _)| !range.is_empty())
        .collect();
    spans.sort_by_key(|(range, _)| range.start);
    let piece = |len: usize, color: Hsla| TextRun {
        len,
        color,
        ..base.clone()
    };
    let mut runs = Vec::with_capacity(spans.len() * 2 + 1);
    let mut at = 0;
    for (range, color) in spans {
        let start = range.start.max(at);
        if start >= range.end {
            continue;
        }
        if start > at {
            runs.push(piece(start - at, base.color));
        }
        runs.push(piece(range.end - start, color));
        at = range.end;
    }
    if at < len {
        runs.push(piece(len - at, base.color));
    }
    runs
}

/// A code block's colours as last lexed, so a frame that shows the same
/// code in the same palette does not lex it again.
#[derive(Default)]
struct CodeRuns {
    code: SharedString,
    base: TextRun,
    syntax: Option<Syntax>,
    runs: Vec<TextRun>,
    first_line: u64,
    numbers: SharedString,
}

fn build_line_numbers(first: u64, lines: usize) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(lines * 4);
    for n in 0..lines {
        if n > 0 {
            out.push('\n');
        }
        let _ = write!(out, "{}", first + n as u64);
    }
    out
}

/// How a run of inline text is drawn, and where it sits in a copy.
#[derive(Clone, Copy)]
struct Run {
    ink: Hsla,
    italic: bool,
    /// How strongly the live edge fades (0 when settled).
    fade: f32,
    joint: Joint,
}

impl Run {
    fn new(ink: Hsla, joint: Joint) -> Self {
        Self {
            ink,
            italic: false,
            fade: 0.0,
            joint,
        }
    }

    fn italic(self, italic: bool) -> Self {
        Self { italic, ..self }
    }

    fn fade(self, fade: f32) -> Self {
        Self { fade, ..self }
    }
}

/// Draws blocks with one id space, one look and one file opener.
struct Draw<'a> {
    id: &'a ElementId,
    look: &'a Look,
    open: &'a Option<OnOpenFile>,
    select: Option<&'a SegCtx>,
    next: std::cell::Cell<usize>,
    /// The next selectable run's place in the reply.
    seq: std::cell::Cell<usize>,
}

impl Draw<'_> {
    fn key(&self, what: &str) -> ElementId {
        let at = self.next.get();
        self.next.set(at + 1);
        (self.id.clone(), format!("{what}-{at}")).into()
    }

    fn next_seq(&self) -> usize {
        let seq = self.seq.get();
        self.seq.set(seq + 1);
        seq
    }

    /// Inline text, selectable with the transcript and clickable where it
    /// links.
    fn text(&self, inline: &Inline, run: Run, window: &mut Window, cx: &mut App) -> AnyElement {
        let Laid {
            text,
            mut runs,
            targets,
        } = lay_out(inline, run.ink, run.italic, run.fade, self.look);
        let key = self.key("text");
        let seq = self.next_seq();
        let hovered = (!targets.is_empty())
            .then(|| window.use_keyed_state((key.clone(), "link"), cx, |_, _| None::<usize>));
        let over = hovered.as_ref().and_then(|state| *state.read(cx));
        if let Some((range, _)) = over.and_then(|ix| targets.get(ix)) {
            hover_link(&mut runs, range, self.look.link_hover);
        }
        let (element, layout) = match self.select {
            Some(ctx) => {
                let selectable = ctx.text(seq, run.joint, text, runs);
                (selectable.element, selectable.layout)
            }
            None => {
                let styled = StyledText::new(text).with_runs(runs);
                let layout = styled.layout().clone();
                (div().id(key).child(styled), layout)
            }
        };
        let Some(hovered) = hovered else {
            return element.into_any_element();
        };
        let targets = Rc::new(targets);
        let open = self.open.clone();
        let selection = self.select.map(|ctx| ctx.selection().clone());
        let (move_layout, move_targets) = (layout.clone(), targets.clone());
        let hover_state = hovered.clone();
        // The click is the wrapping element's, not `InteractiveText`'s: that
        // one waits for a repaint between mouse down and up, which the
        // cached app view does not give it.
        element
            .when(over.is_some(), |el| el.cursor(CursorStyle::PointingHand))
            .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
                let at = target_at(&move_layout, &move_targets, event.position);
                hover_state.update(cx, |over, cx| {
                    if *over != at {
                        *over = at;
                        cx.notify();
                    }
                });
            })
            .on_hover(move |inside, _, cx| {
                if !*inside {
                    hovered.update(cx, |over, cx| {
                        if over.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            })
            .on_click(move |event: &ClickEvent, window, cx| {
                // A drag that selected text is not a click on its link.
                if selection
                    .as_ref()
                    .is_some_and(|selection| selection.read(cx).has_selection())
                {
                    return;
                }
                if let Some(ix) = target_at(&layout, &targets, event.position()) {
                    open_target(&targets[ix].1, &open, window, cx);
                }
            })
            .into_any_element()
    }

    /// Blocks in a column with Streamdown's spacing; `fade` reaches the
    /// last one.
    fn blocks(
        &self,
        blocks: &[Block],
        quote: bool,
        fade: f32,
        first: Joint,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let last = blocks.len().saturating_sub(1);
        let mut out = Vec::with_capacity(blocks.len());
        for (ix, block) in blocks.iter().enumerate() {
            let gap = if ix == 0 {
                0.0
            } else {
                gap_before(blocks.get(ix - 1), block, self.look.tone)
            };
            let element = self.block(
                block,
                quote,
                if ix == last { fade } else { 0.0 },
                if ix == 0 { first } else { Joint::Block },
                window,
                cx,
            );
            out.push(
                div()
                    .mt(px(gap))
                    .min_w_0()
                    .child(element)
                    .into_any_element(),
            );
        }
        out
    }

    fn block(
        &self,
        block: &Block,
        quote: bool,
        fade: f32,
        joint: Joint,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let look = self.look;
        match block {
            Block::Paragraph(inline) => {
                let run = Run::new(look.body, joint).italic(quote).fade(fade);
                self.text(inline, run, window, cx)
            }
            Block::Heading(level, inline) => {
                let (size, leading) = match (look.tone, level) {
                    (Tone::Answer, 1) => (22.0, 30.0),
                    (Tone::Answer, 2) => (18.0, 26.0),
                    (Tone::Answer, 3) => (16.0, 24.0),
                    _ => (BODY_SIZE, BODY_LEADING),
                };
                let ink = if look.tone == Tone::Answer {
                    look.fg
                } else {
                    look.strong
                };
                let mut bold = inline.clone();
                bold.spans.insert(0, (0..bold.text.len(), Span::Strong));
                div()
                    .text_size(px(size))
                    .line_height(px(leading))
                    .child(self.text(&bold, Run::new(ink, joint).fade(fade), window, cx))
                    .into_any_element()
            }
            Block::Quote(inner) => div()
                .pl_4()
                .border_l_4()
                .border_color(look.fg.opacity(0.2))
                .children(self.blocks(inner, true, fade, joint, window, cx))
                .into_any_element(),
            Block::Code(fence) => match fence.drawing() {
                Some(drawing) => self.drawing(fence, drawing, joint, window, cx),
                None => self.code(fence, joint, window, cx),
            },
            Block::List { start, items } => {
                let last = items.len().saturating_sub(1);
                div()
                    .children(items.iter().enumerate().map(|(ix, item)| {
                        let marker: AnyElement = match (item.task, start) {
                            (Some(done), _) => div()
                                .h(px(BODY_LEADING))
                                .flex()
                                .items_center()
                                .child(
                                    Icon::new(if done {
                                        IconName::SquareCheck
                                    } else {
                                        IconName::Square
                                    })
                                    .size(IconSize::Sm)
                                    .color(if done {
                                        look.fg.ink(Ink::Secondary)
                                    } else {
                                        look.body
                                    }),
                                )
                                .into_any_element(),
                            (None, Some(first)) => div()
                                .text_color(look.body)
                                .child(format!("{}.", first + ix as u64))
                                .into_any_element(),
                            (None, None) => {
                                div().text_color(look.body).child("•").into_any_element()
                            }
                        };
                        div()
                            .flex()
                            .when(ix > 0, |el| el.mt(px(4.0)))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(24.0))
                                    .pr(px(6.0))
                                    .flex()
                                    .justify_end()
                                    .child(marker),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .when(item.task == Some(true), |el| el.opacity(0.6))
                                    .children(self.blocks(
                                        &item.blocks,
                                        quote,
                                        if ix == last { fade } else { 0.0 },
                                        if ix == 0 { joint } else { Joint::Line },
                                        window,
                                        cx,
                                    )),
                            )
                    }))
                    .into_any_element()
            }
            Block::Table { aligns, head, rows } => {
                self.table(aligns, head, rows, joint, window, cx)
            }
            Block::Rule => div()
                .h(px(1.0))
                .bg(look.fg.fill(Fill::Strong))
                .into_any_element(),
            Block::Image { src, alt } => {
                let file = crate::storage::data_dir()
                    .and_then(|dir| crate::app::note_images::note_image_file(&dir, src));
                match file {
                    Some(file) => crate::ui::thumbnail::thumbnail(file, NOTE_IMAGE)
                        .max_w_full()
                        .rounded(px(6.0))
                        .into_any_element(),
                    None => div()
                        .text_color(look.fg.ink(Ink::Secondary))
                        .child(alt.clone())
                        .into_any_element(),
                }
            }
        }
    }

    /// MonoCode `.mermaid-block` (`overflow-x-auto rounded-[10px] border
    /// border-content/10 p-3`), the diagram centred on the ground bencode-ui paints
    /// it on (`surface`, near MonoCode's `bg-content/6`); a formula
    /// centred on its own. A formula RaTeX cannot read shows as its code,
    /// as MonoCode shows a diagram Mermaid cannot draw.
    fn drawing(
        &self,
        fence: &Fence,
        drawing: Drawing,
        joint: Joint,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let look = self.look;
        match drawing {
            Drawing::Diagram => {
                // Keep `self.seq` aligned with `block_segment_count` and
                // `ParsedMarkdown::segments` so siblings after a diagram inside
                // a list or quote register the exact same `SegKey`.
                let _ = self.next_seq();
                div()
                    .id(self.key("diagram-box"))
                    .overflow_x_scroll()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(look.fg.fill(Fill::Strong))
                    .bg(cx.theme().colors.surface)
                    .p_3()
                    .child(Diagram::new(self.key("diagram"), fence.code.clone()))
                    .into_any_element()
            }
            Drawing::Formula => match Latex::parse(self.key("formula"), &fence.code) {
                Ok(formula) => {
                    let _ = self.next_seq();
                    div()
                        .id(self.key("formula-box"))
                        .overflow_x_scroll()
                        .flex()
                        .justify_center()
                        .py_1()
                        .child(formula.display())
                        .into_any_element()
                }
                Err(_) => self.code(fence, joint, window, cx),
            },
        }
    }

    /// MonoCode `.markdown-code-shell`: language or path over the code,
    /// a copy button at the top right, line numbers down the side.
    fn code(&self, fence: &Fence, joint: Joint, window: &mut Window, cx: &mut App) -> AnyElement {
        let look = self.look;
        let key = self.key("code");
        let label: SharedString = fence
            .path
            .clone()
            .unwrap_or_else(|| fence.language.clone())
            .into();
        let icon_name = fence
            .path
            .as_deref()
            .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path).to_string())
            .or_else(|| (!fence.language.is_empty()).then(|| format!("code.{}", fence.language)));
        let copied_at = window.use_keyed_state((key.clone(), "copied"), cx, |_, _| None::<Instant>);
        let copied = copied_at
            .read(cx)
            .is_some_and(|at| at.elapsed() < COPIED_FOR);
        let copy = {
            let code = fence.code.clone();
            let state = copied_at.clone();
            let hover = look.fg.fill(Fill::Strong);
            let ink = look.fg.ink(Ink::Muted);
            div()
                .id((key.clone(), "copy"))
                .flex_none()
                .size(px(24.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .owns_press()
                .hover(move |s| s.bg(hover))
                .tooltip(Tooltip::text(if copied { "Copied" } else { "Copy code" }))
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                    state.update(cx, |at, cx| {
                        *at = Some(Instant::now());
                        cx.notify();
                    });
                    let state = state.clone();
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(COPIED_FOR).await;
                        state.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                })
                .child(
                    Icon::new(if copied {
                        IconName::Check
                    } else {
                        IconName::Copy
                    })
                    .size(IconSize::Sm)
                    .color(if copied {
                        cx.theme().colors.success
                    } else {
                        ink
                    }),
                )
        };
        let open = self.open.clone();
        let path_link = fence.path.clone().zip(open);
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(36.0))
            .pl(px(10.0))
            .pr(px(6.0))
            .text_size(Text::Base.px())
            .line_height(px(16.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(look.fg.opacity(0.65))
            .children(
                icon_name.map(|name| crate::ui::file_tree::entry_icon(&name).size(IconSize::Sm)),
            )
            .child(
                div()
                    .id((key.clone(), "label"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(fence.path.is_some(), |el| {
                        el.font_family(look.mono_font.family.clone())
                    })
                    .when_some(path_link, |el, (path, open)| {
                        let line = fence.start_line;
                        let hover = look.link;
                        el.cursor_pointer()
                            .owns_press()
                            .hover(move |s| s.text_color(hover))
                            .on_click(move |_: &ClickEvent, window, cx| {
                                open(&path, line, window, cx)
                            })
                    })
                    .child(label),
            )
            .child(copy);

        let code = fence.code.trim_end_matches('\n');
        let syntax = cx.theme().colors.syntax.clone();
        let ink = syntax.variable;
        let base = TextRun {
            len: 0,
            font: look.mono_font.clone(),
            color: ink,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let first = fence.start_line.unwrap_or(1).max(1);
        let cache = window.use_keyed_state((key.clone(), "runs"), cx, |_, _| CodeRuns::default());
        let (lex_fresh, numbers_fresh) = {
            let cached = cache.read(cx);
            let lex = cached.code.as_ref() != code
                || cached.base != base
                || cached.syntax.as_ref() != Some(&syntax);
            let nums = lex || cached.first_line != first;
            (lex, nums)
        };
        if lex_fresh {
            let lines = code.lines().count().max(1);
            let numbers = SharedString::from(build_line_numbers(first, lines));
            let runs = highlighted_runs(
                code.len(),
                &base,
                code_highlights(code, cx)
                    .into_iter()
                    .map(|(range, highlight)| (range, highlight.color)),
            );
            let lexed = CodeRuns {
                code: SharedString::from(code.to_string()),
                base,
                syntax: Some(syntax),
                runs,
                first_line: first,
                numbers,
            };
            cache.update(cx, |cached, _| *cached = lexed);
        } else if numbers_fresh {
            let lines = code.lines().count().max(1);
            let numbers = SharedString::from(build_line_numbers(first, lines));
            cache.update(cx, |cached, _| {
                cached.first_line = first;
                cached.numbers = numbers;
            });
        }
        let (shown, runs, numbers_text) = {
            let cached = cache.read(cx);
            (
                cached.code.clone(),
                cached.runs.clone(),
                cached.numbers.clone(),
            )
        };
        let code_text: AnyElement = match self.select {
            Some(ctx) => ctx
                .text(self.next_seq(), joint, shown.to_string(), runs)
                .element
                .into_any_element(),
            None => StyledText::new(shown).with_runs(runs).into_any_element(),
        };
        let numbers = fence.line_numbers.then(|| {
            div()
                .flex_none()
                .w(px(24.0))
                .mr(px(8.0))
                .text_size(Text::Xs.px())
                .line_height(px(CODE_LEADING))
                .text_right()
                .text_color(look.fg.ink(Ink::Faint))
                .child(numbers_text)
        });
        let body = div()
            .id((key.clone(), "body"))
            .flex()
            .border_t_1()
            .border_color(look.shell_border)
            .pt(px(10.0))
            .pb(px(10.0))
            .pr(px(8.0))
            .when(!fence.line_numbers, |el| el.pl(px(12.0)))
            .overflow_x_scroll()
            .font_family(look.mono_font.family.clone())
            .text_size(px(CODE_SIZE))
            .line_height(px(CODE_LEADING))
            .text_color(ink)
            .children(numbers)
            .child(div().flex_none().whitespace_nowrap().child(code_text));
        div()
            .min_w_0()
            .rounded(px(10.0))
            .border_1()
            .border_color(look.shell_border)
            .bg(look.shell_bg)
            .overflow_hidden()
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// Streamdown's table in the code shell's frame: 12px cells, hairline
    /// rows.
    fn table(
        &self,
        aligns: &[Alignment],
        head: &[Inline],
        rows: &[Vec<Inline>],
        joint: Joint,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let weights = column_weights(head, rows);
        let mut lines = Vec::with_capacity(rows.len() + 1);
        for (ix, row) in std::iter::once(head)
            .chain(rows.iter().map(Vec::as_slice))
            .enumerate()
        {
            lines.push(self.table_line(
                TableLine {
                    aligns,
                    weights: &weights,
                    row,
                    ix,
                },
                joint,
                window,
                cx,
            ));
        }
        self.table_shell(true, true)
            .children(lines)
            .into_any_element()
    }

    fn table_line(
        &self,
        line: TableLine<'_>,
        joint: Joint,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Div {
        let TableLine {
            aligns,
            weights,
            row,
            ix,
        } = line;
        let look = self.look;
        let cell_ink = if look.tone == Tone::Answer {
            look.body
        } else {
            look.fg.opacity(0.65)
        };
        // Cells go in reading order, so a copy reads row by row.
        let cell =
            |inline: &Inline, row: usize, column: usize, window: &mut Window, cx: &mut App| {
                let mut inline = inline.clone();
                if row == 0 {
                    inline.spans.insert(0, (0..inline.text.len(), Span::Strong));
                }
                let joint = match (row, column) {
                    (0, 0) => joint,
                    (_, 0) => Joint::Line,
                    _ => Joint::Cell,
                };
                div()
                    .flex_1()
                    .flex_grow(weights.get(column).copied().unwrap_or(1.0))
                    .min_w(px(CELL_MIN_WIDTH))
                    .flex()
                    .px(px(10.0))
                    .py(px(8.0))
                    .when(aligns.get(column) == Some(&Alignment::Right), |el| {
                        el.justify_end()
                    })
                    .when(aligns.get(column) == Some(&Alignment::Center), |el| {
                        el.justify_center()
                    })
                    // The text may shrink to its cell and wrap; a flex item is
                    // otherwise as wide as its longest line and runs into the
                    // next column.
                    .child(div().min_w_0().child(self.text(
                        &inline,
                        Run::new(cell_ink, joint),
                        window,
                        cx,
                    )))
            };
        div()
            .flex()
            .when(ix > 0, |el| {
                el.border_t_1().border_color(look.fg.fill(Fill::Hover))
            })
            .children(
                row.iter()
                    .enumerate()
                    .map(|(column, inline)| cell(inline, ix, column, window, cx)),
            )
    }

    fn table_shell(&self, first: bool, last: bool) -> gpui::Div {
        let look = self.look;
        div()
            .border_x_1()
            .when(first, |el| el.border_t_1().rounded_t(px(10.0)))
            .when(last, |el| el.border_b_1().rounded_b(px(10.0)))
            .border_color(look.shell_border)
            .bg(look.shell_bg)
            .overflow_hidden()
            .text_size(Text::Base.px())
            .line_height(px(18.0))
    }
}

struct TableLine<'a> {
    aligns: &'a [Alignment],
    weights: &'a [f32],
    row: &'a [Inline],
    ix: usize,
}

/// Variable-height preview items. A table shares one width calculation across
/// all its rows, even when the widest cell is outside the viewport.
pub(crate) struct PreviewDocument {
    blocks: Vec<Block>,
    weights: Vec<Vec<f32>>,
    items: Vec<(usize, usize)>,
}

impl PreviewDocument {
    pub(crate) fn new(body: &str) -> Self {
        let blocks = parse::parse_preview(body);
        let mut items = Vec::new();
        let mut weights = Vec::new();
        for (part, block) in blocks.iter().enumerate() {
            items.push((part, 0));
            if let Block::Table { head, rows, .. } = block {
                weights.push(column_weights(head, rows));
                items.extend((1..=rows.len()).map(|row| (part, row)));
            } else {
                weights.push(Vec::new());
            }
        }
        Self {
            blocks,
            weights,
            items,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn render_item(
        &self,
        index: usize,
        id: ElementId,
        open: &Option<OnOpenFile>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let (part, ix) = self.items[index];
        let block = &self.blocks[part];
        let look = Look::new(Tone::Answer, window, cx);
        let draw = Draw {
            id: &id,
            look: &look,
            open,
            select: None,
            next: Default::default(),
            seq: Default::default(),
        };
        let gap = if ix == 0 && part > 0 {
            gap_before(self.blocks.get(part - 1), block, look.tone)
        } else {
            0.0
        };
        let child = if let Block::Table { aligns, head, rows } = block {
            let row = if ix == 0 { head } else { &rows[ix - 1] };
            let line = TableLine {
                aligns,
                weights: &self.weights[part],
                row,
                ix,
            };
            draw.table_shell(ix == 0, ix == rows.len())
                .child(draw.table_line(line, Joint::Block, window, cx))
                .into_any_element()
        } else {
            draw.block(block, false, 0.0, Joint::Block, window, cx)
        };
        div()
            .min_w_0()
            .pt(px(gap))
            .text_size(px(BODY_SIZE))
            .line_height(px(BODY_LEADING))
            .text_color(look.body)
            .child(child)
            .into_any_element()
    }
}

/// A table cell is never narrower than this.
const CELL_MIN_WIDTH: f32 = 64.0;
/// The share of the table a column's longest cell can claim, in characters:
/// a column of numbers stays narrow, and one long cell does not starve the
/// rest.
const COLUMN_WEIGHT: std::ops::RangeInclusive<usize> = 4..=48;

/// How the table's width is split between its columns: by each column's
/// longest cell, as a browser's table layout does.
fn column_weights(head: &[Inline], rows: &[Vec<Inline>]) -> Vec<f32> {
    let columns = rows.iter().map(Vec::len).fold(head.len(), usize::max);
    (0..columns)
        .map(|column| {
            let longest = std::iter::once(head)
                .chain(rows.iter().map(Vec::as_slice))
                .filter_map(|row| row.get(column))
                .map(|cell| cell.text.chars().count())
                .max()
                .unwrap_or(0);
            longest.clamp(*COLUMN_WEIGHT.start(), *COLUMN_WEIGHT.end()) as f32
        })
        .collect()
}

/// The space above `block` after `prev` (Streamdown's margins, with
/// MonoCode's `.agent-markdown` and `.zen-fold-prose` fixes).
fn gap_before(prev: Option<&Block>, block: &Block, tone: Tone) -> f32 {
    let fold = tone != Tone::Answer;
    let after_heading = matches!(prev, Some(Block::Heading(..)));
    let base: f32 = match block {
        Block::Heading(..) if fold => 12.0,
        Block::Heading(..) => 24.0,
        Block::List { .. } if matches!(prev, Some(Block::Paragraph(_))) => 8.0,
        Block::Rule => {
            if fold {
                12.0
            } else {
                24.0
            }
        }
        _ if fold => 8.0,
        _ => 16.0,
    };
    let base = if matches!(prev, Some(Block::Rule)) {
        base.max(if fold { 12.0 } else { 24.0 })
    } else {
        base
    };
    if after_heading {
        if fold { 4.0 } else { 8.0 }
    } else {
        base
    }
}

impl RenderOnce for AgentMarkdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some((parsed, part)) = self.part {
            let look = Look::new(self.tone, window, cx);
            let Some(block) = parsed.blocks.get(part) else {
                return div().min_w_0();
            };
            let gap = if part == 0 {
                0.0
            } else {
                gap_before(parsed.blocks.get(part - 1), block, look.tone)
            };
            let seq = parsed.seq_offsets.get(part).copied().unwrap_or(0);
            let draw = Draw {
                id: &self.id,
                look: &look,
                open: &self.on_open_file,
                select: self.select.as_ref(),
                next: std::cell::Cell::new(0),
                seq: std::cell::Cell::new(seq),
            };
            let child = draw.block(block, false, 0.0, Joint::Block, window, cx);
            return div()
                .min_w_0()
                .pt(px(gap))
                .text_size(px(BODY_SIZE))
                .line_height(px(BODY_LEADING))
                .text_color(look.body)
                .child(child);
        }
        if let Some(parsed) = self.parsed_all {
            let look = Look::new(self.tone, window, cx);
            let draw = Draw {
                id: &self.id,
                look: &look,
                open: &self.on_open_file,
                select: self.select.as_ref(),
                next: std::cell::Cell::new(0),
                seq: std::cell::Cell::new(0),
            };
            let children = draw.blocks(&parsed.blocks, false, 0.0, Joint::Block, window, cx);
            return div()
                .min_w_0()
                .text_size(px(BODY_SIZE))
                .line_height(px(BODY_LEADING))
                .text_color(look.body)
                .children(children);
        }
        let (end, fade) = match self.live {
            Some(arriving) => revealed(&self.id, &self.source, arriving, window, cx),
            None => (self.source.len(), 0.0),
        };
        let shown = &self.source[..end];
        let cache = window.use_keyed_state((self.id.clone(), "parsed"), cx, |_, _| Parsed {
            text: String::new(),
            blocks: Rc::new(Vec::new()),
        });
        let blocks = match cached_blocks(cache.read(cx), shown) {
            Some(blocks) => blocks,
            None => {
                let blocks = Rc::new(parse(shown));
                // No notify: this only stores what was drawn.
                cache.update(cx, |cache, _| {
                    cache.text.clear();
                    cache.text.push_str(shown);
                    cache.blocks = blocks.clone();
                });
                blocks
            }
        };
        let look = Look::new(self.tone, window, cx);
        let draw = Draw {
            id: &self.id,
            look: &look,
            open: &self.on_open_file,
            select: self.select.as_ref(),
            next: std::cell::Cell::new(0),
            seq: std::cell::Cell::new(0),
        };
        let children = draw.blocks(&blocks, false, fade, Joint::Block, window, cx);
        div()
            .min_w_0()
            .text_size(px(BODY_SIZE))
            .line_height(px(BODY_LEADING))
            .text_color(look.body)
            .children(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_tail_ramps_the_last_graphemes_across_runs() {
        let run = |len, color| TextRun {
            len,
            font: gpui::font("Sans"),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // 30 graphemes, the last a two-char emoji, over two runs.
        let text = format!("{}{}👋🏽", "a".repeat(20), "b".repeat(9));
        let mut laid = Laid {
            runs: vec![run(20, gpui::red()), run(text.len() - 20, gpui::blue())],
            text,
            targets: Vec::new(),
        };
        fade_tail(&mut laid, 1.0);
        let lens: Vec<usize> = laid.runs.iter().map(|run| run.len).collect();
        // Two graphemes untouched, then one run per faded grapheme.
        assert_eq!(lens[0], 2);
        assert_eq!(lens.len(), 1 + FADE_TAIL);
        assert_eq!(lens.iter().sum::<usize>(), laid.text.len());
        assert_eq!(*lens.last().unwrap(), "👋🏽".len());
        let alphas: Vec<f32> = laid.runs.iter().map(|run| run.color.a).collect();
        assert!(alphas.windows(2).all(|pair| pair[1] < pair[0]));
        assert!((alphas.last().unwrap() - 0.25).abs() < 1e-5);
        assert_eq!(
            laid.runs[18].color,
            gpui::red().opacity(1.0 - 0.75 * 18.0 / 28.0)
        );
    }

    #[test]
    fn fade_tail_of_short_text_fades_all_of_it() {
        let mut laid = Laid {
            text: "hi".into(),
            runs: vec![TextRun {
                len: 2,
                font: gpui::font("Sans"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            targets: Vec::new(),
        };
        fade_tail(&mut laid, 1.0);
        let alphas: Vec<f32> = laid.runs.iter().map(|run| run.color.a).collect();
        assert_eq!(alphas, [1.0 - 0.75 / 2.0, 0.25]);
    }

    #[test]
    fn code_runs_cover_the_text_in_one_pass() {
        let base = TextRun {
            len: 0,
            font: gpui::font("Mono"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let red = gpui::red();
        let blue = gpui::blue();
        let shape = |runs: Vec<TextRun>| -> Vec<(usize, Hsla)> {
            runs.into_iter().map(|run| (run.len, run.color)).collect()
        };
        // "let x = 1;": gaps keep the base ink, spans out of order still land.
        let runs = highlighted_runs(10, &base, [(8..9, blue), (0..3, red), (4..5, red)]);
        assert_eq!(
            shape(runs),
            [
                (3, red),
                (1, gpui::black()),
                (1, red),
                (3, gpui::black()),
                (1, blue),
                (1, gpui::black()),
            ]
        );
        // Spans past the end are cut; an overlap keeps the first's bytes.
        let runs = highlighted_runs(6, &base, [(0..4, red), (2..9, blue)]);
        assert_eq!(shape(runs), [(4, red), (2, blue)]);
        assert!(highlighted_runs(0, &base, [(0..1, red)]).is_empty());
        assert_eq!(shape(highlighted_runs(3, &base, [])), [(3, gpui::black())]);
    }

    #[test]
    fn a_reveal_keeps_pace_and_catches_up() {
        let tick = Duration::from_millis(100);
        assert_eq!(advanced(0.0, 5, tick), 5.0);
        let long = advanced(0.0, 1000, tick);
        assert!(long > PACE * 0.1 && long < 1000.0, "{long}");
        assert_eq!(advanced(12.0, 10, tick), 10.0);
    }

    #[test]
    fn a_reveal_drawn_again_starts_caught_up() {
        let now = Instant::now() + Duration::from_secs(60);
        let fresh = Reveal::start(Duration::from_millis(40), now);
        assert_eq!((fresh.shown, fresh.settled), (0.0, None));
        // Its row was out of view while the reply came in.
        let back = Reveal::start(Duration::from_secs(20), now);
        assert_eq!(advanced(back.shown.min(500.0), 500, Duration::ZERO), 500.0);
        let settled = back.settled.expect("the fade is over");
        assert!(now.duration_since(settled) >= FADE_SETTLE);
    }

    #[test]
    fn cached_blocks_hits_only_on_the_same_text() {
        let cache = Parsed {
            text: "a **b**".into(),
            blocks: Rc::new(parse("a **b**")),
        };
        let hit = cached_blocks(&cache, "a **b**").unwrap();
        assert!(Rc::ptr_eq(&hit, &cache.blocks));
        assert!(cached_blocks(&cache, "a **b** c").is_none());
        assert!(cached_blocks(&cache, "a").is_none());
    }

    #[test]
    fn reveal_end_is_a_char_boundary() {
        let text = "héllo 👋🏽 wörld";
        let total = text.graphemes(true).count();
        for shown in 0..=total + 2 {
            assert!(text.is_char_boundary(reveal_end(text, shown, total)));
        }
        assert_eq!(reveal_end(text, total, total), text.len());
        assert_eq!(reveal_end(text, 1, total), 1);
    }

    #[test]
    fn columns_share_the_width_by_their_longest_cell() {
        let cell = |text: &str| Inline {
            text: text.into(),
            ..Default::default()
        };
        let head = [cell("#"), cell("Finding"), cell("Risk")];
        let rows = vec![
            vec![cell("1"), cell(&"long ".repeat(30)), cell("LOW")],
            vec![cell("12"), cell("short")],
        ];
        assert_eq!(column_weights(&head, &rows), [4.0, 48.0, 4.0]);
        assert!(column_weights(&[], &[]).is_empty());
    }

    #[test]
    fn blocks_take_streamdown_spacing() {
        let para = Block::Paragraph(Inline::default());
        let list = Block::List {
            start: None,
            items: Vec::new(),
        };
        let heading = Block::Heading(2, Inline::default());
        assert_eq!(gap_before(Some(&para), &para, Tone::Answer), 16.0);
        assert_eq!(gap_before(Some(&para), &list, Tone::Answer), 8.0);
        assert_eq!(gap_before(Some(&para), &heading, Tone::Answer), 24.0);
        assert_eq!(gap_before(Some(&heading), &para, Tone::Answer), 8.0);
        assert_eq!(gap_before(Some(&para), &para, Tone::Fold), 8.0);
    }

    #[test]
    fn parsed_markdown_assigns_non_overlapping_selection_offsets() {
        let md = "# Title\n\nFirst para.\n\n- one\n- two\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n```rs\nfn main() {}\n```\n\n---\n\nTail.";
        let parsed = ParsedMarkdown::parse(md);
        // Heading(1), Paragraph(1), List(2), Table(4), Code(1), Rule(0), Paragraph(1)
        assert_eq!(parsed.blocks.len(), 7);
        assert_eq!(parsed.seq_offsets, vec![0, 1, 2, 4, 8, 9, 9]);
        let segs = parsed.segments(3);
        assert_eq!(segs.len(), 10);
        assert_eq!(
            segs[0],
            (SegKey { block: 3, seq: 0 }, Joint::Block, "Title".into())
        );
        assert_eq!(
            segs[9],
            (SegKey { block: 3, seq: 9 }, Joint::Block, "Tail.".into())
        );
        assert_eq!(parsed.first_matching_part(md, "tail"), Some(6));
        assert_eq!(parsed.first_matching_part(md, "fn main"), Some(4));
        assert_eq!(parsed.first_matching_part(md, "```rs"), Some(4));
        assert_eq!(parsed.first_matching_part(md, "# title"), Some(0));
        assert_eq!(parsed.first_matching_part(md, "missing"), None);
    }

    #[test]
    fn first_matching_part_matches_raw_markdown_syntax_and_boundaries() {
        let md =
            "Intro paragraph.\n\nSecond paragraph with `needle` and **bold**.\n\nThird paragraph.";
        let parsed = ParsedMarkdown::parse(md);
        assert_eq!(parsed.blocks.len(), 3);
        assert_eq!(parsed.first_matching_part(md, "`needle`"), Some(1));
        assert_eq!(parsed.first_matching_part(md, "**bold**"), Some(1));
        assert_eq!(
            parsed.first_matching_part(md, "**bold**.\n\nThird"),
            Some(1)
        );
    }

    #[test]
    fn mermaid_inside_list_reserves_same_seq_slot_for_following_paragraph() {
        let md =
            "- ```mermaid\n  graph TD\n    A --> B\n  ```\n\n  Paragraph after mermaid.\n\nTail.";
        let parsed = ParsedMarkdown::parse(md);
        assert_eq!(parsed.blocks.len(), 2);
        // List has 2 child blocks (mermaid Code + Paragraph), reserving seq 0 and 1.
        assert_eq!(parsed.seq_offsets, vec![0, 2]);
        let segs = parsed.segments(1);
        assert_eq!(
            segs,
            vec![
                (
                    SegKey { block: 1, seq: 1 },
                    Joint::Block,
                    "Paragraph after mermaid.".into(),
                ),
                (SegKey { block: 1, seq: 2 }, Joint::Block, "Tail.".into()),
            ]
        );
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    fn look() -> Look {
        let font = gpui::font("Body");
        Look {
            tone: Tone::Answer,
            fg: gpui::white(),
            body: gpui::white().opacity(0.78),
            strong: gpui::white(),
            link: gpui::blue(),
            link_hover: gpui::blue(),
            chip: gpui::white().opacity(0.08),
            shell_bg: gpui::white().opacity(0.06),
            shell_border: gpui::white().opacity(0.1),
            mono_font: Font {
                family: "Mono".into(),
                ..font.clone()
            },
            font,
        }
    }

    #[test]
    fn preview_table_rows_share_widths_and_keep_block_order() {
        let document = PreviewDocument::new(
            "# Before\n\n| A | B |\n|---|---|\n| 1 | 入荷 |\n| 2 | 123456789 |\n\nAfter",
        );
        assert_eq!(document.items, [(0, 0), (1, 0), (1, 1), (1, 2), (2, 0)]);
        assert_eq!(document.weights[1], [4.0, 9.0]);
    }

    #[test]
    fn heading_runs_are_bold() {
        let blocks = parse("## Hành vi sau khi sửa");
        let Block::Heading(_, inline) = &blocks[0] else {
            panic!("{blocks:?}");
        };
        let mut bold = inline.clone();
        bold.spans.insert(0, (0..bold.text.len(), Span::Strong));
        let laid = lay_out(&bold, gpui::white(), false, 0.0, &look());
        assert!(
            laid.runs
                .iter()
                .all(|run| run.font.weight == FontWeight::SEMIBOLD),
            "{:?}",
            laid.runs
        );
    }
}
