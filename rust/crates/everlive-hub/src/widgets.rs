// SPDX-License-Identifier: GPL-2.0-only
//! Custom Hub widgets ported from `tools/everlive/ui_widgets.py`
//! (ToggleSwitch, ToggleRow, SegmentedControl, StatusChip, StatusDot,
//! IconButton) and the QSS button roles in `ui_theme.py`, rendered with
//! the bundled Font Awesome font (fa_icons.py).

use eframe::egui::{self, Color32, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};

use crate::theme::{colors, FONT_FA_BRANDS, FONT_FA_SOLID};

/// Font Awesome Free 6 codepoints (fa_icons.py ICONS). Returns the
/// glyph char and whether it lives in the brands font.
pub fn fa_glyph(name: &str) -> (char, bool) {
    let (cp, brands): (u32, bool) = match name {
        "play" => (0xF04B, false),
        "stop" => (0xF04D, false),
        "pause" => (0xF04C, false),
        "record" => (0xF111, false),
        "folder" => (0xF07C, false),
        "rotate" => (0xF2F1, false),
        "tower-broadcast" => (0xF519, false),
        "power" => (0xF011, false),
        "display" => (0xF390, false),
        "video" => (0xF03D, false),
        "expand" => (0xF065, false),
        "compress" => (0xF066, false),
        "external" => (0xF35D, false),
        "window-restore" => (0xF2D2, false),
        "arrow-right" => (0xF061, false),
        "arrows-left-right" => (0xF337, false),
        "up-down-left-right" => (0xF0B2, false),
        "gear" => (0xF013, false),
        "sliders" => (0xF1DE, false),
        "chevron-down" => (0xF078, false),
        "chevron-up" => (0xF077, false),
        "right-to-bracket" => (0xF2F6, false),
        "table-cells" => (0xF00A, false),
        "table-cells-large" => (0xF009, false),
        "maximize" => (0xF31E, false),
        "minimize" => (0xF78C, false),
        "volume" | "volume-high" => (0xF028, false),
        "mute" | "volume-xmark" => (0xF6A9, false),
        "waveform" => (0xF8DE, false),
        "headphones" => (0xF025, false),
        "camera" => (0xF030, false),
        "eye-slash" => (0xF070, false),
        "help" => (0xF059, false),
        "info" => (0xF05A, false),
        "keyboard" => (0xF11C, false),
        "clipboard" => (0xF328, false),
        "file-lines" => (0xF15C, false),
        "download" => (0xF019, false),
        "trash" => (0xF1F8, false),
        "chart" => (0xF201, false),
        "chart-bar" => (0xF080, false),
        "microchip" => (0xF2DB, false),
        "disk" => (0xF0A0, false),
        "xmark" => (0xF00D, false),
        "discord" => (0xF392, true),
        "github" => (0xF09B, true),
        _ => (0x3F, false), // "?" for unknown names (fa_icons.py)
    };
    (char::from_u32(cp).unwrap_or('?'), brands)
}

fn fa_font(brands: bool) -> egui::FontFamily {
    egui::FontFamily::Name(
        if brands {
            FONT_FA_BRANDS
        } else {
            FONT_FA_SOLID
        }
        .into(),
    )
}

/// IconButton (ui_widgets.py): square borderless icon button.
/// `size` is the fixed square edge, `icon_size` the glyph pixel size.
pub fn icon_button(
    ui: &mut Ui,
    icon: &str,
    size: f32,
    icon_size: f32,
    tooltip: &str,
    color: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let response = response.on_hover_text(tooltip);
    let painter = ui.painter_at(rect);
    let hovered = response.hovered() || response.has_focus();
    if hovered {
        painter.rect_filled(rect, 8.0, colors::SURFACE_HOVER);
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, colors::BORDER_STRONG));
    }
    let fg = if hovered { colors::TEXT } else { color };
    let (ch, brands) = fa_glyph(icon);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        ch.to_string(),
        egui::FontId::new(icon_size, fa_font(brands)),
        fg,
    );
    response
}

/// Checkable IconButton variant (chk_popout, btn_pip, btn_multiview):
/// checked state paints the BLUE fill like QSS `#iconButton:checked`.
pub fn icon_toggle(
    ui: &mut Ui,
    icon: &str,
    size: f32,
    icon_size: f32,
    tooltip: &str,
    checked: bool,
    color: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let response = response.on_hover_text(tooltip);
    let painter = ui.painter_at(rect);
    if checked {
        painter.rect_filled(rect, 8.0, colors::BLUE);
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, colors::BLUE_HOVER));
    } else if response.hovered() {
        painter.rect_filled(rect, 8.0, colors::SURFACE_HOVER);
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, colors::BORDER_STRONG));
    }
    let fg = if checked {
        colors::BLUE_TEXT
    } else if response.hovered() {
        colors::TEXT
    } else {
        color
    };
    let (ch, brands) = fa_glyph(icon);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        ch.to_string(),
        egui::FontId::new(icon_size, fa_font(brands)),
        fg,
    );
    response
}

/// ToggleSwitch (ui_widgets.py): 40x22 pill; we paint the resting state
/// directly (reduced-motion style snap, no animation).
/// Returns true when the value changed.
pub fn toggle_switch(ui: &mut Ui, checked: &mut bool, enabled: bool) -> bool {
    let w = 40.0_f32;
    let h = 22.0_f32;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let painter = ui.painter_at(rect);
    let track = if !enabled {
        colors::TRACK_DISABLED
    } else if *checked {
        colors::TRACK_ON
    } else {
        colors::TRACK_OFF
    };
    painter.rect_filled(rect, h / 2.0, track);
    let knob_d = h - 4.0;
    let travel = w - knob_d - 4.0;
    let kx = if *checked { 2.0 + travel } else { 2.0 };
    let knob_center = egui::pos2(
        rect.min.x + kx + knob_d / 2.0,
        rect.min.y + 2.0 + knob_d / 2.0,
    );
    painter.circle_filled(
        knob_center,
        knob_d / 2.0,
        if enabled {
            colors::KNOB
        } else {
            colors::KNOB_DISABLED
        },
    );
    if response.hovered() && enabled {
        painter.rect_stroke(rect, h / 2.0, Stroke::new(1.0_f32, colors::ACCENT));
    }
    if response.clicked() && enabled {
        *checked = !*checked;
        true
    } else {
        false
    }
}

/// ToggleRow (ui_widgets.py): switch + label + optional hint.
/// Returns true when the value changed.
pub fn toggle_row(ui: &mut Ui, label: &str, hint: &str, checked: &mut bool, enabled: bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if toggle_switch(ui, checked, enabled) {
            changed = true;
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add_enabled_ui(enabled, |ui| {
                ui.label(crate::theme::toggle_label(label));
                if !hint.is_empty() {
                    ui.add(egui::Label::new(crate::theme::toggle_hint(hint)).wrap());
                }
            });
        });
    });
    changed
}

/// StatusChip (ui_widgets.py): outlined status pill with fixed height.
/// `height` < 36 selects the compact style (radius 6, 11px font).
pub fn status_chip(
    ui: &mut Ui,
    text: &str,
    tone: (Color32, Color32, Color32),
    height: f32,
) -> Response {
    let compact = height < 36.0;
    let (bg, fg, border) = tone;
    let radius = if compact { 6.0 } else { 8.0 };
    let font_size = if compact { 11.0 } else { 12.5 };
    let pad_x = if compact { 8.0 } else { 12.0 };
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(
            font_size,
            egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
        ),
        fg,
    );
    let size = Vec2::new(galley.size().x + 2.0 * pad_x, height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let response = response.on_hover_text(text);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, radius, bg);
    painter.rect_stroke(rect, radius, Stroke::new(1.0_f32, border));
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    response
}

/// StatusDot (ui_widgets.py): 7x7 filled ellipse.
pub fn status_dot(ui: &mut Ui, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
    ui.painter_at(rect).circle_filled(rect.center(), 3.5, color);
    response
}

/// SegmentedControl (ui_widgets.py): exclusive pill selector with the
/// QSS `#segmentedControl` frame. Returns true when the index changed.
pub fn segmented(
    ui: &mut Ui,
    labels: &[&str],
    current: &mut usize,
    height: f32,
    equal_widths: bool,
    font_size: f32,
) -> bool {
    let mut changed = false;
    let frame = egui::Frame::none()
        .fill(colors::SURFACE)
        .stroke(Stroke::new(1.0_f32, colors::GROUP_BORDER))
        .rounding(crate::theme::SEGMENT_RADIUS)
        .inner_margin(egui::Margin::symmetric(0.0, 0.0));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let count = labels.len();
            for (i, label) in labels.iter().enumerate() {
                let selected = i == *current;
                let galley = ui.painter().layout_no_wrap(
                    label.to_string(),
                    egui::FontId::new(
                        font_size,
                        egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
                    ),
                    if selected {
                        colors::BLUE_TEXT
                    } else {
                        colors::TEXT_MUTED
                    },
                );
                let text_w = galley.size().x + 2.0 * 18.0;
                let size = if equal_widths {
                    Vec2::new(text_w.max(40.0), height)
                } else {
                    Vec2::new(text_w, height)
                };
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let painter = ui.painter_at(rect);
                let hovered = response.hovered();
                let rounding = egui::Rounding {
                    nw: if i == 0 {
                        crate::theme::SEGMENT_RADIUS
                    } else {
                        0.0
                    },
                    ne: if i + 1 == count {
                        crate::theme::SEGMENT_RADIUS
                    } else {
                        0.0
                    },
                    sw: if i == 0 {
                        crate::theme::SEGMENT_RADIUS
                    } else {
                        0.0
                    },
                    se: if i + 1 == count {
                        crate::theme::SEGMENT_RADIUS
                    } else {
                        0.0
                    },
                };
                if selected {
                    painter.rect_filled(rect, rounding, colors::BLUE);
                } else if hovered {
                    painter.rect_filled(rect, rounding, colors::SURFACE_HOVER);
                }
                if i + 1 < count {
                    let x = rect.max.x;
                    painter.line_segment(
                        [egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)],
                        Stroke::new(1.0_f32, colors::GROUP_BORDER),
                    );
                }
                let fg = if selected {
                    colors::BLUE_TEXT
                } else if hovered {
                    colors::TEXT
                } else {
                    colors::TEXT_MUTED
                };
                painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
                if response.clicked() && i != *current {
                    *current = i;
                    changed = true;
                }
            }
        });
    });
    changed
}

/// Section card (viewer_ui_stage.py `_section`): SURFACE frame, 1px
/// BORDER, radius 12, margins 12, spacing 10, header row with a colored
/// dot, the sectionTitle label and an optional right widget.
pub fn section_card(
    ui: &mut Ui,
    title: &str,
    dot_color: Color32,
    right: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui),
) {
    let frame = egui::Frame::none()
        .fill(colors::SURFACE)
        .stroke(Stroke::new(1.0_f32, colors::BORDER))
        .rounding(crate::theme::RADIUS)
        .inner_margin(egui::Margin::same(12.0));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.horizontal(|ui| {
            status_dot(ui, dot_color);
            ui.add_space(2.0);
            ui.label(crate::theme::section_title(title));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                right(ui);
            });
        });
        body(ui);
    });
}

/// Stacked field (viewer_ui_stage.py `_stacked_field`): fieldLabel
/// above the control, spacing 8.
pub fn stacked_field(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(crate::theme::field_label(label));
        control(ui);
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum ButtonRole {
    Default,
    Ghost,
    Primary,
    LaunchStart,
    LaunchStop,
}

/// Styled push button matching the QSS roles in ui_theme.py.
pub fn styled_button(ui: &mut Ui, text: &str, role: ButtonRole, height: f32) -> Response {
    let (fill, hover_fill, fg, border, font_size) = match role {
        ButtonRole::Default => (
            colors::SURFACE_RAISED,
            colors::SURFACE_HOVER,
            colors::TEXT,
            colors::GROUP_BORDER,
            14.0,
        ),
        ButtonRole::Ghost => (
            Color32::TRANSPARENT,
            colors::SURFACE_HOVER,
            colors::TEXT_MUTED,
            colors::GROUP_BORDER,
            14.0,
        ),
        ButtonRole::Primary => (
            colors::BLUE,
            colors::BLUE_HOVER,
            colors::BLUE_TEXT,
            colors::BLUE_HOVER,
            14.0,
        ),
        ButtonRole::LaunchStart => (
            colors::LAUNCH_GRAD_A,
            colors::LAUNCH_GRAD_HOVER_A,
            colors::ON_ACCENT,
            colors::LAUNCH_BORDER,
            13.0,
        ),
        ButtonRole::LaunchStop => (
            colors::DANGER_SOLID,
            colors::DANGER_SOLID_HOVER,
            colors::ON_ACCENT,
            colors::DANGER_BORDER_BRIGHT,
            12.0,
        ),
    };
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(
            font_size,
            egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
        ),
        fg,
    );
    let size = Vec2::new(galley.size().x + 28.0, height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_text(text);
    let painter = ui.painter_at(rect);
    if role == ButtonRole::LaunchStart {
        // Horizontal gradient like qlineargradient(#25856B -> #36A888).
        let steps = 24;
        for i in 0..steps {
            let t0 = i as f32 / steps as f32;
            let t1 = (i + 1) as f32 / steps as f32;
            let (a, b) = if response.hovered() {
                (colors::LAUNCH_GRAD_HOVER_A, colors::LAUNCH_GRAD_HOVER_B)
            } else {
                (colors::LAUNCH_GRAD_A, colors::LAUNCH_GRAD_B)
            };
            let x0 = rect.min.x + rect.width() * t0;
            let x1 = rect.min.x + rect.width() * t1;
            painter.rect_filled(
                Rect::from_min_max(egui::pos2(x0, rect.min.y), egui::pos2(x1, rect.max.y)),
                0.0,
                blend(a, b, t0),
            );
        }
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, border));
    } else {
        let fill = if role == ButtonRole::Primary && response.is_pointer_button_down_on() {
            colors::INPUT_BG
        } else if response.hovered() {
            hover_fill
        } else {
            fill
        };
        painter.rect_filled(rect, 8.0, fill);
        painter.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, border));
    }
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    response
}

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t) as u8 };
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

/// `kbd` keycap label (ui_theme.py QLabel#kbd).
pub fn kbd(ui: &mut Ui, text: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(12.0, egui::FontFamily::Monospace),
        colors::TEXT,
    );
    let size = Vec2::new(galley.size().x + 14.0, galley.size().y + 4.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, crate::theme::SEGMENT_RADIUS, colors::KBD_BG);
    painter.rect_stroke(
        rect,
        crate::theme::SEGMENT_RADIUS,
        Stroke::new(1.0_f32, colors::GROUP_BORDER),
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, colors::TEXT);
    response
}

/// Themed ComboBox matching QSS `QComboBox` (SURFACE_RAISED fill,
/// #334155 border, radius 6, height 36 via the theme's interact_size).
/// Returns true when the selection changed.
pub fn combo(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    items: &[&str],
    current: &mut usize,
) -> bool {
    let before = *current;
    ui.allocate_ui_with_layout(
        Vec2::new(width, 36.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.visuals_mut().widgets.inactive.bg_stroke =
                Stroke::new(1.0_f32, colors::INPUT_BORDER);
            egui::ComboBox::from_id_salt(id)
                .selected_text(RichText::new(selected).size(14.0).color(colors::TEXT))
                .width((width - 4.0).max(40.0))
                .show_ui(ui, |ui| {
                    for (i, item) in items.iter().enumerate() {
                        if ui
                            .selectable_label(i == *current, RichText::new(*item).size(14.0))
                            .clicked()
                        {
                            *current = i;
                        }
                    }
                });
        },
    );
    *current != before
}
