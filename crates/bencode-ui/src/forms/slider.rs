mod spectrum;

use super::options::OnNumber;
use crate::{
    primitives::tab_stop,
    theme::{ActiveTheme, Elevation},
};
use gpui::base::{SliderIndicator, SliderThumb, SliderTrack};
use gpui::component::slider::{Slider as KitSlider, SliderEvent, SliderState};
use gpui::{
    App, ElementId, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
    prelude::*, relative,
};
use std::rc::Rc;

struct Binding {
    state: gpui::Entity<SliderState>,
    handler: Option<OnNumber>,
    _subscription: gpui::Subscription,
}

/// A value along a track. Drag the thumb, click the track, or use the arrow keys.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    value: f64,
    range: (f64, f64, f64),
    disabled: bool,
    spectrum: Option<(SharedString, SharedString)>,
    on_change: Option<OnNumber>,
}

impl Slider {
    pub fn new(id: impl Into<ElementId>, value: f64) -> Self {
        Self {
            id: id.into(),
            value,
            range: (0.0, 100.0, 1.0),
            disabled: false,
            spectrum: None,
            on_change: None,
        }
    }

    pub fn range(mut self, min: f64, max: f64) -> Self {
        assert!(min < max, "slider range {min}..{max} is empty");
        self.range.0 = min;
        self.range.1 = max;
        self
    }

    pub fn step(mut self, step: f64) -> Self {
        assert!(step > 0.0, "slider step {step} must be positive");
        self.range.2 = step;
        self
    }

    /// A luminous stepped track with a spoken name and value.
    pub fn spectrum(
        mut self,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        self.spectrum = Some((label.into(), value.into()));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(f64, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (id, value, on_change) = (self.id.clone(), self.value, self.on_change);
        let (min, max, step) = self.range;
        let create = || {
            SliderState::new()
                .min(min as f32)
                .max(max as f32)
                .step(step as f32)
                .default_value(value as f32)
        };
        let binding = window.use_keyed_state((id, "slider"), cx, |window, cx| {
            let state = cx.new(|_| create());
            let subscription = cx.subscribe_in(
                &state,
                window,
                |binding: &mut Binding, _, event: &SliderEvent, window, cx| {
                    if let SliderEvent::Change(next) = event
                        && let Some(handler) = &binding.handler
                    {
                        handler(f64::from(next.start()), window, cx);
                    }
                },
            );
            Binding {
                state,
                handler: None,
                _subscription: subscription,
            }
        });
        let state = binding.update(cx, |binding, _| {
            binding.handler = on_change;
            binding.state.clone()
        });
        let current = state.read(cx);
        if (
            current.min_value(),
            current.max_value(),
            current.step_value(),
        ) != (min as f32, max as f32, step as f32)
        {
            state.update(cx, |slider, _| {
                *slider = create();
            });
        } else if current.value().start() != value as f32 {
            state.update(cx, |slider, cx| slider.set_value(value as f32, window, cx));
        }
        let identifier = self.id.to_string();
        let Some((label, spoken)) = self.spectrum else {
            return KitSlider::new(&state)
                .accessibility_id(identifier)
                .disabled(self.disabled)
                .into_any_element();
        };
        // The animated thumb follows the spring. Kit measures the inset
        // indicator so dragging maps to exactly the same span as the rail.
        let focus = tab_stop((self.id.clone(), "low").into(), !self.disabled, window, cx);
        let motion = spectrum::motion(
            self.id,
            ((value - min) / (max - min)).clamp(0., 1.) as f32,
            window,
            cx,
        );
        let theme = cx.theme();
        let colors = &theme.colors;
        let thumb = theme.slider_thumb();
        let height = thumb + theme.slider_track();
        let stretch = thumb * (motion.velocity.abs() * 0.045).min(0.14);
        let width = thumb + stretch;
        let thumb_h = thumb - stretch * 0.18;
        let knob = SliderThumb::new(&state)
            .disabled(self.disabled)
            .absolute()
            .w(width)
            .h(thumb_h)
            .rounded_full()
            .bg(colors.on_media)
            .shadow(theme.elevation(Elevation::Raised))
            .when(focus.is_focused(window), |knob| {
                knob.border_1().border_color(colors.focus)
            })
            .left(relative(motion.at))
            .ml(width * -0.5)
            .top((height - thumb_h) * 0.5);
        let track = SliderTrack::new(&state)
            .disabled(self.disabled)
            .relative()
            .size_full()
            .when(!self.disabled, |track| track.cursor_pointer())
            .child(spectrum::rail(
                motion,
                ((max - min) / step).round() as usize,
                colors.accent,
                colors.on_media,
                colors.ink,
            ))
            .child(
                SliderIndicator::new(&state)
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(height * 0.5)
                    .right(height * 0.5)
                    .child(knob),
            );
        gpui::base::Slider::new(&state)
            .accessibility_id(identifier)
            .disabled(self.disabled)
            .track_focus(&focus)
            .accessibility_label(format!("{label}, {spoken}"))
            .flex_none()
            .h(height)
            .w_full()
            .when(self.disabled, |outer| outer.opacity(0.5))
            .child(track)
            .into_any_element()
    }
}
