// SPDX-License-Identifier: GPL-2.0-only
//! Standby / idle hero for the video stage: a paint-level port of
//! `NoSignalCanvas` (tools/everlive/viewer_preview.py), which itself
//! replicates `everlive_nosignal.c`. Drawn with the egui painter into
//! the stage rect when no embedded engine video is present.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};

use crate::theme::colors;

/// Default standby messages (viewer_preview.py NoSignalCanvas).
pub const DEFAULT_TITLE: &str = "NO HDMI SIGNAL";
pub const DEFAULT_SUBTITLE: &str = "Waiting for console / input...";
pub const DEFAULT_FOOTER: &str = "EVERLIVE  |  USERSPACE VFIO ENGINE";

/// Paint the standby hero into `rect` (the video_host area inside the
/// stage frame's 24px margins).
pub fn paint_standby_hero(
    painter: &egui::Painter,
    rect: Rect,
    title: &str,
    subtitle: &str,
    footer: &str,
) {
    let w = rect.width();
    let h = rect.height();
    if w < 4.0 || h < 4.0 {
        return;
    }
    // Background fill QColor(8, 11, 18).
    painter.rect_filled(rect, 0.0, colors::HERO_BG);

    // Smooth single-draw radial steel-blue glow centered at (cx, 0.48h),
    // radius 0.52*max(w,h), interpolated in a single egui::Mesh triangle fan
    // so there are zero alpha-compounded rings or banding.
    let cx = rect.center().x;
    let cy = rect.min.y + 0.48 * h;
    let radius = 0.52 * w.max(h);
    let glow_center = Color32::from_rgb(14, 20, 31);
    let glow_mid = Color32::from_rgb(10, 14, 22);
    let glow_edge = colors::HERO_BG;
    let segments = 64usize;
    let mut mesh = egui::Mesh::default();
    mesh.vertices.push(egui::epaint::Vertex {
        pos: Pos2::new(cx, cy),
        uv: egui::epaint::WHITE_UV,
        color: glow_center,
    });
    for i in 0..=segments {
        let angle = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let (sin_a, cos_a) = angle.sin_cos();
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(cx + radius * 0.55 * cos_a, cy + radius * 0.55 * sin_a),
            uv: egui::epaint::WHITE_UV,
            color: glow_mid,
        });
    }
    for i in 0..=segments {
        let angle = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let (sin_a, cos_a) = angle.sin_cos();
        mesh.vertices.push(egui::epaint::Vertex {
            pos: Pos2::new(cx + radius * cos_a, cy + radius * sin_a),
            uv: egui::epaint::WHITE_UV,
            color: glow_edge,
        });
    }
    let mid_start = 1u32;
    let outer_start = (1 + segments + 1) as u32;
    for i in 0..segments as u32 {
        mesh.indices
            .extend_from_slice(&[0, mid_start + i, mid_start + i + 1]);
        mesh.indices
            .extend_from_slice(&[mid_start + i, outer_start + i, outer_start + i + 1]);
        mesh.indices
            .extend_from_slice(&[mid_start + i, outer_start + i + 1, mid_start + i + 1]);
    }
    painter.with_clip_rect(rect).add(egui::Shape::mesh(mesh));

    // Subtle grid: step = max(24, 80*h/1080), alpha 19 every 3rd line
    // else 9, color (148,163,184).
    let step = (80.0 * h / 1080.0).max(24.0);
    let mut idx = 0;
    let mut x = rect.min.x;
    while x <= rect.max.x {
        let a = if idx % 3 == 0 { 19 } else { 9 };
        painter.line_segment(
            [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(
                    colors::HERO_GRID.r(),
                    colors::HERO_GRID.g(),
                    colors::HERO_GRID.b(),
                    a,
                ),
            ),
        );
        x += step;
        idx += 1;
    }
    let mut idx = 0;
    let mut y = rect.min.y;
    while y <= rect.max.y {
        let a = if idx % 3 == 0 { 19 } else { 9 };
        painter.line_segment(
            [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(
                    colors::HERO_GRID.r(),
                    colors::HERO_GRID.g(),
                    colors::HERO_GRID.b(),
                    a,
                ),
            ),
        );
        y += step;
        idx += 1;
    }

    // Scale factor s = max(0.35, min(w/1280, h/720)).
    let s = (w / 1280.0).min(h / 720.0).max(0.35);
    let mono = egui::FontFamily::Monospace;

    // Top wordmark "EVERLIVE" at y=0.16h, mono bold ~16s px,
    // letter-spacing 4s (egui has no letter-spacing; approximate with
    // spaced-out characters), steel blue alpha 235.
    let wordmark = "EVERLIVE";
    let wm_size = (16.0 * s).max(9.0);
    let wm_y = rect.min.y + 0.16 * h;
    let steel = Color32::from_rgba_unmultiplied(74, 111, 165, 235);
    let spaced: String = wordmark.chars().map(|c| format!("{} ", c)).collect();
    painter.text(
        Pos2::new(rect.center().x, wm_y),
        Align2::CENTER_TOP,
        spaced.trim_end().to_string(),
        FontId::new(wm_size, mono.clone()),
        steel,
    );
    // 56s x 2.5s steel bar beneath (alpha 165).
    let bar_w = 56.0 * s;
    let bar_h = (2.5 * s).max(2.0);
    let bar_y = wm_y + wm_size + 6.0 * s;
    painter.rect_filled(
        Rect::from_center_size(
            Pos2::new(rect.center().x, bar_y + bar_h / 2.0),
            Vec2::new(bar_w, bar_h),
        ),
        0.0,
        Color32::from_rgba_unmultiplied(74, 111, 165, 165),
    );

    // Center monitor icon: rounded rect w = min(0.42w, 340s),
    // h = 0.58*w, radius max(6, 14s), stroke max(2.2, 3.8s) steel alpha
    // 225, fill (10,17,28,155), stand lines, red diagonal slash
    // (248,113,113,242) over a dark under-stroke (8,11,18,185).
    let mon_w = (0.42 * w).min(340.0 * s);
    let mon_h = 0.58 * mon_w;
    let mon_c = Pos2::new(rect.center().x, rect.min.y + 0.47 * h);
    let mon_rect = Rect::from_center_size(mon_c, Vec2::new(mon_w, mon_h));
    let radius = (14.0 * s).max(6.0);
    painter.rect_filled(
        mon_rect,
        radius,
        Color32::from_rgba_unmultiplied(8, 11, 18, 225),
    );
    painter.rect_stroke(
        mon_rect,
        radius,
        Stroke::new(
            (3.8 * s).max(2.2),
            Color32::from_rgba_unmultiplied(74, 111, 165, 225),
        ),
    );
    // Stand: vertical neck + base line under the monitor.
    let neck_top = mon_rect.max.y;
    let neck_h = 0.10 * mon_h;
    painter.line_segment(
        [
            Pos2::new(mon_c.x, neck_top),
            Pos2::new(mon_c.x, neck_top + neck_h),
        ],
        Stroke::new(
            (3.8 * s).max(2.2),
            Color32::from_rgba_unmultiplied(74, 111, 165, 225),
        ),
    );
    let base_w = 0.30 * mon_w;
    painter.line_segment(
        [
            Pos2::new(mon_c.x - base_w / 2.0, neck_top + neck_h),
            Pos2::new(mon_c.x + base_w / 2.0, neck_top + neck_h),
        ],
        Stroke::new(
            (3.8 * s).max(2.2),
            Color32::from_rgba_unmultiplied(74, 111, 165, 225),
        ),
    );
    // Red diagonal slash inset inside the monitor screen with rounded caps.
    let slash_rect = mon_rect.shrink2(Vec2::new(mon_rect.width() * 0.14, mon_rect.height() * 0.16));
    let p0 = slash_rect.left_top();
    let p1 = slash_rect.right_bottom();
    let under_w = (7.0 * s).max(4.5);
    let slash_w = (5.0 * s).max(3.0);
    let under_col = Color32::from_rgba_unmultiplied(8, 11, 18, 215);
    painter.circle_filled(p0, under_w * 0.5, under_col);
    painter.circle_filled(p1, under_w * 0.5, under_col);
    painter.line_segment([p0, p1], Stroke::new(under_w, under_col));
    painter.circle_filled(p0, slash_w * 0.5, colors::HERO_SLASH);
    painter.circle_filled(p1, slash_w * 0.5, colors::HERO_SLASH);
    painter.line_segment([p0, p1], Stroke::new(slash_w, colors::HERO_SLASH));

    // Headline title: mono bold max(14, 34s), color (226,232,240),
    // centered below the monitor.
    let title_size = (34.0 * s).max(14.0);
    let title_y = mon_rect.max.y + neck_h + 0.06 * h;
    let spaced_title: String = title.chars().map(|c| format!("{} ", c)).collect();
    painter.text(
        Pos2::new(rect.center().x, title_y),
        Align2::CENTER_TOP,
        spaced_title.trim_end().to_string(),
        FontId::new(title_size, mono.clone()),
        colors::HERO_TITLE,
    );

    // Subtitle: mono max(9, 13s), color (100,116,139).
    let sub_size = (13.0 * s).max(9.0);
    painter.text(
        Pos2::new(rect.center().x, title_y + title_size + 10.0 * s),
        Align2::CENTER_TOP,
        subtitle,
        FontId::new(sub_size, mono.clone()),
        colors::HERO_SUBTITLE,
    );

    // Footer: mono max(8, 10s), color (51,65,85,230), at h - 38s.
    let foot_size = (10.0 * s).max(8.0);
    let spaced_footer: String = footer.chars().map(|c| format!("{} ", c)).collect();
    painter.text(
        Pos2::new(rect.center().x, rect.max.y - 38.0 * s),
        Align2::CENTER_BOTTOM,
        spaced_footer.trim_end().to_string(),
        FontId::new(foot_size, mono),
        Color32::from_rgba_unmultiplied(
            colors::HERO_FOOTER.r(),
            colors::HERO_FOOTER.g(),
            colors::HERO_FOOTER.b(),
            230,
        ),
    );
}
