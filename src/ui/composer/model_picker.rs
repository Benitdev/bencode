//! The composer's model picker: opens directly to the provider rail (Favorites
//! first, hover to switch), auto-focused search, and model list. Hovering or
//! arrowing to a model displays its settings (toggles, segmented selects,
//! inline Effort slider) in a content-hugging side card aligned to that row;
//! editing any setting activates the model in one pass, while clicking a model
//! selects it and closes immediately. ⌘. and a right-click on the chip open the
//! recent-models menu instead.

use bencode_ui::buttons::SegmentedControl;
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, ControlSize, IconSize};
use gpui::{
    AnyElement, App, Context, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, div, prelude::*,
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
use crate::ui::tokens::{Fill, Ink, InteractiveSurface as _, Text, Tone as _};

const RECENT_MENU_WIDTH: f32 = 260.0;
const MODEL_MENU_WIDTH: f32 = 300.0;
const SETTINGS_PANEL_WIDTH: f32 = 236.0;
const CARD_GAP: f32 = 6.0;
const CARD_BORDER: f32 = 1.0;
const HEADER_HEIGHT: f32 = 36.0;
const LIST_PADDING: f32 = 4.0;
const OPTION_HEIGHT: f32 = 32.0;
const SETTING_ROW_HEIGHT: f32 = 32.0;
const SELECT_ROW_HEIGHT: f32 = 34.0;
const STACKED_SELECT_HEIGHT: f32 = 56.0;
const SETTINGS_GAP: f32 = 4.0;
const SETTINGS_PADDING: f32 = 6.0;
const RAIL_GAP: f32 = 4.0;
const RAIL_PADDING: f32 = 6.0;
const RAIL_DIVIDER_HEIGHT: f32 = 5.0;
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
    /// The model Inbox translations run on, in Settings; opens above because
    /// it sits near the bottom of Integrations.
    Translate,
    /// The model commit messages and pull request text are written on, in
    /// Settings; opens above because it sits at the bottom of Integrations.
    GitText,
}

impl ModelsAnchor {
    /// Hung below its trigger rather than above.
    fn opens_below(self) -> bool {
        matches!(self, Self::BotSettings | Self::Automation)
    }

    /// A model for text BenCode writes itself, picked in Settings: this
    /// computer's, on the default account.
    fn is_helper_text(self) -> bool {
        matches!(self, Self::Translate | Self::GitText)
    }
}

/// Provider rail tabs (Favorites first, then installed harnesses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelTab {
    #[default]
    Favorites,
    Harness(HarnessKind),
}

/// Height of the model list section, sized to fit the provider rail cleanly.
fn model_menu_height() -> f32 {
    let tabs = HARNESS_ORDER.len() as f32;
    (tabs + 1.0) * PROVIDER_TAB_SIZE
        + (tabs + 1.0) * RAIL_GAP
        + RAIL_DIVIDER_HEIGHT
        + RAIL_PADDING * 2.0
        + CARD_BORDER * 2.0
}

/// Estimated height of the right-side settings card for vertical clamping.
fn settings_pane_height(settings: &[ModelSetting], values: Option<&Map<String, Value>>) -> f32 {
    let rows_h: f32 = settings
        .iter()
        .map(|s| {
            if effort::index(s, values).is_some() {
                effort::ROW_HEIGHT
            } else {
                match s.kind {
                    SettingKind::Toggle => SETTING_ROW_HEIGHT,
                    SettingKind::Select if s.options.len() > 2 => STACKED_SELECT_HEIGHT,
                    SettingKind::Select => SELECT_ROW_HEIGHT,
                }
            }
        })
        .sum();
    let gaps = settings.len().saturating_sub(1) as f32 * SETTINGS_GAP;
    CARD_BORDER * 2.0 + HEADER_HEIGHT + SETTINGS_PADDING * 2.0 + rows_h + gaps
}

/// Top offset of the right-side settings card so its header aligns with the
/// hovered model row while staying within the left card's vertical bounds.
fn settings_pane_top(row_index: Option<usize>, scroll_y: f32, menu_h: f32, pane_h: f32) -> f32 {
    let Some(ix) = row_index else {
        return 0.0;
    };
    let row_top = CARD_BORDER + HEADER_HEIGHT + LIST_PADDING + ix as f32 * OPTION_HEIGHT - scroll_y;
    let max_top = (menu_h - pane_h).max(0.0);
    (row_top - (CARD_BORDER + LIST_PADDING)).clamp(0.0, max_top)
}

/// Shared frosted-glass card shell for the model picker popovers.
fn popover_card(
    id: &'static str,
    width: f32,
    cx: &Context<BenCodeApp>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(width))
        .overflow_hidden()
        .rounded(px(12.0))
        .child(frost(POPOVER_RADIUS, cx))
        .border_1()
        .border_color(cx.theme().colors.border)
        .shadow_xl()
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

    /// The models are open in Settings, for Inbox translations or commit
    /// and pull request text: this computer's.
    pub(crate) fn models_for_helper_text(&self) -> bool {
        self.composer_menus
            .models_only
            .is_some_and(ModelsAnchor::is_helper_text)
    }

    /// The models are open for the automation being edited.
    pub(crate) fn models_for_automation(&self) -> bool {
        self.composer_menus.models_only == Some(ModelsAnchor::Automation)
    }

    pub(crate) fn model_picker_session(&self) -> Option<&crate::db::SessionRow> {
        if self.composer_menus.models_only == Some(ModelsAnchor::BotSettings) {
            self.bot_home_session()
        } else {
            self.selected_session()
        }
    }

    /// The model the open picker marks as current.
    pub(super) fn current_model_key(&self, cx: &gpui::App) -> String {
        match self.composer_menus.models_only {
            Some(ModelsAnchor::Translate) => {
                return self.inbox(cx).translations.model_key().to_string();
            }
            Some(ModelsAnchor::GitText) => return self.changes_ui.text_model_key().to_string(),
            _ => {}
        }
        if self.composer_menus.models_only == Some(ModelsAnchor::BotSettings)
            && let Some(session) = self.bot_home_session()
        {
            return session.model.clone();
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
        menus.model_keyboard_highlight = false;
        menus.model_hovered = None;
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
        self.picker_scroll.scroll_to_item(self.model_picker_index);
        self.focus_model_search(cx);
        cx.notify();
    }

    fn focus_model_search(&self, cx: &mut App) {
        super::menus::focus_later(self.model_search_input.read(cx).focus_handle(cx), cx);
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
            Some(ModelsAnchor::Automation | ModelsAnchor::Translate | ModelsAnchor::GitText)
        );
        self.composer_menus.models_only = None;
        self.composer_menus.recent_open = false;
        self.composer_menus.model_hovered = None;
        if !automation {
            self.refocus_prompt(cx);
        }
        cx.notify();
    }

    /// Activates `model_key` if it is not yet current, then applies `id = value`.
    pub(super) fn set_inspected_model_setting(
        &mut self,
        model_key: &str,
        id: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) {
        if model_key != self.current_model_key(cx) {
            self.set_session_model(model_key, cx);
        }
        self.set_model_setting(id, value, cx);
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
        if self.composer_menus.models_only == Some(ModelsAnchor::GitText) {
            self.set_git_text_model(key, cx);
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
        if self.composer_menus.models_only == Some(ModelsAnchor::BotSettings) {
            if let Some(id) = self.bot_home_session().map(|session| session.id.clone()) {
                self.set_model_for_session(Some(&id), key, cx);
            }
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
        let models = self.visible_models(cx);
        let len = models.len();
        if len > 0 {
            self.composer_menus.model_keyboard_highlight = true;
            self.model_picker_index = self
                .model_picker_index
                .saturating_add_signed(delta)
                .min(len - 1);
            if self.composer_menus.models_only.is_none() {
                self.composer_menus.model_hovered =
                    models.get(self.model_picker_index).map(|m| m.key.clone());
            }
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
        self.composer_menus.model_hovered = None;
        if let ModelTab::Harness(kind) = tab
            && self.composer_machine_id().is_none()
        {
            self.refresh_model_catalog(kind, cx);
        }
        self.model_search_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.highlight_current_model(cx);
        self.picker_scroll.scroll_to_item(self.model_picker_index);
        self.focus_model_search(cx);
        cx.notify();
    }

    fn model_account_for(&self, key: &str) -> Option<String> {
        catalog::harness_of(key).map(|harness| self.catalog_account_id(harness))
    }

    /// MonoCode `onModelSettingsChange`: the focused thread's settings take
    /// `value`, and it is remembered for threads to come.
    pub(super) fn set_model_setting(&mut self, id: &str, value: &str, cx: &mut Context<Self>) {
        let session = self.selected_session_id.clone();
        self.set_model_setting_for_session(session.as_deref(), id, value, cx);
    }

    pub(super) fn set_model_setting_for_session(
        &mut self,
        session_id: Option<&str>,
        id: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) {
        let session =
            session_id.and_then(|id| self.sessions.iter().find(|session| session.id == id));
        let key = session.map_or_else(
            || self.current_model_key(cx),
            |session| session.model.clone(),
        );
        let account = session
            .map(|session| self.session_account_id(session))
            .or_else(|| self.model_account_for(&key));
        let values = session.map_or(Some(&self.last_model_settings), |session| {
            session.model_settings.as_ref()
        });
        let mut next = catalog::merge_settings_for(&key, account.as_deref(), values);
        next.insert(id.to_string(), Value::String(value.to_string()));
        self.save_last_model_settings(&next, false, cx);
        if let Some(session) =
            session_id.and_then(|id| self.sessions.iter_mut().find(|session| session.id == id))
        {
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

    /// Place the inline effort slider at the bottom so rows flow settings → Effort.
    fn ordered_menu_settings(
        &self,
        key: &str,
        values: Option<&Map<String, Value>>,
    ) -> Vec<ModelSetting> {
        let account = self.model_account_for(key);
        let mut settings = catalog::picker_settings_for(key, account.as_deref());
        settings.sort_by_key(|setting| usize::from(effort::index(setting, values).is_some()));
        settings
    }

    /// Keys when the model popover itself (rather than its search input) holds focus.
    pub(super) fn model_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "down" => self.move_model_picker(1, cx),
            "up" => self.move_model_picker(-1, cx),
            "enter" => self.pick_highlighted_model(cx),
            "escape" => self.close_model_picker(cx),
            _ => return false,
        }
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

    /// Unified model picker popover: opens directly to the model list card on
    /// the left, paired with a compact content-hugging settings card on the
    /// right whenever the hovered or active model has settings (keeping the
    /// model list anchored with zero vertical jump and zero wasted space).
    pub(super) fn render_model_picker_popover(
        &self,
        current_key: &str,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let menu_h = model_menu_height();
        let models = self.visible_models(cx);
        let models_card = popover_surface(
            popover_card("composer-model-popover", MODEL_MENU_WIDTH, cx)
                .h(px(menu_h))
                .flex()
                .child(self.model_picker_body(current_key, &models, cx)),
            cx,
        );
        let settings_card = self
            .render_model_settings_pane(current_key, &models, menu_h, cx)
            .map(|(pane, top)| {
                popover_surface(
                    pane.absolute()
                        .left(px(MODEL_MENU_WIDTH + CARD_GAP))
                        .top(px(top)),
                    cx,
                )
            });
        div()
            .id("composer-model-popover-wrap")
            .track_focus(&self.composer_menus.focus)
            .absolute()
            .bottom(px(32.0))
            .left_0()
            .w(px(MODEL_MENU_WIDTH))
            .h(px(menu_h))
            .child(models_card)
            .children(settings_card)
    }

    /// Content-hugging right-side settings card for the hovered or active model,
    /// paired with its top offset aligned to the hovered model row.
    fn render_model_settings_pane(
        &self,
        current_key: &str,
        models: &[ModelOption],
        menu_h: f32,
        cx: &Context<Self>,
    ) -> Option<(gpui::Stateful<gpui::Div>, f32)> {
        let inspected_key = self
            .composer_menus
            .model_hovered
            .as_deref()
            .unwrap_or(current_key);
        let preview_values;
        let values = if inspected_key == current_key {
            self.current_model_values()
        } else {
            preview_values =
                self.preferred_model_settings(inspected_key, self.current_model_values());
            Some(&preview_values)
        };
        let settings = self.ordered_menu_settings(inspected_key, values);
        if settings.is_empty() {
            return None;
        }
        let colors = &cx.theme().colors;
        let inspected_harness = catalog::harness_of(inspected_key);
        let header = div()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .flex()
            .items_center()
            .gap_1p5()
            .px_2p5()
            .border_b_1()
            .border_color(colors.border)
            .children(inspected_harness.map(|h| HarnessIcon::new(h.id()).size(px(14.0))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(Text::Sm.px())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.fg.ink(Ink::Secondary))
                    .child(catalog::label_for(inspected_key)),
            )
            .child(
                div()
                    .id("model-picker-done")
                    .flex_none()
                    .px_1p5()
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(Text::Xs.px())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colors.fg.ink(Ink::Secondary))
                    .ghost_surface(false, colors.fg)
                    .on_click(cx.listener(|this, _, _, cx| this.close_model_picker(cx)))
                    .child("Done"),
            );
        let rows = settings.iter().enumerate().map(|(setting_ix, setting)| {
            self.render_setting_row(inspected_key, setting_ix, setting, values, cx)
        });
        let row_index = models.iter().position(|m| m.key == inspected_key);
        let scroll_y = crate::ui::scale::logical(-self.picker_scroll.offset().y);
        let pane_h = settings_pane_height(&settings, values);
        let top = settings_pane_top(row_index, scroll_y, menu_h, pane_h);
        Some((
            popover_card("composer-model-settings", SETTINGS_PANEL_WIDTH, cx)
                .flex_none()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SETTINGS_GAP))
                        .p(px(SETTINGS_PADDING))
                        .children(rows),
                ),
            top,
        ))
    }

    /// Single inline control row inside the settings card (effort slider,
    /// toggle switch, or segmented select).
    fn render_setting_row(
        &self,
        inspected_key: &str,
        setting_ix: usize,
        setting: &ModelSetting,
        values: Option<&Map<String, Value>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some(index) = effort::index(setting, values) {
            return self
                .effort_control_for(Some(inspected_key), setting, index, cx)
                .into_any_element();
        }
        let colors = &cx.theme().colors;
        let setting_id = setting.id.clone();
        let target_model = inspected_key.to_string();
        match setting.kind {
            SettingKind::Toggle => {
                let on = setting.value(values) == "true";
                let next = if on { "false" } else { "true" };
                div()
                    .id(("model-setting-toggle", setting_ix))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(SETTING_ROW_HEIGHT))
                    .px_2()
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .text_size(Text::Md.px())
                    .text_color(colors.fg)
                    .ghost_surface(false, colors.fg)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_inspected_model_setting(&target_model, &setting_id, next, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(setting.menu_label().to_string()),
                    )
                    .child(toggle_switch(on, cx))
                    .into_any_element()
            }
            SettingKind::Select => {
                let current = setting.value(values).to_string();
                let mut control = SegmentedControl::new(
                    SharedString::from(format!("model-setting-{inspected_key}-{}", setting.id)),
                    current,
                )
                .size(ControlSize::Sm);
                for (value, label) in &setting.options {
                    control = control.segment(value.clone(), label.clone(), None);
                }
                let control =
                    control.on_change(cx.listener(move |this, value: &SharedString, _, cx| {
                        this.set_inspected_model_setting(
                            &target_model,
                            &setting_id,
                            value.as_ref(),
                            cx,
                        );
                    }));
                let row = div()
                    .id(("model-setting-select", setting_ix))
                    .flex()
                    .px_2()
                    .rounded(px(8.0))
                    .text_size(Text::Md.px())
                    .text_color(colors.fg);
                if setting.options.len() > 2 {
                    row.flex_col()
                        .gap(px(SETTINGS_GAP))
                        .py_1()
                        .child(div().truncate().child(setting.menu_label().to_string()))
                        .child(div().min_w_0().flex().child(control))
                } else {
                    row.items_center()
                        .justify_between()
                        .gap_2()
                        .h(px(SELECT_ROW_HEIGHT))
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .child(setting.menu_label().to_string()),
                        )
                        .child(div().min_w_0().flex().justify_end().child(control))
                }
                .into_any_element()
            }
        }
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

    /// The model commit messages and pull request text are written on, for
    /// Settings.
    pub(crate) fn render_git_text_model(&self, cx: &Context<Self>) -> AnyElement {
        let model = self.changes_ui.text_model_key().to_string();
        let harness = model.split_once(':').map_or("", |(harness, _)| harness);
        self.models_chip("git-text-model", ModelsAnchor::GitText, harness, &model, cx)
    }

    /// The model later commit messages and pull requests are written on.
    fn set_git_text_model(&mut self, key: &str, cx: &mut Context<Self>) {
        self.changes_ui.text_model =
            Some(key.to_string()).filter(|key| key != crate::git::text::DEFAULT_MODEL);
        self.save_settings(cx);
        cx.notify();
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
            super::ComposerChip {
                id,
                icon: HarnessIcon::new(harness).size(px(16.0)).into_any_element(),
                icon_size: px(16.0),
                label: catalog::display_label(harness, model),
                detail: None,
                open,
                max_width: 220.0,
            },
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_models_only(anchor, cx)));
        let right = anchor.is_helper_text();
        let popover = self.render_models_only(anchor, right, cx).map(|flyout| {
            match anchor {
                // Inside the Settings dialog's layer: raised in it, never
                // deferred (GPUI draws no deferred element inside another).
                ModelsAnchor::Translate | ModelsAnchor::GitText => {
                    bencode_ui::primitives::raise("settings-models", flyout)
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

    /// Standalone model picker frame (for anchors that do not include settings).
    fn model_flyout(&self, current_key: &str, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let models = self.visible_models(cx);
        popover_card("model-flyout", MODEL_MENU_WIDTH, cx)
            .flex()
            .flex_col()
            .child(self.model_picker_body(current_key, &models, cx))
    }

    /// Provider rail, auto-focused search bar, and scrollable models with stars.
    fn model_picker_body(
        &self,
        current_key: &str,
        models: &[ModelOption],
        cx: &Context<Self>,
    ) -> gpui::Div {
        let colors = &cx.theme().colors;
        let tab = self.composer_menus.model_tab;
        let query = self.model_query(cx);
        let active = if self.model_picker_index < models.len() {
            self.model_picker_index
        } else {
            0
        };
        let show_cursor = self.composer_menus.model_keyboard_highlight
            || (!query.trim().is_empty() && self.composer_menus.model_hovered.is_none());
        let tab_button = |id: &'static str,
                          title: &'static str,
                          this_tab: ModelTab,
                          icon: AnyElement| {
            let selected = tab == this_tab;
            div()
                .id(id)
                .size(px(PROVIDER_TAB_SIZE))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .ghost_surface(selected, colors.fg)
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
        let rail_harnesses = self.rail_harnesses();
        let has_harnesses = !rail_harnesses.is_empty();
        let harness_tabs = rail_harnesses.into_iter().map(|kind| {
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
            .gap(px(RAIL_GAP))
            .p(px(RAIL_PADDING))
            .border_r_1()
            .border_color(colors.border)
            .child(favorites_tab)
            .when(has_harnesses, |el| {
                el.child(
                    div()
                        .w(px(20.0))
                        .h(px(1.0))
                        .my(px(2.0))
                        .bg(colors.border.opacity(0.65)),
                )
            })
            .children(harness_tabs);
        let search_focus = self.model_search_input.read(cx).focus_handle(cx);
        let search = div()
            .id("model-search-row")
            .h(px(HEADER_HEIGHT))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(colors.border)
            .cursor_text()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                window.focus(&search_focus, cx);
            })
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
        let rows = models.iter().enumerate().map(|(ix, model)| {
            let key = model.key.clone();
            let is_inspected = self.composer_menus.models_only.is_none()
                && self.composer_menus.model_hovered.as_deref() == Some(key.as_str());
            let highlighted = is_inspected || (show_cursor && ix == active);
            let favorited = self.favorite_models.contains(&key);
            let (pick_key, hover_key, star_key) = (key.clone(), key.clone(), key.clone());
            let group = SharedString::from(format!("model-row-{key}"));
            let star_hover = colors.fg.fill(Fill::Selected);
            let star_tip = if favorited {
                "Remove from favorites"
            } else {
                "Add to favorites"
            };
            let is_current = key == current_key;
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
                .ghost_surface(highlighted, colors.fg)
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered
                        && this.composer_menus.models_only.is_none()
                        && this.composer_menus.model_hovered.as_deref() != Some(hover_key.as_str())
                    {
                        this.composer_menus.model_keyboard_highlight = false;
                        this.composer_menus.model_hovered = Some(hover_key.clone());
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pick_model(&pick_key, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px_1p5()
                        .truncate()
                        .text_size(Text::Md.px())
                        .when(is_current, |el| el.font_weight(FontWeight::MEDIUM))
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
                        .child(
                            Icon::new(IconName::Star)
                                .size(IconSize::Xs)
                                .color(if favorited {
                                    colors.fg.ink(Ink::Secondary)
                                } else {
                                    colors.fg.ink(Ink::Faint)
                                }),
                        ),
                )
                .when(is_current, |el| {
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
                                    .color(colors.accent),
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
            .p(px(LIST_PADDING))
            .children(rows)
            .children(still_loading)
            .children(empty);
        div()
            .w(px(MODEL_MENU_WIDTH))
            .flex_none()
            .h(px(model_menu_height()))
            .flex()
            .overflow_hidden()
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
        let active = self.composer_menus.recent_index;
        let rows = recent_menu_models(&self.recent_models, &current)
            .into_iter()
            .enumerate()
            .map(|(ix, model)| {
                let key = model.key.clone();
                let highlighted = ix == active
                    && (self.composer_menus.model_keyboard_highlight || key != current);
                let pick_key = key.clone();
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
                    .ghost_surface(highlighted, colors.fg)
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
        popover_card("composer-recent-models", RECENT_MENU_WIDTH, cx)
            .track_focus(&self.composer_menus.focus)
            .absolute()
            .bottom(px(32.0))
            .left_0()
            .p_1()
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

    #[test]
    fn settings_pane_aligns_with_hovered_row_and_clamps_to_popover() {
        let menu_h = model_menu_height();
        let pane_h = 142.0;
        // Row 0 aligns right below the search header.
        assert_eq!(settings_pane_top(Some(0), 0.0, menu_h, pane_h), 36.0);
        // Row 1 shifts down by one option row.
        assert_eq!(
            settings_pane_top(Some(1), 0.0, menu_h, pane_h),
            36.0 + OPTION_HEIGHT
        );
        // Lower rows clamp so the settings card stays flush with the popover bottom.
        assert_eq!(
            settings_pane_top(Some(5), 0.0, menu_h, pane_h),
            menu_h - pane_h
        );
        // Scroll offset shifts the anchored row back up into view.
        assert_eq!(
            settings_pane_top(Some(3), OPTION_HEIGHT * 2.0, menu_h, pane_h),
            36.0 + OPTION_HEIGHT
        );
        // Missing row (model in another tab) falls back to the top edge.
        assert_eq!(settings_pane_top(None, 0.0, menu_h, pane_h), 0.0);
    }
}
