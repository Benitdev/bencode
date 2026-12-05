//! MonoCode `MonoOverview` in `MonoSidebar`: the Bot's work at a glance,
//! at the right of its chat. A 40px header of tabs (Board, Documents,
//! Habits, Changes: the open one names itself and its count, the others
//! are their icons), the Activity button apart from them since it follows
//! the chat, and Hide overview; its left edge resizes it (340 to 960px,
//! kept in `settings.json`).
//!
//! Documents lists the artifacts it wrote, oldest first; one opens over the
//! list (`ui/artifacts.rs`). Habits is `habits.rs`. Board (`board.rs`,
//! where MonoCode lists Sessions) holds its tasks by column and the other
//! sessions it started. Changes is
//! `changes.rs`; Activity is the transcript's own work rows
//! (`ui/transcript/bot_activity.rs`).

mod board;
mod changes;
mod habits;

use bencode_ui::buttons::{ButtonVariant, IconButton};
use bencode_ui::layout::resize_grip;
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::*,
};

use crate::app::BenCodeApp;
use crate::app::bot_overview::OverviewTab;
use crate::bots::{Bot, BotState};
use crate::ui::icons::ExtraIcon;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, PANEL_GAP, Text, Tone as _};

/// `border-stroke`.
const STROKE: f32 = 0.07;

/// MonoCode `TABS`, in its order, with Board for Sessions.
const TABS: [(OverviewTab, &str); 4] = [
    (OverviewTab::Board, "Board"),
    (OverviewTab::Documents, "Documents"),
    (OverviewTab::Habits, "Habits"),
    (OverviewTab::Changes, "Changes"),
];

fn tab_icon(tab: OverviewTab, color: Hsla) -> Icon {
    let icon = match tab {
        OverviewTab::Board => Icon::new(IconName::LayoutDashboard),
        OverviewTab::Documents => Icon::new(IconName::File),
        OverviewTab::Habits => Icon::new(IconName::Clock),
        OverviewTab::Changes => ExtraIcon::FileDiff.icon(),
        OverviewTab::Activity => Icon::new(IconName::List),
    };
    icon.size(IconSize::Sm).color(color)
}

/// MonoCode `EmptyState`: its icon over a line on how the tab fills,
/// centred in the room the list would take.
pub(super) fn empty_state(tab: OverviewTab, text: String, fg: Hsla) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h(px(200.0))
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .py_10()
        .child(tab_icon(tab, fg.ink(Ink::Secondary)))
        .child(
            div()
                .max_w(px(288.0))
                .text_center()
                .text_size(Text::Base.px())
                .line_height(px(18.0))
                .text_color(fg.ink(Ink::Secondary))
                .child(text),
        )
        .into_any_element()
}

impl BenCodeApp {
    /// MonoCode `MonoSidebar kind="details"`: `relative flex h-full shrink-0
    /// flex-col border-l border-stroke`, with its resize edge.
    pub(crate) fn render_bot_overview(
        &self,
        bot: &Bot,
        state: &BotState,
        shown: Option<(String, AnyElement)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let glass = self.glass(cx);
        let overview = &self.bots.overview;
        let resizing = overview.resizing.is_some();
        let edge = div()
            .id("bot-overview-resize")
            .group("bot-overview-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-PANEL_GAP))
            .w(px(PANEL_GAP))
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(resize_grip(
                "bot-overview-resize",
                gpui::Axis::Horizontal,
                resizing,
                cx,
            ))
            .tooltip(Tooltip::text("Resize overview"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        this.bots.overview.width = crate::app::bot_overview::DEFAULT_WIDTH;
                        this.save_settings(cx);
                    } else {
                        this.bots.overview.resizing = Some((
                            crate::ui::scale::logical(event.position.x),
                            this.bots.overview.width,
                        ));
                    }
                    cx.notify();
                }),
            );
        let habit_page = (overview.tab == OverviewTab::Habits)
            .then(|| self.render_habit_route(bot, cx))
            .flatten();
        let paged = shown.is_some() || overview.document.is_some() || habit_page.is_some();
        let body = if let Some((id, pane)) = shown {
            self.render_bot_launch_page(&id, pane, cx)
        } else if overview.document.is_some() {
            self.render_artifact_reader(cx)
        } else if let Some(page) = habit_page {
            page
        } else if overview.tab == OverviewTab::Changes {
            self.render_bot_changes(bot, cx)
        } else {
            let list = match overview.tab {
                OverviewTab::Board => self.render_bot_board(bot, cx),
                OverviewTab::Documents => self.render_bot_documents(bot, cx),
                OverviewTab::Habits => self.render_bot_habits(bot, cx),
                _ => self.render_bot_activity_tab(bot, state, cx),
            };
            let scroll = div()
                .id("bot-overview-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_2()
                .py_2()
                .child(list);
            crate::ui::scrollbar::Scrolled::new("bot-overview-scrollbar", scroll).into_any_element()
        };
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(overview.width))
            .h_full()
            .min_h_0()
            .child(
                glass
                    .card(div().flex().flex_col().flex_1().min_h_0(), cx)
                    .when(!paged, |el| el.child(self.render_bot_overview_header(cx)))
                    .child(body),
            )
            .child(edge)
            .into_any_element()
    }

    /// The counts on the tabs (MonoCode `counts`): `None` hides it.
    fn bot_overview_count(&self, tab: OverviewTab) -> Option<usize> {
        let bot = self.bot_in_view()?;
        let overview = &self.bots.overview;
        let count = match tab {
            // Its open tasks.
            OverviewTab::Board => overview
                .board
                .as_ref()?
                .iter()
                .filter(|t| t.done_at.is_none())
                .count(),
            OverviewTab::Documents => self.bot_documents(bot).len(),
            OverviewTab::Habits => overview.habits.as_ref()?.len(),
            OverviewTab::Changes => self.bot_changes_count(),
            OverviewTab::Activity => return None,
        };
        (count > 0).then_some(count)
    }

    /// MonoCode `MonoSidebarHeader` with `OverviewTabs`, the Activity button
    /// and Hide overview.
    fn render_bot_overview_header(&self, cx: &Context<Self>) -> impl IntoElement {
        let current = self.bots.overview.tab;
        let tabs = TABS.iter().map(|&(tab, label)| {
            let count = self.bot_overview_count(tab);
            let dot = tab == OverviewTab::Changes && tab != current && count.is_some();
            self.render_tab_button(tab, label, tab == current, count, dot, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.select_bot_overview_tab(tab, cx)))
                .into_any_element()
        });
        let activity = current == OverviewTab::Activity;
        div()
            .flex()
            .flex_none()
            .items_stretch()
            .h(px(40.0))
            .child(
                div().flex().flex_1().min_w_0().items_center().pl_4().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .ml(px(-8.0))
                        .children(tabs),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .px_3()
                    .children((current == OverviewTab::Habits).then(|| {
                        let full = self
                            .bots
                            .overview
                            .habits
                            .as_ref()
                            .is_none_or(|list| list.len() >= crate::bots::habits::HABITS_MAX);
                        IconButton::new("bot-overview-new-habit", IconName::Plus)
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip(if full && self.bots.overview.habits.is_some() {
                                format!("At most {} habits", crate::bots::habits::HABITS_MAX)
                            } else {
                                "New habit".to_string()
                            })
                            .disabled(full)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_new_habit(window, cx)),
                            )
                    }))
                    .child(
                        self.render_tab_button(
                            OverviewTab::Activity,
                            "Activity",
                            activity,
                            None,
                            false,
                            cx,
                        )
                        .tooltip(Tooltip::text(if activity {
                            "Hide activity"
                        } else {
                            "Show activity"
                        }))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_bot_activity(cx))),
                    )
                    .child(
                        IconButton::new("bot-overview-hide", IconName::PanelRight)
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip("Hide overview")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_bot_overview(cx))),
                    ),
            )
    }

    /// MonoCode `TabButton`: `h-6 rounded-md px-2 text-[12px]`, the icon
    /// alone until selected, then its name and its count on the accent.
    fn render_tab_button(
        &self,
        tab: OverviewTab,
        label: &'static str,
        selected: bool,
        count: Option<usize>,
        dot: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let accent = colors.accent;
        let ink = if selected { fg } else { fg.ink(Ink::Muted) };
        let group = SharedString::from(format!("bot-overview-tab-{label}"));
        div()
            .id(group.clone())
            .group(group.clone())
            .flex()
            .flex_none()
            .items_center()
            .h(px(24.0))
            .px_2()
            .rounded(px(6.0))
            .text_size(Text::Base.px())
            .cursor_pointer()
            .text_color(ink)
            .map(|el| {
                if selected {
                    el.bg(fg.fill(Fill::Selected))
                } else {
                    el.hover(move |s| s.bg(fg.fill(Fill::Hover)).text_color(fg.ink(Ink::Strong)))
                }
            })
            // Activity's caller names it by what a click does.
            .when(!selected && tab != OverviewTab::Activity, |el| {
                el.tooltip(Tooltip::text(label))
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(tab_icon(tab, ink).group_hover_color(group.clone(), fg.ink(Ink::Strong)))
                    .when(dot, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(-2.0))
                                .left(px(10.0))
                                .size(px(6.0))
                                .rounded_full()
                                .bg(accent),
                        )
                    }),
            )
            .when(selected, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .pl_1p5()
                        .child(label)
                        .children(count.map(|count| {
                            div()
                                .min_w(px(16.0))
                                .rounded(px(4.0))
                                .bg(accent)
                                .px_1()
                                .text_center()
                                .text_size(Text::Xs.px())
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(gpui::white())
                                .child(count.to_string())
                        })),
                )
            })
    }

    /// MonoCode `LaunchedSessionPage`: `PageHeader` with Back, the session's
    /// title, Open in workspace and Hide overview, over its pane.
    fn render_bot_launch_page(&self, id: &str, pane: AnyElement, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let title = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| crate::app::session_list::display_title(&s.title, &s.harness))
            .unwrap_or_default();
        let open_id = id.to_string();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(40.0))
            .pl_2()
            .pr_3()
            .border_b_1()
            .border_color(fg.opacity(STROKE))
            .child(
                IconButton::new("bot-launch-back", IconName::ChevronLeft)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip("Back")
                    .on_click(cx.listener(|this, _, _, cx| this.hide_bot_launch(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(Text::Md.px())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(title),
            )
            .child(
                IconButton::new("bot-launch-workspace", IconName::ExternalLink)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip("Open in workspace")
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_bot_launch(&open_id, cx)),
                    ),
            )
            .child(
                IconButton::new("bot-launch-hide", IconName::PanelRight)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip("Hide overview")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_bot_overview(cx))),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(div().flex_1().min_h_0().child(pane))
            .into_any_element()
    }

    /// MonoCode `monoSpawnedSessions` over the Bot's chat.
    pub(super) fn bot_launches(&self, bot: &Bot) -> Vec<crate::app::bot_sessions::SpawnedSession> {
        self.visible_chat_for(bot)
            .or(bot.session_id.as_deref())
            .and_then(|id| self.sessions.iter().find(|s| s.id == id))
            .map(|session| crate::app::bot_sessions::chat_launches(&session.blocks))
            .unwrap_or_default()
    }

    /// MonoCode `documents`: the artifacts the Bot's chat holds cards for,
    /// oldest first.
    fn bot_documents(&self, bot: &Bot) -> Vec<crate::app_cli::artifacts::ArtifactCard> {
        self.visible_chat_for(bot)
            .or(bot.session_id.as_deref())
            .and_then(|id| self.sessions.iter().find(|s| s.id == id))
            .map(|session| crate::app_cli::artifacts::chat_cards(&session.blocks))
            .unwrap_or_default()
    }

    /// Documents: what the Bot wrote (MonoCode `DocumentRow`, laid out
    /// like a habit); one opens in the reader.
    fn render_bot_documents(&self, bot: &Bot, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let documents = self.bot_documents(bot);
        if documents.is_empty() {
            return empty_state(
                OverviewTab::Documents,
                format!(
                    "Ask {} to write something up, like a plan or a summary, and it shows up here.",
                    bot.display_name()
                ),
                fg,
            );
        }
        div()
            .children(documents.into_iter().map(|card| {
                let id = card.id.clone();
                let line = card
                    .summary
                    .clone()
                    .unwrap_or_else(|| card.kind.label().to_string());
                crate::ui::rows::ListRow::new(format!("bot-document-{id}"), card.title.clone())
                    .tile(
                        crate::ui::artifacts::artifact_icon(card.kind)
                            .size(IconSize::Sm)
                            .color(fg.ink(Ink::Secondary)),
                    )
                    .line(line)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_artifact(&id, cx)))
            }))
            .into_any_element()
    }

    /// Activity: the picked turn's steps, or how to pick one.
    fn render_bot_activity_tab(
        &self,
        bot: &Bot,
        _state: &BotState,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let picked = self
            .bots
            .overview
            .activity
            .as_ref()
            .filter(|picked| self.visible_chat_for(bot) == Some(picked.session_id.as_str()));
        picked
            .and_then(|picked| self.render_bot_activity(&picked.session_id, &picked.turn_id, cx))
            .unwrap_or_else(|| {
                empty_state(
                    OverviewTab::Activity,
                    format!(
                        "Select the activity on one of {}'s messages to see each step it took.",
                        bot.display_name()
                    ),
                    fg,
                )
            })
    }
}
