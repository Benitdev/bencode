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
        if KitTheme::global(cx).mode != mode {
            KitTheme::change(mode, None, cx);
        }
        KitTheme::update(cx, |kit| {
            kit.font_family = font;
            kit.mono_font_family = mono;
            kit.radius = radius;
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
            c.accent = colors.selection;
            c.accent_foreground = colors.fg;
            c.popover = colors.overlay;
            c.popover_foreground = colors.fg;
            c.danger = colors.danger;
            c.switch = colors.border_strong;
            c.switch_thumb = colors.on_accent;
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
