//! MonoCode `BranchPicker` and `WorktreeBasePicker`: a 280px popover rising
//! from its chip, with a search field, the branches (remote ones badged),
//! an inline git error, and, for the branch picker, "Create and checkout
//! …" / "New branch". Keyboard: ↑/↓ (clamped), Enter, Esc.

use bencode_ui::overlays::PromptDialog;
use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, Window, anchored, deferred, div, prelude::*,
};

use crate::ui::scale::px;

use super::focus_later;
use super::menus::popover_surface;
use crate::app::BenCodeApp;
use crate::app::workspace_sync::BranchTarget;
use crate::git;
use crate::ui::app_callback::app_callback;
use crate::ui::composer::ComposerPopover;
use crate::ui::frost::{POPOVER_RADIUS, frost};
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// MonoCode `MENU_WIDTH`, `MENU_MIN_HEIGHT`, `MENU_MAX_HEIGHT`.
const MENU_WIDTH: f32 = 280.0;
const MENU_MIN_HEIGHT: f32 = 180.0;
const MENU_MAX_HEIGHT: f32 = 280.0;
const ROW_HEIGHT: f32 = 32.0;

/// Which chip the popover belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchPickerKind {
    /// Switch or create the checkout's branch.
    Branch,
    /// The branch a new worktree starts from.
    Base,
}

/// The open popover's highlight, and a switch in flight or its failure.
#[derive(Clone, Debug, Default)]
pub struct BranchPickerUi {
    pub active: usize,
    pub busy: bool,
    pub error: Option<String>,
}

/// Another live worktree that already has this branch checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchWorktree {
    pub path: String,
    pub is_main: bool,
}

impl BranchWorktree {
    fn badge_label(&self) -> &'static str {
        if self.is_main { "main" } else { "worktree" }
    }
}

/// One branch row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchRow {
    pub branch: git::Branch,
    /// The name shown: a remote branch without its remote.
    pub label: String,
    /// The remote's name, shown as a badge.
    pub remote: Option<String>,
    /// Another live worktree holding this local branch; picking the row jumps
    /// to that worktree instead of failing `git switch`.
    pub worktree: Option<BranchWorktree>,
    pub selected: bool,
}

/// MonoCode `rows`: branches whose name (and remote) contain `query`.
pub fn branch_rows(
    branches: &[git::Branch],
    worktrees: &[git::Worktree],
    query: &str,
    current: &str,
    current_cwd: &str,
) -> Vec<BranchRow> {
    let needle = query.trim().to_lowercase();
    branches
        .iter()
        .filter_map(|branch| {
            let (remote, label) = match branch.name.split_once('/').filter(|_| branch.remote) {
                Some((remote, name)) => (Some(remote.to_string()), name.to_string()),
                None => (None, branch.name.clone()),
            };
            let hay = match &remote {
                Some(remote) => format!("{label} {remote}"),
                None => label.clone(),
            };
            let selected = !branch.remote && branch.name == current;
            let worktree = (!branch.remote && !selected)
                .then(|| {
                    worktrees.iter().find(|tree| {
                        !tree.missing
                            && tree.branch.as_deref() == Some(branch.name.as_str())
                            && !crate::app::same_project_path(&tree.path, current_cwd)
                    })
                })
                .flatten()
                .map(|tree| BranchWorktree {
                    path: tree.path.clone(),
                    is_main: tree.is_main,
                });
            (needle.is_empty() || hay.to_lowercase().contains(&needle)).then(|| BranchRow {
                selected,
                branch: branch.clone(),
                label,
                remote,
                worktree,
            })
        })
        .collect()
}

/// MonoCode `WorktreeBasePicker` rows: each ref once, matched on its name.
pub fn base_rows(branches: &[git::Branch], query: &str, base: &str) -> Vec<BranchRow> {
    let needle = query.trim().to_lowercase();
    let mut seen = std::collections::HashSet::new();
    branches
        .iter()
        .filter(|branch| seen.insert(branch.name.clone()))
        .filter(|branch| needle.is_empty() || branch.name.to_lowercase().contains(&needle))
        .map(|branch| BranchRow {
            selected: branch.full_ref() == base || branch.name == base,
            branch: branch.clone(),
            label: branch.name.clone(),
            remote: None,
            worktree: None,
        })
        .collect()
}

/// MonoCode `createRow`: the typed name, unless a local branch has it.
pub fn create_name(branches: &[git::Branch], query: &str) -> Option<String> {
    let name = query.trim();
    let taken = branches.iter().any(|b| !b.remote && b.name == name);
    (!taken).then(|| name.to_string())
}

impl BenCodeApp {
    fn open_picker_kind(&self) -> Option<BranchPickerKind> {
        if self.popover_open(ComposerPopover::Branch) {
            Some(BranchPickerKind::Branch)
        } else if self.popover_open(ComposerPopover::Base) {
            Some(BranchPickerKind::Base)
        } else {
            None
        }
    }

    /// The branch the focused checkout is on.
    fn current_branch(&self, cx: &gpui::App) -> String {
        self.composer_branch(self.selected_session(), cx)
            .unwrap_or_default()
    }

    fn picker_rows(&self, kind: BranchPickerKind, cx: &App) -> Vec<BranchRow> {
        let query = self.branch_search_input.read(cx).text();
        let workspace = self.workspace(cx);
        match kind {
            BranchPickerKind::Branch => {
                let cwd = self.workspace_cwd();
                branch_rows(
                    &workspace.branches,
                    &workspace.worktrees,
                    query,
                    &self.current_branch(cx),
                    &cwd,
                )
            }
            BranchPickerKind::Base => base_rows(
                &workspace.branches,
                query,
                self.new_worktree_base().unwrap_or("HEAD"),
            ),
        }
    }

    /// Opens (or closes) a branch popover, empty and focused.
    pub(super) fn toggle_branch_picker(&mut self, kind: BranchPickerKind, cx: &mut Context<Self>) {
        let open = self.open_picker_kind() != Some(kind);
        self.close_composer_popovers(cx);
        if !open {
            self.refocus_prompt(cx);
            return;
        }
        match kind {
            BranchPickerKind::Branch => self.composer_popover = Some(ComposerPopover::Branch),
            BranchPickerKind::Base => self.composer_popover = Some(ComposerPopover::Base),
        }
        self.branch_picker = BranchPickerUi::default();
        let placeholder = match kind {
            BranchPickerKind::Branch => "Search or create a branch...",
            BranchPickerKind::Base => "Search base branches…",
        };
        self.branch_search_input.update(cx, |input, cx| {
            input.set_text("", cx);
            input.set_placeholder(placeholder, cx);
        });
        // Opens on the checked-out (or chosen base) branch, scrolled to it.
        let selected = self
            .picker_rows(kind, cx)
            .iter()
            .position(|row| row.selected);
        self.branch_picker.active = selected.unwrap_or(0);
        self.composer_menus
            .branch_list
            .reveal(self.branch_picker.active);
        focus_later(
            gpui::Focusable::focus_handle(self.branch_search_input.read(cx), cx),
            cx,
        );
        self.redraw_composer(cx);
    }

    /// Opening the picker also emits Changed when it clears the search.
    pub fn on_branch_query_changed(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.open_picker_kind() else {
            return;
        };
        self.branch_picker.active = if self.branch_search_input.read(cx).text().is_empty() {
            self.picker_rows(kind, cx)
                .iter()
                .position(|row| row.selected)
                .unwrap_or(0)
        } else {
            0
        };
        self.composer_menus
            .branch_list
            .reveal(self.branch_picker.active);
        self.branch_picker.error = None;
        self.redraw_composer(cx);
    }

    /// Closes the popover; with `refocus` the prompt takes the keyboard.
    pub fn close_branch_picker(&mut self, refocus: bool, cx: &mut Context<Self>) {
        self.close_popover(ComposerPopover::Branch);
        self.close_popover(ComposerPopover::Base);
        self.branch_picker = BranchPickerUi::default();
        if refocus {
            self.refocus_prompt(cx);
        }
        self.redraw_composer(cx);
    }

    /// ↑/↓, Enter and Esc in the popover's search.
    pub fn branch_picker_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(kind) = self.open_picker_kind() else {
            return false;
        };
        let rows = self.picker_rows(kind, cx);
        let last = rows.len().saturating_sub(1);
        match key {
            "up" => self.branch_picker.active = self.branch_picker.active.saturating_sub(1),
            "down" => self.branch_picker.active = (self.branch_picker.active + 1).min(last),
            "enter" => match rows.get(self.branch_picker.active) {
                Some(row) => self.pick_branch_row(kind, row.clone(), cx),
                None if kind == BranchPickerKind::Branch => {
                    let query = self.branch_search_input.read(cx).text().to_string();
                    if let Some(name) = create_name(&self.workspace(cx).branches, &query)
                        .filter(|name| !name.is_empty())
                    {
                        self.create_from_picker(name, cx);
                    }
                }
                None => {}
            },
            "escape" => self.close_branch_picker(true, cx),
            _ => return false,
        }
        self.composer_menus
            .branch_list
            .reveal(self.branch_picker.active);
        self.redraw_composer(cx);
        true
    }

    fn pick_branch_row(&mut self, kind: BranchPickerKind, row: BranchRow, cx: &mut Context<Self>) {
        if self.branch_picker.busy {
            return;
        }
        match kind {
            BranchPickerKind::Base => {
                self.set_worktree_base(&row.branch.full_ref(), cx);
                self.close_branch_picker(true, cx);
            }
            BranchPickerKind::Branch if row.selected => self.close_branch_picker(true, cx),
            BranchPickerKind::Branch => {
                if let Some(wt) = row.worktree {
                    self.close_branch_picker(true, cx);
                    self.select_worktree_path(&wt.path, Some(row.branch.name), cx);
                    return;
                }
                self.branch_picker.busy = true;
                self.branch_picker.error = None;
                self.switch_to_branch(BranchTarget::Existing(row.branch), false, cx);
            }
        }
    }

    /// "Create and checkout name", or with no name the New branch dialog.
    fn create_from_picker(&mut self, name: String, cx: &mut Context<Self>) {
        if self.branch_picker.busy {
            return;
        }
        if name.is_empty() {
            self.close_branch_picker(false, cx);
            self.branch_create_input
                .update(cx, |input, cx| input.set_text("", cx));
            self.branch_create_open = true;
            cx.notify();
            return;
        }
        self.branch_picker.busy = true;
        self.branch_picker.error = None;
        self.switch_to_branch(BranchTarget::New(name), false, cx);
    }

    /// A switch started from the popover ended (MonoCode `run`): done
    /// closes it, a failure stays in it.
    pub fn finish_branch_switch(&mut self, error: Option<String>, cx: &mut Context<Self>) -> bool {
        if !self.popover_open(ComposerPopover::Branch) {
            return false;
        }
        match error {
            None => self.close_branch_picker(true, cx),
            Some(error) => {
                self.branch_picker.busy = false;
                self.branch_picker.error = Some(error);
                focus_later(
                    gpui::Focusable::focus_handle(self.branch_search_input.read(cx), cx),
                    cx,
                );
                self.redraw_composer(cx);
            }
        }
        true
    }

    /// The popover hanging above its chip (MonoCode `Popover side="top"`),
    /// to be placed at the chip's top-left corner.
    pub(super) fn render_branch_popover(
        &self,
        kind: BranchPickerKind,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let ui = &self.branch_picker;
        let rows = self.picker_rows(kind, cx);
        let query = self.branch_search_input.read(cx).text().to_string();
        let search = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(10.0))
            .border_b_1()
            .border_color(colors.border)
            .child(
                Icon::new(IconName::Search)
                    .size(IconSize::Xs)
                    .color(fg.ink(Ink::Secondary)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(
                        if kind == BranchPickerKind::Base {
                            Text::Base
                        } else {
                            Text::Md
                        }
                        .px(),
                    )
                    .when(ui.busy, |el| el.opacity(0.6))
                    .child(self.branch_search_input.clone()),
            );
        let empty = rows.is_empty().then(|| {
            let text = match kind {
                BranchPickerKind::Base => "No matching branches",
                _ if query.trim().is_empty() => "No branches",
                _ => "No matching branches",
            };
            div()
                .px_3()
                .py_4()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Secondary))
                .child(text)
        });
        let busy = ui.busy;
        let active = ui.active;
        let list_height =
            px((rows.len() as f32 * ROW_HEIGHT + 12.)
                .clamp(MENU_MIN_HEIGHT - 42., MENU_MAX_HEIGHT));
        let list = self.composer_menus.branch_list.render(
            "branch-picker-list",
            rows,
            px(ROW_HEIGHT),
            cx,
            move |_, ix, row, cx| {
                let highlighted = ix == active;
                let picked = row.clone();
                let badge = row
                    .remote
                    .clone()
                    .or_else(|| row.worktree.as_ref().map(|wt| wt.badge_label().to_string()));
                div()
                    .id(("branch-row", ix))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .rounded(px(8.0))
                    .text_size(Text::Md.px())
                    .text_color(fg)
                    .when(highlighted, |el| el.bg(fg.fill(Fill::Selected)))
                    .when(busy, |el| el.opacity(0.6))
                    .when(!busy, |el| {
                        el.cursor_pointer()
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if this.branch_picker.active != ix {
                                    this.branch_picker.active = ix;
                                    this.redraw_composer(cx);
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick_branch_row(kind, picked.clone(), cx)
                            }))
                    })
                    .child(if row.selected {
                        Icon::new(IconName::Check).size(IconSize::Xs).color(fg)
                    } else {
                        Icon::new(IconName::GitBranch)
                            .size(IconSize::Xs)
                            .color(fg.ink(Ink::Secondary))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(row.selected, |el| el.font_weight(FontWeight::MEDIUM))
                            .child(SharedString::from(row.label.clone())),
                    )
                    .children(badge.map(|badge| {
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .bg(fg.fill(Fill::Hover))
                            .text_size(Text::Xs.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(SharedString::from(badge))
                    }))
                    .into_any_element()
            },
        );
        let error = ui.error.clone().map(|error| {
            div()
                .id("branch-picker-error")
                .flex_none()
                .max_h(px(80.0))
                .overflow_y_scroll()
                .overflow_x_hidden()
                .px(px(10.0))
                .py_2()
                .border_t_1()
                .border_color(colors.border)
                .text_size(Text::Sm.px())
                .line_height(px(16.0))
                .text_color(colors.danger.opacity(0.9))
                .child(error)
        });
        let create = (kind == BranchPickerKind::Branch)
            .then(|| create_name(&self.workspace(cx).branches, &query))
            .flatten()
            .map(|name| {
                let label = if name.is_empty() {
                    "New branch".to_string()
                } else {
                    format!("Create and checkout {name}")
                };
                let hover = fg.fill(Fill::Selected);
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(colors.border)
                    .p_1()
                    .child(
                        div()
                            .id("branch-picker-create")
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .h(px(30.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .text_size(Text::Md.px())
                            .text_color(fg.opacity(0.75))
                            .when(busy, |el| el.opacity(0.6))
                            .when(!busy, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.bg(hover).text_color(fg))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.create_from_picker(name.clone(), cx)
                                    }))
                            })
                            .child(Icon::new(IconName::Plus).size(IconSize::Sm))
                            .child(div().min_w_0().truncate().child(label)),
                    )
            });
        let panel = div()
            .id("composer-branch-popover")
            .w(px(MENU_WIDTH))
            .min_h(px(MENU_MIN_HEIGHT))
            .max_h(px(MENU_MAX_HEIGHT))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(colors.border)
            .child(frost(POPOVER_RADIUS, cx))
            .shadow_xl()
            .child(search)
            .child(
                div()
                    .h(list_height)
                    .min_h_0()
                    .p(px(6.0))
                    .map(|el| match empty {
                        Some(empty) => el.child(empty),
                        None => el.child(list),
                    }),
            )
            .children(error)
            .children(create);
        // Rising from the chip's top-left corner; the chip's top bar clips,
        // so the popover is drawn deferred, over everything.
        div()
            .absolute()
            .top_0()
            .left_0()
            .child(
                deferred(
                    anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(0.0), px(-4.0)))
                        .snap_to_window()
                        .child(popover_surface(panel, cx)),
                )
                .with_priority(3),
            )
            .into_any_element()
    }

    /// MonoCode `CreateBranchDialog`: "New branch" with no name typed.
    pub fn render_branch_create_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.branch_create_open {
            return None;
        }
        let close = app_callback(cx, |this, cx| {
            this.branch_create_open = false;
            this.refocus_prompt(cx);
            cx.notify();
        });
        let submit = cx.listener(|this, name: &str, _, cx| {
            this.branch_create_open = false;
            this.switch_to_branch(BranchTarget::New(name.trim().to_string()), false, cx);
        });
        Some(
            PromptDialog::new(
                "composer-new-branch",
                "New branch",
                &self.branch_create_input,
                close,
            )
            .label("Branch name")
            .submit("Create and checkout")
            .check(|text| {
                if text.trim().is_empty() {
                    Err("A name is required".into())
                } else {
                    Ok(())
                }
            })
            .on_submit(move |name: &str, window: &mut Window, cx: &mut App| {
                submit(name, window, cx)
            })
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(name: &str, remote: bool) -> git::Branch {
        git::Branch {
            name: name.into(),
            remote,
            current: false,
        }
    }

    fn worktree(path: &str, branch: &str, is_main: bool, missing: bool) -> git::Worktree {
        git::Worktree {
            path: path.into(),
            branch: Some(branch.into()),
            is_main,
            missing,
            ..Default::default()
        }
    }

    #[test]
    fn rows_badge_remotes_and_match_name_or_remote() {
        let branches = [
            branch("main", false),
            branch("feature/x", false),
            branch("origin/feature/x", true),
        ];
        let rows = branch_rows(&branches, &[], "", "main", "/repo");
        assert!(rows[0].selected);
        assert_eq!(rows[2].label, "feature/x");
        assert_eq!(rows[2].remote.as_deref(), Some("origin"));
        assert_eq!(
            branch_rows(&branches, &[], "origin", "main", "/repo").len(),
            1
        );
        assert_eq!(
            branch_rows(&branches, &[], "FEAT", "main", "/repo").len(),
            2
        );
    }

    #[test]
    fn rows_mark_branches_checked_out_in_other_live_worktrees() {
        let branches = [
            branch("main", false),
            branch("mc/current", false),
            branch("mc/other", false),
            branch("mc/gone", false),
            branch("origin/mc/other", true),
        ];
        let worktrees = [
            worktree("/repo", "main", true, false),
            worktree("/repo-worktrees/mc-current", "mc/current", false, false),
            worktree("/repo-worktrees/mc-other", "mc/other", false, false),
            worktree("/repo-worktrees/mc-gone", "mc/gone", false, true),
        ];
        let rows = branch_rows(
            &branches,
            &worktrees,
            "",
            "mc/current",
            "/repo-worktrees/mc-current",
        );
        assert_eq!(
            rows[0].worktree,
            Some(BranchWorktree {
                path: "/repo".into(),
                is_main: true,
            })
        );
        assert_eq!(rows[0].worktree.as_ref().unwrap().badge_label(), "main");
        assert!(rows[1].selected);
        assert_eq!(rows[1].worktree, None);
        assert_eq!(
            rows[2].worktree,
            Some(BranchWorktree {
                path: "/repo-worktrees/mc-other".into(),
                is_main: false,
            })
        );
        assert_eq!(rows[2].worktree.as_ref().unwrap().badge_label(), "worktree");
        // Missing worktrees are pruned on switch instead of jumped to.
        assert_eq!(rows[3].worktree, None);
        assert_eq!(rows[4].worktree, None);
    }

    #[test]
    fn create_row_hides_for_an_existing_local_name() {
        let branches = [branch("main", false), branch("origin/dev", true)];
        assert_eq!(create_name(&branches, " main "), None);
        assert_eq!(
            create_name(&branches, "origin/dev").as_deref(),
            Some("origin/dev")
        );
        assert_eq!(create_name(&branches, "").as_deref(), Some(""));
    }

    #[test]
    fn base_rows_are_unique_refs() {
        let branches = [
            branch("main", false),
            branch("main", false),
            branch("origin/main", true),
        ];
        let rows = base_rows(&branches, "main", "origin/main");
        assert_eq!(rows.len(), 2);
        assert!(rows[1].selected);
    }
}
