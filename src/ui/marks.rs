//! Busy marks drawn over the regions, so the clock that steps them redraws
//! a mark, not the region it sits in (`ui/region.rs`).
//!
//! A mark is built from a function of the clock (`mark(build, cx)`). Laid
//! out where it stands, it records its box, clip and text style instead of
//! painting when it is drawn inside a region; `MarkLayer`, drawn in the
//! shell between the regions and the menus and dialogs, builds it again
//! there on every frame. The clock notifies only the layer, so the regions
//! are reused as painted. Drawn anywhere else (the shell's dialogs, the
//! floating chat), a mark paints itself as any element does. The main
//! shell's busy marks also wake the clock and paint in place, above
//! the layer when they sit in a menu or dialog.
//!
//! The layer knows a mark's box and clip, not its ancestors' opacity or
//! visibility (GPUI keeps those to itself): a mark under a parent that is
//! faded or `invisible()` is drawn at full strength. Leave a mark out of a
//! parent that hides itself (the dragged title tab shows its harness
//! instead); a fade of a few hundred ms (a card sliding in) is accepted.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Context, Element, ElementId, EntityId,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement, Pixels, Render,
    Styled, TextStyle, TextStyleRefinement, Window, canvas, div,
};

/// How often a mark asks the app's clock (`start_clock`) to step it while
/// it is drawn in a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Steps on every spinner frame (`spinner::FRAME`): spinners, pulses,
    /// shimmers, rings, working figures.
    Busy,
    /// Kit requests its own frames without waking the spinner clock.
    Animated,
    /// Decorative thread art. Only advances while the app is active.
    Sky,
    /// Moves on its own sparse schedule (`idle_figure_wake`): a figure at
    /// rest that blinks, breathes or sparks without an agent running.
    Idle,
}

/// What draws a mark at the clock's current step.
type Build = Rc<dyn Fn(&App) -> AnyElement>;

/// A mark a region laid out and left for the layer.
struct Slot {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    text: TextStyle,
    pace: Pace,
    build: Build,
}

#[derive(Default)]
struct Registry {
    /// A mark drawn inside a region is left to the layer.
    regions: HashSet<EntityId>,
    /// Each region's marks as it last drew them.
    slots: HashMap<EntityId, Vec<Slot>>,
    /// The shell paints its own marks inline, including menus and dialogs.
    shell_owner: Option<EntityId>,
    shell_busy: bool,
    shell_sky: bool,
    /// Armed while `start_clock` is sleeping past `spinner::FRAME`, so a
    /// newly drawn `Pace::Busy` mark wakes it at once.
    wake_on_busy: bool,
    /// Set whenever a mark is built while rendering a region.
    created_in_render: bool,
    /// Whether `MarkLayer` is already scheduled to re-render this frame.
    layer_dirty: bool,
}

impl Registry {
    fn record_busy(&mut self, owner: EntityId, in_region: bool, pace: Pace) -> bool {
        let in_shell = self.shell_owner == Some(owner);
        match pace {
            Pace::Sky => {
                self.shell_sky |= in_shell;
                return false;
            }
            Pace::Idle | Pace::Animated => return false,
            Pace::Busy => self.shell_busy |= in_shell,
        }
        (in_region || in_shell) && std::mem::take(&mut self.wake_on_busy)
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
}

static BUSY_WAKE: OnceLock<tokio::sync::Notify> = OnceLock::new();

fn busy_wake() -> &'static tokio::sync::Notify {
    BUSY_WAKE.get_or_init(tokio::sync::Notify::new)
}

/// A region's view exists: marks drawn in it go to the layer.
pub fn register_region(view: EntityId) {
    REGISTRY.with(|registry| registry.borrow_mut().regions.insert(view));
}

/// A region's view is gone: nothing of it is kept. Returns whether it held marks.
pub fn forget_region(view: EntityId) -> bool {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.regions.remove(&view);
        registry.slots.remove(&view).is_some_and(|s| !s.is_empty())
    })
}

/// A region is drawn again (or not at all): its marks are recorded anew.
/// Returns whether it held marks before clearing.
pub fn clear_region(view: EntityId) -> bool {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.created_in_render = false;
        registry.slots.remove(&view).is_some_and(|s| !s.is_empty())
    })
}

/// Whether `view` currently holds recorded marks in `MarkLayer`.
pub fn has_slots(view: EntityId) -> bool {
    REGISTRY.with(|registry| {
        registry
            .borrow()
            .slots
            .get(&view)
            .is_some_and(|s| !s.is_empty())
    })
}

/// Whether any mark was built since the last `clear_region`.
pub fn take_created_in_render() -> bool {
    REGISTRY.with(|registry| std::mem::take(&mut registry.borrow_mut().created_in_render))
}

/// Marks `MarkLayer` as already scheduled for re-render so region renders
/// do not emit duplicate notifications in the same frame.
pub fn mark_layer_dirty() {
    REGISTRY.with(|registry| registry.borrow_mut().layer_dirty = true);
}

pub fn is_layer_dirty() -> bool {
    REGISTRY.with(|registry| registry.borrow().layer_dirty)
}

pub fn begin_shell_frame(owner: EntityId) {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.shell_owner = Some(owner);
        registry.shell_busy = false;
        registry.shell_sky = false;
    });
}

/// Whether the shell or a region currently drawn holds a busy mark.
pub fn has_busy() -> bool {
    REGISTRY.with(|registry| {
        let registry = registry.borrow();
        registry.shell_busy
            || registry
                .slots
                .values()
                .flatten()
                .any(|slot| slot.pace == Pace::Busy)
    })
}

/// A normal thread paints inline. A New Thread pane can be cached.
pub(super) fn has_sky() -> bool {
    REGISTRY.with(|registry| {
        let registry = registry.borrow();
        registry.shell_sky
            || registry
                .slots
                .values()
                .flatten()
                .any(|slot| slot.pace == Pace::Sky)
    })
}

/// Arms or disarms the wake-up fired when a `Pace::Busy` mark is next
/// recorded in the main window.
pub fn arm_busy_wake(armed: bool) {
    REGISTRY.with(|registry| registry.borrow_mut().wake_on_busy = armed);
}

/// Resolves when a `Pace::Busy` mark is recorded while `arm_busy_wake(true)`
/// is set.
pub async fn wait_for_busy() {
    busy_wake().notified().await;
}

/// A busy mark: `build` draws it at the clock's current step (`Pace::Busy`).
pub fn mark(build: impl Fn(&App) -> AnyElement + 'static, cx: &App) -> AnyElement {
    mark_at(Pace::Busy, build, cx)
}

/// A busy mark drawn over `inner`, which only gives it its size.
pub(super) fn mark_over(
    inner: AnyElement,
    build: impl Fn(&App) -> AnyElement + 'static,
) -> AnyElement {
    REGISTRY.with(|registry| registry.borrow_mut().created_in_render = true);
    BusyMark {
        inner,
        over: true,
        pace: Pace::Busy,
        build: Rc::new(build),
    }
    .into_any_element()
}

/// Measure a static label in cached regions. Only the layer should request
/// animation frames. Inline marks (e.g. the floating chat) animate in place.
pub(super) fn animated_mark(
    inner: AnyElement,
    build: impl Fn(&App) -> AnyElement + 'static,
) -> AnyElement {
    REGISTRY.with(|registry| registry.borrow_mut().created_in_render = true);
    BusyMark {
        inner,
        over: false,
        pace: Pace::Animated,
        build: Rc::new(build),
    }
    .into_any_element()
}

/// A mark that moves at rest on its own sparse schedule (`Pace::Idle`).
pub fn idle_mark(build: impl Fn(&App) -> AnyElement + 'static, cx: &App) -> AnyElement {
    mark_at(Pace::Idle, build, cx)
}

pub(super) fn mark_at(
    pace: Pace,
    build: impl Fn(&App) -> AnyElement + 'static,
    cx: &App,
) -> AnyElement {
    REGISTRY.with(|registry| registry.borrow_mut().created_in_render = true);
    let build: Build = Rc::new(build);
    BusyMark {
        inner: build(cx),
        over: false,
        pace,
        build,
    }
    .into_any_element()
}

struct BusyMark {
    inner: AnyElement,
    /// `build` draws over `inner` instead of again in its place.
    over: bool,
    pace: Pace,
    build: Build,
}

impl Element for BusyMark {
    type RequestLayoutState = ();
    /// Whether the mark paints itself (drawn outside the regions).
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if (self.over || self.pace == Pace::Animated)
            && !REGISTRY.with(|r| r.borrow().regions.contains(&window.current_view()))
        {
            let drawn = (self.build)(cx);
            self.inner = if self.over {
                let inner = std::mem::replace(&mut self.inner, gpui::Empty.into_any_element());
                div()
                    .relative()
                    .child(inner)
                    .child(div().absolute().inset_0().child(drawn))
                    .into_any_element()
            } else {
                drawn
            };
        }
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if self.pace == Pace::Sky {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width <= Pixels::ZERO
                || visible.size.height <= Pixels::ZERO
                || bounds.size.height < crate::ui::harness_sky::min_height()
            {
                return false;
            }
        }
        let owner = window.current_view();
        let mut wake = false;
        let left = REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            let in_region = registry.regions.contains(&owner);
            wake = registry.record_busy(owner, in_region, self.pace);
            if !in_region {
                return false;
            }
            registry.slots.entry(owner).or_default().push(Slot {
                bounds,
                mask: window.content_mask(),
                text: window.text_style(),
                pace: self.pace,
                build: self.build.clone(),
            });
            true
        });
        if wake {
            busy_wake().notify_one();
        }
        if !left {
            self.inner.prepaint(window, cx);
        }
        !left
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        paints: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *paints {
            self.inner.paint(window, cx);
        }
    }
}

/// The marks the regions left, drawn at the clock's step. Cached via
/// `Regions::mark_layer_element` so frames that only step the composer
/// runner (`RunnerLayer`) reuse it as painted.
pub struct MarkLayer {
    _app: Option<gpui::Subscription>,
}

impl MarkLayer {
    pub fn new(app: &gpui::Entity<crate::app::BenCodeApp>, cx: &mut Context<Self>) -> Self {
        let follow = cx.observe(app, |_, _, cx| {
            mark_layer_dirty();
            cx.notify();
        });
        Self { _app: Some(follow) }
    }
}

impl Render for MarkLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        REGISTRY.with(|registry| registry.borrow_mut().layer_dirty = false);
        canvas(
            |_, window, cx| {
                let slots: Vec<(
                    Bounds<Pixels>,
                    ContentMask<Pixels>,
                    TextStyleRefinement,
                    Build,
                )> = REGISTRY.with(|registry| {
                    registry
                        .borrow()
                        .slots
                        .values()
                        .flatten()
                        .map(|slot| {
                            (
                                slot.bounds,
                                slot.mask,
                                refinement(&slot.text),
                                slot.build.clone(),
                            )
                        })
                        .collect()
                });
                slots
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (bounds, mask, text, build))| {
                        let mut element = build(cx);
                        window.with_text_style(Some(text.clone()), |window| {
                            window.with_content_mask(Some(mask), |window| {
                                // Identical labels can occur in multiple panes.
                                window.with_id(("mark", ix), |window| {
                                    element.prepaint_as_root(
                                        bounds.origin,
                                        bounds.size.map(AvailableSpace::Definite),
                                        window,
                                        cx,
                                    )
                                });
                            })
                        });
                        (mask, text, element)
                    })
                    .collect::<Vec<_>>()
            },
            |_, marks, window, cx| {
                for (ix, (mask, text, mut element)) in marks.into_iter().enumerate() {
                    window.with_text_style(Some(text), |window| {
                        window.with_content_mask(Some(mask), |window| {
                            window.with_id(("mark", ix), |window| element.paint(window, cx))
                        })
                    });
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// The text style a mark inherited where it stands, to lay it out the same
/// over the layer.
fn refinement(style: &TextStyle) -> TextStyleRefinement {
    TextStyleRefinement {
        color: Some(style.color),
        font_family: Some(style.font_family.clone()),
        font_features: Some(style.font_features.clone()),
        font_fallbacks: style.font_fallbacks.clone(),
        font_size: Some(style.font_size),
        line_height: Some(style.line_height),
        font_weight: Some(style.font_weight),
        font_style: Some(style.font_style),
        background_color: style.background_color,
        underline: style.underline,
        strikethrough: style.strikethrough,
        white_space: Some(style.white_space),
        text_overflow: style.text_overflow.clone(),
        text_align: Some(style.text_align),
        line_clamp: style.line_clamp,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, ContentMask, EntityId, IntoElement, TextStyle, div};

    use super::*;

    fn push_slot(view: EntityId, pace: Pace) {
        let build: Build = Rc::new(|_| div().into_any_element());
        REGISTRY.with(|registry| {
            registry
                .borrow_mut()
                .slots
                .entry(view)
                .or_default()
                .push(Slot {
                    bounds: Bounds::default(),
                    mask: ContentMask {
                        bounds: Bounds::default(),
                    },
                    text: TextStyle::default(),
                    pace,
                    build,
                });
        });
    }

    #[test]
    fn only_busy_marks_report_active_busy_pace() {
        let view = EntityId::from(9_001u64);
        register_region(view);
        assert!(!has_busy());

        push_slot(view, Pace::Animated);
        assert!(!has_busy());

        push_slot(view, Pace::Idle);
        assert!(!has_busy());

        push_slot(view, Pace::Busy);
        assert!(has_busy());

        clear_region(view);
        assert!(!has_busy());

        push_slot(view, Pace::Busy);
        assert!(has_busy());
        forget_region(view);
        assert!(!has_busy());
    }

    #[test]
    fn skies_do_not_keep_the_busy_clock_running() {
        let shell = EntityId::from(9003u64);
        let pane = EntityId::from(9004u64);
        begin_shell_frame(shell);
        REGISTRY.with(|registry| {
            assert!(!registry.borrow_mut().record_busy(shell, false, Pace::Sky));
        });
        assert!(has_sky());
        assert!(!has_busy());
        begin_shell_frame(shell);
        assert!(!has_sky());
        register_region(pane);
        push_slot(pane, Pace::Sky);
        assert!(has_sky());
        assert!(!has_busy());
        forget_region(pane);
        assert!(!has_sky());
    }

    #[test]
    fn a_shell_spinner_wakes_the_clock_while_drawn_inline() {
        let shell = EntityId::from(9_002u64);
        let other = EntityId::from(9_003u64);
        begin_shell_frame(shell);
        arm_busy_wake(true);

        REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            assert!(!registry.record_busy(other, false, Pace::Busy));
            assert!(!registry.record_busy(shell, false, Pace::Idle));
            assert!(registry.record_busy(shell, false, Pace::Busy));
            assert!(!registry.record_busy(shell, false, Pace::Busy));
        });
        assert!(has_busy());

        begin_shell_frame(shell);
        assert!(!has_busy());
    }
}
