//! The title bar over a Bot's view (MonoCode `TitleBar.tsx` with `mono`:
//! `MonoTitle` and its trailing controls): its figure, moving with its
//! mood, its name, a breadcrumb switcher for the Bot's chats (Home chat and
//! per-item chats) with its external link beside it, and the status in words
//! (in the accent while it needs you, a "!" over its figure then; a failed
//! last turn, or the habit it sleeps until), then the browser toggle
//! (BenCode's own: shows the browser beside the Bot's chat), the Overview
//! pill and the gear, "{name} settings", which opens its settings dialog.
//!
//! MonoCode's header has no floating-chat button; BenCode opens the float
//! from the Bot's rail menu, as MonoCode does.

use std::time::Duration;

use bencode_ui::buttons::{ButtonVariant, IconButton};
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    Anchor, Animation, AnimationExt as _, AnyElement, Context, Focusable, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, anchored, deferred, div, ease_out_quint, point, prelude::*,
};

use crate::app::BenCodeApp;
use crate::bots::{Bot, BotState, BotStatus};
use crate::db::{LinkedWorkItem, WorkItemKind};
use crate::ui::composer::menus::{focus_later, popover_anchor, popover_surface};
use crate::ui::figure::figure_view;
use crate::ui::region::Region;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, InteractiveSurface as _, Text, Tone as _};
use crate::ui::window_drag::claim_press;

/// Fixed width of the Bot chat switcher popover, matching BenCode's other
/// frosted titlebar/composer popovers without stretching across the window.
const CHAT_PICKER_WIDTH: f32 = 360.0;
const CHAT_PICKER_MAX_HEIGHT: f32 = 360.0;
/// Cap on the breadcrumb pill so long PR/issue titles truncate cleanly.
const BREADCRUMB_MAX_WIDTH: f32 = 280.0;
/// Show the filter input once a Bot accumulates enough item chats to search.
const CHAT_SEARCH_THRESHOLD: usize = 6;
/// Same open timing as `explorer_menu::render_menu` (`--popover-lift: -8px`).
const POPOVER_OPEN_DURATION: Duration = Duration::from_millis(170);

#[derive(Clone, Debug, PartialEq, Eq)]
enum BotChatEntryKind {
    Home,
    Item {
        session_id: String,
        icon: IconName,
        meta: String,
        url: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BotChatEntry {
    kind: BotChatEntryKind,
    title: String,
    unread: usize,
    selected: bool,
}

fn work_item_icon(link: &LinkedWorkItem) -> IconName {
    match link.kind {
        WorkItemKind::Pr => IconName::GitPullRequest,
        WorkItemKind::Issue => IconName::CircleDot,
    }
}

fn work_item_meta(link: &LinkedWorkItem) -> String {
    if link.is_jira() {
        format!("{} · Jira", link.identifier())
    } else if link.is_backlog() {
        format!("{} · Backlog", link.identifier())
    } else if link.host().is_some() {
        link.identifier()
    } else {
        format!("{}{}", link.repo, link.identifier())
    }
}

fn trigger_item_label(link: &LinkedWorkItem, title: Option<&str>) -> String {
    let id = link.identifier();
    match title.map(str::trim).filter(|t| !t.is_empty() && *t != id) {
        Some(title) => format!("{id} · {title}"),
        None => id,
    }
}

fn entry_matches(entry: &BotChatEntry, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let title = entry.title.to_lowercase();
    let meta = match &entry.kind {
        BotChatEntryKind::Home => String::new(),
        BotChatEntryKind::Item { meta, .. } => meta.to_lowercase(),
    };
    query.split_whitespace().all(|token| {
        let token = token.to_lowercase();
        title.contains(&token) || meta.contains(&token)
    })
}

fn step_active(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match current {
        None if delta >= 0 => 0,
        None => len - 1,
        Some(ix) => (ix as isize + delta).rem_euclid(len as isize) as usize,
    })
}

/// Maps an entry index to its child index inside `bot-chat-picker-list`,
/// accounting for the separator and `"Work items"` header before item rows.
fn list_child_index(entry_ix: usize, has_home: bool) -> usize {
    if has_home {
        if entry_ix == 0 { 0 } else { entry_ix + 2 }
    } else {
        entry_ix + 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatRow {
    Home,
    Divider,
    Heading,
    Item(usize),
}

impl ChatRow {
    fn height(self) -> f32 {
        match self {
            Self::Home => 34.,
            Self::Divider => 9.,
            Self::Heading => 24.,
            Self::Item(_) => 50.,
        }
    }
}

fn chat_rows(count: usize, has_home: bool) -> Vec<ChatRow> {
    let mut rows = Vec::with_capacity(count + 2);
    if has_home {
        rows.push(ChatRow::Home);
    }
    if count > usize::from(has_home) {
        if has_home {
            rows.push(ChatRow::Divider);
        }
        rows.push(ChatRow::Heading);
        rows.extend((usize::from(has_home)..count).map(ChatRow::Item));
    }
    rows
}

fn unread_badge(count: usize, accent: Hsla) -> impl IntoElement {
    div()
        .flex_none()
        .h(px(18.0))
        .min_w(px(18.0))
        .px(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(accent.opacity(0.18))
        .text_size(Text::Xs.px())
        .font_weight(FontWeight::MEDIUM)
        .text_color(accent)
        .child(count.to_string())
}

impl BenCodeApp {
    pub(crate) fn bot_chat_picker_open(&self) -> bool {
        self.bot_covers() && self.bots.item_chats.picker.open
    }

    fn bot_chat_picker_searchable(&self, bot_id: &str) -> bool {
        self.bot_item_chats(bot_id).len() >= CHAT_SEARCH_THRESHOLD
    }

    /// Active item-chat session id when viewing a non-home chat of `bot`.
    fn selected_bot_item_session<'a>(&'a self, bot: &Bot) -> Option<&'a str> {
        self.bot_view_session()
            .filter(|id| Some(*id) != bot.session_id.as_deref())
    }

    /// Unread reply count across all chats of `bot` other than the active one,
    /// without allocating entry rows on every titlebar frame.
    fn bot_other_unread_chats(&self, bot: &Bot) -> usize {
        let selected_item = self.selected_bot_item_session(bot);
        let home_unread = if selected_item.is_some() {
            bot.session_id
                .as_deref()
                .and_then(|id| self.bots.unread.get(id))
                .copied()
                .unwrap_or(0)
        } else {
            0
        };
        let item_unread: usize = self
            .bot_item_chats(&bot.id)
            .iter()
            .filter(|chat| selected_item != Some(chat.id.as_str()))
            .filter_map(|chat| self.bots.unread.get(&chat.id))
            .copied()
            .sum();
        home_unread + item_unread
    }

    fn bot_chat_entries(&self, bot: &Bot, query: &str) -> Vec<BotChatEntry> {
        let selected_session = self.selected_bot_item_session(bot);
        let home_unread = bot
            .session_id
            .as_deref()
            .and_then(|id| self.bots.unread.get(id))
            .copied()
            .unwrap_or(0);
        let mut entries = vec![BotChatEntry {
            kind: BotChatEntryKind::Home,
            title: "Home chat".to_string(),
            unread: home_unread,
            selected: selected_session.is_none(),
        }];
        let mut saw_selected = selected_session.is_none();
        for chat in self.bot_item_chats(&bot.id) {
            let selected = selected_session == Some(chat.id.as_str());
            saw_selected |= selected;
            let title = chat.title.trim();
            let title = if title.is_empty() {
                chat.link.identifier()
            } else {
                title.to_string()
            };
            entries.push(BotChatEntry {
                kind: BotChatEntryKind::Item {
                    session_id: chat.id.clone(),
                    icon: work_item_icon(&chat.link),
                    meta: work_item_meta(&chat.link),
                    url: chat.link.url.clone(),
                },
                title,
                unread: self.bots.unread.get(&chat.id).copied().unwrap_or(0),
                selected,
            });
        }
        // Include a freshly opened item chat even before `load_bot_item_chats` finishes.
        if !saw_selected && let (Some(id), Some(link)) = (selected_session, self.visible_bot_item())
        {
            let title = self
                .sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.title.trim())
                .filter(|t| !t.is_empty())
                .map_or_else(|| link.identifier(), str::to_string);
            entries.insert(
                1,
                BotChatEntry {
                    kind: BotChatEntryKind::Item {
                        session_id: id.to_string(),
                        icon: work_item_icon(link),
                        meta: work_item_meta(link),
                        url: link.url.clone(),
                    },
                    title,
                    unread: self.bots.unread.get(id).copied().unwrap_or(0),
                    selected: true,
                },
            );
        }
        entries
            .into_iter()
            .filter(|entry| entry_matches(entry, query))
            .collect()
    }

    fn bot_chat_picker_query(&self, cx: &Context<Self>) -> String {
        let Some(bot) = self.bot_in_view() else {
            return String::new();
        };
        if !self.bot_chat_picker_searchable(&bot.id) {
            return String::new();
        }
        self.bots
            .item_chats
            .picker
            .search_input
            .read(cx)
            .text()
            .to_string()
    }

    fn toggle_bot_chat_picker(&mut self, cx: &mut Context<Self>) {
        let open = !self.bots.item_chats.picker.open;
        self.close_composer_popovers(cx);
        if !open {
            self.refocus_prompt(cx);
            return;
        }
        let Some(bot) = self.bot_in_view() else {
            return;
        };
        let searchable = self.bot_chat_picker_searchable(&bot.id);
        let search = self.bots.item_chats.picker.search_input.clone();
        search.update(cx, |input, cx| input.set_text("", cx));
        self.bots.item_chats.picker.open = true;
        self.bots.item_chats.picker.active = None;
        self.bots
            .item_chats
            .picker
            .scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        if searchable {
            focus_later(search.read(cx).focus_handle(cx), cx);
        } else {
            self.focus_composer_menu(cx);
        }
        // Full notify so `context_menu_open` hides any embedded browser over
        // the popover and `Region::Titlebar` redraws.
        cx.notify();
    }

    fn close_bot_chat_picker(&mut self, refocus: bool, cx: &mut Context<Self>) -> bool {
        if !self.bots.item_chats.close_picker() {
            return false;
        }
        if refocus {
            self.refocus_prompt(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn on_bot_chat_query_changed(&mut self, cx: &mut Context<Self>) {
        if !self.bots.item_chats.picker.open {
            return;
        }
        let query = self.bot_chat_picker_query(cx);
        self.bots.item_chats.picker.active = (!query.trim().is_empty()).then_some(0);
        self.bots
            .item_chats
            .picker
            .scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.redraw_regions(&[Region::Titlebar], cx);
    }

    fn pick_bot_chat_entry(&mut self, bot_id: &str, entry: &BotChatEntry, cx: &mut Context<Self>) {
        self.bots.item_chats.close_picker();
        match &entry.kind {
            BotChatEntryKind::Home => {
                self.open_bot(bot_id, cx);
                self.refocus_prompt(cx);
            }
            BotChatEntryKind::Item { session_id, .. } => self.open_bot_item_chat(session_id, cx),
        }
    }

    pub(crate) fn bot_chat_picker_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !self.bot_chat_picker_open() {
            return false;
        }
        let Some(bot) = self.bot_in_view().cloned() else {
            self.close_bot_chat_picker(false, cx);
            return false;
        };
        let query = self.bot_chat_picker_query(cx);
        let entries = self.bot_chat_entries(&bot, &query);
        let searchable = self.bot_chat_picker_searchable(&bot.id);
        match key {
            "down" | "up" => {
                let delta = if key == "down" { 1 } else { -1 };
                let next = step_active(self.bots.item_chats.picker.active, entries.len(), delta);
                self.bots.item_chats.picker.active = next;
                if let Some(ix) = next {
                    let has_home = entries
                        .first()
                        .is_some_and(|entry| matches!(entry.kind, BotChatEntryKind::Home));
                    self.bots.item_chats.picker.scroll.scroll_to_item(
                        list_child_index(ix, has_home),
                        gpui::ScrollStrategy::Nearest,
                    );
                }
                self.redraw_regions(&[Region::Titlebar], cx);
                true
            }
            "enter" => {
                let target = self
                    .bots
                    .item_chats
                    .picker
                    .active
                    .and_then(|ix| entries.get(ix))
                    .or_else(|| {
                        if !query.trim().is_empty() {
                            entries.first()
                        } else {
                            None
                        }
                    });
                if let Some(entry) = target {
                    self.pick_bot_chat_entry(&bot.id, entry, cx);
                } else {
                    self.close_bot_chat_picker(true, cx);
                }
                true
            }
            "space" if !searchable => {
                if let Some(entry) = self
                    .bots
                    .item_chats
                    .picker
                    .active
                    .and_then(|ix| entries.get(ix))
                {
                    self.pick_bot_chat_entry(&bot.id, entry, cx);
                }
                true
            }
            "escape" => {
                self.close_bot_chat_picker(true, cx);
                true
            }
            _ => false,
        }
    }

    /// The Bot's title bar as its own region (`Region::Titlebar`), spanning
    /// across both the Bot's view and any browser tab open beside it.
    pub(crate) fn render_bot_view_titlebar(&self, cx: &Context<Self>) -> AnyElement {
        let Some(bot) = self.bot_in_view() else {
            return div().into_any_element();
        };
        let state = self.bot_state(bot);
        div()
            .w_full()
            .child(self.render_bot_titlebar(bot, &state, cx))
            .into_any_element()
    }

    /// MonoCode `TitleBar` in a Bot's view: borderless over the window canvas,
    /// laid out as the views' title bar is, so the traffic lights and Back
    /// have the same room.
    pub(crate) fn render_bot_titlebar(
        &self,
        bot: &Bot,
        state: &BotState,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let compact = self.compact_rail_active();
        let beside_rail = self.is_rail_open || compact;
        self.window_drag_region(div(), cx)
            .flex()
            .flex_none()
            .items_center()
            .h(px(crate::ui::sidebar::TITLEBAR_HEIGHT))
            .when(!self.is_rail_open && cfg!(target_os = "macos"), |el| {
                // MonoCode `pl-[22px]` beside the compact rail.
                let gap = if compact { 22.0 } else { 72.0 };
                el.child(div().flex_none().w(crate::ui::scale::real_px(gap)))
            })
            .when(!beside_rail, |el| {
                el.child(
                    claim_press(div())
                        .flex()
                        .flex_none()
                        .items_center()
                        .child(
                            IconButton::new("bot-back", IconName::ChevronLeft)
                                .size(ControlSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .tooltip("Back (⌘[)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_bot_view(cx);
                                })),
                        )
                        .child(
                            IconButton::new("bot-toggle-projects", IconName::PanelLeft)
                                .size(ControlSize::Sm)
                                .variant(ButtonVariant::Ghost)
                                .tooltip("Show Navigator (⌘B)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.is_rail_open = true;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(self.render_bot_title(bot, state, cx))
            .child(self.render_bot_title_controls(bot, cx))
    }

    /// MonoCode `MonoTitle`: `flex min-w-0 flex-1 items-center gap-2 px-4`,
    /// the figure at `size-4`, the name in `text-[13px] font-medium`, the
    /// chat breadcrumb switcher when the Bot has item chats, and the status
    /// label in `text-[12px]`.
    fn render_bot_title(
        &self,
        bot: &Bot,
        state: &BotState,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let look = self.bot_look(bot);
        let switcher = self.render_bot_chat_breadcrumb(bot, cx);
        let has_switcher = switcher.is_some();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_4()
            .child(figure_view(
                bot.figure(),
                16.0,
                self.bot_color(bot),
                look,
                cx,
            ))
            .child(
                div()
                    .flex_none()
                    .max_w(px(160.0))
                    .truncate()
                    .text_size(Text::Md.px())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(bot.display_name()),
            )
            .children(switcher)
            .when(has_switcher, |el| {
                el.child(
                    div()
                        .flex_none()
                        .text_size(Text::Base.px())
                        .text_color(fg.ink(Ink::Faint))
                        .child("·"),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(Text::Base.px())
                    .text_color(if state.status == BotStatus::NeedsYou {
                        colors.accent
                    } else {
                        fg.ink(Ink::Muted)
                    })
                    .child(self.bot_status_label(bot, look)),
            )
    }

    /// Breadcrumb switcher beside the Bot's name: `/ [icon label ⌄] [↗]`, with
    /// a frosted popover anchored directly underneath.
    fn render_bot_chat_breadcrumb(&self, bot: &Bot, cx: &Context<Self>) -> Option<AnyElement> {
        let item_chats = self.bot_item_chats(&bot.id);
        let visible_item = self.visible_bot_item();
        if item_chats.is_empty() && visible_item.is_none() {
            return None;
        }
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let accent = colors.accent;
        let state = &self.bots.item_chats;
        let open = state.picker.open;
        let other_unread = self.bot_other_unread_chats(bot);

        let (trigger_icon, trigger_label, trigger_tip) = if state.opening {
            (
                None,
                "Opening chat…".to_string(),
                "Opening Bot chat…".to_string(),
            )
        } else if let Some(item) = visible_item {
            let active_id = self.bot_view_session();
            let title = active_id
                .and_then(|id| item_chats.iter().find(|c| c.id == id))
                .map(|c| c.title.as_str())
                .or_else(|| {
                    active_id
                        .and_then(|id| self.sessions.iter().find(|s| s.id == id))
                        .map(|s| s.title.as_str())
                });
            let label = trigger_item_label(item, title);
            let meta = work_item_meta(item);
            let mut tip = match title.map(str::trim).filter(|t| !t.is_empty()) {
                Some(title) => format!("{meta} · {title}"),
                None => meta,
            };
            if other_unread > 0 {
                tip.push_str(&format!("\n{other_unread} unread in other chats"));
            }
            (Some(work_item_icon(item)), label, tip)
        } else {
            let tip = if other_unread > 0 {
                format!("Home chat · {other_unread} unread in other chats")
            } else {
                "Switch Bot chat".to_string()
            };
            (Some(IconName::MessageSquare), "Home chat".to_string(), tip)
        };

        let leading_icon = match trigger_icon {
            Some(icon) => Icon::new(icon)
                .size(IconSize::Xs)
                .color(if open { fg } else { fg.ink(Ink::Secondary) })
                .into_any_element(),
            None => crate::ui::spinner::spinning_icon(
                IconName::LoaderCircle,
                IconSize::Xs,
                fg.ink(Ink::Muted),
                cx,
            ),
        };

        let trigger = popover_anchor(
            div()
                .id("bot-chat-picker-trigger")
                .aria_expanded(open)
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(24.0))
                .px_2()
                .min_w_0()
                .max_w_full()
                .rounded(px(6.0))
                .cursor_pointer()
                .ghost_surface_ink(open, fg)
                .tooltip(Tooltip::text(trigger_tip))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_bot_chat_picker(cx)))
                .child(div().flex_none().flex().items_center().child(leading_icon))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(Text::Base.px())
                        .font_weight(FontWeight::MEDIUM)
                        .child(trigger_label),
                )
                .when(other_unread > 0, |el| {
                    el.child(div().flex_none().size(px(6.0)).rounded_full().bg(accent))
                })
                .child(
                    Icon::new(IconName::ChevronDown)
                        .size(IconSize::Xs)
                        .color(fg.ink(Ink::Muted)),
                ),
            cx,
        );

        let source_button = visible_item.map(|item| {
            let url = item.url.clone();
            let tip = format!("Open {} in browser", work_item_meta(item));
            IconButton::new("bot-chat-source", IconName::ExternalLink)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip(SharedString::from(tip))
                .on_click(move |_, _, cx| crate::browser::open_web_url(&url, cx))
        });

        Some(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .flex_none()
                        .text_size(Text::Base.px())
                        .text_color(fg.ink(Ink::Faint))
                        .child("/"),
                )
                .child(
                    claim_press(div())
                        .relative()
                        .min_w_0()
                        .max_w(px(BREADCRUMB_MAX_WIDTH))
                        .child(trigger)
                        .when(open, |el| el.child(self.render_bot_chat_popover(bot, cx))),
                )
                .children(source_button.map(|btn| claim_press(div()).flex_none().child(btn)))
                .children(state.error.as_ref().map(|error| {
                    div()
                        .flex_none()
                        .text_size(Text::Sm.px())
                        .text_color(colors.danger)
                        .child(error.clone())
                }))
                .into_any_element(),
        )
    }

    fn render_bot_chat_row(
        &self,
        bot_id: &str,
        ix: usize,
        entry: &BotChatEntry,
        active: Option<usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let accent = colors.accent;
        let highlighted = active == Some(ix);
        let picked = entry.clone();
        let pick_bot = bot_id.to_string();
        let row_group = SharedString::from(format!("bot-chat-row-{ix}"));
        let (icon, item_meta) = match &entry.kind {
            BotChatEntryKind::Home => (IconName::MessageSquare, None),
            BotChatEntryKind::Item {
                icon, meta, url, ..
            } => (*icon, Some((meta.clone(), url.clone()))),
        };
        let is_item = item_meta.is_some();
        let icon_color = if entry.selected {
            fg
        } else {
            fg.ink(Ink::Secondary)
        };
        let title_weight = if entry.selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        };

        div()
            .id(row_group.clone())
            .group(row_group.clone())
            .flex()
            .w_full()
            .map(|el| {
                if is_item {
                    el.items_start()
                } else {
                    el.items_center()
                }
            })
            .gap_2()
            .px_2()
            .py(px(6.0))
            .rounded(px(7.0))
            .cursor_pointer()
            .ghost_surface(highlighted, fg)
            .when(active.is_some(), |el| {
                el.on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered && this.bots.item_chats.picker.active.take().is_some() {
                        this.redraw_regions(&[Region::Titlebar], cx);
                    }
                }))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick_bot_chat_entry(&pick_bot, &picked, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .when(is_item, |el| el.mt(px(2.0)))
                    .child(Icon::new(icon).size(IconSize::Sm).color(icon_color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(Text::Base.px())
                            .font_weight(title_weight)
                            .text_color(fg)
                            .child(entry.title.clone()),
                    )
                    .children(item_meta.as_ref().map(|(meta, _)| {
                        div()
                            .truncate()
                            .text_size(Text::Xs.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(meta.clone())
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(entry.unread > 0, |el| {
                        el.child(unread_badge(entry.unread, accent))
                    })
                    .children(item_meta.map(|(meta, open_url)| {
                        let link_tip = format!("Open {meta} in browser");
                        div()
                            .id(SharedString::from(format!("bot-chat-open-{ix}")))
                            .size(px(20.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .invisible()
                            .group_hover(row_group.clone(), |s| s.visible())
                            .hover(move |s| s.bg(fg.fill(Fill::Strong)))
                            .tooltip(Tooltip::text(link_tip))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::browser::open_web_url(&open_url, cx);
                            })
                            .child(
                                Icon::new(IconName::ExternalLink)
                                    .size(IconSize::Xs)
                                    .color(fg.ink(Ink::Secondary)),
                            )
                    }))
                    .when(entry.selected, |el| {
                        el.child(Icon::new(IconName::Check).size(IconSize::Sm).color(fg))
                    }),
            )
            .into_any_element()
    }

    fn render_bot_chat_popover(&self, bot: &Bot, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let picker = &self.bots.item_chats.picker;
        let searchable = self.bot_chat_picker_searchable(&bot.id);
        let query = self.bot_chat_picker_query(cx);
        let entries = self.bot_chat_entries(bot, &query);
        let active = picker.active;

        let has_home = entries
            .first()
            .is_some_and(|entry| matches!(entry.kind, BotChatEntryKind::Home));
        let item_count = entries.len().saturating_sub(usize::from(has_home));

        let search_row = searchable.then(|| {
            let search_focus = picker.search_input.read(cx).focus_handle(cx);
            div()
                .id("bot-chat-picker-search")
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(6.0))
                .border_b_1()
                .border_color(fg.fill(Fill::Strong))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.focus(&search_focus, cx);
                })
                .child(
                    Icon::new(IconName::Search)
                        .size(IconSize::Xs)
                        .color(fg.ink(Ink::Muted)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(Text::Base.px())
                        .child(picker.search_input.clone()),
                )
        });

        let list = if entries.is_empty() {
            div()
                .px_2()
                .py_3()
                .text_center()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Secondary))
                .child("No matching chats")
        } else {
            let rows = chat_rows(entries.len(), has_home);
            let height = rows.iter().map(|row| row.height()).sum::<f32>() + 8.;
            let sizes = rows
                .iter()
                .map(|row| gpui::size(px(0.), px(row.height())))
                .collect::<Vec<_>>();
            let bot_id = bot.id.clone();
            let list = gpui::component::v_virtual_list(
                cx.entity(),
                "bot-chat-picker-list",
                std::rc::Rc::new(sizes),
                move |app, range, _, cx| {
                    range
                        .map(|index| {
                            let row = rows[index];
                            let content = match row {
                                ChatRow::Home => {
                                    app.render_bot_chat_row(&bot_id, 0, &entries[0], active, cx)
                                }
                                ChatRow::Item(ix) => {
                                    app.render_bot_chat_row(&bot_id, ix, &entries[ix], active, cx)
                                }
                                ChatRow::Divider => {
                                    div().h(px(1.)).bg(fg.fill(Fill::Strong)).into_any_element()
                                }
                                ChatRow::Heading => gpui::component::h_flex()
                                    .justify_between()
                                    .px_2()
                                    .text_size(Text::Xs.px())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg.ink(Ink::Muted))
                                    .child("Work items")
                                    .child(item_count.to_string())
                                    .into_any_element(),
                            };
                            gpui::component::v_flex()
                                .justify_center()
                                .h(px(row.height()))
                                .w_full()
                                .child(content)
                        })
                        .collect()
                },
            )
            .track_scroll(&picker.scroll);
            div()
                .p(px(4.))
                .h(px(height.min(CHAT_PICKER_MAX_HEIGHT)))
                .child(list)
        };

        let panel = popover_surface(
            div()
                .id("bot-chat-picker-popover")
                .track_focus(&self.composer_menus.focus)
                .w(px(CHAT_PICKER_WIDTH))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(12.0))
                .border_1()
                .border_color(fg.fill(Fill::Strong))
                .shadow_xl()
                .child(crate::ui::frost::frost(
                    crate::ui::frost::POPOVER_RADIUS,
                    cx,
                ))
                .children(search_row)
                .child(list),
            cx,
        )
        .with_animation(
            "bot-chat-picker-open",
            Animation::new(POPOVER_OPEN_DURATION).with_easing(ease_out_quint()),
            |el, delta| {
                let lift = 8.0 * (1.0 - delta);
                el.opacity(delta).mt(px(-lift))
            },
        );

        deferred(
            anchored()
                .anchor(Anchor::TopLeft)
                .offset(point(px(0.0), px(4.0)))
                .snap_to_window()
                .child(panel),
        )
        .with_priority(3)
        .into_any_element()
    }

    /// MonoCode's trailing Bot controls (`flex items-center gap-1 px-3`),
    /// after BenCode's browser toggle: the Overview pill, `h-6 rounded-md px-2 text-[12px]` with its icon,
    /// lit while on, and the gear.
    fn render_bot_title_controls(&self, bot: &Bot, cx: &Context<Self>) -> impl IntoElement {
        let fg = cx.theme().colors.fg;
        let overview = self.bots.overview_open;
        let ink = if overview { fg } else { fg.ink(Ink::Body) };
        claim_press(div())
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_3()
            .children(self.render_waiting_agents_menu(cx))
            .child(self.render_browser_toggle(cx))
            .child(
                div()
                    .id("bot-overview-toggle")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(24.0))
                    .px_2()
                    .rounded(px(6.0))
                    .text_size(Text::Base.px())
                    .cursor_pointer()
                    .text_color(ink)
                    .bg(fg.fill(if overview {
                        Fill::Selected
                    } else {
                        Fill::Hover
                    }))
                    .when(!overview, |el| {
                        el.hover(move |s| s.bg(fg.fill(Fill::Selected)).text_color(fg))
                    })
                    .tooltip(Tooltip::text(if overview {
                        "Hide overview"
                    } else {
                        "Show overview"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_bot_overview(cx)))
                    .child(
                        Icon::new(IconName::LayoutDashboard)
                            .size(IconSize::Xs)
                            .color(ink),
                    )
                    .child("Overview"),
            )
            .child(
                IconButton::new("bot-settings", IconName::Settings)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .tooltip(SharedString::from(format!(
                        "{} settings",
                        bot.display_name()
                    )))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_bot_settings(crate::app::bots::SettingsSection::General, cx)
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github_pr(repo: &str, number: i64) -> LinkedWorkItem {
        LinkedWorkItem::new(WorkItemKind::Pr, repo, number).unwrap()
    }

    #[test]
    fn trigger_label_joins_identifier_and_distinct_title() {
        let pr = github_pr("Kozocom/DoCLASSE-pf-frontend", 916);
        assert_eq!(
            trigger_item_label(&pr, Some("chore(audit): enforce frontend rules")),
            "#916 · chore(audit): enforce frontend rules"
        );
        assert_eq!(trigger_item_label(&pr, Some("  #916  ")), "#916");
        assert_eq!(trigger_item_label(&pr, Some("   ")), "#916");
        assert_eq!(trigger_item_label(&pr, None), "#916");
    }

    #[test]
    fn work_item_meta_formats_github_backlog_and_jira() {
        let pr = github_pr("Kozocom/DoCLASSE-pf-frontend", 916);
        assert_eq!(work_item_meta(&pr), "Kozocom/DoCLASSE-pf-frontend#916");

        let backlog = LinkedWorkItem::backlog("PROJ-42", "acme.backlog.com").unwrap();
        assert_eq!(work_item_meta(&backlog), "PROJ-42 · Backlog");

        let jira = LinkedWorkItem::jira("ENG-7", "acme.atlassian.net").unwrap();
        assert_eq!(work_item_meta(&jira), "ENG-7 · Jira");
    }

    #[test]
    fn entry_matches_checks_all_tokens_across_title_and_meta() {
        let entry = BotChatEntry {
            kind: BotChatEntryKind::Item {
                session_id: "c1".into(),
                icon: IconName::GitPullRequest,
                meta: "Kozocom/DoCLASSE-pf-frontend#916".into(),
                url: "https://github.com/Kozocom/DoCLASSE-pf-frontend/pull/916".into(),
            },
            title: "chore(audit): enforce frontend rules".into(),
            unread: 0,
            selected: false,
        };
        assert!(entry_matches(&entry, ""));
        assert!(!entry_matches(&entry, "916 eslint"));
        assert!(entry_matches(&entry, "916 rules"));
        assert!(entry_matches(&entry, "doclasse audit"));
    }

    #[test]
    fn step_active_starts_at_edges_and_wraps() {
        assert_eq!(step_active(None, 0, 1), None);
        assert_eq!(step_active(None, 3, 1), Some(0));
        assert_eq!(step_active(None, 3, -1), Some(2));
        assert_eq!(step_active(Some(2), 3, 1), Some(0));
        assert_eq!(step_active(Some(0), 3, -1), Some(2));
    }

    #[test]
    fn virtual_chat_rows_match_keyboard_indices() {
        for home in [true, false] {
            for count in [1, 2, 100] {
                let rows = chat_rows(count, home);
                for ix in 0..count {
                    assert_eq!(
                        rows[list_child_index(ix, home)],
                        if home && ix == 0 {
                            ChatRow::Home
                        } else {
                            ChatRow::Item(ix)
                        }
                    );
                }
            }
        }
        assert!(chat_rows(0, false).is_empty());
    }

    #[test]
    fn list_child_index_skips_divider_and_section_header() {
        assert_eq!(list_child_index(0, true), 0);
        assert_eq!(list_child_index(1, true), 3);
        assert_eq!(list_child_index(2, true), 4);
        assert_eq!(list_child_index(0, false), 1);
        assert_eq!(list_child_index(1, false), 2);
    }
}
