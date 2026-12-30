// SPDX-License-Identifier: GPL-2.0-only
//! Multi-card / Multiview orchestration, ported from
//! `tools/everlive/everlive_multi.py`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui::{pos2, vec2, Rect};

use crate::cards::HubCard;
use crate::engine::{self, EngineProc, LaunchOptions};
use crate::recorder::Recorder;
use crate::settings::Settings;
use crate::telemetry::{self, SharedTelemetry};
use crate::x11_stage::StageWindow;

pub fn pci_slug(pci: &str) -> String {
    let trimmed = pci.strip_prefix("0000:").unwrap_or(pci);
    trimmed
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn session_socket_path(model: &str, pci: &str) -> Option<String> {
    crate::ipc::card_socket_path(model, Some(pci))
}

pub fn session_shm_name(model: &str, pci: &str) -> String {
    let slug = pci_slug(pci);
    if slug.is_empty() {
        format!("/{model}_v4l2_shm")
    } else {
        format!("/{model}_{slug}_v4l2_shm")
    }
}

pub fn audio_tap_name(model: &str, pci: &str) -> String {
    let slug = pci_slug(pci);
    if slug.is_empty() {
        format!("everlive_{model}")
    } else {
        format!("everlive_{model}_{slug}")
    }
}

pub fn take_stamp() -> String {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

pub fn take_filename_for(
    model: &str,
    pci: &str,
    input_index: usize,
    input_count: usize,
    stamp: &str,
    fps: i64,
    container: &str,
) -> String {
    let ext = if container == "mp4" { "mp4" } else { "mkv" };
    let model_slug: String = model
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let suffix = if input_count > 1 {
        format!("_HDMI{}", input_index + 1)
    } else {
        String::new()
    };
    format!(
        "EverLive_{}_{}_{}{}_{}fps.{}",
        stamp,
        model_slug,
        pci_slug(pci),
        suffix,
        fps,
        ext
    )
}

/// Compute a responsive `cols x rows` tile grid inside `area`.
pub fn tile_grid_layout(count: usize, area: Rect, gap: f32) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let cols = if count == 1 {
        1
    } else if count <= 4 {
        2
    } else {
        (count as f32).sqrt().ceil() as usize
    };
    let rows = count.div_ceil(cols);
    let cell_w = ((area.width() - gap * (cols as f32 - 1.0)) / cols as f32).max(64.0);
    let cell_h = ((area.height() - gap * (rows as f32 - 1.0)) / rows as f32).max(48.0);
    let mut rects = Vec::with_capacity(count);
    for i in 0..count {
        let r = i / cols;
        let c = i % cols;
        let x = area.min.x + c as f32 * (cell_w + gap);
        let y = area.min.y + r as f32 * (cell_h + gap);
        rects.push(Rect::from_min_size(pos2(x, y), vec2(cell_w, cell_h)));
    }
    rects
}

pub struct CardSession {
    pub card: HubCard,
    pub process: Option<EngineProc>,
    pub stage: Option<StageWindow>,
    pub stage_xid: u64,
    pub socket_path: Option<String>,
    pub shm_name: String,
    pub audio_tap: String,
    pub telemetry: SharedTelemetry,
    poller_stop: Arc<AtomicBool>,
    poller: Option<JoinHandle<()>>,
    pub recorder: Option<Recorder>,
    pub last_geo: (i32, i32, u32, u32),
}

impl CardSession {
    pub fn new(card: HubCard) -> Self {
        let socket_path = session_socket_path(&card.model_slug, &card.pci_bdf)
            .or_else(|| card.socket_path.clone());
        let shm_name = session_shm_name(&card.model_slug, &card.pci_bdf);
        let audio_tap = audio_tap_name(&card.model_slug, &card.pci_bdf);
        Self {
            card,
            process: None,
            stage: None,
            stage_xid: 0,
            socket_path,
            shm_name,
            audio_tap,
            telemetry: telemetry::shared(),
            poller_stop: Arc::new(AtomicBool::new(false)),
            poller: None,
            recorder: None,
            last_geo: (0, 0, 0, 0),
        }
    }

    pub fn start(
        &mut self,
        hub_xid: u64,
        rect: Rect,
        ppp: f32,
        settings: &Settings,
    ) -> Result<(), String> {
        if self.process.is_some() {
            return Ok(());
        }
        let mut opts = LaunchOptions::from_settings(settings);
        opts.ipc_socket = self.socket_path.clone();
        if settings.audio_tap {
            opts.audio_tap = Some(self.audio_tap.clone());
        }
        let (x, y, w, h) = crate::x11_stage::rect_to_x11_geometry(
            rect.min.x,
            rect.min.y,
            rect.width(),
            rect.height(),
            ppp,
        );
        if hub_xid != 0 {
            if let Some(mut st) = StageWindow::open() {
                if let Some(xid) = st.create_child(hub_xid, x, y, w, h) {
                    self.stage_xid = xid;
                    self.last_geo = (x, y, w, h);
                    st.map();
                    opts.parent_winid = self.stage_xid;
                    self.stage = Some(st);
                }
            }
        }
        let proc = engine::launch(&self.card.model_slug, &self.card.pci_bdf, &opts, settings)?;
        self.process = Some(proc);
        self.poller_stop.store(false, Ordering::Relaxed);
        self.poller = Some(telemetry::spawn_poller(
            self.socket_path.clone(),
            Arc::clone(&self.telemetry),
            Arc::clone(&self.poller_stop),
            || {},
        ));
        Ok(())
    }

    pub fn sync_rect(&mut self, rect: Rect, ppp: f32) {
        if self.stage_xid == 0 || self.process.is_none() {
            return;
        }
        let geo = crate::x11_stage::rect_to_x11_geometry(
            rect.min.x,
            rect.min.y,
            rect.width(),
            rect.height(),
            ppp,
        );
        if geo != self.last_geo {
            if let Some(st) = &self.stage {
                st.move_resize(geo.0, geo.1, geo.2, geo.3);
            }
            self.last_geo = geo;
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if let Some(sock) = &self.socket_path {
            let params = format!("{{\"muted\":{muted}}}");
            let _ = crate::ipc::call(
                "audio.mute.set",
                Some(&params),
                Some(sock),
                Duration::from_millis(250),
            );
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut r) = self.recorder.take() {
            r.stop();
        }
        self.poller_stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.poller.take() {
            let _ = h.join();
        }
        if let Some(mut p) = self.process.take() {
            p.stop();
        }
        self.stage_xid = 0;
        self.last_geo = (0, 0, 0, 0);
        self.stage = None;
    }
}

impl Drop for CardSession {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct MultiSessionManager {
    pub sessions: Vec<CardSession>,
    pub focused_idx: usize,
    pub mix_audio: bool,
}

impl MultiSessionManager {
    pub fn from_cards(cards: &[HubCard]) -> Self {
        Self {
            sessions: cards.iter().cloned().map(CardSession::new).collect(),
            focused_idx: 0,
            mix_audio: false,
        }
    }

    pub fn launch_all(&mut self, hub_xid: u64, area: Rect, ppp: f32, settings: &Settings) {
        let rects = tile_grid_layout(self.sessions.len(), area, 8.0);
        for (i, sess) in self.sessions.iter_mut().enumerate() {
            let r = rects.get(i).copied().unwrap_or(area);
            let _ = sess.start(hub_xid, r, ppp, settings);
        }
        self.apply_audio_focus();
    }

    pub fn focus_card(&mut self, idx: usize) {
        if idx < self.sessions.len() {
            self.focused_idx = idx;
            self.apply_audio_focus();
        }
    }

    pub fn apply_audio_focus(&self) {
        for (i, sess) in self.sessions.iter().enumerate() {
            let muted = !self.mix_audio && i != self.focused_idx;
            sess.set_muted(muted);
        }
    }

    pub fn stop_all(&mut self) {
        for sess in &mut self.sessions {
            sess.stop();
        }
        self.sessions.clear();
    }

    pub fn is_recording(&mut self) -> bool {
        self.sessions
            .iter_mut()
            .any(|s| s.recorder.as_mut().is_some_and(|r| r.is_recording()))
    }

    pub fn start_all_recordings(&mut self, settings: &Settings) -> usize {
        let stamp = take_stamp();
        let mut started = 0usize;
        for sess in &mut self.sessions {
            if sess.recorder.is_some() {
                continue;
            }
            let t = sess
                .telemetry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let w = if t.output_width > 0 {
                t.output_width
            } else {
                1920
            };
            let h = if t.output_height > 0 {
                t.output_height
            } else {
                1080
            };
            let fps = if t.rate_hz > 0.0 {
                t.rate_hz.round() as i64
            } else {
                60
            };
            let fname = take_filename_for(
                &sess.card.model_slug,
                &sess.card.pci_bdf,
                0,
                sess.card.num_input_ports.max(1) as usize,
                &stamp,
                fps,
                &settings.rec_format,
            );
            let media = crate::cardmedia::card_media(&sess.card.model_slug);
            let preload_owned = media.map(|m| m.preload_library);
            let preload = preload_owned.as_deref();
            let mut input = crate::recorder::plan_input_from_hub(
                settings,
                crate::recorder::HubRecordParams {
                    model: &sess.card.model_slug,
                    width: w,
                    height: h,
                    source_fps: fps as f64,
                    framegen_mode: &settings.framegen_mode,
                    fg_multiplier: settings.fg_multiplier,
                    window_id: None,
                    audio_source: if settings.audio_tap {
                        Some(format!("{}.monitor", sess.audio_tap))
                    } else {
                        None
                    },
                    v4l2_device: None,
                    preload_library: preload,
                    shm_name: Some(sess.shm_name.as_str()),
                    default_v4l2_node: "/dev/video63",
                    preload_nodes: &[],
                    shm_env: vec![("EVERLIVE_SHM".to_string(), sess.shm_name.clone())],
                },
            );
            input.filename = Some(&fname);
            let plan = crate::recorder::build_recording_plan(&input);
            let log_path = crate::settings::config_dir()
                .join(format!("recorder_{}.log", pci_slug(&sess.card.pci_bdf)));
            let mut rec = Recorder::new(log_path);
            if rec.start(plan, Duration::from_millis(500)).0 {
                sess.recorder = Some(rec);
                started += 1;
            }
        }
        started
    }

    pub fn stop_all_recordings(&mut self) {
        for sess in &mut self.sessions {
            if let Some(mut r) = sess.recorder.take() {
                r.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naming_and_take_filename_match_python() {
        assert_eq!(pci_slug("0000:0a:00.0"), "0a-00-0");
        assert_eq!(
            session_shm_name("gc573", "0000:0a:00.0"),
            "/gc573_0a-00-0_v4l2_shm"
        );
        assert_eq!(
            audio_tap_name("gc573", "0000:0a:00.0"),
            "everlive_gc573_0a-00-0"
        );
        assert_eq!(
            take_filename_for("gc573", "0000:0a:00.0", 0, 1, "20261230_120000", 60, "mkv"),
            "EverLive_20261230_120000_GC573_0a-00-0_60fps.mkv"
        );
        assert_eq!(
            take_filename_for("gc570d", "0000:0b:00.0", 1, 2, "20261230_120000", 60, "mp4"),
            "EverLive_20261230_120000_GC570D_0b-00-0_HDMI2_60fps.mp4"
        );
    }

    #[test]
    fn computes_responsive_tile_grid() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0));
        let g2 = tile_grid_layout(2, area, 10.0);
        assert_eq!(g2.len(), 2);
        assert!((g2[0].width() - 495.0).abs() < 0.1);
        assert!((g2[0].height() - 600.0).abs() < 0.1);

        let g4 = tile_grid_layout(4, area, 10.0);
        assert_eq!(g4.len(), 4);
        assert!((g4[3].min.x - 505.0).abs() < 0.1);
        assert!((g4[3].min.y - 305.0).abs() < 0.1);
    }
}
