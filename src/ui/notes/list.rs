//! MonoCode `NotesView`'s list and `NoteCard`: the filter, New note, and a
//! card per note with its project, age, title, first prose and tags.

use bencode_ui::buttons::{ButtonVariant, IconButton};
use bencode_ui::primitives::{IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled, div, list, prelude::*,
};

use crate::app::notes::{note_matches, note_preview, note_project};
use crate::app::{BenCodeApp, now_ms};
use crate::db::Note;
use crate::ui::relative_time;
use crate::ui::scale::px;
use crate::ui::scrollbar::ScrollBar;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// MonoCode shows this many tags on a card, then "+N".
const CARD_TAGS: usize = 3;

impl BenCodeApp {
    pub(super) fn render_notes_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().colors.fg;
        let query = self
            .notes
            .filter_input
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        let matched: Vec<usize> = self
            .notes
            .items
            .iter()
            .enumerate()
            .filter(|(_, note)| note_matches(note, &query))
            .map(|(ix, _)| ix)
            .collect();
        let keys: Vec<String> = matched
            .iter()
            .map(|&ix| self.notes.items[ix].id.clone())
            .collect();
        if self.notes.list_keys != keys {
            // A save re-sorts by date without changing the count: keep the
            // scroll. A new filter, an added or a removed row starts over.
            if self.notes.list_keys.len() == keys.len() {
                self.notes.list.remeasure();
            } else {
                self.notes.list.reset(keys.len());
            }
            self.notes.list_keys = keys;
        }
        self.notes.list_indices = matched;
        let quiet = |text: String| {
            div()
                .px_3()
                .py_2()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Secondary))
                .child(text)
                .into_any_element()
        };
        let list_el = match (&self.notes.load_error, self.notes.list_indices.is_empty()) {
            (Some(error), true) if self.notes.items.is_empty() => quiet(error.clone()),
            (_, true) if !query.is_empty() => quiet("No matching notes".to_string()),
            (_, true) => quiet(
                "No notes yet. Save a turn from the transcript, or create one here.".to_string(),
            ),
            (_, false) => {
                let gutter = crate::ui::scrollbar::gutter(&self.notes.list);
                div()
                    .relative()
                    .size_full()
                    .child(
                        div().size_full().pr(gutter).child(
                            list(
                                self.notes.list.clone(),
                                cx.processor(|this, ix: usize, _, cx| {
                                    this.render_note_list_row(ix, cx)
                                }),
                            )
                            .size_full(),
                        ),
                    )
                    .child(ScrollBar::new("note-cards-scrollbar", &self.notes.list))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .h(px(40.0))
                    .px_2()
                    .child(crate::ui::tokens::SearchField::new(
                        "notes-filter",
                        &self.notes.filter_input,
                    ))
                    .child(
                        IconButton::new("notes-new", IconName::Plus)
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip("New note")
                            .disabled(self.notes.creating)
                            .on_click(cx.listener(|this, _, _, cx| this.create_new_note(cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(list_el))
    }

    fn render_note_list_row(&self, row_ix: usize, cx: &Context<Self>) -> AnyElement {
        let Some(&item_ix) = self.notes.list_indices.get(row_ix) else {
            return div().into_any_element();
        };
        let Some(note) = self.notes.items.get(item_ix) else {
            return div().into_any_element();
        };
        let total = self.notes.list_indices.len();
        div()
            .px(px(6.0))
            .pt(if row_ix == 0 { px(6.0) } else { px(0.0) })
            .pb(if row_ix + 1 == total {
                px(6.0)
            } else {
                px(2.0)
            })
            .child(self.render_note_card(item_ix, note, now_ms(), cx))
            .into_any_element()
    }

    /// MonoCode `NoteCard`.
    fn render_note_card(&self, ix: usize, note: &Note, now: i64, cx: &Context<Self>) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let active = self.notes.selected_id.as_deref() == Some(note.id.as_str());
        let project = note_project(note);
        let preview = note_preview(&note.body, &note.title);
        let hint = match project {
            Some(project) => format!("{} · {project}", note.title),
            None => note.title.clone(),
        };
        let id = note.id.clone();
        let mark = project
            .zip(note.source_cwd.as_deref())
            .map(|(project, cwd)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w_0()
                    .child(crate::ui::project_badge::project_badge_still(
                        self.project_badge(cwd),
                        14.0,
                        self.project_color(cwd),
                        cx,
                    ))
                    .child(div().min_w_0().truncate().child(project.to_string()))
            });
        let tags = (!note.tags.is_empty()).then(|| {
            let extra = note.tags.len().saturating_sub(CARD_TAGS);
            div()
                .flex()
                .items_center()
                .gap_1()
                .mt(px(6.0))
                .min_w_0()
                .overflow_hidden()
                .children(note.tags.iter().take(CARD_TAGS).map(|tag| {
                    div()
                        .flex_none()
                        .max_w(px(96.0))
                        .truncate()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(fg.fill(Fill::Selected))
                        .text_size(Text::Xs.px())
                        .text_color(fg.ink(Ink::Secondary))
                        .child(format!("#{tag}"))
                }))
                .when(extra > 0, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(Text::Xs.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(format!("+{extra}")),
                    )
                })
        });
        div()
            .id(("note-card", ix))
            .flex_none()
            .px(px(10.0))
            .py_2()
            .rounded(px(6.0))
            .cursor_pointer()
            .map(|el| {
                if active {
                    el.bg(fg.fill(Fill::Selected))
                } else {
                    el.hover(|style| style.bg(fg.fill(Fill::Hover)))
                }
            })
            .tooltip(Tooltip::text(hint))
            .on_click(cx.listener(move |this, _, _, cx| this.select_note(id.clone(), cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(Text::Sm.px())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(fg.ink(Ink::Secondary))
                            .children(mark),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(fg.ink(Ink::Muted))
                            .child(relative_time::since(note.updated_at, now)),
                    ),
            )
            .child(
                div()
                    .mt_1()
                    .truncate()
                    .text_size(Text::Md.px())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(note.title.clone()),
            )
            .when(!preview.is_empty(), |el| {
                el.child(
                    div()
                        .mt_1()
                        .truncate()
                        .text_size(Text::Base.px())
                        .text_color(fg.ink(Ink::Muted))
                        .child(preview),
                )
            })
            .children(tags)
            .into_any_element()
    }
}
