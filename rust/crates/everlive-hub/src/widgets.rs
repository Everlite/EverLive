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

const STAGE_OCCLUDERS_ID: &str = "everlive_stage_occluders";

/// Clear the per-frame list of popup/modal rects that overlap the X11 stage.
pub fn clear_stage_occluders(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.insert_temp::<Vec<(Rect, f32)>>(egui::Id::new(STAGE_OCCLUDERS_ID), Vec::new());
    });
}

/// Record an active popup/modal screen rect so `sync_stage_geometry` subtracts
/// it from the X11 video child window's bounding shape.
pub fn push_stage_occluder(ctx: &egui::Context, rect: Rect, radius: f32) {
    ctx.data_mut(|d| {
        let id = egui::Id::new(STAGE_OCCLUDERS_ID);
        let mut list = d.get_temp::<Vec<(Rect, f32)>>(id).unwrap_or_default();
        list.push((rect, radius));
        d.insert_temp(id, list);
    });
}

/// Read the active popup/modal rects recorded during the current frame.
pub fn take_stage_occluders(ctx: &egui::Context) -> Vec<(Rect, f32)> {
    ctx.data_mut(|d| {
        d.get_temp::<Vec<(Rect, f32)>>(egui::Id::new(STAGE_OCCLUDERS_ID))
            .unwrap_or_default()
    })
}

/// Snap a logical `Rect` to physical pixel boundaries so `1px` strokes never
/// straddle half-pixel boundaries across two pixel columns/rows.
pub fn snap_rect_to_pixels(painter: &egui::Painter, rect: Rect) -> Rect {
    let ppp = painter.ctx().pixels_per_point().max(1.0_f32);
    let snap = |v: f32| (v * ppp).round() / ppp;
    Rect::from_min_max(
        egui::pos2(snap(rect.min.x), snap(rect.min.y)),
        egui::pos2(snap(rect.max.x), snap(rect.max.y)),
    )
}

/// Return `(inner_fill_rect, inner_radius, stroke_rect, stroke_radius, px)`
/// for a `1px` border that sits strictly *inside* `rect` (`[rect.min .. rect.max]`).
///
/// Verified by `tests::framed_rect_vertices_align_inside_target_bounds`: in
/// `epaint 0.29`, `RectShape` strokes *outside* its input rect (`±1.0 * width`
/// outward), so passing `aligned.shrink(px)` with `(outer_radius - px)` places
/// the `1px` border strictly on `[0 .. px]` inside `aligned` with exact outer
/// corner radius `outer_radius` and zero half-pixel straddling or corner flare.
pub fn inner_border_metrics(
    painter: &egui::Painter,
    rect: Rect,
    outer_radius: f32,
) -> (Rect, f32, Rect, f32, f32) {
    let aligned = snap_rect_to_pixels(painter, rect);
    let px = 1.0_f32 / painter.ctx().pixels_per_point().max(1.0_f32);
    let inset_rect = aligned.shrink(px);
    let inset_r = (outer_radius - px).max(0.0);
    (inset_rect, inset_r, inset_rect, inset_r, px)
}

/// Paint a uniform rounded box whose `1px` border is pixel-snapped strictly
/// inside `rect` using a single welded `RectShape` (preventing double-blended
/// bright corner flare and outer clip-rect slicing).
pub fn paint_framed_rect(
    painter: &egui::Painter,
    rect: Rect,
    outer_radius: f32,
    fill: Color32,
    border: Color32,
) {
    let (_, _, stroke_rect, stroke_r, px) = inner_border_metrics(painter, rect, outer_radius);
    painter.add(egui::epaint::RectShape::new(
        stroke_rect,
        egui::Rounding::same(stroke_r),
        fill,
        Stroke::new(px, border),
    ));
}

/// Stroke only the `1px` inner border of a pixel-snapped multi-segment box.
pub fn stroke_framed_rect(painter: &egui::Painter, rect: Rect, outer_radius: f32, border: Color32) {
    let (_, _, stroke_rect, stroke_r, px) = inner_border_metrics(painter, rect, outer_radius);
    painter.rect_stroke(stroke_rect, stroke_r, Stroke::new(px, border));
}

/// Paint a strictly 1-physical-pixel-wide vertical divider inside `[y0..y1]`
/// snapped to a single pixel column (never straddling two columns into a 2px line).
pub fn paint_vdivider_1px(painter: &egui::Painter, x: f32, y0: f32, y1: f32, color: Color32) {
    if y1 <= y0 {
        return;
    }
    let ppp = painter.ctx().pixels_per_point().max(1.0_f32);
    let px = 1.0_f32 / ppp;
    let x_center = ((x * ppp).round() - 0.5_f32) / ppp;
    painter.line_segment(
        [egui::pos2(x_center, y0), egui::pos2(x_center, y1)],
        Stroke::new(px, color),
    );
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
    let painter = ui.painter();
    let hovered = response.hovered() || response.has_focus();
    if hovered {
        paint_framed_rect(
            painter,
            rect,
            crate::theme::CONTROL_RADIUS,
            colors::SURFACE_HOVER,
            colors::BORDER_STRONG,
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

/// Framed IconButton matching `CONTROL_RADIUS` / `CONTROL_BORDER` input
/// grammar (used for trailing folder-open buttons beside `TextEdit` + `Browse…`).
pub fn icon_button_framed(
    ui: &mut Ui,
    icon: &str,
    size: f32,
    icon_size: f32,
    tooltip: &str,
    color: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let response = response.on_hover_text(tooltip);
    let painter = ui.painter();
    let hovered = response.hovered() || response.has_focus();
    let fill = if hovered {
        colors::SURFACE_HOVER
    } else {
        colors::SURFACE_RAISED
    };
    let border = if hovered {
        colors::BORDER_STRONG
    } else {
        colors::CONTROL_BORDER
    };
    paint_framed_rect(painter, rect, crate::theme::CONTROL_RADIUS, fill, border);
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
    let painter = ui.painter();
    if checked {
        paint_framed_rect(
            painter,
            rect,
            crate::theme::CONTROL_RADIUS,
            colors::BLUE,
            colors::BLUE_HOVER,
        );
    } else if response.hovered() {
        paint_framed_rect(
            painter,
            rect,
            crate::theme::CONTROL_RADIUS,
            colors::SURFACE_HOVER,
            colors::BORDER_STRONG,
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
    let painter = ui.painter();
    let track = if !enabled {
        colors::TRACK_DISABLED
    } else if *checked {
        colors::TRACK_ON
    } else {
        colors::TRACK_OFF
    };
    let track_border = if response.hovered() && enabled {
        Some(colors::ACCENT)
    } else if !*checked && enabled {
        Some(colors::CONTROL_BORDER)
    } else {
        None
    };
    if let Some(bc) = track_border {
        paint_framed_rect(painter, rect, h * 0.5, track, bc);
    } else {
        let aligned = snap_rect_to_pixels(painter, rect);
        painter.rect_filled(aligned, h * 0.5, track);
    }
    let aligned = snap_rect_to_pixels(painter, rect);
    let knob_d = h - 4.0;
    let travel = w - knob_d - 4.0;
    let kx = if *checked { 2.0 + travel } else { 2.0 };
    let knob_center = egui::pos2(
        aligned.min.x + kx + knob_d / 2.0,
        aligned.min.y + 2.0 + knob_d / 2.0,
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
    if hint.is_empty() {
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = crate::theme::TOGGLE_ROW_H;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if toggle_switch(ui, checked, enabled) {
                    changed = true;
                }
                ui.add_enabled_ui(enabled, |ui| {
                    ui.label(crate::theme::toggle_label(label));
                });
            });
        });
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.vertical(|ui| {
                ui.add_space(1.0);
                if toggle_switch(ui, checked, enabled) {
                    changed = true;
                }
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_enabled_ui(enabled, |ui| {
                    ui.label(crate::theme::toggle_label(label));
                    ui.add(egui::Label::new(crate::theme::toggle_hint(hint)).wrap());
                });
            });
        });
    }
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
    status_chip_with_dot(ui, None, text, tone, height)
}

/// StatusChip with an optional 7 px status dot painted inside the pill to
/// the left of `text`.
pub fn status_chip_with_dot(
    ui: &mut Ui,
    dot_color: Option<Color32>,
    text: &str,
    tone: (Color32, Color32, Color32),
    height: f32,
) -> Response {
    let compact = height < 36.0;
    let (bg, fg, border) = tone;
    let radius = if compact {
        crate::theme::CONTROL_RADIUS
    } else {
        8.0
    };
    let font_size = if compact { 11.5 } else { 12.5 };
    let pad_x = if compact { 10.0 } else { 12.0 };
    let dot_extra = if dot_color.is_some() { 13.0 } else { 0.0 };
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::new(
            font_size,
            egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
        ),
        fg,
    );
    let size = Vec2::new(galley.size().x + 2.0 * pad_x + dot_extra, height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let response = response.on_hover_text(text);
    let painter = ui.painter();
    paint_framed_rect(painter, rect, radius, bg, border);
    if let Some(dc) = dot_color {
        painter.circle_filled(
            egui::pos2(rect.min.x + pad_x + 3.5, rect.center().y),
            3.5,
            dc,
        );
    }
    let text_x = rect.min.x + pad_x + dot_extra;
    painter.galley(
        egui::pos2(text_x, rect.center().y - galley.size().y / 2.0),
        galley,
        fg,
    );
    response
}

/// StatusDot (ui_widgets.py): 7x7 filled ellipse.
pub fn status_dot(ui: &mut Ui, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
    response
}

/// Compute exact integer-aligned `(x0, x1)` bounds for segment `index`
/// of `count` inside `total_w` so adjacent edges meet without fractional
/// gaps and the rightmost segment ends flush at `total_w`.
pub fn segment_x_bounds(total_w: f32, count: usize, index: usize) -> (f32, f32) {
    if count == 0 {
        return (0.0, 0.0);
    }
    let x0 = (total_w * index as f32 / count as f32).round();
    let x1 = if index + 1 >= count {
        total_w
    } else {
        (total_w * (index + 1) as f32 / count as f32).round()
    };
    (x0, x1)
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
    if count == 0 {
        return false;
    }
    let font = egui::FontId::new(
        font_size,
        egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
    );
    let galleys: Vec<std::sync::Arc<egui::Galley>> = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_string(), font.clone(), colors::TEXT)
        })
        .collect();
    let seg_widths: Vec<f32> = galleys
        .iter()
        .map(|g| (g.size().x + 36.0).round())
        .collect();
    let total_w = if equal_widths {
        ui.available_width().max(40.0 * count as f32)
    } else {
        seg_widths.iter().sum::<f32>().max(40.0 * count as f32)
    };

    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, height), Sense::hover());
    let (fill_outer, fill_r, _, _, _) =
        inner_border_metrics(ui.painter(), outer_rect, crate::theme::CONTROL_RADIUS);
    let aligned_outer = snap_rect_to_pixels(ui.painter(), outer_rect);
    ui.painter()
        .rect_filled(fill_outer, fill_r, colors::SURFACE);

    let mut x_cursor = 0.0_f32;
    for (i, label) in labels.iter().enumerate() {
        let (x0, x1) = if equal_widths {
            segment_x_bounds(aligned_outer.width(), count, i)
        } else if i + 1 >= count {
            (x_cursor, aligned_outer.width())
        } else {
            let next = x_cursor + seg_widths[i];
            let pair = (x_cursor, next);
            x_cursor = next;
            pair
        };
        let seg_rect = Rect::from_min_max(
            egui::pos2(aligned_outer.min.x + x0, aligned_outer.min.y),
            egui::pos2(aligned_outer.min.x + x1, aligned_outer.max.y),
        );
        let response = ui.interact(
            seg_rect,
            ui.id().with(("segmented_item", count, i, *label)),
            Sense::click(),
        );
        let selected = i == *current;
        let hovered = response.hovered();
        let fill_rect = Rect::from_min_max(
            egui::pos2(
                if i == 0 {
                    fill_outer.min.x
                } else {
                    seg_rect.min.x
                },
                fill_outer.min.y,
            ),
            egui::pos2(
                if i + 1 == count {
                    fill_outer.max.x
                } else {
                    seg_rect.max.x
                },
                fill_outer.max.y,
            ),
        );
        let rounding = egui::Rounding {
            nw: if i == 0 { fill_r } else { 0.0 },
            ne: if i + 1 == count { fill_r } else { 0.0 },
            sw: if i == 0 { fill_r } else { 0.0 },
            se: if i + 1 == count { fill_r } else { 0.0 },
        };
        let painter = ui.painter();
        if selected {
            painter.rect_filled(fill_rect, rounding, colors::BLUE);
        } else if hovered {
            painter.rect_filled(fill_rect, rounding, colors::SURFACE_HOVER);
        }
        if i + 1 < count && !selected && i + 1 != *current {
            paint_vdivider_1px(
                painter,
                seg_rect.max.x,
                fill_outer.min.y,
                fill_outer.max.y,
                colors::CONTROL_BORDER,
            );
        }
        let fg = if selected {
            colors::BLUE_TEXT
        } else if hovered {
            colors::TEXT
        } else {
            colors::TEXT_MUTED
        };
        let galley = ui
            .painter()
            .layout_no_wrap((*label).to_string(), font.clone(), fg);
        painter.galley(seg_rect.center() - galley.size() / 2.0, galley, fg);
        if response.clicked() && i != *current {
            *current = i;
            changed = true;
        }
    }
    stroke_framed_rect(
        ui.painter(),
        aligned_outer,
        crate::theme::CONTROL_RADIUS,
        colors::CONTROL_BORDER,
    );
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
    let seg_h = (height - 4.0).max(18.0);
    let frame = egui::Frame::none()
        .fill(colors::SURFACE_SUNKEN)
        .stroke(Stroke::NONE)
        .rounding(5.0)
        .inner_margin(egui::Margin::same(2.0));
    frame.show(ui, |ui| {
        ui.spacing_mut().interact_size.y = seg_h;
        ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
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
    section_card_with_badge(ui, title, dot_color, None, right, body);
}

/// Section card with an optional inline badge pill beside `title`
/// (used for `FRAME GENERATION` + `EXPERIMENTAL`).
pub fn section_card_with_badge(
    ui: &mut Ui,
    title: &str,
    _dot_color: Color32,
    badge: Option<(&str, Color32)>,
    right: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui),
) {
    // No Frame::stroke: egui centres it on the outer edge, so the inspector
    // ScrollArea clip slices off the left/right borders. The border is
    // painted inset (`rect.shrink(0.5)`) after the body instead.
    let frame = egui::Frame::none()
        .fill(colors::SURFACE)
        .stroke(Stroke::NONE)
        .rounding(crate::theme::RADIUS)
        .inner_margin(egui::Margin::symmetric(
            crate::theme::CARD_PAD_X,
            crate::theme::CARD_PAD_Y,
        ));
    let frame_resp = frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.horizontal(|ui| {
            ui.label(crate::theme::section_title(title));
            if let Some((badge_text, badge_color)) = badge {
                ui.add_space(6.0);
                let bg = Color32::from_rgba_unmultiplied(
                    badge_color.r(),
                    badge_color.g(),
                    badge_color.b(),
                    32,
                );
                let brd = Color32::from_rgba_unmultiplied(
                    badge_color.r(),
                    badge_color.g(),
                    badge_color.b(),
                    95,
                );
                let galley = ui.painter().layout_no_wrap(
                    badge_text.to_string(),
                    egui::FontId::new(
                        9.5,
                        egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
                    ),
                    badge_color,
                );
                let size = Vec2::new(galley.size().x + 10.0, 16.0);
                let (brect, _) = ui.allocate_exact_size(size, Sense::hover());
                let bp = ui.painter();
                paint_framed_rect(bp, brect, 4.0, bg, brd);
                bp.galley(brect.center() - galley.size() / 2.0, galley, badge_color);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                right(ui);
            });
        });
        body(ui);
    });
    stroke_framed_rect(
        ui.painter(),
        frame_resp.response.rect,
        crate::theme::RADIUS,
        colors::BORDER,
    );
}

/// Stacked field (viewer_ui_stage.py `_stacked_field`): fieldLabel
/// above the control, spacing 5.
pub fn stacked_field(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = crate::theme::LABEL_GAP;
        ui.label(crate::theme::field_label(label));
        control(ui);
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum ButtonRole {
    Default,
    Ghost,
    DangerGhost,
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

/// Styled push button with an explicit fixed width and height (used for
/// equal-width 2x2 action grids).
pub fn styled_button_exact(
    ui: &mut Ui,
    text: &str,
    role: ButtonRole,
    width: f32,
    height: f32,
) -> Response {
    styled_button_sized(ui, text, role, Some(width.max(40.0)), height)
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
        ButtonRole::DangerGhost => (
            Color32::TRANSPARENT,
            colors::DANGER_BG,
            colors::DANGER,
            colors::DANGER_BORDER,
            colors::DANGER,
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
    let enabled = ui.is_enabled();
    let fg = if enabled { fg } else { colors::TEXT_DIM };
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
    let painter = ui.painter();
    let radius = crate::theme::CONTROL_RADIUS;
    let hovered = enabled && response.hovered();
    if role == ButtonRole::LaunchStart {
        let (a, b) = if hovered {
            (colors::LAUNCH_GRAD_HOVER_A, colors::LAUNCH_GRAD_HOVER_B)
        } else {
            (colors::LAUNCH_GRAD_A, colors::LAUNCH_GRAD_B)
        };
        let (fill_rect, fill_r, _, _, _) = inner_border_metrics(painter, rect, radius);
        paint_horizontal_gradient(painter, fill_rect, egui::Rounding::same(fill_r), a, b);
        stroke_framed_rect(painter, rect, radius, border);
    } else {
        let (fill, active_border) = if !enabled {
            match role {
                ButtonRole::Ghost | ButtonRole::DangerGhost => {
                    (Color32::TRANSPARENT, colors::BORDER)
                }
                _ => (fill, colors::BORDER),
            }
        } else {
            let f = if role == ButtonRole::Primary && response.is_pointer_button_down_on() {
                colors::INPUT_BG
            } else if hovered {
                hover_fill
            } else {
                fill
            };
            let b = if hovered { hover_border } else { border };
            (f, b)
        };
        paint_framed_rect(painter, rect, radius, fill, active_border);
    }
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    response
}

/// Paint a smooth GPU-interpolated horizontal gradient inside a rounded
/// rectangle using a single `egui::Mesh` triangle fan (zero vertical banding).
pub fn paint_horizontal_gradient(
    painter: &egui::Painter,
    rect: Rect,
    rounding: egui::Rounding,
    left: Color32,
    right: Color32,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let max_r = (rect.width() * 0.5).min(rect.height() * 0.5);
    let nw = rounding.nw.clamp(0.0, max_r);
    let ne = rounding.ne.clamp(0.0, max_r);
    let se = rounding.se.clamp(0.0, max_r);
    let sw = rounding.sw.clamp(0.0, max_r);

    let mut ring: Vec<egui::Pos2> = Vec::with_capacity(36);
    let mut push_corner =
        |center: egui::Pos2, r: f32, start_deg: f32, end_deg: f32, fallback: egui::Pos2| {
            if r <= 0.0 {
                ring.push(fallback);
            } else {
                let steps = 8;
                for i in 0..=steps {
                    let t = i as f32 / steps as f32;
                    let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
                    ring.push(egui::pos2(
                        center.x + r * rad.cos(),
                        center.y + r * rad.sin(),
                    ));
                }
            }
        };

    push_corner(
        egui::pos2(rect.min.x + nw, rect.min.y + nw),
        nw,
        180.0,
        270.0,
        egui::pos2(rect.min.x, rect.min.y),
    );
    push_corner(
        egui::pos2(rect.max.x - ne, rect.min.y + ne),
        ne,
        270.0,
        360.0,
        egui::pos2(rect.max.x, rect.min.y),
    );
    push_corner(
        egui::pos2(rect.max.x - se, rect.max.y - se),
        se,
        0.0,
        90.0,
        egui::pos2(rect.max.x, rect.max.y),
    );
    push_corner(
        egui::pos2(rect.min.x + sw, rect.max.y - sw),
        sw,
        90.0,
        180.0,
        egui::pos2(rect.min.x, rect.max.y),
    );

    let mut mesh = egui::Mesh::default();
    let w = rect.width().max(1.0);
    let color_at = |x: f32| blend(left, right, ((x - rect.min.x) / w).clamp(0.0, 1.0));
    let center = rect.center();
    mesh.vertices.push(egui::epaint::Vertex {
        pos: center,
        uv: egui::epaint::WHITE_UV,
        color: color_at(center.x),
    });
    for &pos in &ring {
        mesh.vertices.push(egui::epaint::Vertex {
            pos,
            uv: egui::epaint::WHITE_UV,
            color: color_at(pos.x),
        });
    }
    let n = ring.len() as u32;
    for i in 0..n {
        let next = (i + 1) % n;
        mesh.indices.push(0);
        mesh.indices.push(1 + i);
        mesh.indices.push(1 + next);
    }
    painter.add(egui::Shape::mesh(mesh));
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
    let painter = ui.painter();
    paint_framed_rect(
        painter,
        rect,
        crate::theme::CONTROL_RADIUS,
        colors::KBD_BG,
        colors::CONTROL_BORDER,
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, colors::TEXT);
    response
}

/// Unified single-line text input matching EverLive's `CONTROL_H` / `CONTROL_RADIUS`
/// and `1.0px` `CONTROL_BORDER` -> `BORDER_STRONG` -> `BLUE_HOVER` stroke grammar.
pub fn text_input(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    width: f32,
    height: f32,
) -> Response {
    let w = width.max(60.0);
    let h = height.max(24.0);
    let (rect, hover_resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let bg_idx = ui.painter().add(egui::Shape::Noop);

    let pad_x = 10.0_f32;
    let text_h = 18.0_f32;
    let inner_y = rect.center().y - text_h * 0.5;
    let inner_rect = Rect::from_min_size(
        egui::pos2(rect.min.x + pad_x, inner_y),
        Vec2::new((rect.width() - pad_x * 2.0).max(20.0), text_h),
    );
    let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
    let edit_resp = child_ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .font(egui::FontId::new(13.5, egui::FontFamily::Proportional))
            .frame(false)
            .desired_width(inner_rect.width())
            .text_color(colors::TEXT),
    );

    let border = if edit_resp.has_focus() {
        colors::BLUE_HOVER
    } else if hover_resp.hovered() || edit_resp.hovered() {
        colors::BORDER_STRONG
    } else {
        colors::CONTROL_BORDER
    };
    let (_, _, stroke_rect, stroke_r, px) =
        inner_border_metrics(ui.painter(), rect, crate::theme::CONTROL_RADIUS);
    ui.painter().set(
        bg_idx,
        egui::epaint::RectShape::new(
            stroke_rect,
            egui::Rounding::same(stroke_r),
            colors::SURFACE_RAISED,
            Stroke::new(px, border),
        ),
    );
    edit_resp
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
    combo_internal(
        ui,
        id,
        selected,
        width,
        items,
        None,
        colors::SURFACE_RAISED,
        current,
    )
}

/// Custom EverLive dropdown for raised bars (`headerBar` / `bottomBar`) that
/// uses `SURFACE` at rest for crisp surface contrast against `SURFACE_RAISED`.
pub fn combo_on_raised(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    items: &[&str],
    current: &mut usize,
) -> bool {
    combo_internal(
        ui,
        id,
        selected,
        width,
        items,
        None,
        colors::SURFACE,
        current,
    )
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
    combo_internal(
        ui,
        id,
        selected,
        width,
        items,
        Some(dots),
        colors::SURFACE_RAISED,
        current,
    )
}

/// Compute `(popup_outer_w, inner_w)` for `combo_internal` so the popup's
/// left and right edges align pixel-for-pixel with `trigger_w`.
pub fn combo_popup_widths(trigger_w: f32) -> (f32, f32) {
    let margin_x = 10.0_f32; // Margin::same(5.0) left + right
    let inner_w = (trigger_w - margin_x).max(40.0);
    let outer_w = inner_w + margin_x;
    (outer_w, inner_w)
}

#[allow(clippy::too_many_arguments)]
fn combo_internal(
    ui: &mut Ui,
    id: &str,
    selected: &str,
    width: f32,
    items: &[&str],
    dots: Option<&[Color32]>,
    rest_fill: Color32,
    current: &mut usize,
) -> bool {
    let before = *current;
    let trigger_w = width.max(48.0);
    let popup_id = ui.make_persistent_id(format!("everlive_combo_{id}"));
    let open = ui.memory(|m| m.is_popup_open(popup_id));

    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(trigger_w, crate::theme::CONTROL_H),
        Sense::click(),
    );
    let painter = ui.painter();
    let fill = if open || response.hovered() {
        colors::SURFACE_HOVER
    } else {
        rest_fill
    };
    let border = if open {
        colors::BLUE_HOVER
    } else if response.hovered() {
        colors::BORDER_STRONG
    } else {
        colors::CONTROL_BORDER
    };
    paint_framed_rect(painter, rect, crate::theme::CONTROL_RADIUS, fill, border);

    let mut text_x = rect.min.x + 12.0;
    if let Some(dot_colors) = dots {
        if let Some(&dot_col) = dot_colors.get(*current) {
            let dc = egui::pos2(rect.min.x + 14.0, rect.center().y);
            painter.circle_filled(dc, 3.5, dot_col);
            if (dot_col.r() as u16 + dot_col.g() as u16 + dot_col.b() as u16) < 260 {
                painter.circle_stroke(dc, 3.5, Stroke::new(0.75_f32, colors::BORDER_STRONG));
            }
            text_x = rect.min.x + 26.0;
        }
    }

    let arrow_reserve = 24.0;
    let max_text_w = (rect.max.x - arrow_reserve - text_x).max(16.0);
    let galley = painter.layout(
        selected.to_string(),
        egui::FontId::new(13.5, egui::FontFamily::Proportional),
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
        ui.ctx()
            .move_to_top(egui::LayerId::new(egui::Order::Foreground, popup_id));
        let row_h = 32.0_f32;
        let max_scroll_h = 360.0_f32;
        let content_h = (items.len() as f32) * row_h + (items.len().saturating_sub(1) as f32) * 3.0;
        let needs_scroll = content_h > max_scroll_h;
        let est_h = content_h.min(max_scroll_h) + 10.0;
        let screen = ui.ctx().screen_rect();
        let below_y = rect.max.y + 4.0;
        let popup_pos = if below_y + est_h > screen.max.y - 8.0 && rect.min.y - 4.0 - est_h >= 8.0 {
            egui::pos2(rect.min.x, rect.min.y - 4.0 - est_h)
        } else {
            egui::pos2(rect.min.x, below_y)
        };

        let (_, inner_w) = combo_popup_widths(trigger_w);
        let row_w = if needs_scroll {
            (inner_w - 12.0).max(32.0)
        } else {
            inner_w
        };
        let mut close_popup = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let hover_bg = Color32::from_rgb(0x2A, 0x35, 0x48);
        let area_resp = egui::Area::new(popup_id)
            .order(egui::Order::Foreground)
            .fixed_pos(popup_pos)
            .show(ui.ctx(), |ui| {
                let frame = egui::Frame::none()
                    .fill(colors::SURFACE_RAISED)
                    .stroke(Stroke::NONE)
                    .rounding(crate::theme::CONTROL_RADIUS)
                    .inner_margin(egui::Margin::same(5.0))
                    .shadow(ui.style().visuals.popup_shadow);
                let frame_resp = frame.show(ui, |ui| {
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    egui::ScrollArea::vertical()
                        .id_salt(popup_id.with("scroll"))
                        .max_height(max_scroll_h)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(0.0, 3.0);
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
                                let mut lx = rrect.min.x + 7.0;
                                if let Some(dot_colors) = dots {
                                    if let Some(&dot_col) = dot_colors.get(i) {
                                        let dc = egui::pos2(rrect.min.x + 9.0, rrect.center().y);
                                        rp.circle_filled(dc, 3.5, dot_col);
                                        if (dot_col.r() as u16
                                            + dot_col.g() as u16
                                            + dot_col.b() as u16)
                                            < 260
                                        {
                                            rp.circle_stroke(
                                                dc,
                                                3.5,
                                                Stroke::new(0.75_f32, colors::BORDER_STRONG),
                                            );
                                        }
                                        lx = rrect.min.x + 21.0;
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
                stroke_framed_rect(
                    ui.painter(),
                    frame_resp.response.rect,
                    crate::theme::CONTROL_RADIUS,
                    colors::BORDER_STRONG,
                );
            });
        push_stage_occluder(
            ui.ctx(),
            area_resp.response.rect,
            crate::theme::CONTROL_RADIUS,
        );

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

/// Sleek styled slider: 4px rounded track, blue active fill, and solid white
/// circular thumb (`●`).
pub fn styled_slider(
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
    let p = ui.painter();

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

/// Sleek bottom-bar volume slider wrapper.
pub fn volume_slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
    height: f32,
) -> Response {
    styled_slider(ui, value, range, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_tokens_match_spec() {
        assert_eq!(crate::theme::CONTROL_RADIUS, 6.0);
        assert_eq!(crate::theme::CONTROL_H, 34.0);
    }

    #[test]
    fn combo_popup_width_matches_trigger_width() {
        assert_eq!(combo_popup_widths(124.0), (124.0, 114.0));
        for w in [50.0, 80.0, 124.0, 200.0, 380.0] {
            let (outer, inner) = combo_popup_widths(w);
            assert_eq!(outer, w);
            assert_eq!(inner, w - 10.0);
        }
    }

    #[test]
    fn segment_x_bounds_cover_full_width_without_gaps() {
        for w in [317.3_f32, 380.0, 199.5] {
            for count in [2_usize, 3, 4] {
                let bounds: Vec<(f32, f32)> =
                    (0..count).map(|i| segment_x_bounds(w, count, i)).collect();
                assert_eq!(bounds[0].0, 0.0);
                for pair in bounds.windows(2) {
                    assert_eq!(pair[0].1, pair[1].0);
                }
                assert_eq!(bounds[count - 1].1, w);
            }
        }
    }

    #[test]
    fn text_input_advances_horizontal_cursor_past_full_width() {
        let ctx = egui::Context::default();
        let mut s = String::from("~/Videos/EverLive");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let x0 = ui.cursor().min.x;
                    text_input(ui, &mut s, "", 160.0, 34.0);
                    let next_x = ui.cursor().min.x;
                    assert!(
                        (next_x - (x0 + 168.0)).abs() < 0.5,
                        "expected next widget at {}, got {}",
                        x0 + 168.0,
                        next_x
                    );
                });
            });
        });
    }

    #[test]
    fn framed_rect_vertices_align_inside_target_bounds() {
        use egui::epaint::{RectShape, TessellationOptions, Tessellator};
        let target = Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(110.0, 54.0));
        let shape = egui::Shape::Rect(RectShape::new(
            target.shrink(1.0),
            egui::Rounding::same(5.0),
            colors::SURFACE,
            Stroke::new(1.0_f32, colors::CONTROL_BORDER),
        ));
        let mut tess = Tessellator::new(
            1.0,
            TessellationOptions {
                feathering: false,
                ..Default::default()
            },
            [1; 2],
            vec![],
        );
        let mut mesh = egui::Mesh::default();
        tess.tessellate_shape(shape, &mut mesh);
        let min_x = mesh
            .vertices
            .iter()
            .map(|v| v.pos.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = mesh
            .vertices
            .iter()
            .map(|v| v.pos.x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (min_x - 10.0).abs() < 1e-3 && (max_x - 110.0).abs() < 1e-3,
            "RectShape(shrink(1.0)) span was {}..{} (expected 10.0..110.0)",
            min_x,
            max_x
        );
    }
}
