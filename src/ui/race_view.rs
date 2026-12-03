//! A race's tab (`PaneTab::Race`): its entrants side by side, each with
//! its state, branch, diffstat and changed files, and Open, Review (the
//! thread's changes in the review tab) and Keep, which asks first
//! (`render_race_keep_confirm`) and can also remove the other entrants'
//! worktrees. The race's logic is `app/races.rs`.

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::forms::Checkbox;
use bencode_ui::overlays::ConfirmDialog;
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div,
};

use crate::app::BenCodeApp;
use crate::app::file_pane::PaneTab;
use crate::races::{Entrant, Race, StatState};
use crate::ui::app_callback::{app_callback, app_callback_with};
use crate::ui::provider_icon::HarnessIcon;
use crate::ui::region::Region;
use crate::ui::scale::px;
use crate::ui::tokens::{Fill, Ink, Status, Text, Tone as _};

/// The most changed files a column lists.
const FILE_ROWS: usize = 200;

fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

impl BenCodeApp {
    /// Opens race `id`'s tab and counts its entrants' changes again.
    pub(crate) fn open_race(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.races.book.get(id).is_none() {
            return;
        }
        self.open_pane_tab(PaneTab::Race { id: id.to_string() }, true, cx);
        self.refresh_race_stats(id, cx);
    }

    pub(crate) fn render_race_tab(&self, id: &str, cx: &Context<Self>) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let Some(race) = self.races.book.get(id) else {
            return div()
                .p_4()
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Muted))
                .child("This race is gone: its threads were deleted.")
                .into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .child(self.render_race_header(race, cx))
            .child(
                div().flex().flex_1().min_h_0().gap_2().p_2().children(
                    race.entrants
                        .iter()
                        .enumerate()
                        .map(|(ix, entrant)| self.render_entrant(race, ix, entrant, cx)),
                ),
            )
            .into_any_element()
    }

    fn render_race_header(&self, race: &Race, cx: &Context<Self>) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let base = race.base_branch.clone().unwrap_or_else(|| {
            format!(
                "{} (detached)",
                race.base_sha.chars().take(8).collect::<String>()
            )
        });
        let line = format!(
            "{} · from {base} · {} entrants",
            folder_name(&race.project),
            race.entrants.len()
        );
        let race_id = race.id.clone();
        let counting = race.entrants.iter().any(|entrant| {
            matches!(
                self.races.stat(&entrant.session_id),
                Some(StatState::Counting)
            )
        });
        let notice = self.races.notices.get(&race.id).map(|notice| {
            let (text, color) = match notice {
                Ok(said) => (said.clone(), Status::Done.color(fg)),
                Err(error) => (error.clone(), Status::Failed.color(fg)),
            };
            div()
                .mt_1()
                .text_size(Text::Sm.px())
                .text_color(color)
                .child(text)
        });
        div()
            .id(SharedString::from(format!("race-header-{}", race.id)))
            .flex_none()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .tooltip(Tooltip::text(race.prompt.clone()))
            .child(
                div()
                    .truncate()
                    .text_size(Text::Base.px())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(race.headline().to_string()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mt_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(line),
                    )
                    .child(
                        Checkbox::new("race-remove-others", self.races.remove_others)
                            .label("Remove the other worktrees on Keep")
                            .on_change(app_callback_with(cx, |this, on: bool, cx| {
                                this.races.remove_others = on;
                                this.redraw_regions(&[Region::FilePane], cx);
                            })),
                    )
                    .child(
                        self.refresh_control(
                            format!("race-refresh-{race_id}"),
                            Region::FilePane,
                            counting,
                            cx,
                        )
                        .button("Refresh", move |this, _, _, cx| {
                            this.refresh_race_stats(&race_id, cx)
                        })
                        .icon(IconName::RefreshCw)
                        .variant(ButtonVariant::Ghost),
                    ),
            )
            .children(notice)
            .into_any_element()
    }

    fn render_entrant(
        &self,
        race: &Race,
        ix: usize,
        entrant: &Entrant,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let diff = crate::ui::appearance::diff_colors(cx);
        let id = entrant.session_id.clone();
        let state = self.launched_state(&id);
        let kept = race.kept.as_deref() == Some(id.as_str());
        let model = crate::harness::catalog::display_label(&entrant.harness, &entrant.model);
        let model = match &entrant.effort {
            Some(effort) => format!("{model} · {effort}"),
            None => model,
        };
        let branch = self
            .entrant_checkout(entrant)
            .map(|(_, branch)| branch)
            .unwrap_or_else(|| "no worktree".into());
        let stat = self.races.stat(&id);
        let counts: AnyElement = match stat {
            None | Some(StatState::Counting) => div()
                .text_color(fg.ink(Ink::Muted))
                .child("Counting changes…")
                .into_any_element(),
            Some(StatState::Failed(error)) => div()
                .id(("race-stat-error", ix))
                .truncate()
                .text_color(Status::Failed.color(fg))
                .tooltip(Tooltip::text(error.clone()))
                .child("Could not count the changes")
                .into_any_element(),
            Some(StatState::Ready(stat)) => div()
                .flex()
                .gap_2()
                .child(div().text_color(fg.ink(Ink::Secondary)).child(format!(
                    "{} file{}",
                    stat.files.len(),
                    if stat.files.len() == 1 { "" } else { "s" }
                )))
                .child(
                    div()
                        .text_color(diff.add)
                        .child(format!("+{}", stat.added())),
                )
                .child(
                    div()
                        .text_color(diff.del)
                        .child(format!("−{}", stat.removed())),
                )
                .into_any_element(),
        };
        let files: Vec<AnyElement> = match stat {
            Some(StatState::Ready(stat)) => {
                let mut rows: Vec<AnyElement> = stat
                    .files
                    .iter()
                    .take(FILE_ROWS)
                    .map(|file| {
                        let counts = if file.binary {
                            div().text_color(fg.ink(Ink::Faint)).child("binary")
                        } else {
                            div()
                                .flex()
                                .gap_1()
                                .child(div().text_color(diff.add).child(format!("+{}", file.added)))
                                .child(
                                    div()
                                        .text_color(diff.del)
                                        .child(format!("−{}", file.removed)),
                                )
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .py_0p5()
                            .text_size(Text::Sm.px())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(fg.ink(Ink::Body))
                                    .child(file.path.clone()),
                            )
                            .child(div().flex_none().child(counts))
                            .into_any_element()
                    })
                    .collect();
                if stat.files.len() > FILE_ROWS {
                    rows.push(
                        div()
                            .pt_1()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(format!("and {} more", stat.files.len() - FILE_ROWS))
                            .into_any_element(),
                    );
                }
                rows
            }
            _ => Vec::new(),
        };
        let busy = state == Some(crate::app::bot_sessions::LaunchedState::Working)
            || state == Some(crate::app::bot_sessions::LaunchedState::Input);
        let can_keep = race.kept.is_none() && !busy && !self.races.keeping.contains(&race.id);
        let keep_tip = if race.kept.is_some() {
            "This race already kept an entrant"
        } else if busy {
            "Wait for this entrant to finish"
        } else {
            "Merge this entrant's branch into the base branch"
        };
        let (open_id, review_id, keep_id) = (id.clone(), id.clone(), id.clone());
        let race_id = race.id.clone();
        let open = app_callback(cx, move |this, cx| this.open_launched_session(&open_id, cx));
        let review = app_callback(cx, move |this, cx| {
            this.open_session_changes(&review_id, None, cx)
        });
        let keep = app_callback(cx, move |this, cx| {
            this.races.confirm_keep = Some((race_id.clone(), keep_id.clone()));
            this.redraw_regions(&[Region::FilePane], cx);
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(px(10.0))
            .border_1()
            .border_color(if kept {
                Status::Done.color(fg)
            } else {
                fg.fill(Fill::Strong)
            })
            .child(
                div()
                    .flex_none()
                    .p_2()
                    .border_b_1()
                    .border_color(fg.fill(Fill::Line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(HarnessIcon::new(entrant.harness.clone()).size(px(16.0)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(Text::Base.px())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(fg)
                                    .child(model),
                            )
                            .child(crate::ui::launched_session::state_icon(state, cx))
                            .child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .text_color(fg.ink(Ink::Secondary))
                                    .child(if kept {
                                        "Kept"
                                    } else {
                                        state.map_or("Missing", |s| s.label())
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .mt_1()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(Icon::new(IconName::GitBranch).size(IconSize::Xs))
                            .child(div().min_w_0().truncate().child(branch)),
                    )
                    .child(div().mt_1().text_size(Text::Sm.px()).child(counts)),
            )
            .child(
                div()
                    .id(("race-files", ix))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .py_1()
                    .children(files),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_1()
                    .p_2()
                    .border_t_1()
                    .border_color(fg.fill(Fill::Line))
                    .child(
                        Button::new(("race-open", ix), "Open")
                            .icon(IconName::MessageSquare)
                            .variant(ButtonVariant::Ghost)
                            .size(ControlSize::Sm)
                            .on_click(move |_, window, cx| open(window, cx)),
                    )
                    .child(
                        Button::new(("race-review", ix), "Review")
                            .icon(IconName::GitBranch)
                            .variant(ButtonVariant::Ghost)
                            .size(ControlSize::Sm)
                            .on_click(move |_, window, cx| review(window, cx)),
                    )
                    .child(
                        div()
                            .id(("race-keep-tip", ix))
                            .tooltip(Tooltip::text(keep_tip))
                            .child(
                                Button::new(("race-keep", ix), "Keep")
                                    .icon(IconName::GitMerge)
                                    .variant(ButtonVariant::Primary)
                                    .size(ControlSize::Sm)
                                    .disabled(!can_keep)
                                    .loading_with(
                                        self.races.keeping.contains(&race.id),
                                        crate::ui::spinner::loading_icon,
                                    )
                                    .on_click(move |_, window, cx| keep(window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Keep's confirmation, over the file pane while it waits.
    pub(crate) fn render_race_keep_confirm(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (race_id, session) = self.races.confirm_keep.clone()?;
        let race = self.races.book.get(&race_id)?;
        let entrant = race.entrant(&session)?;
        let model = crate::harness::catalog::display_label(&entrant.harness, &entrant.model);
        let branch = self
            .entrant_checkout(entrant)
            .map_or_else(|| "its branch".to_string(), |(_, branch)| branch);
        let base = race
            .base_branch
            .clone()
            .unwrap_or_else(|| "the base branch".into());
        let mut message = format!(
            "Merges {branch} into {base} in {}. Its uncommitted work is committed on {branch} \
             first. Nothing changes if {base} is not checked out there or has uncommitted \
             changes, or if the merge conflicts.",
            folder_name(&race.project)
        );
        let others = race.entrants.len().saturating_sub(1);
        if self.races.remove_others && others > 0 {
            message.push_str(&format!(
                " The other {others} worktree{} {} removed, stopping their agents and losing \
                 any uncommitted work there; their threads and branches stay.",
                if others == 1 { "" } else { "s" },
                if others == 1 { "is" } else { "are" },
            ));
        }
        let close = app_callback(cx, |this, cx| {
            this.races.confirm_keep = None;
            this.redraw_regions(&[Region::FilePane], cx);
        });
        // The dialog's close runs before its confirm: the pick goes along.
        let keep = app_callback(cx, move |this, cx| {
            this.confirm_race_keep(&race_id, &session, cx)
        });
        let dialog = ConfirmDialog::new(
            "race-keep-confirm",
            format!("Keep {model}?"),
            message,
            close,
        )
        .confirm("Keep")
        .on_confirm(keep);
        Some(if self.races.remove_others && others > 0 {
            dialog.destructive().into_any_element()
        } else {
            dialog.into_any_element()
        })
    }
}

impl BenCodeApp {
    /// Under a Bot's turn, beside its launch cards: one card per race those
    /// launches run in, opening the race's tab.
    pub(crate) fn race_cards(
        &self,
        launches: &[crate::app::bot_sessions::SpawnedSession],
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let fg = cx.theme().colors.fg;
        let mut seen = std::collections::HashSet::new();
        launches
            .iter()
            .filter_map(|launch| self.races.book.of_session(&launch.session_id))
            .filter(|race| seen.insert(race.id.clone()))
            .map(|race| {
                let id = race.id.clone();
                let open = app_callback(cx, move |this, cx| this.open_race(&id, cx));
                div()
                    .id(SharedString::from(format!("race-card-{}", race.id)))
                    .flex()
                    .flex_none()
                    .min_w_0()
                    .max_w(px(384.0))
                    .items_center()
                    .gap(px(10.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(fg.fill(Fill::Strong))
                    .py(px(6.0))
                    .px_3()
                    .cursor_pointer()
                    .hover(move |s| s.border_color(fg.opacity(0.2)).bg(fg.fill(Fill::Hover)))
                    .tooltip(Tooltip::text("Compare the entrants side by side"))
                    .on_click(move |_, window, cx| open(window, cx))
                    .child(
                        Icon::new(IconName::Columns2)
                            .size(IconSize::Sm)
                            .color(fg.ink(Ink::Secondary)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(Text::Md.px())
                            .text_color(fg)
                            .child(format!("Compare {} entrants", race.entrants.len())),
                    )
                    .into_any_element()
            })
            .collect()
    }
}
