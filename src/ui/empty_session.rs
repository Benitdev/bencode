//! MonoCode `EmptySession`, dressed up: the harness' mark in a soft halo,
//! a greeting for the time of day, the question over the centred composer,
//! and starter prompts.
//! The sky above the greeting uses the shared mark clock.

use std::time::Duration;

use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, BoxShadow, Context, FontWeight, Hsla, IntoElement,
    ParentElement, SharedString, Styled, div, linear_color_stop, linear_gradient, point,
};

use crate::app::BenCodeApp;
use crate::db::SessionRow;
use crate::ui::composer::DockProbe;
use crate::ui::harness_sky::{self, Placement};
use crate::ui::provider_icon::HarnessIcon;
use crate::ui::scale::px;
use crate::ui::theme::harness_color;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// How long the entrance takes; each part starts a little after the one
/// above it.
const ENTRANCE: Duration = Duration::from_millis(380);
const STAGGER: f32 = 0.10;
/// How far below its place each part starts.
const RISE: f32 = 6.0;
const EMPTY_COMPOSER_WIDTH: f32 = 760.0;

/// A starter prompt under the composer.
struct Starter {
    id: &'static str,
    icon: IconName,
    label: &'static str,
    prompt: &'static str,
}

const STARTERS: &[Starter] = &[
    Starter {
        id: "tour",
        icon: IconName::Compass,
        label: "Explain this codebase",
        prompt: "Give me a tour of this codebase: what it does, how it is laid out, and where \
                 to start reading.",
    },
    Starter {
        id: "bug",
        icon: IconName::Bug,
        label: "Find a bug",
        prompt: "Look for a real bug in this project, explain what goes wrong and why, then \
                 fix it.",
    },
    Starter {
        id: "tests",
        icon: IconName::ListChecks,
        label: "Write tests",
        prompt: "Find the code here with the weakest test coverage and add focused tests \
                 for it.",
    },
];

const REVIEW: Starter = Starter {
    id: "review",
    icon: IconName::GitPullRequest,
    label: "Review my changes",
    prompt: "Review my uncommitted changes: point out bugs, risky edits and anything left \
             unfinished.",
};

/// "Good morning" and so on, for the local hour.
fn greeting(hour: i8) -> &'static str {
    match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        18..=22 => "Good evening",
        _ => "Burning the midnight oil",
    }
}

/// Where an entrance part is at `delta` of the whole entrance: its own
/// progress, eased, starting `step` staggers in.
fn part_progress(delta: f32, step: usize) -> f32 {
    let start = STAGGER * step as f32;
    let t = ((delta - start) / (1.0 - STAGGER * 3.0)).clamp(0.0, 1.0);
    // `ease-out-quart`-like: quick, then settles.
    1.0 - (1.0 - t).powi(4)
}

impl BenCodeApp {
    /// The last tab closed, or a project with no threads yet. Use the
    /// installed commands so clicks and keyboard shortcuts do the same work.
    pub(super) fn render_workspace_start(&self, cx: &Context<Self>) -> impl IntoElement {
        use crate::app::commands as cmd;
        use bencode_ui::typography::KbdCombo;

        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let accent = colors.accent;
        let project = std::path::Path::new(&self.current_cwd)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| *name != "~")
            .unwrap_or("BenCode")
            .to_string();
        let action = |name: &'static str, icon, command: Box<dyn gpui::Action>| {
            let keys = cx
                .key_bindings()
                .borrow()
                .bindings_for_action(command.as_ref())
                .rev()
                .find_map(|binding| {
                    cmd::chord_for(std::slice::from_ref(binding), command.as_ref(), None)
                });
            let primary = command.partial_eq(&cmd::NewThread);
            div()
                .id(name)
                .w_full()
                .flex()
                .items_center()
                .gap_3()
                .h(px(42.0))
                .px_3()
                .rounded(px(10.0))
                .cursor_pointer()
                .text_size(Text::Md.px())
                .text_color(fg.ink(Ink::Body))
                .hover(move |s| {
                    let fill = if primary {
                        accent.opacity(0.22)
                    } else {
                        fg.fill(Fill::Hover)
                    };
                    s.bg(fill).text_color(fg)
                })
                .when(primary, |el| {
                    el.mb_1()
                        .font_weight(FontWeight::MEDIUM)
                        .bg(accent.fill(Fill::Bold))
                        .text_color(fg)
                })
                .active(move |s| s.bg(accent.opacity(0.26)))
                .on_click(move |_, window, cx| window.dispatch_action(command.boxed_clone(), cx))
                .child(Icon::new(icon).size(IconSize::Sm).color(if primary {
                    accent
                } else {
                    fg.ink(Ink::Secondary)
                }))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when_some(keys, |el, keys| el.child(KbdCombo::new(&keys)))
        };
        let start = div()
            .flex_none()
            .w_full()
            .max_w(px(372.0))
            .my_auto()
            .mx_auto()
            .p_5()
            .child(
                gpui::component::v_flex()
                    .items_center()
                    .gap_3()
                    .mb_5()
                    .child(crate::ui::rail::app_icon(52.0))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(Text::Title.px())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(project),
                    ),
            )
            .child(action(
                "New Thread",
                IconName::SquarePen,
                Box::new(cmd::NewThread),
            ))
            .child(action("Search", IconName::Search, Box::new(cmd::Search)))
            .child(action(
                "Go to File",
                IconName::File,
                Box::new(cmd::GoToFile),
            ))
            .child(action(
                "Command Palette",
                IconName::Terminal,
                Box::new(cmd::CommandPalette),
            ));
        div()
            .id("workspace-start")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .child(crate::ui::motion::dialog(
                start,
                "workspace-start-enter",
                cx,
            ))
    }

    /// The centred composer of a thread with no message yet. A pane without
    /// focus shows it too, with its thread's draft in place of the prompt.
    pub(crate) fn render_empty_session(
        &self,
        session: &SessionRow,
        focused: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let dark = cx.theme().is_dark();
        let still = crate::ui::spinner::still(cx);
        // Match the composer even while startup restores the focused tab
        // and the global default still belongs to another harness.
        let model = if session.model.is_empty() {
            &self.selected_model
        } else {
            &session.model
        };
        let tint = harness_color(model, colors);

        let bot = self.bot_workspace_name(&session.cwd);
        let project = bot
            .as_deref()
            .or_else(|| std::path::Path::new(&session.cwd).file_name()?.to_str())
            .filter(|n| !n.is_empty() && *n != "~");
        let hour = jiff::Zoned::now().hour();
        let sid = session.id.clone();
        // Each part rises in after the one above it; reduced motion shows
        // them in place.
        let enter = move |el: gpui::Div, step: usize, cx_key: &str| -> AnyElement {
            if still {
                return el.into_any_element();
            }
            el.with_animation(
                SharedString::from(format!("empty-enter-{cx_key}-{sid}")),
                Animation::new(ENTRANCE),
                move |el, delta| {
                    let t = part_progress(delta, step);
                    el.opacity(t).top(px(RISE * (1.0 - t)))
                },
            )
            .into_any_element()
        };

        // The harness' mark on a tinted disc, lit from behind.
        let mark = div().relative().flex().justify_center().child(
            div()
                .size(px(44.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(tint.opacity(if dark { 0.28 } else { 0.22 }))
                .bg(colors
                    .bg
                    .blend(tint.opacity(if dark { 0.14 } else { 0.08 })))
                .shadow(vec![
                    glow(tint.opacity(if dark { 0.38 } else { 0.22 }), 36.0, 4.0),
                    glow(tint.opacity(if dark { 0.16 } else { 0.10 }), 96.0, 16.0),
                ])
                .child(HarnessIcon::new(model.clone()).size(px(22.0))),
        );

        let hello = div()
            .relative()
            .mt(px(18.0))
            .text_center()
            .text_size(Text::Lg.px())
            .text_color(colors.fg.ink(Ink::Muted))
            .child(greeting(hour));

        // One run of text, the project's name in its tint: a narrow pane
        // wraps it instead of cutting both ends off.
        let headline = div()
            .relative()
            .mt(px(4.0))
            .px(px(16.0))
            .text_center()
            .text_size(Text::Display.px())
            .line_height(px(34.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.fg)
            .child(match project {
                Some(name) => {
                    let lead = "What should we work on in\u{a0}";
                    let tinted = gpui::HighlightStyle {
                        color: Some(tint),
                        ..Default::default()
                    };
                    gpui::StyledText::new(format!("{lead}{name}?"))
                        .with_highlights([(lead.len()..lead.len() + name.len(), tinted)])
                }
                None => gpui::StyledText::new("What should we work on?"),
            });

        let composer = div().relative().mt(px(24.0)).w_full().child(
            div()
                .relative()
                .w_full()
                .max_w(px(EMPTY_COMPOSER_WIDTH))
                .mx_auto()
                .child(self.render_composer_view(Some(session), focused, true, cx))
                .when(focused, |el| {
                    el.child(self.dock_probe_canvas(DockProbe::Composer))
                }),
        );

        let starters = self.render_starters(session, focused, cx);

        // Equal flexible spacers keep the composer centered. The sky uses
        // only the space left over above it, even as the input grows.
        let spacer = || div().relative().flex_1().min_h(px(32.));
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.render_empty_aurora(tint, dark))
            .child(
                div()
                    .id(SharedString::from(format!("empty-session-{}", session.id)))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(spacer().children(harness_sky::scene(
                        model,
                        &session.harness,
                        Placement::Greeting,
                        cx,
                    )))
                    .child(
                        div()
                            .flex_shrink_0()
                            .py(px(16.))
                            .child(enter(mark, 0, "mark"))
                            .child(enter(
                                div().relative().child(hello).child(headline),
                                1,
                                "title",
                            ))
                            .child(enter(composer, 2, "composer"))
                            .child(enter(starters, 3, "starters")),
                    )
                    .child(spacer()),
            )
            .when(focused, |el| {
                el.child(self.dock_probe_canvas(DockProbe::Pane))
            })
            .into_any_element()
    }

    /// A wash of the harness' colour from the top of the pane, fading out
    /// before the composer.
    fn render_empty_aurora(&self, tint: Hsla, dark: bool) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(gpui::relative(0.6))
            .rounded_t(px(crate::ui::tokens::PANEL_RADIUS - 1.0))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(tint.opacity(if dark { 0.07 } else { 0.05 }), 0.0),
                linear_color_stop(tint.opacity(0.0), 1.0),
            ))
    }

    /// Starter prompts: a click puts one in the prompt. Hidden (keeping
    /// their room, so nothing moves) once something is typed.
    fn render_starters(
        &self,
        session: &SessionRow,
        focused: bool,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let colors = &cx.theme().colors;
        let typed = if focused {
            !self.prompt_input.read(cx).text().is_empty()
        } else {
            self.thread(&session.id)
                .and_then(|t| t.draft.as_ref())
                .is_some_and(|d| !d.is_empty())
        };
        let changed =
            self.workspace(cx).cwd == session.cwd && !self.workspace(cx).changes.is_empty();
        let hover_bg = colors.fg.fill(Fill::Hover);
        let chips = changed
            .then_some(&REVIEW)
            .into_iter()
            .chain(STARTERS.iter())
            .map(|starter| {
                let prompt = starter.prompt;
                let sid = session.id.clone();
                div()
                    .id(SharedString::from(format!("starter-{}", starter.id)))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(9.0))
                    .bg(colors.fg.fill(Fill::Faint))
                    .border_1()
                    .border_color(colors.fg.fill(Fill::Line))
                    .text_size(Text::Base.px())
                    .text_color(colors.fg.ink(Ink::Body))
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(hover_bg)
                            .border_color(colors.accent.opacity(0.36))
                            .text_color(colors.fg)
                    })
                    .active(move |s| s.bg(colors.accent.fill(Fill::Bold)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // The prompt belongs to the focused pane: this one
                        // takes it first.
                        this.focus_pane(sid.clone(), cx);
                        this.set_prompt(prompt.to_string(), prompt.len(), cx);
                        let handle = gpui::Focusable::focus_handle(this.prompt_input.read(cx), cx);
                        window.focus(&handle, cx);
                        cx.notify();
                    }))
                    .child(
                        Icon::new(starter.icon)
                            .size(IconSize::Xs)
                            .color(colors.fg.ink(Ink::Muted)),
                    )
                    .child(starter.label)
            });
        div()
            .relative()
            .mt(px(12.0))
            .px(px(16.0))
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_2()
            .when(typed, |el| el.invisible())
            .children(chips)
    }
}

/// A soft glow: a shadow with no offset.
fn glow(color: Hsla, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeting_follows_the_clock() {
        assert_eq!(greeting(7), "Good morning");
        assert_eq!(greeting(13), "Good afternoon");
        assert_eq!(greeting(20), "Good evening");
        assert_eq!(greeting(2), "Burning the midnight oil");
    }

    #[test]
    fn parts_enter_in_turn_and_all_arrive() {
        assert_eq!(part_progress(0.0, 0), 0.0);
        assert!(part_progress(0.2, 0) > part_progress(0.2, 2));
        assert_eq!(part_progress(0.1, 3), 0.0);
        for step in 0..4 {
            assert!((part_progress(1.0, step) - 1.0).abs() < 1e-4, "step {step}");
        }
    }
}
