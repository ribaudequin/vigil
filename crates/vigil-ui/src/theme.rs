//! Vigil design tokens, embedded IBM Plex typography and the dark egui style.
//!
//! Palette and type scale come from the approved mockups (`docs/mockups/NOTES.md`).

use std::sync::Arc;

use craft::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Theme, ThemePreference, Visuals,
};

/// IBM Plex Sans Regular (OFL 1.1), embedded so builds need no system fonts.
const PLEX_SANS_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf");
/// IBM Plex Sans Medium (OFL 1.1).
const PLEX_SANS_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexSans-Medium.ttf");
/// IBM Plex Sans SemiBold (OFL 1.1).
const PLEX_SANS_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexSans-SemiBold.ttf");
/// IBM Plex Mono Regular (OFL 1.1).
const PLEX_MONO_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf");
/// IBM Plex Mono Medium (OFL 1.1).
const PLEX_MONO_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/IBMPlexMono-Medium.ttf");

/// Named family for 500-weight UI text.
pub const FAMILY_SANS_MEDIUM: &str = "vigil-sans-medium";
/// Named family for 600-weight titles.
pub const FAMILY_SANS_SEMIBOLD: &str = "vigil-sans-semibold";
/// Named family for 500-weight mono labels and data.
pub const FAMILY_MONO_MEDIUM: &str = "vigil-mono-medium";

/// Body and control font (IBM Plex Sans Regular).
pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Medium-weight UI font (IBM Plex Sans Medium).
pub fn sans_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_SANS_MEDIUM.into()))
}

/// Title font (IBM Plex Sans SemiBold).
pub fn sans_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_SANS_SEMIBOLD.into()))
}

/// Data and path font (IBM Plex Mono Regular).
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Label and key font (IBM Plex Mono Medium).
pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FAMILY_MONO_MEDIUM.into()))
}

/// Colours used by the Vigil screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Window background (`#080C11`).
    pub bg: Color32,
    /// Sidebar background (`#0A0F15`).
    pub sidebar: Color32,
    /// Card/panel surface (`#0E151E`).
    pub surface: Color32,
    /// Inner panel and control surface (`#0B1119`).
    pub raised: Color32,
    /// Hairline border (`#1B2836`).
    pub border: Color32,
    /// Soft row divider (`#151F2B`).
    pub border_soft: Color32,
    /// Primary text (`#F2F7FB`).
    pub text: Color32,
    /// Secondary text (`#8B9AAC`).
    pub text_muted: Color32,
    /// Faint labels (`#5F7083`).
    pub text_faint: Color32,
    /// Vigil cyan accent (`#5FD4E8`).
    pub accent: Color32,
    /// Positive change / live (`#55DBA6`).
    pub positive: Color32,
    /// Negative change / error (`#FF7A7A`).
    pub negative: Color32,
    /// Warning / stale (`#F2BC62`).
    pub warning: Color32,
    /// Warm sand highlight / crypto label (`#D9BB92`).
    pub sand: Color32,
}

impl Palette {
    /// Build the mockup palette for the dark appearance.
    pub fn from_craft_theme() -> Self {
        Self {
            bg: Color32::from_rgb(0x08, 0x0C, 0x11),
            sidebar: Color32::from_rgb(0x0A, 0x0F, 0x15),
            surface: Color32::from_rgb(0x0E, 0x15, 0x1E),
            raised: Color32::from_rgb(0x0B, 0x11, 0x19),
            border: Color32::from_rgb(0x1B, 0x28, 0x36),
            border_soft: Color32::from_rgb(0x15, 0x1F, 0x2B),
            text: Color32::from_rgb(0xF2, 0xF7, 0xFB),
            text_muted: Color32::from_rgb(0x8B, 0x9A, 0xAC),
            text_faint: Color32::from_rgb(0x5F, 0x70, 0x83),
            accent: Color32::from_rgb(0x5F, 0xD4, 0xE8),
            positive: Color32::from_rgb(0x55, 0xDB, 0xA6),
            negative: Color32::from_rgb(0xFF, 0x7A, 0x7A),
            warning: Color32::from_rgb(0xF2, 0xBC, 0x62),
            sand: Color32::from_rgb(0xD9, 0xBB, 0x92),
        }
    }
}

/// Register the embedded IBM Plex families, keeping egui defaults as glyph fallback.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        ("IBMPlexSans-Regular", PLEX_SANS_REGULAR),
        ("IBMPlexSans-Medium", PLEX_SANS_MEDIUM),
        ("IBMPlexSans-SemiBold", PLEX_SANS_SEMIBOLD),
        ("IBMPlexMono-Regular", PLEX_MONO_REGULAR),
        ("IBMPlexMono-Medium", PLEX_MONO_MEDIUM),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let fallback_sans = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let fallback_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    let with = |primary: &str, fallback: &[String]| -> Vec<String> {
        let mut family = vec![primary.to_owned()];
        family.extend(fallback.iter().cloned());
        family
    };
    fonts.families.insert(
        FontFamily::Proportional,
        with("IBMPlexSans-Regular", &fallback_sans),
    );
    fonts.families.insert(
        FontFamily::Monospace,
        with("IBMPlexMono-Regular", &fallback_mono),
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_SANS_MEDIUM.into()),
        with("IBMPlexSans-Medium", &fallback_sans),
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_SANS_SEMIBOLD.into()),
        with("IBMPlexSans-SemiBold", &fallback_sans),
    );
    fonts.families.insert(
        FontFamily::Name(FAMILY_MONO_MEDIUM.into()),
        with("IBMPlexMono-Medium", &fallback_mono),
    );
    ctx.set_fonts(fonts);
}

/// Apply the Vigil dark theme to an egui context. Call once before rendering.
pub fn apply_theme(ctx: &egui::Context) {
    configure_fonts(ctx);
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
    visuals.window_corner_radius = CornerRadius::same(14);
    ctx.set_theme(ThemePreference::Dark);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style_of(Theme::Dark)).clone();
    style
        .text_styles
        .insert(TextStyle::Heading, sans_semibold(28.0));
    style.text_styles.insert(TextStyle::Body, sans(12.5));
    style
        .text_styles
        .insert(TextStyle::Button, sans_medium(12.5));
    style.text_styles.insert(TextStyle::Small, sans(11.0));
    style.text_styles.insert(TextStyle::Monospace, mono(11.5));
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = egui::Margin::same(16);
    // Thin overlay scroll bars: nearly invisible over the content and wider only
    // while the pointer is on the bar.
    let scroll = &mut style.spacing.scroll;
    scroll.floating = true;
    scroll.foreground_color = true;
    scroll.floating_width = 2.0;
    scroll.bar_width = 6.0;
    scroll.dormant_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.20;
    scroll.dormant_handle_opacity = 0.0;
    scroll.active_handle_opacity = 0.25;
    scroll.interact_handle_opacity = 0.55;
    ctx.set_style_of(Theme::Dark, style);
}

/// Standard card frame: radius 14, 20 px padding, 1 px border.
pub fn card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(20))
}

/// Compact dashboard card frame: radius 14, 16 px padding, 1 px border.
pub fn card_frame_compact(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_tokens_are_opaque_and_match_mockups() {
        let p = Palette::from_craft_theme();
        assert_eq!(p.bg, Color32::from_rgb(0x08, 0x0C, 0x11));
        assert_eq!(p.surface, Color32::from_rgb(0x0E, 0x15, 0x1E));
        assert_eq!(p.raised, Color32::from_rgb(0x0B, 0x11, 0x19));
        assert_eq!(p.border_soft, Color32::from_rgb(0x15, 0x1F, 0x2B));
        assert_eq!(p.accent, Color32::from_rgb(0x5F, 0xD4, 0xE8));
        assert_eq!(p.positive, Color32::from_rgb(0x55, 0xDB, 0xA6));
        assert_eq!(p.bg.a(), 255);
        assert_eq!(p.text.a(), 255);
    }

    #[test]
    fn embedded_plex_families_are_registered() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        // Rendering one frame proves the embedded fonts parse and shape text.
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(320.0, 120.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.label(egui::RichText::new("Vigil 123").font(sans_semibold(28.0)));
                ui.label(egui::RichText::new("BTC 94 812,40").font(mono_medium(11.5)));
            },
        );
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
    }
}
