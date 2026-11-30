//! The composer's model picker (MonoCode `ModelPicker`). The menu lists the
//! model's settings (Fast, Effort, Context, …) and a Model row; hovering a
//! row opens its flyout: the setting's choices, or the models with a
//! provider rail (Favorites first), a search field and stars. ⌘. and a
//! right-click on the chip open the recent-models menu instead.

use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, IconSize};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*,
};

use crate::ui::scale::px;
use serde_json::{Map, Value};

use super::menus::popover_surface;
use super::{HARNESS_ORDER, effort};
use crate::app::BenCodeApp;
use crate::harness::HarnessKind;
use crate::harness::catalog::{self, ModelOption, ModelSetting, SettingKind};
use crate::ui::HarnessIcon;
use crate::ui::composer::ComposerPopover;
use crate::ui::frost::{POPOVER_RADIUS, frost};
use crate::ui::tokens::{Fill, Ink, Text, Tone as _};

/// MonoCode `MENU_WIDTH`, `MODEL_MENU_WIDTH`, `SETTING_MENU_WIDTH`.
const MENU_WIDTH: f32 = 250.0;
const MODEL_MENU_WIDTH: f32 = 310.0;
const SETTING_MENU_WIDTH: f32 = 210.0;
/// Flyouts overlap the menu by 4px (MonoCode `SUBMENU_OVERLAP`).
const SUBMENU_OVERLAP: f32 = 4.0;
const ENTRY_HEIGHT: f32 = 36.0;
const DIVIDER_HEIGHT: f32 = 9.0;
const OPTION_HEIGHT: f32 = 32.0;
const PROVIDER_TAB_SIZE: f32 = 32.0;
const RECENT_MODELS_SHOWN: usize = 6;

/// Which trigger opened the models on their own (MonoCode `hideSettings`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelsAnchor {
    /// The Bot composer's model picker.
    BotComposer,
    /// "Choose another model" on a Bot's usage-limit notice.
    UsageLimit,
    /// The Model row of a Bot's settings dialog; it opens below.
    BotSettings,
    /// The model of the automation being edited; it opens below.
    Automation,
    /// The model Inbox translations run on, in Settings; it opens below.
    Translate,
}

impl ModelsAnchor {
    /// Hung below its trigger rather than above.
    fn opens_below(self) -> bool {
        matches!(self, Self::BotSettings | Self::Automation | Self::Translate)
    }
}

/// The flyout open beside the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submenu {
    /// The setting at this menu row.
    Setting(usize),
    Models,
}

/// MonoCode `ModelPickerTab`: the provider rail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelTab {
    #[default]
    Favorites,
    Harness(HarnessKind),
}

/// MonoCode `MODEL_MENU_HEIGHT`: the provider rail sets the flyout height.
fn model_menu_height() -> f32 {
    let tabs = HARNESS_ORDER.len() as f32;
    (tabs + 1.0) * PROVIDER_TAB_SIZE + tabs * 4.0 + 12.0 + 2.0
}

/// Models of `tab` matching `query` against name and provider. In a
/// project on a machine, `machine` holds the models its CLIs listed;
/// locally, `account_for` picks the active account profile for each harness.
pub fn filtered_models(
    tab: ModelTab,
    favorites: &[String],
    query: &str,
    machine: Option<&crate::app::remote::MachineCatalog>,
    account_for: impl Fn(HarnessKind) -> Option<String>,
) -> Vec<ModelOption> {
    let query = query.trim().to_lowercase();
    let listed = |kind: HarnessKind| -> Vec<ModelOption> {
        machine
            .and_then(|m| m.models.get(&kind))
            .filter(|models| !models.is_empty())
            .cloned()
            .unwrap_or_else(|| {
                let account = account_for(kind);
                catalog::models_for_account(kind, account.as_deref()).to_vec()
            })
    };
    let pool: Vec<ModelOption> = match tab {
        ModelTab::Favorites => favorites
            .iter()
            .filter_map(|k| {
                let kind = catalog::harness_of(k)?;
                let account = account_for(kind);
                listed(kind)
                    .into_iter()
                    .find(|m| &m.key == k)
                    .or_else(|| catalog::find_for_account(k, account.as_deref()))
            })
            .collect(),
        ModelTab::Harness(kind) => listed(kind),
    };
    pool.into_iter()
        .filter(|m| {
            query.is_empty()
                || format!(
                    "{} {} {}",
                    m.label,
                    m.harness.label(),
                    m.provider.as_deref().unwrap_or("")
                )
                .to_lowercase()
                .contains(&query)
        })
        .collect()
}

/// MonoCode `recentMenuModels`: recent choices, the current model always
/// among them, at most six.
pub fn recent_menu_models(recent: &[String], current: &str) -> Vec<ModelOption> {
    let mut models: Vec<_> = recent.iter().filter_map(|k| catalog::find(k)).collect();
    if let Some(current) = catalog::find(current)
        && !models.iter().any(|m| m.key == current.key)
    {
        models.push(current);
    }
    models.truncate(RECENT_MODELS_SHOWN);
    models
}

impl BenCodeApp {
    fn model_query(&self, cx: &Context<Self>) -> String {
        self.model_search_input.read(cx).text().to_string()
    }

    /// The models are open for Inbox translations: this computer's.
    pub(crate) fn models_for_translation(&self) -> bool {
        self.composer_menus.models_only == Some(ModelsAnchor::Translate)
    }

    /// The models are open for the automation being edited.
    pub(crate) fn models_for_automation(&self) -> bool {
        self.composer_menus.models_only == Some(ModelsAnchor::Automation)
    }

    /// The model the open picker marks as current.
    pub(super) fn current_model_key(&self, cx: &gpui::App) -> String {
        if self.models_for_translation() {
            return self.inbox(cx).translations.model_key().to_string();
        }
        self.composer_model_key()
    }

    /// The automation's model being edited, else the thread's.
    pub(super) fn composer_model_key(&self) -> String {
        if self.models_for_automation()
            && let Some(draft) = self.automations.draft.as_ref()
        {
            return draft.model.clone();
        }
        self.selected_session()
            .map_or(self.selected_model.clone(), |s| s.model.clone())
    }

    /// The thread's settings; with no thread, the last ones chosen
    /// (MonoCode `lastModelSettings`).
    pub(super) fn current_model_values(&self) -> Option<&Map<String, Value>> {
        match self.selected_session() {
            Some(session) => session.model_settings.as_ref(),
            None => Some(&self.last_model_settings),
        }
    }

    fn visible_models(&self, cx: &Context<Self>) -> Vec<ModelOption> {
        // Favorites only offer installed harnesses (MonoCode `visibleHarnesses`).
        let favorites: Vec<String> = self
            .favorite_models
            .iter()
            .filter(|k| catalog::harness_of(k).is_some_and(|h| self.harness_available(h)))
            .cloned()
            .collect();
        filtered_models(
            self.composer_menus.model_tab,
            &favorites,
            &self.model_query(cx),
            self.composer_machine().and_then(|(_, catalog)| catalog),
            |kind| Some(self.catalog_account_id(kind)),
        )
    }

    /// The CLI was found by the startup probe (unknown harnesses count as
    /// available).
    pub(crate) fn harness_available(&self, kind: HarnessKind) -> bool {
        // On a machine: what its host found, once it said (MonoCode lists
        // the providers the host reports).
        if let Some((_, catalog)) = self.composer_machine() {
            return catalog
                .filter(|c| !c.harnesses.is_empty())
                .is_none_or(|c| c.harnesses.iter().any(|h| h.harness == kind && h.available));
        }
        self.harnesses
            .iter()
            .find(|h| h.id == kind.id())
            .is_none_or(|h| h.available)
    }

    /// MonoCode `harnessUnavailableHint`.
    fn harness_unavailable_hint(&self, kind: HarnessKind) -> String {
        if let Some((machine, _)) = self.composer_machine() {
            return format!(
                "{} is not installed on {machine}. Install it there and sign in, then reconnect the machine.",
                kind.label()
            );
        }
        let name = self
            .harnesses
            .iter()
            .find(|h| h.id == kind.id())
            .map_or(kind.label(), |h| h.name);
        format!("{name} not found. Install it, or restart BenCode if it is already installed.")
    }

    /// The rail's provider tabs: installed harnesses only.
    fn rail_harnesses(&self) -> Vec<HarnessKind> {
        HARNESS_ORDER
            .into_iter()
            .filter(|k| self.harness_available(*k))
            .collect()
    }

    /// The highlighted row on the current model, else the top.
    pub(crate) fn highlight_current_model(&mut self, cx: &Context<Self>) {
        let current = self.current_model_key(cx);
        self.model_picker_index = self
            .visible_models(cx)
            .iter()
            .position(|m| m.key == current)
            .unwrap_or(0);
    }

    /// Opens the menu on its first row with the current provider's tab, or
    /// closes it.
    pub fn toggle_model_picker(&mut self, cx: &mut Context<Self>) {
        if self.popover_open(ComposerPopover::Model) {
            self.close_model_picker(cx);
            return;
        }
        self.toggle_model_picker_open(None, cx);
    }

    /// Opens the model menu, whichever trigger asked; `models_only` names
    /// the trigger of the models on their own, set first so the model and
    /// machine read below are that trigger's.
    fn toggle_model_picker_open(
        &mut self,
        models_only: Option<ModelsAnchor>,
        cx: &mut Context<Self>,
    ) {
        self.close_composer_popovers(cx);
        self.composer_popover = Some(ComposerPopover::Model);
        self.composer_menus.models_only = models_only;
        let current = self.current_model_key(cx);
        match self.composer_machine_id() {
            // A machine's CLIs and models, asked of its host once.
            Some(machine) => {
                if !self.remote.catalogs.contains_key(&machine) {
                    self.load_machine_catalog(&machine, cx);
                }
            }
            None => {
                if let Some(harness) = catalog::harness_of(&current) {
                    self.refresh_model_catalog(harness, cx);
                }
            }
        }
        let menus = &mut self.composer_menus;
        menus.model_entry = None;
        menus.model_submenu = None;
        menus.model_keyboard_highlight = false;
        // MonoCode `coerceModelPickerTab`: a hidden provider falls back to
        // Favorites.
        let rail = self.rail_harnesses();
        let menus = &mut self.composer_menus;
        menus.model_tab = catalog::harness_of(&current)
            .filter(|harness| rail.contains(harness))
            .map_or(ModelTab::Favorites, ModelTab::Harness);
        self.model_search_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.highlight_current_model(cx);
        self.focus_composer_menu(cx);
        cx.notify();
    }

    /// ⌘. or a right-click on the chip: the recent-models menu.
    pub fn toggle_recent_models(&mut self, cx: &mut Context<Self>) {
        if self.composer_menus.recent_open {
            self.close_model_picker(cx);
            return;
        }
        self.close_composer_popovers(cx);
        let current = self.current_model_key(cx);
        self.composer_menus.recent_index = recent_menu_models(&self.recent_models, &current)
            .iter()
            .position(|m| m.key == current)
            .unwrap_or(0);
        self.composer_menus.recent_open = true;
        self.composer_menus.model_keyboard_highlight = false;
        self.focus_composer_menu(cx);
        cx.notify();
    }

    pub fn close_model_picker(&mut self, cx: &mut Context<Self>) {
        self.close_popover(ComposerPopover::Model);
        // The composer is not on screen beside an automation or Settings.
        let automation = matches!(
            self.composer_menus.models_only,
            Some(ModelsAnchor::Automation | ModelsAnchor::Translate)
        );
        self.composer_menus.models_only = None;
        self.composer_menus.recent_open = false;
        self.composer_menus.model_submenu = None;
        if !automation {
            self.refocus_prompt(cx);
        }
        cx.notify();
    }

    fn pick_model(&mut self, key: &str, cx: &mut Context<Self>) {
        if catalog::harness_of(key).is_some_and(|harness| !self.harness_available(harness)) {
            return;
        }
        if self.composer_menus.models_only == Some(ModelsAnchor::Translate) {
            self.set_translate_model(key, cx);
            self.close_model_picker(cx);
            return;
        }
        // An automation's model is part of its draft, kept until Save. Its
        // harness is the key's own: a machine's model may be in no local
        // catalog, and the pair must not name two CLIs.
        if self.composer_menus.models_only == Some(ModelsAnchor::Automation) {
            let harness = catalog::harness_of(key).map(|kind| kind.id().to_string());
            self.edit_automation(cx, |draft| {
                draft.model = key.to_string();
                if let Some(harness) = harness {
                    draft.harness = harness;
                }
            });
            self.close_model_picker(cx);
            return;
        }
        // MonoCode `recoverLimit`: another model, picked from a Bot's
        // usage-limit card, carries on where the limit stopped it.
        let recover = (self.composer_menus.models_only == Some(ModelsAnchor::UsageLimit))
            .then(|| {
                self.selected_session()
                    .map(|s| (s.id.clone(), s.model.clone()))
            })
            .flatten()
            .filter(|(_, model)| model != key);
        self.set_session_model(key, cx);
        self.close_model_picker(cx);
        if let Some((session_id, _)) = recover {
            self.resume_after_limit(&session_id, cx);
        }
    }

    /// ↑/↓ over the models, stopping at the ends (MonoCode `ModelFlyout`).
    pub fn move_model_picker(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.visible_models(cx).len();
        if len > 0 {
            self.composer_menus.model_keyboard_highlight = true;
            self.model_picker_index = self
                .model_picker_index
                .saturating_add_signed(delta)
                .min(len - 1);
            self.picker_scroll.scroll_to_item(self.model_picker_index);
            cx.notify();
        }
    }

    /// Enter: picks the highlighted model.
    pub fn pick_highlighted_model(&mut self, cx: &mut Context<Self>) {
        let models = self.visible_models(cx);
        if let Some(model) = models.get(self.model_picker_index).or(models.first()) {
            self.pick_model(&model.key, cx);
        }
    }

    fn select_model_tab(&mut self, tab: ModelTab, cx: &mut Context<Self>) {
        self.composer_menus.model_tab = tab;
        self.composer_menus.model_keyboard_highlight = false;
        if let ModelTab::Harness(kind) = tab
            && self.composer_machine_id().is_none()
        {
            self.refresh_model_catalog(kind, cx);
        }
        self.model_search_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.model_picker_index = 0;
        cx.notify();
    }

    fn model_account_for(&self, key: &str) -> Option<String> {
        catalog::harness_of(key).map(|harness| self.catalog_account_id(harness))
    }

    /// MonoCode `onModelSettingsChange`: the focused thread's settings take
    /// `value`, and it is remembered for threads to come.
    pub(super) fn set_model_setting(&mut self, id: &str, value: &str, cx: &mut Context<Self>) {
        let key = self.current_model_key(cx);
        let account = self.model_account_for(&key);
        let mut next =
            catalog::merge_settings_for(&key, account.as_deref(), self.current_model_values());
        next.insert(id.to_string(), Value::String(value.to_string()));
        self.save_last_model_settings(&next, false, cx);
        if let Some(session) = self.selected_session_mut() {
            if id == "context" && session.context_window.is_some() {
                session.context_window =
                    Some(catalog::context_window_tokens(&session.model, Some(&next)));
            }
            session.model_settings = Some(next);
            let id = session.id.clone();
            self.persist_session(&id);
        }
        cx.notify();
    }

    pub(super) fn toggle_model_setting(&mut self, setting: &ModelSetting, cx: &mut Context<Self>) {
        let next = if setting.value(self.current_model_values()) == "true" {
            "false"
        } else {
            "true"
        };
        self.set_model_setting(&setting.id, next, cx);
    }

    /// Place the inline effort slider at the bottom so rows flow Model → settings → Effort.
    fn ordered_menu_settings(&self, key: &str) -> Vec<ModelSetting> {
        let account = self.model_account_for(key);
        let values = self.current_model_values();
        let mut settings = catalog::picker_settings_for(key, account.as_deref());
        settings.sort_by_key(|setting| usize::from(effort::index(setting, values).is_some()));
        settings
    }

    /// MonoCode `showEntrySubmenu`: row 0 is Model; settings follow beneath it.
    fn show_entry_submenu(&mut self, entry: usize, cx: &mut Context<Self>) {
        let key = self.current_model_key(cx);
        let settings = self.ordered_menu_settings(&key);
        self.composer_menus.model_submenu = if entry == 0 {
            if self.composer_menus.model_submenu != Some(Submenu::Models) {
                self.highlight_current_model(cx);
            }
            Some(Submenu::Models)
        } else {
            let setting_ix = entry - 1;
            match settings.get(setting_ix) {
                Some(setting) if effort::index(setting, self.current_model_values()).is_some() => {
                    None
                }
                Some(setting) if setting.kind == SettingKind::Select => {
                    let value = setting.value(self.current_model_values());
                    self.composer_menus.setting_index = setting
                        .options
                        .iter()
                        .position(|(v, _)| *v == value)
                        .unwrap_or(0);
                    Some(Submenu::Setting(setting_ix))
                }
                _ => None,
            }
        };
        cx.notify();
    }

    /// MonoCode `onMenuKey` for the model menu.
    pub(super) fn model_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let model_key = self.current_model_key(cx);
        let settings = self.ordered_menu_settings(&model_key);
        let entries = settings.len() + 1;
        let submenu = self.composer_menus.model_submenu;
        // The models alone have no menu to go back to.
        if self.composer_menus.models_only.is_some() && matches!(key, "left" | "right") {
            return true;
        }
        match (key, submenu) {
            ("down" | "up", Some(Submenu::Models)) => {
                self.move_model_picker(if key == "down" { 1 } else { -1 }, cx);
            }
            ("down" | "up", Some(Submenu::Setting(ix))) => {
                let last = settings[ix].options.len().saturating_sub(1);
                let index = &mut self.composer_menus.setting_index;
                *index = if key == "down" {
                    (*index + 1).min(last)
                } else {
                    index.saturating_sub(1)
                };
            }
            ("down" | "up", None) => {
                let next = match (self.composer_menus.model_entry, key) {
                    (None, "down") => 0,
                    (None, _) => entries - 1,
                    (Some(cur), "down") => (cur + 1) % entries,
                    (Some(cur), _) => (cur + entries - 1) % entries,
                };
                self.composer_menus.model_entry = Some(next);
            }
            ("left" | "right", None)
                if let Some(entry) = self.composer_menus.model_entry
                    && entry > 0
                    && let Some(setting) = settings.get(entry - 1)
                    && let Some(index) = effort::index(setting, self.current_model_values()) =>
            {
                let next = if key == "left" {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(setting.options.len() - 1)
                };
                if next != index {
                    self.set_model_setting(&setting.id, &setting.options[next].0, cx);
                }
            }
            ("right", _) => {
                let entry = self.composer_menus.model_entry.unwrap_or(0);
                self.composer_menus.model_entry = Some(entry);
                self.show_entry_submenu(entry, cx);
            }
            ("left", _) => self.composer_menus.model_submenu = None,
            ("enter", Some(Submenu::Models)) => self.pick_highlighted_model(cx),
            ("enter", Some(Submenu::Setting(ix))) => {
                let setting = &settings[ix];
                if let Some((value, _)) = setting.options.get(self.composer_menus.setting_index) {
                    self.set_model_setting(&setting.id, value, cx);
                }
                self.close_model_picker(cx);
            }
            ("enter", None) => {
                let entry = self.composer_menus.model_entry.unwrap_or(0);
                self.composer_menus.model_entry = Some(entry);
                if entry == 0 {
                    self.show_entry_submenu(0, cx);
                } else if let Some(setting) = settings.get(entry - 1) {
                    if setting.kind == SettingKind::Toggle {
                        self.toggle_model_setting(setting, cx);
                    } else {
                        self.show_entry_submenu(entry, cx);
                    }
                }
            }
            ("escape", _) => self.close_model_picker(cx),
            _ => return false,
        }
        if self.popover_open(ComposerPopover::Model) {
            self.composer_menus.model_keyboard_highlight = true;
        }
        cx.notify();
        true
    }

    /// The recent-models menu: ↑/↓ wrap, Enter or Space picks.
    pub(super) fn recent_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let models = recent_menu_models(&self.recent_models, &self.current_model_key(cx));
        let len = models.len().max(1);
        let index = &mut self.composer_menus.recent_index;
        match key {
            "down" => *index = (*index + 1) % len,
            "up" => *index = (*index + len - 1) % len,
            "enter" | "space" => {
                if let Some(model) = models.get(*index) {
                    self.pick_model(&model.key, cx);
                }
            }
            "escape" => self.close_model_picker(cx),
            _ => return false,
        }
        if matches!(key, "up" | "down") {
            self.composer_menus.model_keyboard_highlight = true;
        }
        cx.notify();
        true
    }

    fn clear_model_keyboard_highlight(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.composer_menus.model_keyboard_highlight) {
            cx.notify();
        }
    }

    /// Model row at the top, followed by a subtle divider and the model's
    /// settings (toggles/selects first, inline Effort slider at the bottom).
    pub(super) fn render_model_picker_popover(
        &self,
        current_key: &str,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let colors = &cx.theme().colors;
        let settings = self.ordered_menu_settings(current_key);
        let values = self.current_model_values();
        let active = self
            .composer_menus
            .model_entry
            .filter(|_| self.composer_menus.model_keyboard_highlight);
        let hover = colors.fg.fill(Fill::Hover);
        let row = |entry_ix: usize, id: SharedString| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(px(ENTRY_HEIGHT))
                .px_2()
                .rounded(px(8.0))
                .cursor_pointer()
                .text_size(Text::Md.px())
                .text_color(colors.fg)
                .when(active == Some(entry_ix), |el| {
                    el.bg(colors.fg.fill(Fill::Selected))
                })
                .when(active != Some(entry_ix), |el| {
                    el.hover(move |s| s.bg(hover))
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.clear_model_keyboard_highlight(cx);
                        this.composer_menus.model_entry = Some(entry_ix);
                        this.show_entry_submenu(entry_ix, cx);
                    }
                }))
        };
        let chevron = || {
            Icon::new(IconName::ChevronRight)
                .size(IconSize::Xs)
                .color(colors.fg.ink(Ink::Muted))
        };
        let current_harness = catalog::harness_of(current_key);
        let model_row = row(0, "model-row".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.clear_model_keyboard_highlight(cx);
                this.composer_menus.model_entry = Some(0);
                this.show_entry_submenu(0, cx);
            }))
            .child(div().flex_1().min_w_0().child("Model"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .max_w(px(196.0))
                    .text_color(colors.fg.ink(Ink::Secondary))
                    .children(current_harness.map(|h| HarnessIcon::new(h.id()).size(px(14.0))))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(catalog::label_for(current_key)),
                    ),
            )
            .child(chevron());
        let setting_rows = settings.iter().enumerate().map(|(setting_ix, setting)| {
            let entry_ix = setting_ix + 1;
            if let Some(index) = effort::index(setting, values) {
                return self
                    .effort_control(setting, index, active == Some(entry_ix), cx)
                    .id(("model-effort-row", setting_ix))
                    .when(active != Some(entry_ix), |el| {
                        el.hover(move |s| s.bg(hover))
                    })
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.clear_model_keyboard_highlight(cx);
                            this.composer_menus.model_entry = Some(entry_ix);
                            this.composer_menus.model_submenu = None;
                            window.focus(&this.composer_menus.focus, cx);
                            cx.notify();
                        }),
                    )
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                        if *over {
                            this.clear_model_keyboard_highlight(cx);
                            if this.composer_menus.model_entry != Some(entry_ix)
                                || this.composer_menus.model_submenu.is_some()
                            {
                                this.composer_menus.model_entry = Some(entry_ix);
                                this.composer_menus.model_submenu = None;
                                cx.notify();
                            }
                        }
                    }));
            }
            let base = row(
                entry_ix,
                SharedString::from(format!("model-setting-{}", setting.id)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(setting.menu_label().to_string()),
            );
            match setting.kind {
                SettingKind::Toggle => {
                    let on = setting.value(values) == "true";
                    let toggled = setting.clone();
                    base.on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_model_setting(&toggled, cx)),
                    )
                    .child(toggle_switch(on, cx))
                }
                SettingKind::Select => base
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.clear_model_keyboard_highlight(cx);
                        this.composer_menus.model_entry = Some(entry_ix);
                        this.show_entry_submenu(entry_ix, cx);
                    }))
                    .child(
                        div()
                            .max_w(px(160.0))
                            .truncate()
                            .text_color(colors.fg.ink(Ink::Secondary))
                            .child(setting.value_label(values).to_string()),
                    )
                    .child(chevron()),
            }
        });
        let rows_height = |settings: &[ModelSetting]| {
            settings
                .iter()
                .map(|s| {
                    if effort::index(s, values).is_some() {
                        effort::ROW_HEIGHT
                    } else {
                        ENTRY_HEIGHT
                    }
                })
                .sum::<f32>()
        };
        let has_settings = !settings.is_empty();
        let divider_height = if has_settings { DIVIDER_HEIGHT } else { 0.0 };
        let menu_height = 2.0 + 8.0 + ENTRY_HEIGHT + divider_height + rows_height(&settings);
        let flyout = match self.composer_menus.model_submenu {
            Some(Submenu::Setting(ix)) => settings.get(ix).map(|setting| {
                let row_top = ENTRY_HEIGHT + DIVIDER_HEIGHT + rows_height(&settings[..ix]);
                self.render_setting_flyout(setting, row_top, menu_height, cx)
            }),
            Some(Submenu::Models) => Some(self.render_model_flyout(current_key, cx)),
            None => None,
        };
        div()
            .id("composer-model-popover")
            .track_focus(&self.composer_menus.focus)
            .absolute()
            .bottom(px(32.0))
            .left_0()
            .w(px(MENU_WIDTH))
            .p_1()
            .rounded(px(12.0))
            .child(frost(POPOVER_RADIUS, cx))
            .border_1()
            .border_color(colors.border)
            .shadow_xl()
            .child(model_row)
            .when(has_settings, |el| {
                el.child(
                    div()
                        .h(px(1.0))
                        .mx_2()
                        .my_1()
                        .bg(colors.border.opacity(0.65)),
                )
            })
            .children(setting_rows)
            .children(flyout)
    }

    /// A select's choices, beside its row, with a check on the current one.
    fn render_setting_flyout(
        &self,
        setting: &ModelSetting,
        row_top: f32,
        menu_height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let current = setting.value(self.current_model_values()).to_string();
        let active = self
            .composer_menus
            .model_keyboard_highlight
            .then_some(self.composer_menus.setting_index);
        let height = 2.0 + 8.0 + setting.options.len() as f32 * OPTION_HEIGHT;
        // Beside its row, lifted when it would run off the composer's foot.
        let top = (row_top - 1.0).min(menu_height + 40.0 - height);
        let options = setting
            .options
            .iter()
            .enumerate()
            .map(|(ix, (value, label))| {
                let hover = colors.fg.fill(Fill::Hover);
                div()
                    .id(SharedString::from(format!(
                        "setting-opt-{}-{value}",
                        setting.id
                    )))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(OPTION_HEIGHT))
                    .px_2()
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .text_size(Text::Md.px())
                    .text_color(colors.fg)
                    .when(active == Some(ix), |el| {
                        el.bg(colors.fg.fill(Fill::Selected))
                    })
                    .when(active != Some(ix), |el| el.hover(move |s| s.bg(hover)))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.composer_menus.setting_index = ix;
                            this.clear_model_keyboard_highlight(cx);
                        }
                    }))
                    .on_click({
                        let (id, value) = (setting.id.clone(), value.clone());
                        cx.listener(move |this, _, _, cx| {
                            this.set_model_setting(&id, &value, cx);
                            this.close_model_picker(cx);
                        })
                    })
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .when(*value == current, |el| {
                        el.child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Xs)
                                .color(colors.fg.ink(Ink::Secondary)),
                        )
                    })
            });
        let flyout = div()
            .id("model-setting-flyout")
            .absolute()
            .left(px(MENU_WIDTH - 2.0 - SUBMENU_OVERLAP))
            .top(px(top))
            .w(px(SETTING_MENU_WIDTH))
            .p_1()
            .rounded(px(12.0))
            .child(frost(POPOVER_RADIUS, cx))
            .border_1()
            .border_color(colors.border)
            .shadow_xl()
            .children(options);
        popover_surface(flyout, cx).into_any_element()
    }

    /// MonoCode `ModelFlyout` beside the model menu's Model row.
    fn render_model_flyout(&self, current_key: &str, cx: &Context<Self>) -> AnyElement {
        let flyout = self
            .model_flyout(current_key, cx)
            .absolute()
            .left(px(MENU_WIDTH - 2.0 - SUBMENU_OVERLAP))
            .bottom(px(-5.0));
        popover_surface(flyout, cx).into_any_element()
    }

    /// MonoCode `ModelPicker` with `hideSettings`: the trigger opens the
    /// models alone, settings being pills of their own. Where `anchor`'s
    /// trigger is, hung above it from its `side`.
    pub(super) fn toggle_models_only(&mut self, anchor: ModelsAnchor, cx: &mut Context<Self>) {
        if self.composer_menus.models_only == Some(anchor) {
            self.close_model_picker(cx);
            return;
        }
        self.toggle_model_picker_open(Some(anchor), cx);
        self.composer_menus.model_submenu = Some(Submenu::Models);
        cx.notify();
    }

    /// The model of the automation being edited: the composer's chip,
    /// opening the composer's models below it.
    pub(crate) fn render_automation_model(
        &self,
        harness: &str,
        model: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.models_chip(
            "automation-model",
            ModelsAnchor::Automation,
            harness,
            model,
            cx,
        )
    }

    /// The model Inbox translations run on, for Settings.
    pub(crate) fn render_translate_model(&self, cx: &Context<Self>) -> AnyElement {
        let model = self.inbox(cx).translations.model_key().to_string();
        let harness = model.split_once(':').map_or("", |(harness, _)| harness);
        self.models_chip(
            "translate-model",
            ModelsAnchor::Translate,
            harness,
            &model,
            cx,
        )
    }

    /// The composer's chip for `model`, opening the models below it.
    fn models_chip(
        &self,
        id: &'static str,
        anchor: ModelsAnchor,
        harness: &str,
        model: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self.composer_menus.models_only == Some(anchor);
        let chip = super::composer_chip(
            id,
            HarnessIcon::new(harness).size(px(16.0)).into_any_element(),
            px(16.0),
            catalog::display_label(harness, model),
            None,
            open,
            220.0,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_models_only(anchor, cx)));
        let right = anchor == ModelsAnchor::Translate;
        let popover = self.render_models_only(anchor, right, cx).map(|flyout| {
            match anchor {
                // Inside the Settings dialog's layer: raised in it, never
                // deferred (GPUI draws no deferred element inside another).
                ModelsAnchor::Translate => {
                    bencode_ui::primitives::raise("translate-models", flyout)
                        .with_priority(2)
                        .into_any_element()
                }
                _ => super::menus::over_composer(flyout).into_any_element(),
            }
        });
        div()
            .relative()
            .min_w_0()
            .child(super::menus::popover_anchor(chip, cx))
            .children(popover)
            .into_any_element()
    }

    /// The models alone, over `anchor`'s trigger: its bottom edge 32px up
    /// from the trigger's top (`side="top"`), from its left or right edge.
    pub(super) fn render_models_only(
        &self,
        anchor: ModelsAnchor,
        right: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.composer_menus.models_only != Some(anchor)
            || !self.popover_open(ComposerPopover::Model)
        {
            return None;
        }
        // The menu that holds the keyboard is this one.
        let flyout = self
            .model_flyout(&self.current_model_key(cx), cx)
            .track_focus(&self.composer_menus.focus)
            .absolute()
            .map(|el| {
                if anchor.opens_below() {
                    el.top(px(32.0))
                } else {
                    el.bottom(px(32.0))
                }
            })
            .map(|el| if right { el.right_0() } else { el.left_0() });
        Some(popover_surface(flyout, cx).into_any_element())
    }

    /// MonoCode `ModelFlyout`: provider rail, search, models with stars.
    fn model_flyout(&self, current_key: &str, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let colors = &cx.theme().colors;
        let tab = self.composer_menus.model_tab;
        let models = self.visible_models(cx);
        let tab_button = |id: &'static str,
                          title: &'static str,
                          this_tab: ModelTab,
                          icon: AnyElement| {
            let selected = tab == this_tab;
            let hover = colors.fg.fill(Fill::Hover);
            div()
                .id(id)
                .size(px(PROVIDER_TAB_SIZE))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .when(selected, |el| el.bg(colors.fg.fill(Fill::Selected)))
                .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                .tooltip(Tooltip::text(title))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.composer_menus.model_tab != this_tab {
                        this.select_model_tab(this_tab, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.select_model_tab(this_tab, cx)))
                .child(icon)
        };
        let favorites_tab = tab_button(
            "model-tab-favorites",
            "Favorites",
            ModelTab::Favorites,
            Icon::new(IconName::Star)
                .size(IconSize::Sm)
                .color(if tab == ModelTab::Favorites {
                    colors.fg
                } else {
                    colors.fg.ink(Ink::Muted)
                })
                .into_any_element(),
        );
        let harness_tabs = self.rail_harnesses().into_iter().map(|kind| {
            let id: &'static str = match kind {
                HarnessKind::Claude => "model-tab-claude",
                HarnessKind::Antigravity => "model-tab-antigravity",
                HarnessKind::Codex => "model-tab-codex",
                HarnessKind::Grok => "model-tab-grok",
                HarnessKind::OpenCode => "model-tab-opencode",
            };
            tab_button(
                id,
                kind.label(),
                ModelTab::Harness(kind),
                HarnessIcon::new(kind.id())
                    .size(px(16.0))
                    .into_any_element(),
            )
        });
        let rail = div()
            .w(px(44.0))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .p(px(6.0))
            .border_r_1()
            .border_color(colors.border)
            .child(favorites_tab)
            .children(harness_tabs);
        let search = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(6.0))
            .border_b_1()
            .border_color(colors.border)
            .child(
                Icon::new(IconName::Search)
                    .size(IconSize::Xs)
                    .color(colors.fg.ink(Ink::Secondary)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(Text::Md.px())
                    .child(self.model_search_input.clone()),
            );
        let query = self.model_query(cx);
        let loading = query.trim().is_empty()
            && self.composer_machine_id().is_none()
            && matches!(tab, ModelTab::Harness(kind) if self.is_catalog_loading(kind));
        // Built-in models show while an account's first list loads: said
        // so below them, as the list may still change.
        let first_load = matches!(tab, ModelTab::Harness(kind)
            if !catalog::has_account_models(kind, Some(&self.catalog_account_id(kind))));
        let still_loading = (loading && first_load && !models.is_empty()).then(|| {
            div()
                .px_2()
                .py_2()
                .text_size(Text::Sm.px())
                .text_color(colors.fg.ink(Ink::Muted))
                .child("Loading this account's models…")
        });
        let empty = if models.is_empty() {
            Some(
                div()
                    .px_2()
                    .py_3()
                    .text_size(Text::Base.px())
                    .text_color(colors.fg.ink(Ink::Secondary))
                    .child(if tab == ModelTab::Favorites && query.trim().is_empty() {
                        "No favorite models"
                    } else if loading {
                        "Loading models…"
                    } else {
                        "No matching models"
                    }),
            )
        } else {
            None
        };
        let rows =
            models.iter().enumerate().map(|(ix, model)| {
                let key = model.key.clone();
                let highlighted =
                    self.composer_menus.model_keyboard_highlight && ix == self.model_picker_index;
                let favorited = self.favorite_models.contains(&key);
                let (pick_key, star_key) = (key.clone(), key.clone());
                let group = SharedString::from(format!("model-row-{key}"));
                let hover = colors.fg.fill(Fill::Hover);
                let star_hover = colors.fg.fill(Fill::Selected);
                let star_tip = if favorited {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                };
                div()
                    .id(SharedString::from(format!("model-opt-{key}")))
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .h(px(OPTION_HEIGHT))
                    .px_1()
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .text_color(colors.fg)
                    .when(highlighted, |el| el.bg(colors.fg.fill(Fill::Selected)))
                    .when(!highlighted, |el| el.hover(move |s| s.bg(hover)))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.model_picker_index = ix;
                            this.clear_model_keyboard_highlight(cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_model(&pick_key, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_1p5()
                            .truncate()
                            .text_size(Text::Md.px())
                            .child(model.label.clone()),
                    )
                    // Favorites mix providers, so each row names its own.
                    .when(tab == ModelTab::Favorites, |el| {
                        el.child(
                            div()
                                .max_w(px(96.0))
                                .flex_none()
                                .truncate()
                                .text_size(Text::Xs.px())
                                .text_color(colors.fg.ink(Ink::Muted))
                                .child(
                                    model
                                        .provider
                                        .clone()
                                        .unwrap_or_else(|| model.harness.label().to_string()),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("model-star-{key}")))
                            .size(px(24.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .when(!favorited, |el| {
                                el.opacity(0.0)
                                    .group_hover(group.clone(), |s| s.opacity(1.0))
                            })
                            .hover(move |s| s.bg(star_hover))
                            .tooltip(Tooltip::text(star_tip))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_favorite_model(&star_key, cx);
                            }))
                            .child(Icon::new(IconName::Star).size(IconSize::Xs).color(
                                if favorited {
                                    colors.fg.ink(Ink::Secondary)
                                } else {
                                    colors.fg.ink(Ink::Faint)
                                },
                            )),
                    )
                    .when(key == current_key, |el| {
                        el.child(
                            div()
                                .size(px(24.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Check)
                                        .size(IconSize::Xs)
                                        .color(colors.fg.ink(Ink::Secondary)),
                                ),
                        )
                    })
            });
        let list = div()
            .id("model-flyout-list")
            .flex_1()
            .min_h_0()
            .track_scroll(&self.picker_scroll)
            .overflow_y_scroll()
            .p_1()
            .children(rows)
            .children(still_loading)
            .children(empty);
        div()
            .id("model-flyout")
            .w(px(MODEL_MENU_WIDTH))
            .h(px(model_menu_height()))
            .flex()
            .overflow_hidden()
            .rounded(px(12.0))
            .child(frost(POPOVER_RADIUS, cx))
            .border_1()
            .border_color(colors.border)
            .shadow_xl()
            .child(rail)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(search)
                    .child(list),
            )
    }

    /// The recent-models menu (⌘. / right-click on the chip).
    pub(super) fn render_recent_models_popover(
        &self,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let colors = &cx.theme().colors;
        let current = self.current_model_key(cx);
        let active = self
            .composer_menus
            .model_keyboard_highlight
            .then_some(self.composer_menus.recent_index);
        let rows = recent_menu_models(&self.recent_models, &current)
            .into_iter()
            .enumerate()
            .map(|(ix, model)| {
                let key = model.key.clone();
                let pick_key = key.clone();
                let hover = colors.fg.fill(Fill::Hover);
                let available = self.harness_available(model.harness);
                let subtitle = match &model.provider {
                    Some(provider) => format!("{} · {provider}", model.harness.label()),
                    None => model.harness.label().to_string(),
                };
                div()
                    .id(SharedString::from(format!("recent-model-{key}")))
                    .when(!available, |el| {
                        el.opacity(0.3)
                            .tooltip(Tooltip::text(self.harness_unavailable_hint(model.harness)))
                    })
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(40.0))
                    .px_2()
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .text_color(colors.fg)
                    .when(active == Some(ix), |el| {
                        el.bg(colors.fg.fill(Fill::Selected))
                    })
                    .when(active != Some(ix), |el| el.hover(move |s| s.bg(hover)))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.composer_menus.recent_index = ix;
                            this.clear_model_keyboard_highlight(cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_model(&pick_key, cx)))
                    .child(HarnessIcon::new(model.harness.id()).size(px(16.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(Text::Md.px())
                                    .line_height(px(16.0))
                                    .child(model.label),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(Text::Sm.px())
                                    .line_height(px(16.0))
                                    .text_color(colors.fg.ink(Ink::Muted))
                                    .child(subtitle),
                            ),
                    )
                    .when(key == current, |el| {
                        el.child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Xs)
                                .color(colors.fg.ink(Ink::Secondary)),
                        )
                    })
            });
        div()
            .id("composer-recent-models")
            .track_focus(&self.composer_menus.focus)
            .absolute()
            .bottom(px(32.0))
            .left_0()
            .w(px(MENU_WIDTH))
            .p_1()
            .rounded(px(12.0))
            .child(frost(POPOVER_RADIUS, cx))
            .border_1()
            .border_color(colors.border)
            .shadow_xl()
            .children(rows)
    }
}

/// MonoCode's menu switch: a 36×20 track with a 16px knob.
fn toggle_switch(on: bool, cx: &Context<BenCodeApp>) -> impl IntoElement {
    let colors = &cx.theme().colors;
    div()
        .relative()
        .flex_none()
        .w(px(36.0))
        .h(px(20.0))
        .rounded_full()
        .bg(colors.fg.opacity(if on { 0.35 } else { 0.15 }))
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(if on { 18.0 } else { 2.0 }))
                .size(px(16.0))
                .rounded_full()
                .bg(colors.fg)
                .shadow_sm(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_name_or_provider_within_the_tab() {
        let claude = ModelTab::Harness(HarnessKind::Claude);
        let no_account = |_| None;
        assert_eq!(filtered_models(claude, &[], "", None, no_account).len(), 3);
        assert_eq!(
            filtered_models(claude, &[], "opus", None, no_account).len(),
            1
        );
        assert_eq!(
            filtered_models(claude, &[], "claude code", None, no_account).len(),
            3
        );
        assert!(filtered_models(claude, &[], "zzzz-none", None, no_account).is_empty());
        let gemini = "antigravity:gemini-3.1-pro-high".to_string();
        let favorites = [gemini.clone(), "gone:model".to_string()];
        let starred = filtered_models(ModelTab::Favorites, &favorites, "", None, no_account);
        assert_eq!(starred.len(), 1);
        assert_eq!(starred[0].key, gemini);
    }

    #[test]
    fn filtered_models_reads_the_selected_accounts_catalog() {
        let free = "picker-test-free";
        let plus = "picker-test-plus";
        // The catalog is shared by tests running at once: forgotten even
        // when an assert fails first.
        struct Forget;
        impl Drop for Forget {
            fn drop(&mut self) {
                for id in ["picker-test-free", "picker-test-plus"] {
                    catalog::forget_account_models(HarnessKind::Codex, id);
                }
            }
        }
        let _forget = Forget;
        catalog::set_account_models(
            HarnessKind::Codex,
            Some(free),
            vec![ModelOption {
                key: "codex:picker-free-mini".into(),
                label: "GPT-Free-Mini".into(),
                harness: HarnessKind::Codex,
                native: "picker-free-mini".into(),
                provider: None,
                settings: Vec::new(),
            }],
        );
        catalog::set_account_models(
            HarnessKind::Codex,
            Some(plus),
            vec![ModelOption {
                key: "codex:picker-plus-pro".into(),
                label: "GPT-Plus-Pro".into(),
                harness: HarnessKind::Codex,
                native: "picker-plus-pro".into(),
                provider: None,
                settings: Vec::new(),
            }],
        );
        let codex = ModelTab::Harness(HarnessKind::Codex);
        let free_models = filtered_models(codex, &[], "", None, |_| Some(free.into()));
        let plus_models = filtered_models(codex, &[], "", None, |_| Some(plus.into()));
        assert_eq!(
            free_models
                .iter()
                .map(|m| m.key.as_str())
                .collect::<Vec<_>>(),
            ["codex:picker-free-mini"]
        );
        assert_eq!(
            plus_models
                .iter()
                .map(|m| m.key.as_str())
                .collect::<Vec<_>>(),
            ["codex:picker-plus-pro"]
        );
    }

    #[test]
    fn recent_menu_keeps_the_current_model() {
        let recent = vec!["antigravity:gemini-3.1-pro-high".to_string()];
        let models = recent_menu_models(&recent, "claude:opus");
        let keys: Vec<_> = models.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, ["antigravity:gemini-3.1-pro-high", "claude:opus"]);
        assert_eq!(recent_menu_models(&[], "claude:opus").len(), 1);
    }
}
