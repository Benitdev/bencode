//! MonoCode `SubagentStack`, `SubagentRow`, `SubagentPanel` and
//! `SubagentMascot` (`AgentTranscript.tsx`): a delegated run as a figure,
//! its name and how far it got; opened, the trail it left, drawn with the
//! same rows as the main agent's work, then what it reported.

use std::sync::Arc;

use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::*,
};

use super::activity::Trail;
use super::blocks::markdown;
use super::markdown::Tone;
use super::turns::{self, ToolState};
use crate::app::BenCodeApp;
use crate::app::subagents;
use crate::bots::figure::Figure;
use crate::db::Block;
use crate::ui::rail::widgets::figure_icon;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};
use crate::ui::transcript::selection::OwnsPress;

pub(super) fn subagent_report(block: &Block) -> Option<String> {
    let state = turns::tool_state(block);
    (state != ToolState::Pending)
        .then(|| turns::tool_detail(block))
        .flatten()
        .filter(|report| {
            subagents::last_message_text(block).is_none_or(|last| last.trim() != report.trim())
        })
        .map(str::to_string)
}

pub(super) fn subagent_expandable(block: &Block) -> bool {
    subagents::has_steps(block) || subagent_report(block).is_some()
}

pub(super) fn subagent_is_open(
    block: &Block,
    subagent_open: &std::collections::HashMap<String, bool>,
) -> bool {
    let failed = turns::tool_state(block) == ToolState::Failed;
    let open = subagent_open.get(&block.id).copied().unwrap_or(failed);
    open && subagent_expandable(block)
}

impl BenCodeApp {
    /// The runs a live turn keeps in place, one row each.
    pub(super) fn render_subagent_stack(
        &self,
        trail: Trail<'_>,
        group: &[usize],
        live: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .min_w_0()
            .children(
                group
                    .iter()
                    .map(|&ix| self.render_subagent_row(trail, ix, live, cx)),
            )
            .into_any_element()
    }

    /// Header-only row for virtualized transcript lists (children are emitted as
    /// `Row::SubagentPhase`, `Row::SubagentStep`, and `Row::SubagentReport`).
    pub(super) fn render_subagent_header_row(
        &self,
        trail: Trail<'_>,
        ix: usize,
        live: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_subagent_header_parts(trail, ix, live, cx).0
    }

    fn render_subagent_header_parts(
        &self,
        trail: Trail<'_>,
        ix: usize,
        live: bool,
        cx: &Context<Self>,
    ) -> (AnyElement, bool, bool, bool, Option<String>) {
        let block = &trail.blocks[ix];
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let state = turns::tool_state(block);
        let failed = state == ToolState::Failed;
        let active = live && state == ToolState::Pending;
        let name = subagents::name(block);
        let model = subagents::model(block)
            .map(|id| crate::harness::catalog::native_label(trail.harness, id));
        let status = subagents::status_line_for_block(block, failed);
        let report = subagent_report(block);
        let has_steps = subagents::has_steps(block);
        let key = block.id.clone();
        let open = self
            .transcript_ui
            .subagent_open
            .get(&key)
            .copied()
            .unwrap_or(failed);
        let expandable = has_steps || report.is_some();
        let open = open && expandable;

        let ink = if failed {
            colors.danger
        } else if state == ToolState::Pending {
            fg.ink(Ink::Body)
        } else {
            fg.ink(Ink::Muted)
        };
        // The slot keeps the rows' 14px icon width; the sprite sits a size
        // smaller so it weighs the same as the line icons around it.
        let figure = div()
            .flex()
            .flex_none()
            .size(px(14.0))
            .items_center()
            .justify_center()
            .child(figure_icon(Figure::seeded(&name), ink, active, 12.0, cx));
        let group = SharedString::from(format!("subagent-{key}"));
        let title = if active {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(Text::Lg.px())
                .child(crate::ui::shimmer::shimmer_text(name, cx))
        } else {
            let name_color = if failed {
                colors.danger
            } else {
                fg.opacity(0.75)
            };
            let hover = if failed { colors.danger } else { fg };
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(Text::Lg.px())
                .text_color(name_color)
                .group_hover(group.clone(), move |s| s.text_color(hover))
                .child(name)
        };
        let meta = (model.is_some() || !status.is_empty()).then(|| {
            div()
                .flex()
                .flex_none()
                .max_w(gpui::relative(0.55))
                .min_w_0()
                .items_center()
                .gap_2()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Muted))
                .when_some(model, |el, model| {
                    el.child(div().min_w_0().truncate().child(model))
                })
                .when(!status.is_empty(), |el| {
                    el.child(div().flex_none().child(status))
                })
        });
        let chevron = Icon::new(if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(IconSize::Xs)
        .color(fg.ink(Ink::Faint));
        let hover_bg = fg.fill(Fill::Selected);
        let header = div()
            .id(SharedString::from(format!("subagent-row-{key}")))
            .group(group)
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .mx(px(-6.0))
            .px(px(6.0))
            .py_1()
            .rounded(px(6.0))
            .when(open, |el| el.bg(hover_bg))
            .child(figure)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    // Centred like the figure and chevron: on the name's
                    // baseline the smaller line sat low beside them.
                    .items_center()
                    .gap_2()
                    .child(title)
                    .children(meta),
            )
            // Held room, so the chevron arriving moves nothing.
            .child(
                div()
                    .flex()
                    .flex_none()
                    .size(px(14.0))
                    .items_center()
                    .justify_center()
                    .when(expandable, |el| el.child(chevron)),
            )
            .when(expandable, |el| {
                let key = key.clone();
                el.aria_expanded(open)
                    .cursor_pointer()
                    .owns_press()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.transcript_ui.subagent_open.insert(key.clone(), !open);
                        this.transcript_ui.reflow += 1;
                        this.redraw_regions(
                            &[
                                crate::ui::region::Region::Chat,
                                crate::ui::region::Region::Bot,
                            ],
                            cx,
                        );
                    }))
            })
            .into_any_element();
        (header, open, active, failed, report)
    }

    /// One run (inline fallback for Bot activity drawer). A run that died opens
    /// itself, so the reason is not buried behind a face like every other
    /// finished one; a click takes over from there.
    pub(super) fn render_subagent_row(
        &self,
        trail: Trail<'_>,
        ix: usize,
        live: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let block = &trail.blocks[ix];
        let (header, open, active, failed, report) =
            self.render_subagent_header_parts(trail, ix, live, cx);
        let body = open.then(|| {
            // The run's trail as transcript blocks, grouped the way the main
            // agent's own work is.
            let step_blocks: Vec<Arc<Block>> = subagents::steps(block)
                .iter()
                .map(|step| Arc::new(subagents::step_block(step)))
                .collect();
            let step_trail = Trail {
                blocks: &step_blocks,
                select_as: Some(trail.select_as.unwrap_or(ix)),
                virtualized: false,
                ..trail
            };
            let all: Vec<usize> = (0..step_blocks.len()).collect();
            div()
                .min_w_0()
                .pb_1()
                .when(!all.is_empty(), |el| {
                    el.child(self.render_phase_list(step_trail, &all, !active, cx))
                })
                .when_some(report, |el, report| {
                    el.child(
                        self.render_subagent_report_body(trail, ix, &block.id, &report, failed, cx),
                    )
                })
        });
        gpui::component::collapsible::Collapsible::new()
            .open(open)
            .min_w_0()
            .child(header)
            .when_some(body, |el, body| el.content(body))
            .into_any_element()
    }

    pub(super) fn render_subagent_report_body(
        &self,
        trail: Trail<'_>,
        ix: usize,
        key: &str,
        report: &str,
        failed: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let mono_font = cx.theme().mono_family.clone();
        let danger = colors.danger;
        let body = if failed {
            div()
                .font_family(mono_font)
                .text_size(Text::Base.px())
                .line_height(px(20.0))
                .text_color(danger.opacity(0.8))
                .child(report.to_string())
                .into_any_element()
        } else {
            markdown(
                SharedString::from(format!("subagent-report-{key}")),
                report,
                None,
                Tone::Fold,
                self.seg_ctx(trail.session_id, trail.select_as.unwrap_or(ix), false, cx)
                    .with_seq_base(super::selection::SUBAGENT_REPORT_SEQ_BASE),
                cx,
            )
        };
        div().py_1().child(body).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_subagent_phase_row(
        &self,
        trail: Trail<'_>,
        step_blocks: &[Arc<Block>],
        phases: &[turns::Phase],
        ix: usize,
        phase_ix: usize,
        active: bool,
        open: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(phase) = phases.get(phase_ix) else {
            return div().into_any_element();
        };
        let step_trail = Trail {
            blocks: step_blocks,
            select_as: Some(trail.select_as.unwrap_or(ix)),
            virtualized: false,
            ..trail
        };
        self.render_phase_header(step_trail, phase, active, open, cx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_subagent_step_row(
        &self,
        trail: Trail<'_>,
        step_blocks: &[Arc<Block>],
        phases: &[turns::Phase],
        ix: usize,
        phase_ix: usize,
        step_ix: usize,
        lone: bool,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(phase) = phases.get(phase_ix) else {
            return div().into_any_element();
        };
        let Some(&phase_step) = phase.steps.get(step_ix) else {
            return div().into_any_element();
        };
        let step_trail = Trail {
            blocks: step_blocks,
            select_as: Some(trail.select_as.unwrap_or(ix)),
            virtualized: false,
            ..trail
        };
        if lone {
            let icon = super::activity::phase_icon_for(phase.kind)
                .filter(|_| !turns::is_subagent(&step_blocks[phase_step.block]));
            self.render_step(step_trail, phase_step, active, icon, cx)
        } else {
            let step = self.render_step(step_trail, phase_step, active, None, cx);
            let more = step_ix + 1 < phase.steps.len();
            super::activity::on_rail(step, turns::Rail::branch(more), px(0.0), cx)
                .into_any_element()
        }
    }
}
