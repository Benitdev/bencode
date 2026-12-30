use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, ElementId, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, RenderOnce, Role, SharedString,
    Stateful, Styled, Window, canvas, component::VirtualListScrollHandle, div, prelude::*,
    transparent_black,
};

use super::{
    Choice, Down, Enter, TextInput, Up,
    input::text_size,
    options::{OnValue, Pick, Popup, Run, step},
};
use crate::{
    data_display::Avatar,
    i18n,
    primitives::{Icon, IconName, tab_stop},
    theme::{ActiveTheme, AvatarSize, ControlSize, Fill, IconSize, Radius, Tone as _},
    typography::Ellipsis,
};

/// An open list's place and cursor, kept between frames.
#[derive(Default)]
pub(crate) struct Picker {
    pub open: bool,
    pub highlighted: usize,
    pub anchor: Bounds<Pixels>,
    scroll: Option<VirtualListScrollHandle>,
    sizes: Rc<Vec<gpui::Size<Pixels>>>,
    pub revealed: Option<usize>,
    /// What a long list is filtered by, typed while it is open.
    pub query: String,
    /// Staged multi-select values while the list is open (`commit_on_close`).
    pub draft: Option<Vec<SharedString>>,
}

/// Lists longer than this are filtered by typing while open (MonoCode
/// `SEARCHABLE_SELECT`).
pub(crate) const SEARCHABLE: usize = 8;

impl Picker {
    pub fn show(state: &Entity<Picker>, open: bool, highlighted: usize, cx: &mut App) {
        state.update(cx, |picker, cx| {
            if picker.open != open {
                picker.query.clear();
            }
            picker.open = open;
            picker.highlighted = highlighted;
            cx.notify();
        });
    }

    pub fn scroll(&mut self, searchable: bool) -> VirtualListScrollHandle {
        let scroll = self.scroll.get_or_insert_with(VirtualListScrollHandle::new);
        let target = self.open.then_some(self.highlighted);
        if target != self.revealed {
            if let Some(ix) = target {
                if searchable {
                    scroll.scroll_to_item(ix, gpui::ScrollStrategy::Nearest);
                } else {
                    scroll.base_handle().scroll_to_item(ix);
                }
            }
            self.revealed = target;
        }
        scroll.clone()
    }

    pub fn sizes(&mut self, count: usize, height: Pixels) -> Rc<Vec<gpui::Size<Pixels>>> {
        if self.sizes.len() != count || self.sizes.first().is_some_and(|s| s.height != height) {
            self.sizes = Rc::new(vec![gpui::size(gpui::px(0.0), height); count]);
        }
        self.sizes.clone()
    }
}

/// Sizes an invisible layer to its parent and records the bounds in `state`.
pub(crate) fn measure_anchor(state: Entity<Picker>) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            if state.read(cx).anchor != bounds {
                state.update(cx, |picker, _| picker.anchor = bounds);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Up, Down, Home and End over `rows` from `at`; `None` for other keys.
fn moved(event: &KeyDownEvent, rows: &[Choice], at: usize) -> Option<usize> {
    let last = rows.len().checked_sub(1)?;
    match event.keystroke.key.as_str() {
        "down" => Some(step(rows, at, 1)),
        "up" => Some(step(rows, at, -1)),
        "home" => Some(step(rows, last, 1)),
        "end" => Some(step(rows, 0, -1)),
        _ => None,
    }
}

/// The group a field's frame names, for what shows only while it is hovered.
pub(crate) const FIELD_GROUP: &str = "field";

/// The bordered box of a field that opens something: a select, a picker.
/// A quiet one shows its frame only while hovered or focused.
pub(crate) fn field_button<E: Styled + InteractiveElement + FluentBuilder>(
    field: E,
    focus: &FocusHandle,
    size: ControlSize,
    (disabled, quiet): (bool, bool),
    window: &Window,
    cx: &App,
) -> E {
    let theme = cx.theme();
    field
        .group(FIELD_GROUP)
        .track_focus(focus)
        .relative()
        .flex()
        .items_center()
        .gap_2()
        .h(theme.control_height(size))
        .px(theme.control_padding(size))
        .rounded(theme.radius(Radius::Md))
        .map(|field| field_frame(field, focus.is_focused(window), disabled, quiet, cx))
        .text_size(theme.text_size(text_size(size)))
        .when(!disabled, |field| field.cursor_pointer())
}

/// A field's border and fill; a quiet field's frame shows on focus only,
/// so a column of them reads as values rather than boxes. Hovered, it takes
/// the tonal fill rows and ghost controls take, not a frame.
pub(crate) fn field_frame<E: Styled + InteractiveElement + FluentBuilder>(
    field: E,
    focused: bool,
    disabled: bool,
    quiet: bool,
    cx: &App,
) -> E {
    let colors = &cx.theme().colors;
    let (strong, surface) = (colors.border_strong, colors.surface);
    let field = field.border_1();
    if !quiet {
        return field
            .border_color(if focused { colors.focus } else { strong })
            .bg(if disabled { colors.sunken } else { surface });
    }
    if focused {
        return field.border_color(colors.focus).bg(surface);
    }
    let hover = colors.fg.fill(Fill::Hover);
    field
        .border_color(transparent_black())
        .when(!disabled, |field| field.hover(move |s| s.bg(hover)))
}

/// A field's chevron; a quiet field's shows only while it is hovered.
pub(crate) fn field_chevron(quiet: bool, cx: &App) -> Div {
    div()
        .flex_none()
        .when(quiet, |el| {
            el.invisible().group_hover(FIELD_GROUP, |s| s.visible())
        })
        .child(
            Icon::new(IconName::ChevronsUpDown)
                .size(IconSize::Xs)
                .color(cx.theme().colors.fg_subtle),
        )
}

/// A field's value, or its placeholder in a quieter tone; long text ends in an ellipsis.
pub(crate) fn field_text(
    text: Option<SharedString>,
    placeholder: SharedString,
    disabled: bool,
    cx: &App,
) -> Div {
    let colors = &cx.theme().colors;
    let color = match (&text, disabled) {
        (_, true) => colors.fg_disabled,
        (Some(_), false) => colors.fg,
        (None, false) => colors.fg_subtle,
    };
    div()
        .flex_1()
        .min_w_0()
        .text_color(color)
        .child(Ellipsis::new(text.unwrap_or(placeholder)))
}

/// The rows of `rows` whose label or note holds `query`, ignoring case, by index.
pub(crate) fn matching(rows: &[Choice], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    (0..rows.len())
        .filter(|&ix| {
            query.is_empty()
                || rows[ix].label.to_lowercase().contains(&query)
                || rows[ix]
                    .note
                    .as_ref()
                    .is_some_and(|note| note.to_lowercase().contains(&query))
        })
        .collect()
}

pub(crate) struct FilteredChoices {
    pub rows: Rc<Vec<Choice>>,
    /// Only filtered views need a mapping for staged multi-selection.
    pub original: Option<Vec<usize>>,
}

pub(crate) fn filtered_choices(
    all: &Rc<Vec<Choice>>,
    filter: Option<&Entity<TextInput>>,
    picker: &Entity<Picker>,
    cx: &mut App,
) -> FilteredChoices {
    let typed = filter
        .filter(|_| picker.read(cx).open)
        .map(|input| input.read(cx).text().to_string())
        .unwrap_or_default();
    let original = (!typed.trim().is_empty())
        .then(|| matching(all, &typed))
        .filter(|indices| indices.len() != all.len());
    let rows = match &original {
        Some(indices) => Rc::new(indices.iter().map(|&ix| all[ix].clone()).collect()),
        None => all.clone(),
    };
    if typed != picker.read(cx).query {
        let first = rows.iter().position(|choice| !choice.disabled).unwrap_or(0);
        picker.update(cx, |picker, _| {
            picker.query = typed;
            picker.highlighted = first;
            picker.revealed = None;
        });
    }
    FilteredChoices { rows, original }
}

/// A long list's filter: a text field of its own, so an input method
/// (Vietnamese Telex, say) composes in it as anywhere else.
struct Filter {
    input: Entity<TextInput>,
}

/// Keyed filter field shared by `Select` and `MultiSelect` when a list exceeds
/// [`SEARCHABLE`].
pub(crate) fn filter_input(
    id: &ElementId,
    searchable: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<TextInput>> {
    searchable.then(|| {
        window
            .use_keyed_state((id.clone(), "filter"), cx, |window, cx| Filter {
                input: cx.new(|cx| {
                    TextInput::new(window, cx).placeholder(i18n::text(cx, "select.filter", &[]))
                }),
            })
            .read(cx)
            .input
            .clone()
    })
}

/// Builds the popup's search header when `open` and a `filter` field is active.
pub(crate) fn filter_header(
    filter: Option<&Entity<TextInput>>,
    open: bool,
    picker: &Entity<Picker>,
    rows: &Rc<Vec<Choice>>,
    on_enter: &Pick,
    on_escape: &Run,
    cx: &App,
) -> Option<AnyElement> {
    filter.filter(|_| open).map(|input| {
        let (walk_picker, walk_rows) = (picker.clone(), rows.clone());
        let (enter_picker, enter_pick) = (picker.clone(), on_enter.clone());
        let escape = on_escape.clone();
        filter_row(
            input,
            move |by, _, cx| {
                if walk_rows.is_empty() {
                    return;
                }
                let at = walk_picker.read(cx).highlighted.min(walk_rows.len() - 1);
                Picker::show(&walk_picker, true, step(&walk_rows, at, by), cx);
            },
            move |window, cx| {
                let at = enter_picker.read(cx).highlighted;
                enter_pick(at, window, cx);
            },
            move |window, cx| escape(window, cx),
            cx,
        )
    })
}

/// Common open/arrow/enter/escape key handling shared by `Select` and `MultiSelect`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_picker_key(
    event: &KeyDownEvent,
    open: bool,
    picker: &Entity<Picker>,
    rows: &[Choice],
    on_open: &Run,
    on_enter: &Pick,
    on_close: &Run,
    window: &mut Window,
    cx: &mut App,
) {
    let at = picker.read(cx).highlighted;
    let key = event.keystroke.key.as_str();
    if !open {
        if matches!(key, "down" | "up" | "enter" | "space") {
            cx.stop_propagation();
            on_open(window, cx);
        }
    } else if let Some(to) = moved(event, rows, at) {
        cx.stop_propagation();
        Picker::show(picker, true, to, cx);
    } else if matches!(key, "enter" | "space") {
        cx.stop_propagation();
        on_enter(at, window, cx);
    } else if key == "escape" {
        cx.stop_propagation();
        on_close(window, cx);
    }
}

/// Whether `filter` holds the keyboard. Its keys reach the trigger too, and
/// stay its own: a space typed there is text, not a pick.
pub(crate) fn typing_in(filter: Option<&Entity<TextInput>>, window: &Window, cx: &App) -> bool {
    filter.is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
}

/// The filter row atop a long list: the search icon and the field, which
/// has the keyboard while the list is open. Up and Down walk the list,
/// Enter picks, Escape closes; the field keeps the rest.
fn filter_row(
    filter: &Entity<TextInput>,
    walk: impl Fn(isize, &mut Window, &mut App) + 'static,
    enter: impl Fn(&mut Window, &mut App) + 'static,
    escape: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let colors = &cx.theme().colors;
    let walk = Rc::new(walk);
    let (up, down) = (walk.clone(), walk);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .mb_1()
        .border_b_1()
        .border_color(colors.border)
        // Ahead of the field's own Up, Down and Enter.
        .capture_action(move |_: &Up, window, cx| {
            cx.stop_propagation();
            up(-1, window, cx);
        })
        .capture_action(move |_: &Down, window, cx| {
            cx.stop_propagation();
            down(1, window, cx);
        })
        .capture_action(move |_: &Enter, window, cx| {
            cx.stop_propagation();
            enter(window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                escape(window, cx);
            }
        })
        .child(
            Icon::new(IconName::Search)
                .size(IconSize::Sm)
                .color(colors.fg_subtle),
        )
        .child(div().flex_1().min_w_0().child(filter.clone()))
        .into_any_element()
}

/// The list a trigger opens: its rows, the one chosen, and whether the trigger holds focus.
pub(crate) struct Listing<'a> {
    pub id: &'a ElementId,
    pub rows: Rc<Vec<Choice>>,
    pub selected: Option<&'a SharedString>,
    /// The trigger's focus: it holds the keyboard unless a filter does,
    /// and gets it back when the list closes from the filter.
    pub focus: &'a FocusHandle,
}

/// Opens `list` from `trigger`: a press or Down toggles it, arrows walk it, Enter picks, Escape or blur closes.
pub(crate) fn listing(
    list: Listing,
    trigger: Stateful<Div>,
    on_pick: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> gpui::base::Select {
    let Listing {
        id,
        rows,
        selected,
        focus,
    } = list;
    let picker = window.use_keyed_state((id.clone(), "picker"), cx, |_, _| Picker::default());
    // A long list filters through a field of its own.
    let all = rows;
    let filter = filter_input(id, all.len() > SEARCHABLE, window, cx);
    let filter_focused = typing_in(filter.as_ref(), window, cx);
    if picker.read(cx).open && !focus.is_focused(window) && !filter_focused {
        log::info!("list {id:?}: closed on blur");
        picker.update(cx, |picker, _| {
            picker.open = false;
            picker.query.clear();
        });
    }
    // What the filter holds now: the list shows the rows it matches, the
    // first of them lit once it changes; `highlighted` and picks count
    // those rows.
    let rows = filtered_choices(&all, filter.as_ref(), &picker, cx).rows;
    use gpui::component::searchable_list::SearchableListDelegate;
    let current = selected
        .and_then(|value| rows.position(value))
        .map(|index| index.row);
    let start = current
        .or_else(|| (!rows.is_empty()).then(|| step(&rows, rows.len() - 1, 1)))
        .unwrap_or(0);
    if picker.read(cx).highlighted >= rows.len() {
        picker.update(cx, |picker, _| picker.highlighted = start);
    }
    let row_height = cx
        .theme()
        .control_height(ControlSize::Md)
        .to_pixels(window.rem_size());
    let (open, highlighted, anchor, scroll, sizes) = picker.update(cx, |picker, _| {
        (
            picker.open,
            picker.highlighted,
            picker.anchor,
            picker.scroll(filter.is_some()),
            if filter.is_some() {
                picker.sizes(rows.len(), row_height)
            } else {
                Rc::default()
            },
        )
    });
    let pick: Pick = {
        let (rows, picker) = (rows.clone(), picker.clone());
        Rc::new(move |ix, window, cx| {
            if rows.get(ix).is_none_or(|row| row.disabled) {
                return;
            }
            Picker::show(&picker, false, ix, cx);
            on_pick(&rows[ix].value, window, cx);
        })
    };
    let chosen: Vec<SharedString> = selected.cloned().into_iter().collect();
    // Opens the list; a long one empties its filter and hands it the keyboard.
    let open_list: Run = {
        let (picker, filter) = (picker.clone(), filter.clone());
        Rc::new(move |window, cx| {
            Picker::show(&picker, true, start, cx);
            if let Some(input) = &filter {
                input.update(cx, |input, cx| input.set_text("", cx));
                window.focus(&input.read(cx).focus_handle(cx), cx);
            }
        })
    };
    // Closes it; from the filter, the keyboard goes back to the trigger.
    let close_list: Run = {
        let (picker, focus) = (picker.clone(), focus.clone());
        Rc::new(move |window, cx| {
            let at = picker.read(cx).highlighted;
            Picker::show(&picker, false, at, cx);
            if !focus.is_focused(window) {
                window.focus(&focus, cx);
            }
        })
    };
    let pick: Pick = {
        let (pick, focus) = (pick, focus.clone());
        Rc::new(move |ix, window, cx| {
            pick(ix, window, cx);
            if !focus.is_focused(window) {
                window.focus(&focus, cx);
            }
        })
    };
    let (keys, keyed_rows, enter, filtering) =
        (picker.clone(), rows.clone(), pick.clone(), filter.clone());
    let (toggle_open, toggle_close, key_open, key_close) = (
        open_list.clone(),
        close_list.clone(),
        open_list,
        close_list.clone(),
    );
    let header = filter_header(
        filter.as_ref(),
        open,
        &picker,
        &rows,
        &pick,
        &close_list,
        cx,
    );
    let root = select_root(id, open, false, toggle_open.clone(), toggle_close.clone());
    let trigger = trigger
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            if open {
                toggle_close(window, cx);
            } else {
                toggle_open(window, cx);
            }
        })
        .on_key_down(move |event, window, cx| {
            if typing_in(filtering.as_ref(), window, cx) {
                return;
            }
            handle_picker_key(
                event,
                open,
                &keys,
                &keyed_rows,
                &key_open,
                &enter,
                &key_close,
                window,
                cx,
            );
        })
        .child(measure_anchor(picker))
        .when(open, |trigger| {
            trigger.child(
                Popup {
                    id: (id.clone(), "list").into(),
                    anchor,
                    rows,
                    highlighted: Some(highlighted),
                    checked: Rc::new(chosen),
                    pick,
                    dismiss: Some(Rc::new(move |window, cx| close_list(window, cx))),
                    scroll,
                    sizes,
                    filter,
                    header,
                    empty: Some(i18n::text(cx, "select.no_matches", &[])),
                }
                .render(window, cx),
            )
        });
    root.child(trigger)
}

pub(crate) fn select_root(
    id: &ElementId,
    open: bool,
    disabled: bool,
    show: Run,
    hide: Run,
) -> gpui::base::Select {
    // Keyboard navigation belongs to the focused trigger or its IME filter.
    gpui::base::Select::new((id.clone(), "select-root"))
        .accessibility_id(id.to_string())
        .open(open)
        .disabled(disabled)
        .key_context("BenCodePicker")
        .on_open_change(move |next, window, cx| {
            if next {
                show(window, cx)
            } else {
                hide(window, cx)
            }
        })
}

/// A button that opens a list and shows the one chosen.
#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    choices: Vec<Choice>,
    selected: Option<SharedString>,
    placeholder: Option<SharedString>,
    label: Option<SharedString>,
    size: ControlSize,
    disabled: bool,
    quiet: bool,
    on_change: Option<OnValue>,
}

impl Select {
    pub fn new(id: impl Into<ElementId>, choices: impl IntoIterator<Item = Choice>) -> Self {
        Self {
            id: id.into(),
            choices: choices.into_iter().collect(),
            selected: None,
            placeholder: None,
            label: None,
            size: ControlSize::default(),
            disabled: false,
            quiet: false,
            on_change: None,
        }
    }

    /// No frame until hovered or focused (`field_frame`).
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// The name assistive technology reads; nothing is drawn.
    pub fn label(mut self, text: impl Into<SharedString>) -> Self {
        self.label = Some(text.into());
        self
    }

    pub fn selected(mut self, value: impl Into<SharedString>) -> Self {
        self.selected = Some(value.into());
        self
    }

    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = Some(text.into());
        self
    }

    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        assert!(
            self.disabled || !self.choices.is_empty(),
            "select {:?} has no choices",
            self.id
        );
        let focus = tab_stop(
            (self.id.clone(), "focus").into(),
            !self.disabled,
            window,
            cx,
        );
        let choices = Rc::new(self.choices);
        let shown = self
            .selected
            .as_ref()
            .and_then(|value| choices.iter().find(|choice| choice.value == *value))
            .cloned();
        let value = shown.as_ref().map(|choice| choice.label.clone());
        let placeholder =
            (self.placeholder.clone()).unwrap_or_else(|| i18n::text(cx, "select.placeholder", &[]));
        let colors = &cx.theme().colors;
        let trigger = field_button(
            div()
                .debug_selector(|| "field-root".into())
                .id(self.id.clone()),
            &focus,
            self.size,
            (self.disabled, self.quiet),
            window,
            cx,
        )
        .when(self.disabled, |field| field.role(Role::ComboBox))
        .aria_placeholder(placeholder.clone())
        .when_some(self.label.clone(), |trigger, label| {
            trigger.aria_label(label)
        })
        .when_some(shown.as_ref(), |trigger, choice| {
            trigger.aria_value(choice.label.clone())
        })
        .when(self.disabled, |trigger| {
            trigger.aria_description(i18n::text(cx, "state.unavailable", &[]))
        })
        .when_some(
            shown.as_ref().and_then(|choice| choice.icon),
            |trigger, icon| {
                trigger.child(Icon::new(icon).size(IconSize::Sm).color(colors.fg_muted))
            },
        )
        .when_some(
            shown.as_ref().and_then(|choice| choice.avatar.clone()),
            |trigger, name| {
                let id = (self.id.clone(), "avatar");
                trigger.child(Avatar::new(id, name).size(AvatarSize::Xs))
            },
        )
        .child(field_text(
            shown.map(|choice| choice.label),
            placeholder,
            self.disabled,
            cx,
        ))
        .child(field_chevron(self.quiet, cx));
        if self.disabled {
            return trigger.into_any_element();
        }
        let (id, on_change) = (self.id.clone(), self.on_change);
        let label = self.label;
        let list = Listing {
            id: &self.id,
            rows: choices,
            selected: self.selected.as_ref(),
            focus: &focus,
        };
        listing(
            list,
            trigger,
            move |value, window, cx| {
                log::info!("select {id:?}: {value}");
                if let Some(on_change) = &on_change {
                    on_change(value, window, cx);
                }
            },
            window,
            cx,
        )
        // The root is the combo box assistive technology finds, not the trigger.
        .when_some(label, |root, label| root.accessibility_label(label))
        .when_some(value, |root, value| root.accessibility_value(value))
        .into_any_element()
    }
}

/// Opt-in for flat text choices. The kit owns focus, search and list navigation.
#[derive(IntoElement)]
struct SearchSelect(Select);

impl Select {
    pub fn searchable(self) -> impl IntoElement {
        SearchSelect(self)
    }
}

mod searchable {
    use super::*;
    use gpui::component::{
        Sizable as _, Size,
        combobox::{Combobox, ComboboxEvent, ComboboxState},
        searchable_list::{SearchableListItem, SearchableVec},
    };

    type Items = SearchableVec<Choice>;

    impl SearchableListItem for Choice {
        type Value = SharedString;
        fn title(&self) -> SharedString {
            self.label.clone()
        }
        fn value(&self) -> &SharedString {
            &self.value
        }
        fn disabled(&self) -> bool {
            self.disabled
        }
    }

    struct Binding {
        combo: Entity<ComboboxState<Items>>,
        choices: Vec<Choice>,
        handler: Option<OnValue>,
        _subscription: gpui::Subscription,
    }

    impl RenderOnce for SearchSelect {
        fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
            let select = self.0;
            let binding = window.use_keyed_state(
                (select.id, "searchable"),
                cx,
                |window, cx: &mut gpui::Context<Binding>| {
                    let combo = cx.new(|cx| {
                        ComboboxState::new(Items::new(select.choices.clone()), vec![], window, cx)
                            .multiple(false)
                            .searchable(true)
                    });
                    let subscription = cx.subscribe_in(
                        &combo,
                        window,
                        |binding, _, event: &ComboboxEvent<Items>, window, cx| {
                            if let ComboboxEvent::Change(values) = event
                                && let Some(value) = values.first()
                                && let Some(handler) = &binding.handler
                            {
                                handler(value, window, cx);
                            }
                        },
                    );
                    Binding {
                        combo,
                        choices: select.choices.clone(),
                        handler: None,
                        _subscription: subscription,
                    }
                },
            );
            let combo = binding.update(cx, |binding, cx| {
                binding.handler = select.on_change;
                let changed = binding.choices != select.choices;
                if changed {
                    binding.choices = select.choices;
                }
                let selected = select
                    .selected
                    .filter(|v| binding.choices.iter().any(|c| c.value == *v));
                if changed || binding.combo.read(cx).selected_value() != selected {
                    binding.combo.update(cx, |state, cx| {
                        if changed {
                            state.set_items(Items::new(binding.choices.clone()), window, cx);
                        }
                        state.set_selected_values(selected.as_slice(), window, cx);
                    });
                }
                binding.combo.clone()
            });
            let size = match select.size {
                ControlSize::Sm => Size::Small,
                ControlSize::Md => Size::Medium,
                ControlSize::Lg => Size::Large,
            };
            Combobox::new(&combo)
                .with_size(size)
                .w_full()
                .disabled(select.disabled)
                .highlight_matches(true)
                .search_placeholder(i18n::text(cx, "select.filter", &[]))
                .placeholder(
                    select
                        .placeholder
                        .unwrap_or_else(|| i18n::text(cx, "select.placeholder", &[])),
                )
        }
    }
}
