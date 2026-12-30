// SPDX-License-Identifier: GPL-2.0-only
//! Hub-wide constants and the dark theme, ported 1:1 from
//! `tools/everlive/ui_theme.py` (palette, geometry tokens, QSS widget
//! styles) onto egui visuals, text styles and the bundled fonts.

use eframe::egui;

/// Model slugs (viewer_settings.py MODEL_*).
pub const MODEL_GC573: &str = "gc573";
pub const MODEL_GC570D: &str = "gc570d";
pub const MODEL_HWSUHD: &str = "hwsuhd";
pub const MODEL_GC553G2: &str = "gc553g2";

/// Display names (viewer_settings.py MODEL_NAMES).
pub fn model_display_name(slug: &str) -> &'static str {
    match slug {
        MODEL_GC573 => "GC573 • LIVE GAMER 4K",
        MODEL_GC570D => "GC570D • LIVE GAMER DUO",
        MODEL_HWSUHD => "HWS UHD • 4K60 CAPTURE",
        MODEL_GC553G2 => "GC553G2 • LIVE GAMER ULTRA 2.1",
        _ => "Unknown capture card",
    }
}

/// Short card name for the header breadcrumb (card_short_name).
pub fn model_short_name(slug: &str) -> &'static str {
    match slug {
        MODEL_GC573 => "GC573",
        MODEL_GC570D => "GC570D",
        MODEL_HWSUHD => "HWS UHD",
        MODEL_GC553G2 => "GC553G2",
        _ => "Capture Card",
    }
}

/// Engine binary name per model. The GC570D Rust daemon is still being
/// ported (Phase 3B), so the hub falls back to the C binary name there.
pub fn engine_bin_name(slug: &str) -> &'static str {
    match slug {
        MODEL_GC573 => "gc573_user_streamer",
        MODEL_GC570D => "opengc570d-userd",
        MODEL_HWSUHD => "hws_user_streamer",
        MODEL_GC553G2 => "everlive-display",
        _ => "gc573_user_streamer",
    }
}

/// Geometry tokens (ui_theme.py).
pub const HEADER_HEIGHT: f32 = 64.0;
pub const BOTTOM_BAR_HEIGHT: f32 = 56.0;
pub const INSPECTOR_WIDTH: f32 = 424.0;
pub const CONTROL_H: f32 = 34.0;
// Python spec is 140px, but egui's ui.horizontal() rows reserve
// interact_size.y of vertical space each regardless of content, so the
// same content needs slightly more room than Qt's compact rows.
pub const TELEMETRY_DECK_HEIGHT: f32 = 148.0;
pub const WORKSPACE_GAP: f32 = 12.0;
pub const CARD_PAD_X: f32 = 16.0;
pub const CARD_PAD_Y: f32 = 14.0;
pub const CARD_GAP: f32 = 12.0;
pub const FIELD_GAP: f32 = 12.0;
pub const LABEL_GAP: f32 = 6.0;
pub const TOGGLE_ROW_H: f32 = 26.0;
pub const RADIUS: f32 = 12.0;
pub const CONTROL_RADIUS: f32 = 6.0;
pub const SEGMENT_RADIUS: f32 = CONTROL_RADIUS;

/// Theme colors (ui_theme.py). egui works in sRGB bytes; these are the
/// exact hex values of the PySide6 Hub palette.
pub mod colors {
    use eframe::egui::Color32;

    pub const BG: Color32 = Color32::from_rgb(0x12, 0x15, 0x1F);
    pub const SURFACE: Color32 = Color32::from_rgb(0x1A, 0x1D, 0x2B);
    pub const SURFACE_RAISED: Color32 = Color32::from_rgb(0x20, 0x23, 0x34);
    pub const SURFACE_SUNKEN: Color32 = Color32::from_rgb(0x16, 0x19, 0x27);
    pub const SURFACE_HOVER: Color32 = Color32::from_rgb(0x26, 0x2A, 0x3C);
    pub const BORDER: Color32 = Color32::from_rgb(0x2A, 0x2D, 0x3E);
    pub const CONTROL_BORDER: Color32 = Color32::from_rgb(0x30, 0x3A, 0x4B);
    pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x3A, 0x3E, 0x54);
    pub const GROUP_BORDER: Color32 = Color32::from_rgb(0x3F, 0x45, 0x5C);
    pub const LABEL: Color32 = Color32::from_rgb(0xAE, 0xB4, 0xC4);

    pub const TEXT: Color32 = Color32::from_rgb(0xE7, 0xEB, 0xF2);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x9A, 0xA0, 0xB0);
    pub const TEXT_DIM: Color32 = Color32::from_rgb(0x96, 0x9C, 0xAE);

    pub const ACCENT: Color32 = Color32::from_rgb(0xD9, 0x3B, 0x86);
    pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xC6, 0x89, 0xF0);
    #[allow(dead_code)] // token parity with ui_theme.py (OSD theme)
    pub const ACCENT_DEEP: Color32 = Color32::from_rgb(0xA9, 0x2C, 0x66);

    pub const BLUE: Color32 = Color32::from_rgb(0x3B, 0x5B, 0x8C);
    pub const BLUE_HOVER: Color32 = Color32::from_rgb(0x4A, 0x6F, 0xA5);
    pub const BLUE_TEXT: Color32 = Color32::from_rgb(0xE4, 0xEE, 0xFF);

    pub const MINT: Color32 = Color32::from_rgb(0x7F, 0xD8, 0xC0);
    pub const MINT_BG: Color32 = Color32::from_rgb(0x23, 0x42, 0x3B);
    pub const MINT_BORDER: Color32 = Color32::from_rgb(0x3C, 0x6B, 0x63);

    pub const WARN: Color32 = Color32::from_rgb(0xE8, 0xB3, 0x6B);
    pub const WARN_BG: Color32 = Color32::from_rgb(0x3A, 0x2E, 0x1C);
    pub const WARN_BORDER: Color32 = Color32::from_rgb(0x6B, 0x57, 0x34);

    pub const DANGER: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x7A);
    pub const DANGER_BG: Color32 = Color32::from_rgb(0x3B, 0x1D, 0x25);
    pub const DANGER_BORDER: Color32 = Color32::from_rgb(0x7A, 0x2A, 0x38);
    pub const DANGER_SOLID: Color32 = Color32::from_rgb(0x9E, 0x33, 0x42);
    pub const DANGER_SOLID_HOVER: Color32 = Color32::from_rgb(0xB5, 0x3B, 0x4C);
    pub const DANGER_BORDER_BRIGHT: Color32 = Color32::from_rgb(0xFF, 0x5D, 0x5D);
    pub const ON_ACCENT: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);

    pub const CHIP_BG: Color32 = Color32::from_rgb(0x21, 0x1F, 0x2E);
    pub const CHIP_BORDER: Color32 = Color32::from_rgb(0x3A, 0x36, 0x50);
    pub const VIDEO_BG: Color32 = Color32::from_rgb(0x07, 0x06, 0x0E);

    pub const INPUT_BG: Color32 = Color32::from_rgb(0x25, 0x33, 0x4A);
    #[allow(dead_code)] // token parity with ui_theme.py (OSD theme)
    pub const INPUT_HOVER: Color32 = Color32::from_rgb(0x2D, 0x3E, 0x5A);
    #[allow(dead_code)] // token parity with ui_theme.py (OSD theme)
    pub const INPUT_BORDER: Color32 = Color32::from_rgb(0x33, 0x41, 0x55);
    pub const KBD_BG: Color32 = Color32::from_rgb(0x1E, 0x26, 0x34);
    pub const KNOB: Color32 = Color32::from_rgb(0xF8, 0xFA, 0xFC);

    // StatusChip tones (ui_widgets.py TONES): (bg, fg, border).
    pub const TONE_IDLE: (Color32, Color32, Color32) = (CHIP_BG, TEXT_MUTED, CHIP_BORDER);
    pub const TONE_ACTIVE: (Color32, Color32, Color32) = (MINT_BG, MINT, MINT_BORDER);
    pub const TONE_WARN: (Color32, Color32, Color32) = (WARN_BG, WARN, WARN_BORDER);
    pub const TONE_DANGER: (Color32, Color32, Color32) = (DANGER_BG, DANGER, DANGER_BORDER);
    pub const TONE_ACCENT: (Color32, Color32, Color32) = (
        Color32::from_rgb(0x2A, 0x20, 0x36),
        Color32::from_rgb(0xC6, 0x89, 0xF0),
        Color32::from_rgb(0x4A, 0x3A, 0x63),
    );

    // Section dot colors used by the inspector cards (viewer_ui_*.py).
    pub const DOT_PINK: Color32 = Color32::from_rgb(0xF2, 0x87, 0xA7);
    pub const DOT_VIOLET: Color32 = Color32::from_rgb(0xBB, 0x96, 0xF3);
    pub const DOT_SKY: Color32 = Color32::from_rgb(0x38, 0xBD, 0xF8);
    pub const DOT_MINT: Color32 = Color32::from_rgb(0x5E, 0xD4, 0xB2);
    pub const DOT_RED: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x7A);
    pub const DOT_BLUE: Color32 = Color32::from_rgb(0x7A, 0xB8, 0xFF);
    #[allow(dead_code)] // DEVICE CONTROLS card dot (UVC only)
    pub const DOT_ROSE: Color32 = Color32::from_rgb(0xF4, 0x72, 0xB6);

    // Standby hero (NoSignalCanvas / everlive_nosignal.c).
    pub const HERO_BG: Color32 = Color32::from_rgb(8, 11, 18);
    pub const HERO_GRID: Color32 = Color32::from_rgb(148, 163, 184);
    pub const HERO_TITLE: Color32 = Color32::from_rgb(226, 232, 240);
    pub const HERO_SUBTITLE: Color32 = Color32::from_rgb(100, 116, 139);
    pub const HERO_FOOTER: Color32 = Color32::from_rgb(51, 65, 85);
    pub const HERO_SLASH: Color32 = Color32::from_rgb(248, 113, 113);

    pub const SECTION_TITLE: Color32 = Color32::from_rgb(0xCB, 0xD5, 0xE1);
    pub const KV_KEY: Color32 = Color32::from_rgb(0x94, 0xA3, 0xB8);
    pub const DROPS: Color32 = Color32::from_rgb(0xAC, 0xA5, 0xC0);

    // Launch button gradient stops (btnLaunchStart / actionStart).
    pub const LAUNCH_GRAD_A: Color32 = Color32::from_rgb(0x25, 0x85, 0x6B);
    pub const LAUNCH_GRAD_B: Color32 = Color32::from_rgb(0x36, 0xA8, 0x88);
    pub const LAUNCH_GRAD_HOVER_A: Color32 = Color32::from_rgb(0x2B, 0x96, 0x79);
    pub const LAUNCH_GRAD_HOVER_B: Color32 = Color32::from_rgb(0x40, 0xBA, 0x98);
    pub const LAUNCH_BORDER: Color32 = Color32::from_rgb(0x5E, 0xD4, 0xB2);

    // ToggleSwitch (ui_widgets.py).
    pub const TRACK_OFF: Color32 = Color32::from_rgb(0x38, 0x3B, 0x4F);
    pub const TRACK_ON: Color32 = Color32::from_rgb(0x3B, 0x5B, 0x8C);
    pub const TRACK_DISABLED: Color32 = Color32::from_rgb(0x2A, 0x2C, 0x38);
    pub const KNOB_DISABLED: Color32 = Color32::from_rgb(0x7A, 0x7E, 0x8C);
}

/// Named font families registered in `load_fonts`.
pub const FONT_SANS: &str = "noto-sans";
pub const FONT_SANS_SEMIBOLD: &str = "noto-sans-semibold";
pub const FONT_SANS_EXTRABOLD: &str = "noto-sans-extrabold";
pub const FONT_MONO: &str = "noto-sans-mono";
pub const FONT_FA_SOLID: &str = "fa-solid";
pub const FONT_FA_BRANDS: &str = "fa-brands";

/// Register the bundled Hub fonts (tools/everlive/fonts/, copied into
/// this crate's assets/) exactly like ui_theme.ensure_fonts() +
/// fa_icons.load_fonts() do for the Python Hub.
pub fn load_fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();

    // Capture egui's built-in fallback stacks (Ubuntu / Hack / emoji)
    // BEFORE replacing the families below: the bundled Noto subsets lack
    // some glyphs the UI uses (e.g. ● U+25CF, → U+2192), and without a
    // fallback they render as "?". egui resolves missing glyphs by
    // walking the family's font list in order.
    let fallback_prop = defs
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let fallback_mono = defs
        .families
        .get(&egui::FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    defs.font_data.insert(
        FONT_SANS.to_string(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSans-Regular.ttf")),
    );
    defs.font_data.insert(
        FONT_SANS_SEMIBOLD.to_string(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSans-SemiBold.ttf")),
    );
    defs.font_data.insert(
        FONT_SANS_EXTRABOLD.to_string(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSans-ExtraBold.ttf")),
    );
    defs.font_data.insert(
        FONT_MONO.to_string(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/NotoSansMono-SemiBold.ttf")),
    );
    defs.font_data.insert(
        FONT_FA_SOLID.to_string(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/fa-solid-900.ttf")),
    );
    defs.font_data.insert(
        FONT_FA_BRANDS.to_string(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/fa-brands-400.ttf")),
    );

    // Proportional stack: regular first, semibold/extrabold as fallbacks
    // so missing glyphs still resolve; named families select a weight.
    let mut prop = vec![
        FONT_SANS.to_string(),
        FONT_SANS_SEMIBOLD.to_string(),
        FONT_SANS_EXTRABOLD.to_string(),
    ];
    prop.extend(fallback_prop.iter().cloned());
    prop.extend(fallback_mono.iter().cloned());
    defs.families
        .insert(egui::FontFamily::Proportional, prop.clone());
    let mut semibold = vec![FONT_SANS_SEMIBOLD.to_string(), FONT_SANS.to_string()];
    semibold.extend(fallback_prop.iter().cloned());
    semibold.extend(fallback_mono.iter().cloned());
    defs.families
        .insert(egui::FontFamily::Name(FONT_SANS_SEMIBOLD.into()), semibold);
    let mut extrabold = vec![FONT_SANS_EXTRABOLD.to_string(), FONT_SANS.to_string()];
    extrabold.extend(fallback_prop.iter().cloned());
    extrabold.extend(fallback_mono.iter().cloned());
    defs.families.insert(
        egui::FontFamily::Name(FONT_SANS_EXTRABOLD.into()),
        extrabold,
    );
    let mut mono = vec![FONT_MONO.to_string()];
    mono.extend(fallback_mono.iter().cloned());
    mono.extend(fallback_prop.iter().cloned());
    defs.families.insert(egui::FontFamily::Monospace, mono);
    defs.families.insert(
        egui::FontFamily::Name(FONT_FA_SOLID.into()),
        vec![FONT_FA_SOLID.to_string()],
    );
    defs.families.insert(
        egui::FontFamily::Name(FONT_FA_BRANDS.into()),
        vec![FONT_FA_BRANDS.to_string()],
    );

    ctx.set_fonts(defs);
}

/// Window icon (everlive.png downscaled to 128x128 raw RGBA at build
/// time; egui::IconData wants unmultiplied RGBA).
pub fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/everlive_icon_128.rgba").to_vec(),
        width: 128,
        height: 128,
    }
}

/// Header logo texture (26x26 logical, 52x52 raw RGBA @2x).
pub fn logo_image(ctx: &egui::Context) -> egui::TextureHandle {
    let rgba = include_bytes!("../assets/everlive_logo_52.rgba");
    let image = egui::ColorImage::from_rgba_unmultiplied([52, 52], rgba);
    ctx.load_texture("everlive-logo", image, egui::TextureOptions::LINEAR)
}

/// Apply the Hub dark theme to an egui context: visuals from the QSS
/// palette plus the base type scale (QWidget font-size 15px).
pub fn apply_theme(ctx: &egui::Context) {
    use egui::{vec2, Rounding, Stroke, Visuals};
    let mut visuals = Visuals::dark();
    visuals.panel_fill = colors::BG;
    visuals.window_fill = colors::SURFACE;
    visuals.extreme_bg_color = colors::SURFACE_SUNKEN;
    visuals.faint_bg_color = colors::SURFACE_SUNKEN;
    visuals.code_bg_color = colors::SURFACE_SUNKEN;
    visuals.widgets.noninteractive.bg_fill = colors::SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, colors::BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, colors::TEXT);
    visuals.widgets.inactive.bg_fill = colors::SURFACE_RAISED;
    visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, colors::CONTROL_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, colors::TEXT);
    visuals.widgets.inactive.rounding = Rounding::same(CONTROL_RADIUS);
    visuals.widgets.hovered.bg_fill = colors::SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(0x2A, 0x35, 0x48);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, colors::BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, colors::TEXT);
    visuals.widgets.hovered.rounding = Rounding::same(CONTROL_RADIUS);
    visuals.widgets.active.bg_fill = colors::BLUE;
    visuals.widgets.active.weak_bg_fill = colors::BLUE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, colors::BLUE_HOVER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, colors::BLUE_TEXT);
    visuals.widgets.active.rounding = Rounding::same(CONTROL_RADIUS);
    visuals.widgets.open.bg_fill = colors::SURFACE_RAISED;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, colors::BLUE_HOVER);
    visuals.widgets.open.rounding = Rounding::same(CONTROL_RADIUS);
    visuals.selection.bg_fill = colors::BLUE;
    visuals.selection.stroke = Stroke::new(1.0_f32, colors::BLUE_TEXT);
    visuals.hyperlink_color = colors::ACCENT_SOFT;
    visuals.warn_fg_color = colors::WARN;
    visuals.error_fg_color = colors::DANGER;
    visuals.window_rounding = Rounding::same(8.0);
    visuals.window_stroke = Stroke::new(1.0_f32, colors::GROUP_BORDER);
    visuals.window_shadow = egui::Shadow {
        offset: vec2(0.0, 4.0),
        blur: 16.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(60),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: vec2(0.0, 4.0),
        blur: 16.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(80),
    };
    // QSlider: 4px groove, 14px knob.
    visuals.widgets.inactive.expansion = 0.0;
    visuals.widgets.hovered.expansion = 0.0;
    visuals.widgets.active.expansion = 0.0;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = vec2(10.0, 8.0);
    style.spacing.button_padding = vec2(14.0, 0.0);
    style.spacing.interact_size = vec2(24.0, 24.0);
    style.spacing.scroll.bar_width = 4.0;
    style.spacing.scroll.bar_inner_margin = 4.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.slider_width = 140.0;
    style.spacing.slider_rail_height = 4.0;
    // Base type scale (ui_theme.py: QWidget/QLabel 15px, buttons 14px).
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(15.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(12.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new(13.5, egui::FontFamily::Monospace),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(18.5, egui::FontFamily::Name(FONT_SANS_EXTRABOLD.into())),
    );
    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// Text helpers mirroring the QSS object-name styles (ui_theme.py).
// ---------------------------------------------------------------------------

pub fn logo_title(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(18.5)
        .family(egui::FontFamily::Name(FONT_SANS_EXTRABOLD.into()))
        .color(colors::TEXT)
}

pub fn logo_version(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(13.0)
        .family(egui::FontFamily::Name(FONT_SANS_SEMIBOLD.into()))
        .color(colors::TEXT_DIM)
}

pub fn section_title(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(12.0)
        .family(egui::FontFamily::Name(FONT_SANS_SEMIBOLD.into()))
        .color(colors::SECTION_TITLE)
}

pub fn field_label(text: &str) -> egui::RichText {
    egui::RichText::new(text).size(14.0).color(colors::LABEL)
}

pub fn hint_text(text: &str) -> egui::RichText {
    egui::RichText::new(text).size(13.0).color(colors::TEXT_DIM)
}

pub fn toggle_label(text: &str) -> egui::RichText {
    egui::RichText::new(text).size(14.0).color(colors::LABEL)
}

pub fn toggle_hint(text: &str) -> egui::RichText {
    egui::RichText::new(text).size(12.0).color(colors::TEXT_DIM)
}

pub fn kv_key(text: &str) -> egui::RichText {
    egui::RichText::new(text).size(13.5).color(colors::KV_KEY)
}

pub fn numeric_value(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(13.0)
        .family(egui::FontFamily::Monospace)
        .color(colors::TEXT)
}

pub fn hero_signal(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(14.0)
        .family(egui::FontFamily::Monospace)
        .color(colors::TEXT)
}

pub fn fps_hero(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(26.0)
        .family(egui::FontFamily::Name(FONT_SANS_EXTRABOLD.into()))
        .color(colors::MINT)
}

pub fn footer_text(text: &str) -> egui::RichText {
    egui::RichText::new(text).size(12.5).color(colors::TEXT_DIM)
}
