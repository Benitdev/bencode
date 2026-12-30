//! MonoCode `UnifiedDiffView` (with `WorkingTreeDiff` and `CommitDiff` as
//! its loaders): every file of a review stacked under a header that sticks
//! to the top, unchanged runs folded behind "N unmodified lines" bars.
//! Headers and rows share one `gpui::list`; git runs only in the loader.
//! BenCode's own: the same review with the old file beside the new one
//! (`DocRow::Pair`), where the pane is wide enough for two lanes. MonoCode's
//! side by side is its editor diff (`@codemirror/merge`), which is not ported.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use bencode_ui::buttons::{Button, ButtonVariant, IconButton};
use bencode_ui::files::FileIcon;
use bencode_ui::forms::{code_highlights, json_highlights};
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize, Theme};
use bencode_ui::typography::Ellipsis;
use gpui::component::diff::{Diff, DiffFile, DiffMode, DiffState};
use gpui::{
    AnyElement, AppContext as _, Context, FontWeight, HighlightStyle, Hsla, InteractiveElement,
    IntoElement, ListAlignment, ListOffset, ListState, ParentElement, Pixels, ScrollEvent,
    SharedString, StatefulInteractiveElement, Styled, StyledText, Window, canvas, div, list,
    prelude::*,
};

use crate::app::BenCodeApp;
use crate::app::file_pane::PaneTab;
use crate::git::checkpoint::CheckpointStore;
use crate::git::{self, DiffSource};
use crate::ui::diff_counts::diff_counts;
use crate::ui::diff_model::{
    self, Block, BodyRow, Expand, Line, LineKind, Reveal, SplitRow, Syntax,
};
use crate::ui::diff_selection::{Lane, LineText};
use crate::ui::git_changes_panel::{Busy, Side};
use crate::ui::icons::ExtraIcon;
use crate::ui::image_view::{Picture, is_image_path};
use crate::ui::scale::{self, px};
use crate::ui::scrollbar::{self, ScrollBar};
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// MonoCode `UNIFIED_LINE_PX` / `UNIFIED_FOLD_PX`.
const LINE_HEIGHT: f32 = 20.0;
const FOLD_HEIGHT: f32 = 32.0;
/// A line's `text-[12px]`.
const LINE_TEXT: f32 = 12.0;
/// The narrowest review that still shows two lanes; under it a side by
/// side review is drawn unified.
const SPLIT_MIN_WIDTH: f32 = 520.0;
/// A longer line (minified code) keeps one colour.
const HIGHLIGHT_MAX_LEN: usize = 2000;
/// Cap on cached syntax-highlight entries per review doc.
const HIGHLIGHT_CACHE_CAP: usize = 4096;
/// MonoCode `DIFF_LOAD_CONCURRENCY`.
const LOAD_THREADS: usize = 4;
/// A changed picture's box, each side, and the edge its copy is scaled to.
const PICTURE_HEIGHT: f32 = 280.0;
const PICTURE_EDGE: f32 = 640.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileBody {
    Binary,
    /// A picture before and after; `None` where the file does not exist.
    Image {
        old: Option<Picture>,
        new: Option<Picture>,
    },
    TooLarge,
    /// Other edits were interleaved with the session's edits to this file.
    Mixed,
    Failed(String),
    /// Nothing textual changed; the message says so.
    Empty(&'static str),
    Diff(Vec<Block>),
}

/// One file of a review (MonoCode `UnifiedDiffFileModel`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocFile {
    pub id: String,
    pub path: String,
    pub label: String,
    /// The working-tree side, which can be staged or discarded from here.
    pub side: Option<Side>,
    pub additions: usize,
    pub deletions: usize,
    pub body: FileBody,
}

/// The files of `new` that differ from `old`, when both list the same
/// files in the same order; `None` when the list itself changed.
fn changed_files(old: &[DocFile], new: &[DocFile]) -> Option<Vec<usize>> {
    if old.len() != new.len() || old.iter().zip(new).any(|(a, b)| a.id != b.id) {
        return None;
    }
    Some(
        old.iter()
            .zip(new)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(ix, _)| ix)
            .collect(),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocStatus {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug)]
enum DocRow {
    Header(usize),
    Line(usize, Line),
    /// A row of the side by side layout: the old line and the new one.
    Pair {
        file: usize,
        old: Option<Line>,
        new: Option<Line>,
    },
    Fold {
        file: usize,
        id: usize,
        hidden: usize,
    },
    Message(usize, SharedString),
    Mixed(usize),
    /// A changed picture's two versions.
    Image(usize),
    /// Lines a patch left out, under the next hunk's header.
    Gap(usize, SharedString),
}

impl DocRow {
    fn file(&self) -> usize {
        match self {
            Self::Header(f)
            | Self::Line(f, _)
            | Self::Message(f, _)
            | Self::Mixed(f)
            | Self::Image(f)
            | Self::Gap(f, _) => *f,
            Self::Fold { file, .. } | Self::Pair { file, .. } => *file,
        }
    }

    /// The lines the row shows.
    fn lines(&self) -> impl Iterator<Item = &Line> {
        let (a, b) = match self {
            Self::Line(_, line) => (Some(line), None),
            Self::Pair { old, new, .. } => (old.as_ref(), new.as_ref()),
            _ => (None, None),
        };
        a.into_iter().chain(b)
    }

    /// The old and new line numbers the row shows.
    fn numbers(&self) -> (Option<u32>, Option<u32>) {
        self.lines().fold((None, None), |(old, new), line| {
            (old.or(line.old), new.or(line.new))
        })
    }
}

/// The file a review scrolls to once loaded: a path, on one side or either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocFocus {
    pub path: String,
    pub side: Option<Side>,
}

type HighlightKey = (Syntax, bool, Arc<str>);
type HighlightRuns = Vec<(Range<usize>, HighlightStyle)>;

/// Per-doc cache of syntax highlights so scroll and hover frames do not
/// re-lex visible lines every repaint.
#[derive(Default)]
struct HighlightCache {
    palette: Option<[Hsla; 3]>,
    entries: HashMap<HighlightKey, HighlightRuns>,
}

impl HighlightCache {
    fn get(
        &mut self,
        text: &Arc<str>,
        syntax: Syntax,
        kind: LineKind,
        cx: &gpui::App,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if syntax == Syntax::Plain || text.len() > HIGHLIGHT_MAX_LEN {
            return Vec::new();
        }
        let s = &cx.theme().colors.syntax;
        let palette = [s.keyword, s.string, s.comment];
        if self.palette != Some(palette) {
            self.entries.clear();
            self.palette = Some(palette);
        }
        let key = (syntax, kind == LineKind::Context, Arc::clone(text));
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        let computed = line_highlights(text, syntax, strength(kind), cx);
        if self.entries.len() >= HIGHLIGHT_CACHE_CAP {
            self.entries.clear();
        }
        self.entries.insert(key, computed.clone());
        computed
    }
}

/// The longest line in a slice of rows, in characters.
fn rows_widest_line(rows: &[DocRow]) -> usize {
    rows.iter()
        .flat_map(DocRow::lines)
        .map(|line| line.text.chars().count())
        .max()
        .unwrap_or(0)
}

/// The path the editor opens a review's file by: relative in the open
/// workspace, in full when the review is of another tree, at `elsewhere`.
fn editor_path(elsewhere: Option<&str>, path: &str) -> String {
    match elsewhere {
        Some(cwd) => format!("{}/{path}", cwd.trim_end_matches('/')),
        None => path.to_string(),
    }
}

/// A small action at the end of a file's header.
fn header_button(id: SharedString, icon: IconName, tip: &'static str) -> IconButton {
    IconButton::new(id, icon)
        .size(ControlSize::Sm)
        .icon_size(IconSize::Xs)
        .muted()
        .tooltip(tip)
}

/// BenCode's own colors for Kit's diff, which ships without grammars.
fn review_highlighter(
    colors: bencode_ui::theme::Syntax,
) -> impl Fn(&str, &str) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync + 'static {
    move |language, source| bencode_ui::editor::source_highlights(language, source, &colors)
}

/// One review tab's files, which of them are open, and the list showing them.
pub struct DiffDoc {
    review: Option<gpui::Entity<DiffState>>,
    review_observer: Option<gpui::Subscription>,
    /// Colors the review's code again when the theme changes.
    review_colors: Option<gpui::Subscription>,
    pub files: Vec<DocFile>,
    pub status: DocStatus,
    open: HashSet<String>,
    reveals: HashMap<(String, usize), Reveal>,
    rows: Vec<DocRow>,
    /// Each file's first row, then the row count.
    starts: Vec<usize>,
    /// Cached longest visible line (in characters) for each file.
    widest_lines: Vec<usize>,
    /// Cached per-line syntax highlights for the active theme.
    highlights: RefCell<HighlightCache>,
    list: ListState,
    /// How far each file's lines are scrolled sideways, by file id
    /// (MonoCode's `overflow-x-auto` code lane).
    side_scroll: HashMap<String, Pixels>,
    /// Side by side is chosen, and the pane has the room for it.
    split: bool,
    wide: bool,
    focus: Option<DocFocus>,
    generation: u64,
}

impl DiffDoc {
    pub(crate) fn file_count(&self, cx: &gpui::App) -> usize {
        self.review
            .as_ref()
            .map_or(self.files.len(), |r| r.read(cx).files().len())
    }
    fn mode(&self) -> DiffMode {
        if self.side_by_side() {
            DiffMode::Split
        } else {
            DiffMode::Unified
        }
    }
    fn install_review(
        &mut self,
        files: Vec<DiffFile>,
        cx: &mut gpui::App,
    ) -> gpui::Entity<DiffState> {
        release_pictures(doc_pictures(&self.files), &[], cx);
        self.files.clear();
        self.open.clear();
        self.reveals.clear();
        self.rows.clear();
        self.starts.clear();
        self.starts.push(0);
        self.widest_lines.clear();
        self.side_scroll.clear();
        let mode = self.mode();
        let mut colors = cx.theme().colors.syntax.clone();
        let review = cx.new(|cx| {
            DiffState::new(files, cx)
                .with_mode(mode)
                .with_syntax_highlighter(review_highlighter(colors.clone()))
        });
        let shown = review.downgrade();
        self.review_colors = Some(cx.observe_global::<Theme>(move |cx| {
            if colors == cx.theme().colors.syntax {
                return;
            }
            colors = cx.theme().colors.syntax.clone();
            let highlighter = review_highlighter(colors.clone());
            if let Some(review) = shown.upgrade() {
                review.update(cx, |state, cx| {
                    state.set_syntax_highlighter(highlighter, cx)
                });
            }
        }));
        self.review = Some(review.clone());
        self.review_observer = None;
        self.status = DocStatus::Ready;
        self.scroll_to_focus(cx);
        review
    }

    /// Row heights changed without the rows changing (interface scale).
    pub(crate) fn remeasure(&self) {
        self.list.remeasure();
    }

    fn side_by_side(&self) -> bool {
        self.split && self.wide
    }

    pub(crate) fn set_split(&mut self, split: bool, cx: &mut gpui::App) {
        let was = self.side_by_side();
        self.split = split;
        if self.side_by_side() != was {
            self.relayout(cx);
        }
    }

    /// `true` when the rows changed to the other layout.
    fn set_wide(&mut self, wide: bool, cx: &mut gpui::App) -> bool {
        let was = self.side_by_side();
        self.wide = wide;
        let relaid = self.side_by_side() != was;
        if relaid {
            self.relayout(cx);
        }
        relaid
    }

    /// Rebuilds the rows in the other layout, with the line that was at
    /// the top still there.
    fn relayout(&mut self, cx: &mut gpui::App) {
        if let Some(review) = &self.review {
            let mode = self.mode();
            review.update(cx, |state, cx| state.set_mode(mode, cx));
            return;
        }
        let top = self.list.logical_scroll_top();
        let anchor = self
            .rows
            .get(top.item_ix)
            .map(|row| (row.file(), row.numbers()));
        self.rebuild();
        // The lanes changed width: what was in reach may not be now.
        self.side_scroll.clear();
        let Some((file, (old, new))) = anchor else {
            return;
        };
        let Some((from, to)) = self.starts.get(file).zip(self.starts.get(file + 1)) else {
            return;
        };
        let at = self.rows[*from..*to]
            .iter()
            .position(|row| match (row.numbers(), new) {
                ((_, Some(n)), Some(new)) => n >= new,
                ((Some(o), _), None) => old.is_some_and(|old| o >= old),
                _ => false,
            })
            .unwrap_or(0);
        self.list.scroll_to(ListOffset {
            item_ix: from + at,
            offset_in_item: px(0.0),
        });
    }

    fn new(focus: Option<DocFocus>, split: bool) -> Self {
        Self {
            review: None,
            review_observer: None,
            review_colors: None,
            files: Vec::new(),
            status: DocStatus::Loading,
            open: HashSet::new(),
            reveals: HashMap::new(),
            rows: Vec::new(),
            starts: vec![0],
            widest_lines: Vec::new(),
            highlights: RefCell::new(HighlightCache::default()),
            list: ListState::new(0, ListAlignment::Top, px(600.0)),
            side_scroll: HashMap::new(),
            split,
            // Until the pane is measured (`render_diff_doc`).
            wide: true,
            focus,
            generation: 0,
        }
    }

    fn file_rows(&self, ix: usize) -> Vec<DocRow> {
        let file = &self.files[ix];
        let mut rows = vec![DocRow::Header(ix)];
        if !self.open.contains(&file.id) {
            return rows;
        }
        let message = |text: String| DocRow::Message(ix, text.into());
        match &file.body {
            FileBody::Binary => rows.push(message("Binary file changed".into())),
            FileBody::Image { .. } => rows.push(DocRow::Image(ix)),
            FileBody::TooLarge => rows.push(message("Diff is too large to display".into())),
            FileBody::Mixed => rows.push(DocRow::Mixed(ix)),
            FileBody::Failed(err) => rows.push(message(format!("Couldn’t load diff: {err}"))),
            FileBody::Empty(text) => rows.push(message((*text).into())),
            FileBody::Diff(blocks) => {
                let reveal_for = |fold: usize| {
                    self.reveals
                        .get(&(file.id.clone(), fold))
                        .copied()
                        .unwrap_or_default()
                };
                let body = diff_model::body_rows(blocks, reveal_for);
                if self.side_by_side() {
                    rows.extend(
                        diff_model::split_rows(body)
                            .into_iter()
                            .map(|row| match row {
                                SplitRow::Pair { old, new } => DocRow::Pair { file: ix, old, new },
                                SplitRow::Fold { id, hidden } => DocRow::Fold {
                                    file: ix,
                                    id,
                                    hidden,
                                },
                                SplitRow::Gap(header) => DocRow::Gap(ix, header.into()),
                            }),
                    );
                } else {
                    rows.extend(body.into_iter().map(|row| match row {
                        BodyRow::Line(line) => DocRow::Line(ix, line),
                        BodyRow::Fold { id, hidden } => DocRow::Fold {
                            file: ix,
                            id,
                            hidden,
                        },
                        BodyRow::Gap(header) => DocRow::Gap(ix, header.into()),
                    }));
                }
            }
        }
        rows
    }

    /// Rebuilds every row, keeping the scroll position.
    fn rebuild(&mut self) {
        let top = self.list.logical_scroll_top();
        self.rows.clear();
        self.starts = vec![0];
        self.widest_lines.clear();
        self.widest_lines.reserve(self.files.len());
        for ix in 0..self.files.len() {
            let rows = self.file_rows(ix);
            self.widest_lines.push(rows_widest_line(&rows));
            self.rows.extend(rows);
            self.starts.push(self.rows.len());
        }
        self.list.reset(self.rows.len());
        self.list.scroll_to(top);
        let files = &self.files;
        self.side_scroll
            .retain(|id, _| files.iter().any(|file| &file.id == id));
    }

    /// The longest line file `ix` shows, in characters.
    fn widest_line(&self, ix: usize) -> usize {
        self.widest_lines.get(ix).copied().unwrap_or(0)
    }

    /// Rebuilds one file's rows in place, so the list keeps its scroll.
    fn rebuild_file(&mut self, ix: usize) {
        let Some(range) = self.starts.get(ix).zip(self.starts.get(ix + 1)) else {
            return;
        };
        let range = *range.0..*range.1;
        let rows = self.file_rows(ix);
        if let Some(slot) = self.widest_lines.get_mut(ix) {
            *slot = rows_widest_line(&rows);
        }
        let delta = rows.len() as isize - range.len() as isize;
        self.list.splice(range.clone(), rows.len());
        self.rows.splice(range, rows);
        for start in &mut self.starts[ix + 1..] {
            *start = (*start as isize + delta) as usize;
        }
    }

    fn scroll_to_focus(&mut self, cx: &mut gpui::App) {
        let Some(focus) = self.focus.take() else {
            return;
        };
        if let Some(review) = &self.review {
            review.update(cx, |state, cx| state.scroll_to_file(&focus.path, cx));
            return;
        }
        let found = self
            .files
            .iter()
            .position(|f| f.path == focus.path && (focus.side.is_none() || f.side == focus.side))
            .or_else(|| self.files.iter().position(|f| f.path == focus.path));
        if let Some(ix) = found {
            self.list.scroll_to(ListOffset {
                item_ix: self.starts[ix],
                offset_in_item: px(0.0),
            });
        }
    }

    /// One lane of file `ix`: `line` as `number`, its text selectable
    /// through `seg`, or the blank side of a line only the other side has.
    fn lane(
        &self,
        ix: usize,
        line: Option<&Line>,
        number: Option<u32>,
        seg: crate::ui::transcript::selection::SegCtx,
        cx: &gpui::App,
    ) -> gpui::Div {
        let Some(line) = line else {
            return div()
                .h(px(LINE_HEIGHT))
                .bg(cx.theme().colors.fg.fill(Fill::Faint));
        };
        let file = &self.files[ix];
        let scrolled = self.side_scroll.get(&file.id).copied().unwrap_or_default();
        let syntax = diff_model::syntax_for(&file.path);
        let highlights = self
            .highlights
            .borrow_mut()
            .get(&line.text, syntax, line.kind, cx);
        let text = LineText::new(seg, SharedString::from(line.text.clone()), highlights)
            .into_any_element();
        line_row(line, number, Some(text), scrolled, cx)
    }

    /// The text of `lane`'s rows by row, for a copy that reaches rows the
    /// list has not drawn.
    pub(crate) fn lane_texts(&self, lane: Lane) -> Vec<(usize, String)> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| {
                let line = match (row, lane) {
                    (DocRow::Line(_, line), Lane::Unified) => Some(line),
                    (DocRow::Pair { old, .. }, Lane::Old) => old.as_ref(),
                    (DocRow::Pair { new, .. }, Lane::New) => new.as_ref(),
                    _ => None,
                }?;
                Some((ix, line.text.to_string()))
            })
            .collect()
    }

    fn totals(&self) -> (usize, usize) {
        self.files
            .iter()
            .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions))
    }
}

/// A file a review lists, before its diff is read.
struct Entry {
    id: String,
    path: String,
    label: String,
    side: Option<Side>,
    source: EntrySource,
    /// Counts from the status or commit, for diffs that cannot be shown.
    counts: (usize, usize),
    mixed: bool,
}

/// Where a file's diff is read from.
enum EntrySource {
    Git(DiffSource),
    /// The before and after a thread's checkpoints hold.
    Session(String),
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Staged => "staged",
        Side::Unstaged => "unstaged",
    }
}

fn side_source(side: Side) -> DiffSource {
    match side {
        Side::Staged => DiffSource::Staged,
        Side::Unstaged => DiffSource::Unstaged,
    }
}

/// MonoCode `workingTreeDiffEntries`: staged first, like the sidebar;
/// `scope` keeps one side. A file on both sides says which one it is.
fn working_tree_entries(cwd: &str, scope: Option<Side>) -> Vec<Entry> {
    let status = git::read_local_state(cwd).status;
    let on = |list: &[git::GitFileChange], path: &str| list.iter().any(|f| f.path == path);
    let mut entries = Vec::new();
    for side in [Side::Staged, Side::Unstaged] {
        if scope.is_some_and(|s| s != side) {
            continue;
        }
        let (list, other) = match side {
            Side::Staged => (&status.staged, &status.unstaged),
            Side::Unstaged => (&status.unstaged, &status.staged),
        };
        for file in list {
            let label = if on(other, &file.path) {
                let which = if side == Side::Staged {
                    "Staged"
                } else {
                    "Unstaged"
                };
                format!("{} ({which})", file.path)
            } else {
                file.path.clone()
            };
            entries.push(Entry {
                id: format!("{}:{}", side_name(side), file.path),
                path: file.path.clone(),
                label,
                side: Some(side),
                source: EntrySource::Git(side_source(side)),
                counts: (file.additions, file.deletions),
                mixed: false,
            });
        }
    }
    entries
}

fn entries_for(tab: &PaneTab, store: &CheckpointStore) -> Result<(String, Vec<Entry>), String> {
    match tab {
        PaneTab::File { .. }
        | PaneTab::Image { .. }
        | PaneTab::Video { .. }
        | PaneTab::Pdf { .. }
        | PaneTab::Browser { .. }
        | PaneTab::FileHistory { .. }
        | PaneTab::WorkItem { .. }
        | PaneTab::Terminal { .. }
        | PaneTab::Race { .. } => Ok((String::new(), Vec::new())),
        PaneTab::Review {
            cwd,
            path,
            side: Some(side),
        } => Ok((
            cwd.clone(),
            vec![Entry {
                id: format!("{}:{path}", side_name(*side)),
                path: path.clone(),
                label: path.clone(),
                side: Some(*side),
                source: EntrySource::Git(side_source(*side)),
                counts: (0, 0),
                mixed: false,
            }],
        )),
        PaneTab::Review {
            cwd,
            path,
            side: None,
        } => Ok((
            cwd.clone(),
            working_tree_entries(cwd, None)
                .into_iter()
                .filter(|file| file.path == *path)
                .collect(),
        )),
        PaneTab::SessionChanges {
            cwd, session_id, ..
        } => {
            let entries = store
                .status(session_id, cwd)?
                .files
                .into_iter()
                .map(|f| Entry {
                    id: f.relative.clone(),
                    label: f.relative.clone(),
                    side: None,
                    source: EntrySource::Session(session_id.clone()),
                    counts: if f.exact {
                        (f.additions, f.deletions)
                    } else {
                        (0, 0)
                    },
                    path: f.relative,
                    mixed: !f.exact,
                })
                .collect();
            Ok((cwd.clone(), entries))
        }
        PaneTab::Changes { cwd, side, .. } => Ok((cwd.clone(), working_tree_entries(cwd, *side))),
        PaneTab::Commit { cwd, sha, .. } => {
            let files = git::commit_files(cwd, sha).map_err(|e| format!("{e:#}"))?;
            let entries = files
                .into_iter()
                .map(|f| Entry {
                    id: f.path.clone(),
                    label: f.path.clone(),
                    side: None,
                    source: EntrySource::Git(DiffSource::Commit(sha.clone())),
                    counts: (f.additions, f.deletions),
                    mixed: false,
                    path: f.path,
                })
                .collect();
            Ok((cwd.clone(), entries))
        }
    }
}

fn load_file(cwd: &str, entry: Entry, store: &CheckpointStore, patch: Option<&str>) -> DocFile {
    let (mut additions, mut deletions) = entry.counts;
    let body = if entry.mixed {
        FileBody::Mixed
    } else {
        read_file_body(cwd, &entry, store, patch, &mut additions, &mut deletions)
    };
    DocFile {
        id: entry.id,
        path: entry.path,
        label: entry.label,
        side: entry.side,
        additions,
        deletions,
        body,
    }
}

fn read_file_body(
    cwd: &str,
    entry: &Entry,
    store: &CheckpointStore,
    patch: Option<&str>,
    additions: &mut usize,
    deletions: &mut usize,
) -> FileBody {
    let read = if let Some(text) = patch {
        Ok(git::patch(text))
    } else {
        match &entry.source {
            EntrySource::Git(source) => {
                git::file_diff(cwd, &entry.path, source).map_err(|err| format!("{err:#}"))
            }
            EntrySource::Session(session_id) => store.file_diff(session_id, cwd, &entry.path),
        }
    };
    match read {
        Err(err) => {
            log::warn!("could not diff {}: {err}", entry.path);
            FileBody::Failed(err)
        }
        Ok(diff) if diff.binary && is_image_path(&entry.path) => image_body(cwd, entry, store),
        Ok(diff) if diff.binary => FileBody::Binary,
        Ok(diff) if diff.too_large => FileBody::TooLarge,
        Ok(diff) => {
            let file = diff_model::build(diff.lines);
            (*additions, *deletions) = (file.additions, file.deletions);
            if *additions == 0 && *deletions == 0 {
                FileBody::Empty(match entry.side {
                    Some(Side::Staged) => "No staged changes",
                    Some(Side::Unstaged) => "No unstaged changes",
                    None => "No textual diff",
                })
            } else {
                FileBody::Diff(file.blocks)
            }
        }
    }
}

/// A changed picture's two versions; a side too large or no picture this
/// build decodes leaves the file as "Binary file changed".
fn image_body(cwd: &str, entry: &Entry, store: &CheckpointStore) -> FileBody {
    let read = match &entry.source {
        EntrySource::Git(source) => {
            git::file_blobs(cwd, &entry.path, source).map_err(|err| format!("{err:#}"))
        }
        EntrySource::Session(session_id) => store.file_blobs(session_id, cwd, &entry.path),
    };
    let (old, new) = match read {
        Ok(sides) => sides,
        Err(err) => {
            log::warn!("could not read {}'s versions: {err}", entry.path);
            return FileBody::Binary;
        }
    };
    let side = |blob: git::Blob| match blob {
        git::Blob::Absent => Ok(None),
        git::Blob::TooLarge => Err(()),
        git::Blob::Bytes(bytes) => Picture::new(bytes).map(Some).ok_or(()),
    };
    match (side(old), side(new)) {
        (Ok(None), Ok(None)) | (Err(()), _) | (_, Err(())) => FileBody::Binary,
        (Ok(old), Ok(new)) => FileBody::Image { old, new },
    }
}

/// The pictures `files` show, to let go of once no review shows them.
pub(crate) fn doc_pictures(files: &[DocFile]) -> impl Iterator<Item = &Picture> {
    files
        .iter()
        .flat_map(|file| match &file.body {
            FileBody::Image { old, new } => [old.as_ref(), new.as_ref()],
            _ => [None, None],
        })
        .flatten()
}

/// Lets go of the copies of `gone`'s pictures that `kept` does not show.
pub(crate) fn release_pictures<'a>(
    gone: impl Iterator<Item = &'a Picture>,
    kept: &[&Picture],
    cx: &mut gpui::App,
) {
    for picture in gone {
        if !kept.iter().any(|k| k.bytes == picture.bytes) {
            crate::ui::thumbnail::release_bytes(&picture.bytes, PICTURE_EDGE, cx);
        }
    }
}

enum Loaded {
    Review(Vec<DiffFile>),
    Custom(Vec<DocFile>),
}

// The custom renderer can explain oversized and binary files, including
// native image pairs. Never silently omit an unsupported file from a review.
fn review_files(text: &str) -> Option<Vec<DiffFile>> {
    if text.len() > git::MAX_PATCH_BYTES {
        return None;
    }
    let files = DiffFile::parse(text).ok()?;
    let mut paths = HashSet::new();
    if files.is_empty()
        || files.iter().any(|f| {
            f.is_binary() || f.is_truncated() || !f.has_changes() || !paths.insert(f.path().clone())
        })
    {
        return None;
    }
    Some(files)
}

/// Lists the tab's files and reads their diffs, a few at a time.
fn load_doc(tab: &PaneTab, store: &CheckpointStore) -> Result<Loaded, String> {
    let (cwd, entries) = entries_for(tab, store)?;
    let mut buckets: Vec<Vec<_>> = (0..LOAD_THREADS).map(|_| Vec::new()).collect();
    for (ix, entry) in entries.into_iter().enumerate() {
        buckets[ix % LOAD_THREADS].push((ix, entry));
    }
    enum LoadedFile {
        Review {
            entry: Entry,
            file: Box<DiffFile>,
            patch: String,
        },
        Custom(DocFile),
    }
    let read = |entry: Entry| {
        if let EntrySource::Git(DiffSource::Commit(sha)) = &entry.source
            && let Ok(patch) = git::commit_patch(&cwd, &entry.path, sha)
        {
            if let Some(mut files) = review_files(&patch)
                && files.len() == 1
                && files[0].path().as_str() == entry.path
            {
                return LoadedFile::Review {
                    entry,
                    file: Box::new(files.remove(0)),
                    patch,
                };
            }
            return LoadedFile::Custom(load_file(&cwd, entry, store, Some(&patch)));
        }
        LoadedFile::Custom(load_file(&cwd, entry, store, None))
    };
    let mut loaded = std::thread::scope(|scope| {
        let workers: Vec<_> = buckets
            .into_iter()
            .map(|bucket| {
                scope.spawn(move || {
                    bucket
                        .into_iter()
                        .map(|(ix, entry)| (ix, read(entry)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut loaded = Vec::new();
        for worker in workers {
            loaded.extend(
                worker
                    .join()
                    .map_err(|_| "Loading a diff failed".to_owned())?,
            );
        }
        Ok::<_, String>(loaded)
    })?;
    loaded.sort_by_key(|(ix, _)| *ix);
    if !loaded.is_empty()
        && loaded
            .iter()
            .all(|(_, file)| matches!(file, LoadedFile::Review { .. }))
    {
        return Ok(Loaded::Review(
            loaded
                .into_iter()
                .filter_map(|(_, file)| match file {
                    LoadedFile::Review { file, .. } => Some(*file),
                    LoadedFile::Custom(_) => None,
                })
                .collect(),
        ));
    }
    // A mixed commit needs one shared scroll and selection surface.
    Ok(Loaded::Custom(
        loaded
            .into_iter()
            .map(|(_, file)| match file {
                LoadedFile::Custom(custom) => custom,
                LoadedFile::Review { entry, patch, .. } => {
                    load_file(&cwd, entry, store, Some(&patch))
                }
            })
            .collect(),
    ))
}

#[cfg(feature = "snapshot")]
pub(crate) fn sample_review(cx: &mut gpui::App) -> DiffDoc {
    let mut doc = DiffDoc::new(None, true);
    let patch = "diff --git a/cart.rs b/cart.rs
--- a/cart.rs
+++ b/cart.rs
@@ -1,3 +1,3 @@
 fn total() {
-    charge(1);
+    charge(count);
 }
";
    doc.install_review(review_files(patch).expect("valid sample patch"), cx);
    doc
}

#[cfg(test)]
#[test]
fn kit_review_keeps_paths_counts_and_rejects_repeated_files() {
    let patch = "diff --git a/cart.rs b/cart.rs
--- a/cart.rs
+++ b/cart.rs
@@ -1 +1 @@
-old
+new
";
    let files = review_files(patch).unwrap();
    assert_eq!(files[0].path().as_str(), "cart.rs");
    assert_eq!((files[0].additions(), files[0].deletions()), (1, 1));
    assert!(review_files(&patch.repeat(2)).is_none());
    assert!(review_files("not a patch").is_none());
}

#[cfg(test)]
#[test]
fn a_review_of_another_tree_opens_files_by_their_full_path() {
    assert_eq!(editor_path(None, "src/a.rs"), "src/a.rs");
    assert_eq!(editor_path(Some("/w/fix/"), "src/a.rs"), "/w/fix/src/a.rs");
}

/// Where an Inbox pull request's review is kept in `diff_docs`; no file
/// pane tab has such a key.
pub(crate) const PR_DOC_PREFIX: &str = "pr-diff:";

/// The review of `item` as it was last updated: an update makes a new key.
pub(crate) fn pr_doc_key(item: &crate::work_items::WorkItem) -> String {
    format!("{PR_DOC_PREFIX}{}@{}", item.key(), item.updated_at)
}

/// A pull request's patch as review files: its hunks as GitHub cut them.
fn pr_doc_files(text: &str) -> Vec<DocFile> {
    git::split_patch(text)
        .into_iter()
        .map(|file| {
            let label = match &file.old_path {
                Some(old) if *old != file.path => format!("{old} → {}", file.path),
                _ => file.path.clone(),
            };
            let (mut additions, mut deletions) = (0, 0);
            let body = if file.diff.binary {
                FileBody::Binary
            } else if file.diff.too_large {
                FileBody::TooLarge
            } else {
                let unified = diff_model::build_hunks(file.diff.lines);
                (additions, deletions) = (unified.additions, unified.deletions);
                if unified.blocks.is_empty() {
                    FileBody::Empty(if file.old_path.is_some() {
                        "File renamed without changes"
                    } else {
                        "No textual diff"
                    })
                } else {
                    FileBody::Diff(unified.blocks)
                }
            };
            DocFile {
                id: file.path.clone(),
                path: file.path,
                label,
                side: None,
                additions,
                deletions,
                body,
            }
        })
        .collect()
}

impl BenCodeApp {
    /// Opens `key`'s review, loading it the first time.
    pub(crate) fn ensure_diff_doc(
        &mut self,
        key: &str,
        focus: Option<DocFocus>,
        cx: &mut Context<Self>,
    ) {
        match self.diff_docs.get_mut(key) {
            Some(doc) => {
                if focus.is_some() {
                    doc.focus = focus;
                    if doc.status == DocStatus::Ready {
                        doc.scroll_to_focus(cx);
                    }
                }
            }
            None => {
                self.diff_docs
                    .insert(key.to_string(), DiffDoc::new(focus, self.diff_split));
                self.load_diff_doc(key, cx);
            }
        }
    }

    /// Re-reads a review; a newer read wins over a slower older one.
    pub(crate) fn load_diff_doc(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.file_pane.get(key).cloned() else {
            return;
        };
        let Some(doc) = self.diff_docs.get_mut(key) else {
            return;
        };
        doc.generation += 1;
        let generation = doc.generation;
        let store = self.checkpoints.store.clone();
        let task = cx
            .background_executor()
            .spawn(async move { load_doc(&tab, &store) });
        self.land_diff_doc(key, generation, task, cx);
    }

    /// Puts what a load read into review `key`, unless a newer load started.
    fn land_diff_doc(
        &mut self,
        key: &str,
        generation: u64,
        task: gpui::Task<Result<Loaded, String>>,
        cx: &mut Context<Self>,
    ) {
        let key = key.to_string();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |app, cx| {
                let Some(doc) = app.diff_docs.get_mut(&key) else {
                    return;
                };
                if doc.generation != generation {
                    return;
                }
                // A reload that changed nothing keeps the selection.
                let rows_changed = match result {
                    Ok(Loaded::Review(files)) => {
                        let review = doc.install_review(files, cx);
                        let observe_key = key.clone();
                        doc.review_observer = Some(cx.observe(&review, move |this, _, cx| {
                            this.redraw_diff_doc(&observe_key, cx);
                        }));
                        true
                    }
                    Ok(Loaded::Custom(files)) => {
                        doc.review = None;
                        doc.review_observer = None;
                        doc.review_colors = None;
                        let kept: Vec<&Picture> = doc_pictures(&files).collect();
                        release_pictures(doc_pictures(&doc.files), &kept, cx);
                        let rows_changed = match changed_files(&doc.files, &files) {
                            None => {
                                // MonoCode `initialExpansion = "all"`.
                                doc.open = files.iter().map(|f| f.id.clone()).collect();
                                doc.reveals.clear();
                                doc.files = files;
                                doc.rebuild();
                                true
                            }
                            // The same files: only the changed ones get new
                            // rows, so the others keep their measured heights.
                            Some(changed) => {
                                doc.files = files;
                                for &ix in &changed {
                                    doc.rebuild_file(ix);
                                }
                                !changed.is_empty()
                            }
                        };
                        let was_ready = doc.status == DocStatus::Ready;
                        doc.status = DocStatus::Ready;
                        doc.scroll_to_focus(cx);
                        rows_changed || !was_ready
                    }
                    Err(err) => {
                        log::error!("could not load {key}: {err}");
                        doc.status = DocStatus::Failed(err);
                        true
                    }
                };
                if rows_changed {
                    app.forget_diff_selection(Some(&key), cx);
                }
                app.redraw_diff_doc(&key, cx);
            });
            if let Err(err) = landed {
                log::debug!("diff loaded after app drop: {err:#}");
            }
        })
        .detach();
    }

    pub(crate) fn redraw_diff_doc(&self, key: &str, cx: &mut gpui::App) {
        use crate::ui::region::Region;
        let region = if key.starts_with(PR_DOC_PREFIX) {
            Region::Surface
        } else {
            Region::FilePane
        };
        self.redraw_regions(&[region], cx);
    }

    /// Opens pull request `item`'s review for the Inbox, reading it the
    /// first time and again once the item was updated. Only the one shown
    /// is kept.
    pub(crate) fn ensure_pr_diff_doc(
        &mut self,
        item: &crate::work_items::WorkItem,
        cx: &mut Context<Self>,
    ) {
        let key = pr_doc_key(item);
        let stale = (self.diff_docs.keys())
            .filter(|k| k.starts_with(PR_DOC_PREFIX) && **k != key)
            .cloned()
            .collect();
        self.forget_diff_docs(stale, cx);
        if self.diff_docs.contains_key(&key) {
            return;
        }
        let mut doc = DiffDoc::new(None, self.diff_split);
        doc.generation = 1;
        self.diff_docs.insert(key.clone(), doc);
        let (project, repo, number) = (item.project.clone(), item.repo.clone(), item.number);
        let task = cx.background_executor().spawn(async move {
            let text = crate::github::pr_diff(std::path::Path::new(&project), &repo, number)?;
            Ok(review_files(&text)
                .map_or_else(|| Loaded::Custom(pr_doc_files(&text)), Loaded::Review))
        });
        self.land_diff_doc(&key, 1, task, cx);
    }

    /// Drops reviews no longer shown, and the pictures only they held.
    pub(crate) fn forget_diff_docs(&mut self, keys: Vec<String>, cx: &mut gpui::App) {
        for key in keys {
            if let Some(doc) = self.diff_docs.remove(&key) {
                release_pictures(doc_pictures(&doc.files), &[], cx);
            }
        }
    }

    /// The working tree moved: reviews of it read the new state.
    pub(crate) fn reload_working_tree_docs(&mut self, of_cwd: &str, cx: &mut Context<Self>) {
        let keys: Vec<String> = self
            .file_pane
            .entries()
            .iter()
            .filter(|e| match &e.tab {
                PaneTab::Review { cwd, .. } | PaneTab::Changes { cwd, .. } => cwd == of_cwd,
                _ => false,
            })
            .map(|e| e.tab.key())
            .filter(|key| self.diff_docs.contains_key(key))
            .collect();
        for key in keys {
            self.load_diff_doc(&key, cx);
        }
    }

    /// Changes review `key`'s rows: a selection made by row is dropped.
    fn with_doc(&mut self, key: &str, cx: &mut Context<Self>, f: impl FnOnce(&mut DiffDoc)) {
        if let Some(doc) = self.diff_docs.get_mut(key) {
            f(doc);
            self.forget_diff_selection(Some(key), cx);
            self.redraw_diff_doc(key, cx);
        }
    }

    fn toggle_diff_file(&mut self, key: &str, ix: usize, cx: &mut Context<Self>) {
        self.with_doc(key, cx, |doc| {
            let Some(id) = doc.files.get(ix).map(|f| f.id.clone()) else {
                return;
            };
            if !doc.open.remove(&id) {
                doc.open.insert(id);
            }
            doc.rebuild_file(ix);
        });
    }

    fn set_all_diff_files(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        if let Some(review) = self.diff_docs.get(key).and_then(|d| d.review.as_ref()) {
            review.update(cx, |state, cx| state.set_all_files_collapsed(!open, cx));
            self.redraw_diff_doc(key, cx);
            return;
        }
        self.with_doc(key, cx, |doc| {
            doc.open = if open {
                doc.files.iter().map(|f| f.id.clone()).collect()
            } else {
                HashSet::new()
            };
            doc.rebuild();
        });
    }

    fn reveal_diff_fold(
        &mut self,
        key: &str,
        ix: usize,
        fold: usize,
        how: Expand,
        cx: &mut Context<Self>,
    ) {
        self.with_doc(key, cx, |doc| {
            let Some(file) = doc.files.get(ix) else {
                return;
            };
            let FileBody::Diff(blocks) = &file.body else {
                return;
            };
            let total = blocks
                .iter()
                .find_map(|b| match b {
                    Block::Fold { id, lines } if *id == fold => Some(lines.len()),
                    _ => None,
                })
                .unwrap_or(0);
            let slot = doc.reveals.entry((file.id.clone(), fold)).or_default();
            *slot = diff_model::expand(*slot, total, how);
            doc.rebuild_file(ix);
        });
    }

    /// Scrolls the lines of file `ix` sideways by `by`, as far as its
    /// longest line reaches.
    fn scroll_diff_file_sideways(
        &mut self,
        key: &str,
        ix: usize,
        by: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.diff_docs.get_mut(key) else {
            return;
        };
        let Some(id) = doc.files.get(ix).map(|file| file.id.clone()) else {
            return;
        };
        let text_system = window.text_system();
        let font = text_system.resolve_font(&gpui::font(cx.theme().mono_family.clone()));
        let advance = match text_system.em_advance(font, px(LINE_TEXT)) {
            Ok(advance) => advance,
            Err(err) => {
                log::debug!("diff: no advance for the code font: {err:#}");
                return;
            }
        };
        // A lane (half the row, side by side) less its `w-12` gutter and
        // the text's `px-3` on each side.
        let rem = window.rem_size();
        // The list's box already stops at the scrollbar's track.
        let row = doc.list.viewport_bounds().size.width;
        let lane = if doc.side_by_side() { row / 2.0 } else { row };
        let room = lane - rem * 4.5;
        let reach = (advance * doc.widest_line(ix) as f32 - room).max(Pixels::ZERO);
        let before = doc.side_scroll.get(&id).copied().unwrap_or_default();
        let after = (before + by).clamp(Pixels::ZERO, reach);
        if after != before {
            doc.side_scroll.insert(id, after);
            self.redraw_diff_doc(key, cx);
        }
    }

    /// The review of the active tab, or its loading / error state.
    pub(crate) fn render_diff_doc(&self, key: &str, cx: &Context<Self>) -> AnyElement {
        let body = self.render_diff_contents(key, cx);
        let Some(tab) = self.file_pane.get(key) else {
            return body;
        };
        let Some((title, location, cwd)) = self.diff_scope(tab, cx) else {
            return body;
        };
        let location = if matches!(tab, PaneTab::SessionChanges { .. }) {
            format!("Thread changes · {location}")
        } else {
            location
        };
        let colors = &cx.theme().colors;
        gpui::component::v_flex()
            .size_full()
            .min_h_0()
            .child(
                div()
                    .id(SharedString::from(format!("diff-scope-{key}")))
                    .flex_none()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .tooltip(Tooltip::text(format!("{title}\n{cwd}")))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(Text::Base.px())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.fg)
                            .child(Ellipsis::new(title)),
                    )
                    .child(
                        div()
                            .mt_0p5()
                            .truncate()
                            .text_size(Text::Sm.px())
                            .text_color(colors.fg.ink(Ink::Secondary))
                            .child(location),
                    ),
            )
            .child(div().flex_1().min_h_0().overflow_hidden().child(body))
            .into_any_element()
    }

    fn render_diff_contents(&self, key: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.colors.fg;
        let centered = || {
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
        };
        let Some(doc) = self.diff_docs.get(key) else {
            return centered().into_any_element();
        };
        match &doc.status {
            DocStatus::Loading => {
                return centered()
                    .child(crate::ui::spinner::spinning_icon(
                        IconName::LoaderCircle,
                        IconSize::Sm,
                        fg.ink(Ink::Muted),
                        cx,
                    ))
                    .into_any_element();
            }
            DocStatus::Failed(err) => {
                let what = if key.starts_with("commit:") {
                    "commit"
                } else if key.starts_with("session-changes:") {
                    "session changes"
                } else if key.starts_with(PR_DOC_PREFIX) {
                    "the pull request’s changes"
                } else {
                    "changes"
                };
                return centered()
                    .flex_col()
                    .p_6()
                    .gap_1()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(IconSize::Md)
                            .color(theme.colors.danger),
                    )
                    .child(
                        div()
                            .mt_2()
                            .text_size(Text::Md.px())
                            .text_color(fg)
                            .child(format!("Couldn’t load {what}")),
                    )
                    .child(
                        div()
                            .text_size(Text::Base.px())
                            .text_color(fg.ink(Ink::Secondary))
                            .child(err.clone()),
                    )
                    .into_any_element();
            }
            DocStatus::Ready => {}
        }
        if doc.file_count(cx) == 0 {
            return div()
                .px_4()
                .py_6()
                .text_size(Text::Md.px())
                .text_color(fg.ink(Ink::Muted))
                .child("No file changes")
                .into_any_element();
        }
        // The file whose rows are at the top keeps its header pinned there.
        let top = doc.list.logical_scroll_top();
        let pinned = doc
            .rows
            .get(top.item_ix)
            .filter(|row| !matches!(row, DocRow::Header(_)) || top.offset_in_item > px(0.0))
            .map(DocRow::file)
            .filter(|f| doc.open.contains(&doc.files[*f].id));
        let rows_key = key.to_string();
        let gutter = scrollbar::gutter(&doc.list);
        // Whether two lanes fit is known once the rows' box is laid out.
        let probe = {
            let app = cx.entity().downgrade();
            let (key, was) = (key.to_string(), doc.wide);
            canvas(
                move |bounds, _, cx| {
                    let wide = scale::logical(bounds.size.width) >= SPLIT_MIN_WIDTH;
                    if wide == was {
                        return;
                    }
                    cx.defer(move |cx| {
                        // Only a change of layout moves the rows.
                        let set = app.update(cx, |this, cx| {
                            let Some(doc) = this.diff_docs.get_mut(&key) else {
                                return;
                            };
                            if doc.set_wide(wide, cx) {
                                this.forget_diff_selection(Some(&key), cx);
                            }
                            this.redraw_diff_doc(&key, cx);
                        });
                        if let Err(err) = set {
                            log::debug!("diff measured after app drop: {err:#}");
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full()
        };
        if let Some(review) = &doc.review {
            let elsewhere = (self.file_pane.get(key).and_then(PaneTab::cwd))
                .filter(|cwd| *cwd != self.workspace(cx).cwd)
                .map(str::to_string);
            let app = cx.entity().downgrade();
            let open_file = move |file: &DiffFile, _: &mut Window, _: &mut gpui::App| {
                let path = editor_path(elsewhere.as_deref(), file.path());
                let app = app.clone();
                header_button(
                    SharedString::from(format!("diff-open-{}", file.path())),
                    IconName::FileCode,
                    "Open file",
                )
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let opened =
                        app.update(cx, |this, cx| this.open_file_in_editor(&path, window, cx));
                    if let Err(err) = opened {
                        log::debug!("review file opened after app drop: {err:#}");
                    }
                })
            };
            return gpui::component::v_flex()
                .size_full()
                .min_h_0()
                .child(self.render_doc_bar(key, doc, cx))
                .child(
                    div().relative().flex_1().min_h_0().child(probe).child(
                        Diff::new(review)
                            .sticky_header(true)
                            .syntax_highlight(true)
                            .render_header_suffix(open_file)
                            .size_full(),
                    ),
                )
                .into_any_element();
        }
        gpui::component::v_flex()
            .size_full()
            .min_h_0()
            .child(self.render_doc_bar(key, doc, cx))
            .child(
                self.with_diff_selection(div().relative().flex_1().min_h_0(), key, cx)
                    .child(probe)
                    // A `list` lays its rows out across its whole width,
                    // padding or not: the box keeps them, like the pinned
                    // header, off the scrollbar's track.
                    .child(
                        div().size_full().pr(gutter).child(
                            list(
                                doc.list.clone(),
                                cx.processor(move |this, ix: usize, _, cx| {
                                    this.render_doc_row(&rows_key, ix, cx)
                                }),
                            )
                            .size_full(),
                        ),
                    )
                    .children(pinned.map(|f| {
                        div()
                            .id(SharedString::from(format!("diff-pinned-box-{key}-{f}")))
                            .absolute()
                            .top_0()
                            .left_0()
                            .right(gutter)
                            .child(self.render_doc_header(key, doc, f, true, cx))
                    }))
                    .child(ScrollBar::new(
                        SharedString::from(format!("diff-scrollbar-{key}")),
                        &doc.list,
                    )),
            )
            .into_any_element()
    }

    /// MonoCode's `h-8` bar: the file count, totals, expand and collapse all.
    fn render_doc_bar(&self, key: &str, doc: &DiffDoc, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let fg = colors.fg;
        // A single-file working-tree review can list its staged and
        // unstaged patches separately.
        let count = if matches!(
            self.file_pane.get(key),
            Some(PaneTab::Review { side: None, .. })
        ) {
            1
        } else {
            doc.file_count(cx)
        };
        let (additions, deletions) = doc.review.as_ref().map_or_else(
            || doc.totals(),
            |r| {
                r.read(cx)
                    .files()
                    .iter()
                    .fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions()))
            },
        );
        let button = |id: &str, icon: Icon, tip: &'static str, enabled: bool| {
            IconButton::new(SharedString::from(format!("{id}-{key}")), icon)
                .side(px(26.0))
                .icon_size(IconSize::Sm)
                .muted()
                .disabled(!enabled)
                .tooltip(tip)
        };
        let split = doc.split;
        let expand_key = key.to_string();
        let collapse_key = key.to_string();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2p5()
            .h(px(34.0))
            .px_3()
            .text_size(Text::Sm.px())
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg.ink(Ink::Muted))
                    .child(if count == 1 {
                        "1 file".to_string()
                    } else {
                        format!("{count} files")
                    }),
            )
            .child(
                diff_counts(additions, deletions, crate::ui::appearance::diff_colors(cx))
                    .text_size(Text::Sm.px()),
            )
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        button(
                            "diff-layout",
                            Icon::new(if split {
                                IconName::Rows2
                            } else {
                                IconName::Columns2
                            }),
                            match (split, doc.wide) {
                                (false, _) => "Show side by side",
                                (true, true) => "Show unified",
                                (true, false) => "Show unified (side by side needs a wider pane)",
                            },
                            true,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.set_diff_split(!split, cx)),
                        ),
                    )
                    .child(
                        button(
                            "diff-expand-all",
                            ExtraIcon::UnfoldVertical.icon(),
                            "Expand all files",
                            true,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_all_diff_files(&expand_key, true, cx)
                        })),
                    )
                    .child({
                        let enabled = doc.review.is_some() || !doc.open.is_empty();
                        button(
                            "diff-collapse-all",
                            ExtraIcon::FoldVertical.icon(),
                            "Collapse all files",
                            enabled,
                        )
                        .when(enabled, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.set_all_diff_files(&collapse_key, false, cx)
                            }))
                        })
                    }),
            )
    }

    fn render_doc_row(&self, key: &str, ix: usize, cx: &Context<Self>) -> AnyElement {
        let Some(doc) = self.diff_docs.get(key) else {
            return div().into_any_element();
        };
        let Some(row) = doc.rows.get(ix) else {
            return div().into_any_element();
        };
        match row {
            DocRow::Header(f) => self
                .render_doc_header(key, doc, *f, false, cx)
                .into_any_element(),
            DocRow::Line(f, line) => doc
                .lane(
                    *f,
                    Some(line),
                    line.number(),
                    self.diff_seg_ctx(key, Lane::Unified, ix, &doc.list, cx),
                    cx,
                )
                .w_full()
                .on_scroll(self.side_scroll_listener(key, *f, cx))
                .into_any_element(),
            // Both lanes scroll sideways together, so a pair stays aligned.
            DocRow::Pair { file, old, new } => {
                let lane = |line: &Option<Line>, number: Option<u32>, lane: Lane| {
                    let seg = self.diff_seg_ctx(key, lane, ix, &doc.list, cx);
                    doc.lane(*file, line.as_ref(), number, seg, cx)
                        .flex_1()
                        .min_w_0()
                };
                div()
                    .flex()
                    .w_full()
                    .child(
                        lane(old, old.as_ref().and_then(|line| line.old), Lane::Old)
                            .border_r_1()
                            .border_color(cx.theme().colors.border),
                    )
                    .child(lane(new, new.as_ref().and_then(|line| line.new), Lane::New))
                    .on_scroll(self.side_scroll_listener(key, *file, cx))
                    .into_any_element()
            }
            DocRow::Fold { file, id, hidden } => self.render_fold(key, *file, *id, *hidden, cx),
            DocRow::Gap(_, header) => {
                let fg = cx.theme().colors.fg;
                gpui::component::h_flex()
                    .w_full()
                    .h(px(LINE_HEIGHT + 4.0))
                    .bg(fg.fill(Fill::Faint))
                    .font_family(cx.theme().mono_family.clone())
                    .text_size(Text::Sm.px())
                    .text_color(fg.ink(Ink::Muted))
                    .child(div().w_12().flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .truncate()
                            .child(header.clone()),
                    )
                    .into_any_element()
            }
            DocRow::Image(f) => render_picture_pair(&doc.files[*f], cx),
            DocRow::Mixed(f) => {
                let Some(cwd) = self.file_pane.get(key).and_then(PaneTab::cwd) else {
                    return div().into_any_element();
                };
                let tab = PaneTab::Review {
                    cwd: cwd.to_string(),
                    path: doc.files[*f].path.clone(),
                    side: None,
                };
                const MIXED: &str = "This file changed between the thread’s edits. \
                    The exact lines from this thread are unavailable.";
                let button_id = SharedString::from(format!("diff-working-tree-{key}-{f}"));
                let open = cx.listener(move |this, _, _, cx| {
                    this.open_pane_tab(tab.clone(), true, cx);
                });
                div()
                    .px_4()
                    .py_3()
                    .text_size(Text::Base.px())
                    .text_color(cx.theme().colors.fg.ink(Ink::Body))
                    .child(MIXED)
                    .child(
                        div().flex().mt_2().child(
                            Button::new(button_id, "View working-tree diff")
                                .variant(ButtonVariant::Subtle)
                                .size(ControlSize::Sm)
                                .on_click(open),
                        ),
                    )
                    .into_any_element()
            }
            DocRow::Message(_, text) => div()
                .px_4()
                .py_4()
                .text_size(Text::Base.px())
                .text_color(cx.theme().colors.fg.ink(Ink::Muted))
                .child(text.clone())
                .into_any_element(),
        }
    }

    /// A sideways wheel over file `ix`'s lines scrolls them.
    fn side_scroll_listener(
        &self,
        key: &str,
        ix: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&ScrollEvent, &mut Window, &mut gpui::App) + 'static {
        let key = key.to_string();
        cx.listener(move |this, event: &ScrollEvent, window, cx| {
            let delta = event.delta.pixel_delta(window.line_height());
            // An up-and-down gesture is the list's.
            if delta.x.abs() > delta.y.abs() {
                cx.stop_propagation();
                this.scroll_diff_file_sideways(&key, ix, -delta.x, window, cx);
            }
        })
    }

    /// MonoCode `FileSection` header: chevron, icon, path, counts, and on
    /// the unstaged side Discard and Stage.
    fn render_doc_header(
        &self,
        key: &str,
        doc: &DiffDoc,
        ix: usize,
        pinned: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let fg = colors.fg;
        let file = &doc.files[ix];
        let expanded = doc.open.contains(&file.id);
        let busy = self.changes_ui.busy.is_some();
        let toggle_key = key.to_string();
        let name = file
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&file.path)
            .to_string();
        // Stage and Discard act on the open workspace's tree only.
        let tab_cwd = self.file_pane.get(key).and_then(PaneTab::cwd);
        let live = tab_cwd == Some(self.workspace(cx).cwd.as_str());
        let open_path = editor_path(tab_cwd.filter(|_| !live), &file.path);
        let unstaged = live && file.side == Some(Side::Unstaged);
        let busy_here = matches!(&self.changes_ui.busy, Some(Busy::File(p)) if *p == file.path);
        let prefix = if pinned { "diff-pinned" } else { "diff" };
        let (dir, base) = match file.label.rsplit_once('/') {
            Some((dir, base)) => (Some(dir.to_string()), base.to_string()),
            None => (None, file.label.clone()),
        };
        let pinned_backdrop = if theme.is_dark() {
            colors.bg.opacity(0.92)
        } else {
            colors.surface
        };
        let action_btn = |id: SharedString, icon: IconName, tip: &'static str, enabled: bool| {
            header_button(id, icon, tip).disabled(!enabled)
        };
        div()
            .px_2()
            .py_1()
            .when(!pinned && ix > 0, |el| el.pt_2())
            .when(pinned, |el| el.bg(pinned_backdrop))
            .child(
                gpui::component::h_flex()
                    .gap_1()
                    .h(px(32.0))
                    .px_2p5()
                    .rounded(px(8.0))
                    .bg(fg.fill(Fill::Hover))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "{prefix}-file-{key}-{}",
                                file.id
                            )))
                            .aria_expanded(expanded)
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .tooltip(Tooltip::text(file.label.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_diff_file(&toggle_key, ix, cx)
                            }))
                            .child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(IconSize::Xs)
                                .color(fg.ink(Ink::Muted)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .child(FileIcon::file(&name).size(IconSize::Sm)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_baseline()
                                    .gap_1p5()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(Text::Base.px())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(fg)
                                            .child(base),
                                    )
                                    .children(dir.map(|dir| {
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(Text::Sm.px())
                                            .text_color(fg.ink(Ink::Muted))
                                            .child(dir)
                                    })),
                            )
                            .child(if file.body == FileBody::Mixed {
                                div()
                                    .flex_none()
                                    .text_size(Text::Sm.px())
                                    .text_color(colors.warning)
                                    .child("Mixed changes")
                                    .into_any_element()
                            } else {
                                diff_counts(
                                    file.additions,
                                    file.deletions,
                                    crate::ui::appearance::diff_colors(cx),
                                )
                                .flex_none()
                                .text_size(Text::Sm.px())
                                .into_any_element()
                            }),
                    )
                    .child(
                        action_btn(
                            SharedString::from(format!("{prefix}-open-{key}-{}", file.id)),
                            IconName::FileCode,
                            "Open file",
                            true,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_file_in_editor(&open_path, window, cx)
                            },
                        )),
                    )
                    .when(unstaged, |el| {
                        let discard_path = file.path.clone();
                        let stage_path = file.path.clone();
                        el.child(
                            action_btn(
                                SharedString::from(format!("{prefix}-discard-{key}-{}", file.id)),
                                IconName::Undo2,
                                "Discard file",
                                !busy,
                            )
                            .when(!busy, |el| {
                                el.on_click(cx.listener(move |this, _, _, cx| {
                                    this.file_action(discard_path.clone(), Side::Unstaged, true, cx)
                                }))
                            }),
                        )
                        .child(
                            action_btn(
                                SharedString::from(format!("{prefix}-stage-{key}-{}", file.id)),
                                IconName::Plus,
                                "Stage file",
                                !(busy || busy_here),
                            )
                            .when(!busy, |el| {
                                el.on_click(cx.listener(move |this, _, _, cx| {
                                    this.file_action(stage_path.clone(), Side::Unstaged, false, cx)
                                }))
                            }),
                        )
                    }),
            )
    }

    /// MonoCode `FoldBar`: reveal twenty lines up or down, or all of them.
    fn render_fold(
        &self,
        key: &str,
        file: usize,
        fold: usize,
        hidden: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let fg = theme.colors.fg;
        let arrow = |dir: &str, icon: IconName, tip: &'static str, how: Expand| {
            let key = key.to_string();
            div()
                .id(SharedString::from(format!(
                    "fold-{dir}-{key}-{file}-{fold}"
                )))
                .size(px(20.0))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(fg.fill(Fill::Hover)))
                .tooltip(Tooltip::text(tip))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.reveal_diff_fold(&key, file, fold, how, cx)
                }))
                .child(Icon::new(icon).size(IconSize::Xs).color(fg.ink(Ink::Muted)))
        };
        let all_key = key.to_string();
        gpui::component::h_flex()
            .gap_1()
            .w_full()
            .h(px(FOLD_HEIGHT))
            .px_2()
            .bg(fg.fill(Fill::Selected))
            .child(arrow(
                "up",
                IconName::ChevronUp,
                "Expand upward",
                Expand::Up,
            ))
            .child(arrow(
                "down",
                IconName::ChevronDown,
                "Expand downward",
                Expand::Down,
            ))
            .child(
                div()
                    .id(SharedString::from(format!("fold-all-{key}-{file}-{fold}")))
                    .flex_1()
                    .min_w_0()
                    .py_1()
                    .cursor_pointer()
                    .font_family(theme.mono_family.clone())
                    .text_size(Text::Sm.px())
                    .text_color(fg.ink(Ink::Muted))
                    .hover(|s| s.text_color(fg.ink(Ink::Body)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reveal_diff_fold(&all_key, file, fold, Expand::All, cx)
                    }))
                    .child(format!(
                        "{hidden} unmodified {}",
                        if hidden == 1 { "line" } else { "lines" }
                    )),
            )
            .into_any_element()
    }
}

/// MonoCode `opacity-70` on an unchanged line, its colours included.
fn strength(kind: LineKind) -> f32 {
    if kind == LineKind::Context { 0.7 } else { 1.0 }
}

/// A line's syntax colours (MonoCode `renderLineText`), each at `strength`
/// of its own.
fn line_highlights(
    text: &str,
    syntax: Syntax,
    strength: f32,
    cx: &gpui::App,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if text.len() > HIGHLIGHT_MAX_LEN {
        return Vec::new();
    }
    let mut spans: Vec<(Range<usize>, Hsla)> = match syntax {
        Syntax::Plain => return Vec::new(),
        Syntax::Json => json_highlights(text, cx),
        Syntax::Code | Syntax::HashComments => code_highlights(text, cx),
    }
    .into_iter()
    .map(|(range, highlight)| (range, highlight.color))
    .collect();
    if syntax == Syntax::HashComments
        && let Some(at) =
            diff_model::hash_comment_start(text, spans.iter().map(|(range, _)| range.clone()))
    {
        spans.retain(|(range, _)| range.end <= at);
        spans.push((at..text.len(), cx.theme().colors.syntax.comment));
    }
    spans
        .into_iter()
        .map(|(range, color)| {
            (
                range,
                HighlightStyle {
                    color: Some(color.opacity(strength)),
                    ..HighlightStyle::default()
                },
            )
        })
        .collect()
}

/// MonoCode `DiffLineRow`: a tinted gutter number, then the text, in the
/// chosen diff palette (`bg-diff-*-bg`, `bg-diff-*-gutter`, `text-diff-*-fg`).
/// The text starts `scrolled` to the left of its lane; the gutter stays.
/// The caller gives the row its width.
pub(crate) fn render_line(
    line: &Line,
    number: Option<u32>,
    syntax: Syntax,
    scrolled: Pixels,
    cx: &gpui::App,
) -> gpui::Div {
    thread_local! {
        static LINE_HIGHLIGHTS: RefCell<HighlightCache> = RefCell::new(HighlightCache::default());
    }
    let text = (!line.text.is_empty()).then(|| {
        let highlights =
            LINE_HIGHLIGHTS.with(|cache| cache.borrow_mut().get(&line.text, syntax, line.kind, cx));
        StyledText::new(SharedString::from(line.text.clone()))
            .with_highlights(highlights)
            .into_any_element()
    });
    line_row(line, number, text, scrolled, cx)
}

/// `render_line` with its text already built: `None` for a blank line.
fn line_row(
    line: &Line,
    number: Option<u32>,
    text: Option<AnyElement>,
    scrolled: Pixels,
    cx: &gpui::App,
) -> gpui::Div {
    let theme = cx.theme();
    let colors = &theme.colors;
    let fg = colors.fg;
    let diff = crate::ui::appearance::diff_colors(cx);
    // (row, gutter, number)
    let (tint, number_color): (Option<(Hsla, Hsla)>, Hsla) = match line.kind {
        LineKind::Add => (Some((diff.add_bg, diff.add_gutter)), diff.add_fg),
        LineKind::Del => (Some((diff.del_bg, diff.del_gutter)), diff.del_fg),
        LineKind::Context => (None, fg.ink(Ink::Faint)),
    };
    gpui::component::h_flex()
        .h(px(LINE_HEIGHT))
        .overflow_hidden()
        .when_some(tint, |el, (row, _)| el.bg(row))
        .font_family(theme.mono_family.clone())
        .child(
            div()
                .w_12()
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .pr_2()
                // The gutter lies on the row's tint; together they make
                // the gutter's own strength.
                .when_some(tint, |el, (row, gutter)| {
                    el.bg(gutter.opacity(1.0 - (1.0 - gutter.a) / (1.0 - row.a)))
                })
                .text_size(Text::Sm.px())
                .text_color(number_color)
                .children(number.map(|n| n.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px_3()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_size(px(LINE_TEXT))
                // The text fills the row's height, so a drag down the
                // lines never falls between them.
                .line_height(px(LINE_HEIGHT))
                .text_color(fg.opacity(0.8 * strength(line.kind)))
                .map(|el| match text {
                    None => el.child(" "),
                    // A box of its own only for text moved out of its lane.
                    Some(text) if scrolled > Pixels::ZERO => {
                        el.child(div().ml(-scrolled).child(text))
                    }
                    Some(text) => el.child(text),
                }),
        )
}

/// A changed picture's old and new versions side by side, each fitted to
/// its box, with its size under it.
fn render_picture_pair(file: &DocFile, cx: &gpui::App) -> AnyElement {
    let FileBody::Image { old, new } = &file.body else {
        return div().into_any_element();
    };
    let colors = &cx.theme().colors;
    let fg = colors.fg;
    let side = |label: &'static str, picture: Option<&Picture>| {
        let frame = gpui::component::h_flex()
            .justify_center()
            .h(px(PICTURE_HEIGHT))
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .bg(fg.fill(Fill::Faint));
        let frame = match picture {
            Some(picture) => frame.child(
                crate::ui::thumbnail::thumbnail_bytes(&picture.bytes, PICTURE_EDGE)
                    .max_w_full()
                    .max_h_full()
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            None => frame
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Muted))
                .child(if label == "Before" {
                    "Added"
                } else {
                    "Deleted"
                }),
        };
        div().flex_1().min_w_0().child(frame).child(
            div()
                .mt_1p5()
                .truncate()
                .text_size(Text::Sm.px())
                .text_color(fg.ink(Ink::Muted))
                .child(match picture {
                    Some(picture) => format!("{label} · {}", picture.describe()),
                    None => label.to_string(),
                }),
        )
    };
    div()
        .flex()
        .w_full()
        .gap_3()
        .p_3()
        .child(side("Before", old.as_ref()))
        .child(side("After", new.as_ref()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str, body: FileBody) -> DocFile {
        DocFile {
            id: id.into(),
            path: id.into(),
            label: id.into(),
            side: None,
            additions: 0,
            deletions: 0,
            body,
        }
    }

    #[test]
    fn a_reload_names_only_the_files_that_changed() {
        let old = [file("a", FileBody::Binary), file("b", FileBody::Empty("x"))];
        let same = old.clone();
        assert_eq!(changed_files(&old, &same), Some(Vec::new()));
        let edited = [file("a", FileBody::Binary), file("b", FileBody::TooLarge)];
        assert_eq!(changed_files(&old, &edited), Some(vec![1]));
    }

    #[test]
    fn another_file_list_is_not_patched() {
        let old = [file("a", FileBody::Binary), file("b", FileBody::Binary)];
        assert_eq!(changed_files(&old, &old[..1]), None);
        let swapped = [old[1].clone(), old[0].clone()];
        assert_eq!(changed_files(&old, &swapped), None);
        assert_eq!(changed_files(&[], &old), None);
    }

    #[test]
    fn entries_name_their_side() {
        assert_eq!(side_name(Side::Staged), "staged");
        assert_eq!(side_source(Side::Unstaged), DiffSource::Unstaged);
    }
}
