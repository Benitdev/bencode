//! The composer's model picker, one card from top to bottom: search, a row
//! of provider tabs (Favorites first, hover to switch, "+" for Providers),
//! the models (each with its harness icon; the hovered row shows its effort
//! as a small gauge and a star), then, for the composer, the current model's
//! Effort slider and a bar of its other settings beside the access mode.
//! Clicking a model selects it and closes; ⌘. and a right-click on the chip
//! open the recent-models menu instead.

use bencode_ui::forms::Checkbox;
use bencode_ui::primitives::{Icon, IconName, Tooltip};
use bencode_ui::theme::{ActiveTheme, IconSize, Mix as _};
use gpui::{
    AnimationExt as _, AnyElement, App, Context, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
};
use std::sync::Arc;

use crate::ui::scale::px;
use serde_json::{Map, Value};

use super::menus::popover_surface;
use super::{HARNESS_ORDER, PERMISSION_MODES, effort};
use crate::app::BenCodeApp;
use crate::harness::HarnessKind;
use crate::harness::catalog::{self, ModelOption, ModelSetting, SettingKind};
use crate::ui::HarnessIcon;
use crate::ui::app_callback::app_callback_with;
use crate::ui::composer::ComposerPopover;
use crate::ui::frost::{POPOVER_RADIUS, frost};
use crate::ui::tokens::{Fill, Ink, InteractiveSurface as _, Text, Tone as _};

const RECENT_MENU_WIDTH: f32 = 260.0;
const MODEL_MENU_WIDTH: f32 = 340.0;
const SEARCH_HEIGHT: f32 = 44.0;
const PROVIDER_TAB_SIZE: f32 = 34.0;
const OPTION_HEIGHT: f32 = 36.0;
const LIST_PADDING: f32 = 6.0;
/// Rows shown before the list scrolls; the list keeps this height so
/// switching tabs never moves the card.
const ROWS_SHOWN: f32 = 6.0;
const FOOTER_PADDING: f32 = 12.0;
/// Half the effort rail's height: its stops sit this far in from each end.
const RAIL_INSET: f32 = 10.0;
const LABEL_GAP: f32 = 4.0;
const BAR_HEIGHT: f32 = 44.0;
const FORK_HEIGHT: f32 = 36.0;
const FOOTER_MENU_WIDTH: f32 = 220.0;
const RECENT_MODELS_SHOWN: usize = 6;
/// How long the row gauge's bars and name take to ease to a new level.
const GAUGE_EASE: std::time::Duration = std::time::Duration::from_millis(180);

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

/// Provider tabs (Favorites first, then installed harnesses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelTab {
    #[default]
    Favorites,
    Harness(HarnessKind),
}

/// The menu open from the picker's bottom bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FooterMenu {
    /// A select setting of the current model, by id.
    Setting(String),
    /// The thread's access mode.
    Access,
}

/// One choice of the bottom bar's open menu.
#[derive(Clone, Debug, PartialEq)]
enum FooterChoice {
    Access(crate::app::PermissionMode),
    Setting { id: String, value: String },
}

/// Height of the scrolling model list.
fn list_height() -> f32 {
    ROWS_SHOWN * OPTION_HEIGHT + LIST_PADDING * 2.0
}

/// The card around the list: borders, search, divider and tabs.
const CARD_CHROME: f32 = 2.0 + SEARCH_HEIGHT + 1.0 + 46.0;
/// The bottom bar and the hairline above it.
const FOOTER_BAR: f32 = 1.0 + BAR_HEIGHT;
/// The model's name, the Effort slider and its stop names, with a hairline.
const EFFORT_BLOCK: f32 = 88.0;
/// Room kept between the card and the window's top edge or the chip.
const CARD_MARGIN: f32 = 12.0;

/// The list's height when `above` points of the window sit over the model
/// chip: six rows when they fit, fewer in a short window (two at least) so
/// search, tabs and settings stay in view.
fn fitted_list_height(above: Option<f32>, effort: bool, fork: bool) -> f32 {
    let full = list_height();
    let Some(above) = above.filter(|above| *above > 0.0) else {
        return full;
    };
    let rest = CARD_CHROME
        + FOOTER_BAR
        + if fork { FORK_HEIGHT } else { 0.0 }
        + if effort { EFFORT_BLOCK } else { 0.0 };
    let least = 2.0 * OPTION_HEIGHT + LIST_PADDING * 2.0;
    (above - CARD_MARGIN - rest).clamp(least, full)
}

/// Where a stop's name sits under the effort rail: its left edge and width.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StopLabel {
    ix: usize,
    left: f32,
    width: f32,
}

/// Rough width of `text` at `size`: names are short, and a guess a little
/// wide keeps neighbours apart.
fn estimated_width(text: &str, size: f32) -> f32 {
    text.chars().count() as f32 * size * 0.6 + 4.0
}

/// The names under a rail `width` wide, each centred on its stop and kept
/// inside the rail, at the first size of `sizes` where no two touch; with
/// no room for all, the picked one and the ends that keep clear of it.
fn stop_labels(names: &[&str], picked: usize, width: f32, sizes: &[f32]) -> (f32, Vec<StopLabel>) {
    let last = names.len().saturating_sub(1).max(1) as f32;
    let place = |ix: usize, size: f32| {
        let w = estimated_width(names[ix], size).min(width);
        let stop = RAIL_INSET + (width - RAIL_INSET * 2.0) * ix as f32 / last;
        StopLabel {
            ix,
            left: (stop - w / 2.0).clamp(0.0, width - w),
            width: w,
        }
    };
    for &size in sizes {
        let labels: Vec<_> = (0..names.len()).map(|ix| place(ix, size)).collect();
        let apart = labels
            .windows(2)
            .all(|pair| pair[0].left + pair[0].width + LABEL_GAP <= pair[1].left);
        if apart {
            return (size, labels);
        }
    }
    // Crowded: the picked name, and either end's where it keeps clear.
    let size = sizes.first().copied().unwrap_or(11.0);
    if picked >= names.len() {
        return (size, Vec::new());
    }
    let chosen = place(picked, size);
    let clear = |other: &StopLabel| {
        other.left + other.width + LABEL_GAP <= chosen.left
            || chosen.left + chosen.width + LABEL_GAP <= other.left
    };
    let mut labels: Vec<StopLabel> = [0, names.len() - 1]
        .into_iter()
        .filter(|ix| *ix != picked)
        .map(|ix| place(ix, size))
        .filter(clear)
        .collect();
    labels.push(chosen);
    labels.sort_by_key(|label| label.ix);
    (size, labels)
}

/// How lit bar `ix` of the effort gauge is (0 to 1) with the light at
/// `level`: bars below it full, the one it is passing through in part.
fn bar_fill(ix: usize, level: f32) -> f32 {
    (level - ix as f32 + 1.0).clamp(0.0, 1.0)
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
        .rounded(px(14.0))
        .child(frost(POPOVER_RADIUS, cx))
        .border_1()
        .border_color(cx.theme().colors.border)
        .shadow_xl()
}

/// A hairline between the picker's sections.
fn divider(inset: bool, cx: &Context<BenCodeApp>) -> gpui::Div {
    div()
        .flex_none()
        .h(px(1.0))
        .when(inset, |el| el.mx_3())
        .bg(cx.theme().colors.border.opacity(0.7))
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
) -> Arc<[ModelOption]> {
    let query = query.trim().to_lowercase();
    let listed = |kind: HarnessKind| -> Arc<[ModelOption]> {
        if let Some(models) = machine
            .and_then(|m| m.models.get(&kind))
            .filter(|m| !m.is_empty())
        {
            return Arc::clone(models);
        }
        catalog::models_for_account(kind, account_for(kind).as_deref())
    };
    let pool = match tab {
        ModelTab::Favorites => favorites
            .iter()
            .filter_map(|k| {
                let kind = catalog::harness_of(k)?;
                listed(kind)
                    .iter()
                    .find(|m| &m.key == k)
                    .cloned()
                    .or_else(|| catalog::find_for_account(k, account_for(kind).as_deref()))
            })
            .collect(),
        ModelTab::Harness(kind) => listed(kind),
    };
    if query.is_empty() {
        return pool;
    }
    pool.iter()
        .filter(|m| {
            format!(
                "{} {} {}",
                m.label,
                m.harness.label(),
                m.provider.as_deref().unwrap_or("")
            )
            .to_lowercase()
            .contains(&query)
        })
        .cloned()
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

    fn visible_models(&self, cx: &Context<Self>) -> Arc<[ModelOption]> {
        // Favorites only offer installed harnesses (MonoCode `visibleHarnesses`).
        let favorites = if self.composer_menus.model_tab == ModelTab::Favorites {
            self.favorite_models
                .iter()
                .filter(|k| catalog::harness_of(k).is_some_and(|h| self.harness_available(h)))
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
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
        self.model_scroll
            .scroll_to_item(self.model_picker_index, gpui::ScrollStrategy::Nearest);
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
        self.composer_menus.model_fork = false;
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
        menus.model_footer_menu = None;
        menus.model_gauge_hover = None;
        menus.model_gauge_from = None;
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
        self.composer_menus.model_fork = false;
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
        self.composer_menus.model_footer_menu = None;
        self.composer_menus.model_gauge_hover = None;
        self.composer_menus.model_gauge_from = None;
        if !automation {
            self.refocus_prompt(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_model_fork(&mut self, cx: &mut Context<Self>) -> bool {
        if self.composer_menus.models_only.is_some()
            || (!self.composer_menus.recent_open && self.composer_menus.model_footer_menu.is_some())
            || !self.can_fork_thread()
        {
            return false;
        }
        self.composer_menus.model_fork = !self.composer_menus.model_fork;
        cx.notify();
        true
    }

    fn model_fork_option(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        self.can_fork_thread().then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(FORK_HEIGHT))
                .px_3()
                .border_t_1()
                .border_color(cx.theme().colors.border.opacity(0.7))
                .child(
                    div().flex_1().child(
                        Checkbox::new("model-new-thread", self.composer_menus.model_fork)
                            .label("New thread with context")
                            .on_change(app_callback_with(cx, |this, checked, cx| {
                                this.composer_menus.model_fork = checked;
                                cx.notify();
                            })),
                    ),
                )
                .child(
                    div()
                        .text_size(Text::Sm.px())
                        .text_color(cx.theme().colors.fg.ink(Ink::Muted))
                        .child("Tab"),
                )
        })
    }

    /// Activates `model_key` if it is not yet current, then applies `id = value`.
    pub(super) fn set_inspected_model_setting(
        &mut self,
        model_key: &str,
        id: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) {
        if self.composer_menus.model_fork {
            if !self.fork_with_model(model_key, cx) {
                return;
            }
        } else if model_key != self.current_model_key(cx) {
            self.composer_menus.model_footer_menu = None;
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
        if self.composer_menus.models_only.is_none() && self.composer_menus.model_fork {
            self.fork_with_model(key, cx);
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
        if self.composer_menus.model_footer_menu.is_some() {
            self.move_footer_menu(delta, cx);
            return;
        }
        let models = self.visible_models(cx);
        let len = models.len();
        if len > 0 {
            self.composer_menus.model_keyboard_highlight = true;
            self.model_picker_index = self
                .model_picker_index
                .saturating_add_signed(delta)
                .min(len - 1);
            // The keyboard's row is the one highlighted, its gauge at rest.
            self.composer_menus.model_hovered =
                models.get(self.model_picker_index).map(|m| m.key.clone());
            self.composer_menus.model_gauge_hover = None;
            self.composer_menus.model_gauge_from = None;
            self.model_scroll
                .scroll_to_item(self.model_picker_index, gpui::ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    /// Enter: picks the highlighted model.
    pub fn pick_highlighted_model(&mut self, cx: &mut Context<Self>) {
        if self.composer_menus.model_footer_menu.is_some() {
            let current = self.current_model_key(cx);
            let index = self.composer_menus.model_footer_index;
            if let Some(choice) = self
                .footer_menu_choices(&current)
                .and_then(|(choices, _)| choices.into_iter().nth(index))
            {
                self.apply_footer_choice(choice, cx);
            }
            return;
        }
        let models = self.visible_models(cx);
        if let Some(model) = models.get(self.model_picker_index).or(models.first()) {
            self.pick_model(&model.key, cx);
        }
    }

    fn select_model_tab(&mut self, tab: ModelTab, cx: &mut Context<Self>) {
        self.composer_menus.model_tab = tab;
        self.composer_menus.model_keyboard_highlight = false;
        self.composer_menus.model_hovered = None;
        self.composer_menus.model_gauge_hover = None;
        self.composer_menus.model_gauge_from = None;
        self.composer_menus.model_footer_menu = None;
        if let ModelTab::Harness(kind) = tab
            && self.composer_machine_id().is_none()
        {
            self.refresh_model_catalog(kind, cx);
        }
        self.model_search_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.highlight_current_model(cx);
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

    /// The current model's settings: its effort (shown as the slider) and
    /// the rest (chips in the bottom bar).
    fn footer_settings(
        &self,
        key: &str,
        values: Option<&Map<String, Value>>,
    ) -> (Option<(ModelSetting, usize)>, Vec<ModelSetting>) {
        let account = self.model_account_for(key);
        let mut effort = None;
        let mut rest = Vec::new();
        for setting in catalog::picker_settings_for(key, account.as_deref()) {
            match effort::index(&setting, values) {
                Some(index) if effort.is_none() => effort = Some((setting, index)),
                _ => rest.push(setting),
            }
        }
        (effort, rest)
    }

    /// Opens `menu` from the bottom bar, or closes it when it is open.
    fn toggle_footer_menu(&mut self, menu: FooterMenu, cx: &mut Context<Self>) {
        let menus = &mut self.composer_menus;
        menus.footer_trigger_press = false;
        menus.model_footer_menu = (menus.model_footer_menu.as_ref() != Some(&menu)).then_some(menu);
        if self.composer_menus.model_footer_menu.is_some() {
            // The menu takes the keys, its cursor on the current choice.
            let current = self.current_model_key(cx);
            self.composer_menus.model_footer_index = self
                .footer_menu_choices(&current)
                .map_or(0, |(_, picked)| picked);
            self.focus_composer_menu(cx);
        } else {
            self.focus_model_search(cx);
        }
        cx.notify();
    }

    /// The open bottom-bar menu's choices, and which one is in effect.
    fn footer_menu_choices(&self, current_key: &str) -> Option<(Vec<FooterChoice>, usize)> {
        match self.composer_menus.model_footer_menu.as_ref()? {
            FooterMenu::Access => {
                let mode = self.session_permission_mode(self.selected_session());
                let choices: Vec<_> = PERMISSION_MODES
                    .iter()
                    .map(|(each, ..)| FooterChoice::Access(*each))
                    .collect();
                let picked = PERMISSION_MODES.iter().position(|(each, ..)| *each == mode);
                Some((choices, picked.unwrap_or(0)))
            }
            FooterMenu::Setting(id) => {
                let values = self.current_model_values();
                let (_, rest) = self.footer_settings(current_key, values);
                let setting = rest.into_iter().find(|s| &s.id == id)?;
                let current = setting.value(values);
                let picked = setting.options.iter().position(|(v, _)| v == current);
                let choices = setting
                    .options
                    .iter()
                    .map(|(value, _)| FooterChoice::Setting {
                        id: setting.id.clone(),
                        value: value.clone(),
                    })
                    .collect();
                Some((choices, picked.unwrap_or(0)))
            }
        }
    }

    /// Applies a bottom-bar menu choice, closing the menu; the keys go back
    /// to the search.
    fn apply_footer_choice(&mut self, choice: FooterChoice, cx: &mut Context<Self>) {
        self.composer_menus.model_footer_menu = None;
        match choice {
            FooterChoice::Access(mode) => self.set_permission_mode(mode, cx),
            FooterChoice::Setting { id, value } => self.set_model_setting(&id, &value, cx),
        }
        self.focus_model_search(cx);
        cx.notify();
    }

    /// ↑/↓ inside the open bottom-bar menu, stopping at the ends.
    fn move_footer_menu(&mut self, delta: isize, cx: &mut Context<Self>) {
        let current = self.current_model_key(cx);
        let len = self
            .footer_menu_choices(&current)
            .map_or(0, |(c, _)| c.len());
        if len > 0 {
            let index = &mut self.composer_menus.model_footer_index;
            *index = index.saturating_add_signed(delta).min(len - 1);
            cx.notify();
        }
    }

    /// Keys when the model popover itself (rather than its search input) holds focus.
    pub(super) fn model_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "down" => self.move_model_picker(1, cx),
            "up" => self.move_model_picker(-1, cx),
            "enter" => self.pick_highlighted_model(cx),
            "tab" => return self.toggle_model_fork(cx),
            "escape" => self.escape_model_picker(cx),
            _ => return false,
        }
        true
    }

    /// Esc: closes the bottom bar's menu if one is open, else the picker.
    pub(crate) fn escape_model_picker(&mut self, cx: &mut Context<Self>) {
        if self.composer_menus.model_footer_menu.take().is_some() {
            self.focus_model_search(cx);
            cx.notify();
        } else {
            self.close_model_picker(cx);
        }
    }

    /// The recent-models menu: ↑/↓ wrap, Enter or Space picks.
    pub(super) fn recent_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if key == "tab" {
            return self.toggle_model_fork(cx);
        }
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

    /// The composer's model picker: the models, then the current model's
    /// effort slider and settings bar, in one card hung above the chip.
    pub(super) fn render_model_picker_popover(
        &self,
        current_key: &str,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let models = self.visible_models(cx);
        let effort = self
            .footer_settings(current_key, self.current_model_values())
            .0
            .is_some();
        let fork = self.model_fork_option(cx);
        let above = Some(self.composer_menus.model_chip_top.get());
        let list_h = fitted_list_height(above, effort, fork.is_some());
        let card = popover_surface(
            popover_card("composer-model-popover", MODEL_MENU_WIDTH, cx)
                .flex()
                .flex_col()
                .child(self.model_picker_body(current_key, models, list_h, cx))
                .children(fork)
                .child(self.model_picker_footer(current_key, cx)),
            cx,
        );
        div()
            .id("composer-model-popover-wrap")
            .track_focus(&self.composer_menus.focus)
            .absolute()
            .bottom(px(32.0))
            .left_0()
            .w(px(MODEL_MENU_WIDTH))
            .child(card)
            .children(self.render_footer_menu(current_key, cx))
    }

    /// Below the models: the current model's name and Effort slider, then
    /// its other settings as chips beside the access mode.
    fn model_picker_footer(&self, current_key: &str, cx: &Context<Self>) -> gpui::Div {
        let colors = &cx.theme().colors;
        let values = self.current_model_values();
        let (effort, rest) = self.footer_settings(current_key, values);
        let heading = gpui::component::h_flex()
            .gap_2()
            .text_size(Text::Md.px())
            .text_color(colors.fg.ink(Ink::Secondary))
            .children(
                catalog::harness_of(current_key).map(|h| HarnessIcon::new(h.id()).size(px(16.0))),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(catalog::label_for(current_key)),
            );
        let slider = effort.map(|(setting, index)| self.footer_effort(&setting, index, cx));
        let chips = rest
            .iter()
            .enumerate()
            .map(|(ix, setting)| self.footer_setting_chip(ix, setting, values, cx));
        let mode = self.session_permission_mode(self.selected_session());
        let (access_label, access_icon) = super::permission_entry(mode);
        let access_open = self.composer_menus.model_footer_menu == Some(FooterMenu::Access);
        let access_color = match mode {
            crate::app::PermissionMode::FullAccess => colors.warning,
            crate::app::PermissionMode::Supervised => colors.success,
            _ => colors.fg.ink(Ink::Secondary),
        };
        let access = footer_menu_trigger(footer_chip("model-footer-access", access_open, cx), cx)
            .tooltip(Tooltip::text("Access"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_footer_menu(FooterMenu::Access, cx)))
            .child(
                Icon::new(access_icon)
                    .size(IconSize::Sm)
                    .color(access_color),
            )
            .child(access_label)
            .child(chevron(cx));
        gpui::component::v_flex()
            .border_t_1()
            .border_color(colors.border.opacity(0.7))
            // A model without an effort shows no name or slider, only
            // the bar.
            .when_some(slider, |el, slider| {
                el.child(
                    gpui::component::v_flex()
                        .gap_2p5()
                        .px(px(FOOTER_PADDING))
                        .pt(px(10.0))
                        .pb(px(4.0))
                        .child(heading)
                        .child(slider),
                )
                .child(divider(false, cx))
            })
            .child(
                div()
                    .h(px(BAR_HEIGHT))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .children(chips)
                    .child(div().flex_1())
                    .child(access),
            )
    }

    /// The Effort slider over the full width, each stop named below it;
    /// a name is a click target too.
    fn footer_effort(&self, setting: &ModelSetting, index: usize, cx: &Context<Self>) -> gpui::Div {
        let colors = &cx.theme().colors;
        let width = MODEL_MENU_WIDTH - 2.0 - FOOTER_PADDING * 2.0;
        let count = setting.options.len();
        let weak = cx.entity().downgrade();
        let id = setting.id.clone();
        let options = setting.options.clone();
        let slider = bencode_ui::forms::Slider::new(
            SharedString::from(format!("model-effort-{}", setting.id)),
            index as f64,
        )
        .range(0.0, (count - 1) as f64)
        .spectrum(
            setting.menu_label().to_string(),
            setting.options[index].1.clone(),
        )
        .on_change(move |at, _, cx| {
            if let Some((value, _)) = options.get(at.round() as usize)
                && let Err(err) = weak.update(cx, |this, cx| this.set_model_setting(&id, value, cx))
            {
                log::debug!("effort changed after app drop: {err:#}");
            }
        });
        let names: Vec<&str> = setting.options.iter().map(|(_, n)| n.as_str()).collect();
        let sizes = [Text::Sm, Text::Xs].map(Text::size);
        let (size, placed) = stop_labels(&names, index, width, &sizes);
        let labels = placed.into_iter().map(|at| {
            let picked = at.ix == index;
            let (value, label) = setting.options[at.ix].clone();
            let id = setting.id.clone();
            div()
                .id(SharedString::from(format!("model-effort-stop-{}", at.ix)))
                .absolute()
                .top_0()
                .left(px(at.left))
                .w(px(at.width))
                .flex()
                .justify_center()
                .cursor_pointer()
                .whitespace_nowrap()
                .text_size(px(size))
                .text_color(if picked {
                    colors.fg
                } else {
                    colors.fg.ink(Ink::Muted)
                })
                .when(picked, |el| el.font_weight(FontWeight::SEMIBOLD))
                .hover(|s| s.text_color(colors.fg))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_model_setting(&id, &value, cx)),
                )
                .child(label)
        });
        gpui::component::v_flex()
            .gap_1p5()
            .child(slider)
            .child(div().relative().h(px(16.0)).children(labels))
    }

    /// A setting of the current model in the bottom bar: a toggle flips
    /// (lit while on), a select opens its choices.
    fn footer_setting_chip(
        &self,
        ix: usize,
        setting: &ModelSetting,
        values: Option<&Map<String, Value>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let icon = match setting.id.as_str() {
            "fast" | "serviceTier" => Some(IconName::Zap),
            "thinking" => Some(IconName::Sparkles),
            "context" => Some(IconName::Gauge),
            _ => None,
        };
        let id = SharedString::from(format!("model-footer-setting-{ix}"));
        if let Some(switch) = footer_switch(setting, values) {
            let (setting_id, next) = (setting.id.clone(), switch.next);
            return footer_chip(id, switch.on, cx)
                .tooltip(Tooltip::text(format!(
                    "{}: {}",
                    setting.menu_label(),
                    if switch.on { "On" } else { "Off" }
                )))
                .on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.set_model_setting(&setting_id, &next, cx)
                    }),
                )
                .when(!switch.on, |el| el.text_color(colors.fg.ink(Ink::Muted)))
                .children(icon.map(|icon| {
                    Icon::new(icon).size(IconSize::Sm).color(if switch.on {
                        colors.fg
                    } else {
                        colors.fg.ink(Ink::Muted)
                    })
                }))
                .child(switch.label)
                .into_any_element();
        }
        // A select with more choices opens them.
        let menu = FooterMenu::Setting(setting.id.clone());
        let open = self.composer_menus.model_footer_menu.as_ref() == Some(&menu);
        footer_menu_trigger(footer_chip(id, open, cx), cx)
            .tooltip(Tooltip::text(setting.menu_label().to_string()))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_footer_menu(menu.clone(), cx)))
            .children(icon.map(|icon| {
                Icon::new(icon)
                    .size(IconSize::Sm)
                    .color(colors.fg.ink(Ink::Secondary))
            }))
            .child(setting.value_label(values).to_string())
            .child(chevron(cx))
            .into_any_element()
    }

    /// The choices of the bottom bar's open menu, hung above it: a select
    /// from its left, the access mode from its right.
    fn render_footer_menu(&self, current_key: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.composer_menus.model_footer_menu.as_ref()?;
        let colors = &cx.theme().colors;
        let fg = colors.fg;
        let row = |id: SharedString, picked: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(px(32.0))
                .px_2()
                .rounded(px(8.0))
                .cursor_pointer()
                .text_size(Text::Md.px())
                .text_color(fg)
                .hover(move |s| s.bg(fg.fill(Fill::Hover)))
                .when(picked, |el| el.bg(fg.fill(Fill::Hover)))
        };
        let check = |picked: bool| {
            picked.then(|| {
                Icon::new(IconName::Check)
                    .size(IconSize::Xs)
                    .color(fg.ink(Ink::Secondary))
            })
        };
        let (choices, picked) = self.footer_menu_choices(current_key)?;
        let cursor = self.composer_menus.model_footer_index;
        let values = self.current_model_values();
        let rows = choices.into_iter().enumerate().map(|(ix, choice)| {
            let (label, icon, hint) = match &choice {
                FooterChoice::Access(mode) => PERMISSION_MODES
                    .iter()
                    .find(|(each, ..)| each == mode)
                    .map_or((String::new(), None, None), |(_, label, hint, icon)| {
                        (label.to_string(), Some(*icon), Some(*hint))
                    }),
                FooterChoice::Setting { id, value } => {
                    let (_, rest) = self.footer_settings(current_key, values);
                    let label = rest
                        .iter()
                        .find(|s| &s.id == id)
                        .and_then(|s| s.options.iter().find(|(v, _)| v == value))
                        .map_or_else(|| value.clone(), |(_, label)| label.clone());
                    (label, None, None)
                }
            };
            row(
                SharedString::from(format!("model-footer-choice-{ix}")),
                ix == cursor,
            )
            .when_some(hint, |el, hint| el.tooltip(Tooltip::text(hint)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.apply_footer_choice(choice.clone(), cx);
            }))
            .children(icon.map(|icon| {
                Icon::new(icon)
                    .size(IconSize::Sm)
                    .color(fg.ink(Ink::Secondary))
            }))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(check(ix == picked))
            .into_any_element()
        });
        let right = matches!(menu, FooterMenu::Access);
        let menu = div()
            .id("model-footer-menu")
            // A press anywhere else in the picker closes it; on its own
            // chip, the chip's click does.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                let menus = &mut this.composer_menus;
                if !std::mem::take(&mut menus.footer_trigger_press)
                    && menus.model_footer_menu.take().is_some()
                {
                    cx.notify();
                }
            }))
            .absolute()
            .bottom(px(BAR_HEIGHT - 4.0))
            .map(|el| {
                if right {
                    el.right(px(8.0))
                } else {
                    el.left(px(8.0))
                }
            })
            .w(px(FOOTER_MENU_WIDTH))
            .p_1()
            .rounded(px(12.0))
            .child(frost(POPOVER_RADIUS, cx))
            .border_1()
            .border_color(colors.border)
            .shadow_xl()
            .children(rows);
        Some(popover_surface(menu, cx).into_any_element())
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
            .child(self.model_picker_body(current_key, models, list_height(), cx))
    }

    /// The search bar, the provider tabs, and the scrolling models.
    fn model_picker_body(
        &self,
        current_key: &str,
        models: Arc<[ModelOption]>,
        list_h: f32,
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
                .rounded(px(8.0))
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
                .size(IconSize::Md)
                .color(if tab == ModelTab::Favorites {
                    colors.fg
                } else {
                    colors.fg.ink(Ink::Secondary)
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
                    .size(px(20.0))
                    .into_any_element(),
            )
        });
        let add_provider = div()
            .id("model-tab-add")
            .size(px(PROVIDER_TAB_SIZE))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .cursor_pointer()
            .ghost_surface(false, colors.fg)
            .tooltip(Tooltip::text("Providers"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_model_picker(cx);
                this.open_settings_tab(crate::ui::settings_modal::SettingsTab::Providers, cx);
            }))
            .child(
                Icon::new(IconName::Plus)
                    .size(IconSize::Md)
                    .color(colors.fg.ink(Ink::Secondary)),
            );
        let tabs = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .pt_2()
            .pb_1()
            .child(favorites_tab)
            .children(harness_tabs)
            .child(div().flex_1())
            .child(add_provider);
        let search_focus = self.model_search_input.read(cx).focus_handle(cx);
        let search = div()
            .id("model-search-row")
            .h(px(SEARCH_HEIGHT))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .cursor_text()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                window.focus(&search_focus, cx);
            })
            .child(
                Icon::new(IconName::Search)
                    .size(IconSize::Sm)
                    .color(colors.fg.ink(Ink::Muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(Text::Base.px())
                    .child(self.model_search_input.clone()),
            );
        let loading = query.trim().is_empty()
            && self.composer_machine_id().is_none()
            && matches!(tab, ModelTab::Harness(kind) if self.is_catalog_loading(kind));
        // Built-in models show while an account's first list loads: said
        // so below them, as the list may still change.
        let first_load = matches!(tab, ModelTab::Harness(kind)
            if !catalog::has_account_models(kind, Some(&self.catalog_account_id(kind))));
        let list = div().flex_none().h(px(list_h));
        let list = if models.is_empty() {
            list.p(px(LIST_PADDING)).child(
                div()
                    .px_2()
                    .py_3()
                    .text_size(Text::Base.px())
                    .text_color(colors.fg.ink(Ink::Secondary))
                    .child(gpui::component::live_region::LiveRegion::new(
                        "model-picker-status",
                        if tab == ModelTab::Favorites && query.trim().is_empty() {
                            "No favorite models"
                        } else if loading {
                            "Loading models…"
                        } else {
                            "No matching models"
                        },
                    )),
            )
        } else {
            let key = current_key.to_owned();
            let count = models.len() + usize::from(loading && first_load);
            let rows = cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|ix| {
                        let Some(model) = models.get(ix) else {
                            return gpui::component::h_flex()
                                .h(px(OPTION_HEIGHT))
                                .px_2()
                                .text_size(Text::Sm.px())
                                .text_color(cx.theme().colors.fg.ink(Ink::Muted))
                                .child(gpui::component::live_region::LiveRegion::new(
                                    "model-picker-account-loading",
                                    "Loading this account's models…",
                                ))
                                .into_any_element();
                        };
                        let highlighted = this.composer_menus.model_hovered.as_deref()
                            == Some(model.key.as_str())
                            || (show_cursor && ix == active);
                        this.model_row(model, &key, highlighted, cx)
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            });
            list.child(
                gpui::uniform_list("model-flyout-list", count, rows)
                    .track_scroll(&self.model_scroll)
                    .size_full()
                    .p(px(LIST_PADDING)),
            )
        };
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(search)
            .child(divider(true, cx))
            .child(tabs)
            .child(list)
    }

    /// One model: its harness icon and name, checked when current. Under
    /// the pointer it shows its effort as a gauge (each bar a level, a
    /// click sets it) and its favourite star; a favourite's star stays.
    fn model_row(
        &self,
        model: &ModelOption,
        current_key: &str,
        highlighted: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let colors = &cx.theme().colors;
        let key = model.key.clone();
        let favorited = self.favorite_models.contains(&key);
        let (pick_key, hover_key, star_key) = (key.clone(), key.clone(), key.clone());
        let group = SharedString::from(format!("model-row-{key}"));
        let star_tip = if favorited {
            "Remove from favorites"
        } else {
            "Add to favorites"
        };
        let is_current = key == current_key;
        // Settings follow the composer's model; the models on their own
        // pick a model only.
        let gauge = (highlighted && self.composer_menus.models_only.is_none())
            .then(|| self.effort_gauge(&key, is_current, cx))
            .flatten();
        let fg = colors.fg;
        div()
            .id(SharedString::from(format!("model-opt-{key}")))
            .group(group.clone())
            .flex()
            .items_center()
            .gap_2p5()
            // A uniform list lays each row out by itself, as wide as it asks.
            .w_full()
            .h(px(OPTION_HEIGHT))
            .px_2()
            .rounded(px(8.0))
            .cursor_pointer()
            .text_color(fg)
            .when(highlighted, |el| el.bg(fg.fill(Fill::Hover)))
            .hover(move |s| s.bg(fg.fill(Fill::Hover)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered
                    && this.composer_menus.model_hovered.as_deref() != Some(hover_key.as_str())
                {
                    this.composer_menus.model_keyboard_highlight = false;
                    this.composer_menus.model_hovered = Some(hover_key.clone());
                    this.composer_menus.model_gauge_hover = None;
                    this.composer_menus.model_gauge_from = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick_model(&pick_key, cx);
            }))
            .child(
                HarnessIcon::new(model.harness.id())
                    .size(px(18.0))
                    .into_any_element(),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.0)
                    .truncate()
                    .text_size(Text::Base.px())
                    .child(model.label.clone()),
            )
            .when(is_current, |el| {
                el.child(
                    Icon::new(IconName::Check)
                        .size(IconSize::Sm)
                        .color(fg.ink(Ink::Muted)),
                )
            })
            // Favorites mix providers, so a row names its own when the
            // harness has several.
            .when_some(
                model
                    .provider
                    .clone()
                    .filter(|_| self.composer_menus.model_tab == ModelTab::Favorites),
                |el, provider| {
                    el.child(
                        div()
                            .max_w(px(96.0))
                            .flex_none()
                            .truncate()
                            .text_size(Text::Xs.px())
                            .text_color(fg.ink(Ink::Muted))
                            .child(provider),
                    )
                },
            )
            .child(div().flex_1())
            .children(gauge)
            .child(
                div()
                    .id(SharedString::from(format!("model-star-{key}")))
                    .size(px(26.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .when(!favorited && !highlighted, |el| {
                        el.opacity(0.0)
                            .group_hover(group.clone(), |s| s.opacity(1.0))
                    })
                    .hover(move |s| s.bg(fg.fill(Fill::Selected)))
                    .tooltip(Tooltip::text(star_tip))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_favorite_model(&star_key, cx);
                    }))
                    .child(
                        Icon::new(IconName::Star)
                            .size(IconSize::Sm)
                            .color(if favorited {
                                colors.warning
                            } else {
                                fg.ink(Ink::Secondary)
                            }),
                    ),
            )
    }

    /// A model's effort as rising bars, lit up to its level, its name
    /// beside them. The pointer over a bar previews that level (the bars
    /// and the name ease over to it); a click picks the model at that
    /// level and closes the picker.
    fn effort_gauge(&self, key: &str, is_current: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let preview;
        let values = if is_current {
            self.current_model_values()
        } else {
            preview = self.preferred_model_settings(key, self.current_model_values());
            Some(&preview)
        };
        let (effort, _) = self.footer_settings(key, values);
        let (setting, index) = effort?;
        let colors = &cx.theme().colors;
        let (fg, accent) = (colors.fg, colors.accent);
        let still = crate::ui::spinner::still(cx);
        let count = setting.options.len();
        let hovered = self
            .composer_menus
            .model_gauge_hover
            .filter(|ix| *ix < count);
        let shown = hovered.unwrap_or(index);
        // Under the pointer the lit bars take the accent, the current level
        // too.
        let previewing = hovered.is_some();
        // Where the gauge eases from: the last level shown, or nothing lit
        // as it first appears, so its bars rise to the level.
        let (from, from_preview) = self
            .composer_menus
            .model_gauge_from
            .filter(|(level, _)| *level < count)
            .map_or((-1.0, false), |(level, preview)| (level as f32, preview));
        let off = fg.opacity(0.22);
        let (from_on, on) = (
            if from_preview { accent } else { fg },
            if previewing { accent } else { fg },
        );
        let bars = setting.options.iter().enumerate().map(|(ix, (value, _))| {
            let (key, id, value) = (key.to_string(), setting.id.clone(), value.clone());
            let height = 6.0 + 10.0 * ix as f32 / (count - 1).max(1) as f32;
            let paint = move |el: gpui::Div, t: f32| {
                let fill = bar_fill(ix, from + (shown as f32 - from) * t);
                el.h(px(height)).bg(off.mix(&from_on.mix(&on, t), fill))
            };
            let bar = div().w(px(3.0)).rounded_full();
            let bar = if still {
                paint(bar, 1.0).into_any_element()
            } else {
                // One run per change of level or colour, shared by the bars,
                // so the light sweeps across them from where it was.
                bar.with_animation(
                    SharedString::from(format!(
                        "model-gauge-bar-{key}-{ix}-{from}-{from_preview}-{shown}-{previewing}"
                    )),
                    gpui::Animation::new(GAUGE_EASE).with_easing(gpui::ease_out_quint()),
                    paint,
                )
                .into_any_element()
            };
            div()
                .id(SharedString::from(format!("model-gauge-{key}-{ix}")))
                .h(px(20.0))
                .w(px(7.0))
                .flex()
                .items_end()
                .justify_center()
                .pb(px(2.0))
                .cursor_pointer()
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    let menus = &mut this.composer_menus;
                    let next = if *over {
                        Some(ix)
                    } else {
                        menus.model_gauge_hover.filter(|h| *h != ix)
                    };
                    if menus.model_gauge_hover != next {
                        let was = menus.model_gauge_hover;
                        menus.model_gauge_from = Some((was.unwrap_or(index), was.is_some()));
                        menus.model_gauge_hover = next;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Like a click on the row: the model, at this level,
                    // and the picker closes.
                    cx.stop_propagation();
                    this.set_inspected_model_setting(&key, &id, &value, cx);
                    this.close_model_picker(cx);
                }))
                .child(bar)
        });
        let name = div()
            .whitespace_nowrap()
            .text_size(Text::Sm.px())
            .text_color(if hovered.is_some() {
                fg
            } else {
                fg.ink(Ink::Secondary)
            })
            .child(setting.options[shown].1.clone());
        let name = if still {
            name.into_any_element()
        } else {
            name.with_animation(
                SharedString::from(format!("model-gauge-name-{key}-{shown}")),
                gpui::Animation::new(GAUGE_EASE).with_easing(gpui::ease_out_quint()),
                |el, t| el.opacity(t).mt(px(4.0 * (1.0 - t))),
            )
            .into_any_element()
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                // The name keeps its room so the bars never shift.
                .child(div().min_w(px(64.0)).flex().justify_end().child(name))
                .child(div().flex().items_end().children(bars))
                .into_any_element(),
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
            .children(self.model_fork_option(cx))
    }
}

/// A bottom-bar setting that reads as one on/off chip: a toggle, or a
/// two-way select whose other choice is "fast" (Codex's service tier).
#[derive(Debug, PartialEq)]
struct FooterSwitch {
    label: String,
    on: bool,
    /// The value a click sets.
    next: String,
}

fn footer_switch(
    setting: &ModelSetting,
    values: Option<&Map<String, Value>>,
) -> Option<FooterSwitch> {
    let current = setting.value(values);
    if setting.kind == SettingKind::Toggle {
        let on = current == "true";
        return Some(FooterSwitch {
            label: setting.label.clone(),
            on,
            next: if on { "false" } else { "true" }.into(),
        });
    }
    let [a, b] = setting.options.as_slice() else {
        return None;
    };
    let is_fast = |(value, label): &(String, String)| {
        value.eq_ignore_ascii_case("fast") || label.eq_ignore_ascii_case("fast")
    };
    let (fast, other) = match (is_fast(a), is_fast(b)) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return None,
    };
    let on = current == fast.0;
    Some(FooterSwitch {
        label: fast.1.clone(),
        on,
        next: if on { other.0.clone() } else { fast.0.clone() },
    })
}

/// A bottom-bar chip that opens a menu: its press is marked first, so the
/// open menu's outside-press leaves the toggling to the chip's click.
fn footer_menu_trigger(
    chip: gpui::Stateful<gpui::Div>,
    cx: &Context<BenCodeApp>,
) -> gpui::Stateful<gpui::Div> {
    chip.capture_any_mouse_down(cx.listener(|this, _, _, _| {
        this.composer_menus.footer_trigger_press = true;
    }))
}

/// A ghost chip of the picker's bottom bar.
fn footer_chip(
    id: impl Into<gpui::ElementId>,
    active: bool,
    cx: &Context<BenCodeApp>,
) -> gpui::Stateful<gpui::Div> {
    let fg = cx.theme().colors.fg;
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(30.0))
        .px_2p5()
        .rounded(px(8.0))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(Text::Md.px())
        .text_color(fg)
        .bg(fg.fill(if active { Fill::Selected } else { Fill::Hover }))
        .hover(move |s| s.bg(fg.fill(Fill::Selected)))
}

fn chevron(cx: &Context<BenCodeApp>) -> Icon {
    Icon::new(IconName::ChevronUp)
        .size(IconSize::Xs)
        .color(cx.theme().colors.fg.ink(Ink::Muted))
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
    fn effort_names_centre_on_their_stops_and_never_touch() {
        let width = 300.0;
        let sizes = [11.0, 10.0];
        let four = ["Low", "Medium", "High", "Max"];
        let (size, labels) = stop_labels(&four, 1, width, &sizes);
        assert_eq!(size, 11.0);
        assert_eq!(labels.len(), 4);
        // The ends stay inside the rail; a middle name centres on its stop.
        assert_eq!(labels[0].left, 0.0);
        let end = labels[3];
        assert_eq!(end.left + end.width, width);
        let stop = RAIL_INSET + (width - RAIL_INSET * 2.0) / 3.0;
        assert!((labels[1].left + labels[1].width / 2.0 - stop).abs() < 0.01);
        // Too many long names for the rail: the picked one and the ends.
        let seven = [
            "Low",
            "Medium",
            "High",
            "Extra High",
            "Max",
            "Ultracode",
            "Ultrathink",
        ];
        let (_, labels) = stop_labels(&seven, 2, width, &sizes);
        assert_eq!(labels.iter().map(|l| l.ix).collect::<Vec<_>>(), [0, 2, 6]);
        // An end that would touch the picked name gives way.
        let (_, labels) = stop_labels(&seven, 5, width, &sizes);
        assert_eq!(labels.iter().map(|l| l.ix).collect::<Vec<_>>(), [0, 5]);
    }

    #[test]
    fn gauge_light_sweeps_bar_by_bar() {
        // Nothing lit, then level 2: bars 0..=2 full, the rest dark.
        assert_eq!(bar_fill(0, -1.0), 0.0);
        assert_eq!(
            (0..4).map(|ix| bar_fill(ix, 2.0)).collect::<Vec<_>>(),
            [1.0, 1.0, 1.0, 0.0]
        );
        // Halfway from level 1 to 2, bar 2 is half lit.
        assert_eq!(bar_fill(2, 1.5), 0.5);
    }

    #[test]
    fn a_fast_tier_reads_as_one_switch() {
        let tier = ModelSetting::select(
            "serviceTier",
            "Service Tier",
            "default",
            &[("default", "Standard"), ("fast", "Fast")],
        );
        let off = footer_switch(&tier, None).unwrap();
        assert_eq!(
            (off.label.as_str(), off.on, off.next.as_str()),
            ("Fast", false, "fast")
        );
        let mut values = Map::new();
        values.insert("serviceTier".into(), Value::String("fast".into()));
        let on = footer_switch(&tier, Some(&values)).unwrap();
        assert_eq!((on.on, on.next.as_str()), (true, "default"));
        // Other selects keep their menu.
        let context = catalog::context_window("200k");
        assert_eq!(footer_switch(&context, None), None);
        let fast = ModelSetting::toggle("fast", "Fast");
        assert_eq!(footer_switch(&fast, None).unwrap().next, "true");
    }

    #[test]
    fn a_short_window_shortens_the_list_not_the_card() {
        let full = list_height();
        // Unmeasured, or room to spare: six rows.
        assert_eq!(fitted_list_height(None, true, false), full);
        assert_eq!(fitted_list_height(Some(900.0), true, false), full);
        // Tight: the list gives up the difference, never below two rows.
        let tight = CARD_MARGIN + CARD_CHROME + FOOTER_BAR + EFFORT_BLOCK + 100.0;
        assert_eq!(fitted_list_height(Some(tight), true, false), 100.0);
        assert_eq!(
            fitted_list_height(Some(120.0), true, false),
            2.0 * OPTION_HEIGHT + LIST_PADDING * 2.0
        );
        assert_eq!(
            fitted_list_height(Some(tight + FORK_HEIGHT), true, true),
            100.0
        );
        // Without an effort the slider's room goes to the list.
        assert!(fitted_list_height(Some(tight), false, false) > 100.0);
    }
}
