use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement,
    RenderOnce, SharedString, Styled, Window, div, prelude::*,
};

use super::TextInput;
use super::select::field_frame;
use crate::i18n;
use crate::{
    buttons::IconButton,
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
};

/// A text field's frame: border, focus, and room for things before and after.
#[derive(IntoElement)]
pub struct Input {
    state: Entity<TextInput>,
    size: ControlSize,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    clearable: bool,
    invalid: bool,
    quiet: bool,
    least: Option<SharedString>,
}

impl Input {
    pub fn new(state: &Entity<TextInput>) -> Self {
        Self {
            state: state.clone(),
            size: ControlSize::default(),
            prefix: None,
            suffix: None,
            clearable: false,
            invalid: false,
            quiet: false,
            least: None,
        }
    }

    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }

    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }

    /// Holds room to show `text` whole.
    pub fn least(mut self, text: impl Into<SharedString>) -> Self {
        self.least = Some(text.into());
        self
    }

    /// Draws the frame in the danger tone.
    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    /// No frame until hovered or focused (`field_frame`); an invalid one
    /// still shows.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }
}

pub(crate) fn text_size(size: ControlSize) -> TextSize {
    match size {
        ControlSize::Sm => TextSize::Sm,
        ControlSize::Md => TextSize::Base,
        ControlSize::Lg => TextSize::Md,
    }
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let input = self.state.read(cx);
        let focus = input.focus().clone();
        let (focused, empty, multi, disabled) = (
            focus.is_focused(window),
            input.is_empty(),
            input.is_multi_line(),
            input.is_disabled(),
        );
        let theme = cx.theme();
        let colors = &theme.colors;
        let border = if self.invalid {
            colors.danger
        } else if focused {
            colors.focus
        } else {
            colors.border_strong
        };
        let quiet = self.quiet && !self.invalid;
        let (state, clear_id) = (self.state.clone(), self.state.entity_id());
        div()
            .debug_selector(|| "input-root".into())
            .id(("input-frame", clear_id))
            .flex()
            .gap_2()
            .px(theme.control_padding(self.size))
            .map(|frame| {
                if multi {
                    frame.items_start().py_1p5()
                } else {
                    frame.items_center().h(theme.control_height(self.size))
                }
            })
            .rounded(theme.radius(Radius::Md))
            .map(|frame| {
                if quiet {
                    field_frame(frame, focused, disabled, true, cx)
                } else {
                    frame.border_1().border_color(border).bg(if disabled {
                        colors.sunken
                    } else {
                        colors.surface
                    })
                }
            })
            .text_size(theme.text_size(text_size(self.size)))
            .text_color(if disabled {
                colors.fg_disabled
            } else {
                colors.fg
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            .children(self.prefix)
            .child(
                div()
                    .debug_selector(|| "input-text".into())
                    .flex_1()
                    .min_w_0()
                    .child(self.state)
                    // A strut keeps the frame's inset to type in.
                    .child(
                        div()
                            .px(theme.control_padding(self.size))
                            .border_x_1()
                            .h_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .children(self.least),
                    ),
            )
            .when(self.clearable && !empty && !disabled, |frame| {
                frame.child(
                    IconButton::new(("input-clear", clear_id), IconName::CircleX)
                        .size(ControlSize::Sm)
                        .tooltip(i18n::text(cx, "input.clear", &[]))
                        .on_click(move |_, window, cx| {
                            state.update(cx, |input, cx| input.set_text("", cx));
                            window.focus(&state.read(cx).focus().clone(), cx);
                        }),
                )
            })
            .children(self.suffix)
    }
}

/// Single-line Kit fields with windowless updates. Dropping the editor on reset also discards
/// undo history and password visibility, even from a windowless job callback.
pub struct KitField {
    placeholder: SharedString,
    placeholder_dirty: bool,
    secret: bool,
    limit: Option<usize>,
    /// The app is setting the value: the limit holds for typing alone.
    setting: Rc<Cell<bool>>,
    focus_pending: bool,
    framed: bool,
    pending: Option<SharedString>,
    editor: Option<(
        Entity<gpui::component::input::InputState>,
        gpui::Subscription,
    )>,
}

impl gpui::EventEmitter<super::InputEvent> for KitField {}

impl KitField {
    pub fn new(placeholder: &'static str, secret: bool) -> Self {
        Self {
            placeholder: placeholder.into(),
            placeholder_dirty: false,
            secret,
            limit: None,
            setting: Rc::default(),
            focus_pending: false,
            framed: true,
            pending: None,
            editor: None,
        }
    }

    /// The containing row already draws the background, border and padding.
    pub fn inline(mut self) -> Self {
        self.framed = false;
        self
    }

    /// The most characters typing can reach. A longer value the app sets still
    /// shows whole, and can be cut down.
    pub fn max_len(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn request_focus(&mut self, cx: &mut gpui::Context<Self>) {
        self.focus_pending = true;
        cx.notify();
    }

    pub fn set_placeholder(
        &mut self,
        value: impl Into<SharedString>,
        cx: &mut gpui::Context<Self>,
    ) {
        let next = value.into();
        if next != self.placeholder {
            self.placeholder = next;
            self.placeholder_dirty = true;
            cx.notify();
        }
    }

    pub fn value(&self, cx: &App) -> SharedString {
        if let Some(value) = &self.pending {
            return value.clone();
        }
        self.editor
            .as_ref()
            .map(|(editor, _)| editor.read(cx).value())
            .unwrap_or_default()
    }

    /// Directory listings can land without a Window. Expose the latest
    /// value immediately, then update the focused editor at the next render.
    pub fn set_value(&mut self, value: impl Into<SharedString>, cx: &mut gpui::Context<Self>) {
        self.pending = Some(value.into());
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut gpui::Context<Self>) {
        self.pending = None;
        self.placeholder_dirty = false;
        self.editor = None;
        self.focus_pending = false;
        cx.notify();
    }
}

/// `field`, where a paste past `max` characters fills what is left. Kit's own
/// limit, `validate`, drops such a paste whole and says nothing.
pub fn paste_to_fit(
    editor: &Entity<gpui::component::input::InputState>,
    max: usize,
    field: impl IntoElement,
) -> gpui::Div {
    let editor = editor.clone();
    div().w_full().child(field).capture_action(
        move |_: &gpui::component::input::Paste, window, cx| {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return;
            };
            let state = editor.read(cx);
            let kept = state.value().chars().count() - state.selected_value().chars().count();
            let room = max.saturating_sub(kept);
            if text.chars().count() <= room {
                return;
            }
            cx.stop_propagation();
            let line = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            let fits: String = line.chars().take(room).collect();
            log::info!("input: a paste cut to the {room} characters left");
            if !fits.is_empty() {
                editor.update(cx, |editor, cx| editor.replace(fits, window, cx));
            }
        },
    )
}

/// `field`, a text area where Tab moves on as in any other field, not indents.
pub fn tab_moves_on(field: impl IntoElement) -> gpui::Div {
    use crate::primitives::{FocusNext, FocusPrev};
    use gpui::component::input::{IndentInline, OutdentInline};
    div()
        .w_full()
        .child(field)
        .capture_action(|_: &IndentInline, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(FocusNext), cx);
        })
        .capture_action(|_: &OutdentInline, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(FocusPrev), cx);
        })
}

impl gpui::Render for KitField {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::component::input::{Input, InputContentType, InputEvent, InputState};
        let created = self.editor.is_none();
        let (editor, _) = self.editor.get_or_insert_with(|| {
            let state = cx.new(|cx| {
                let input = InputState::new(window, cx)
                    .placeholder(self.placeholder.clone())
                    .masked(self.secret);
                match self.limit {
                    Some(max) => {
                        let setting = self.setting.clone();
                        input.validate(move |text, _| setting.get() || text.chars().count() <= max)
                    }
                    None => input,
                }
            });
            let subscription = cx.subscribe(&state, |_, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => cx.emit(super::InputEvent::Submit),
                InputEvent::Change => cx.emit(super::InputEvent::Changed),
                InputEvent::Blur => cx.emit(super::InputEvent::Blur),
                InputEvent::Focus => cx.emit(super::InputEvent::Focus),
            });
            (state, subscription)
        });
        if created {
            self.placeholder_dirty = false;
        } else if std::mem::take(&mut self.placeholder_dirty) {
            let next = self.placeholder.clone();
            editor.update(cx, |input, cx| input.set_placeholder(next, window, cx));
        }
        if let Some(value) = self.pending.take() {
            // Kit keeps the old text when the new one fails validation, and the
            // app would save it as the new one's.
            self.setting.set(true);
            editor.update(cx, |input, cx| input.set_value(value, window, cx));
            self.setting.set(false);
        }
        if std::mem::take(&mut self.focus_pending) {
            editor.update(cx, |input, cx| input.focus(window, cx));
        }
        let field = Input::new(editor)
            .appearance(self.framed)
            .when(self.secret, |input| {
                input
                    .content_type(InputContentType::Password)
                    .prefix(
                        Icon::new(IconName::Lock)
                            .size(IconSize::Sm)
                            .color(cx.theme().colors.fg_subtle),
                    )
                    .mask_toggle()
            });
        match self.limit {
            Some(max) => paste_to_fit(editor, max, field).into_any_element(),
            None => field.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::KitField;
    use gpui::Styled as _;
    use gpui::{AppContext as _, TestAppContext};

    #[gpui::test]
    fn pending_focus_and_unicode_limit_apply_to_the_new_editor(cx: &mut TestAppContext) {
        use gpui::{EntityInputHandler as _, Focusable as _};
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("", false).max_len(3));
        field.update(cx, |field, cx| {
            field.set_placeholder("Bot", cx);
            field.set_value("🌱é", cx);
            field.request_focus(cx);
        });
        cx.run_until_parked();
        let editor = field.read_with(cx, |field, _| field.editor.as_ref().unwrap().0.clone());
        cx.update(|window, cx| {
            assert!(editor.read(cx).focus_handle(cx).is_focused(window));
            editor.update(cx, |input, cx| {
                input.replace_text_in_range(Some(3..3), "ệ", window, cx);
                input.replace_text_in_range(Some(4..4), "z", window, cx);
            });
            assert_eq!(field.read(cx).value(cx).as_str(), "🌱éệ");
        });
    }

    #[gpui::test]
    fn a_value_past_the_limit_replaces_the_one_before(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("", false).max_len(5));
        field.update(cx, |field, cx| field.set_value("short", cx));
        cx.run_until_parked();
        field.update(cx, |field, cx| field.set_value("a long fact", cx));
        cx.run_until_parked();
        let editor = field.read_with(cx, |field, _| field.editor.as_ref().unwrap().0.clone());
        cx.update(|window, cx| {
            assert_eq!(field.read(cx).value(cx).as_str(), "a long fact");
            // It can be cut down, and the limit holds again from there.
            editor.update(cx, |input, cx| {
                input.replace_text_in_range(Some(4..11), "", window, cx);
                input.replace_text_in_range(Some(4..4), "xyz", window, cx);
            });
            assert_eq!(field.read(cx).value(cx).as_str(), "a lo");
        });
    }

    #[gpui::test]
    fn a_long_paste_fills_what_is_left(cx: &mut TestAppContext) {
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("", false).max_len(6));
        field.update(cx, |field, cx| {
            field.set_value("ab", cx);
            field.request_focus(cx);
        });
        cx.run_until_parked();
        let paste = |text: &str, cx: &mut gpui::VisualTestContext| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
            cx.dispatch_action(gpui::component::input::Paste);
            field.read_with(cx, |field, cx| field.value(cx).to_string())
        };
        cx.simulate_keystrokes("end");
        assert_eq!(paste("ệ\n🌱 long", cx), "abệ 🌱 ");
        assert_eq!(paste("more", cx), "abệ 🌱 ");
        // What is selected makes room.
        cx.dispatch_action(gpui::component::input::SelectAll);
        assert_eq!(paste("replaced", cx), "replac");
    }

    #[gpui::test]
    fn tab_leaves_a_text_area_that_is_part_of_a_form(cx: &mut TestAppContext) {
        use crate::primitives::FocusScope;
        use gpui::component::input::{Textarea, TextareaState};
        use gpui::{Focusable as _, ParentElement as _};
        struct Form(
            gpui::Entity<TextareaState>,
            gpui::FocusHandle,
            gpui::FocusHandle,
        );
        impl gpui::Render for Form {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use gpui::InteractiveElement as _;
                FocusScope::new(&self.1)
                    .child(super::tab_moves_on(Textarea::new(&self.0)))
                    .child(gpui::div().track_focus(&self.2).size(gpui::px(16.0)))
            }
        }
        cx.update(crate::init_for_tests);
        let (form, cx) = cx.add_window_view(|window, cx| {
            Form(
                cx.new(|cx| TextareaState::new(window, cx)),
                cx.focus_handle(),
                cx.focus_handle().tab_stop(true),
            )
        });
        let (area, next) = form.read_with(cx, |form, _| (form.0.clone(), form.2.clone()));
        cx.update(|window, cx| window.focus(&area.read(cx).focus_handle(cx), cx));
        cx.run_until_parked();
        cx.simulate_input("fix");
        cx.simulate_keystrokes("tab");
        assert_eq!(
            area.read_with(cx, |area, _| area.value().to_string()),
            "fix"
        );
        assert!(cx.update(|window, _| next.is_focused(window)));
    }

    #[gpui::test]
    fn folder_listing_updates_the_existing_editor(cx: &mut TestAppContext) {
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("Path", false));
        cx.run_until_parked();
        let editor = field.read_with(cx, |field, _| field.editor.as_ref().unwrap().0.clone());
        field.update(cx, |field, cx| {
            field.set_value("/old", cx);
            field.set_value("/src/Việt", cx);
            assert_eq!(field.value(cx).as_str(), "/src/Việt");
        });
        cx.run_until_parked();
        editor.read_with(cx, |input, _| {
            assert_eq!(input.value().as_str(), "/src/Việt")
        });
    }

    #[gpui::test]
    fn kit_field_commits_vietnamese_composition_after_an_emoji(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("Name", false));
        cx.run_until_parked();
        let editor = field.read_with(cx, |field, _| field.editor.as_ref().unwrap().0.clone());
        cx.update(|window, cx| {
            editor.update(cx, |input, cx| {
                input.set_value("🌱 ", window, cx);
                input.replace_and_mark_text_in_range(Some(3..3), "Vie", None, window, cx);
                input.replace_and_mark_text_in_range(None, "Việ", None, window, cx);
                input.replace_text_in_range(None, "Việt", window, cx);
            });
            assert_eq!(field.read(cx).value(cx).as_str(), "🌱 Việt");
        });
    }

    #[gpui::test]
    fn a_reset_connection_field_discards_the_editor_and_rehides_secrets(cx: &mut TestAppContext) {
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("Token", true));
        cx.run_until_parked();
        let original = field.read_with(cx, |field, _| field.editor.as_ref().unwrap().0.clone());
        cx.update(|window, cx| {
            original.update(cx, |editor, cx| {
                editor.set_masked(false, window, cx);
                editor.set_value("sample", window, cx);
            });
            assert_eq!(field.read(cx).value(cx).as_str(), "sample");
            field.update(cx, |field, cx| field.clear(cx));
            assert!(field.read(cx).value(cx).is_empty());
        });
        cx.run_until_parked();
        field.read_with(cx, |field, cx| {
            let fresh = &field.editor.as_ref().unwrap().0;
            assert_ne!(fresh.entity_id(), original.entity_id());
            assert!(fresh.read(cx).context_menu_capabilities().is_masked());
            assert!(fresh.read(cx).value().is_empty());
        });
    }

    #[gpui::test]
    fn set_placeholder_keeps_the_live_editor_and_focus(cx: &mut TestAppContext) {
        use gpui::Focusable as _;
        crate::forms::tests::setup(cx);
        let (field, cx) = cx.add_window_view(|_, _| KitField::new("First", false));
        cx.run_until_parked();
        let original = field.read_with(cx, |field, _| field.editor.as_ref().unwrap().0.clone());
        cx.update(|window, cx| {
            original.update(cx, |editor, cx| {
                editor.set_value("hello", window, cx);
                editor.focus(window, cx);
            });
            field.update(cx, |field, cx| field.set_placeholder("Second", cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let current = &field.read(cx).editor.as_ref().unwrap().0;
            assert_eq!(current.entity_id(), original.entity_id());
            assert!(current.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(current.read(cx).value().as_str(), "hello");
        });
    }
}
