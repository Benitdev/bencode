//! The window's parts as views of their own, so a change redraws only the
//! part it touched. GPUI re-renders a view that notified, every view above
//! it, and everything inside a cached view that re-renders; a cached view
//! whose ancestors re-render without it changing is reused as painted.
//! So the regions are flat siblings, each cached, under the app's own
//! render (the shell: layout, overlays and dialogs), which is not cached.
//!
//! A region draws through the app's render functions (`render_region`),
//! with the app's context: listeners and state are the app's as before.
//! Each chat pane of the active tab is a region of its own
//! (`RegionKind::Pane`), keyed by its thread; the splits between them are
//! the shell's.
//! Each region follows the app: a `cx.notify()` on the app redraws them
//! all, as it always did. A change that only one part shows asks for that
//! part alone with `redraw_regions`, without notifying the app.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Subscription, WeakEntity, Window, div,
};

use crate::app::BenCodeApp;
use crate::ui::composer::runner_view::RunnerGeometry;
use crate::ui::pane_tree::PaneFrame;
use crate::ui::status::UsageChipVariant;

/// One part of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Region {
    Titlebar,
    /// The navigator: projects, agents and the project's threads.
    Rail,
    CompactRail,
    /// Files or Changes, at the workspace's right.
    Inspector,
    /// Every chat pane (`RegionKind::Pane`): a group, never a view of its
    /// own. Redrawing it redraws each pane.
    Chat,
    /// The tabs beside the chat: files, reviews, commits, browser pages.
    FilePane,
    Terminal,
    /// Inbox, Notes or Automations.
    Surface,
    /// A Bot in the main area, its Overview beside it.
    Bot,
}

impl Region {
    /// Both navigator views: use this instead of `[Region::Rail]` alone for
    /// state that shows in both the expanded and collapsed sidebar.
    pub const NAVIGATOR: [Region; 2] = [Region::Rail, Region::CompactRail];

    /// Where the busy marks the app's clock steps are drawn
    /// (`ui/spinner.rs`): the navigator's figures and thread cards, the
    /// title bar's tabs, the transcript's fold line, a Bot's figure.
    pub const BUSY_MARKS: [Region; 5] = [
        Region::Titlebar,
        Region::Rail,
        Region::CompactRail,
        Region::Chat,
        Region::Bot,
    ];
}

/// What a region's view draws.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RegionKind {
    Fixed(Region),
    /// One whole chat pane (empty state or Bot chat).
    Pane(String),
    /// The virtualized transcript and find bar inside a populated chat pane.
    Transcript(String),
    /// The composer inside a populated chat pane (uncached so its height shrinks/grows).
    Composer(String),
}

/// A region's view: it renders its part of the app and redraws when the
/// app notifies or when asked alone.
pub struct RegionView {
    app: WeakEntity<BenCodeApp>,
    mark_layer: Option<WeakEntity<crate::ui::marks::MarkLayer>>,
    kind: RegionKind,
    _follow: Subscription,
    /// The models this region shows (`Regions::follow`).
    _models: Vec<Subscription>,
}

/// Subscribes a region's view to one model it follows.
type Follow = Rc<dyn Fn(&mut Context<RegionView>) -> Subscription>;

fn notify_mark_layer_if_needed(
    mark_layer: Option<&WeakEntity<crate::ui::marks::MarkLayer>>,
    cx: &mut App,
) {
    if !crate::ui::marks::is_layer_dirty()
        && let Some(layer) = mark_layer.and_then(WeakEntity::upgrade)
    {
        crate::ui::marks::mark_layer_dirty();
        layer.update(cx, |_, cx| cx.notify());
    }
}

impl Render for RegionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Its marks and composer boxes are recorded again as it lays them out.
        let owner = cx.entity_id();
        let had_marks = crate::ui::marks::clear_region(owner);
        let kind = self.kind.clone();
        let drawn = self.app.update(cx, |app, cx| {
            if matches!(
                kind,
                RegionKind::Pane(_) | RegionKind::Composer(_) | RegionKind::Fixed(Region::Bot)
            ) {
                app.runner_geometry.clear_region(owner);
            }
            match &kind {
                RegionKind::Fixed(region) => app.render_region(*region, window, cx),
                RegionKind::Pane(session_id) => app.render_pane_region(session_id, cx),
                RegionKind::Transcript(session_id) => app.render_transcript_region(session_id, cx),
                RegionKind::Composer(session_id) => app.render_composer_region(session_id, cx),
            }
        });
        let created_marks = crate::ui::marks::take_created_in_render();
        let marks_changed = match kind {
            RegionKind::Composer(_) => had_marks != created_marks,
            _ => had_marks || created_marks,
        };
        if marks_changed {
            notify_mark_layer_if_needed(self.mark_layer.as_ref(), cx);
        }
        let content = match drawn {
            Ok(element) => element,
            Err(err) => {
                log::debug!("{kind:?} drawn after app drop: {err:#}");
                div().into_any_element()
            }
        };
        // A cached view's content is laid out as a root, which a size of
        // its own would shrink to its content: this box fills the region,
        // as the flex column the content stood in before did. The composer
        // region is uncached and sizes to its content width.
        let wrapper = div().relative().flex().flex_col();
        let wrapper = match kind {
            RegionKind::Composer(_) => wrapper.w_full(),
            RegionKind::Fixed(_) | RegionKind::Pane(_) | RegionKind::Transcript(_) => {
                wrapper.size_full()
            }
        };
        wrapper.child(content).into_any_element()
    }
}

/// The regions' views, made as the shell first draws each.
#[derive(Default)]
pub struct Regions {
    /// Models and the regions that show them.
    follows: Vec<(Vec<Region>, Follow)>,
    views: HashMap<Region, Entity<RegionView>>,
    /// The chat panes' views (empty or Bot), by thread.
    panes: HashMap<String, Entity<RegionView>>,
    /// The panes the shell laid out this frame.
    panes_drawn: Vec<String>,
    /// The cached transcript views of populated chat panes, by thread.
    transcripts: HashMap<String, Entity<RegionView>>,
    transcripts_drawn: Vec<String>,
    /// The composer views of populated chat panes, by thread.
    composers: HashMap<String, Entity<RegionView>>,
    composers_drawn: Vec<String>,
    mark_layer: Option<WeakEntity<crate::ui::marks::MarkLayer>>,
}

fn new_view(
    kind: RegionKind,
    follows: &[(Vec<Region>, Follow)],
    mark_layer: Option<WeakEntity<crate::ui::marks::MarkLayer>>,
    cx: &mut Context<BenCodeApp>,
) -> Entity<RegionView> {
    let app = cx.entity();
    let region = match &kind {
        RegionKind::Fixed(region) => *region,
        RegionKind::Pane(_) | RegionKind::Transcript(_) | RegionKind::Composer(_) => Region::Chat,
    };
    let view = cx.new(|cx| RegionView {
        app: app.downgrade(),
        mark_layer,
        _follow: cx.observe(&app, |_, _, cx| cx.notify()),
        _models: follows
            .iter()
            .filter(|(regions, _)| regions.contains(&region))
            .map(|(_, follow)| follow(cx))
            .collect(),
        kind,
    });
    crate::ui::marks::register_region(view.entity_id());
    view
}

/// Reads `view` as the shell lays it out, so the window counts it as shown.
/// GPUI delivers a view's notify only to a window that accessed the view in
/// its last draw, and a cached view reused as painted counts only what its
/// last render read. A view made in this draw was already accessed (made)
/// before that render, so the render leaves it out: reused from then on,
/// its notifies (a scroll in its list, a redraw asked for) reached no
/// window until something redrew the whole window, such as a click moving
/// the focus. The shell draws every frame, so reading the view here keeps
/// it counted.
fn keep_tracked(view: &Entity<RegionView>, cx: &App) {
    view.read(cx);
}

impl Regions {
    pub fn set_mark_layer(&mut self, layer: &Entity<crate::ui::marks::MarkLayer>) {
        self.mark_layer = Some(layer.downgrade());
    }

    pub fn mark_layer_element(
        &self,
        layer: &Entity<crate::ui::marks::MarkLayer>,
        cx: &App,
    ) -> AnyElement {
        layer.read(cx);
        layer
            .clone()
            .cached(
                StyleRefinement::default()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .into_any_element()
    }

    /// `regions` redraw whenever `model` notifies. Set before the regions
    /// are first drawn (`BenCodeApp::new`).
    pub fn follow<T: 'static>(&mut self, model: &Entity<T>, regions: &[Region]) {
        let model = model.clone();
        let follow: Follow = Rc::new(move |cx| {
            cx.observe(&model, |view: &mut RegionView, _, cx| {
                if crate::ui::marks::has_slots(cx.entity_id()) {
                    notify_mark_layer_if_needed(view.mark_layer.as_ref(), cx);
                }
                cx.notify();
            })
        });
        self.follows.push((regions.to_vec(), follow));
    }

    /// `regions` redraw when `model` notifies while `shows(app)` holds:
    /// for a region that shows the model only at times. Asked at each
    /// notify, so what starts showing it later follows it from then on;
    /// starting to show it redraws the region itself.
    pub fn follow_while<T: 'static>(
        &mut self,
        model: &Entity<T>,
        regions: &[Region],
        shows: fn(&BenCodeApp) -> bool,
    ) {
        let model = model.clone();
        let follow: Follow = Rc::new(move |cx| {
            cx.observe(&model, move |view: &mut RegionView, _, cx| {
                if view.app.upgrade().is_some_and(|app| shows(app.read(cx))) {
                    if crate::ui::marks::has_slots(cx.entity_id()) {
                        notify_mark_layer_if_needed(view.mark_layer.as_ref(), cx);
                    }
                    cx.notify();
                }
            })
        });
        self.follows.push((regions.to_vec(), follow));
    }

    /// `region`'s view, laid out at `style`: a cached view is laid out from
    /// its style, never measured from its content, so the style gives it a
    /// definite size.
    pub fn element(
        &mut self,
        region: Region,
        style: StyleRefinement,
        cx: &mut Context<BenCodeApp>,
    ) -> AnyElement {
        let mark_layer = self.mark_layer.clone();
        let view = self
            .views
            .entry(region)
            .or_insert_with(|| new_view(RegionKind::Fixed(region), &self.follows, mark_layer, cx));
        keep_tracked(view, cx);
        view.clone().cached(style).into_any_element()
    }

    /// The chat pane of `session_id`, filling the box the shell's splits
    /// give it.
    pub fn pane_element(&mut self, session_id: &str, cx: &mut Context<BenCodeApp>) -> AnyElement {
        self.panes_drawn.push(session_id.to_string());
        let mark_layer = self.mark_layer.clone();
        let view = self.panes.entry(session_id.to_string()).or_insert_with(|| {
            new_view(
                RegionKind::Pane(session_id.to_string()),
                &self.follows,
                mark_layer,
                cx,
            )
        });
        keep_tracked(view, cx);
        view.clone()
            .cached(StyleRefinement::default().size_full())
            .into_any_element()
    }

    /// The cached transcript area of `session_id`, filling remaining height in its pane.
    pub fn transcript_element(
        &mut self,
        session_id: &str,
        cx: &mut Context<BenCodeApp>,
    ) -> AnyElement {
        self.transcripts_drawn.push(session_id.to_string());
        let mark_layer = self.mark_layer.clone();
        let view = self
            .transcripts
            .entry(session_id.to_string())
            .or_insert_with(|| {
                new_view(
                    RegionKind::Transcript(session_id.to_string()),
                    &self.follows,
                    mark_layer,
                    cx,
                )
            });
        keep_tracked(view, cx);
        view.clone()
            .cached(StyleRefinement::default().flex_1().min_h_0().w_full())
            .into_any_element()
    }

    /// The composer area of `session_id` (uncached so its height tracks content).
    pub fn composer_element(
        &mut self,
        session_id: &str,
        cx: &mut Context<BenCodeApp>,
    ) -> AnyElement {
        self.composers_drawn.push(session_id.to_string());
        let mark_layer = self.mark_layer.clone();
        let view = self
            .composers
            .entry(session_id.to_string())
            .or_insert_with(|| {
                new_view(
                    RegionKind::Composer(session_id.to_string()),
                    &self.follows,
                    mark_layer,
                    cx,
                )
            });
        keep_tracked(view, cx);
        view.clone().into_any_element()
    }

    /// The shell starts laying the window out: no pane drawn yet.
    pub fn begin_frame(&mut self) {
        self.panes_drawn.clear();
        self.transcripts_drawn.clear();
        self.composers_drawn.clear();
    }

    /// Forgets the marks of the regions not drawn this frame, and the
    /// panes no longer shown.
    fn settle_undrawn(&mut self, drawn: &[Region], runner: &RunnerGeometry) -> bool {
        let mut removed_marks = false;
        for (region, view) in &self.views {
            if !drawn.contains(region) {
                removed_marks |= crate::ui::marks::clear_region(view.entity_id());
                if *region == Region::Bot {
                    runner.clear_region(view.entity_id());
                }
            }
        }
        let retain_map = |map: &mut HashMap<String, Entity<RegionView>>,
                          shown: &[String],
                          removed_marks: &mut bool| {
            map.retain(|session_id, view| {
                let keep = shown.contains(session_id);
                if !keep {
                    *removed_marks |= crate::ui::marks::forget_region(view.entity_id());
                    runner.clear_region(view.entity_id());
                }
                keep
            });
        };
        retain_map(&mut self.panes, &self.panes_drawn, &mut removed_marks);
        retain_map(
            &mut self.transcripts,
            &self.transcripts_drawn,
            &mut removed_marks,
        );
        retain_map(
            &mut self.composers,
            &self.composers_drawn,
            &mut removed_marks,
        );
        removed_marks
    }

    /// The views of `regions` that exist (`Chat` is every pane, transcript, and composer).
    pub fn views(&self, regions: &[Region]) -> Vec<Entity<RegionView>> {
        let mut views = Vec::new();
        for region in regions {
            if *region == Region::Chat {
                views.extend(self.panes.values().cloned());
                views.extend(self.transcripts.values().cloned());
                views.extend(self.composers.values().cloned());
            } else if let Some(view) = self.views.get(region) {
                views.push(view.clone());
            }
        }
        views
    }

    /// Redraws `regions` alone; the others are reused as painted.
    pub fn redraw(&self, regions: &[Region], cx: &mut App) {
        let mut touch_marks = false;
        for view in self.views(regions) {
            touch_marks |= crate::ui::marks::has_slots(view.entity_id());
            view.update(cx, |_, cx| cx.notify());
        }
        if touch_marks {
            notify_mark_layer_if_needed(self.mark_layer.as_ref(), cx);
        }
    }

    fn notify_session_view(
        &self,
        view: Option<&Entity<RegionView>>,
        fallback: Option<&Entity<RegionView>>,
        cx: &mut App,
    ) {
        if let Some(view) = view.or(fallback) {
            if crate::ui::marks::has_slots(view.entity_id()) {
                notify_mark_layer_if_needed(self.mark_layer.as_ref(), cx);
            }
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Redraws only the transcript of `session_id` (or its fallback whole pane).
    pub fn redraw_transcript(&self, session_id: &str, cx: &mut App) {
        self.notify_session_view(
            self.transcripts.get(session_id),
            self.panes.get(session_id),
            cx,
        );
    }

    /// Redraws only the composer of `session_id` (or its fallback whole pane).
    pub fn redraw_composer_pane(&self, session_id: &str, cx: &mut App) {
        self.notify_session_view(
            self.composers.get(session_id),
            self.panes.get(session_id),
            cx,
        );
    }
}

impl BenCodeApp {
    /// Redraws `regions` without notifying the app: for a change that only
    /// they show. Anything that may show elsewhere notifies the app.
    pub fn redraw_regions(&self, regions: &[Region], cx: &mut App) {
        self.regions.redraw(regions, cx);
    }

    /// Steps the busy marks (`ui/marks.rs`): the layer redraws, the
    /// regions are reused as painted.
    pub fn step_marks(&self, cx: &mut App) {
        if let Some(layer) = &self.mark_layer {
            crate::ui::marks::mark_layer_dirty();
            layer.update(cx, |_, cx| cx.notify());
        }
    }

    /// Redraws what draws thread `session_id`'s transcript now: its pane,
    /// or the Bot in view. Its card, tab and figure follow on the clock.
    /// What shows a run's time ("Working for 12s") once a second: the
    /// regions outside the chat, and the panes of the threads that run.
    /// Every chat pane would re-render its rows for nothing.
    pub(crate) fn redraw_run_clocks(&self, cx: &mut App) {
        let outside: Vec<Region> = (Region::BUSY_MARKS.into_iter())
            .filter(|region| *region != Region::Chat)
            .collect();
        self.redraw_regions(&outside, cx);
        for id in self.runs.keys() {
            self.redraw_thread(id, cx);
        }
    }

    pub(crate) fn redraw_thread(&self, session_id: &str, cx: &mut App) {
        // The session a Bot started is drawn inside the Bot's region
        // while its Overview shows it.
        let in_bot = self.bot_view_session() == Some(session_id)
            || self.bot_shown_session() == Some(session_id);
        if self.bot_covers() && in_bot {
            self.redraw_regions(&[Region::Bot], cx);
        } else {
            self.regions.redraw_transcript(session_id, cx);
        }
    }

    /// Redraws the focused composer (a keystroke, its pickers): the
    /// selected thread's composer (leaving its transcript cached), or the Bot in view.
    pub(crate) fn redraw_composer(&self, cx: &mut App) {
        match self.selected_session_id.as_deref() {
            // Over a Bot the prompt is its chat's or the shown session's,
            // both in its region.
            Some(id) if !self.is_bot_session(id) && !self.bot_covers() => {
                self.regions.redraw_composer_pane(id, cx)
            }
            _ => self.redraw_regions(&[Region::Bot], cx),
        }
    }

    /// Draws the chat pane of `session_id` as its region.
    fn render_pane_region(&mut self, session_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let in_split = self
            .active_layout()
            .is_some_and(|layout| crate::ui::layout::leaf_count(layout) > 1);
        let frame = if in_split {
            PaneFrame::InSplit
        } else {
            PaneFrame::Alone
        };
        self.render_session_pane(session_id, frame, cx)
    }

    /// Draws one region. A page's box is reset by the region that sets it
    /// or by the shell when that region is hidden (`settle_undrawn_regions`).
    pub(crate) fn render_region(
        &mut self,
        region: Region,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match region {
            Region::Titlebar => {
                if self.bot_covers() {
                    self.render_bot_view_titlebar(cx)
                } else {
                    self.render_titlebar(window, cx).into_any_element()
                }
            }
            Region::Rail => self.render_project_rail(cx).into_any_element(),
            Region::CompactRail => {
                let usage = self.render_usage_status(UsageChipVariant::Icon, cx);
                self.render_compact_rail(usage, cx).into_any_element()
            }
            Region::Inspector => self.render_inspector(cx).into_any_element(),
            // A group: each pane is a region of its own.
            Region::Chat => div().into_any_element(),
            Region::FilePane => {
                self.videos.settle(&self.file_pane);
                self.pdfs.settle(&self.file_pane);
                self.sync_html_preview(window, cx);
                self.browser.drawn.set(None);
                let pane = self.render_file_pane(cx).into_any_element();
                self.browser.hide_undrawn();
                pane
            }
            Region::Terminal => self.render_terminal_region(cx),
            Region::Surface => self
                .render_surface(window, cx)
                .unwrap_or_else(|| div().into_any_element()),
            Region::Bot => {
                self.artifacts.page_drawn.set(false);
                let bot = self
                    .render_bot_view(cx)
                    .unwrap_or_else(|| div().into_any_element());
                self.artifacts.hide_undrawn();
                bot
            }
        }
    }

    /// Resets what the regions not drawn this frame measured or placed:
    /// the shell calls this with the regions it laid out.
    pub(crate) fn settle_undrawn_regions(&mut self, drawn: &[Region], cx: &mut App) {
        if self.regions.settle_undrawn(drawn, &self.runner_geometry)
            && let Some(layer) = &self.mark_layer
        {
            notify_mark_layer_if_needed(Some(&layer.downgrade()), cx);
        }
        self.file_pane_drawn = drawn.contains(&Region::FilePane);
        if !self.file_pane_drawn {
            self.videos.hide();
            self.pdfs.hide();
            self.hide_html_previews();
            self.browser.drawn.set(None);
            self.browser.hide_undrawn();
        }
        if !drawn.contains(&Region::Bot) {
            self.artifacts.page_drawn.set(false);
            self.artifacts.hide_undrawn();
        }
    }
}
