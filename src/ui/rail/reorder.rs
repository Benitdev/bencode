//! Direct manipulation on the rail: dragging a project row to a new slot
//! in its list (MonoCode `useAnimatedReorder`, the rows between sliding
//! over) and dragging the right edge to resize (MonoCode `useDragResize`).

use std::time::{Duration, Instant};

use bencode_ui::layout::resize_grip;
use bencode_ui::theme::ActiveTheme;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, DragMoveEvent, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::*, relative,
};

use crate::ui::scale::px;

use super::model::{self, RailMove, move_item, reorder_subset, resized_rail_width};
use super::state::RailReorder;
use crate::app::BenCodeApp;
use crate::ui::motion::cubic_bezier;
use crate::ui::tokens::{Fill, Text, Tone as _};

/// MonoCode `--motion-reorder-duration`.
pub(super) const REORDER_MOTION: Duration = Duration::from_millis(160);
/// A row's pitch: `h-8` plus the list's `gap-px`.
pub(super) const ROW_PITCH: f32 = 33.0;

/// The mark drawn on a dragged rail row: a Forge keycap for projects, or a
/// figure for bots.
#[derive(Clone, Copy)]
pub enum DraggedMark {
    Project(crate::ui::project_badge::ProjectBadge),
    Bot(crate::bots::figure::Figure),
}

/// Drag payload of a project or bot row; it draws the row under the pointer.
#[derive(Clone)]
pub struct DraggedRailProject {
    pub list: String,
    pub path: String,
    pub label: String,
    pub color: Hsla,
    pub mark: DraggedMark,
    pub width: f32,
}

impl Render for DraggedRailProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let fg = theme.colors.fg;
        // The held row: the selection's fill on the rail's glass.
        let strong = fg.fill(Fill::Selected);
        let mark_el = match self.mark {
            DraggedMark::Project(badge) => {
                crate::ui::project_badge::project_badge_still(badge, 16.0, self.color, cx)
            }
            DraggedMark::Bot(figure) => {
                crate::ui::figure::figure_still(figure, 12.0, self.color)
            }
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .w(px(self.width))
            .h(px(32.0))
            .px_2()
            .rounded(px(6.0))
            .bg(theme.colors.bg.blend(strong))
            .shadow_md()
            .text_color(fg)
            .text_size(Text::Lg.px())
            .font_weight(FontWeight::MEDIUM)
            .line_height(relative(1.25))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .size_4()
                    .items_center()
                    .justify_center()
                    .child(mark_el),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(self.label.clone()),
            )
    }
}

/// Drag payload of the rail's resize sash.
#[derive(Clone)]
pub struct RailResize;

impl Render for RailResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// `list` as shown while `reorder` holds one of its rows over a slot.
pub(super) fn preview_order(
    list: &str,
    ids: &[String],
    reorder: Option<&RailReorder>,
) -> Vec<String> {
    match reorder.filter(|r| r.list == list) {
        Some(r) => match ids.iter().position(|id| *id == r.path) {
            Some(from) => move_item(ids, from, r.to),
            None => ids.to_vec(),
        },
        None => ids.to_vec(),
    }
}

impl BenCodeApp {
    /// The rail's width: the drag's while the sash is held.
    pub(crate) fn rail_width(&self) -> f32 {
        self.rail_ui
            .drag_width
            .unwrap_or_else(|| self.settings.rail.rail_width())
    }

    /// Follows the sash (registered on the rail; drag moves reach it
    /// wherever the pointer is).
    pub(super) fn track_rail_resize(
        &mut self,
        event: &DragMoveEvent<RailResize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (start_x, start_width) = self.rail_ui.drag_origin;
        let width = resized_rail_width(
            start_width,
            crate::ui::scale::logical(event.event.position.x) - start_x,
            crate::ui::scale::logical(window.viewport_size().width),
        );
        if self.rail_ui.drag_width != Some(width) {
            self.rail_ui.drag_width = Some(width);
            cx.notify();
        }
    }

    /// Pointer up anywhere: the resize is saved and a held row lands
    /// where it is previewed (MonoCode commits on `pointerup`).
    pub(super) fn finish_rail_drags(&mut self, cx: &mut Context<Self>) {
        if let Some(width) = self.rail_ui.drag_width.take() {
            self.update_rail_prefs(
                |prefs| model::RailPrefs {
                    project_rail_width: Some(width),
                    ..prefs.clone()
                },
                cx,
            );
            cx.notify();
        }
        if let Some(reorder) = self.rail_ui.reorder.take() {
            self.commit_rail_reorder(&reorder, cx);
            cx.notify();
        }
    }

    /// Invisible resize channel on the rail's right edge: reveals a centered
    /// pill grip on hover or drag; a double click restores the default width.
    pub(super) fn render_rail_sash(&self, cx: &Context<Self>) -> impl IntoElement {
        let dragging = self.rail_ui.drag_width.is_some();
        div()
            .id("rail-resize")
            .group("rail-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(-3.0))
            .w(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(resize_grip(
                "rail-resize",
                gpui::Axis::Horizontal,
                dragging,
                cx,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        this.update_rail_prefs(
                            |prefs| model::RailPrefs {
                                project_rail_width: None,
                                ..prefs.clone()
                            },
                            cx,
                        );
                        return;
                    }
                    this.rail_ui.drag_origin = (
                        crate::ui::scale::logical(event.position.x),
                        this.rail_width(),
                    );
                }),
            )
            .on_drag(RailResize, |drag, _, _, cx| cx.new(|_| drag.clone()))
    }

    /// Follows a row held over `list` (`ids` in shown order, the list's
    /// first row at `top`), sliding the rows it passes.
    pub(super) fn track_rail_reorder(
        &mut self,
        list: &str,
        ids: &[String],
        event: &DragMoveEvent<DraggedRailProject>,
        cx: &mut Context<Self>,
    ) {
        let dragged = event.drag(cx).clone();
        if dragged.list != list || ids.len() < 2 {
            return;
        }
        let y = crate::ui::scale::logical(event.event.position.y - event.bounds.origin.y);
        let to = ((y / ROW_PITCH).floor().max(0.0) as usize).min(ids.len() - 1);
        let next = RailReorder {
            list: list.to_string(),
            path: dragged.path,
            to,
        };
        if self.rail_ui.reorder.as_ref() == Some(&next) {
            return;
        }
        let before = preview_order(list, ids, self.rail_ui.reorder.as_ref());
        let after = preview_order(list, ids, Some(&next));
        let now = Instant::now();
        for (new_ix, id) in after.iter().enumerate() {
            let Some(old_ix) = before.iter().position(|b| b == id) else {
                continue;
            };
            if old_ix != new_ix && *id != next.path {
                self.rail_ui.slide_seq += 1;
                let offset = (old_ix as f32 - new_ix as f32) * ROW_PITCH;
                self.rail_ui
                    .slides
                    .insert(id.clone(), (offset, self.rail_ui.slide_seq, now));
            }
        }
        self.rail_ui
            .slides
            .retain(|_, (_, _, at)| at.elapsed() < REORDER_MOTION);
        self.rail_ui.reorder = Some(next);
        cx.notify();
    }

    /// MonoCode `onReorderPinned` / `onReorderProjects`: the list's new
    /// order takes its members' slots in the saved rail order.
    fn commit_rail_reorder(&mut self, reorder: &RailReorder, cx: &mut Context<Self>) {
        // MonoCode `reorderMonos`: the roster's own order.
        if reorder.list == super::bots::BOT_LIST {
            let (path, to) = (reorder.path.clone(), reorder.to);
            self.update_bots(
                move |roster| {
                    if let Some(from) = roster.iter().position(|m| m.id == path) {
                        let bot = roster.remove(from);
                        roster.insert(to.min(roster.len()), bot);
                    }
                },
                cx,
            );
            return;
        }
        self.reorder_rail_list(&reorder.list, &reorder.path, reorder.to, cx);
    }

    /// Puts `path` at `to` in rail list `list` (`pinned`, `projects`,
    /// `group:<id>`): the list's new order takes its members' slots in the
    /// saved rail order.
    fn reorder_rail_list(&mut self, list: &str, path: &str, to: usize, cx: &mut Context<Self>) {
        let order = self.rail_order();
        let sections = self.rail_sections_for(&order);
        let ids = match list {
            "pinned" => sections.pinned,
            "projects" => sections.ungrouped,
            other => other
                .strip_prefix("group:")
                .and_then(|id| sections.groups.into_iter().find(|(g, _)| g.id == id))
                .map(|(_, items)| items)
                .unwrap_or_default(),
        };
        let Some(from) = ids.iter().position(|id| id == path) else {
            return;
        };
        if from == to {
            return;
        }
        let next = reorder_subset(&order, &move_item(&ids, from, to));
        self.update_rail_prefs(
            |prefs| model::RailPrefs {
                project_rail_order: next.clone(),
                ..prefs.clone()
            },
            cx,
        );
    }

    /// MonoCode's project menu Move and `Project: Move Back/Forward`:
    /// `path` steps within the list it is drawn in.
    pub(crate) fn move_rail_project(&mut self, path: &str, step: RailMove, cx: &mut Context<Self>) {
        let order = self.rail_order();
        let sections = self.rail_sections_for(&order);
        let Some((list, rows)) = sections.list_of(path) else {
            return;
        };
        let Some(from) = rows
            .iter()
            .position(|p| crate::app::same_project_path(p, path))
        else {
            return;
        };
        if let Some(to) = step.target(from, rows.len()) {
            let path = rows[from].clone();
            self.reorder_rail_list(&list, &path, to, cx);
            cx.notify();
        }
    }

    /// Move Project Up / Down: the current project.
    pub(crate) fn move_current_project(&mut self, step: RailMove, cx: &mut Context<Self>) {
        if self.surface.is_some() || self.current_cwd.is_empty() {
            return;
        }
        let path = self.current_cwd.clone();
        self.move_rail_project(&path, step, cx);
    }

    /// A row in its slot; one passed by the held row slides from where it
    /// was (MonoCode `transform ${duration}ms ${--motion-ease-out}`).
    pub(super) fn slide_rail_row(&self, path: &str, row: AnyElement) -> AnyElement {
        let slide = self
            .rail_ui
            .slides
            .get(path)
            .filter(|(_, _, at)| at.elapsed() < REORDER_MOTION)
            .copied();
        let Some((offset, seq, _)) = slide else {
            return row;
        };
        div()
            .relative()
            .child(row)
            .with_animation(
                SharedString::from(format!("rail-slide-{path}-{seq}")),
                Animation::new(REORDER_MOTION).with_easing(cubic_bezier(0.22, 1.0, 0.36, 1.0)),
                move |el, delta| el.top(px(offset * (1.0 - delta))),
            )
            .into_any_element()
    }
}
