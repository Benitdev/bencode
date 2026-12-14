//! Pane tree view: the active tab's split chat panes, resized with bencode-ui
//! `SplitPane`, docked by drag-and-drop, each streaming its own transcript.
//! The tree is the shell's; each pane is a region of its own
//! (`ui/region.rs`), drawn by `render_session_pane`.

use std::time::Duration;

use bencode_ui::buttons::{ButtonVariant, IconButton};
use bencode_ui::feedback::EmptyState;
use bencode_ui::layout::SplitPane;
use bencode_ui::primitives::{DragGhost, Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Axis, Context, DragMoveEvent, FollowMode,
    IntoElement, ListState, MouseButton, ParentElement, SharedString, Stateful, Styled, div, list,
};

use crate::app::BenCodeApp;
use crate::ui::harness_sky::{self, Placement};

/// What a chat pane sits in, which decides its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaneFrame {
    /// Alone in the main area, or as a Bot's chat: a glass card.
    Alone,
    /// One of a split's panes: a glass card under its own header.
    InSplit,
    /// Inside a card that is already the frame (a Bot's Overview): no card
    /// of its own, so no card in a card.
    Embedded,
}
use crate::db::SessionRow;
use crate::harness::catalog;
use crate::ui::drag_drop::{DraggedFile, DraggedPane, DraggedSession, render_pane_drop_hint};
use crate::ui::layout::{LayoutNode, SplitDir, pane_edge_from_point, split_shares};
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, PANEL_GAP, PANEL_RADIUS, Status, Text, Tone as _};

const UNTITLED: &str = "Untitled thread";

fn display_title(session: &SessionRow) -> std::borrow::Cow<'_, str> {
    if session.title.trim().is_empty() {
        std::borrow::Cow::Borrowed(UNTITLED)
    } else {
        crate::app::session_list::linked_title(session)
    }
}

/// Edge of `bounds` nearest to the drag position, as a docking edge.
fn drop_edge<T>(event: &DragMoveEvent<T>) -> crate::ui::layout::PaneEdge {
    let (bounds, pos) = (event.bounds, event.event.position);
    pane_edge_from_point(
        pos.x.into(),
        pos.y.into(),
        bounds.origin.x.into(),
        bounds.origin.y.into(),
        bounds.size.width.into(),
        bounds.size.height.into(),
    )
}

impl BenCodeApp {
    /// Renders the active tab's layout of chat panes.
    pub fn render_pane_tree(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        // A drag released anywhere ends without a drop on a pane; GPUI then
        // redraws with no active drag, so stale hints are cleared here.
        if !cx.has_active_drag() {
            self.clear_drop_hints();
        }
        let shell = div().flex().flex_col().flex_1().min_w_0().h_full();

        // The tree is a handful of ids; cloning it frees `self` for rendering.
        let Some(layout) = self.active_layout().cloned() else {
            return self
                .glass(cx)
                .card(shell, cx)
                .justify_center()
                .items_center()
                .child(
                    EmptyState::new("no-thread", IconName::MessageSquare, "No thread selected")
                        .body("Pick a thread in the navigator or start a new one."),
                );
        };
        shell.child(self.render_layout_node(&layout, cx))
    }

    fn render_layout_node(&mut self, node: &LayoutNode, cx: &mut Context<Self>) -> AnyElement {
        match node {
            LayoutNode::Leaf { id } => {
                let split_pane = !self.is_bot_session(id)
                    && self
                        .sessions
                        .iter()
                        .any(|s| s.id == *id && s.has_user_message());
                if split_pane {
                    self.render_split_chat_pane(id, cx)
                } else {
                    self.regions.pane_element(id, cx)
                }
            }
            LayoutNode::Split {
                id,
                dir,
                children,
                sizes,
            } => self.render_split(id, *dir, children, sizes, cx),
        }
    }

    fn render_split_chat_pane(&mut self, session_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let in_split = self
            .active_layout()
            .is_some_and(|layout| crate::ui::layout::leaf_count(layout) > 1);
        let is_focused = self.selected_session_id.as_deref() == Some(session_id);
        let drop_hint = self
            .active_pane_drop
            .as_ref()
            .filter(|target| target.over_id == session_id)
            .map(|target| target.edge);
        let pane = div()
            .id(SharedString::from(format!("pane-session-{session_id}")))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0();
        let pane = self.glass(cx).card(pane, cx);
        let session = self.sessions.iter().find(|s| s.id == session_id);
        let header = session
            .filter(|_| in_split)
            .map(|s| self.render_pane_header(s, is_focused, cx));
        let frame = self
            .with_pane_listeners(pane, session_id, cx)
            .children(self.render_chat_background(session_id, false, cx))
            .children(
                session
                    .and_then(|s| harness_sky::scene(&s.model, &s.harness, Placement::Corner, cx)),
            )
            .children(header.map(|el| el.into_any_element()));
        let transcript = self.regions.transcript_element(session_id, cx);
        let composer = self.regions.composer_element(session_id, cx);
        frame
            .child(transcript)
            .child(composer)
            .when_some(drop_hint, |el, edge| {
                el.child(render_pane_drop_hint(edge, cx))
            })
            .into_any_element()
    }

    pub(crate) fn render_transcript_region(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.sessions.iter().any(|s| s.id == session_id) {
            return div().into_any_element();
        }
        if !self.checkpoints.reviews.contains_key(session_id) && !self.is_bot_session(session_id) {
            self.load_session_review(session_id, cx);
        }
        if self.thread(session_id).is_none_or(|t| t.git.unread()) {
            self.refresh_git_actions(session_id, cx);
        }
        self.sync_transcript_list_with_cx(session_id, cx);
        let (find_block, find_count) = self.find_hits(session_id, cx);
        let find_part = find_block.and_then(|block| self.find_current_part(session_id, block, cx));
        let view = self.transcript_view_for(session_id);
        view.find_block = find_block;
        view.find_part = find_part;
        view.find_count = find_count;
        let list_state = view.list.clone();
        let outline = self.render_prompt_outline(session_id, cx);
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return div().into_any_element();
        };
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .child(self.render_pane_body(session, list_state, outline, cx))
            .children(self.render_find_bar(session_id, cx))
            .into_any_element()
    }

    pub(crate) fn render_composer_region(
        &mut self,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return div().into_any_element();
        };
        if self.selected_session_id.as_deref() == Some(session_id) {
            self.render_composer(Some(session), cx).into_any_element()
        } else {
            self.render_composer_view(Some(session), false, false, cx)
                .into_any_element()
        }
    }

    /// A split node as a bencode-ui `SplitPane`; dragged shares go back into the tree.
    fn render_split(
        &mut self,
        split_id: &str,
        dir: SplitDir,
        children: &[LayoutNode],
        sizes: &[f32],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let [only] = children {
            return self.render_layout_node(only, cx);
        }
        if children.is_empty() {
            return div().into_any_element();
        }
        let axis = match dir {
            SplitDir::Right => Axis::Horizontal,
            SplitDir::Down => Axis::Vertical,
        };
        let min = px(match axis {
            Axis::Horizontal => crate::ui::layout::CHAT_MIN_WIDTH,
            Axis::Vertical => crate::ui::layout::CHAT_MIN_HEIGHT,
        });
        let weak = cx.entity().downgrade();
        let owned_id = split_id.to_string();
        let mut split = SplitPane::new(SharedString::from(owned_id.clone()), axis, min)
            .gap(px(PANEL_GAP))
            .sizes(&split_shares(children.len(), sizes))
            .on_resize(move |shares, _window, cx| {
                if let Err(err) = weak.update(cx, |this, _| this.resize_split(&owned_id, shares)) {
                    log::debug!("split resize after app drop: {err:#}");
                }
            });
        for child in children {
            let pane = self.render_layout_node(child, cx);
            split = split.pane(div().size_full().child(pane));
        }
        split.into_any_element()
    }

    pub(crate) fn render_session_pane(
        &mut self,
        session_id: &str,
        place: PaneFrame,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.sessions.iter().any(|s| s.id == session_id) {
            return EmptyState::new(
                "missing-thread",
                IconName::MessageSquare,
                "Thread not found",
            )
            .into_any_element();
        }
        // A thread's card is read the first time its pane is drawn (a
        // Bot's turns keep no checkpoints).
        if !self.checkpoints.reviews.contains_key(session_id) && !self.is_bot_session(session_id) {
            self.load_session_review(session_id, cx);
        }
        // The git pill's first read, once the thread is idle.
        if self.thread(session_id).is_none_or(|t| t.git.unread()) {
            self.refresh_git_actions(session_id, cx);
        }
        self.sync_transcript_list_with_cx(session_id, cx);
        let (find_block, find_count) = self.find_hits(session_id, cx);
        let find_part = find_block.and_then(|block| self.find_current_part(session_id, block, cx));
        let view = self.transcript_view_for(session_id);
        view.find_block = find_block;
        view.find_part = find_part;
        view.find_count = find_count;
        let list_state = view.list.clone();
        let has_transcript_rows = !view.rows.is_empty();
        let bot = self.bot_for_session(session_id).cloned();
        // Needs fewer than two prompts to be absent, so an empty thread has
        // none; a Bot's endless chat has none either (MonoCode: one mark
        // per message would crowd it).
        let outline = match bot {
            Some(_) => None,
            None => self.render_prompt_outline(session_id, cx),
        };

        // Borrowed, never cloned: a session's blocks can be huge.
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return div().into_any_element();
        };
        let is_focused = self.selected_session_id.as_deref() == Some(session_id);
        let drop_hint = self
            .active_pane_drop
            .as_ref()
            .filter(|target| target.over_id == session_id)
            .map(|target| target.edge);
        let composer = if bot.is_some() {
            self.render_bot_composer(session, cx)
        } else if is_focused {
            self.render_composer(Some(session), cx).into_any_element()
        } else {
            self.render_composer_view(Some(session), false, false, cx)
                .into_any_element()
        };

        let pane = div()
            .id(SharedString::from(format!("pane-session-{session_id}")))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0();
        let pane = match place {
            PaneFrame::Embedded => pane,
            PaneFrame::Alone | PaneFrame::InSplit => self.glass(cx).card(pane, cx),
        };
        // A thread with no message yet shows the centred composer.
        let empty = if bot.is_some() {
            !has_transcript_rows
        } else {
            !session.has_user_message()
        };
        let frame = self
            .with_pane_listeners(pane, session_id, cx)
            .children(self.render_chat_background(session_id, empty, cx))
            .when(!empty, |pane| {
                pane.children(harness_sky::scene(
                    &session.model,
                    &session.harness,
                    Placement::Corner,
                    cx,
                ))
            })
            .when(place == PaneFrame::InSplit, |el| {
                el.child(self.render_pane_header(session, is_focused, cx))
            });
        let frame = if let Some(bot) = bot.as_ref().filter(|_| empty) {
            // MonoCode: a Bot's input always sits at the bottom, like a
            // chat, under its greeting.
            frame
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_bot_greeting(bot, cx)),
                )
                .child(composer)
        } else if empty {
            frame.child(self.render_empty_session(session, is_focused, cx))
        } else {
            frame
                .child(self.render_pane_body(session, list_state, outline, cx))
                .child(composer)
        };
        frame
            .children(self.render_find_bar(session_id, cx))
            .when_some(drop_hint, |el, edge| {
                el.child(render_pane_drop_hint(edge, cx))
            })
            .into_any_element()
    }

    /// The cover-cropped artwork behind the pane's content.
    fn render_chat_background(
        &self,
        session_id: &str,
        session_empty: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        // A Bot's own image covers its chat (MonoCode `monoChatBackground`).
        let (image, opacity, haze) = self
            .bot_background_for(session_id)
            .map(|(image, opacity)| (image, opacity, true))
            .or_else(|| {
                let (image, opacity) = self.chat_background_for(session_empty)?;
                Some((image, opacity, self.chat_background.uses_haze()))
            })?;
        let artwork = crate::ui::chat_background::artwork(
            image,
            opacity,
            px(PANEL_RADIUS - 1.0),
            session_empty,
            haze,
        );
        Some(if crate::ui::spinner::still(cx) {
            artwork.into_any_element()
        } else {
            artwork
                .with_animation(
                    "chat-background-entrance",
                    Animation::new(Duration::from_millis(240)),
                    move |artwork, t| artwork.opacity(opacity * (1.0 - (1.0 - t) * (1.0 - t))),
                )
                .into_any_element()
        })
    }

    /// Focus on click, pane docking and file attachment drops. Drag-move
    /// listeners fire for every pane, so each checks the pointer is inside.
    fn with_pane_listeners(
        &self,
        frame: Stateful<gpui::Div>,
        session_id: &str,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let sid = session_id.to_string();
        let (focus_id, pane_id, drop_id, file_id, attach_id, ext_id) = (
            sid.clone(),
            sid.clone(),
            sid.clone(),
            sid.clone(),
            sid.clone(),
            sid.clone(),
        );
        let finder_id = sid.clone();
        let (card_pane_id, card_drop_id) = (sid.clone(), sid.clone());
        let (tab_hint_id, tab_drop_id) = (sid.clone(), sid);
        frame
            .on_click(cx.listener(move |this, _, _, cx| this.focus_pane(focus_id.clone(), cx)))
            .on_drag_move::<DraggedPane>(cx.listener(
                move |this, event: &DragMoveEvent<DraggedPane>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    let own = event.drag(cx).session_id == pane_id;
                    if inside && !own {
                        this.set_active_pane_drop(pane_id.clone(), drop_edge(event), cx);
                    } else {
                        this.clear_pane_drop(&pane_id, cx);
                    }
                },
            ))
            .on_drop(cx.listener(move |this, dragged: &DraggedPane, _, cx| {
                this.handle_pane_drop(&dragged.session_id, &drop_id, cx);
            }))
            // A sidebar card splits this pane (MonoCode `onPlaceSessionOnPane`).
            .on_drag_move::<DraggedSession>(cx.listener(
                move |this, event: &DragMoveEvent<DraggedSession>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    let own = event.drag(cx).session_id == card_pane_id;
                    if inside && !own {
                        this.set_active_pane_drop(card_pane_id.clone(), drop_edge(event), cx);
                    } else {
                        this.clear_pane_drop(&card_pane_id, cx);
                    }
                },
            ))
            .on_drop(cx.listener(move |this, dragged: &DraggedSession, _, cx| {
                this.handle_pane_drop(&dragged.session_id, &card_drop_id, cx);
            }))
            // A title tab dragged onto a pane joins this tab beside it
            // (MonoCode `onPlaceOnPane`); the active tab cannot land on itself.
            .on_drag_move::<crate::ui::titlebar::DraggedTitleTab>(cx.listener(
                move |this, event: &DragMoveEvent<crate::ui::titlebar::DraggedTitleTab>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    let own = this.tabs.active_id() == Some(event.drag(cx).id.as_str());
                    if inside && !own {
                        this.set_active_pane_drop(tab_hint_id.clone(), drop_edge(event), cx);
                    } else {
                        this.clear_pane_drop(&tab_hint_id, cx);
                    }
                },
            ))
            .on_drop(cx.listener(
                move |this, dragged: &crate::ui::titlebar::DraggedTitleTab, _, cx| {
                    this.place_title_tab_on_pane(&dragged.id, &tab_drop_id, cx);
                },
            ))
            .on_drag_move::<DraggedFile>(cx.listener(
                move |this, event: &DragMoveEvent<DraggedFile>, _, cx| {
                    if event.bounds.contains(&event.event.position) {
                        this.set_active_file_drop(Some(file_id.clone()), cx);
                    } else if this.active_file_drop_target.as_deref() == Some(file_id.as_str()) {
                        this.set_active_file_drop(None, cx);
                    }
                },
            ))
            // Files dragged in from the Finder.
            .on_drag_move::<gpui::ExternalPaths>(cx.listener(
                move |this, event: &DragMoveEvent<gpui::ExternalPaths>, _, cx| {
                    if event.bounds.contains(&event.event.position) {
                        this.set_active_file_drop(Some(finder_id.clone()), cx);
                    } else if this.active_file_drop_target.as_deref() == Some(finder_id.as_str()) {
                        this.set_active_file_drop(None, cx);
                    }
                },
            ))
            .on_drop(cx.listener(move |this, file: &DraggedFile, _, cx| {
                this.attach_dragged_file(&attach_id, file, cx);
            }))
            .on_drop(
                cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                    this.attach_external_paths_to_composer(&ext_id, paths.paths(), cx);
                }),
            )
    }

    /// The transcript list (or welcome), with "Jump to latest" while the
    /// list is scrolled away from its tail.
    fn render_pane_body(
        &self,
        session: &SessionRow,
        list_state: ListState,
        outline: Option<AnyElement>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let view = self.transcripts.get(&session.id);
        // Not `is_scrolled_to_end`: it knows nothing until every row has
        // been measured, which a long transcript's rows never all are.
        let scrolled_up = view.is_some_and(|view| !view.near_end());
        let focused = self.selected_session_id.as_deref() == Some(session.id.as_str());
        let scrollbar = crate::ui::scrollbar::ScrollBar::new(
            SharedString::from(format!("transcript-scrollbar-{}", session.id)),
            &list_state,
        );
        let content = {
            let sid = session.id.clone();
            list(
                list_state,
                cx.processor(move |this, ix: usize, window, cx| {
                    this.render_transcript_row_for(&sid, ix, window, cx)
                }),
            )
            .size_full()
            .into_any_element()
        };
        let body = div()
            .id(SharedString::from(format!(
                "transcript-body-{}",
                session.id
            )))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .justify_center();
        self.with_transcript_selection(body, &session.id, focused, cx)
            .child(content)
            .children(view.and_then(|view| view.anchor_check()))
            .children(outline)
            .child(scrollbar)
            .children(self.render_selection_menu(&session.id, cx))
            .when(scrolled_up, |el| {
                el.child(self.render_jump_to_latest(&session.id, cx))
            })
    }

    /// The "Jump to latest" chevron over a scrolled-up transcript.
    fn render_jump_to_latest(&self, session_id: &str, cx: &Context<Self>) -> impl IntoElement {
        let sid = session_id.to_string();
        div()
            .absolute()
            .bottom_2()
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div().relative().child(
                    IconButton::new(
                        SharedString::from(format!("jump-latest-{session_id}")),
                        IconName::ChevronDown,
                    )
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Secondary)
                    .tooltip("Jump to latest")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(view) = this.transcripts.get(&sid) {
                            // Tail mode scrolls to the end and keeps following.
                            view.list.set_follow_mode(FollowMode::Tail);
                            cx.notify();
                        }
                    })),
                ),
            )
    }

    /// The header of a pane in a split (MonoCode `SessionPane`'s, with
    /// what tells runs apart): a grip to drag the pane, its harness (or
    /// the run's state), the title, the model, and close. The focused pane
    /// carries the accent along its foot.
    fn render_pane_header(
        &self,
        session: &SessionRow,
        is_focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let title = display_title(session).to_string();
        let ghost_title = SharedString::from(title.clone());
        let close_id = session.id.clone();
        let hover = fg.fill(Fill::Strong);
        let waiting = self.pending_permission_for(&session.id).is_some();
        let running = self.is_agent_running_in(&session.id);
        let state = if waiting {
            Icon::new(IconName::CircleAlert)
                .size(IconSize::Xs)
                .color(Status::Attention.color(fg))
                .into_any_element()
        } else if running {
            crate::ui::spinner::terminal_spinner(colors.accent, cx).into_any_element()
        } else {
            crate::ui::HarnessIcon::new(&session.harness)
                .size(px(14.0))
                .into_any_element()
        };
        let model = catalog::display_label(&session.harness, &session.model);
        div()
            .id(SharedString::from(format!("pane-header-{}", session.id)))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(34.0))
            .px_2p5()
            .rounded_t(px(PANEL_RADIUS - 1.0))
            .bg(fg.fill(Fill::Faint))
            .cursor_grab()
            .on_drag(
                DraggedPane {
                    session_id: session.id.clone(),
                },
                move |_, _, _, cx| {
                    DragGhost::new(ghost_title.clone(), Some(IconName::GripVertical), cx)
                },
            )
            .child(
                Icon::new(IconName::GripVertical)
                    .size(IconSize::Xs)
                    .color(fg.ink(Ink::Faint)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .size(px(16.0))
                    .items_center()
                    .justify_center()
                    .child(state),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(Text::Base.px())
                    .text_color(if is_focused {
                        fg
                    } else {
                        fg.ink(Ink::Secondary)
                    })
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(220.0))
                    .truncate()
                    .text_size(Text::Sm.px())
                    .text_color(fg.ink(Ink::Muted))
                    .child(model),
            )
            // MonoCode's split buttons: a new thread beside or under this
            // one, as ⌘D and ⇧⌘D do for the focused pane.
            .children(
                [
                    (
                        SplitDir::Right,
                        IconName::Columns2,
                        "Split Right (⌘D)",
                        "right",
                    ),
                    (SplitDir::Down, IconName::Rows2, "Split Down (⇧⌘D)", "down"),
                ]
                .map(|(dir, icon, tip, name)| {
                    let pane_id = session.id.clone();
                    div()
                        .id(SharedString::from(format!("split-{name}-{}", session.id)))
                        .size(px(20.0))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .tooltip(Tooltip::text(tip))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.split_pane_from(&pane_id, dir, cx)
                        }))
                        .child(Icon::new(icon).size(IconSize::Xs).color(colors.fg_muted))
                }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("close-pane-{}", session.id)))
                    .size(px(20.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(Tooltip::text("Close Pane (⌘W)"))
                    .on_click(cx.listener(move |this, _, _, cx| this.close_pane(&close_id, cx)))
                    .child(
                        Icon::new(IconName::X)
                            .size(IconSize::Xs)
                            .color(colors.fg_muted),
                    ),
            )
            .when(is_focused, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-1.0))
                        .h(px(2.0))
                        .bg(colors.accent),
                )
            })
    }
}
