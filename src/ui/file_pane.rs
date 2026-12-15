//! The pane beside the chat, right of it unless swapped (MonoCode's editor
//! pane and its `SurfaceTabs`): open files, reviews, commits, Inbox items
//! and terminals moved out of the dock behind one tab strip.
//! The chat stays beside it and takes the full width once it is empty.

use bencode_ui::layout::SplitPane;
use bencode_ui::navigation::{EditorTab, EditorTabs};
use bencode_ui::primitives::IconName;
use gpui::{
    AnyElement, Axis, Context, IntoElement, ParentElement, SharedString, StyleRefinement, Styled,
    div, prelude::*,
};

use crate::app::BenCodeApp;
use crate::app::file_pane::PaneTab;
use crate::ui::diff_viewer::DocFocus;
use crate::ui::region::Region;
use crate::ui::scale::px;
use crate::ui::tokens::PANEL_GAP;

impl BenCodeApp {
    /// Identity of the changes being reviewed, from the tab's source.
    pub(super) fn diff_scope<'a>(
        &self,
        tab: &'a PaneTab,
        cx: &gpui::App,
    ) -> Option<(String, String, &'a str)> {
        let (title, cwd, branch) = match tab {
            PaneTab::SessionChanges {
                cwd, session_id, ..
            } => {
                let session = self
                    .sessions
                    .iter()
                    .find(|session| session.id == *session_id);
                let title = session
                    .map(crate::app::session_list::session_title)
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "Thread changes".into());
                let branch = session
                    .filter(|session| session.work_dir() == cwd)
                    .and_then(|session| session.branch.as_deref());
                (title, cwd.as_str(), branch)
            }
            PaneTab::Changes { cwd, side, .. } | PaneTab::Review { cwd, side, .. } => {
                let title = match side {
                    Some(crate::ui::git_changes_panel::Side::Staged) => "Staged changes",
                    _ => "Working tree",
                };
                let branch =
                    (cwd == &self.workspace(cx).cwd).then_some(self.git_status.branch.as_str());
                (title.to_string(), cwd.as_str(), branch)
            }
            _ => return None,
        };
        let folder = cwd
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(cwd);
        let location = branch
            .filter(|branch| !branch.is_empty() && *branch != folder)
            .map_or_else(
                || folder.to_string(),
                |branch| format!("{folder} · {branch}"),
            );
        Some((title, location, cwd))
    }

    /// Whether the keys are the file pane's (⌘W closes its tab, Escape
    /// leaves the thread's turn alone): a press landed there last, and it
    /// is on screen. A view over it keeps the press but not the keys.
    pub(crate) fn file_pane_has_keys(&self) -> bool {
        self.file_pane_focused && self.file_pane_drawn
    }

    /// Focuses `tab` or opens it (MonoCode `openEditorTab`, `openChangesTab`,
    /// `openCommitTab`); `pin` keeps it from being a preview.
    pub(crate) fn open_pane_tab(&mut self, tab: PaneTab, pin: bool, cx: &mut Context<Self>) {
        // A browser tab opens beside the Bot's chat; any other tab opens in
        // the workspace, or it would open out of sight.
        if !matches!(tab, PaneTab::Browser { .. }) {
            self.surface_shown_session(None, cx);
            if self.leave_bot_view(cx) {
                self.sync_selection(cx);
            }
        }
        if let PaneTab::Changes { cwd, .. } = &tab {
            self.file_pane.drop_reviews(cwd);
        }
        let focus = match &tab {
            PaneTab::Changes {
                focus: Some(path),
                side,
                ..
            } => Some(DocFocus {
                path: path.clone(),
                side: *side,
            }),
            PaneTab::SessionChanges {
                focus: Some(path), ..
            } => Some(DocFocus {
                path: path.clone(),
                side: None,
            }),
            _ => None,
        };
        let is_diff = tab.is_diff();
        let moved = self
            .file_pane
            .get(&tab.key())
            .is_some_and(|open| !open.same_source(&tab));
        let key = self.file_pane.open(tab, pin);
        self.file_pane_focused = true;
        self.settle_file_pane(cx);
        if is_diff {
            self.ensure_diff_doc(&key, focus, cx);
            if moved {
                self.load_diff_doc(&key, cx);
            }
        }
        cx.notify();
    }

    /// After tabs opened, closed or changed: reviews and pages of closed
    /// tabs go, the editor follows the active file, and an Inbox item's
    /// tab loads what it shows.
    pub(crate) fn settle_file_pane(&mut self, cx: &mut Context<Self>) {
        // The Inbox's pull request review is not a tab.
        let closed = (self.diff_docs.keys())
            .filter(|key| {
                !key.starts_with(crate::ui::diff_viewer::PR_DOC_PREFIX)
                    && self.file_pane.get(key).is_none()
            })
            .cloned()
            .collect();
        self.forget_diff_docs(closed, cx);
        self.blame
            .histories
            .retain(|key, _| self.file_pane.get(key).is_some());
        // A file whose tab went (a preview opened over it) goes with it,
        // unless it holds unsaved edits.
        let orphans: Vec<String> = (self.editor.files.iter())
            .filter(|f| !f.is_dirty())
            .filter(|f| {
                let key = PaneTab::File {
                    path: f.path.clone(),
                }
                .key();
                self.file_pane.get(&key).is_none()
            })
            .map(|f| f.path.clone())
            .collect();
        for path in orphans {
            self.forget_editor_file(&path);
        }
        self.settle_image_tabs(cx);
        self.videos.settle(&self.file_pane);
        self.pdfs.settle(&self.file_pane);
        if let Some(PaneTab::File { path }) = self.file_pane.active() {
            self.editor.requested = Some(path.clone());
            self.editor.files.activate(path);
        }
        if self.file_pane.is_empty() {
            self.file_pane_focused = false;
        }
        self.settle_browser_tabs(cx);
        self.settle_terminal_tabs(cx);
        self.load_work_item_tab(cx);
    }

    fn select_pane_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.file_pane.activate(key) {
            self.file_pane_focused = true;
            self.settle_file_pane(cx);
            // Switching from a browser tab to a file/diff tab while in a
            // Bot's view opens that tab in the workspace.
            if self.bot_covers() && self.active_browser_id().is_none() {
                self.surface_shown_session(None, cx);
                if self.leave_bot_view(cx) {
                    self.sync_selection(cx);
                }
                cx.notify();
                return;
            }
            self.redraw_regions(&[Region::FilePane, Region::Inspector, Region::Titlebar], cx);
        }
    }

    /// Closes a tab; a file with unsaved edits asks first.
    pub(crate) fn request_close_pane_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        match self.file_pane.get(key).cloned() {
            Some(PaneTab::File { path }) => self.request_close_editor_file(&path, cx),
            // Its shell ends, asked first while a job runs in it.
            Some(PaneTab::Terminal { id }) => self.request_close_terminal_ids(vec![id], cx),
            Some(_) => self.drop_pane_tab(key, cx),
            None => {}
        }
    }

    /// Closes the active tab (⌘W); false when the pane is empty.
    pub(crate) fn close_active_pane_tab(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(key) = self.file_pane.active_key().map(str::to_string) else {
            return false;
        };
        self.request_close_pane_tab(&key, cx);
        true
    }

    /// Removes every tab without asking (benches and pictures of the
    /// window: closing a dirty file or a busy terminal would ask and stay).
    pub(crate) fn drop_all_pane_tabs(&mut self, cx: &mut Context<Self>) {
        while let Some(key) = self.file_pane.active_key().map(str::to_string) {
            self.drop_pane_tab(&key, cx);
            if self.file_pane.active_key() == Some(key.as_str()) {
                break;
            }
        }
    }

    /// Removes a tab without asking.
    pub(crate) fn drop_pane_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.file_pane.close(key).is_some() {
            self.settle_file_pane(cx);
            cx.notify();
        }
    }

    /// The chat, with the file pane beside it (right, or left once swapped)
    /// while it has tabs.
    pub(crate) fn render_workspace_split(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.render_pane_tree(cx).into_any_element();
        // A notice with no tab to show it over goes to the window's
        // corner (`render_editor_corner_notice`), not into an empty pane.
        if self.file_pane.is_empty() {
            return div()
                .size_full()
                .flex()
                .capture_any_mouse_down(cx.listener(|this, _, _, _| this.file_pane_focused = false))
                .child(chat)
                .into_any_element();
        }
        self.split_with_file_pane("workspace-file-split", chat, cx)
    }

    /// Places `Region::FilePane` beside `main` (right, or left once swapped),
    /// tracking `file_pane_focused` and `file_pane_shares` for both the
    /// workspace and a Bot's view.
    pub(crate) fn split_with_file_pane(
        &mut self,
        split_id: &'static str,
        main: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = div()
            .size_full()
            .flex()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.file_pane_focused = false))
            .child(main);
        // The chat keeps its room beside the file pane (and the file pane
        // as much; `SplitPane` halves a window too narrow for both).
        let min = crate::ui::scale::px(crate::ui::layout::CHAT_MIN_WIDTH);
        let weak = cx.entity().downgrade();
        let pane = div()
            .size_full()
            .flex()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.file_pane_focused = true))
            .child(self.regions.element(
                Region::FilePane,
                StyleRefinement::default().size_full(),
                cx,
            ));
        // The shares stay [chat, pane] whichever side the pane is on.
        let left = self.file_pane_left;
        let [chat_share, pane_share] = self.file_pane_shares;
        let sizes = if left {
            [pane_share, chat_share]
        } else {
            [chat_share, pane_share]
        };
        let split = SplitPane::new(split_id, Axis::Horizontal, min)
            .gap(px(PANEL_GAP))
            .sizes(&sizes)
            .on_resize(move |shares, _window, cx| {
                let landed = weak.update(cx, |this, _| {
                    if let [first, second] = shares {
                        this.file_pane_shares = if left {
                            [*second, *first]
                        } else {
                            [*first, *second]
                        };
                    }
                });
                if let Err(err) = landed {
                    log::debug!("file pane resize after app drop: {err:#}");
                }
            });
        if left {
            split.pane(pane).pane(main)
        } else {
            split.pane(main).pane(pane)
        }
        .into_any_element()
    }

    pub(crate) fn render_file_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let glass = self.glass(cx);
        let body = match self.file_pane.active() {
            Some(PaneTab::Browser { id }) => self.render_browser_tab(*id, cx),
            Some(PaneTab::Terminal { id }) => self.render_terminal_tab_page(*id, cx),
            Some(tab) if tab.is_diff() => self.render_diff_doc(&tab.key(), cx),
            Some(tab @ PaneTab::FileHistory { .. }) => self.render_file_history(tab, cx),
            Some(PaneTab::Video { path }) => self.render_video_tab(path),
            Some(PaneTab::Pdf { path }) => self.render_pdf_tab(path, cx),
            Some(PaneTab::Image { path }) => self.render_image_tab(path, cx),
            Some(PaneTab::WorkItem { key }) => self.render_work_item_tab(key, cx),
            Some(PaneTab::Race { id }) => self.render_race_tab(id, cx),
            _ => self.render_editor_file(cx).into_any_element(),
        };
        glass
            .card(div().flex().flex_col().flex_1().min_w_0().h_full(), cx)
            .child(self.render_pane_tabs(cx))
            .children(
                self.render_editor_notice(cx)
                    .map(|alert| div().p_2().child(alert)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(body),
            )
            .children(self.render_editor_close_confirm(cx))
            .children(self.render_race_keep_confirm(cx))
            .children(self.render_pane_tab_menu(cx))
    }

    fn render_pane_tabs(&self, cx: &Context<Self>) -> impl IntoElement {
        let tabs = self.file_pane.entries().iter().map(|entry| {
            let (mut label, _) = entry.tab.label();
            if let PaneTab::Browser { id } = &entry.tab
                && let Some(tab) = self.browser.tabs.get(id)
            {
                label = tab.label();
            }
            if let PaneTab::Terminal { id } = &entry.tab
                && let Some(title) = self.terminal_tab_label(*id, cx)
            {
                label = title;
            }
            let (icon, dirty) = match &entry.tab {
                PaneTab::WorkItem { key } => {
                    let (name, icon) = self.work_item_tab_label(key, cx);
                    label = name;
                    (icon, false)
                }
                PaneTab::File { path } => (
                    if crate::ui::editor_pane::csv_preview::is_csv_path(path) {
                        IconName::FileSpreadsheet
                    } else {
                        IconName::FileCode
                    },
                    self.editor.files.is_dirty(path),
                ),
                PaneTab::Video { .. } => (IconName::FileVideoCamera, false),
                PaneTab::Pdf { .. } => (IconName::FileText, false),
                PaneTab::Image { .. } => (IconName::FileImage, false),
                PaneTab::Commit { .. } => (IconName::GitCommitHorizontal, false),
                PaneTab::FileHistory { .. } => (IconName::History, false),
                PaneTab::Browser { .. } => (IconName::Globe, false),
                PaneTab::Terminal { .. } => (IconName::Terminal, false),
                PaneTab::Race { id } => {
                    if let Some(race) = self.races.book.get(id) {
                        label = format!("Race: {}", race.headline());
                    }
                    (IconName::Columns2, false)
                }
                PaneTab::Review { .. }
                | PaneTab::Changes { .. }
                | PaneTab::SessionChanges { .. } => (IconName::GitBranch, false),
            };
            let scope = self.diff_scope(&entry.tab, cx);
            if let Some((title, _, _)) = &scope
                && matches!(entry.tab, PaneTab::SessionChanges { .. })
            {
                label = title.clone();
            }
            let tab = EditorTab::new(entry.tab.key(), label)
                .icon(icon)
                .dirty(dirty)
                .preview(entry.preview);
            match scope {
                Some((title, location, cwd)) => tab.tooltip(format!("{title}\n{location}\n{cwd}")),
                None => tab,
            }
        });
        let strip = EditorTabs::new("file-pane-tabs", tabs)
            .on_select(cx.listener(|this, key: &SharedString, _, cx| this.select_pane_tab(key, cx)))
            .on_close(
                cx.listener(|this, key: &SharedString, _, cx| this.request_close_pane_tab(key, cx)),
            )
            .on_keep(cx.listener(|this, key: &SharedString, _, cx| {
                this.file_pane.keep(key);
                this.redraw_regions(&[Region::FilePane], cx);
            }))
            .on_menu({
                let weak = cx.entity().downgrade();
                move |key, position, _window, cx| {
                    let opened =
                        weak.update(cx, |this, cx| this.open_pane_tab_menu(key, position, cx));
                    if let Err(err) = opened {
                        log::debug!("tab menu after app drop: {err:#}");
                    }
                }
            })
            .on_reorder({
                let weak = cx.entity().downgrade();
                move |from, to, _window, cx| {
                    let moved = weak.update(cx, |this, cx| {
                        this.file_pane.reorder(from, to);
                        this.redraw_regions(&[Region::FilePane], cx);
                    });
                    if let Err(err) = moved {
                        log::debug!("tab reorder after app drop: {err:#}");
                    }
                }
            });
        match self.file_pane.active_key() {
            Some(active) => strip.selected(active.to_string()),
            None => strip,
        }
    }
}
