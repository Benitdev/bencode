//! Terminal dock (MonoCode `ProjectTerminalDock`): each project keeps its
//! own terminals, opened in the project folder, under a tab strip with
//! New Terminal (⌘`). Toggled from the title bar or with ⌘J. It docks on any
//! edge of the workspace (Move Terminal), the sash on its inner edge
//! resizes it, and each project's side, size and shown state are saved.
//! A tab is named for the job it runs or the folder its shell is in, and
//! one whose shell ended stays open with MonoCode's `[process exited]`.
//! A tab dragged onto an edge of a terminal shows the two side by side
//! (`split`), as panes dock in the chat. Each tab shows a session of the
//! terminal host (`sessions`), so its shell outlives a restart. A tab
//! dragged off the dock onto the workspace moves to a tab beside the chat
//! (`moved`).

mod ime;
mod layout;
mod menu;
mod moved;
mod running;
mod sessions;
mod split;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use bencode_ui::buttons::{ButtonVariant, IconButton};
use bencode_ui::layout::{SplitPane, resize_grip};
use bencode_ui::primitives::{DragGhost, Icon, IconName};
use bencode_ui::terminal::{Launch, Terminal, TerminalEvent};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use bencode_ui::typography::Ellipsis;
use gpui::{
    AnyElement, Axis, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StyleRefinement, Styled, Subscription, Window, div, prelude::*,
};

use crate::ui::scale::px;

pub use layout::{DockLayout, DockSide};
pub use running::{POLL_EVERY, RunningTerminal, chip_label};
pub use sessions::SavedTerminal;

use crate::app::BenCodeApp;
use crate::ui::drag_drop::render_pane_drop_hint;
use crate::ui::icons::ExtraIcon;
use crate::ui::layout::{
    LayoutNode, PaneEdge, SplitDir, pane_edge_from_point, set_split_sizes, split_shares,
};
use crate::ui::region::Region;
use crate::ui::tokens::{Fill, Ink, InteractiveSurface as _, PANEL_GAP, Text, Tone as _};

const TAB_HEIGHT: f32 = 28.0;
/// The least a split's sash leaves a terminal.
const PANE_MIN: f32 = 120.0;

pub struct TerminalTab {
    pub id: u64,
    /// Its session on the terminal host.
    pub session: String,
    pub entity: Entity<Terminal>,
    /// The terminal as the dock shows it, with text composition.
    view: Entity<ime::TerminalIme>,
    /// The folder its shell started in.
    pub cwd: String,
    /// The process its session started (`login` on macOS) until it ends.
    process: Option<u32>,
    /// The shell under `process`, once found.
    shell: Option<u32>,
    /// The job in its foreground other than the shell.
    foreground: Option<crate::terminal_process::Foreground>,
    /// The folder its shell is in now.
    dir: Option<String>,
    /// Shown in a tab beside the chat (`PaneTab::Terminal`), not the dock.
    in_pane: bool,
    _events: Subscription,
}

impl TerminalTab {
    /// MonoCode `terminalTabLabel`: the running job, else the folder.
    fn title(&self) -> String {
        match &self.foreground {
            Some(job) => job.process.clone(),
            None => self.folder(),
        }
    }

    /// MonoCode `defaultTerminalTitle` of the shell's folder.
    fn folder(&self) -> String {
        running::default_title(self.dir.as_deref().unwrap_or(&self.cwd))
    }
}

/// One project's terminals.
#[derive(Default)]
pub struct TerminalDock {
    pub tabs: Vec<TerminalTab>,
    /// The terminal showing; in a split, the pane last used.
    pub active: u64,
    /// Terminals that show side by side, a tree for each such set. The
    /// dock shows the one `active` is in, else `active` alone.
    splits: Vec<LayoutNode>,
}

impl TerminalDock {
    /// The terminals the dock shows: those not moved out to a tab.
    fn docked(&self) -> impl Iterator<Item = &TerminalTab> {
        self.tabs.iter().filter(|tab| !tab.in_pane)
    }

    /// The docked terminal after (or before) the one at `ix`, for the
    /// active one once that leaves; 0 for none.
    fn neighbour(&self, ix: usize) -> u64 {
        let docked = |tab: &&TerminalTab| !tab.in_pane;
        (self.tabs[ix..].iter().find(docked))
            .or_else(|| self.tabs[..ix].iter().rev().find(docked))
            .map_or(0, |tab| tab.id)
    }

    /// Takes terminal `id` out of its split; its tab stays. The active
    /// terminal moves to a neighbour when it was `id`.
    fn leave_split(&mut self, id: u64) {
        if let Some(active) = split::without(&mut self.splits, self.active, id) {
            self.active = active;
        }
    }
}

/// Terminal docks keyed by project folder.
#[derive(Default)]
pub struct TerminalDocks {
    docks: HashMap<String, TerminalDock>,
    next_id: u64,
    /// Each project's side, size and shown state, as saved; a project
    /// missing here has the default, hidden bottom dock.
    pub layouts: BTreeMap<String, DockLayout>,
    /// A dragged tab is over the workspace, where it would move to a tab.
    tab_drop: bool,
    /// The pointer (along the dock's axis) and the dock's size when the
    /// sash was pressed.
    resize_from: Option<(f32, f32)>,
    /// A sash drag is under way, so the sash stays lit.
    resizing: bool,
    menu: Option<menu::TerminalMenu>,
    /// Terminals waiting on "Close anyway?" because a job runs in them.
    close_confirm: Option<running::CloseConfirm>,
    /// The process poll is running (while any terminal's shell is).
    polling: bool,
    /// The title bar chip's list was open when the chip was pressed.
    pub(crate) running_menu_at_press: bool,
    /// The window's size at the last render, for picks made by key.
    viewport: (f32, f32),
    /// The terminal a dragged tab is over, and the edge it would dock on.
    pane_drop: Option<(u64, PaneEdge)>,
    /// The tabs `settings.json` had, until the launch has shown them again.
    pub saved: BTreeMap<String, Vec<SavedTerminal>>,
    /// The launch is showing the saved tabs: no shell is started meanwhile.
    restoring: bool,
}

impl BenCodeApp {
    /// The terminal docks (a model: `terminals_state`).
    pub fn terminals<'a>(&self, cx: &'a gpui::App) -> &'a TerminalDocks {
        self.terminals_state.read(cx)
    }

    /// Changes the terminal docks; the caller redraws (the app's notify,
    /// or the model's, which the dock and the title bar follow).
    pub fn terminals_mut<R>(
        &self,
        cx: &mut gpui::App,
        change: impl FnOnce(&mut TerminalDocks) -> R,
    ) -> R {
        self.terminals_state.update(cx, |docks, _| change(docks))
    }
}

/// Drag payload of the dock's resize sash.
#[derive(Clone, Copy, Debug)]
pub struct TerminalResize;

impl gpui::Render for TerminalResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Drag payload of a terminal tab (or its pane's header): the terminal and
/// its index in the strip.
#[derive(Clone, Copy, Debug)]
struct TerminalTabDrag {
    id: u64,
    from: usize,
}

impl TerminalDocks {
    pub fn dock(&self, project: &str) -> Option<&TerminalDock> {
        self.docks.get(project)
    }

    pub fn layout(&self, project: &str) -> DockLayout {
        self.layouts.get(project).copied().unwrap_or_default()
    }

    /// Stores a project's layout, dropping it again once it is the default.
    fn set_layout(&mut self, project: &str, layout: DockLayout) {
        if layout == DockLayout::default() {
            self.layouts.remove(project);
        } else {
            self.layouts.insert(project.to_string(), layout);
        }
    }

    /// Shows or hides `project`'s dock (MonoCode `withDockOpen`).
    fn set_open(&mut self, project: &str, open: bool) {
        let layout = DockLayout {
            open,
            ..self.layout(project)
        };
        self.set_layout(project, layout);
    }

    /// Whether a terminal was started inside `path` (MonoCode
    /// `PtyHost::has_working_dir`).
    pub fn any_in(&self, path: &str) -> bool {
        self.docks
            .values()
            .flat_map(|dock| &dock.tabs)
            .any(|tab| crate::app::is_path_in_project(&tab.cwd, path))
    }
}

/// A terminal showing host session `session`, whose shell starts in `cwd`
/// when the session is new; bencode-ui's own shell when the host cannot be used.
fn spawn_attached(session: &str, cwd: &str, cx: &mut Context<Terminal>) -> Terminal {
    // A folder on a machine gets a shell there, over SSH (BenCode's own:
    // MonoCode has no terminals in these projects). It does not outlive
    // the app as the terminal host's shells do.
    let program = match crate::remote::route(cwd) {
        Some(Ok(route)) => Some(crate::remote::ssh::terminal_command(
            &route.conn.machine(),
            &route.host_path,
        )),
        Some(Err(err)) => {
            log::warn!("terminal in {cwd}: {err}");
            return Terminal::replay(format!("{err}\r\n").as_bytes(), 80, 24, cx);
        }
        // On Windows the tab is the host's client itself.
        #[cfg(windows)]
        None => match crate::pty_host::open(session, cwd, 80, 24) {
            Ok(remote) => return Terminal::remote(remote, cx),
            Err(err) => {
                log::error!("terminal {session}: {err:#}; a shell of its own instead");
                None
            }
        },
        #[cfg(unix)]
        None => crate::pty_host::attach_command(session, cwd)
            .inspect_err(|err| {
                log::error!("terminal {session}: {err:#}; a shell of its own instead")
            })
            .ok(),
    };
    let launch = Launch {
        program,
        cwd: Some(PathBuf::from(cwd)).filter(|p| p.is_dir()),
        env: vec![
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
        ],
    };
    Terminal::spawn(launch, cx).unwrap_or_else(|err| {
        log::error!("failed to start terminal in {cwd}: {err:#}");
        Terminal::replay(b"Terminal unavailable\r\n", 80, 24, cx)
    })
}

fn window_size(window: &Window) -> (f32, f32) {
    let size = window.viewport_size();
    (
        crate::ui::scale::logical(size.width),
        crate::ui::scale::logical(size.height),
    )
}

/// MonoCode `sideIcon`: the Move Terminal button shows where the dock is.
fn side_icon(side: DockSide) -> Icon {
    match side {
        DockSide::Top => ExtraIcon::PanelTop.icon(),
        DockSide::Bottom => Icon::new(IconName::PanelBottom),
        DockSide::Left => Icon::new(IconName::PanelLeft),
        DockSide::Right => Icon::new(IconName::PanelRight),
    }
}

/// MonoCode `hideIcon`: Hide Terminal points at the edge it folds into.
fn hide_icon(side: DockSide) -> IconName {
    match side {
        DockSide::Top => IconName::ChevronUp,
        DockSide::Bottom => IconName::ChevronDown,
        DockSide::Left => IconName::ChevronLeft,
        DockSide::Right => IconName::ChevronRight,
    }
}

impl BenCodeApp {
    /// Whether the current project's dock is shown.
    pub fn is_terminal_open(&self, cx: &gpui::App) -> bool {
        self.terminals(cx).layout(&self.current_cwd).open
    }

    /// Shows or hides the current project's dock; showing it starts a
    /// shell when the project has none.
    pub fn set_terminal_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let project = self.current_cwd.clone();
        self.terminals_state.as_mut(cx).set_open(&project, open);
        if open {
            self.ensure_project_terminal(cx);
        }
        self.save_settings(cx);
        cx.notify();
    }

    /// Makes sure the current project has at least one terminal.
    pub fn ensure_project_terminal(&mut self, cx: &mut Context<Self>) {
        if self.terminals(cx).restoring {
            return;
        }
        let has_tab = self
            .terminals(cx)
            .dock(&self.current_cwd)
            .is_some_and(|dock| dock.docked().next().is_some());
        if !has_tab {
            self.new_terminal(cx);
        }
    }

    /// A terminal on screen has the keyboard: its keys (Escape above all)
    /// are its own. One hidden since (the dock closed, a view over it)
    /// keeps its focus handle but not the keys.
    pub(crate) fn terminal_focused(&self, window: &gpui::Window) -> bool {
        bencode_ui::terminal::Terminal::has_keys(window)
    }

    /// Opens another terminal for the current project and shows the dock.
    pub fn new_terminal(&mut self, cx: &mut Context<Self>) {
        let cwd = self.current_cwd.clone();
        self.new_terminal_at(&cwd, cx);
    }

    /// A terminal for the current project started in `cwd` (MonoCode
    /// Explorer "Open in Terminal").
    pub fn new_terminal_at(&mut self, cwd: &str, cx: &mut Context<Self>) {
        let project = self.current_cwd.clone();
        let session = crate::pty_host::new_session_id();
        let id = self.add_terminal_tab(&project, session.clone(), cwd, None, cx);
        self.find_terminal_process(id, session, cx);
        if !self.is_terminal_open(cx) {
            self.set_terminal_open(true, cx);
        }
        self.save_settings(cx);
    }

    /// A tab of `project` showing host session `session` (new, or shown
    /// again with its process `pid`), made the active one.
    fn add_terminal_tab(
        &mut self,
        project: &str,
        session: String,
        cwd: &str,
        pid: Option<u32>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let cwd = cwd.to_string();
        let entity = cx.new(|cx| spawn_attached(&session, &cwd, cx));
        // On Windows the terminal knows its session's shell (or its own).
        let pid = if cfg!(windows) {
            entity.read(cx).pid()
        } else {
            pid
        };
        let view = cx.new(|_| ime::TerminalIme::new(entity.clone()));
        let id = self.terminals_mut(cx, |docks| {
            docks.next_id += 1;
            docks.next_id
        });
        let key = project.to_string();
        let events = cx.subscribe(&entity, move |this, _, event: &TerminalEvent, cx| {
            if let TerminalEvent::Exited(_) = event {
                this.terminal_exited(&key, id, cx);
            }
        });
        self.terminals_mut(cx, |docks| {
            let dock = docks.docks.entry(project.to_string()).or_default();
            dock.tabs.push(TerminalTab {
                id,
                session,
                entity,
                view,
                cwd,
                process: pid,
                shell: None,
                foreground: None,
                dir: None,
                in_pane: false,
                _events: events,
            });
            dock.active = id;
        });
        if pid.is_some() {
            self.start_terminal_poll(cx);
        }
        cx.notify();
        id
    }

    /// Closes terminal `id` of `project`; its neighbour becomes active.
    pub fn close_terminal(&mut self, project: &str, id: u64, cx: &mut Context<Self>) {
        let closed = self.terminals_mut(cx, |docks| {
            let dock = docks.docks.get_mut(project)?;
            let ix = dock.tabs.iter().position(|t| t.id == id)?;
            let closed = dock.tabs.remove(ix);
            if split::group_of(&dock.splits, id).is_some() {
                dock.leave_split(id);
            } else if dock.active == id {
                dock.active = dock.neighbour(ix);
            }
            // MonoCode `closeTerminalInDock` drops an emptied dock, which
            // hides it; one whose terminal was in a tab stays as it was.
            if !closed.in_pane && dock.docked().next().is_none() && docks.layout(project).open {
                docks.set_open(project, false);
            }
            Some(closed)
        });
        let Some(closed) = closed else {
            return;
        };
        if closed.in_pane {
            self.drop_pane_tab(&crate::app::file_pane::PaneTab::Terminal { id }.key(), cx);
        }
        self.end_terminal_sessions(vec![closed.session], cx);
        self.save_settings(cx);
        cx.notify();
    }

    /// The end of MonoCode `onCloseOtherProjectTerminals`: closes `closing`
    /// and selects `keep`.
    fn close_terminals_but(
        &mut self,
        project: &str,
        closing: &[u64],
        keep: u64,
        cx: &mut Context<Self>,
    ) {
        let sessions = self.terminals_mut(cx, |docks| {
            let dock = docks.docks.get_mut(project)?;
            let sessions: Vec<String> = dock
                .tabs
                .iter()
                .filter(|tab| closing.contains(&tab.id))
                .map(|tab| tab.session.clone())
                .collect();
            dock.tabs.retain(|tab| !closing.contains(&tab.id));
            for &id in closing {
                dock.leave_split(id);
            }
            if dock.tabs.iter().any(|tab| tab.id == keep) {
                dock.active = keep;
            }
            Some(sessions)
        });
        if let Some(sessions) = sessions {
            self.end_terminal_sessions(sessions, cx);
            self.save_settings(cx);
            cx.notify();
        }
    }

    /// MonoCode `reorderDockTerminals`: a tab dropped on another.
    /// Changes the current project's dock; the dock and the title bar,
    /// which follow the model, redraw.
    fn change_current_dock(&self, cx: &mut Context<Self>, change: impl FnOnce(&mut TerminalDock)) {
        let project = self.current_cwd.clone();
        self.terminals_state.update(cx, |docks, cx| {
            if let Some(dock) = docks.docks.get_mut(&project) {
                change(dock);
                cx.notify();
            }
        });
    }

    fn reorder_terminals(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.change_current_dock(cx, |dock| layout::reorder(&mut dock.tabs, from, to));
    }

    fn select_terminal(&mut self, id: u64, cx: &mut Context<Self>) {
        self.change_current_dock(cx, |dock| {
            if dock.docked().any(|tab| tab.id == id) {
                dock.active = id;
            }
        });
    }

    /// A press inside the pane of terminal `id` makes it the active one.
    fn focus_terminal_pane(&mut self, id: u64, cx: &mut Context<Self>) {
        let active = self
            .terminals(cx)
            .dock(&self.current_cwd)
            .is_some_and(|dock| dock.active == id);
        if !active {
            self.change_current_dock(cx, |dock| dock.active = id);
        }
    }

    /// A tab dropped on the pane of terminal `target`: it docks on the
    /// hinted edge and becomes the active terminal.
    fn drop_terminal_on_pane(&mut self, dragged: u64, target: u64, cx: &mut Context<Self>) {
        let project = self.current_cwd.clone();
        self.terminals_mut(cx, |docks| {
            let edge = docks
                .pane_drop
                .take()
                .filter(|(over, _)| *over == target)
                .map(|(_, edge)| edge);
            if let (Some(edge), Some(dock)) = (edge, docks.docks.get_mut(&project))
                && dragged != target
                && dock.tabs.iter().any(|tab| tab.id == dragged)
            {
                split::dock(&mut dock.splits, target, dragged, edge);
                dock.active = dragged;
            }
        });
        cx.notify();
    }

    /// A split pane's Close: the terminal leaves the split and keeps its tab.
    fn close_terminal_pane(&mut self, id: u64, cx: &mut Context<Self>) {
        self.change_current_dock(cx, |dock| dock.leave_split(id));
    }

    fn resize_terminal_split(&mut self, split_id: &str, shares: &[f32], cx: &mut Context<Self>) {
        self.change_current_dock(cx, |dock| {
            // Split ids are unique: only the tree that has it changes.
            for tree in &mut dock.splits {
                *tree = set_split_sizes(tree, split_id, shares);
            }
        });
    }

    /// MonoCode `onProjectTerminalSide`: moves the current project's dock.
    fn set_dock_side(&mut self, side: DockSide, cx: &mut Context<Self>) {
        let project = self.current_cwd.clone();
        let layout = self
            .terminals(cx)
            .layout(&project)
            .with_side(side, self.terminals(cx).viewport);
        self.terminals_state.as_mut(cx).set_layout(&project, layout);
        self.save_settings(cx);
        cx.notify();
    }

    /// The workspace (chat and file pane) with the current project's dock
    /// on its side (MonoCode `dockGridStyle`), or alone while it is hidden.
    pub fn render_workspace_with_dock(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = div()
            .id("workspace-main")
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(self.render_workspace_split(cx))
            .map(|main| self.terminal_tab_drop_target(main, cx));
        let layout = self.terminals(cx).layout(&self.current_cwd);
        if !layout.open {
            return main.into_any_element();
        }
        let viewport = window_size(window);
        self.terminals_mut(cx, |docks| docks.viewport = viewport);
        // The dock's box, as `render_terminal_dock` sizes itself: a cached
        // region is laid out from its style.
        let size = px(layout::clamp_size(
            layout.side,
            layout.size,
            self.terminals(cx).viewport,
        ));
        let style = StyleRefinement::default().flex_none().min_w_0().min_h_0();
        let style = if layout.side.is_vertical() {
            style.w_full().h(size)
        } else {
            style.h_full().w(size)
        };
        let dock = self.regions.element(Region::Terminal, style, cx);
        let frame = div().flex().flex_1().min_w_0().min_h_0().gap(px(PANEL_GAP));
        match layout.side {
            DockSide::Bottom => frame.flex_col().child(main).child(dock),
            DockSide::Top => frame.flex_col().child(dock).child(main),
            DockSide::Left => frame.flex_row().child(dock).child(main),
            DockSide::Right => frame.flex_row().child(main).child(dock),
        }
        .into_any_element()
    }

    /// The dock as its region draws it, at the size the shell gave it.
    pub(crate) fn render_terminal_region(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let layout = self.terminals(cx).layout(&self.current_cwd);
        self.render_terminal_dock(layout, self.terminals(cx).viewport, cx)
            .into_any_element()
    }

    fn render_terminal_dock(
        &mut self,
        layout: DockLayout,
        viewport: (f32, f32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // A drag let go anywhere but on a pane leaves its hint behind.
        if !cx.has_active_drag() {
            self.terminals_mut(cx, |docks| {
                docks.pane_drop = None;
                docks.tab_drop = false;
            });
        }
        let (split, active) =
            self.terminals(cx)
                .dock(&self.current_cwd)
                .map_or((None, None), |dock| {
                    let active = dock
                        .docked()
                        .any(|t| t.id == dock.active)
                        .then_some(dock.active);
                    (split::group_of(&dock.splits, dock.active).cloned(), active)
                });
        let body = match (split, active) {
            (Some(tree), _) => self.render_terminal_split(&tree, cx),
            (None, Some(id)) => self.render_terminal_pane(id, false, cx),
            (None, None) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(Text::Base.px())
                .text_color(cx.theme().colors.fg_muted)
                .child(bencode_ui::typography::keys::platform_shared(
                    "No terminal. Press ⌘` to open one.",
                ))
                .into_any_element(),
        };
        let glass = self.glass(cx);
        // A window made smaller since keeps the dock within its bounds.
        let size = px(layout::clamp_size(layout.side, layout.size, viewport));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .min_w_0()
            .min_h_0()
            .map(|el| {
                if layout.side.is_vertical() {
                    el.w_full().h(size)
                } else {
                    el.h_full().w(size)
                }
            })
            .on_drag_move::<TerminalResize>(cx.listener(
                |this, event: &gpui::DragMoveEvent<TerminalResize>, window, cx| {
                    let Some((start, start_size)) = this.terminals(cx).resize_from else {
                        return;
                    };
                    let project = this.current_cwd.clone();
                    let layout = this.terminals(cx).layout(&project);
                    let point = if layout.side.is_vertical() {
                        event.event.position.y
                    } else {
                        event.event.position.x
                    };
                    let next = layout.dragged(
                        start_size,
                        start,
                        crate::ui::scale::logical(point),
                        window_size(window),
                    );
                    if next != layout || !this.terminals(cx).resizing {
                        this.terminals_state.as_mut(cx).set_layout(&project, next);
                        this.terminals_state.as_mut(cx).resizing = true;
                        cx.notify();
                    }
                },
            ))
            .child(
                glass
                    .card(div().flex().flex_col().flex_1().min_w_0().min_h_0(), cx)
                    .child(self.render_terminal_tabs(layout.side, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(body),
                    ),
            )
            .child(self.render_terminal_sash(layout.side, cx))
    }

    /// The split's tree as bencode-ui `SplitPane`s, like the chat's panes.
    fn render_terminal_split(&self, node: &LayoutNode, cx: &Context<Self>) -> AnyElement {
        let (split_id, dir, children, sizes) = match node {
            LayoutNode::Leaf { id } => {
                return match id.parse() {
                    Ok(id) => self.render_terminal_pane(id, true, cx),
                    Err(_) => div().into_any_element(),
                };
            }
            LayoutNode::Split {
                id,
                dir,
                children,
                sizes,
            } => (id, *dir, children, sizes),
        };
        let axis = match dir {
            SplitDir::Right => Axis::Horizontal,
            SplitDir::Down => Axis::Vertical,
        };
        let weak = cx.entity().downgrade();
        let owned_id = split_id.clone();
        let mut split = SplitPane::new(
            SharedString::from(format!("terminal-{split_id}")),
            axis,
            px(PANE_MIN),
        )
        .sizes(&split_shares(children.len(), sizes))
        .on_resize(move |shares, _, cx| {
            if let Err(err) = weak.update(cx, |this, cx| {
                this.resize_terminal_split(&owned_id, shares, cx)
            }) {
                log::debug!("terminal split resize after app drop: {err:#}");
            }
        });
        for child in children {
            split = split.pane(
                div()
                    .size_full()
                    .child(self.render_terminal_split(child, cx)),
            );
        }
        split.into_any_element()
    }

    /// One terminal: its grid, the exit line, and in a split its header.
    /// A dragged tab docks on the edge of it the pointer is nearest.
    fn render_terminal_pane(&self, id: u64, in_split: bool, cx: &Context<Self>) -> AnyElement {
        let colors = &cx.theme().colors;
        let Some((ix, tab, active)) = self.terminals(cx).dock(&self.current_cwd).and_then(|dock| {
            let ix = dock.tabs.iter().position(|tab| tab.id == id)?;
            Some((ix, &dock.tabs[ix], dock.active == id))
        }) else {
            return div().into_any_element();
        };
        let exited = tab.entity.read(cx).exit_status();
        let drop_hint = self
            .terminals(cx)
            .pane_drop
            .filter(|(over, _)| *over == id)
            .map(|(_, edge)| edge);
        div()
            .id(("terminal-pane", id))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            // In the capture phase: the terminal keeps its own presses.
            .capture_any_mouse_down(
                cx.listener(move |this, _, _, cx| this.focus_terminal_pane(id, cx)),
            )
            // Fires for every pane, so each checks the pointer is inside.
            .on_drag_move::<TerminalTabDrag>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<TerminalTabDrag>, _, cx| {
                    let (bounds, at) = (event.bounds, event.event.position);
                    let over = bounds.contains(&at) && event.drag(cx).id != id;
                    let hint = over.then(|| {
                        let edge = pane_edge_from_point(
                            at.x.into(),
                            at.y.into(),
                            bounds.origin.x.into(),
                            bounds.origin.y.into(),
                            bounds.size.width.into(),
                            bounds.size.height.into(),
                        );
                        (id, edge)
                    });
                    let mine = this
                        .terminals(cx)
                        .pane_drop
                        .is_some_and(|(over, _)| over == id);
                    if hint.is_some() && this.terminals(cx).pane_drop != hint {
                        this.terminals_state.as_mut(cx).pane_drop = hint;
                        cx.notify();
                    } else if hint.is_none() && mine {
                        this.terminals_state.as_mut(cx).pane_drop = None;
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(move |this, drag: &TerminalTabDrag, _, cx| {
                this.drop_terminal_on_pane(drag.id, id, cx)
            }))
            .when(in_split, |el| {
                el.child(self.render_terminal_pane_header(ix, tab, active, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .px_1p5()
                    .pb_1p5()
                    .child(div().flex_1().min_h_0().min_w_0().child(tab.view.clone())),
            )
            // MonoCode writes this line into the terminal; bencode-ui's grid
            // takes no text once its program is gone, so it sits under it.
            .children(exited.map(|status| {
                div()
                    .flex_none()
                    .px_2()
                    .pb_1()
                    .font_family(cx.theme().mono_family.clone())
                    .text_size(Text::Base.px())
                    .text_color(colors.fg_muted)
                    .child(running::exited_line(status.code()))
            }))
            .when_some(drop_hint, |el, edge| {
                el.child(render_pane_drop_hint(edge, cx))
            })
            .into_any_element()
    }

    /// A split pane's header, as the chat's: a grip to drag the terminal
    /// to another edge, a dot lit on the active pane, its title, and Close.
    fn render_terminal_pane_header(
        &self,
        ix: usize,
        tab: &TerminalTab,
        active: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = &cx.theme().colors;
        let id = tab.id;
        let title = SharedString::from(tab.title());
        let ghost = title.clone();
        div()
            .id(("terminal-pane-header", id))
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(TAB_HEIGHT))
            .pl_2()
            .pr_1()
            .bg(colors.fg.fill(Fill::Faint))
            .cursor_grab()
            .on_drag(TerminalTabDrag { id, from: ix }, move |_, _, _, cx| {
                DragGhost::new(ghost.clone(), Some(IconName::Terminal), cx)
            })
            .child(
                Icon::new(IconName::GripVertical)
                    .size(IconSize::Xs)
                    .color(colors.fg.ink(Ink::Faint)),
            )
            .child(
                div()
                    .size(px(8.0))
                    .flex_none()
                    .rounded_full()
                    .bg(if active {
                        colors.accent
                    } else {
                        gpui::transparent_black()
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(Text::Base.px())
                    .text_color(if active { colors.fg } else { colors.fg_muted })
                    .child(title),
            )
            .child(
                IconButton::new(
                    SharedString::from(format!("terminal-pane-close-{id}")),
                    IconName::X,
                )
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("Close Pane (the terminal keeps its tab)")
                .on_click(cx.listener(move |this, _, _, cx| this.close_terminal_pane(id, cx))),
            )
    }

    /// Invisible resize channel on the dock's inner edge: reveals a centered
    /// pill grip on hover or drag; a double click restores the side's default size.
    fn render_terminal_sash(&self, side: DockSide, cx: &Context<Self>) -> impl IntoElement + use<> {
        let dragging = self.terminals(cx).resizing;
        let end_drag =
            |this: &mut Self, _: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.terminals_state.as_mut(cx).resize_from = None;
                if std::mem::take(&mut this.terminals_state.as_mut(cx).resizing) {
                    this.save_settings(cx);
                    cx.notify();
                }
            };
        div()
            .id("terminal-resize")
            .group("terminal-resize")
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .map(|el| match side {
                DockSide::Bottom => el
                    .left_0()
                    .right_0()
                    .top(px(-PANEL_GAP))
                    .h(px(PANEL_GAP))
                    .cursor_row_resize(),
                DockSide::Top => el
                    .left_0()
                    .right_0()
                    .bottom(px(-PANEL_GAP))
                    .h(px(PANEL_GAP))
                    .cursor_row_resize(),
                DockSide::Left => el
                    .top_0()
                    .bottom_0()
                    .right(px(-PANEL_GAP))
                    .w(px(PANEL_GAP))
                    .cursor_col_resize(),
                DockSide::Right => el
                    .top_0()
                    .bottom_0()
                    .left(px(-PANEL_GAP))
                    .w(px(PANEL_GAP))
                    .cursor_col_resize(),
            })
            .child(resize_grip(
                "terminal-resize",
                // A dock above or below is resized across a wide sash.
                if side.is_vertical() {
                    Axis::Vertical
                } else {
                    Axis::Horizontal
                },
                dragging,
                cx,
            ))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    let project = this.current_cwd.clone();
                    let layout = this.terminals(cx).layout(&project);
                    if event.click_count >= 2 {
                        let reset = DockLayout {
                            size: layout.side.default_size(),
                            ..layout
                        };
                        this.terminals_state.as_mut(cx).set_layout(&project, reset);
                        this.terminals_state.as_mut(cx).resize_from = None;
                        this.save_settings(cx);
                        cx.notify();
                        return;
                    }
                    let point = if layout.side.is_vertical() {
                        event.position.y
                    } else {
                        event.position.x
                    };
                    this.terminals_state.as_mut(cx).resize_from =
                        Some((crate::ui::scale::logical(point), layout.size));
                }),
            )
            .on_drag(TerminalResize, |drag, _, _, cx| cx.new(|_| *drag))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(end_drag))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(end_drag))
    }

    fn render_terminal_tabs(&self, side: DockSide, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = &cx.theme().colors;
        let tabs = self
            .terminals(cx)
            .dock(&self.current_cwd)
            .map(|dock| {
                // `ix` counts every tab, as reordering does.
                dock.tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, tab)| !tab.in_pane)
                    .map(|(ix, tab)| {
                        let shown = split::together(&dock.splits, dock.active, tab.id);
                        self.render_terminal_tab(ix, tab, tab.id == dock.active, shown, cx)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let menu_open = self
            .terminals(cx)
            .menu
            .as_ref()
            .is_some_and(|menu| menu.is_side());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .px_2()
            .h(px(34.0))
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .id("terminal-tab-strip")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_0p5()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                IconButton::new("terminal-new", IconName::Plus)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip("New Terminal (⌘`)")
                    .on_click(cx.listener(|this, _, _, cx| this.new_terminal(cx))),
            )
            .child(
                IconButton::new("terminal-move", side_icon(side))
                    .size(ControlSize::Sm)
                    .icon_size(IconSize::Sm)
                    .muted()
                    .active(menu_open)
                    .tooltip("Move Terminal")
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        this.toggle_dock_side_menu(event.position(), cx)
                    })),
            )
            .child(
                IconButton::new("terminal-drawer-hide", hide_icon(side))
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip("Hide Terminal (⌘J)")
                    .on_click(cx.listener(|this, _, _, cx| this.set_terminal_open(false, cx))),
            )
    }

    fn render_terminal_tab(
        &self,
        ix: usize,
        tab: &TerminalTab,
        active: bool,
        // Showing in a split beside the active terminal.
        shown: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = &cx.theme().colors;
        let title = SharedString::from(tab.title());
        let (id, project) = (tab.id, self.current_cwd.clone());
        let close = IconButton::new(
            SharedString::from(format!("terminal-close-{id}")),
            IconName::X,
        )
        .size(ControlSize::Sm)
        .variant(ButtonVariant::Ghost)
        .tooltip("Close Terminal")
        .on_click(cx.listener(move |this, _, _, cx| {
            // The tab under it would select the terminal just closed.
            cx.stop_propagation();
            this.request_close_terminals(&project, vec![id], None, cx)
        }));
        let ghost = title.clone();
        let edge = colors.accent;
        div()
            .id(SharedString::from(format!("terminal-tab-{id}")))
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(TAB_HEIGHT))
            .pl_2()
            .pr_1()
            .max_w(px(260.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .text_size(Text::Base.px())
            .text_color(if active || shown {
                colors.fg
            } else {
                colors.fg_muted
            })
            .ghost_surface(active, colors.fg)
            .on_click(cx.listener(move |this, _, _, cx| this.select_terminal(id, cx)))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_terminal_tab_menu(id, event.position, cx);
                }),
            )
            .on_drag(TerminalTabDrag { id, from: ix }, move |_, _, _, cx| {
                DragGhost::new(ghost.clone(), Some(IconName::Terminal), cx)
            })
            .drag_over::<TerminalTabDrag>(move |style, drag, _, _| {
                if drag.from == ix {
                    style
                } else {
                    style.border_color(edge)
                }
            })
            .on_drop(cx.listener(move |this, drag: &TerminalTabDrag, _, cx| {
                this.reorder_terminals(drag.from, ix, cx)
            }))
            .child(
                Icon::new(IconName::Terminal)
                    .size(IconSize::Xs)
                    .color(colors.fg_muted),
            )
            .child(Ellipsis::new(title))
            .child(close)
    }
}
