//! MonoCode `FileTree.tsx`, the sidebar's Explorer tab: the toolbar (New
//! File, New Folder, Collapse All, Search), the root row, and the lazily
//! listed tree. Names are created and renamed inline, the context menu and
//! keys cut / copy / paste / duplicate / delete, Finder files dropped or
//! pasted on a folder are copied in, and rows are tinted by git status.

mod fs;
mod icons;
mod menu;
mod ops;
mod search;
pub(crate) use search::SearchRows;
mod tints;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::base::{Tree, TreeEvent, TreeItem, TreeState};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, Focusable, FontWeight, HighlightStyle,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, ScrollHandle,
    SharedString, Styled, StyledText, div, relative, rgb,
};

use bencode_core::tree::name;

use crate::app::BenCodeApp;
use crate::app::file_pane::PaneTab;
use crate::ui::icons::ExtraIcon;
use crate::ui::scale::px;
use crate::ui::virtual_rows;

pub use icons::{EntryIcon, resolve_entry_icon};
pub use name::NameIssue;
use tints::GitTints;

/// MonoCode's row metrics: 30px rows (`h-7.5`), 12px per level, 8px in.
const ROW_HEIGHT: f32 = 30.0;
/// Tailwind preflight's `line-height: 1.5`, which MonoCode's `text-[Npx]`
/// rows inherit (GPUI's default is ~1.618).
const PREFLIGHT_LEADING: f32 = 1.5;
/// MonoCode `--leading-label: 1.4`, the entry name's line height.
const LABEL_LEADING: f32 = 1.4;
/// MonoCode `FileTypeIcon`'s default 16px box.
const ENTRY_ICON: IconSize = IconSize::Md;
/// Lucide `size-3.5` (chevrons, toolbar glyphs).
const GLYPH: IconSize = IconSize::Sm;
const INDENT: f32 = 12.0;
const INSET: f32 = 8.0;
/// A note row: one truncated `text-[12px]` line at the 1.5 leading.
const NOTE_HEIGHT: f32 = 18.0;

/// The icon a file named `name` takes in the tree (MonoCode
/// `FileTypeIcon`), for other views that show file names.
pub fn entry_icon(name: &str) -> icons::EntryIcon {
    icons::resolve_entry_icon(name, false, false)
}

use crate::ui::tokens::{AMBER_400, Fill, Ink, RED_400, Text, Tone as _};
pub use bencode_core::tree::FsEntry;

/// The inline name field (MonoCode `NameRow`): a new entry under `parent`,
/// or a rename of `path`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeEdit {
    Create { parent: String, is_dir: bool },
    Rename { path: String, is_dir: bool },
}

/// What the field shows besides the name.
#[derive(Clone, Debug, Default)]
pub struct EditState {
    /// Enter was pressed on an empty name (MonoCode `attempted`).
    pub attempted: bool,
    pub busy: bool,
    pub submit_error: Option<String>,
}

/// MonoCode `Clip`: a cut or copied entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    pub cut: bool,
    pub path: String,
    pub is_dir: bool,
}

/// MonoCode `MenuTarget`: `path` `""` is the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuTarget {
    pub path: String,
    pub is_dir: bool,
}

impl MenuTarget {
    pub fn is_root(&self) -> bool {
        self.path.is_empty()
    }
}

pub struct TreeMenu {
    pub target: MenuTarget,
    pub position: Point<Pixels>,
    pub active: Option<usize>,
}

/// One root's folding and selection, kept while another root shows
/// (MonoCode `expandedByProject` / `selectedByProject`).
#[derive(Clone, Debug, Default)]
struct SavedTree {
    expanded: HashSet<String>,
    selected: Option<String>,
    root_collapsed: bool,
    /// Listings shown at once on return, while fresh ones load.
    dir_cache: HashMap<String, Vec<FsEntry>>,
}

/// The Explorer's state. Paths are relative to `root`; `""` is the root.
#[derive(Default)]
pub struct FileTreeState {
    /// The folder this state describes (the workspace cwd).
    pub root: String,
    pub expanded_paths: HashSet<String>,
    /// `Some("")` is the root itself.
    selected_path: Option<String>,
    followed_activation: Option<u64>,
    /// Waits for the active file's row to appear in the lazy listings.
    pending_reveal: Option<String>,
    pub root_collapsed: bool,
    pub dir_cache: HashMap<String, Vec<FsEntry>>,
    pub dir_errors: HashMap<String, String>,
    pub loading: HashSet<String>,
    /// Cached folders not re-listed by the last refresh (they were
    /// collapsed); listed again when they open.
    pub stale_dirs: HashSet<String>,
    saved: HashMap<String, SavedTree>,
    pub edit: Option<TreeEdit>,
    pub edit_state: EditState,
    pub clip: Option<Clip>,
    pub menu: Option<TreeMenu>,
    /// Last failed operation, shown above the tree.
    pub op_error: Option<String>,
    /// The folder a Finder drag would land in.
    pub drop_target: Option<String>,
    /// An entry waiting on "Delete …?".
    pub pending_delete: Option<(String, bool)>,
    /// A file to open in the editor on the next frame.
    pub pending_open: Option<String>,
    /// The tree's scroll pane, read to build only the rows in view.
    pub(crate) scroll: ScrollHandle,
    layout: Option<TreeLayout>,
    /// Kit's tree. One for as long as the app runs: its focus handle is the
    /// Explorer's, which a rebuilt one would take away.
    kit: Option<Entity<TreeState>>,
    /// The git tints for the current `git_status`, built once per status
    /// change rather than per frame; cleared by [`Self::invalidate_tints`].
    tints: Option<Rc<GitTints>>,
}

/// The folders a refresh re-lists (the root and every open folder) and the
/// cached ones it leaves stale. MonoCode re-lists every cached folder
/// (`refreshCachedDirs`); collapsed ones wait until they open, so a poll in
/// a big tree does not walk folders nobody is looking at.
pub(crate) fn split_refresh_dirs(
    expanded: &HashSet<String>,
    cached: impl Iterator<Item = String>,
) -> (Vec<String>, Vec<String>) {
    let mut relist: Vec<String> = std::iter::once(String::new())
        .chain(expanded.iter().cloned())
        .collect();
    relist.sort();
    relist.dedup();
    let mut stale: Vec<String> = cached
        .filter(|dir| relist.binary_search(dir).is_err())
        .collect();
    stale.sort();
    (relist, stale)
}

impl FileTreeState {
    fn select(&mut self, path: String) {
        self.pending_reveal = None;
        self.selected_path = Some(path);
    }

    /// Whether opening `dir` must list it: never listed, or listed before
    /// a refresh that skipped it.
    pub(crate) fn needs_listing(&self, dir: &str) -> bool {
        !self.dir_cache.contains_key(dir) || self.stale_dirs.contains(dir)
    }

    /// Drops the cached git tints; called when the git status changes.
    pub(crate) fn invalidate_tints(&mut self) {
        self.tints = None;
    }

    /// Switches to `root`, keeping the old root's folding and selection.
    fn switch_root(&mut self, root: &str) {
        self.layout = None;
        let old = std::mem::take(&mut self.root);
        if !old.is_empty() {
            self.saved.insert(
                old,
                SavedTree {
                    expanded: std::mem::take(&mut self.expanded_paths),
                    selected: self.selected_path.take(),
                    root_collapsed: self.root_collapsed,
                    dir_cache: std::mem::take(&mut self.dir_cache),
                },
            );
        }
        let saved = self.saved.remove(root).unwrap_or_default();
        self.root = root.to_string();
        self.expanded_paths = saved.expanded;
        self.selected_path = saved.selected;
        self.followed_activation = None;
        self.pending_reveal = None;
        self.root_collapsed = saved.root_collapsed;
        self.dir_cache = saved.dir_cache;
        // A restored listing may be old.
        self.stale_dirs = self.dir_cache.keys().cloned().collect();
        self.dir_errors.clear();
        self.loading.clear();
        self.edit = None;
        self.edit_state = EditState::default();
        self.clip = None;
        self.menu = None;
        self.op_error = None;
        self.drop_target = None;
        self.scroll = ScrollHandle::default();
    }

    fn is_dir(&self, rel: &str) -> bool {
        if rel.is_empty() {
            return true;
        }
        let parent = name::parent_of(rel);
        self.dir_cache
            .get(&parent)
            .and_then(|entries| entries.iter().find(|e| e.rel_path == rel))
            .map_or_else(|| self.dir_cache.contains_key(rel), |e| e.is_dir)
    }

    /// MonoCode `createParentOf`: the selected folder, or a selected
    /// file's folder, or the root.
    fn create_parent_of(&self, rel: Option<&str>) -> String {
        match rel {
            None | Some("") => String::new(),
            Some(rel) if self.is_dir(rel) => rel.to_string(),
            Some(rel) => name::parent_of(rel),
        }
    }

    fn sibling_names(&self, edit: &TreeEdit) -> HashSet<String> {
        let (dir, except) = match edit {
            TreeEdit::Create { parent, .. } => (parent.as_str(), None),
            TreeEdit::Rename { path, .. } => {
                let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
                (parent, Some(leaf))
            }
        };
        self.dir_cache
            .get(dir)
            .into_iter()
            .flatten()
            .filter(|entry| Some(entry.name.as_str()) != except)
            .map(|entry| entry.name.to_lowercase())
            .collect()
    }

    fn name_issue(&self, raw: &str) -> Option<NameIssue> {
        let edit = self.edit.as_ref()?;
        name::validate_with(raw, |lower| {
            // A submit can precede the first render or follow a directory refresh.
            if let Some(layout) = self
                .layout
                .as_ref()
                .filter(|layout| layout.edit.as_ref() == Some(edit))
            {
                layout
                    .siblings
                    .get_or_init(|| self.sibling_names(edit))
                    .contains(lower)
            } else {
                self.sibling_names(edit).contains(lower)
            }
        })
    }
}

/// Matches the file's path to the Explorer's root, including `remote://`
/// paths. Match by components so sibling projects never share a selection.
fn tree_relative_path(root: &str, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(root).ok()?;
    if rel.as_os_str().is_empty() || rel.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    rel.components()
        .collect::<PathBuf>()
        .into_os_string()
        .into_string()
        .ok()
}

/// The folders to open on the way to `path` (`""` is the root), as far as
/// the listings so far reach (an entry not listed yet waits for a refresh);
/// None when the way is hidden (an excluded entry while those are not shown).
fn reveal_step(
    path: &str,
    listings: &HashMap<String, Vec<FsEntry>>,
    show_excluded: bool,
) -> Option<Vec<String>> {
    let mut chain: Vec<String> = Path::new(path)
        .ancestors()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    chain.reverse();
    let mut open = vec![String::new()];
    for pair in chain.windows(2) {
        let (parent, step) = (&pair[0], &pair[1]);
        let Some(entries) = listings.get(parent) else {
            // Still listing; the folders so far are open.
            return Some(open);
        };
        let Some(entry) = entries.iter().find(|e| e.rel_path == *step) else {
            return Some(open);
        };
        if entry.ignored && !show_excluded {
            return None;
        }
        if *step != path {
            open.push(step.clone());
        }
    }
    Some(open)
}

/// Directory keys are shared by sibling rows. The listing owns the file names.
enum Row {
    Entry {
        dir: Rc<str>,
        index: usize,
        depth: usize,
    },
    Name {
        depth: usize,
        is_dir: bool,
    },
    Note {
        text: String,
        depth: usize,
    },
}

fn measured_row(row: AnyElement, height: &Rc<Cell<f32>>) -> AnyElement {
    let height = height.clone();
    div()
        .flex_none()
        .on_children_prepainted(move |bounds, window, _| {
            if let Some(child) = bounds.first() {
                let h = crate::ui::scale::logical(child.size.height);
                if height.replace(h) != h {
                    window.request_animation_frame();
                }
            }
        })
        .child(row)
        .into_any_element()
}

struct TreeLayout {
    /// Whether Kit draws these rows; asked once, when it is given them.
    kit: std::cell::OnceCell<bool>,
    siblings: std::cell::OnceCell<HashSet<String>>,
    editor: Option<usize>,
    editor_height: Rc<Cell<f32>>,
    error_height: Rc<Cell<f32>>,
    rows: Vec<Row>,
    offsets: virtual_rows::RowOffsets,
    show_excluded: bool,
    collapsed: bool,
    edit: Option<TreeEdit>,
}

impl FileTreeState {
    fn ensure_layout(&mut self, show_excluded: bool) {
        if self.layout.as_ref().is_some_and(|layout| {
            layout.show_excluded == show_excluded
                && layout.collapsed == self.root_collapsed
                && layout.edit == self.edit
        }) {
            return;
        }
        let mut rows = Vec::new();
        if !self.root_collapsed {
            self.collect_rows("", 0, show_excluded, &mut rows);
        }
        let offsets = virtual_rows::RowOffsets::new(rows.iter().map(|row| match row {
            Row::Note { .. } => NOTE_HEIGHT,
            _ => ROW_HEIGHT,
        }));
        self.layout = Some(TreeLayout {
            kit: Default::default(),
            siblings: Default::default(),
            editor: self
                .edit
                .as_ref()
                .and_then(|_| rows.iter().position(|r| matches!(r, Row::Name { .. }))),
            editor_height: Rc::new(Cell::new(ROW_HEIGHT)),
            error_height: Rc::default(),
            rows,
            offsets,
            show_excluded,
            collapsed: self.root_collapsed,
            edit: self.edit.clone(),
        });
    }

    /// Resolves a Kit tree row in O(1) when its index matches the cached
    /// preorder, falling back to `dir_cache` by path on transitional frames.
    fn entry_for_kit(&self, ix: usize, rel_path: &str) -> Option<&FsEntry> {
        if let Some(Row::Entry { dir, index, .. }) =
            self.layout.as_ref().and_then(|layout| layout.rows.get(ix))
            && let Some(entry) = self
                .dir_cache
                .get(dir.as_ref())
                .and_then(|entries| entries.get(*index))
            && entry.rel_path == rel_path
        {
            return Some(entry);
        }
        let dir = rel_path.rsplit_once('/').map_or("", |(parent, _)| parent);
        self.dir_cache
            .get(dir)?
            .iter()
            .find(|entry| entry.rel_path == rel_path)
    }

    // Consume the cached preorder so filtering, sort order and lazy expansion
    // stay identical when switching to the variable-height editor.
    fn kit_items(&self, rows: &mut &[Row], level: usize) -> Option<Vec<TreeItem>> {
        let mut items = Vec::new();
        while let Some((row, rest)) = rows.split_first() {
            let Row::Entry { dir, index, depth } = row else {
                return None;
            };
            if *depth < level {
                break;
            }
            *rows = rest;
            let entry = &self.dir_cache[dir.as_ref()][*index];
            let mut item =
                TreeItem::new(entry.rel_path.clone(), entry.name.clone()).folder(entry.is_dir);
            if entry.is_dir && self.expanded_paths.contains(&entry.rel_path) {
                item = item
                    .children(self.kit_items(rows, level + 1)?)
                    .expanded(true);
            }
            items.push(item);
        }
        Some(items)
    }

    fn collect_rows(&self, dir: &str, depth: usize, show_excluded: bool, out: &mut Vec<Row>) {
        let entries = self.dir_cache.get(dir);
        if let Some(error) = self.dir_errors.get(dir) {
            out.push(Row::Note {
                text: error.clone(),
                depth,
            });
        }
        let dir: Rc<str> = dir.into();
        for is_dir in [true, false] {
            if matches!(&self.edit, Some(TreeEdit::Create { parent, is_dir: folder }) if parent == dir.as_ref() && *folder == is_dir)
            {
                out.push(Row::Name { depth, is_dir });
            }
            if is_dir && entries.is_none() && !self.dir_errors.contains_key(dir.as_ref()) {
                out.push(Row::Note {
                    text: "…".into(),
                    depth,
                });
            }
            for (index, entry) in entries.into_iter().flatten().enumerate() {
                if entry.is_dir != is_dir || (!show_excluded && entry.ignored) {
                    continue;
                }
                if matches!(&self.edit, Some(TreeEdit::Rename{path,..}) if *path == entry.rel_path)
                {
                    out.push(Row::Name { depth, is_dir });
                } else {
                    out.push(Row::Entry {
                        dir: dir.clone(),
                        index,
                        depth,
                    });
                }
                if is_dir && self.expanded_paths.contains(&entry.rel_path) {
                    self.collect_rows(&entry.rel_path, depth + 1, show_excluded, out);
                }
            }
        }
    }
}

impl FileTreeState {
    /// The state around Kit's tree, following the folds and the selection
    /// its keys make.
    pub fn new(cx: &mut Context<BenCodeApp>) -> Self {
        let kit = cx.new(|cx| TreeState::new(cx));
        cx.subscribe(&kit, |this, _, event: &TreeEvent, cx| match event {
            TreeEvent::Expanded(path) if !this.file_tree.expanded_paths.contains(path.as_str()) => {
                this.toggle_folder_expanded(path.as_str(), cx);
            }
            TreeEvent::Collapsed(path) if this.file_tree.expanded_paths.contains(path.as_str()) => {
                this.toggle_folder_expanded(path.as_str(), cx);
            }
            _ => {}
        })
        .detach();
        cx.observe(&kit, |this, _, cx| this.file_tree.follow_kit(cx))
            .detach();
        Self {
            kit: Some(kit),
            ..Self::default()
        }
    }

    /// Takes the selection Kit's keys made.
    fn follow_kit(&mut self, cx: &App) {
        if let Some(item) = self
            .kit
            .as_ref()
            .and_then(|kit| kit.read(cx).selected_item())
            && self.selected_path.as_deref() != Some(item.id.as_str())
        {
            self.selected_path = Some(item.id.to_string());
        }
    }

    /// The Explorer's focus: Kit's tree holds it, and its arrows work, while
    /// that is drawn.
    pub fn focus_handle(&self, cx: &App) -> Option<gpui::FocusHandle> {
        self.kit.as_ref().map(|kit| kit.focus_handle(cx))
    }

    /// Kit's tree showing the current rows with `selected` (at `reveal`, when
    /// known) selected; None when a row is one it cannot draw.
    fn sync_kit(
        &self,
        selected: Option<&str>,
        reveal: Option<usize>,
        cx: &mut App,
    ) -> Option<Entity<TreeState>> {
        let (kit, layout) = (self.kit.as_ref()?, self.layout.as_ref()?);
        if self.op_error.is_some() || layout.rows.is_empty() || layout.editor.is_some() {
            return None;
        }
        let drawn = *layout.kit.get_or_init(|| {
            let Some(items) = self.kit_items(&mut layout.rows.as_slice(), 0) else {
                return false;
            };
            kit.update(cx, |kit, cx| {
                // The scrollbar and the inline editor read the same offset.
                kit.scroll_handle().0.borrow_mut().base_handle = self.scroll.clone();
                kit.set_items(items, cx);
            });
            true
        });
        if !drawn {
            return None;
        }
        let current = kit.read(cx);
        if current.selected_item().map(|item| item.id.as_str()) != selected {
            let ix = reveal.or_else(|| {
                selected.and_then(|path| current.index_of(&SharedString::from(path.to_owned())))
            });
            if ix != current.selected_index() {
                kit.update(cx, |kit, cx| kit.set_selected_index(ix, cx));
            }
        }
        Some(kit.clone())
    }
}

impl BenCodeApp {
    /// Keeps the tree on the workspace folder; a new root starts fresh.
    fn sync_tree_root(&mut self, cx: &mut Context<Self>) -> String {
        let cwd = self.workspace_cwd();
        if self.file_tree.root != cwd {
            self.file_tree.switch_root(&cwd);
            self.refresh_file_tree(cx);
        } else if !self.file_tree.dir_cache.contains_key("") && !self.file_tree.loading.contains("")
        {
            self.refresh_file_tree(cx);
        }
        cwd
    }

    /// Follows a tab once, leaving subsequent folder clicks and folding alone.
    fn follow_active_tree_file(&mut self) {
        let activation = self.file_pane.activation();
        if self.file_tree.followed_activation == Some(activation) {
            return;
        }
        self.file_tree.followed_activation = Some(activation);
        let file = match self.file_pane.active() {
            Some(PaneTab::File { path }) => self.editor.absolute_path(path),
            Some(PaneTab::Image { path } | PaneTab::Video { path } | PaneTab::Pdf { path }) => {
                Some(Path::new(path))
            }
            _ => None,
        };
        self.file_tree.pending_reveal =
            file.and_then(|file| tree_relative_path(&self.file_tree.root, file));
    }

    /// Opens the folders down to the file being revealed as their listings
    /// arrive; gives up at one the tree hides, so an excluded folder is
    /// never opened (and listed) for it.
    fn advance_tree_reveal(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.file_tree.pending_reveal.as_deref() else {
            return;
        };
        let show_excluded = self.appearance.show_excluded_files;
        match reveal_step(path, &self.file_tree.dir_cache, show_excluded) {
            Some(dirs) => self.expand_tree_dirs(&dirs, cx),
            None => self.file_tree.pending_reveal = None,
        }
    }

    pub fn render_file_tree(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let cwd = self.sync_tree_root(cx);
        let fg = cx.theme().colors.fg;
        if matches!(cwd.trim(), "" | "~") {
            return div()
                .px_3()
                .py_2()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Secondary))
                .child("No project folder")
                .into_any_element();
        }
        self.follow_active_tree_file();
        self.advance_tree_reveal(cx);
        let tints = self.file_tree_tints();
        self.file_tree
            .ensure_layout(self.appearance.show_excluded_files);
        let body = self.render_tree_body(tints, cx);
        div()
            .id("file-tree")
            .key_context("FileTree")
            .track_focus(&self.file_tree_focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .line_height(relative(PREFLIGHT_LEADING))
            .child(self.render_tree_toolbar(cx))
            .child(self.render_tree_root_row(&cwd, cx))
            .child(crate::ui::scrollbar::framed(
                "explorer-tree-scrollbar",
                &self.file_tree.scroll,
                div()
                    .id("explorer-tree-scroll-pane")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .pr(crate::ui::scrollbar::gutter(&self.file_tree.scroll))
                    // Right-clicking empty space opens the root's menu.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            window.focus(&this.file_tree_focus, cx);
                            let target = MenuTarget {
                                path: String::new(),
                                is_dir: true,
                            };
                            this.open_tree_menu(target, event.position, cx);
                        }),
                    )
                    .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                        this.drop_external_files(paths.paths().to_vec(), "", cx);
                    }))
                    .child(body),
            ))
            .into_any_element()
    }

    fn render_tree_body(&mut self, tints: Rc<GitTints>, cx: &mut Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let tree = &self.file_tree;
        let layout = tree.layout.as_ref().expect("tree layout built");
        let rows = &layout.rows;
        let reveal = tree.pending_reveal.as_deref().and_then(|path| {
            rows.iter().position(|row| {
                let Row::Entry { dir, index, .. } = row else {
                    return false;
                };
                let entry = &tree.dir_cache[dir.as_ref()][*index];
                !entry.is_dir && entry.rel_path == path
            })
        });
        let selected = reveal
            .and(tree.pending_reveal.as_deref())
            .or(tree.selected_path.as_deref());
        if let Some(state) = tree.sync_kit(selected, reveal, cx) {
            if let Some(ix) = reveal {
                state
                    .read(cx)
                    .scroll_handle()
                    .scroll_to_item(ix, gpui::ScrollStrategy::Nearest);
                self.file_tree.selected_path = self.file_tree.pending_reveal.take();
            }
            let render = cx.processor(
                move |this,
                      (ix, id, depth, selected): (usize, SharedString, usize, bool),
                      _,
                      cx| {
                    let Some(entry) = this.file_tree.entry_for_kit(ix, id.as_str()) else {
                        return div().into_any_element();
                    };
                    this.render_tree_entry(entry, depth, selected, &tints, cx)
                },
            );
            return Tree::new(&state)
                .size_full()
                .list_style(gpui::StyleRefinement::default().size_full())
                .item(move |ix, entry, status, window, cx| {
                    render(
                        (
                            ix,
                            entry.item().id.clone(),
                            entry.depth(),
                            status.is_selected(),
                        ),
                        window,
                        cx,
                    )
                })
                .into_any_element();
        }
        let lead = if tree.op_error.is_some() {
            layout.error_height.get()
        } else {
            0.
        };
        let edit = layout
            .editor
            .map(|ix| (ix, (layout.editor_height.get() - ROW_HEIGHT).max(0.)));
        let visible = layout
            .offsets
            .visible_with_edit(&tree.scroll, reveal, lead, edit);
        // Keep exactly one copy of the focused input, splitting a spacer
        // around it when it lies outside the overscan range.
        let indices = layout
            .editor
            .filter(|&ix| ix < visible.range.start)
            .into_iter()
            .chain(visible.range.clone())
            .chain(layout.editor.filter(|&ix| ix >= visible.range.end));
        let mut rendered = Vec::with_capacity(visible.range.len() + 4);
        let mut next = 0;
        let mut reveal_child = None;
        for ix in indices {
            if next < ix {
                rendered.push(
                    div()
                        .flex_none()
                        .h(px(layout.offsets.span(next..ix)))
                        .into_any_element(),
                );
            }
            if reveal == Some(ix) {
                reveal_child = Some(rendered.len() + usize::from(tree.op_error.is_some()));
            }
            rendered.push(match &rows[ix] {
                Row::Entry { dir, index, depth } => {
                    let entry = &tree.dir_cache[dir.as_ref()][*index];
                    self.render_tree_entry(
                        entry,
                        *depth,
                        selected == Some(entry.rel_path.as_str()),
                        &tints,
                        cx,
                    )
                }
                Row::Name { depth, is_dir } => measured_row(
                    self.render_name_row(*depth, *is_dir, cx),
                    &layout.editor_height,
                ),
                Row::Note { text, depth } => div()
                    .pl(px(28.0 + *depth as f32 * INDENT))
                    .pr_2()
                    .truncate()
                    .text_size(Text::Base.px())
                    .text_color(fg.ink(Ink::Secondary))
                    .child(text.clone())
                    .into_any_element(),
            });
            next = ix + 1;
        }
        if next < rows.len() {
            rendered.push(
                div()
                    .flex_none()
                    .h(px(layout.offsets.span(next..rows.len())))
                    .into_any_element(),
            );
        }
        let error_height = layout.error_height.clone();
        if let Some(child) = reveal_child {
            self.file_tree.selected_path = self.file_tree.pending_reveal.take();
            self.file_tree.scroll.scroll_to_item(child);
        }
        div()
            .id("explorer-variable-rows")
            .track_scroll(&self.file_tree.scroll)
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .when_some(self.file_tree.op_error.clone(), |el, error| {
                el.child(measured_row(
                    div()
                        .px_3()
                        .py_1()
                        .text_size(Text::Base.px())
                        .line_height(px(16.0))
                        .text_color(rgb(RED_400))
                        .child(error)
                        .into_any_element(),
                    &error_height,
                ))
            })
            .children(rendered)
            .into_any_element()
    }

    /// The git tints for the current status, rebuilt only after
    /// [`FileTreeState::invalidate_tints`].
    fn file_tree_tints(&mut self) -> Rc<GitTints> {
        let status = &self.git_status;
        self.file_tree
            .tints
            .get_or_insert_with(|| {
                Rc::new(GitTints::new(
                    status
                        .staged
                        .iter()
                        .chain(&status.unstaged)
                        .map(|c| (c.path.clone(), c.status.clone())),
                ))
            })
            .clone()
    }

    /// MonoCode's toolbar: `h-9 gap-px border-b border-stroke px-2` and
    /// four equal `HeaderIcon`s (`h-6 flex-1 rounded-md text-content/50
    /// hover:bg-content/5 hover:text-content`, `size-3.5` glyphs).
    fn render_tree_toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let button = |id: &'static str, tip: &'static str, icon: AnyElement| {
            div()
                .id(id)
                .group(id)
                .flex_1()
                .min_w_0()
                .h(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .hover(move |s| s.bg(fg.fill(Fill::Hover)))
                .tooltip(Tooltip::text(tip))
                .child(icon)
        };
        let muted = fg.ink(Ink::Secondary);
        let icon = |group: &'static str, name: IconName| {
            Icon::new(name)
                .size(GLYPH)
                .color(muted)
                .group_hover_color(group, fg)
                .into_any_element()
        };
        div()
            .flex()
            .flex_none()
            .h(px(36.0))
            .items_center()
            .gap(px(1.0))
            .px_2()
            .child(
                button(
                    "tree-toolbar-new-file",
                    "New File",
                    icon("tree-toolbar-new-file", IconName::FilePlus),
                )
                .on_click(cx.listener(|this, _, _, cx| this.start_tree_create(false, None, cx))),
            )
            .child(
                button(
                    "tree-toolbar-new-folder",
                    "New Folder",
                    icon("tree-toolbar-new-folder", IconName::FolderPlus),
                )
                .on_click(cx.listener(|this, _, _, cx| this.start_tree_create(true, None, cx))),
            )
            .child(
                button(
                    "tree-toolbar-collapse-all",
                    "Collapse All",
                    ExtraIcon::FoldVertical
                        .icon()
                        .size(IconSize::Sm)
                        .color(muted)
                        .into_any_element(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.collapse_all_folders(cx))),
            )
            .child(
                button(
                    "tree-toolbar-search",
                    "Search in files (⌘Shift+F)",
                    icon("tree-toolbar-search", IconName::Search),
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_project_search(cx))),
            )
    }

    /// MonoCode's root row: the branch when the thread runs in a worktree,
    /// else the folder name; a click selects and folds it. `h-8`, a
    /// `gap-1 pl-2` button with no right padding, and a `text-[11px]
    /// font-semibold tracking-[0.08em] text-content/50 uppercase` label
    /// (GPUI has no letter spacing, so the tracking is dropped).
    fn render_tree_root_row(&self, cwd: &str, cx: &Context<Self>) -> impl IntoElement {
        let fg = cx.theme().colors.fg;
        let open = !self.file_tree.root_collapsed;
        let label = self.tree_root_label(cwd);
        let drop = self.file_tree.drop_target.as_deref() == Some("");
        div()
            .id("explorer-root-header")
            .flex()
            .flex_none()
            .h(px(32.0))
            .w_full()
            .min_w_0()
            .items_center()
            .gap_1()
            .pl(px(INSET))
            .when(drop, |el| el.bg(fg.fill(Fill::Selected)))
            .tooltip(Tooltip::text(cwd.to_string()))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.file_tree_focus, cx);
                this.file_tree.select(String::new());
                this.file_tree.root_collapsed = !this.file_tree.root_collapsed;
                this.redraw_regions(&[crate::ui::region::Region::Inspector], cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.file_tree_focus, cx);
                    let target = MenuTarget {
                        path: String::new(),
                        is_dir: true,
                    };
                    this.open_tree_menu(target, event.position, cx);
                }),
            )
            .on_drag_move::<gpui::ExternalPaths>(cx.listener(
                |this, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    this.set_tree_drop(String::new(), inside, cx);
                },
            ))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.drop_external_files(paths.paths().to_vec(), "", cx);
            }))
            .child(
                div()
                    .flex_none()
                    .size(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(GLYPH)
                        .color(fg.ink(Ink::Secondary)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(Text::Sm.px())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(fg.ink(Ink::Secondary))
                    .child(label.to_uppercase()),
            )
    }

    /// MonoCode `explorerRootLabel`: a thread running in a worktree names
    /// the root by its branch.
    fn tree_root_label(&self, cwd: &str) -> String {
        let worktree = self.worktree_focus().map(|f| f.branch.clone()).or_else(|| {
            self.selected_session_id
                .as_deref()
                .and_then(|id| self.sessions.iter().find(|s| s.id == id))
                .filter(|s| {
                    s.worktree_cwd.as_deref().is_some_and(|w| !w.is_empty()) && !s.worktree_removed
                })
                .map(|s| s.branch.clone())
        });
        worktree
            .flatten()
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| {
                Path::new(cwd)
                    .file_name()
                    .map_or_else(|| cwd.to_string(), |n| n.to_string_lossy().into_owned())
            })
    }

    fn render_tree_entry(
        &self,
        entry: &FsEntry,
        depth: usize,
        selected: bool,
        tints: &GitTints,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let tree = &self.file_tree;
        let rel = entry.rel_path.clone();
        let is_dir = entry.is_dir;
        let open = is_dir && tree.expanded_paths.contains(&rel);
        let cut = tree.clip.as_ref().is_some_and(|c| c.cut && c.path == rel);
        let drop = tree.drop_target.as_deref() == Some(rel.as_str());
        let icon = resolve_entry_icon(&entry.name, is_dir, open);
        // MonoCode `entry.ignored ? "italic text-content/50" : gitColor`.
        let name_color = if entry.ignored {
            fg.ink(Ink::Secondary)
        } else {
            tints
                .color(&rel, is_dir, crate::ui::appearance::diff_colors(cx))
                .unwrap_or(fg)
        };
        let selection = fg.fill(Fill::Selected);
        let (click_rel, menu_rel, hover_rel, drop_rel) =
            (rel.clone(), rel.clone(), rel.clone(), rel.clone());
        let row = div()
            .id(SharedString::from(format!("tree-item-{rel}")))
            .flex()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap_1()
            .pl(px(INSET + depth as f32 * INDENT))
            .pr_2()
            // `text-[14px] leading-none`
            .text_size(Text::Lg.px())
            .line_height(relative(1.0))
            .when(cut, |el| el.opacity(0.5))
            .map(|el| {
                if selected || drop {
                    el.bg(selection)
                } else {
                    el.hover(move |s| s.bg(fg.fill(Fill::Hover)))
                }
            })
            .tooltip(Tooltip::text(rel.clone()))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                window.focus(&this.file_tree_focus, cx);
                // The app owns lazy folder loading. Do not also toggle the Kit row.
                cx.stop_propagation();
                this.file_tree.select(click_rel.clone());
                if is_dir {
                    this.toggle_folder_expanded(&click_rel, cx);
                    return;
                }
                if event.click_count() < 2 {
                    this.open_file_in_editor(&click_rel, window, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.file_tree_focus, cx);
                    let target = MenuTarget {
                        path: menu_rel.clone(),
                        is_dir,
                    };
                    this.open_tree_menu(target, event.position, cx);
                }),
            )
            .on_drag_move::<gpui::ExternalPaths>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    let target = this.file_tree.create_parent_of(Some(&hover_rel));
                    this.set_tree_drop(target, inside, cx);
                },
            ))
            .on_drop(
                cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    let target = this.file_tree.create_parent_of(Some(&drop_rel));
                    this.drop_external_files(paths.paths().to_vec(), &target, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_dir, |el| {
                        el.child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(GLYPH)
                            .color(fg.ink(Ink::Secondary)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon.size(ENTRY_ICON)),
            )
            .child(
                // `min-w-0 truncate leading-label`
                div()
                    .min_w_0()
                    .truncate()
                    .line_height(relative(LABEL_LEADING))
                    .text_color(name_color)
                    .when(entry.ignored, |el| el.italic())
                    .child(entry.name.clone()),
            );
        row.on_drag(
            crate::ui::drag_drop::DraggedFile {
                cwd: self.file_tree.root.clone(),
                base: crate::ui::drag_drop::DragBase::Folder,
                path: rel,
                name: entry.name.clone(),
                dir: is_dir,
            },
            |dragged, _, _, cx| cx.new(|_| dragged.clone()),
        )
        .into_any_element()
    }

    /// MonoCode `NameRow` + `NameIssueView`: the field with the leaf's live
    /// icon, and the problem with the name under it.
    fn render_name_row(&self, depth: usize, is_dir: bool, cx: &Context<Self>) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let raw = self.file_dialog_input.read(cx).text().to_string();
        let icon = resolve_entry_icon(&name::leaf(&raw), is_dir, false);
        let issue = self.tree_name_issue(&raw);
        let state = &self.file_tree.edit_state;
        let message = state.submit_error.clone().or_else(|| {
            let issue = issue.as_ref()?;
            let show = !issue.is_error()
                || (*issue != NameIssue::Empty && !raw.is_empty())
                || (*issue == NameIssue::Empty && state.attempted);
            show.then(|| issue.message())
        });
        // MonoCode sets the clashing name in `font-semibold`.
        let emphasis = state
            .submit_error
            .is_none()
            .then(|| issue.as_ref().and_then(NameIssue::emphasis))
            .flatten();
        let error = state.submit_error.is_some() || issue.as_ref().is_none_or(NameIssue::is_error);
        gpui::component::v_flex()
            .child(
                div()
                    .flex()
                    .h(px(ROW_HEIGHT))
                    .items_center()
                    .gap_1()
                    .pl(px(INSET + depth as f32 * INDENT))
                    .pr_2()
                    .bg(fg.fill(Fill::Strong))
                    .child(
                        div()
                            .size(px(16.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .when(is_dir, |el| {
                                el.child(
                                    Icon::new(IconName::ChevronRight)
                                        .size(GLYPH)
                                        .color(fg.ink(Ink::Secondary)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .size(px(16.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .child(icon.size(ENTRY_ICON)),
                    )
                    .child(
                        // `h-5 rounded-sm bg-content/10 px-1 text-[14px]
                        // leading-none ring-1 ring-accent`. The ring sits
                        // outside the 20px box, so the border is drawn 1px
                        // out on every side to keep the box at 20px.
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(22.0))
                            .mx(px(-1.0))
                            .flex()
                            .items_center()
                            .px(px(5.0))
                            .rounded(px(5.0))
                            .bg(fg.fill(Fill::Strong))
                            .border_1()
                            .border_color(colors.accent)
                            .text_size(Text::Lg.px())
                            .line_height(relative(1.0))
                            .when(state.busy, |el| el.opacity(0.6))
                            .child(self.file_dialog_input.clone()),
                    ),
            )
            .when_some(message, |el, message| {
                el.child(
                    div()
                        .pl(px(28.0 + depth as f32 * INDENT))
                        .pr_2()
                        .pb_1()
                        .text_size(Text::Base.px())
                        .line_height(px(16.0))
                        .text_color(rgb(if error { RED_400 } else { AMBER_400 }))
                        .child(match emphasis {
                            Some(range) => StyledText::new(message).with_highlights([(
                                range,
                                HighlightStyle {
                                    font_weight: Some(FontWeight::SEMIBOLD),
                                    ..Default::default()
                                },
                            )]),
                            None => StyledText::new(message),
                        }),
                )
            })
            .into_any_element()
    }

    /// The name field's problem against the target folder's names.
    pub(crate) fn tree_name_issue(&self, raw: &str) -> Option<NameIssue> {
        self.file_tree.name_issue(raw)
    }

    fn set_tree_drop(&mut self, target: String, over: bool, cx: &mut Context<Self>) {
        let current = self.file_tree.drop_target.as_ref();
        if over && current != Some(&target) {
            self.file_tree.drop_target = Some(target);
            self.redraw_regions(&[crate::ui::region::Region::Inspector], cx);
        } else if !over && current == Some(&target) {
            self.file_tree.drop_target = None;
            self.redraw_regions(&[crate::ui::region::Region::Inspector], cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_index_tracks_edits_hidden_files_and_listing_refreshes() {
        let mut tree = FileTreeState::default();
        tree.dir_cache.insert(
            "src".into(),
            ["Main.rs", "Ẩn.rs"]
                .map(|name| FsEntry {
                    rel_path: format!("src/{name}"),
                    name: name.into(),
                    is_dir: false,
                    ignored: true,
                })
                .to_vec(),
        );
        tree.edit = Some(TreeEdit::Rename {
            path: "src/Main.rs".into(),
            is_dir: false,
        });
        tree.ensure_layout(false);
        assert_eq!(tree.name_issue("main.rs"), None);
        assert!(matches!(
            tree.name_issue("ẩn.rs"),
            Some(NameIssue::Exists(_))
        ));
        assert!(tree.layout.as_ref().unwrap().siblings.get().is_some());
        tree.edit = Some(TreeEdit::Create {
            parent: "src".into(),
            is_dir: false,
        });
        assert!(matches!(
            tree.name_issue("main.rs"),
            Some(NameIssue::Exists(_))
        ));
        tree.ensure_layout(false);
        assert!(matches!(
            tree.name_issue("main.rs"),
            Some(NameIssue::Exists(_))
        ));
        tree.dir_cache.remove("src");
        tree.layout = None;
        assert_eq!(tree.name_issue("main.rs"), None);
        tree.ensure_layout(false);
        assert_eq!(tree.name_issue("main.rs"), None);
    }

    #[test]
    fn cached_tree_tracks_visibility_edits_and_root_switches() {
        let mut tree = FileTreeState::default();
        tree.switch_root("a");
        tree.dir_cache.insert(
            String::new(),
            ["file", "hidden", "src"]
                .map(|name| FsEntry {
                    name: name.into(),
                    rel_path: name.into(),
                    is_dir: name == "src",
                    ignored: name == "hidden",
                })
                .to_vec(),
        );
        tree.expanded_paths.insert("src".into());
        tree.ensure_layout(false);
        assert!(matches!(
            tree.layout.as_ref().unwrap().rows.as_slice(),
            [
                Row::Entry { index: 2, .. },
                Row::Note { depth: 1, .. },
                Row::Entry { index: 0, .. }
            ]
        ));
        assert!(
            tree.kit_items(&mut tree.layout.as_ref().unwrap().rows.as_slice(), 0)
                .is_none()
        );
        tree.dir_cache.insert(
            "src".into(),
            vec![FsEntry {
                name: "lib.rs".into(),
                rel_path: "src/lib.rs".into(),
                is_dir: false,
                ignored: false,
            }],
        );
        tree.ensure_layout(true);
        let items = tree
            .kit_items(&mut tree.layout.as_ref().unwrap().rows.as_slice(), 0)
            .unwrap();
        assert_eq!(items.len(), 3);
        assert!(items[0].is_expanded());
        assert_eq!(items[0].children[0].id.as_str(), "src/lib.rs");
        assert_eq!(tree.layout.as_ref().unwrap().rows.len(), 4);
        // Fast path matches preorder index; fallback still resolves by path
        // if Kit's row indices shifted before the next layout rebuild.
        assert_eq!(
            tree.entry_for_kit(1, "src/lib.rs").map(|e| e.name.as_str()),
            Some("lib.rs")
        );
        assert_eq!(
            tree.entry_for_kit(1, "file").map(|e| e.name.as_str()),
            Some("file")
        );
        tree.edit = Some(TreeEdit::Create {
            parent: String::new(),
            is_dir: false,
        });
        tree.ensure_layout(true);
        assert!(matches!(
            tree.layout.as_ref().unwrap().rows[2],
            Row::Name { .. }
        ));
        tree.switch_root("b");
        tree.ensure_layout(true);
        assert!(matches!(
            tree.layout.as_ref().unwrap().rows.as_slice(),
            [Row::Note { .. }]
        ));
    }

    /// The Explorer as `render_file_tree` nests it, without the app.
    struct Explorer(FileTreeState);

    impl Render for Explorer {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.ensure_layout(true);
            let kit = self.0.sync_kit(self.0.selected_path.as_deref(), None, cx);
            div()
                .size_full()
                .track_focus(&self.0.focus_handle(cx).unwrap())
                .children(kit.map(|kit| {
                    Tree::new(&kit)
                        .size_full()
                        .item(|_, _, _, _, _| div().h(px(ROW_HEIGHT)).into_any_element())
                }))
        }
    }

    #[gpui::test]
    fn the_explorer_keeps_its_keys_through_rebuilt_rows(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        let entry = |name: &str, is_dir| FsEntry {
            name: name.into(),
            rel_path: name.into(),
            is_dir,
            ignored: false,
        };
        let (explorer, cx) = cx.add_window_view(|_, cx| {
            let kit = cx.new(|cx| TreeState::new(cx));
            cx.observe(&kit, |explorer: &mut Explorer, _, cx| {
                explorer.0.follow_kit(cx)
            })
            .detach();
            let mut tree = FileTreeState {
                kit: Some(kit),
                ..Default::default()
            };
            tree.dir_cache.insert(
                String::new(),
                vec![entry("src", true), entry("a", false), entry("b", false)],
            );
            tree.selected_path = Some("a".into());
            Explorer(tree)
        });
        let kit = explorer.read_with(cx, |explorer, _| explorer.0.kit.clone().unwrap());
        let focus = kit.read_with(cx, |kit, cx| kit.focus_handle(cx));
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        let selected = |cx: &mut gpui::VisualTestContext| {
            kit.read_with(cx, |kit, _| {
                kit.selected_item().map(|item| item.id.to_string())
            })
        };
        cx.simulate_keystrokes("down");
        assert_eq!(selected(cx).as_deref(), Some("b"));

        // A folder opens and is not listed yet: Kit's tree is off screen.
        let rebuild = |cx: &mut gpui::VisualTestContext, edit: &dyn Fn(&mut FileTreeState)| {
            explorer.update(cx, |explorer, cx| {
                edit(&mut explorer.0);
                explorer.0.layout = None;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.update(|window, _| focus.is_focused(window)));
        };
        rebuild(cx, &|tree| {
            tree.expanded_paths.insert("src".into());
            tree.selected_path = Some("a".into());
        });
        rebuild(cx, &|tree| {
            let mut inner = entry("c", false);
            inner.rel_path = "src/c".into();
            tree.dir_cache.insert("src".into(), vec![inner]);
        });
        // The selection went with its file, not its row.
        assert_eq!(selected(cx).as_deref(), Some("a"));
        cx.simulate_keystrokes("up");
        assert_eq!(selected(cx).as_deref(), Some("src/c"));

        // A file that is gone takes the selection with it.
        rebuild(cx, &|tree| {
            tree.selected_path = Some("src/c".into());
            tree.dir_cache.insert("src".into(), Vec::new());
        });
        assert_eq!(selected(cx), None);
    }

    #[test]
    fn a_refresh_lists_the_root_and_open_folders_only() {
        let expanded = HashSet::from(["src".to_string()]);
        let cached = ["", "src", "docs"].map(String::from).into_iter();
        let (relist, stale) = split_refresh_dirs(&expanded, cached);
        assert_eq!(relist, ["", "src"]);
        assert_eq!(stale, ["docs"]);
    }

    #[test]
    fn a_reveal_opens_folders_as_listed_and_stops_at_hidden_ones() {
        let entry = |rel: &str, is_dir: bool, ignored: bool| FsEntry {
            name: rel.rsplit('/').next().unwrap().into(),
            rel_path: rel.into(),
            is_dir,
            ignored,
        };
        let mut listings = HashMap::new();
        listings.insert(
            String::new(),
            vec![entry("src", true, false), entry("node_modules", true, true)],
        );
        let open = |path, listings: &HashMap<_, _>, shown| reveal_step(path, listings, shown);
        assert_eq!(
            open("src/a/b.rs", &listings, false),
            Some(vec![String::new(), "src".into()])
        );
        assert_eq!(open("node_modules/pkg/index.js", &listings, false), None);
        assert_eq!(
            open("node_modules/pkg/index.js", &listings, true),
            Some(vec![String::new(), "node_modules".into()])
        );
        listings.insert("src".into(), vec![entry("src/a", true, false)]);
        listings.insert("src/a".into(), vec![entry("src/a/b.rs", false, false)]);
        assert_eq!(
            open("src/a/b.rs", &listings, false),
            Some(vec![String::new(), "src".into(), "src/a".into()])
        );
        // Not listed yet: waits with what is open.
        assert_eq!(
            open("lib/c.rs", &listings, false),
            Some(vec![String::new()])
        );
    }

    #[test]
    fn follows_files_only_under_the_current_explorer_root() {
        assert_eq!(
            tree_relative_path("/repo/", Path::new("/repo/src/./nested//main.rs")).as_deref(),
            Some("src/nested/main.rs")
        );
        assert_eq!(
            tree_relative_path("/repo", Path::new("/repo-other/main.rs")),
            None
        );
        assert_eq!(
            tree_relative_path("/repo", Path::new("/repo/../main.rs")),
            None
        );
        assert_eq!(
            tree_relative_path(
                "remote://host/repo",
                Path::new("remote://host/repo/src/main.rs")
            )
            .as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(
            tree_relative_path(
                "remote://host/repo",
                Path::new("remote://other/repo/src/main.rs")
            ),
            None
        );
    }

    #[test]
    fn switching_roots_keeps_each_roots_folding() {
        let mut tree = FileTreeState::default();
        tree.switch_root("/a");
        tree.expanded_paths.insert("src".into());
        tree.selected_path = Some("src/main.rs".into());
        tree.dir_cache.insert(String::new(), Vec::new());
        tree.switch_root("/b");
        assert!(tree.expanded_paths.is_empty() && tree.dir_cache.is_empty());
        tree.switch_root("/a");
        assert!(tree.expanded_paths.contains("src"));
        assert_eq!(tree.selected_path.as_deref(), Some("src/main.rs"));
    }

    #[test]
    fn new_entries_go_into_the_selected_folder() {
        let mut tree = FileTreeState::default();
        tree.dir_cache.insert(
            String::new(),
            vec![
                FsEntry {
                    name: "src".into(),
                    rel_path: "src".into(),
                    is_dir: true,
                    ignored: false,
                },
                FsEntry {
                    name: "a.rs".into(),
                    rel_path: "a.rs".into(),
                    is_dir: false,
                    ignored: false,
                },
            ],
        );
        assert_eq!(tree.create_parent_of(Some("src")), "src");
        assert_eq!(tree.create_parent_of(Some("a.rs")), "");
        assert_eq!(tree.create_parent_of(Some("src/x/y.rs")), "src/x");
        assert_eq!(tree.create_parent_of(None), "");
    }
}
