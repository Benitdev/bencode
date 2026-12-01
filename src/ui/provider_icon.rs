//! Provider and harness vector icons, matching MonoCode's HarnessIcon.
//!
//! Renders native vector SVG icons for all supported providers:
//! Claude, Codex (OpenAI), Antigravity, Cursor, OpenCode, Pi, Grok, Fx, Omp, Hermes.
//!
//! Multi-color marks (`codex`, `antigravity`) render via `gpui::img()` from SVG
//! bytes because `gpui::svg()` only paints a single `currentColor`.

use std::sync::{Arc, LazyLock};

use bencode_ui::theme::ActiveTheme;
use gpui::{
    App, Hsla, Image, ImageFormat, IntoElement, ObjectFit, Pixels, RenderOnce, Styled,
    StyledImage, Window, img, svg,
};

use crate::ui::scale::px;

const CLAUDE_SVG: &[u8] = include_bytes!("../../assets/providers/claude.svg");
const CODEX_SVG: &[u8] = include_bytes!("../../assets/providers/codex.svg");
const ANTIGRAVITY_SVG: &[u8] = include_bytes!("../../assets/providers/antigravity.svg");
const CURSOR_SVG: &[u8] = include_bytes!("../../assets/providers/cursor.svg");
const OPENCODE_SVG: &[u8] = include_bytes!("../../assets/providers/opencode.svg");
const PI_SVG: &[u8] = include_bytes!("../../assets/providers/pi.svg");
const GROK_SVG: &[u8] = include_bytes!("../../assets/providers/grok.svg");
const FX_SVG: &[u8] = include_bytes!("../../assets/providers/fx.svg");
const OMP_SVG: &[u8] = include_bytes!("../../assets/providers/omp.svg");
const HERMES_SVG: &[u8] = include_bytes!("../../assets/providers/hermes.svg");

// Cached once so each instance keeps a stable ImageId and GPUI never re-rasterizes.
static CODEX_IMAGE: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Svg, CODEX_SVG.to_vec())));
static ANTIGRAVITY_IMAGE: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        ANTIGRAVITY_SVG.to_vec(),
    ))
});

fn normalize_harness_key(harness: &str) -> &str {
    harness.split(':').next().unwrap_or(harness).trim()
}

/// Returns the embedded SVG vector bytes for a given provider harness id.
pub fn harness_svg_data(harness: &str) -> &'static [u8] {
    let key = normalize_harness_key(harness);
    if key.eq_ignore_ascii_case("claude") {
        CLAUDE_SVG
    } else if key.eq_ignore_ascii_case("codex") {
        CODEX_SVG
    } else if key.eq_ignore_ascii_case("antigravity") {
        ANTIGRAVITY_SVG
    } else if key.eq_ignore_ascii_case("cursor") {
        CURSOR_SVG
    } else if key.eq_ignore_ascii_case("opencode") {
        OPENCODE_SVG
    } else if key.eq_ignore_ascii_case("pi") {
        PI_SVG
    } else if key.eq_ignore_ascii_case("grok") {
        GROK_SVG
    } else if key.eq_ignore_ascii_case("fx") {
        FX_SVG
    } else if key.eq_ignore_ascii_case("omp") {
        OMP_SVG
    } else if key.eq_ignore_ascii_case("hermes") {
        HERMES_SVG
    } else {
        CLAUDE_SVG
    }
}

/// Returns the cached full-color image for multi-color provider marks.
fn color_harness_image(harness: &str) -> Option<Arc<Image>> {
    let key = normalize_harness_key(harness);
    if key.eq_ignore_ascii_case("codex") {
        Some(Arc::clone(&CODEX_IMAGE))
    } else if key.eq_ignore_ascii_case("antigravity") {
        Some(Arc::clone(&ANTIGRAVITY_IMAGE))
    } else {
        None
    }
}

/// Returns the default color for a harness icon, matching MonoCode's branding rules.
pub fn default_harness_color(harness: &str, theme: &bencode_ui::theme::Theme) -> Hsla {
    crate::ui::theme::harness_color(harness, &theme.colors)
}

/// A native vector provider icon element.
#[derive(IntoElement)]
pub struct HarnessIcon {
    harness: String,
    size: Pixels,
}

impl HarnessIcon {
    pub fn new(harness: impl Into<String>) -> Self {
        Self {
            harness: harness.into(),
            size: px(14.0),
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for HarnessIcon {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(image) = color_harness_image(&self.harness) {
            return img(image)
                .size(self.size)
                .object_fit(ObjectFit::Contain)
                .flex_none()
                .into_any_element();
        }
        let color = default_harness_color(&self.harness, cx.theme());
        let data = harness_svg_data(&self.harness);
        svg()
            .data(data)
            .size(self.size)
            .flex_none()
            .text_color(color)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_harness_svgs_are_valid() {
        for harness in [
            "claude",
            "codex",
            "antigravity",
            "cursor",
            "opencode",
            "pi",
            "grok",
            "fx",
            "omp",
            "hermes",
        ] {
            let data = harness_svg_data(harness);
            assert!(!data.is_empty(), "harness {harness} svg data is empty");
            let s = std::str::from_utf8(data).expect("valid utf8 svg");
            assert!(s.contains("<svg"), "harness {harness} missing <svg tag");
        }
    }

    #[test]
    fn test_color_harness_image_normalizes_model_keys() {
        assert!(color_harness_image("codex").is_some());
        assert!(color_harness_image("codex:gpt-5.4").is_some());
        assert!(color_harness_image("antigravity:gemini-3").is_some());
        assert!(color_harness_image("claude").is_none());
    }

    #[test]
    fn antigravity_svg_rasterizes_all_four_brand_colors() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let image = renderer
            .render_single_frame(ANTIGRAVITY_SVG, 1.0)
            .expect("antigravity svg should rasterize");
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (128, 128));

        let bytes = image.as_bytes(0).expect("rasterized frame bytes");
        let (mut has_red, mut has_green, mut has_yellow, mut has_blue) =
            (false, false, false, false);
        for px in bytes.as_chunks::<4>().0 {
            // GPUI stores RenderImage frames in premultiplied BGRA.
            let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
            if a < 180 {
                continue;
            }
            if r > 180 && r > g.saturating_add(40) && r > b.saturating_add(40) {
                has_red = true;
            }
            if g > 140 && g > r.saturating_add(40) && g > b.saturating_add(20) {
                has_green = true;
            }
            if r > 180 && g > 160 && b < 110 {
                has_yellow = true;
            }
            if b > 180 && b > r.saturating_add(40) {
                has_blue = true;
            }
        }
        assert!(
            has_red && has_green && has_yellow && has_blue,
            "expected all 4 Google colors in Antigravity icon: red={has_red}, green={has_green}, yellow={has_yellow}, blue={has_blue}"
        );
    }

    #[test]
    fn codex_svg_rasterizes_white_center_and_gradient() {
        let renderer = gpui::SvgRenderer::new(Arc::new(()));
        let image = renderer
            .render_single_frame(CODEX_SVG, 1.0)
            .expect("codex svg should rasterize");
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (128, 128));

        let bytes = image.as_bytes(0).expect("rasterized frame bytes");
        let width = size.width.0 as usize;
        let (mut has_white_center, mut has_top_lavender, mut has_bottom_indigo) =
            (false, false, false);

        for (idx, px) in bytes.as_chunks::<4>().0.iter().enumerate() {
            // GPUI stores RenderImage frames in premultiplied BGRA.
            let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
            if a < 180 {
                continue;
            }
            if r > 240 && g > 240 && b > 240 && a > 240 {
                has_white_center = true;
                continue;
            }
            let y = idx / width;
            if y < 64 && b > 200 && r > 140 && g > 140 {
                has_top_lavender = true;
            }
            if y >= 64 && b > 200 && r < 110 && g < 120 {
                has_bottom_indigo = true;
            }
        }
        assert!(
            has_white_center && has_top_lavender && has_bottom_indigo,
            "expected white center and vertical purple-indigo gradient in Codex icon: white={has_white_center}, top={has_top_lavender}, bottom={has_bottom_indigo}"
        );
    }
}
