// SPDX-License-Identifier: GPL-2.0-only
//! Custom Hub widgets ported from `tools/everlive/ui_widgets.py`
//! (ToggleSwitch, ToggleRow, SegmentedControl, StatusChip, StatusDot,
//! IconButton) and the QSS button roles in `ui_theme.py`, rendered with
//! the bundled Font Awesome font (fa_icons.py).

use eframe::egui::{self, Color32, Rect, Response, Sense, Stroke, Ui, Vec2};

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
        painter.rect_filled(rect, crate::theme::CONTROL_RADIUS, colors::SURFACE_HOVER);
        painter.rect_stroke(
            rect.shrink(0.5),
            crate::theme::CONTROL_RADIUS,
            Stroke::new(1.0_f32, colors::BORDER_STRONG),
        );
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
        painter.rect_filled(rect, crate::theme::CONTROL_RADIUS, colors::BLUE);
        painter.rect_stroke(
            rect.shrink(0.5),
            crate::theme::CONTROL_RADIUS,
            Stroke::new(1.0_f32, colors::BLUE_HOVER),
        );
    } else if response.hovered() {
        painter.rect_filled(rect, crate::theme::CONTROL_RADIUS, colors::SURFACE_HOVER);
        painter.rect_stroke(
            rect.shrink(0.5),
            crate::theme::CONTROL_RADIUS,
            Stroke::new(1.0_f32, colors::BORDER_STRONG),
        );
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
    let count = labels.len();
    let total_w = ui.available_width();
    let equal_seg_w = if equal_widths && count > 0 {
        ((total_w - 2.0) / count as f32).max(40.0)
    } else {
        40.0
    };
    let frame = egui::Frame::none()
        .fill(colors::SURFACE)
        .stroke(Stroke::new(1.0_f32, colors::CONTROL_BORDER))
        .rounding(crate::theme::CONTROL_RADIUS)
        .inner_margin(egui::Margin::symmetric(0.0, 0.0));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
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
                    Vec2::new(equal_seg_w, height)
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

/// Subtle inset segmented track for the header Dual-HDMI switcher (no outer
/// border so it nests cleanly inside the header source breadcrumb frame).
pub fn segmented_track(
    ui: &mut Ui,
    labels: &[&str],
    current: &mut usize,
    height: f32,
    font_size: f32,
) -> bool {
    let mut changed = false;
    let frame = egui::Frame::none()
        .fill(colors::SURFACE_SUNKEN)
        .stroke(Stroke::NONE)
        .rounding(5.0)
        .inner_margin(egui::Margin::same(2.0));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
            let seg_h = (height - 4.0).max(18.0);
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
                let size = Vec2::new(galley.size().x + 20.0, seg_h);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                let painter = ui.painter_at(rect);
                let hovered = response.hovered();
                if selected {
                    painter.rect_filled(rect, 4.0, colors::BLUE);
                } else if hovered {
                    painter.rect_filled(rect, 4.0, colors::SURFACE_HOVER);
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
/// BORDER, radius 12, margins 12x10, spacing 8, header row with a colored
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
        .inner_margin(egui::Margin::symmetric(12.0, 10.0));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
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
/// above the control, spacing 5.
pub fn stacked_field(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        ui.label(crate::theme::field_label(label));
        control(ui);
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum ButtonRole {
    Default,
    Ghost,
    Primary,
    #[allow(dead_code)]
    LaunchStart,
    #[allow(dead_code)]
    LaunchStop,
}

/// Styled push button matching the QSS roles in ui_theme.py.
pub fn styled_button(ui: &mut Ui, text: &str, role: ButtonRole, height: f32) -> Response {
    styled_button_sized(ui, text, role, None, height)
}

/// Full-width styled push button filling `ui.available_width()`.
pub fn styled_button_full_width(
    ui: &mut Ui,
    text: &str,
    role: ButtonRole,
    height: f32,
) -> Response {
    let w = ui.available_width().max(40.0);
    styled_button_sized(ui, text, role, Some(w), height)
}

fn styled_button_sized(
    ui: &mut Ui,
    text: &str,
    role: ButtonRole,
    width: Option<f32>,
    height: f32,
) -> Response {
    let (fill, hover_fill, fg, border, hover_border, font_size) = match role {
        ButtonRole::Default => (
            colors::SURFACE_RAISED,
            colors::SURFACE_HOVER,
            colors::TEXT,
            colors::CONTROL_BORDER,
            colors::BORDER_STRONG,
            14.0,
        ),
        ButtonRole::Ghost => (
            Color32::TRANSPARENT,
            colors::SURFACE_HOVER,
            colors::TEXT_MUTED,
            colors::CONTROL_BORDER,
            colors::BORDER_STRONG,
            14.0,
        ),
        ButtonRole::Primary => (
            colors::BLUE,
            colors::BLUE_HOVER,
            colors::BLUE_TEXT,
            colors::BLUE_HOVER,
            colors::BLUE_HOVER,
            14.0,
        ),
        ButtonRole::LaunchStart => (
            colors::LAUNCH_GRAD_A,
            colors::LAUNCH_GRAD_HOVER_A,
            colors::ON_ACCENT,
            colors::LAUNCH_BORDER,
            colors::LAUNCH_BORDER,
            13.0,
        ),
        ButtonRole::LaunchStop => (
            colors::DANGER_SOLID,
            colors::DANGER_SOLID_HOVER,
            colors::ON_ACCENT,
            colors::DANGER_BORDER_BRIGHT,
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
    let size = Vec2::new(width.unwrap_or_else(|| galley.size().x + 28.0), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_text(text);
    let painter = ui.painter_at(rect);
    let radius = crate::theme::CONTROL_RADIUS;
    let stroke_rect = rect.shrink(0.5);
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
        painter.rect_stroke(stroke_rect, radius, Stroke::new(1.0_f32, border));
    } else {
        let fill = if role == ButtonRole::Primary && response.is_pointer_button_down_on() {
            colors::INPUT_BG
        } else if response.hovered() {
            hover_fill
        } else {
            fill
        };
        let active_border = if response.hovered() {
            hover_border
        } else {
            border
        };
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(stroke_rect, radius, Stroke::new(1.0_f32, active_border));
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

/// Custom EverLive dropdown matching QSS `QComboBox` (SURFACE_RAISED fill,
/// `#334155` border, radius 6, `#2A3548` hover, `colors::BLUE` active).
/// Returns true when the selection changed.
pub fn combo(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    items: &[&str],
    current: &mut usize,
) -> bool {
    combo_internal(ui, id, selected, width, items, None, current)
}

/// Custom EverLive dropdown with a leading colored dot on each option
/// (used by `Card RGB LED`).
pub fn combo_with_dots(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    items: &[&str],
    dots: &[Color32],
    current: &mut usize,
) -> bool {
    combo_internal(ui, id, selected, width, items, Some(dots), current)
}

fn combo_internal(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    items: &[&str],
    dots: Option<&[Color32]>,
    current: &mut usize,
) -> bool {
    let before = *current;
    let trigger_w = width.max(60.0);
    let popup_id = ui.make_persistent_id(format!("everlive_combo_{id}"));
    let open = ui.memory(|m| m.is_popup_open(popup_id));

    let (rect, response) = ui.allocate_exact_size(Vec2::new(trigger_w, 36.0), Sense::click());
    let painter = ui.painter_at(rect);
    let fill = if open || response.hovered() {
        colors::SURFACE_HOVER
    } else {
        colors::SURFACE_RAISED
    };
    let border = if open {
        colors::BLUE_HOVER
    } else if response.hovered() {
        colors::BORDER_STRONG
    } else {
        colors::CONTROL_BORDER
    };
    painter.rect_filled(rect, crate::theme::CONTROL_RADIUS, fill);
    painter.rect_stroke(
        rect.shrink(0.5),
        crate::theme::CONTROL_RADIUS,
        Stroke::new(1.0_f32, border),
    );

    let mut text_x = rect.min.x + 10.0;
    if let Some(dot_colors) = dots {
        if let Some(&dot_col) = dot_colors.get(*current) {
            let dc = egui::pos2(rect.min.x + 13.0, rect.center().y);
            painter.circle_filled(dc, 3.5, dot_col);
            painter.circle_stroke(dc, 3.5, Stroke::new(0.75_f32, colors::BORDER_STRONG));
            text_x = rect.min.x + 24.0;
        }
    }

    let arrow_reserve = 24.0;
    let max_text_w = (rect.max.x - arrow_reserve - text_x).max(16.0);
    let galley = painter.layout(
        selected.to_string(),
        egui::FontId::new(14.0, egui::FontFamily::Proportional),
        colors::TEXT,
        max_text_w,
    );
    let text_clip = Rect::from_min_max(
        egui::pos2(text_x, rect.min.y),
        egui::pos2((rect.max.x - arrow_reserve).max(text_x), rect.max.y),
    );
    painter.with_clip_rect(text_clip).galley(
        egui::pos2(text_x, rect.center().y - galley.size().y / 2.0),
        galley,
        colors::TEXT,
    );

    let (chev, _) = fa_glyph(if open { "chevron-up" } else { "chevron-down" });
    painter.text(
        egui::pos2(rect.max.x - 13.0, rect.center().y),
        egui::Align2::CENTER_CENTER,
        chev.to_string(),
        egui::FontId::new(
            10.0,
            egui::FontFamily::Name(crate::theme::FONT_FA_SOLID.into()),
        ),
        colors::TEXT_MUTED,
    );

    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }

    if open {
        let row_h = 27.0_f32;
        let max_scroll_h = 250.0_f32;
        let content_h = (items.len() as f32) * row_h;
        let needs_scroll = content_h > max_scroll_h;
        let est_h = content_h.min(max_scroll_h) + 10.0;
        let screen = ui.ctx().screen_rect();
        let below_y = rect.max.y + 4.0;
        let popup_pos = if below_y + est_h > screen.max.y - 8.0 && rect.min.y - 4.0 - est_h >= 8.0 {
            egui::pos2(rect.min.x, rect.min.y - 4.0 - est_h)
        } else {
            egui::pos2(rect.min.x, below_y)
        };

        let mut close_popup = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let hover_bg = Color32::from_rgb(0x2A, 0x35, 0x48);
        let area_resp = egui::Area::new(popup_id)
            .order(egui::Order::Foreground)
            .fixed_pos(popup_pos)
            .show(ui.ctx(), |ui| {
                let frame = egui::Frame::none()
                    .fill(colors::SURFACE_RAISED)
                    .stroke(Stroke::new(1.0_f32, colors::BLUE_HOVER))
                    .rounding(8.0)
                    .inner_margin(egui::Margin {
                        left: 4.0,
                        right: 6.0,
                        top: 4.0,
                        bottom: 4.0,
                    })
                    .shadow(ui.style().visuals.popup_shadow);
                frame.show(ui, |ui| {
                    let inner_w = (trigger_w - 10.0).max(80.0);
                    let row_w = if needs_scroll {
                        (inner_w - 12.0).max(60.0)
                    } else {
                        inner_w
                    };
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    egui::ScrollArea::vertical()
                        .id_salt(popup_id.with("scroll"))
                        .max_height(max_scroll_h)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                            for (i, item) in items.iter().enumerate() {
                                let selected_row = i == *current;
                                let (rrect, rresp) =
                                    ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                                let rp = ui.painter_at(rrect);
                                if selected_row {
                                    rp.rect_filled(rrect, 5.0, colors::BLUE);
                                } else if rresp.hovered() {
                                    rp.rect_filled(rrect, 5.0, hover_bg);
                                }
                                let mut lx = rrect.min.x + 8.0;
                                if let Some(dot_colors) = dots {
                                    if let Some(&dot_col) = dot_colors.get(i) {
                                        let dc = egui::pos2(rrect.min.x + 12.0, rrect.center().y);
                                        rp.circle_filled(dc, 3.5, dot_col);
                                        rp.circle_stroke(
                                            dc,
                                            3.5,
                                            Stroke::new(0.75_f32, colors::BORDER_STRONG),
                                        );
                                        lx = rrect.min.x + 23.0;
                                    }
                                }
                                let fg = if selected_row {
                                    colors::BLUE_TEXT
                                } else {
                                    colors::TEXT
                                };
                                let lg = rp.layout(
                                    (*item).to_string(),
                                    egui::FontId::new(13.5, egui::FontFamily::Proportional),
                                    fg,
                                    (rrect.max.x - 6.0 - lx).max(16.0),
                                );
                                rp.galley(
                                    egui::pos2(lx, rrect.center().y - lg.size().y / 2.0),
                                    lg,
                                    fg,
                                );
                                if rresp.clicked() {
                                    *current = i;
                                    close_popup = true;
                                }
                            }
                        });
                });
            });

        let clicked_outside = ui.input(|i| {
            i.pointer.primary_clicked()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !rect.contains(p) && !area_resp.response.rect.contains(p))
        });
        if close_popup || clicked_outside {
            ui.memory_mut(|m| m.close_popup());
        }
    }

    *current != before
}

/// Sleek bottom-bar volume slider: 4px rounded track, blue active fill, and
/// solid white circular thumb (`●`).
pub fn volume_slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
    height: f32,
) -> Response {
    let (rect, mut response) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let min_v = *range.start();
    let max_v = *range.end();
    let span = (max_v - min_v).max(f32::EPSILON);
    let track_pad = 7.0_f32;
    let x0 = rect.min.x + track_pad;
    let x1 = (rect.max.x - track_pad).max(x0 + 1.0);
    let track_w = x1 - x0;

    if (response.clicked() || response.dragged()) && response.interact_pointer_pos().is_some() {
        if let Some(pos) = response.interact_pointer_pos() {
            let frac = ((pos.x - x0) / track_w).clamp(0.0, 1.0);
            let next = min_v + frac * span;
            if (next - *value).abs() > f32::EPSILON {
                *value = next;
                response.mark_changed();
            }
        }
    }

    let frac = ((*value - min_v) / span).clamp(0.0, 1.0);
    let thumb_x = x0 + frac * track_w;
    let cy = rect.center().y;
    let p = ui.painter_at(rect);

    let track_rect = Rect::from_min_max(egui::pos2(x0, cy - 2.0), egui::pos2(x1, cy + 2.0));
    p.rect_filled(track_rect, 2.0, colors::TRACK_OFF);

    if thumb_x > x0 {
        let fill_rect = Rect::from_min_max(egui::pos2(x0, cy - 2.0), egui::pos2(thumb_x, cy + 2.0));
        p.rect_filled(fill_rect, 2.0, colors::BLUE_HOVER);
    }

    let thumb_r = if response.hovered() || response.dragged() {
        6.0
    } else {
        5.5
    };
    p.circle_filled(egui::pos2(thumb_x, cy), thumb_r, colors::KNOB);
    if response.hovered() || response.dragged() {
        p.circle_stroke(
            egui::pos2(thumb_x, cy),
            thumb_r,
            Stroke::new(1.5_f32, colors::BLUE_HOVER),
        );
    }

    response
}
