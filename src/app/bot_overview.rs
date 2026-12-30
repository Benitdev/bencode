//! A Bot's Overview on the app (MonoCode `MonoOverview`, `MonoSidebar`,
//! `App.tsx`'s `monoOverviewTab` and `monoActivity`): the tab it shows, its
//! width, the turn whose activity it shows, the artifact open over its
//! Documents (`artifacts.rs`), the habits and board read from the Bot's
//! folder, and the Changes tab's per-project state (`bot_changes.rs`). The
//! views are `ui/bot_overview/`.

use std::collections::{HashMap, HashSet};

use bencode_ui::forms::TextInput;
use gpui::component::input::{InputEvent, InputState};
use gpui::{AppContext as _, Context, Entity, Focusable as _, Window};

use crate::app::BenCodeApp;
use crate::app::bot_files::bot_files_dir;
use crate::bots::board::Task;
use crate::bots::habits::{Habit, HabitSchedule};
use crate::bots::triggers::TriggerKind;

/// MonoCode `MonoSidebar`: `MIN_WIDTH`, `DEFAULT_WIDTH`, and the widest it
/// may grow (`Math.min(960, …)`).
pub const MIN_WIDTH: f32 = 340.0;
pub const DEFAULT_WIDTH: f32 = 400.0;
pub const MAX_WIDTH: f32 = 960.0;
/// MonoCode keeps the chat a good share: the Overview takes at most 62% of
/// the window.
const MAX_SHARE: f32 = 0.62;

/// The most characters a new habit's fields take.
pub const HABIT_NAME_MAX: usize = 80;
pub const HABIT_TARGET_MAX: usize = 140;
pub const HABIT_ALLOW_MAX: usize = 600;

/// MonoCode `MonoOverviewTab`, with Board where MonoCode lists Sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverviewTab {
    /// The Bot's tasks by column, then the other sessions it started.
    #[default]
    Board,
    Documents,
    Habits,
    Changes,
    /// The work of the turn picked from the chat (MonoCode's Activity
    /// button, apart from the tabs since it follows the chat).
    Activity,
}

/// MonoCode `MonoActivitySelection`: the turn whose steps the Activity tab
/// shows, by its first block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivitySelection {
    pub session_id: String,
    pub turn_id: String,
}

/// MonoCode `Route` over the Habits list: a habit's page, or New habit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HabitRoute {
    New,
    Habit(String),
}

/// MonoCode `NewHabitPage`'s fields, and BenCode's trigger: the event it
/// runs on instead of the schedule, where it looks and who else may ask.
pub struct HabitForm {
    pub name: Entity<InputState>,
    pub instructions: Entity<TextInput>,
    pub schedule: HabitSchedule,
    pub trigger: Option<TriggerKind>,
    /// The repository or project key the trigger watches.
    pub target: Entity<InputState>,
    /// Logins besides the user's, separated by commas.
    pub allow: Entity<InputState>,
    pub saving: bool,
    pub error: Option<String>,
}

pub struct OverviewState {
    pub tab: OverviewTab,
    /// The tab the Activity button goes back to.
    last_tab: OverviewTab,
    /// Before the interface scale.
    pub width: f32,
    /// (pointer x, width) when the resize started.
    pub resizing: Option<(f32, f32)>,
    pub activity: Option<ActivitySelection>,
    /// The Bot whose habits these are.
    of: Option<String>,
    /// MonoCode `shownDocumentId`: the artifact open over the Documents
    /// list until Back.
    pub document: Option<String>,
    /// `None` until read.
    pub habits: Option<Vec<Habit>>,
    /// A habit's page, or New habit, over the Habits list until Back.
    pub habit_route: Option<HabitRoute>,
    /// New habit's fields, while it is open.
    pub habit_form: Option<HabitForm>,
    /// Why the last change to its habits failed.
    pub habit_error: Option<String>,
    /// `None` until read.
    pub board: Option<Vec<Task>>,
    /// Why the last change to its board failed.
    pub board_error: Option<String>,
    /// The Board's Done column shown.
    pub done_open: bool,
    /// The runs opened on a habit's page, by (habit, when).
    pub open_runs: HashSet<(String, i64)>,
    /// MonoCode `monoShownSession`: a session the Bot started, open over
    /// everything in the Overview until Back.
    pub shown_session: Option<String>,
    /// MonoCode `monoShownSessionFocused`: its composer, rather than the
    /// Bot's, holds the prompt.
    pub shown_focused: bool,
    /// MonoCode 7e5a9e36: each Bot's tab and open page, kept while
    /// another Bot is in view.
    views: HashMap<String, SavedView>,
    generation: u64,
}

/// What a Bot's details panel showed when another Bot took the view.
#[derive(Clone, Debug, Default, PartialEq)]
struct SavedView {
    tab: OverviewTab,
    last_tab: OverviewTab,
    shown_session: Option<String>,
    document: Option<String>,
    habit_route: Option<HabitRoute>,
}

impl Default for OverviewState {
    fn default() -> Self {
        Self {
            tab: OverviewTab::Board,
            last_tab: OverviewTab::Board,
            width: DEFAULT_WIDTH,
            resizing: None,
            activity: None,
            of: None,
            document: None,
            habits: None,
            habit_route: None,
            habit_form: None,
            habit_error: None,
            board: None,
            board_error: None,
            done_open: false,
            open_runs: HashSet::new(),
            shown_session: None,
            shown_focused: false,
            views: HashMap::new(),
            generation: 0,
        }
    }
}

impl OverviewState {
    /// The view passes from Bot `from` to Bot `to`: `from`'s tab and page
    /// are kept, and `to` finds its own as it left them (its front page the
    /// first time). The caller drops a page whose session or document has
    /// gone since.
    pub fn switch_bot(&mut self, from: Option<&str>, to: &str) {
        if let Some(from) = from {
            let tab = if self.tab == OverviewTab::Activity {
                self.last_tab
            } else {
                self.tab
            };
            self.views.insert(
                from.to_string(),
                SavedView {
                    tab,
                    last_tab: self.last_tab,
                    shown_session: self.shown_session.clone(),
                    document: self.document.clone(),
                    habit_route: self.habit_route.clone(),
                },
            );
        }
        self.bot_changed();
        let saved = self.views.get(to).cloned().unwrap_or_default();
        self.tab = saved.tab;
        self.last_tab = saved.last_tab;
        self.shown_session = saved.shown_session;
        self.document = saved.document;
        self.habit_route = saved.habit_route;
    }

    /// Another Bot starts at its own front page.
    pub fn bot_changed(&mut self) {
        self.shown_session = None;
        self.shown_focused = false;
        self.activity = None;
        self.document = None;
        self.habit_route = None;
        self.habit_form = None;
        if self.tab == OverviewTab::Activity {
            self.tab = self.last_tab;
        }
    }

    /// MonoCode `TabButton`'s Activity: back to the tab it was opened from.
    pub fn toggle_activity(&mut self) {
        if self.tab == OverviewTab::Activity {
            self.tab = self.last_tab;
        } else {
            self.last_tab = self.tab;
            self.tab = OverviewTab::Activity;
        }
    }

    pub fn select(&mut self, tab: OverviewTab) {
        if tab != OverviewTab::Activity {
            self.last_tab = tab;
        }
        self.tab = tab;
        self.document = None;
        self.habit_route = None;
        self.habit_form = None;
    }
}

/// The Overview's width for a drag that started at (`start_x`, `start`)
/// and is at `x` in a window `window` wide: it grows leftwards, between
/// [`MIN_WIDTH`] and the smaller of [`MAX_WIDTH`] and its share.
pub fn resized_width(start_x: f32, start: f32, x: f32, window: f32) -> f32 {
    let max = (window * MAX_SHARE).round().clamp(MIN_WIDTH, MAX_WIDTH);
    (start + start_x - x).clamp(MIN_WIDTH, max)
}

impl BenCodeApp {
    /// The Bot's habits and board, read off the UI thread.
    pub(crate) fn load_bot_overview(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(dir) = bot_files_dir(id) else {
            return;
        };
        let overview = &mut self.bots.overview;
        if overview.of.as_deref() != Some(id) {
            overview.of = Some(id.to_string());
            overview.habits = None;
            overview.board = None;
            overview.board_error = None;
        }
        overview.generation += 1;
        let generation = overview.generation;
        let task = cx.background_executor().spawn(async move {
            let habits = match crate::bots::files::read(&dir, crate::bots::files::HABITS_FILE) {
                Ok((text, _)) => crate::bots::habits::parse_habits(text.as_deref().unwrap_or("")),
                Err(err) => {
                    log::warn!("could not read the bot's habits: {err:#}");
                    Vec::new()
                }
            };
            let board = crate::bots::board::load_board(&dir).unwrap_or_else(|err| {
                log::warn!("could not read the bot's board: {err}");
                Vec::new()
            });
            (habits, board)
        });
        cx.spawn(async move |this, cx| {
            let (habits, board) = task.await;
            let landed = this.update(cx, |this, cx| {
                let overview = &mut this.bots.overview;
                if overview.generation == generation {
                    overview.habits = Some(habits);
                    overview.board = Some(board);
                    cx.notify();
                }
            });
            if let Err(err) = landed {
                log::debug!("bot overview after app drop: {err:#}");
            }
        })
        .detach();
    }

    /// A tab of the Overview, which opens if it was hidden.
    pub fn select_bot_overview_tab(&mut self, tab: OverviewTab, cx: &mut Context<Self>) {
        self.hide_bot_launch(cx);
        self.bots.overview_open = true;
        self.bots.overview.select(tab);
        if let Some(id) = self.bots.view.clone() {
            match tab {
                OverviewTab::Habits => self.load_bot_overview(&id, cx),
                OverviewTab::Documents => {}
                OverviewTab::Changes => self.load_bot_changes(cx),
                OverviewTab::Board => {
                    self.load_bot_overview(&id, cx);
                    self.load_bot_project_sessions(cx);
                }
                OverviewTab::Activity => {}
            }
        }
        cx.notify();
    }

    /// MonoCode lists the sessions a Bot started; BenCode's Bots start
    /// none, so its Sessions tab lists the ones in its projects: those
    /// projects' recent threads are read in if they are not in memory yet.
    pub(crate) fn load_bot_project_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(bot) = self.bot_in_view() else {
            return;
        };
        let mut projects = bot.projects.clone();
        projects.extend(super::bot_sessions::bot_workspace(&bot.id));
        for project in projects {
            self.load_sessions_in_background(Some(project), cx);
        }
    }

    /// MonoCode `showMonoLaunchedSession`: a session the Bot started, open
    /// over the Overview beside its chat, where it can be followed, answered
    /// or stopped; the one already shown hides again. One this launch has
    /// not read yet comes from the database first.
    pub fn show_bot_launch(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.bots.overview_open && self.bots.overview.shown_session.as_deref() == Some(id) {
            self.hide_bot_launch(cx);
            return;
        }
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        self.with_bot_launch(id, cx, move |this, id, cx| {
            // A Bot left or switched meanwhile keeps what it shows.
            if this.bots.view.as_deref() != Some(bot.as_str()) {
                return;
            }
            this.bots.overview_open = true;
            this.bots.overview.select(OverviewTab::Board);
            this.bots.overview.document = None;
            this.bots.overview.shown_session = Some(id.to_string());
            this.bots.overview.shown_focused = true;
            this.sync_selection(cx);
            cx.notify();
        });
    }

    /// Back from the shown session to the sessions the Bot started; the
    /// Bot's chat takes the prompt again.
    pub fn hide_bot_launch(&mut self, cx: &mut Context<Self>) {
        let overview = &mut self.bots.overview;
        if overview.shown_session.take().is_none() {
            return;
        }
        let focused = std::mem::take(&mut overview.shown_focused);
        if focused {
            self.sync_selection(cx);
        }
        cx.notify();
    }

    /// The shown session's "Open in workspace": out of the Bot, into its
    /// tab.
    pub fn open_bot_launch(&mut self, id: &str, cx: &mut Context<Self>) {
        self.with_bot_launch(id, cx, |this, id, cx| {
            this.bots.overview.shown_session = None;
            this.bots.overview.shown_focused = false;
            this.open_launched_session(id, cx);
        });
    }

    /// Before a file or review of the shown session opens beside the chat:
    /// that session moves to the workspace first, or the tab would open
    /// behind the Bot's view.
    pub(crate) fn surface_shown_session(&mut self, session: Option<&str>, cx: &mut Context<Self>) {
        let Some(shown) = self.bot_shown_session().map(str::to_string) else {
            return;
        };
        let ours = match session {
            Some(id) => id == shown,
            None => self.bots.overview.shown_focused,
        };
        if ours && self.bot_covers() {
            self.bots.overview.shown_session = None;
            self.bots.overview.shown_focused = false;
            self.open_launched_session(&shown, cx);
        }
    }

    /// The session the Overview shows over everything, while it is open
    /// and the session is in memory.
    pub fn bot_shown_session(&self) -> Option<&str> {
        self.bots.view.as_ref()?;
        if !self.bots.overview_open {
            return None;
        }
        let id = self.bots.overview.shown_session.as_deref()?;
        self.sessions.iter().any(|s| s.id == id).then_some(id)
    }

    /// The thread the Bot's view gives the prompt to: the shown session
    /// while it holds focus, else the Bot's chat.
    pub fn bot_focus_session(&self) -> Option<&str> {
        self.bot_shown_session()
            .filter(|_| self.bots.overview.shown_focused)
            .or_else(|| self.bot_view_session())
    }

    /// MonoCode `onFocusPane` in a Bot's view: a click on its chat or on
    /// the shown session moves the prompt there. False for any other pane.
    pub(crate) fn focus_bot_pane(&mut self, pane_id: &str, cx: &mut Context<Self>) -> bool {
        let shown = self.bot_shown_session() == Some(pane_id);
        if !shown && self.bot_view_session() != Some(pane_id) {
            return false;
        }
        if self.bots.overview.shown_focused != shown {
            self.bots.overview.shown_focused = shown;
            self.sync_selection(cx);
        }
        true
    }

    /// `f` with session `id` in memory, read from the database first when
    /// it is not.
    fn with_bot_launch(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &str, &mut Context<Self>) + 'static,
    ) {
        if self.sessions.iter().any(|s| s.id == id) {
            f(self, id, cx);
            return;
        }
        let row = id.to_string();
        self.db_then(
            cx,
            move |db| db.get_session(&row),
            move |this, loaded, cx| match loaded {
                Ok(Some(session)) => {
                    let id = session.id.clone();
                    if !this.sessions.iter().any(|s| s.id == id) {
                        this.sessions.push(session);
                    }
                    f(this, &id, cx);
                }
                Ok(None) => log::info!("a bot's session was deleted since"),
                Err(err) => log::error!("could not read a bot's session: {err:#}"),
            },
        );
    }

    pub fn toggle_bot_activity(&mut self, cx: &mut Context<Self>) {
        self.hide_bot_launch(cx);
        self.bots.overview.toggle_activity();
        self.bots.overview.document = None;
        cx.notify();
    }

    /// MonoCode `onShowMonoActivity`: a turn's work on the Activity tab;
    /// picking the shown one again clears it.
    pub fn show_bot_activity(&mut self, session_id: &str, turn_id: &str, cx: &mut Context<Self>) {
        self.hide_bot_launch(cx);
        let overview = &mut self.bots.overview;
        let shown = self.bots.overview_open && overview.tab == OverviewTab::Activity;
        let picked = ActivitySelection {
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
        };
        if overview.tab != OverviewTab::Activity {
            overview.last_tab = overview.tab;
        }
        overview.tab = OverviewTab::Activity;
        overview.document = None;
        overview.activity = if shown && overview.activity.as_ref() == Some(&picked) {
            None
        } else {
            Some(picked)
        };
        self.bots.overview_open = true;
        cx.notify();
    }

    /// The turn the Overview's Activity tab shows, which the chat marks.
    pub fn bot_activity_shown(&self, session_id: &str) -> Option<&str> {
        let overview = &self.bots.overview;
        (self.bots_overview_shown() && overview.tab == OverviewTab::Activity)
            .then_some(overview.activity.as_ref())
            .flatten()
            .filter(|picked| picked.session_id == session_id)
            .map(|picked| picked.turn_id.as_str())
    }

    /// The Overview is beside the Bot's chat.
    pub fn bots_overview_shown(&self) -> bool {
        self.bot_covers() && self.bots.overview_open
    }

    /// The end of a drag on the Overview's edge: its width is kept.
    pub(crate) fn end_bot_overview_resize(&mut self, cx: &mut Context<Self>) {
        if self.bots.overview.resizing.take().is_some() {
            self.save_settings(cx);
            cx.notify();
        }
    }
}

impl BenCodeApp {
    /// MonoCode `push({ kind: "habit", id })`.
    pub fn open_bot_habit(&mut self, id: &str, cx: &mut Context<Self>) {
        self.bots.overview.habit_route = Some(HabitRoute::Habit(id.to_string()));
        cx.notify();
    }

    /// MonoCode `push({ kind: "new-habit" })`: the page with its fields,
    /// the name focused.
    pub fn open_new_habit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(|value, _| value.chars().count() <= HABIT_NAME_MAX)
                .placeholder("Name")
        });
        let instructions = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line(3, usize::MAX)
                .max_len(4_000)
                .placeholder(
                    "What it should do on each run, and when it's worth telling you about.",
                )
        });
        cx.subscribe(&name, |this: &mut BenCodeApp, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.create_bot_habit(cx);
            }
        })
        .detach();
        let target = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(|value, _| value.chars().count() <= HABIT_TARGET_MAX)
        });
        let allow = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(|value, _| value.chars().count() <= HABIT_ALLOW_MAX)
                .placeholder("Also from (logins, comma-separated)")
        });
        cx.observe(&name, |_, _, cx| cx.notify()).detach();
        cx.observe(&instructions, |_, _, cx| cx.notify()).detach();
        let focus = name.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.bots.overview.habit_form = Some(HabitForm {
            name,
            instructions,
            schedule: HabitSchedule {
                schedule_kind: "daily".into(),
                minute: 0,
                time: "09:00".into(),
                day_of_week: 1,
                every_hours: None,
                until: None,
            },
            trigger: None,
            target,
            allow,
            saving: false,
            error: None,
        });
        self.bots.overview.habit_route = Some(HabitRoute::New);
        cx.notify();
    }

    /// Back from a habit's page or New habit to the list.
    pub fn close_bot_habit_page(&mut self, cx: &mut Context<Self>) {
        self.bots.overview.habit_route = None;
        self.bots.overview.habit_form = None;
        cx.notify();
    }

    /// New habit's schedule, one field at a time.
    pub fn set_new_habit_schedule(
        &mut self,
        change: impl FnOnce(&mut HabitSchedule),
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self.bots.overview.habit_form.as_mut() {
            change(&mut form.schedule);
            cx.notify();
        }
    }

    /// New habit's "when": a schedule kind, or an event it runs on.
    pub fn set_new_habit_when(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.bots.overview.habit_form.as_mut() else {
            return;
        };
        form.trigger = TriggerKind::parse(value);
        match form.trigger {
            Some(kind) => {
                let placeholder = match (kind.target_field(), kind.needs_target()) {
                    ("repo", true) => "owner/repo",
                    ("repo", false) => "owner/repo (any of yours when empty)",
                    _ => "Project key (any when empty)",
                };
                form.target.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx)
                });
            }
            None => form.schedule.schedule_kind = value.to_string(),
        }
        cx.notify();
    }

    /// Whether New habit can be created: a name and instructions, not saving.
    pub fn new_habit_ready(&self, cx: &gpui::App) -> bool {
        self.bots.overview.habit_form.as_ref().is_some_and(|form| {
            !form.saving
                && !form.name.read(cx).value().trim().is_empty()
                && !form.instructions.read(cx).text().trim().is_empty()
        })
    }

    /// MonoCode `addHabit` from New habit, then back to the list.
    pub fn create_bot_habit(&mut self, cx: &mut Context<Self>) {
        if !self.new_habit_ready(cx) {
            return;
        }
        let (Some(bot), Some(form)) = (
            self.bots.view.clone(),
            self.bots.overview.habit_form.as_mut(),
        ) else {
            return;
        };
        form.saving = true;
        form.error = None;
        let name: String = form.name.read(cx).value().trim().chars().take(80).collect();
        let instructions: String = form
            .instructions
            .read(cx)
            .text()
            .trim()
            .chars()
            .take(4_000)
            .collect();
        let schedule = form.schedule.clone();
        let trigger = match form.trigger {
            None => None,
            Some(kind) => {
                let mut input = serde_json::Map::new();
                input.insert("kind".into(), kind.id().into());
                let target = form.target.read(cx).value().trim().to_string();
                if !target.is_empty() {
                    input.insert(kind.target_field().into(), target.into());
                }
                let allow = crate::bots::triggers::parse_allow(&form.allow.read(cx).value());
                if !allow.is_empty() {
                    input.insert("allow".into(), allow.into());
                }
                match crate::bots::triggers::habit_trigger(&input.into()) {
                    Ok(trigger) => trigger,
                    Err(err) => {
                        form.saving = false;
                        form.error = Some(err);
                        cx.notify();
                        return;
                    }
                }
            }
        };
        let Some(dir) = bot_files_dir(&bot) else {
            return;
        };
        let task = cx.background_executor().spawn(async move {
            crate::bots::habits::update_habits(&dir, |mut list| {
                if list.len() >= crate::bots::habits::HABITS_MAX {
                    return Err(format!(
                        "A bot can have at most {} habits",
                        crate::bots::habits::HABITS_MAX
                    ));
                }
                let mut habit = crate::bots::habits::new_habit(
                    &name,
                    &instructions,
                    schedule.clone(),
                    crate::app::now_ms(),
                );
                habit.trigger = trigger.clone();
                list.push(habit);
                Ok((list, ()))
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let landed = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.bots.overview.habit_route = None;
                        this.bots.overview.habit_form = None;
                        this.load_bot_overview(&bot, cx);
                    }
                    Err(err) => {
                        if let Some(form) = this.bots.overview.habit_form.as_mut() {
                            form.saving = false;
                            form.error = Some(err);
                        }
                    }
                }
                cx.notify();
            });
            if let Err(err) = landed {
                log::debug!("habit created after app drop: {err:#}");
            }
        })
        .detach();
        cx.notify();
    }

    /// The Look around preset (`bots/templates.rs`), on: a read-only pass
    /// over the Bot's projects through the working day.
    pub fn add_look_around_habit(&mut self, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        self.edit_bot_habits(
            &bot,
            |list, now| {
                use crate::bots::templates::{LOOK_AROUND, with_presets};
                if list.len() >= crate::bots::habits::HABITS_MAX {
                    return Err(format!(
                        "A bot can have at most {} habits",
                        crate::bots::habits::HABITS_MAX
                    ));
                }
                Ok(with_presets(list, &[LOOK_AROUND], now, true))
            },
            false,
            cx,
        );
    }

    /// MonoCode `habitActions.runNow`.
    pub fn run_bot_habit_now(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        let id = id.to_string();
        self.edit_bot_habits(
            &bot,
            move |list, _| {
                Ok(list
                    .into_iter()
                    .map(|mut habit| {
                        if habit.id == id {
                            habit.run_requested = true;
                        }
                        habit
                    })
                    .collect())
            },
            true,
            cx,
        );
    }

    /// MonoCode `habitActions.toggle`: pause, or resume counting from now.
    pub fn toggle_bot_habit(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        let id = id.to_string();
        self.edit_bot_habits(
            &bot,
            move |list, now| {
                Ok(list
                    .into_iter()
                    .map(|mut habit| {
                        if habit.id == id {
                            habit.enabled = !habit.enabled;
                            if habit.enabled {
                                habit.next_run_at = habit.schedule.next_run_at(now);
                            }
                        }
                        habit
                    })
                    .collect())
            },
            false,
            cx,
        );
    }

    /// MonoCode `habitActions.remove`; its page, if open, closes.
    pub fn remove_bot_habit(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(bot) = self.bots.view.clone() else {
            return;
        };
        if self.bots.overview.habit_route == Some(HabitRoute::Habit(id.to_string())) {
            self.bots.overview.habit_route = None;
        }
        let id = id.to_string();
        self.edit_bot_habits(
            &bot,
            move |list, _| Ok(list.into_iter().filter(|habit| habit.id != id).collect()),
            false,
            cx,
        );
    }

    /// A run's report on a habit's page, opened or closed.
    pub fn toggle_habit_run(&mut self, habit: &str, at: i64, cx: &mut Context<Self>) {
        let key = (habit.to_string(), at);
        let open = &mut self.bots.overview.open_runs;
        if !open.remove(&key) {
            open.insert(key);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overview_grows_leftwards_within_its_bounds() {
        // Dragged 100px left in a wide window.
        assert_eq!(resized_width(1000.0, 400.0, 900.0, 2000.0), 500.0);
        assert_eq!(resized_width(1000.0, 400.0, 1200.0, 2000.0), MIN_WIDTH);
        assert_eq!(resized_width(1000.0, 400.0, 0.0, 3000.0), MAX_WIDTH);
        // The chat keeps its share of a narrow window.
        assert_eq!(resized_width(1000.0, 400.0, 0.0, 1000.0), 620.0);
        assert_eq!(resized_width(1000.0, 400.0, 0.0, 400.0), MIN_WIDTH);
    }

    #[test]
    fn each_bot_keeps_its_tab_and_page() {
        let mut overview = OverviewState::default();
        overview.switch_bot(None, "a");
        overview.select(OverviewTab::Documents);
        overview.document = Some("doc-1".into());
        overview.switch_bot(Some("a"), "b");
        // A Bot first seen opens on its front page.
        assert_eq!(overview.tab, OverviewTab::Board);
        assert_eq!(overview.document, None);
        overview.select(OverviewTab::Habits);
        overview.habit_route = Some(HabitRoute::Habit("h1".into()));
        overview.shown_session = Some("s9".into());
        overview.switch_bot(Some("b"), "a");
        assert_eq!(overview.tab, OverviewTab::Documents);
        assert_eq!(overview.document.as_deref(), Some("doc-1"));
        assert_eq!(overview.shown_session, None);
        overview.switch_bot(Some("a"), "b");
        assert_eq!(overview.tab, OverviewTab::Habits);
        assert_eq!(overview.habit_route, Some(HabitRoute::Habit("h1".into())));
        assert_eq!(overview.shown_session.as_deref(), Some("s9"));
    }

    #[test]
    fn activity_goes_back_to_the_tab_it_came_from() {
        let mut overview = OverviewState::default();
        overview.select(OverviewTab::Habits);
        overview.toggle_activity();
        assert_eq!(overview.tab, OverviewTab::Activity);
        overview.toggle_activity();
        assert_eq!(overview.tab, OverviewTab::Habits);
        overview.toggle_activity();
        overview.bot_changed();
        assert_eq!(overview.tab, OverviewTab::Habits);
    }
}
