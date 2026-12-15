use std::rc::Rc;

use super::{Choice, options::OnFlag};
use crate::theme::{ActiveTheme, TextSize};
use gpui::component::Disableable;
use gpui::{
    App, ElementId, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div,
    prelude::*,
};

/// A checkbox's state. `Mixed` is the dash for a parent whose children disagree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    #[default]
    Off,
    On,
    Mixed,
}

impl From<bool> for CheckState {
    fn from(on: bool) -> Self {
        if on { Self::On } else { Self::Off }
    }
}

/// A box that is on, off, or mixed, with an optional label beside it.
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    state: CheckState,
    label: Option<SharedString>,
    disabled: bool,
    on_change: Option<OnFlag>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>, state: impl Into<CheckState>) -> Self {
        Self {
            id: id.into(),
            state: state.into(),
            label: None,
            disabled: false,
            on_change: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Runs with the new value. Mixed and off both turn on.
    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        gpui::component::checkbox::Checkbox::new(self.id)
            .checked(self.state == CheckState::On)
            .indeterminate(self.state == CheckState::Mixed)
            .disabled(self.disabled)
            .gap_2()
            .text_size(cx.theme().text_size(TextSize::Base))
            .when_some(self.label, |row, label| {
                row.accessibility_label(label.clone()).child(
                    div()
                        .debug_selector(|| "checkbox-label".into())
                        .flex_1()
                        .min_w_0()
                        .child(label),
                )
            })
            .when_some(self.on_change, |row, change| {
                row.on_change(move |on, window, cx| change(*on, window, cx))
            })
    }
}

/// `selected` with `value` turned on or off, in choice order.
pub(crate) fn toggled(
    choices: &[Choice],
    selected: &[SharedString],
    value: &SharedString,
    on: bool,
) -> Vec<SharedString> {
    choices
        .iter()
        .map(|choice| &choice.value)
        .filter(|candidate| {
            if *candidate == value {
                on
            } else {
                selected.contains(candidate)
            }
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::SharedString;

    use super::{Choice, toggled};

    #[test]
    fn toggling_keeps_choice_order() {
        let choices = [
            Choice::new("a", "A"),
            Choice::new("b", "B"),
            Choice::new("c", "C"),
        ];
        let on = |values: &[&str]| {
            values
                .iter()
                .map(|v| SharedString::from(v.to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            toggled(&choices, &on(&["c"]), &"a".into(), true),
            on(&["a", "c"])
        );
        assert_eq!(
            toggled(&choices, &on(&["a", "c"]), &"a".into(), false),
            on(&["c"])
        );
    }
}
