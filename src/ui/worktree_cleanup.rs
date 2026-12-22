//! The "Clean up worktrees" dialog of Settings › Worktrees (BenCode's
//! own): the project's old agent worktrees, ticked unless they are unsafe
//! to remove, and how long one must have gone unused. State and logic:
//! `app/worktree_cleanup.rs`.

use bencode_ui::buttons::{Button, ButtonVariant};
use bencode_ui::data_display::{Badge, Tone};
use bencode_ui::forms::{Checkbox, Choice, Select};
use bencode_ui::overlays::Dialog;
use bencode_ui::theme::ActiveTheme;
use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
};

use crate::app::BenCodeApp;
use crate::app::now_ms;
use crate::app::worktree_cleanup::{AGE_CHOICES, Candidate, Verdict, picks};
use crate::ui::app_callback::{app_callback, app_callback_with, on_value};
use crate::ui::automations::format::ago_text;
use crate::ui::scale::px;
use crate::ui::sidebar_popovers::pretty_path;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

fn days(n: u32) -> String {
    format!("{n} {}", if n == 1 { "day" } else { "days" })
}

fn folder_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

impl BenCodeApp {
    /// One candidate: a tick (or why it is skipped), its folder, branch
    /// and last use.
    fn cleanup_row(
        &self,
        ix: usize,
        candidate: &Candidate,
        ticked: bool,
        locked: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let fg = cx.theme().colors.fg;
        let when = match (candidate.verdict, candidate.last_active) {
            (Verdict::Prune, _) => "Folder already gone".to_string(),
            (_, Some(at)) => format!("Last used {}", ago_text(at, now_ms())),
            (_, None) => "Never used".to_string(),
        };
        let lead = match candidate.verdict {
            Verdict::Skip(skip) => Badge::new(skip.reason())
                .tone(Tone::Warning)
                .into_any_element(),
            Verdict::Remove | Verdict::Prune => {
                let path = candidate.path.clone();
                let tick = app_callback_with(cx, move |this, on: bool, cx| {
                    this.tick_worktree_cleanup(&path, on, cx)
                });
                let mut check =
                    Checkbox::new(SharedString::from(format!("worktree-cleanup-{ix}")), ticked);
                if !locked {
                    check = check.on_change(move |on, window, cx| tick(on, window, cx));
                }
                check.into_any_element()
            }
        };
        gpui::component::h_flex()
            .gap(px(10.0))
            .py(px(6.0))
            .child(div().flex_none().child(lead))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(Text::Base.px())
                            .text_color(fg.ink(Ink::Body))
                            .truncate()
                            .child(folder_name(&candidate.path)),
                    )
                    .child(
                        div()
                            .text_size(Text::Sm.px())
                            .text_color(fg.ink(Ink::Muted))
                            .truncate()
                            .child(format!("{} · {when}", candidate.branch)),
                    ),
            )
            .into_any_element()
    }

    pub fn render_worktree_cleanup(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let cleanup = self.worktree_cleanup.as_ref()?;
        let page = &self.worktrees_page;
        let fg = cx.theme().colors.fg;
        let running = cleanup.run.is_some();
        let survey = self.worktree_cleanup_survey(cx);
        let remove = survey
            .as_ref()
            .map_or_else(Vec::new, |survey| picks(survey, &cleanup.unchecked));

        let age = Select::new(
            "worktree-cleanup-age",
            AGE_CHOICES.map(|n| Choice::new(n.to_string(), days(n))),
        )
        .selected(cleanup.max_age_days.to_string())
        .disabled(running)
        .on_change(on_value(cx, |this, value, cx| {
            if let Ok(days) = value.parse() {
                this.set_worktree_cleanup_age(days, cx)
            }
        }));
        let age_row = gpui::component::h_flex()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .text_size(Text::Base.px())
                    .text_color(fg.ink(Ink::Body))
                    .child("Not used for at least"),
            )
            .child(div().w(px(140.0)).child(age));

        let mut list = div()
            .rounded(px(8.0))
            .border_1()
            .border_color(fg.fill(Fill::Strong))
            .px_3()
            .py_1();
        let quiet = |text: String| {
            div()
                .py(px(6.0))
                .text_size(Text::Base.px())
                .text_color(fg.ink(Ink::Muted))
                .child(text)
                .into_any_element()
        };
        match (&survey, &page.load_error) {
            (None, Some(error)) => {
                list = list.child(
                    div()
                        .py(px(6.0))
                        .child(gpui::component::alert::Alert::error(
                            "worktree-cleanup-load-error",
                            format!("Could not list worktrees: {error}"),
                        )),
                )
            }
            (None, None) => {
                list = list.child(
                    gpui::component::h_flex()
                        .gap_2()
                        .py(px(6.0))
                        .child(crate::ui::spinner::ring(
                            bencode_ui::theme::IconSize::Md,
                            cx,
                        ))
                        .child(
                            div()
                                .py(px(6.0))
                                .text_size(Text::Base.px())
                                .text_color(fg.ink(Ink::Muted))
                                .child(gpui::component::live_region::LiveRegion::new(
                                    "worktree-cleanup-loading",
                                    "Loading worktrees…",
                                )),
                        ),
                )
            }
            (Some(survey), _) if survey.candidates.is_empty() => {
                list = list.child(quiet(format!(
                    "No agent worktree has gone unused for {}.",
                    days(cleanup.max_age_days)
                )))
            }
            (Some(survey), _) => {
                for (ix, candidate) in survey.candidates.iter().enumerate() {
                    let ticked = !cleanup.unchecked.contains(&candidate.path);
                    list = list.child(self.cleanup_row(ix, candidate, ticked, running, cx));
                }
            }
        }
        let recent = survey.as_ref().map_or(0, |s| s.recent);

        let body = gpui::component::v_flex()
            .gap_3()
            .child(
                div()
                    .text_size(Text::Base.px())
                    .text_color(fg.ink(Ink::Secondary))
                    .child(format!(
                        "Removes the worktrees agents made in {} (branches named mc/…) that nobody \
                         has worked in lately. Their branches, commits and threads are kept; pick a \
                         branch or worktree in a thread to continue it. Worktrees with uncommitted \
                         changes are never removed.",
                        pretty_path(&page.project)
                    )),
            )
            .child(age_row)
            .child(list)
            .when(recent > 0, |el| {
                el.child(
                    div()
                        .text_size(Text::Sm.px())
                        .text_color(fg.ink(Ink::Muted))
                        .child(match recent {
                            1 => "1 agent worktree used more recently is kept.".to_string(),
                            n => format!("{n} agent worktrees used more recently are kept."),
                        }),
                )
            })
            .children((!cleanup.errors.is_empty()).then(|| {
                gpui::component::alert::Alert::error(
                    "worktree-cleanup-errors",
                    cleanup.errors.join("\n"),
                )
            }));

        let label = match &cleanup.run {
            Some(run) if run.done < run.total => {
                format!("Removing {} of {}…", run.done + 1, run.total)
            }
            Some(_) => "Cleaning up…".to_string(),
            None => match remove.len() {
                1 => "Remove 1 worktree".to_string(),
                n => format!("Remove {n} worktrees"),
            },
        };
        let can_run = !running && !page.refreshing_after_failure && !remove.is_empty();
        let close = app_callback(cx, |this, cx| this.close_worktree_cleanup(cx));
        let confirm = app_callback(cx, |this, cx| this.confirm_worktree_cleanup(cx));
        let dialog = Dialog::new("worktree-cleanup", "Clean up worktrees", close)
            .child(body)
            .action(move |close| {
                Button::new("worktree-cleanup-cancel", "Cancel")
                    .variant(ButtonVariant::Ghost)
                    .disabled(running)
                    .on_click(move |_, window, cx| close(window, cx))
            })
            .action(move |_| {
                Button::new("worktree-cleanup-confirm", label)
                    .variant(ButtonVariant::Danger)
                    .disabled(!can_run)
                    .on_click(move |_, window, cx| confirm(window, cx))
            });
        Some(dialog.into_any_element())
    }
}
