//! The agent's clarifying questions (MonoCode `QuestionForm` +
//! `userQuestion.ts`): when Claude calls `AskUserQuestion`, a form sits on
//! top of the composer — one question at a time ("N of M"), options as
//! radio rows (checkboxes when several apply), an "Other" answer typed in,
//! Skip and Continue. ↑/↓ move, Enter or Space picks, 1–9 pick an option.

use std::collections::HashMap;

use bencode_ui::primitives::{Icon, IconName};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::*,
};

use crate::ui::scale::px;
use serde_json::{Map, Value};

use crate::app::BenCodeApp;
use crate::app::QUESTION_TOOL;
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// MonoCode `CUSTOM_OPTION_ID`.
const CUSTOM: &str = "__custom__";

#[derive(Clone, Debug, PartialEq)]
pub struct QuestionOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: String,
    pub header: Option<String>,
    pub prompt: String,
    pub multi_select: bool,
    pub allow_custom: bool,
    pub options: Vec<QuestionOption>,
}

fn text<'a>(rec: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| rec.get(*k)?.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn unique(seed: &str, used: &mut Vec<String>) -> String {
    let base = if seed.trim().is_empty() {
        "option"
    } else {
        seed.trim()
    };
    let mut next = base.to_string();
    let mut n = 2;
    while used.contains(&next) {
        next = format!("{base}:{n}");
        n += 1;
    }
    used.push(next.clone());
    next
}

fn is_other(option: &QuestionOption) -> bool {
    option.id == CUSTOM || option.label.trim().eq_ignore_ascii_case("other")
}

/// MonoCode `questionsFromUnknown`.
pub fn parse_questions(input: &Value) -> Vec<Question> {
    let raw = input
        .get("questions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut used = Vec::new();
    raw.iter()
        .enumerate()
        .filter_map(|(ix, rec)| {
            let prompt = text(rec, &["question", "prompt", "text", "header"]);
            let mut option_ids = Vec::new();
            let options: Vec<QuestionOption> = rec
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    if let Some(label) = o.as_str().map(str::trim).filter(|l| !l.is_empty()) {
                        return Some(QuestionOption {
                            id: unique(label, &mut option_ids),
                            label: label.to_string(),
                            description: None,
                        });
                    }
                    let label = text(o, &["label", "value", "text", "id"])?;
                    Some(QuestionOption {
                        id: unique(
                            text(o, &["id", "optionId", "value"]).unwrap_or(label),
                            &mut option_ids,
                        ),
                        label: label.to_string(),
                        description: text(o, &["description", "detail"]).map(String::from),
                    })
                })
                .collect();
            let allow_custom = match (rec.get("custom"), rec.get("allowCustom")) {
                (Some(Value::Bool(b)), _) | (_, Some(Value::Bool(b))) => *b,
                _ => {
                    options.iter().any(is_other)
                        || !(text(rec, &["prompt"]).is_some() && text(rec, &["question"]).is_none())
                }
            };
            if prompt.is_none() && options.is_empty() && !allow_custom {
                return None;
            }
            let header = text(rec, &["header", "title"]).map(String::from);
            let seed = text(rec, &["id"])
                .or(prompt)
                .map(String::from)
                .or_else(|| header.clone())
                .unwrap_or_else(|| format!("q{}", ix + 1));
            let flag = |k: &str| rec.get(k) == Some(&Value::Bool(true));
            Some(Question {
                id: unique(&seed, &mut used),
                prompt: prompt
                    .map(String::from)
                    .or_else(|| header.clone())
                    .unwrap_or_else(|| format!("Question {}", ix + 1)),
                header,
                multi_select: flag("multiSelect") || flag("allowMultiple") || flag("multiple"),
                allow_custom,
                options,
            })
        })
        .collect()
}

/// The options a question shows: its own, then "Other" when a typed answer
/// is allowed and no option is already one.
pub fn shown_options(question: &Question) -> Vec<QuestionOption> {
    let mut options = question.options.clone();
    if question.allow_custom && !options.iter().any(is_other) {
        options.push(QuestionOption {
            id: CUSTOM.into(),
            label: "Other".into(),
            description: None,
        });
    }
    options
}

/// What the user has chosen so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestionUi {
    pub request_id: String,
    pub current: usize,
    /// Highlighted option row.
    pub active: usize,
    pub answers: HashMap<String, Vec<String>>,
    pub custom: HashMap<String, String>,
}

/// MonoCode `questionIsComplete`.
pub fn is_complete(question: &Question, ui: &QuestionUi) -> bool {
    let picked = ui.answers.get(&question.id).cloned().unwrap_or_default();
    let typed = ui
        .custom
        .get(&question.id)
        .is_some_and(|c| !c.trim().is_empty());
    if picked.is_empty() {
        return question.allow_custom && typed;
    }
    let other_needs_text = picked.iter().any(|id| {
        shown_options(question)
            .iter()
            .any(|o| o.id == *id && is_other(o))
    });
    (question.multi_select || picked.len() == 1) && (!other_needs_text || typed)
}

/// MonoCode `askUserQuestionAllowInput`: the tool input with `answers`
/// keyed by question text (several picks joined by ", "). When the harness
/// asked for `structuredAnswers` (ACP elicitation), also includes exact
/// selected option ids and custom text per question id so labels containing
/// commas or mixed multi-select + Other answers survive lossless.
pub fn allow_input(input: &Value, questions: &[Question], ui: &QuestionUi) -> Value {
    let structured = input.get("structuredAnswers") == Some(&Value::Bool(true));
    let mut answers = Map::new();
    let mut selections = Map::new();
    for question in questions {
        let typed = ui
            .custom
            .get(&question.id)
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        let picked = ui.answers.get(&question.id).cloned().unwrap_or_default();
        let options = shown_options(question);
        let labels: Vec<String> = if picked.is_empty() {
            typed.clone().into_iter().collect()
        } else {
            picked
                .iter()
                .filter_map(|id| {
                    let option = options.iter().find(|o| o.id == *id)?;
                    if is_other(option) {
                        typed.clone()
                    } else {
                        Some(option.label.clone())
                    }
                })
                .collect()
        };
        if labels.is_empty() {
            continue;
        }
        let answer = if question.multi_select {
            labels.join(", ")
        } else {
            labels[0].clone()
        };
        answers.insert(question.prompt.clone(), Value::String(answer));
        if structured {
            let mut selected = Vec::new();
            let mut custom_used = None;
            if picked.is_empty() {
                custom_used = typed;
            } else {
                for id in &picked {
                    let Some(option) = options.iter().find(|o| o.id == *id) else {
                        continue;
                    };
                    if is_other(option) {
                        custom_used = typed.clone();
                    } else {
                        selected.push(Value::String(option.id.clone()));
                    }
                }
            }
            if !selected.is_empty() || custom_used.is_some() {
                let mut entry = Map::new();
                if !selected.is_empty() {
                    entry.insert("selected".into(), Value::Array(selected));
                }
                if let Some(custom) = custom_used {
                    entry.insert("custom".into(), Value::String(custom));
                }
                selections.insert(question.id.clone(), Value::Object(entry));
            }
        }
    }
    let mut out = Map::new();
    out.insert(
        "questions".into(),
        input.get("questions").cloned().unwrap_or(Value::Null),
    );
    out.insert("answers".into(), Value::Object(answers));
    if structured {
        out.insert("selections".into(), Value::Object(selections));
    }
    Value::Object(out)
}

impl BenCodeApp {
    /// The question the agent is waiting on in `session_id`, if any.
    pub fn pending_question(&self, session_id: &str) -> Option<(String, Vec<Question>, Value)> {
        let request = self.pending_permission_for(session_id)?;
        (request.tool == QUESTION_TOOL).then(|| {
            (
                request.request_id.clone(),
                parse_questions(&request.input),
                request.input.clone(),
            )
        })
    }

    /// The form state for the pending question, fresh for a new request.
    fn question_state(&self, session_id: &str, request_id: &str) -> QuestionUi {
        self.thread(session_id)
            .and_then(|thread| thread.question_ui.as_ref())
            .filter(|ui| ui.request_id == request_id)
            .cloned()
            .unwrap_or_else(|| QuestionUi {
                request_id: request_id.to_string(),
                ..Default::default()
            })
    }

    fn update_question(&mut self, session_id: &str, f: impl FnOnce(&mut QuestionUi, &[Question])) {
        let Some((request_id, questions, _)) = self.pending_question(session_id) else {
            return;
        };
        let mut ui = self.question_state(session_id, &request_id);
        f(&mut ui, &questions);
        self.thread_mut(session_id).question_ui = Some(ui);
    }

    /// The form's state while a question waits in `session_id` (the
    /// floating chat redraws when it changes).
    pub(crate) fn question_ui(&self, session_id: &str) -> Option<QuestionUi> {
        let (request_id, _, _) = self.pending_question(session_id)?;
        Some(self.question_state(session_id, &request_id))
    }

    /// What has been typed as the current question's "Other" answer.
    pub(crate) fn question_custom(&self, session_id: &str) -> String {
        let Some((request_id, questions, _)) = self.pending_question(session_id) else {
            return String::new();
        };
        let ui = self.question_state(session_id, &request_id);
        questions
            .get(ui.current)
            .and_then(|question| ui.custom.get(&question.id))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether the current question's "Other" row is picked, so its field shows.
    pub(crate) fn question_other_open(&self, session_id: &str) -> bool {
        let Some((request_id, questions, _)) = self.pending_question(session_id) else {
            return false;
        };
        let ui = self.question_state(session_id, &request_id);
        let Some(question) = questions.get(ui.current) else {
            return false;
        };
        let picked = ui.answers.get(&question.id);
        shown_options(question)
            .iter()
            .any(|o| is_other(o) && picked.is_some_and(|p| p.contains(&o.id)))
    }

    /// The "Other" answer typed for the current question.
    pub(crate) fn set_question_custom(
        &mut self,
        session_id: &str,
        typed: String,
        cx: &mut Context<Self>,
    ) {
        self.update_question(session_id, |ui, questions| {
            if let Some(question) = questions.get(ui.current) {
                ui.custom.insert(question.id.clone(), typed);
            }
        });
        cx.notify();
    }

    /// Picks option `id` of the current question (toggles when several
    /// apply). `focus_other` moves the keyboard to BenCode's own "Other"
    /// field; the floating chat has a field of its own.
    fn pick_option(
        &mut self,
        session_id: &str,
        expected_request_id: &str,
        id: &str,
        focus_other: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((request_id, _, _)) = self.pending_question(session_id) else {
            return;
        };
        if request_id != expected_request_id {
            return;
        }
        let is_custom_row = id == CUSTOM;
        self.update_question(session_id, |ui, questions| {
            let Some(question) = questions.get(ui.current) else {
                return;
            };
            let picked = ui.answers.entry(question.id.clone()).or_default();
            if question.multi_select {
                if let Some(at) = picked.iter().position(|p| p == id) {
                    picked.remove(at);
                } else {
                    picked.push(id.to_string());
                }
            } else {
                *picked = vec![id.to_string()];
            }
            if let Some(ix) = shown_options(question).iter().position(|o| o.id == id) {
                ui.active = ix;
            }
        });
        if is_custom_row && focus_other {
            let typed = self
                .thread(session_id)
                .and_then(|thread| thread.question_ui.as_ref())
                .and_then(|ui| {
                    let (_, questions, _) = self.pending_question(session_id)?;
                    ui.custom.get(&questions.get(ui.current)?.id).cloned()
                })
                .unwrap_or_default();
            self.question_custom_input
                .update(cx, |input, cx| input.set_text(typed, cx));
            crate::ui::composer::focus_later(
                gpui::Focusable::focus_handle(self.question_custom_input.read(cx), cx),
                cx,
            );
        }
        cx.notify();
    }

    /// The "Other" field changed.
    pub fn on_question_custom_changed(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.selected_session_id.clone() else {
            return;
        };
        let typed = self.question_custom_input.read(cx).text().to_string();
        self.set_question_custom(&session_id, typed, cx);
    }

    /// Continue: the next question, or the answers to the agent.
    pub fn continue_question(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.continue_question_from(session_id, None, true, cx);
    }

    /// Continue; `refocus` gives BenCode's prompt the keyboard once answered.
    fn continue_question_from(
        &mut self,
        session_id: &str,
        expected_request_id: Option<&str>,
        refocus: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((request_id, questions, input)) = self.pending_question(session_id) else {
            return;
        };
        if expected_request_id.is_some_and(|expected| expected != request_id) {
            return;
        }
        let mut ui = self.question_state(session_id, &request_id);
        let Some(question) = questions.get(ui.current) else {
            return;
        };
        if !is_complete(question, &ui) {
            return;
        }
        if ui.current + 1 < questions.len() {
            ui.current += 1;
            ui.active = 0;
            self.thread_mut(session_id).question_ui = Some(ui);
            self.question_custom_input
                .update(cx, |input, cx| input.set_text("", cx));
            cx.notify();
            return;
        }
        let answered = allow_input(&input, &questions, &ui);
        self.answer_question(session_id, &request_id, Some(answered), cx);
        if refocus && !self.question_focus_wanted {
            self.refocus_prompt(cx);
        }
    }

    /// MonoCode `skipCurrent`: this question goes unanswered and the form
    /// moves on; after the last one the agent gets the questions that were
    /// answered (or a skip when none were).
    /// `refocus` gives BenCode's prompt the keyboard once answered.
    fn skip_question(
        &mut self,
        session_id: &str,
        expected_request_id: &str,
        refocus: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((request_id, questions, input)) = self.pending_question(session_id) else {
            return;
        };
        if request_id != expected_request_id {
            return;
        }
        let mut ui = self.question_state(session_id, &request_id);
        if let Some(question) = questions.get(ui.current) {
            ui.answers.remove(&question.id);
            ui.custom.remove(&question.id);
        }
        if ui.current + 1 < questions.len() {
            ui.current += 1;
            ui.active = 0;
            self.thread_mut(session_id).question_ui = Some(ui);
            self.question_custom_input
                .update(cx, |input, cx| input.set_text("", cx));
            cx.notify();
            return;
        }
        let answered = questions.iter().any(|q| is_complete(q, &ui));
        let reply = answered.then(|| allow_input(&input, &questions, &ui));
        self.answer_question(session_id, &request_id, reply, cx);
        if refocus && !self.question_focus_wanted {
            self.refocus_prompt(cx);
        }
    }

    /// MonoCode's option keys, while the form holds focus.
    pub fn question_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(session_id) = self.selected_session_id.clone() else {
            return false;
        };
        let Some((request_id, questions, _)) = self.pending_question(&session_id) else {
            return false;
        };
        let ui = self.question_state(&session_id, &request_id);
        let Some(question) = questions.get(ui.current) else {
            return false;
        };
        let options = shown_options(question);
        let len = options.len().max(1);
        let reveal = |this: &mut Self, active: usize| {
            this.update_question(&session_id, |ui, _| ui.active = active);
            this.thread_mut(&session_id)
                .question_scroll
                .scroll_to_item(active);
        };
        match key {
            "down" | "up" => {
                let step = if key == "down" { 1 } else { len - 1 };
                reveal(self, (ui.active + step) % len);
            }
            "home" => reveal(self, 0),
            "end" => reveal(self, len - 1),
            // Enter picks the highlighted option (MonoCode); on the option
            // already picked it continues.
            "enter"
                if is_complete(question, &ui)
                    && !question.multi_select
                    && options.get(ui.active).is_some_and(|o| {
                        ui.answers
                            .get(&question.id)
                            .is_some_and(|picked| picked.contains(&o.id))
                    }) =>
            {
                self.continue_question_from(&session_id, Some(&request_id), true, cx)
            }
            "enter" | "space" => {
                if let Some(option) = options.get(ui.active) {
                    self.pick_option(&session_id, &request_id, &option.id.clone(), true, cx);
                }
            }
            digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() && digit != "0" => {
                let ix = (digit.as_bytes()[0] - b'1') as usize;
                if let Some(option) = options.get(ix) {
                    self.pick_option(&session_id, &request_id, &option.id.clone(), true, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// MonoCode `QuestionForm`, above the composer box.
    pub(super) fn render_question_form(
        &self,
        session_id: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let other = self.question_custom_input.clone().into_any_element();
        self.question_form(session_id, other, Some(&self.question_focus), false, cx)
    }

    /// The form itself, with `other` as its "Other" field; `floating` for
    /// the floating chat's (MonoCode answers questions in place there).
    pub(crate) fn question_form(
        &self,
        session_id: &str,
        other: AnyElement,
        focus: Option<&gpui::FocusHandle>,
        floating: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let mut other = Some(other);
        let (request_id, questions, _) = self.pending_question(session_id)?;
        let ui = self.question_state(session_id, &request_id);
        let question = questions.get(ui.current)?.clone();
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let options = shown_options(&question);
        let picked = ui.answers.get(&question.id).cloned().unwrap_or_default();
        let other_open = picked
            .iter()
            .any(|id| options.iter().any(|o| o.id == *id && is_other(o)));
        let complete = is_complete(&question, &ui);
        let title = question
            .header
            .clone()
            .unwrap_or_else(|| "Question".to_string());
        let (skip_sid, next_sid) = (session_id.to_string(), session_id.to_string());
        let (skip_req, next_req) = (request_id.clone(), request_id.clone());
        let rows = options.iter().enumerate().map(|(ix, option)| {
            let on = picked.contains(&option.id);
            let highlighted = ix == ui.active;
            let (sid, opt_req, id) = (
                session_id.to_string(),
                request_id.clone(),
                option.id.clone(),
            );
            let hover = fg.fill(Fill::Hover);
            let glyph = div()
                .mt_0p5()
                .size(px(14.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .map(|el| {
                    if question.multi_select {
                        el.rounded(px(3.0))
                    } else {
                        el.rounded_full()
                    }
                })
                .map(|el| {
                    if on {
                        el.bg(fg).border_color(fg).child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Xs)
                                .color(colors.bg),
                        )
                    } else {
                        el.border_color(fg.ink(Ink::Faint))
                    }
                });
            div()
                .id(SharedString::from(format!("question-opt-{ix}")))
                .flex()
                .items_start()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(px(6.0))
                .border_1()
                .cursor_pointer()
                .map(|el| {
                    if on || highlighted {
                        el.border_color(fg.opacity(if on { 0.35 } else { 0.2 }))
                            .bg(fg.fill(Fill::Strong))
                    } else {
                        el.border_color(fg.fill(Fill::Strong))
                            .hover(move |s| s.bg(hover))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_option(&sid, &opt_req, &id, !floating, cx)
                }))
                .child(glyph)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(Text::Md.px())
                                .text_color(fg)
                                .child(option.label.clone()),
                        )
                        .children(option.description.clone().map(|d| {
                            div()
                                .text_size(Text::Sm.px())
                                .text_color(fg.ink(Ink::Secondary))
                                .child(d)
                        })),
                )
        });
        let button_hover = fg.fill(Fill::Strong);
        Some(
            div()
                .px_1p5()
                .pb_1p5()
                .child(
                    div()
                        .id("question-form")
                        .when_some(focus, |el, focus| el.track_focus(focus))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(fg.fill(Fill::Strong))
                        .bg(fg.fill(Fill::Faint))
                        .px_3()
                        .py(px(10.0))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_size(Text::Sm.px())
                                .text_color(fg.ink(Ink::Secondary))
                                .child(
                                    Icon::new(IconName::MessageSquare)
                                        .size(IconSize::Xs)
                                        .color(fg.ink(Ink::Secondary)),
                                )
                                .child(div().min_w_0().truncate().child(title))
                                .when(questions.len() > 1, |el| {
                                    el.child(format!("{} of {}", ui.current + 1, questions.len()))
                                })
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .id("question-skip")
                                        .h(px(24.0))
                                        .px_1p5()
                                        .flex()
                                        .items_center()
                                        .rounded(px(6.0))
                                        .text_color(fg.ink(Ink::Secondary))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(button_hover))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.skip_question(&skip_sid, &skip_req, !floating, cx)
                                        }))
                                        .child("Skip"),
                                ),
                        )
                        .child(
                            div()
                                .text_size(Text::Md.px())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(question.prompt.clone()),
                        )
                        .when(question.multi_select, |el| {
                            el.child(
                                div()
                                    .text_size(Text::Sm.px())
                                    .text_color(fg.ink(Ink::Secondary))
                                    .child("Select all that apply"),
                            )
                        })
                        .child(
                            div()
                                .id("question-options")
                                .max_h(px(208.0))
                                .when_some(self.thread(session_id), |el, thread| {
                                    el.track_scroll(&thread.question_scroll)
                                })
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(rows),
                        )
                        .when(other_open, |el| {
                            el.child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(fg.fill(Fill::Bold))
                                    .bg(fg.fill(Fill::Hover))
                                    .text_size(Text::Md.px())
                                    .children(other.take()),
                            )
                        })
                        .child(
                            div().flex().justify_end().child(
                                div()
                                    .id("question-continue")
                                    .h(px(24.0))
                                    .px_2p5()
                                    .flex()
                                    .items_center()
                                    .rounded(px(6.0))
                                    .bg(fg)
                                    .text_color(colors.bg)
                                    .text_size(Text::Sm.px())
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(!complete, |el| el.opacity(0.4))
                                    .when(complete, |el| {
                                        el.cursor_pointer().on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                this.continue_question_from(
                                                    &next_sid,
                                                    Some(&next_req),
                                                    !floating,
                                                    cx,
                                                )
                                            },
                                        ))
                                    })
                                    .child("Continue"),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn input() -> Value {
        json!({ "questions": [
            { "question": "Which database?", "header": "Storage",
              "options": [{ "label": "SQLite", "description": "Local file" }, { "label": "Postgres" }] },
            { "question": "Which features?", "multiSelect": true,
              "options": [{ "label": "Auth" }, { "label": "Search" }] }
        ]})
    }

    #[test]
    fn claude_questions_parse_with_an_other_row() {
        let questions = parse_questions(&input());
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].header.as_deref(), Some("Storage"));
        assert_eq!(
            questions[0].options[0].description.as_deref(),
            Some("Local file")
        );
        assert!(questions[1].multi_select);
        let shown = shown_options(&questions[0]);
        assert_eq!(shown.last().unwrap().label, "Other");
    }

    #[test]
    fn answers_are_keyed_by_question_text() {
        let questions = parse_questions(&input());
        let mut ui = QuestionUi::default();
        ui.answers
            .insert(questions[0].id.clone(), vec!["Postgres".into()]);
        assert!(is_complete(&questions[0], &ui));
        ui.answers
            .insert(questions[1].id.clone(), vec!["Auth".into(), CUSTOM.into()]);
        assert!(!is_complete(&questions[1], &ui), "Other needs its text");
        ui.custom.insert(questions[1].id.clone(), "Billing".into());
        let sent = allow_input(&input(), &questions, &ui);
        assert_eq!(sent["answers"]["Which database?"], "Postgres");
        assert_eq!(sent["answers"]["Which features?"], "Auth, Billing");
        assert_eq!(sent["questions"], input()["questions"]);
        assert!(sent.get("selections").is_none());
    }

    #[test]
    fn structured_answers_keep_option_ids_and_custom_text_separately() {
        let raw = json!({
            "structuredAnswers": true,
            "questions": [
                {
                    "id": "q1",
                    "question": "Scope?",
                    "multiSelect": true,
                    "allowCustom": true,
                    "options": [
                        { "id": "1", "label": "Full UI (Titlebar, Navigator, Composer)" },
                        { "id": "2", "label": "Settings, Inbox, Notes" }
                    ]
                }
            ]
        });
        let questions = parse_questions(&raw);
        let mut ui = QuestionUi::default();
        ui.answers
            .insert("q1".into(), vec!["1".into(), CUSTOM.into()]);
        ui.custom.insert("q1".into(), "Terminal dock".into());
        let sent = allow_input(&raw, &questions, &ui);
        assert_eq!(sent["selections"]["q1"]["selected"], json!(["1"]));
        assert_eq!(sent["selections"]["q1"]["custom"], "Terminal dock");
    }
}
