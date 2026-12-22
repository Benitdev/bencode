use std::rc::Rc;

use super::options::OnFlag;
use crate::theme::{ActiveTheme, TextSize};
use gpui::component::{Disableable, Sizable, Size};
use gpui::{App, ElementId, IntoElement, RenderOnce, SharedString, Window, prelude::*};

/// A controlled on-off switch.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    on: bool,
    label: Option<SharedString>,
    disabled: bool,
    on_change: Option<OnFlag>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, on: bool) -> Self {
        Self {
            id: id.into(),
            on,
            label: None,
            disabled: false,
            on_change: None,
        }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let control_name = crate::primitives::control_name(&self.id);
        gpui::component::switch::Switch::new(self.id)
            .when_some(control_name, |control, id| control.accessibility_id(id))
            .checked(self.on)
            .disabled(self.disabled)
            .with_size(Size::Small)
            .color(theme.colors.accent)
            .text_size(theme.text_size(TextSize::Base))
            .when_some(self.label, |row, label| row.label(label))
            .when_some(self.on_change, |row, change| {
                row.on_change(move |on, window, cx| change(*on, window, cx))
            })
    }
}
