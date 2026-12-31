mod calendar;
mod canvas;
mod chart;
mod dashboard;
mod files;
mod generative;
mod interaction;
mod maps;
mod media;
mod messaging;
mod misc;
mod onboarding;
mod palette;
mod platform;
mod project;
mod tokens;
mod tooling;

use std::time::Duration;

use gpui::{App, Global, SharedString, WindowAppearance};
use web_time::Instant;

use crate::motion;
pub use palette::{HUE_NAMES, Mix, Palette, Syntax};
pub use platform::Platform;
pub(crate) use tokens::px_to_rems;
pub use tokens::{
    AvatarSize, ControlSize, Density, Elevation, Fill, IconSize, Ink, InteractiveSurface, Radius,
    TextSize, Tone,
};

const FRAME: Duration = Duration::from_millis(8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Light,
    Dark,
}

impl From<WindowAppearance> for Mode {
    fn from(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Mode::Light,
        }
    }
}

/// Design tokens. One global per app.
pub struct Theme {
    mode: Mode,
    high_contrast: bool,
    color_blind_safe: bool,
    transition: u64,
    custom: [Option<Palette>; 2],
    pub colors: Palette,
    pub density: Density,
    pub radius_scale: f32,
    pub font_scale: f32,
    pub font_family: SharedString,
    pub mono_family: SharedString,
    pub reduced_motion: bool,
    pub platform: Platform,
}

impl Global for Theme {}

pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

impl Theme {
    pub(crate) fn init(cx: &mut App) {
        gpui::init(cx);
        crate::editor::init_languages(cx);
        cx.set_global(Theme {
            mode: Mode::Light,
            high_contrast: false,
            color_blind_safe: false,
            transition: 0,
            custom: [None, None],
            colors: Palette::light(false),
            density: Density::Standard,
            radius_scale: 1.0,
            font_scale: 1.0,
            // The system's faces: San Francisco and SF Mono on macOS.
            font_family: ".SystemUIFont".into(),
            mono_family: ".AppleSystemUIFontMonospaced".into(),
            reduced_motion: false,
            platform: Platform::current(),
        });
        Self::sync_components(cx);
    }

    fn sync_components(cx: &mut App) {
        use gpui::component::{Theme as KitTheme, ThemeMode};
        let theme = cx.theme();
        let mode = if theme.is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let colors = theme.colors.clone();
        let font = theme.font_family.clone();
        let mono = theme.mono_family.clone();
        let radius = theme.radius(Radius::Md).to_pixels(gpui::px(16.0));
        let radius_lg = theme.radius(Radius::Lg).to_pixels(gpui::px(16.0));
        if KitTheme::global(cx).mode != mode {
            KitTheme::change(mode, None, cx);
        }
        KitTheme::update(cx, |kit| {
            kit.font_family = font;
            kit.mono_font_family = mono;
            let editor = &mut std::sync::Arc::make_mut(&mut kit.highlight_theme).style;
            editor.editor_background = Some(colors.surface);
            editor.editor_foreground = Some(colors.fg);
            // The file editor sits on the pane's own fill, glass included. Kit
            // clips scrolled code at the gutter, so nothing shows through it.
            editor.editor_gutter_background = Some(gpui::transparent_black());
            // Kit lays this twice over the gutter: kept faint for that.
            editor.editor_active_line = Some(colors.fg.opacity(0.035));
            editor.editor_line_number = Some(colors.fg_subtle);
            editor.editor_active_line_number = Some(colors.fg);
            kit.radius = radius;
            kit.radius_lg = radius_lg;
            let c = &mut kit.colors;
            // The shell paints the background, including the native glass.
            c.background = gpui::transparent_black();
            c.foreground = colors.fg;
            c.muted = colors.sunken;
            c.muted_foreground = colors.fg_muted;
            c.border = colors.border;
            c.input = colors.border_strong;
            c.primary = colors.accent;
            c.primary_hover = colors.accent_hover;
            c.primary_foreground = colors.on_accent;
            c.secondary = colors.surface;
            c.secondary_foreground = colors.fg;
            c.secondary_hover = colors.hover;
            c.secondary_active = colors.active;
            c.ring = colors.focus;
            c.caret = colors.accent;
            c.selection = colors.selection;
            c.accent = colors.selection;
            c.accent_foreground = colors.fg;
            c.popover = colors.overlay;
            c.popover_foreground = colors.fg;
            c.link = colors.link;
            c.danger = colors.danger;
            c.danger_foreground = colors.on_accent;
            c.info = colors.info;
            c.info_foreground = colors.on_accent;
            c.success = colors.success;
            c.success_foreground = colors.on_accent;
            c.warning = colors.warning;
            c.warning_foreground = colors.on_accent;
            c.progress_bar = colors.accent;
            c.skeleton = colors.fg.fill(Fill::Strong);
            c.switch = colors.border_strong;
            c.switch_thumb = colors.on_accent;
            c.list = gpui::transparent_black();
            c.list_head = gpui::transparent_black();
            c.list_even = gpui::transparent_black();
            c.list_hover = colors.hover;
            c.list_active = colors.selection;
            c.list_active_border = colors.focus;
            c.list_highlight_foreground = colors.accent;
            // Kit's defaults are an opaque white/near-black sheet; tables sit
            // on BenCode's glass like every other block.
            c.table = gpui::transparent_black();
            c.table_head = gpui::transparent_black();
            c.table_foot = gpui::transparent_black();
            c.table_even = gpui::transparent_black();
            c.table_head_foreground = colors.fg_muted;
            c.table_foot_foreground = colors.fg_muted;
            c.table_hover = colors.hover;
            c.table_active = colors.selection;
            c.table_active_border = colors.focus;
            c.table_row_border = colors.border;
        });
        let base = gpui::base::Theme::global_mut(cx);
        let motion = base
            .scrollbar
            .motion()
            .with_idle(std::time::Duration::from_secs(1))
            .with_exit(std::time::Duration::from_millis(300));
        base.scrollbar = base.scrollbar.clone().with_motion(motion);
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn is_dark(&self) -> bool {
        self.mode == Mode::Dark
    }

    /// Cross-fades the palette to `mode`.
    pub fn set_mode(mode: Mode, cx: &mut App) {
        log::info!("theme: mode -> {mode:?}");
        cx.global_mut::<Theme>().mode = mode;
        Self::fade_to_target(cx);
    }

    /// Sets `mode` at once, stopping any fade under way.
    pub fn set_mode_now(mode: Mode, cx: &mut App) {
        log::info!("theme: mode -> {mode:?}, at once");
        let theme = cx.global_mut::<Theme>();
        theme.mode = mode;
        theme.transition += 1;
        theme.colors = theme.target();
        Self::sync_components(cx);
    }

    /// The owner's palette for `mode`, as an edited or imported theme gives, or none to bring the built-in one back. The colors fade to it when `mode` shows. High contrast and color-blind safe charts change the built-in palettes alone.
    pub fn set_palette(mode: Mode, palette: Option<Palette>, cx: &mut App) {
        log::info!(
            "theme: {mode:?} palette -> {}",
            if palette.is_some() {
                "the owner's"
            } else {
                "the built-in one"
            }
        );
        cx.global_mut::<Theme>().custom[mode as usize] = palette;
        Self::fade_to_target(cx);
    }

    fn target(&self) -> Palette {
        if let Some(palette) = &self.custom[self.mode as usize] {
            return palette.clone();
        }
        let mut palette = match self.mode {
            Mode::Light => Palette::light(self.high_contrast),
            Mode::Dark => Palette::dark(self.high_contrast),
        };
        if self.color_blind_safe {
            palette.chart = palette::color_blind_chart(self.mode);
        }
        palette
    }

    fn fade_to_target(cx: &mut App) {
        let duration = motion::duration(motion::THEME, cx);
        let theme = cx.global_mut::<Theme>();
        theme.transition += 1;
        let (id, from, to) = (theme.transition, theme.colors.clone(), theme.target());
        let start = Instant::now();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0);
                let running = cx.update(|cx| {
                    let theme = cx.global_mut::<Theme>();
                    if theme.transition != id {
                        return false;
                    }
                    theme.colors = from.mix(&to, motion::ease_in_out_cubic(t));
                    Self::sync_components(cx);
                    t < 1.0
                });
                if !running {
                    return;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use gpui::component::{Theme as KitTheme, ThemeMode};

    use super::*;

    #[gpui::test]
    fn sync_components_maps_semantic_tokens_for_both_modes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(cx);
            for (mode, expected) in [
                (Mode::Light, ThemeMode::Light),
                (Mode::Dark, ThemeMode::Dark),
            ] {
                Theme::set_mode_now(mode, cx);
                let colors = cx.theme().colors.clone();
                let kit = KitTheme::global(cx);
                assert_eq!(kit.mode, expected);
                let editor = &kit.highlight_theme.style;
                assert_eq!(editor.editor_background, Some(colors.surface));
                assert_eq!(
                    editor.editor_gutter_background,
                    Some(gpui::transparent_black())
                );
                assert!(editor.editor_active_line.is_some_and(|line| line.a < 0.1));
                assert_eq!(editor.editor_line_number, Some(colors.fg_subtle));
                assert_eq!(editor.editor_active_line_number, Some(colors.fg));
                assert_eq!(kit.colors.info, colors.info);
                assert_eq!(kit.colors.success, colors.success);
                assert_eq!(kit.colors.warning, colors.warning);
                assert_eq!(kit.colors.danger, colors.danger);
                assert_eq!(kit.colors.link, colors.link);
                assert_eq!(kit.colors.caret, colors.accent);
                assert_eq!(kit.colors.selection, colors.selection);
                assert_eq!(kit.colors.progress_bar, colors.accent);
                assert_eq!(kit.colors.skeleton, colors.fg.fill(Fill::Strong));
                assert_eq!(kit.colors.list, gpui::transparent_black());
            }
        });
    }
}
