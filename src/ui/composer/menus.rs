//! Shared behaviour of the composer's popovers (MonoCode `Popover`): the
//! open menu takes keyboard focus, a mouse-down outside every popover and
//! its chip dismisses it, and closing with Esc or a pick hands focus back
//! to the prompt.

use gpui::{App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, Window};

use super::PERMISSION_MODES;
use super::model_picker::{FooterMenu, ModelTab, ModelsAnchor};
use crate::app::BenCodeApp;
use crate::ui::composer::ComposerPopover;
use crate::ui::explorer_menu::{self, MenuAction, MenuEntry, MenuPlace, MenuView};

/// MonoCode `WorkspacePicker` popover width.
const WORKSPACE_MENU_WIDTH: f32 = 240.0;

pub struct WorkspaceMenu {
    pub active: Option<usize>,
}

pub struct MenuState {
    pub(super) branch_list: super::search_popover::PickerList,
    pub(super) folder_list: super::search_popover::PickerList,
    pub(super) mcp_list: super::search_popover::PickerList,
    /// Focused while a keyboard-driven menu (access, model) is open.
    pub focus: FocusHandle,
    /// Highlighted row of the access picker.
    pub access_index: usize,
    /// The access picker was opened by the automation being edited.
    pub access_automation: bool,
    /// Active provider tab of the model picker.
    pub model_tab: ModelTab,
    /// The next pick opens a separate thread with the conversation so far.
    pub model_fork: bool,
    /// Model hovered or highlighted in the picker; its row shows its effort.
    pub model_hovered: Option<String>,
    /// The menu open from the model picker's bottom bar.
    pub model_footer_menu: Option<FooterMenu>,
    /// The keyboard's row in that menu.
    pub model_footer_index: usize,
    /// How far down the window the composer's model chip sits, in points,
    /// measured as it paints: the room the picker has above it.
    pub model_chip_top: std::rc::Rc<std::cell::Cell<f32>>,
    /// This press began on a chip that opens a bottom-bar menu.
    pub footer_trigger_press: bool,
    /// The level the pointer is on in the hovered row's effort gauge.
    pub model_gauge_hover: Option<usize>,
    /// The level that gauge last showed, and whether as a preview: where
    /// its bars ease from.
    pub model_gauge_from: Option<(usize, bool)>,
    /// Whether the model menus should draw their keyboard cursor.
    pub model_keyboard_highlight: bool,
    /// The models opened on their own, and by which trigger.
    pub models_only: Option<ModelsAnchor>,
    /// The model setting whose pill menu is open (MonoCode `SelectPill`),
    /// by its id.
    pub pill_menu: Option<String>,
    /// The context meter's card, pinned open by a click.
    pub context_pinned: bool,
    /// The checkout menu of a new thread, and its highlighted row.
    pub workspace_menu: Option<WorkspaceMenu>,
    /// The recent-models menu (⌘.) and its highlighted row.
    pub recent_open: bool,
    pub recent_index: usize,
    /// A finished turn's Handoff menu.
    pub handoff: Option<super::handoff::HandoffMenu>,
    /// A mouse-down this dispatch landed inside a popover or its chip.
    click_inside: bool,
    /// The outside-click check for this dispatch is already queued.
    check_queued: bool,
}

impl MenuState {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            branch_list: Default::default(),
            folder_list: Default::default(),
            mcp_list: Default::default(),
            access_index: 0,
            access_automation: false,
            model_tab: ModelTab::default(),
            model_fork: false,
            model_hovered: None,
            model_footer_menu: None,
            model_footer_index: 0,
            model_chip_top: Default::default(),
            footer_trigger_press: false,
            model_gauge_hover: None,
            model_gauge_from: None,
            model_keyboard_highlight: false,
            models_only: None,
            pill_menu: None,
            context_pinned: false,
            workspace_menu: None,
            recent_open: false,
            recent_index: 0,
            handoff: None,
            click_inside: false,
            check_queued: false,
        }
    }
}

/// Moves window focus to `handle` once the current update ends.
pub fn focus_later(handle: FocusHandle, cx: &mut App) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window()
            && let Err(err) = window.update(cx, |_, window, cx| window.focus(&handle, cx))
        {
            log::debug!("composer: could not move focus: {err:#}");
        }
    });
}

/// Draws a chip's popover over everything (MonoCode `Popover` portals to
/// the body); painted in place, whatever comes later in the composer would
/// show through it.
pub(super) fn over_composer(popover: impl IntoElement) -> gpui::Deferred {
    gpui::deferred(popover).with_priority(3)
}

/// Makes `el` part of the open popover: mouse-downs on it never dismiss,
/// mouse-downs outside it do unless they land on another part.
pub(crate) fn popover_surface<E: InteractiveElement>(el: E, cx: &Context<BenCodeApp>) -> E {
    popover_anchor(el, cx)
        // Drawn over the transcript: a press here must not reach what is under it.
        .occlude()
        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
            this.queue_outside_check(window, cx);
        }))
}

/// A chip that toggles a popover: clicking it never counts as outside, so
/// its own click can close the popover instead of reopening it.
pub(crate) fn popover_anchor<E: InteractiveElement>(el: E, cx: &Context<BenCodeApp>) -> E {
    el.capture_any_mouse_down(cx.listener(|this, _, window, cx| {
        this.composer_menus.click_inside = true;
        this.queue_outside_check(window, cx);
    }))
}

impl BenCodeApp {
    /// Every part of the popover has seen the mouse-down once the dispatch
    /// ends; only then is it known whether the press was outside them all.
    fn queue_outside_check(&mut self, window: &Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.composer_menus.check_queued, true) {
            return;
        }
        cx.defer_in(window, |this, _, cx| {
            this.composer_menus.check_queued = false;
            if !std::mem::take(&mut this.composer_menus.click_inside) {
                this.close_composer_popovers(cx);
            }
        });
    }

    pub fn focus_composer_menu(&self, cx: &mut App) {
        focus_later(self.composer_menus.focus.clone(), cx);
    }

    pub fn refocus_prompt(&self, cx: &mut App) {
        focus_later(self.prompt_input.read(cx).focus_handle(cx), cx);
    }

    /// A right-click or dropdown menu the shell or a region draws over the
    /// window: a browser page hides under it as under a dialog.
    pub fn context_menu_open(&self, cx: &App) -> bool {
        self.git_menu_open()
            || self.tree_menu_open()
            || self.sidebar_menu_open()
            || self.rail_menu_open()
            || self.tab_menu_open()
            || self.pane_tab_menu_open()
            || self.bot_chat_picker_open()
            || self.terminal_menu_open(cx)
    }

    /// Keys while a composer menu holds focus (MonoCode `onMenuKey`).
    pub fn handle_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.lightbox_menu_open() {
            self.lightbox_menu_key(key, cx)
        } else if self.git_menu_open() {
            self.git_menu_key(key, cx)
        } else if self.tree_menu_open() {
            self.tree_menu_key(key, cx)
        } else if self.sidebar_menu_open() {
            self.sidebar_menu_key(key, cx)
        } else if self.rail_menu_open() {
            self.rail_menu_key(key, cx)
        } else if self.tab_menu_open() {
            self.tab_menu_key(key, cx)
        } else if self.pane_tab_menu_open() {
            self.pane_tab_menu_key(key, cx)
        } else if self.bot_chat_picker_open() {
            self.bot_chat_picker_key(key, cx)
        } else if self.terminal_menu_open(cx) {
            self.terminal_menu_key(key, cx)
        } else if self.composer_menus.handoff.is_some() {
            self.handoff_menu_key(key, cx)
        } else if self.composer_menus.workspace_menu.is_some() {
            self.workspace_menu_key(key, cx)
        } else if self.popover_open(ComposerPopover::Access) {
            self.access_menu_key(key, cx)
        } else if self.popover_open(ComposerPopover::Model) {
            self.model_menu_key(key, cx)
        } else if self.composer_menus.recent_open {
            self.recent_menu_key(key, cx)
        } else {
            false
        }
    }

    /// MonoCode `AccessPicker`: ↑/↓ stop at the ends, Enter picks, Esc
    /// closes; both hand focus back to the prompt.
    fn access_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let last = PERMISSION_MODES.len() - 1;
        let index = &mut self.composer_menus.access_index;
        match key {
            "down" => *index = (*index + 1).min(last),
            "up" => *index = index.saturating_sub(1),
            "enter" => {
                let mode = PERMISSION_MODES[(*index).min(last)].0;
                self.pick_access(mode, cx);
            }
            "escape" => self.close_access_picker(cx),
            _ => return false,
        }
        if self.composer_menus.access_automation {
            self.redraw_regions(&[crate::ui::region::Region::Surface], cx);
        } else {
            self.redraw_composer(cx);
        }
        true
    }
}

impl BenCodeApp {
    /// MonoCode `WorkspacePicker` rows: the project checkout, a new
    /// worktree (made on the first send), then each existing worktree by
    /// branch with its folder underneath.
    fn workspace_menu_entries(&self, cx: &gpui::App) -> Vec<MenuEntry> {
        let focused = self.worktree_focus().map(|f| f.path.clone());
        let new_tree = self.new_worktree_base().is_some();
        let mut entries = vec![
            MenuEntry::Item(
                MenuAction::new("current", "Current checkout")
                    .checked(!new_tree && focused.is_none()),
            ),
            MenuEntry::Item(
                MenuAction::new("new-worktree", "New worktree")
                    .shortcut("⌘⇧G")
                    .checked(new_tree),
            ),
        ];
        let trees: Vec<_> = self
            .workspace(cx)
            .worktrees
            .iter()
            .filter(|w| !w.is_main && !w.missing)
            .collect();
        if !trees.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        entries.extend(trees.into_iter().map(|tree| {
            MenuEntry::Item(
                MenuAction::new(
                    "tree",
                    tree.branch.clone().unwrap_or_else(|| tree.head.clone()),
                )
                .description(Some(tree.path.clone()))
                .checked(!new_tree && focused.as_deref() == Some(tree.path.as_str())),
            )
        }));
        entries
    }

    pub(super) fn toggle_workspace_menu(&mut self, cx: &mut Context<Self>) {
        if self.composer_menus.workspace_menu.is_some() {
            self.composer_menus.workspace_menu = None;
            self.refocus_prompt(cx);
        } else {
            self.close_composer_popovers(cx);
            self.composer_menus.workspace_menu = Some(WorkspaceMenu { active: None });
            self.focus_composer_menu(cx);
        }
        self.redraw_composer(cx);
    }

    /// Row `index` picked: the project checkout, a new worktree, or that
    /// existing worktree.
    fn pick_workspace(&mut self, index: usize, cx: &mut Context<Self>) {
        self.composer_menus.workspace_menu = None;
        self.refocus_prompt(cx);
        let entries = self.workspace_menu_entries(cx);
        let Some(MenuEntry::Item(action)) = entries.get(index) else {
            return;
        };
        match action.id {
            "new-worktree" => self.set_new_worktree(true, cx),
            id => {
                self.set_new_worktree(false, cx);
                let focus = action
                    .description
                    .as_deref()
                    .filter(|_| id == "tree")
                    .and_then(|path| self.workspace(cx).worktrees.iter().find(|w| w.path == path))
                    .map(|tree| crate::app::WorktreeFocus {
                        path: tree.path.clone(),
                        branch: tree.branch.clone(),
                        narrows: false,
                    });
                self.select_workspace(focus, cx);
            }
        }
        cx.notify();
    }

    fn workspace_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.composer_menus.workspace_menu.as_ref() else {
            return false;
        };
        let active = menu.active;
        let entries = self.workspace_menu_entries(cx);
        match key {
            "down" => {
                if let Some(menu) = self.composer_menus.workspace_menu.as_mut() {
                    menu.active = explorer_menu::step(&entries, active, 1);
                }
            }
            "up" => {
                if let Some(menu) = self.composer_menus.workspace_menu.as_mut() {
                    menu.active = explorer_menu::step(&entries, active, -1);
                }
            }
            "enter" | "space" => {
                if let Some(ix) = active {
                    self.pick_workspace(ix, cx);
                }
            }
            "escape" => {
                self.composer_menus.workspace_menu = None;
                self.refocus_prompt(cx);
            }
            _ => return false,
        }
        self.redraw_composer(cx);
        true
    }

    pub(super) fn render_workspace_menu(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let entries = self.workspace_menu_entries(cx);
        let active = self
            .composer_menus
            .workspace_menu
            .as_ref()
            .and_then(|menu| menu.active);
        let entity = cx.entity().downgrade();
        let (hover_app, pick_app, close_app) = (entity.clone(), entity.clone(), entity);
        let on_hover = active.is_some().then(|| {
            std::rc::Rc::new(move |_, _: &mut gpui::Window, cx: &mut gpui::App| {
                let _ = hover_app.update(cx, |this, cx| {
                    if let Some(menu) = this.composer_menus.workspace_menu.as_mut()
                        && menu.active.take().is_some()
                    {
                        this.redraw_composer(cx);
                    }
                });
            }) as std::rc::Rc<dyn Fn(usize, &mut gpui::Window, &mut gpui::App)>
        });
        explorer_menu::render_menu(
            MenuView {
                id: "composer-workspace-menu",
                entries: &entries,
                active,
                place: MenuPlace::Above,
                width: WORKSPACE_MENU_WIDTH,
                focus: &self.composer_menus.focus,
                header: None,
            },
            on_hover,
            move |ix, _, cx| {
                if let Err(err) = pick_app.update(cx, |this, cx| this.pick_workspace(ix, cx)) {
                    log::debug!("workspace pick after app drop: {err:#}");
                }
            },
            move |_, cx| {
                let closed = close_app.update(cx, |this, cx| {
                    this.composer_menus.workspace_menu = None;
                    this.redraw_composer(cx);
                });
                if let Err(err) = closed {
                    log::debug!("workspace menu dismiss after app drop: {err:#}");
                }
            },
            cx,
        )
    }
}
