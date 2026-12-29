//! Theme palette derived from craft-theme, with the Vigil dark surface language.

use craft::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme, ThemePreference,
    Visuals,
};
use craft::theme::{Appearance, Contrast, Mode, Size, TextSize, builtins, resolve};

/// Colours used by the Vigil screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Window background.
    pub bg: Color32,
    /// Sidebar background.
    pub sidebar: Color32,
    /// Card/panel surface.
    pub surface: Color32,
    /// Slightly raised row surface.
    pub raised: Color32,
    /// Hairline border.
    pub border: Color32,
    /// Primary text.
    pub text: Color32,
    /// Secondary text.
    pub text_muted: Color32,
    /// Faint text.
    pub text_faint: Color32,
    /// Vigil cyan accent.
    pub accent: Color32,
    /// Positive change / live.
    pub positive: Color32,
    /// Negative change / error.
    pub negative: Color32,
    /// Warning / stale.
    pub warning: Color32,
    /// Warm sand highlight (brand diamond).
    pub sand: Color32,
}

impl Palette {
    /// Build from craft-theme tokens for the dark appearance.
    pub fn from_craft_theme() -> Self {
        let fallback = Self {
            bg: Color32::from_rgb(0x08, 0x0C, 0x11),
            sidebar: Color32::from_rgb(0x0A, 0x0F, 0x15),
            surface: Color32::from_rgb(0x0E, 0x15, 0x1E),
            raised: Color32::from_rgb(0x13, 0x1D, 0x29),
            border: Color32::from_rgb(0x1B, 0x28, 0x36),
            text: Color32::from_rgb(0xF2, 0xF7, 0xFB),
            text_muted: Color32::from_rgb(0x8B, 0x9A, 0xAC),
            text_faint: Color32::from_rgb(0x5F, 0x70, 0x83),
            accent: Color32::from_rgb(0x5F, 0xD4, 0xE8),
            positive: Color32::from_rgb(0x55, 0xDB, 0xA6),
            negative: Color32::from_rgb(0xFF, 0x7A, 0x7A),
            warning: Color32::from_rgb(0xF2, 0xBC, 0x62),
            sand: Color32::from_rgb(0xD9, 0xBB, 0x92),
        };
        let Some(theme) = builtins()
            .iter()
            .find(|t| t.id.as_str() == "graphite")
            .or_else(|| builtins().first())
        else {
            return fallback;
        };
        let appearance = Appearance {
            mode: Mode::Dark,
            contrast: Contrast::Standard,
            size: Size::Compact,
            text_size: TextSize::Small,
            reduced_motion: false,
        };
        let resolved = resolve(theme, appearance, None);
        let color = resolved.tokens.color;
        let convert = |rgba: craft::theme::Rgba| -> Color32 {
            let [r, g, b, a] = rgba.0;
            Color32::from_rgba_unmultiplied(r, g, b, a)
        };
        // Craft supplies surfaces, text and lines; Vigil's mockup palette pins the accent
        // and market status colours so every screen matches the approved direction.
        Self {
            bg: convert(color.surface.background),
            sidebar: convert(color.surface.panel),
            surface: convert(color.surface.raised),
            raised: convert(color.surface.sunken),
            border: convert(color.line.border),
            text: convert(color.text.normal),
            text_muted: convert(color.text.muted),
            text_faint: convert(color.text.faint),
            accent: fallback.accent,
            positive: fallback.positive,
            negative: fallback.negative,
            warning: fallback.warning,
            sand: fallback.sand,
        }
    }
}

/// Apply the Vigil dark theme to an egui context. Call once before rendering.
pub fn apply_theme(ctx: &egui::Context) {
    let p = Palette::from_craft_theme();
    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.sidebar;
    visuals.faint_bg_color = p.raised;
    visuals.override_text_color = Some(p.text);
    visuals.window_stroke = Stroke::new(1.0, p.border);
    visuals.selection.bg_fill = p.accent.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.bg_fill = p.raised;
    visuals.widgets.inactive.weak_bg_fill = p.raised;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.bg_fill = p.accent.gamma_multiply(0.18);
    visuals.widgets.hovered.weak_bg_fill = p.accent.gamma_multiply(0.18);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.6));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.active.bg_fill = p.accent.gamma_multiply(0.28);
    visuals.widgets.active.weak_bg_fill = p.accent.gamma_multiply(0.28);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.open.bg_fill = p.accent.gamma_multiply(0.2);
    visuals.widgets.open.weak_bg_fill = p.accent.gamma_multiply(0.2);
    ctx.set_theme(ThemePreference::Dark);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style_of(Theme::Dark)).clone();
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(26.0, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(13.0, FontFamily::Monospace),
    );
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.visuals.window_corner_radius = CornerRadius::same(12);
    ctx.set_style_of(Theme::Dark, style);
}

/// Standard card frame.
pub fn card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_tokens_are_opaque_and_use_vigil_accent() {
        let p = Palette::from_craft_theme();
        assert_eq!(p.accent, Color32::from_rgb(0x5F, 0xD4, 0xE8));
        assert_eq!(p.positive, Color32::from_rgb(0x55, 0xDB, 0xA6));
        assert_eq!(p.bg.a(), 255);
        assert_eq!(p.text.a(), 255);
    }
}
