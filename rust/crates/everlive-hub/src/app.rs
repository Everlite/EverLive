// SPDX-License-Identifier: GPL-2.0-only
//! Hub application shell (Phase 4): a 1:1 layout port of the Python/
//! PySide6 Hub (`tools/everlive/everlive_viewer.py` + `viewer_ui_stage.py`
//! + `viewer_ui_panels.py`) onto eframe/egui:
//!
//! ```text
//! ┌─ headerBar (64px): logo • card breadcrumb • action group • mode ─┐
//! ├─ content (14,10 margins) ────────────────────────────────────────┤
//! │ ┌─ center stage column ────────────┐ ┌─ right dock (424px) ────┐ │
//! │ │ onboarding banner (conditional)  │ │ inspector tabbar        │ │
//! │ │ error panel (conditional)       │ │ Video/Capture/Integ./Sys│ │
//! │ │ videoStageFrame (hero / embed)   │ │ scroll page             │ │
//! │ │ telemetryDeck (140px, Advanced)  │ │ edidCard (pinned)       │ │
//! │ └───────────────────────────────────┘ └─────────────────────────┘ │
//! ├─ bottomBar (56px): mute • volume • chips • popout • fullscreen ──┤
//! └───────────────────────────────────────────────────────────────────┘
//! ```
//!
//! All engine/IPC/recorder logic is unchanged from the earlier slices;
//! this file replaces the debug-panel layout with the real Hub shell.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Direction, Layout, Rect, RichText, Sense, Stroke, Vec2};

use crate::cards::{self, HubCard};
use crate::engine::{self, EngineProc, LaunchOptions};
use crate::settings::Settings;
use crate::telemetry::{self, SharedTelemetry, Telemetry};
use crate::theme::colors;
use crate::widgets::{self, ButtonRole};
use crate::x11_stage::StageWindow;

/// One row of the Integrations status card.
struct IntegrationRow {
    name: &'static str,
    detail: String,
    tone: &'static str,
}

enum ServiceResult {
    Status(crate::service::ServiceStatus, crate::service::ServiceConfig),
    Action {
        ok: bool,
        message: String,
        status: crate::service::ServiceStatus,
    },
    Logs(Result<String, String>),
    TakeoverStopped {
        ok: bool,
        message: String,
        status: crate::service::ServiceStatus,
        headless: bool,
    },
}

pub struct HubApp {
    cards: Vec<HubCard>,
    selected: usize,
    settings: Settings,
    engine: Option<EngineProc>,
    engine_error: Option<String>,
    telemetry: SharedTelemetry,
    poller_stop: Arc<AtomicBool>,
    poller: Option<std::thread::JoinHandle<()>>,
    status_message: String,
    show_settings: bool,
    // Embedded stage (X11 child window reparented into the Hub).
    hub_xid: u64,
    stage: Option<StageWindow>,
    stage_xid: u64,
    stage_rect: Rect,
    last_sent_geometry: (i32, i32, u32, u32),
    // DPI scale of the current frame, captured in update() so button
    // handlers (which lack the ctx) can compute X11 geometry.
    ppp: f32,
    // Recorder + dialogs.
    recorder: Option<crate::recorder::Recorder>,
    show_diagnostics: bool,
    show_about: bool,
    // Shell state (Python Hub parity).
    inspector_tab: usize,
    show_shortcuts: bool,
    show_doctor: bool,
    doctor_rx: Option<std::sync::mpsc::Receiver<String>>,
    doctor_running: bool,
    doctor_output: String,
    volume: f32,
    launch_headless: bool,
    fps_history: VecDeque<f32>,
    frame_nr: u64,
    integrations: Vec<IntegrationRow>,
    service_status: crate::service::ServiceStatus,
    service_cfg: crate::service::ServiceConfig,
    service_busy: bool,
    service_action_label: String,
    service_rx: Option<std::sync::mpsc::Receiver<ServiceResult>>,
    show_service_logs: bool,
    service_logs_text: String,
    service_logs_loading: bool,
    service_was_active_before_takeover: bool,
    autostart_done: bool,
    /// Control socket the hub-launched engine was started with
    /// (--ipc-socket). Authoritative while `engine` is Some; when no
    /// hub-launched engine runs, control_socket() falls back to whatever
    /// socket file actually exists (standalone engine attach).
    active_socket: Option<String>,
    /// Cinema fullscreen: all Hub chrome hidden, stage fills the screen.
    cinema: bool,
    /// Read offset into streamer.log for [HUB] action parsing.
    streamer_log_offset: u64,
    /// Last [HUB] action poll (100 ms timer like the Python Hub).
    last_hub_action_poll: std::time::Instant,
    /// Debounce for cinema fullscreen toggles (the embedded streamer both
    /// prints [HUB] TOGGLE_FULLSCREEN and forwards a synthetic key event).
    last_fs_toggle: std::time::Instant,
    /// True while one of the Hub's text edits has keyboard focus (set during
    /// panel drawing; hotkey gates read the previous frame's value).
    text_input_focused: bool,
    last_osd_cards_key: Option<String>,
    last_osd_mode: Option<String>,
    last_stage_resize: std::time::Instant,
    last_volume_edit: std::time::Instant,
    logo: Option<egui::TextureHandle>,
    ctrl_led_mode: i64,
    bind_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    bind_running: bool,
    setup_system_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    setup_system_running: bool,
    setup_system_error: Option<String>,
    browse_dir_rx: Option<std::sync::mpsc::Receiver<Result<Option<String>, String>>>,
    last_telem_input: Option<i64>,
    last_status_message: String,
    status_message_at: std::time::Instant,
    tray: Option<crate::tray::TrayHandle>,
    tray_rx: std::sync::mpsc::Receiver<crate::tray::TrayCommand>,
    window_visible: bool,
    quitting: bool,
    perm_failure: Option<crate::onboarding::PermissionFailure>,
    // App shortcut manager modal.
    show_shortcuts_mgr: bool,
    shortcut_apps: Vec<crate::integrations::CameraApp>,
    shortcut_apps_rx: Option<std::sync::mpsc::Receiver<Vec<crate::integrations::CameraApp>>>,
    // PiP / webcam overlay state.
    pip_enabled: bool,
    pip_corner: String,
    pip_size_pct: i64,
    pip_devices: Vec<crate::cam::WebcamDevice>,
    pip_device_idx: usize,
    pip_controls: Vec<crate::cam::CamControl>,
    cam_bridge: Option<crate::cam::CamBridge>,
    // GC553G2 USB/AT control state (off-thread).
    gc553g2_status: Option<everlive_uvc::gc553g2::Gc553g2Status>,
    gc553g2_hdcp: bool,
    gc553g2_hdr_to_sdr: bool,
    gc553g2_rx:
        Option<std::sync::mpsc::Receiver<Result<String, everlive_uvc::gc553g2::Gc553g2Status>>>,
    // Multi-card / Multiview mode (--all / --multi).
    multiview: bool,
    multi_mgr: Option<crate::multi::MultiSessionManager>,
}

/// Map an engine-reported FrameGen multiplier (`[HUB] FG_MULT <n>`) to the
/// settings key, mirroring the Python Hub's mult_to_key map
/// ({"0": "off", "2": "2x", "3": "3x", "4": "4x"}).
fn fg_mode_for_mult(n: i64) -> Option<&'static str> {
    match n {
        0 => Some("off"),
        2 => Some("2x"),
        3 => Some("3x"),
        4 => Some("4x"),
        _ => None,
    }
}

impl HubApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: crate::cli::LaunchArgs) -> Self {
        crate::theme::load_fonts(&cc.egui_ctx);
        crate::theme::apply_theme(&cc.egui_ctx);
        let logo = Some(crate::theme::logo_image(&cc.egui_ctx));
        let cards = cards::detect_capture_cards(None, None);
        let telemetry = telemetry::shared();
        let mut settings = crate::settings::load();
        if args.popout {
            settings.popout_window = true;
        }
        let env_pci = std::env::var("EVERLIVE_CARD_PCI").ok();
        let env_card = std::env::var("EVERLIVE_CARD").ok();
        let selected = args
            .pci
            .as_deref()
            .filter(|s| !s.is_empty())
            .and_then(|pci| cards.iter().position(|c| c.pci_bdf == pci))
            .or_else(|| {
                args.card
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(|tok| {
                        cards
                            .iter()
                            .position(|c| c.pci_bdf == tok || c.model_slug == tok)
                    })
            })
            .or_else(|| {
                env_pci
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(|pci| cards.iter().position(|c| c.pci_bdf == pci))
            })
            .or_else(|| {
                env_card
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(|tok| {
                        cards
                            .iter()
                            .position(|c| c.pci_bdf == tok || c.model_slug == tok)
                    })
            })
            .or_else(|| {
                if settings.card_pci.is_empty() {
                    None
                } else {
                    cards.iter().position(|c| c.pci_bdf == settings.card_pci)
                }
            })
            .unwrap_or(0);
        let initial_vol = (settings.volume * 100.0).clamp(0.0, 150.0) as f32;
        let service_cfg = crate::service::read_config();
        let (tray_tx, tray_rx) = std::sync::mpsc::channel();
        let window_visible = !args.tray;
        let tray = crate::tray::TrayHandle::spawn(
            tray_tx,
            crate::tray::TrayState {
                visible: window_visible,
                capturing: false,
                recording: false,
            },
        );
        let perm_failure = crate::onboarding::run_doctor_classifier();
        let mut app = HubApp {
            cards,
            selected,
            ctrl_led_mode: settings.led_mode,
            ppp: 1.0,
            recorder: None,
            show_diagnostics: false,
            show_about: false,
            settings,
            engine: None,
            engine_error: None,
            telemetry,
            poller_stop: Arc::new(AtomicBool::new(false)),
            poller: None,
            status_message: String::new(),
            show_settings: false,
            hub_xid: 0,
            stage: None,
            stage_xid: 0,
            stage_rect: Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 360.0)),
            last_sent_geometry: (0, 0, 0, 0),
            inspector_tab: 0,
            show_shortcuts: false,
            show_doctor: false,
            doctor_rx: None,
            doctor_running: false,
            doctor_output: String::new(),
            volume: initial_vol,
            launch_headless: args.headless,
            fps_history: VecDeque::new(),
            frame_nr: 0,
            integrations: Vec::new(),
            service_status: crate::service::ServiceStatus::default(),
            service_cfg,
            service_busy: false,
            service_action_label: String::new(),
            service_rx: None,
            show_service_logs: false,
            service_logs_text: String::new(),
            service_logs_loading: false,
            service_was_active_before_takeover: false,
            autostart_done: false,
            active_socket: None,
            cinema: args.fullscreen,
            streamer_log_offset: 0,
            last_hub_action_poll: std::time::Instant::now(),
            last_fs_toggle: std::time::Instant::now() - Duration::from_secs(1),
            text_input_focused: false,
            last_osd_cards_key: None,
            last_osd_mode: None,
            last_stage_resize: std::time::Instant::now() - Duration::from_secs(1),
            last_volume_edit: std::time::Instant::now() - Duration::from_secs(1),
            logo,
            bind_rx: None,
            bind_running: false,
            setup_system_rx: None,
            setup_system_running: false,
            setup_system_error: None,
            browse_dir_rx: None,
            last_telem_input: None,
            last_status_message: String::new(),
            status_message_at: std::time::Instant::now() - Duration::from_secs(10),
            tray,
            tray_rx,
            window_visible,
            quitting: false,
            perm_failure,
            show_shortcuts_mgr: false,
            shortcut_apps: Vec::new(),
            shortcut_apps_rx: None,
            pip_enabled: false,
            pip_corner: "br".to_string(),
            pip_size_pct: 25,
            pip_devices: crate::cam::enumerate_webcams(),
            pip_device_idx: 0,
            pip_controls: Vec::new(),
            cam_bridge: None,
            gc553g2_status: None,
            gc553g2_hdcp: false,
            gc553g2_hdr_to_sdr: false,
            gc553g2_rx: None,
            multiview: args.multi,
            multi_mgr: None,
        };
        app.refresh_vfio_binding();
        app.start_poller();
        app.refresh_integrations();
        app.refresh_service_status();
        app
    }

    fn selected_card(&self) -> Option<&HubCard> {
        self.cards.get(self.selected)
    }

    fn refresh_vfio_binding(&mut self) {
        for c in &mut self.cards {
            c.refresh_vfio_bound();
        }
    }

    /// Socket path used for IPC mutations against the selected card.
    ///
    /// Resolution order:
    /// 1. The socket a hub-launched engine was started with
    ///    (`--ipc-socket`) — authoritative while it runs.
    /// 2. The per-card socket when its file exists.
    /// 3. The default `everlive.sock` when its file exists (attaching to
    ///    a standalone engine started without `--ipc-socket`).
    /// 4. The per-card path as the named default when nothing exists yet.
    fn control_socket(&self) -> Option<String> {
        if self.engine.is_some() {
            if let Some(sock) = &self.active_socket {
                return Some(sock.clone());
            }
        }
        let card_sock = self.selected_card().and_then(|c| c.socket_path.clone());
        let default_sock = crate::ipc::socket_path();
        if let Some(card) = &card_sock {
            if std::path::Path::new(card).exists() {
                return Some(card.clone());
            }
        }
        if let Some(default) = &default_sock {
            if std::path::Path::new(default).exists() {
                return Some(default.clone());
            }
        }
        card_sock.or(default_sock)
    }

    /// Alternate socket to retry on when the primary control socket
    /// fails (stale socket file vs. a standalone engine on the default
    /// path). Empty when there is nothing else to try.
    fn alternate_socket(&self) -> Option<String> {
        let primary = self.control_socket()?;
        let card_sock = self.selected_card().and_then(|c| c.socket_path.clone());
        let default_sock = crate::ipc::socket_path();
        [card_sock, default_sock]
            .into_iter()
            .flatten()
            .find(|cand| cand != &primary && std::path::Path::new(cand).exists())
    }

    /// Send one IPC mutation to the running engine. Retries once on the
    /// alternate socket when the primary fails (stale per-card socket
    /// file while a standalone engine listens on everlive.sock, or the
    /// reverse).
    fn send_command(&mut self, method: &str, params: Option<String>) -> bool {
        let socket = self.control_socket();
        let params_ref = params.as_deref();
        let ok = crate::ipc::call(
            method,
            params_ref,
            socket.as_deref(),
            Duration::from_millis(500),
        )
        .is_some();
        if ok {
            return true;
        }
        if let Some(alt) = self.alternate_socket() {
            if crate::ipc::call(method, params_ref, Some(&alt), Duration::from_millis(500))
                .is_some()
            {
                return true;
            }
        }
        self.status_message = format!("IPC {} failed (is the engine running?)", method);
        false
    }

    /// Push the FULL FrameGen state in one `framegen.set`, mirroring the
    /// Python Hub's `_apply_framegen` (viewer_card_ui.py). The complete
    /// payload matters: a lone `{"dedup": ...}` would enable FrameGen
    /// while the mode is off (the engine applies any non-off mode field).
    fn send_framegen_state(&mut self) {
        let dedup = self.settings.fg_dedup;
        let wire_mode = if self.settings.framegen_mode == "off" {
            "off"
        } else if dedup {
            "30to60"
        } else {
            "60to120"
        };
        let backend = if self.settings.fg_backend == "native" {
            "native"
        } else {
            "lsfg"
        };
        let mult = match self.settings.framegen_mode.as_str() {
            "2x" => 2,
            "3x" => 3,
            "4x" => 4,
            _ => self.settings.fg_multiplier.clamp(2, 4),
        };
        let flow = self.settings.fg_flow_scale.clamp(0.5, 1.0);
        let params = format!(
            "{{\"mode\":\"{wire_mode}\",\"multiplier\":{mult},\"dedup\":{dedup},\"flow_scale\":{flow},\"perf_mode\":{},\"low_latency\":{},\"backend\":\"{backend}\"}}",
            self.settings.fg_perf_mode, self.settings.fg_low_latency
        );
        self.send_command("framegen.set", Some(params));
        self.write_native_fg_live_cfg();
    }

    /// Mirror the Python Hub's `_write_native_fg_live_cfg`: the native
    /// FrameGen Vulkan layer reads the HUD protection preset from this
    /// file at runtime (atomic tmp+rename like the Python original).
    fn write_native_fg_live_cfg(&self) {
        let hud = match self.settings.fg_hud_preset.as_str() {
            "crosshair" => 1,
            "subtitles" => 2,
            "corners" => 3,
            "all" => 4,
            _ => 0,
        };
        let dir = crate::settings::config_dir();
        let tmp = dir.join("native_fg_live.cfg.tmp");
        let path = dir.join("native_fg_live.cfg");
        if std::fs::write(&tmp, format!("hud={hud}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    /// Toggle cinema fullscreen with a 250 ms debounce. The embedded
    /// streamer both prints `[HUB] TOGGLE_FULLSCREEN` to its stdout and
    /// forwards a synthetic X key event to this window; without the guard
    /// one key press could toggle twice (net: nothing visible).
    fn toggle_cinema_fullscreen(&mut self, ctx: &egui::Context) {
        let now = std::time::Instant::now();
        if now.duration_since(self.last_fs_toggle) < Duration::from_millis(250) {
            return;
        }
        self.last_fs_toggle = now;
        let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let next_full = !full;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(next_full));
        self.cinema = next_full;
        let running = self.engine.is_some();
        self.sync_osd_mode(running, next_full);
    }

    /// Tail `streamer.log` for `[HUB] ...` action lines the engine prints
    /// on its stdout. This is the Python Hub's mechanism
    /// (viewer_engine.py `_parse_streamer_line`, 100 ms poll) for hotkeys
    /// pressed while the embedded SDL child window holds X keyboard focus:
    /// winit drops key events while this window is not the focused one, so
    /// the engine's stdout messages are the reliable path.
    fn poll_streamer_hub_actions(&mut self, ctx: &egui::Context) {
        use std::io::{Read, Seek, SeekFrom};
        let path = crate::settings::config_dir().join("streamer.log");
        let mut f = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(_) => return,
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if self.streamer_log_offset > len {
            // Log was truncated by a fresh launch — start over.
            self.streamer_log_offset = 0;
        }
        if f.seek(SeekFrom::Start(self.streamer_log_offset)).is_err() {
            return;
        }
        let mut raw = Vec::new();
        if f.read_to_end(&mut raw).is_err() {
            return;
        }
        self.streamer_log_offset = len;
        let text = String::from_utf8_lossy(&raw);
        for line in text.lines() {
            self.dispatch_hub_action(line, ctx);
        }
    }

    /// One parsed `[HUB]` line, mirroring the Python Hub's action set.
    fn dispatch_hub_action(&mut self, line: &str, ctx: &egui::Context) {
        if line.contains("[HUB] TOGGLE_FULLSCREEN") {
            self.toggle_cinema_fullscreen(ctx);
        } else if line.contains("[HUB] EXIT_FULLSCREEN") {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            self.cinema = false;
            let running = self.engine.is_some();
            self.sync_osd_mode(running, false);
        } else if line.contains("[HUB] TOGGLE_RECORD") {
            self.toggle_recording();
        } else if let Some(rest) = line.split("[HUB] FG_MULT ").nth(1) {
            // The engine already applied the new multiplier itself; the
            // Hub only mirrors it into the UI + settings like the Python
            // Hub (mult_to_key map, no IPC send).
            let Ok(n) = rest.trim().parse::<i64>() else {
                return;
            };
            let Some(mode) = fg_mode_for_mult(n) else {
                return;
            };
            self.settings.framegen_mode = mode.to_string();
            if n >= 2 {
                self.settings.fg_multiplier = n;
            }
            crate::settings::save(&self.settings);
        } else if let Some(rest) = line.split("[HUB] SWITCH_CARD ").nth(1) {
            // OSD card popup requested a different card. Switch the Hub's
            // selection; an auto-relaunch like the Python Hub's full flow
            // is deliberately NOT triggered from a log line (the user
            // relaunches explicitly).
            let id = rest.trim();
            if id.is_empty() {
                return;
            }
            let norm = |s: &str| s.to_ascii_lowercase().replace([':', '.', '-'], "");
            let target = norm(id);
            if let Some(idx) = self.cards.iter().position(|c| {
                norm(&c.pci_bdf) == target
                    || norm(&c.model_slug) == target
                    || c.socket_path.as_deref().map(norm).as_deref() == Some(target.as_str())
            }) {
                if idx != self.selected {
                    self.selected = idx;
                    self.status_message = format!(
                        "OSD requested card switch — selected {} (stop & relaunch to apply)",
                        self.cards[idx].display_name
                    );
                }
            }
        }
    }

    /// Sync OSD mode (`osd.mode.set`: "card" vs "compact") matching Python's
    /// `_sync_osd_mode()`, so embedded QuickNav activates when enabled.
    fn sync_osd_mode(&mut self, connected: bool, cinema_full: bool) {
        if !connected {
            self.last_osd_mode = None;
            return;
        }
        let mode = if self.settings.streamer_mode
            || !self.settings.quicknav_enabled
            || (self.settings.quicknav_fs_only && !cinema_full)
        {
            "compact"
        } else {
            "card"
        };
        if self.last_osd_mode.as_deref() == Some(mode) {
            return;
        }
        let params = format!("{{\"mode\":\"{}\"}}", mode);
        if self.send_command("osd.mode.set", Some(params)) {
            self.last_osd_mode = Some(mode.to_string());
        }
    }

    /// Push the detected card list to the running engine (`osd.cards.set`)
    /// so the QuickNav card pill/popup knows all available cards, mirroring
    /// Python's `_sync_osd_cards()`.
    fn sync_osd_cards(&mut self, connected: bool) {
        if !connected {
            self.last_osd_cards_key = None;
            return;
        }
        let clean = |s: &str| -> String {
            s.chars()
                .map(|c| {
                    if matches!(c, '|' | ';' | '\r' | '\n' | '"' | '\\') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let entries: Vec<String> = self
            .cards
            .iter()
            .filter_map(|c| {
                let cid = if !c.pci_bdf.is_empty() {
                    clean(&c.pci_bdf)
                } else {
                    clean(&c.model_slug)
                };
                if cid.is_empty() {
                    return None;
                }
                let short = clean(&c.model_slug.to_ascii_uppercase());
                let short = if short.is_empty() { cid.clone() } else { short };
                let disp = clean(&c.display_name);
                let disp = if disp.is_empty() { short.clone() } else { disp };
                let bus = if c.is_usb { "usb" } else { "pci" };
                Some(format!("{cid}|{short}|{disp}|{bus}"))
            })
            .collect();
        let spec = entries.join(";");
        let active = self.selected;
        let key = format!("{spec}@{active}");
        if self.last_osd_cards_key.as_deref() == Some(&key) {
            return;
        }
        // `clean` already stripped quotes, backslashes, and control chars.
        let params = format!("{{\"cards\":\"{}\",\"active\":{}}}", spec, active);
        if self.send_command("osd.cards.set", Some(params)) {
            self.last_osd_cards_key = Some(key);
        }
    }

    fn start_poller(&mut self) {
        self.stop_poller();
        self.poller_stop = Arc::new(AtomicBool::new(false));
        let socket = self.control_socket();
        let shared = Arc::clone(&self.telemetry);
        let stop = Arc::clone(&self.poller_stop);
        self.poller = Some(telemetry::spawn_poller(socket, shared, stop, || {}));
    }

    fn stop_poller(&mut self) {
        self.poller_stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.poller.take() {
            let _ = h.join();
        }
    }

    fn rescan(&mut self) {
        let was_running = self.engine.is_some();
        self.cards = cards::detect_capture_cards(None, None);
        if self.selected >= self.cards.len() {
            self.selected = 0;
        }
        if !was_running {
            self.start_poller();
        }
        let engine_up = crate::ipc::probe(Duration::from_millis(250), None).is_some();
        self.status_message = format!(
            "Detected {} capture card(s){}",
            self.cards.len(),
            if engine_up {
                " • engine responding"
            } else {
                ""
            }
        );
        self.refresh_integrations();
    }

    /// Ensure the X11 stage child window exists at the current stage rect
    /// and return its XID. Returns None when embedding is unavailable.
    fn ensure_stage(&mut self, ppp: f32) -> Option<u64> {
        if self.hub_xid == 0 {
            self.status_message = "Embedding unavailable: no X11 window handle yet".to_string();
            return None;
        }
        let (x, y, w, h) = crate::x11_stage::rect_to_x11_geometry_checked(
            self.stage_rect.min.x,
            self.stage_rect.min.y,
            self.stage_rect.width(),
            self.stage_rect.height(),
            ppp,
        )?;
        if self.stage.is_none() {
            match StageWindow::open() {
                Some(s) => self.stage = Some(s),
                None => {
                    self.status_message =
                        "Embedding unavailable: cannot open the X11 display".to_string();
                    return None;
                }
            }
        }
        let stage = self.stage.as_mut().expect("stage opened above");
        let corner_r_px = if self.cinema {
            0
        } else {
            ((crate::theme::RADIUS - 1.0).max(0.0) * ppp.max(1.0)).round() as u32
        };
        if self.stage_xid == 0 {
            match stage.create_child(self.hub_xid, x, y, w, h) {
                Some(xid) => {
                    self.stage_xid = xid;
                    self.last_sent_geometry = (x, y, w, h);
                    stage.sync_shape(w, h, corner_r_px, Vec::new(), false);
                    stage.map();
                    self.last_stage_resize = std::time::Instant::now() - Duration::from_secs(1);
                }
                None => {
                    self.status_message = "Failed to create the X11 stage window".to_string();
                    return None;
                }
            }
        } else {
            stage.move_resize(x, y, w, h);
            stage.sync_shape(w, h, corner_r_px, Vec::new(), false);
            self.last_sent_geometry = (x, y, w, h);
        }
        Some(self.stage_xid)
    }

    fn destroy_stage(&mut self) {
        self.stage_xid = 0;
        self.last_sent_geometry = (0, 0, 0, 0);
        self.stage = None;
    }

    fn any_modal_open(&self) -> bool {
        self.show_shortcuts
            || self.show_shortcuts_mgr
            || self.show_diagnostics
            || self.show_doctor
            || self.show_service_logs
            || self.show_settings
            || self.show_about
    }

    fn close_top_modal(&mut self) -> bool {
        if self.show_doctor {
            self.show_doctor = false;
            true
        } else if self.show_shortcuts_mgr {
            self.show_shortcuts_mgr = false;
            true
        } else if self.show_service_logs {
            self.show_service_logs = false;
            true
        } else if self.show_shortcuts {
            self.show_shortcuts = false;
            true
        } else if self.show_diagnostics {
            self.show_diagnostics = false;
            true
        } else if self.show_settings {
            self.show_settings = false;
            crate::settings::save(&self.settings);
            true
        } else if self.show_about {
            self.show_about = false;
            true
        } else {
            false
        }
    }

    /// Per-frame geometry and XShape sync: keep the X11 stage child matching
    /// the egui stage rect (with rounded container corners and cutouts for
    /// any active popups or modals) while an embedded engine runs.
    fn sync_stage_geometry(&mut self, ctx: &egui::Context, ppp: f32) {
        if self.stage_xid == 0 || self.engine.is_none() {
            return;
        }
        let occluders = widgets::take_stage_occluders(ctx);
        let passthrough_input = self.any_modal_open() || !occluders.is_empty();
        let corner_r_px = if self.cinema {
            0
        } else {
            ((crate::theme::RADIUS - 1.0).max(0.0) * ppp.max(1.0)).round() as u32
        };
        let cutouts: Vec<(i32, i32, u32, u32, u32)> = occluders
            .iter()
            .filter_map(|(occ_rect, occ_r)| {
                crate::x11_stage::occluder_to_local_cutout(
                    self.stage_rect.min.x,
                    self.stage_rect.min.y,
                    self.stage_rect.width(),
                    self.stage_rect.height(),
                    occ_rect.min.x,
                    occ_rect.min.y,
                    occ_rect.width(),
                    occ_rect.height(),
                    *occ_r,
                    ppp,
                )
            })
            .collect();

        let geo = crate::x11_stage::rect_to_x11_geometry(
            self.stage_rect.min.x,
            self.stage_rect.min.y,
            self.stage_rect.width(),
            self.stage_rect.height(),
            ppp,
        );
        if geo != self.last_sent_geometry {
            let size_changed =
                geo.2 != self.last_sent_geometry.2 || geo.3 != self.last_sent_geometry.3;
            if !size_changed || self.last_stage_resize.elapsed() >= Duration::from_millis(150) {
                if let Some(stage) = &self.stage {
                    stage.move_resize(geo.0, geo.1, geo.2, geo.3);
                }
                self.last_sent_geometry = geo;
                if size_changed {
                    self.last_stage_resize = std::time::Instant::now();
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }
        let active_w = self.last_sent_geometry.2.max(1);
        let active_h = self.last_sent_geometry.3.max(1);
        if let Some(stage) = &mut self.stage {
            stage.sync_shape(active_w, active_h, corner_r_px, cutouts, passthrough_input);
        }
    }

    /// Launch the streamer for the selected card. `headless` selects the
    /// Studio / headless (OBS) mode like the Python `toggle_studio`.
    /// If `everlive.service` is active on a PCIe card, stop it first off-thread
    /// so VFIO/hardware is released cleanly before launching the embedded engine.
    fn launch_selected(&mut self, headless: bool) {
        self.engine_error = None;
        let Some(card) = self.selected_card().cloned() else {
            self.engine_error = Some("No capture card selected".to_string());
            return;
        };
        if self.engine.is_some() {
            self.engine_error = Some("An engine is already running".to_string());
            return;
        }
        if !card.is_usb && self.service_status.active {
            if self.service_busy {
                return;
            }
            self.service_was_active_before_takeover = true;
            self.service_busy = true;
            self.service_action_label = "Stopping…".to_string();
            self.status_message =
                "Stopping everlive.service to take over capture in the Hub…".to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            self.service_rx = Some(rx);
            std::thread::spawn(move || {
                let res = crate::service::stop();
                let status = crate::service::status();
                let (ok, message) = match res {
                    Ok(m) => (true, m),
                    Err(e) => (false, e),
                };
                let _ = tx.send(ServiceResult::TakeoverStopped {
                    ok,
                    message,
                    status,
                    headless,
                });
            });
            return;
        }
        self.launch_selected_now(headless);
    }

    fn launch_selected_now(&mut self, headless: bool) {
        let ppp = self.ppp;
        self.engine_error = None;
        let Some(card) = self.selected_card().cloned() else {
            self.engine_error = Some("No capture card selected".to_string());
            return;
        };
        if self.engine.is_some() {
            self.engine_error = Some("An engine is already running".to_string());
            return;
        }
        let embed = !self.settings.popout_window && !headless;
        let mut opts = LaunchOptions::from_settings(&self.settings);
        // Bind the engine to the same per-card socket the Hub polls, so
        // telemetry and live controls reach it (multi-card isolation).
        // Empty/None means: no flag, engine uses everlive.sock and the
        // Hub's socket fallback attaches to it.
        opts.ipc_socket = card.socket_path.clone().filter(|s| !s.is_empty());
        opts.headless = headless;
        opts.fullscreen = self.settings.fullscreen;
        opts.vsync = self.settings.vsync;
        opts.streamer_mode = self.settings.streamer_mode;
        if card.supports_dual_input() {
            opts.port = Some(if self.settings.duo_input == 1 { 2 } else { 1 });
        }
        if card.uses_edid_policy() {
            opts.edid_override = Some(if self.settings.duo_edid_bridge {
                "default".to_string()
            } else {
                "copy".to_string()
            });
        }
        if embed {
            match self.ensure_stage(ppp) {
                Some(xid) => opts.parent_winid = xid,
                None => {
                    self.status_message
                        .push_str(" • launching standalone instead");
                }
            }
        } else {
            self.destroy_stage();
        }
        match engine::launch(&card.model_slug, &card.pci_bdf, &opts, &self.settings) {
            Ok(proc) => {
                self.active_socket = opts.ipc_socket.clone();
                // streamer.log is truncated on every launch — restart the
                // [HUB] action tail from the beginning.
                self.streamer_log_offset = 0;
                self.status_message = format!(
                    "Launched {} (pid {}){} — {}",
                    card.display_name,
                    proc.id(),
                    if opts.parent_winid != 0 {
                        format!(" embedded into stage 0x{:x}", opts.parent_winid)
                    } else {
                        String::new()
                    },
                    proc.cmd_display
                );
                self.launch_headless = headless;
                self.engine = Some(proc);
                self.start_poller();
            }
            Err(e) => {
                self.engine_error = Some(e);
                self.destroy_stage();
            }
        }
    }

    fn stop_engine(&mut self) {
        if let Some(mut rec) = self.recorder.take() {
            rec.stop();
        }
        if let Some(mut proc) = self.engine.take() {
            proc.stop();
        }
        self.status_message.clear();
        self.fps_history.clear();
        {
            let mut guard = self.telemetry.lock().unwrap_or_else(|e| e.into_inner());
            guard.reset_capture_state();
        }
        self.active_socket = None;
        self.destroy_stage();
        self.start_poller();
    }

    /// Bind the selected PCIe card to vfio-pci (header "Bind" button and
    /// checklist step 2). Runs the helper via `pkexec` on a background thread
    /// and reports completion or stderr errors back to the UI thread.
    fn bind_selected_card(&mut self) {
        if self.bind_running {
            return;
        }
        let Some(card) = self.selected_card().cloned() else {
            self.status_message = "No capture card selected".to_string();
            return;
        };
        if card.is_usb {
            self.status_message = "USB cards do not need VFIO binding".to_string();
            return;
        }
        let Some(helper) = crate::onboarding::resolve_vfio_bind_helper_path() else {
            self.status_message =
                "everlive-vfio-bind helper not found — run sudo make install or launch from the repo root"
                    .to_string();
            return;
        };
        let info = crate::onboarding::CardInfo {
            model: card.model_slug.clone(),
            name: card.display_name.clone(),
            pci: card.pci_bdf.clone(),
            driver: if card.is_vfio_bound {
                "vfio-pci".to_string()
            } else {
                String::new()
            },
        };
        let mut cmd = crate::onboarding::bind_command_for_card(&info);
        if cmd.is_empty() {
            self.status_message = "No bind command available for this card".to_string();
            return;
        }
        cmd[0] = helper;
        let have_pkexec = crate::recorder::which("pkexec").is_some();
        if !have_pkexec {
            self.status_message = format!(
                "pkexec not found — run '{}' in a terminal, then Re-Detect",
                cmd.join(" ")
            );
            return;
        }

        let (tx, rx) = std::sync::mpsc::channel();
        self.bind_rx = Some(rx);
        self.bind_running = true;
        let card_name = card.display_name.clone();
        self.status_message = format!(
            "Binding {} to vfio-pci… (authenticate in the dialog)",
            card_name
        );

        std::thread::spawn(move || {
            let out = std::process::Command::new("pkexec")
                .args(&cmd)
                .stdin(std::process::Stdio::null())
                .output();
            let result = match out {
                Ok(o) if o.status.success() => Ok(card_name),
                Ok(o) => {
                    let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    Err(if msg.is_empty() {
                        format!("pkexec failed (exit {:?})", o.status.code())
                    } else {
                        msg
                    })
                }
                Err(e) => Err(format!("failed to invoke pkexec: {e}")),
            };
            let _ = tx.send(result);
        });
    }

    fn selected_driver_setup_need(&self) -> crate::onboarding::DriverSetupKind {
        let Some(card) = self.selected_card() else {
            return crate::onboarding::DriverSetupKind::None;
        };
        let info = crate::onboarding::CardInfo {
            model: card.model_slug.clone(),
            name: card.display_name.clone(),
            pci: card.pci_bdf.clone(),
            driver: if card.is_vfio_bound {
                "vfio-pci".to_string()
            } else {
                String::new()
            },
        };
        crate::onboarding::detect_driver_setup_need(&info, None, None, None)
    }

    /// Run `pkexec everlive-ctl setup-system` for the selected card off-thread.
    /// When running from an AppImage FUSE mount, stages the needed binaries to
    /// `/tmp/everlive-setup-<pid>` first so root can read them.
    fn run_driver_setup(&mut self) {
        if self.setup_system_running {
            return;
        }
        let Some(card) = self.selected_card().cloned() else {
            self.setup_system_error = Some("No capture card selected".to_string());
            return;
        };
        let Some(ctl_str) = find_ctl_bin() else {
            self.setup_system_error =
                Some("everlive-ctl not found next to the Hub binary or in PATH".to_string());
            return;
        };
        if crate::recorder::which("pkexec").is_none() {
            self.setup_system_error = Some(
                "pkexec not found — install polkit or run everlive-ctl setup-system as root"
                    .to_string(),
            );
            return;
        }

        let ctl_path = std::path::PathBuf::from(&ctl_str);
        let exe_path = std::env::current_exe().unwrap_or_else(|_| ctl_path.clone());
        let in_appimage = crate::onboarding::is_running_in_appimage(
            &exe_path,
            std::env::var("APPIMAGE").ok().as_deref(),
            std::env::var("APPDIR").ok().as_deref(),
        );
        let src_dir = ctl_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::path::PathBuf::from("/usr/local/bin"));
        let pci_bdf = if card.is_usb || card.pci_bdf.is_empty() {
            None
        } else {
            Some(card.pci_bdf.clone())
        };

        self.setup_system_running = true;
        self.setup_system_error = None;
        self.status_message = format!("Installing driver support for {}…", card.display_name);
        let (tx, rx) = std::sync::mpsc::channel();
        self.setup_system_rx = Some(rx);
        let card_slug = card.model_slug.clone();
        let card_name = card.display_name.clone();

        std::thread::spawn(move || {
            let mut staged_temp: Option<std::path::PathBuf> = None;
            let (run_ctl, run_src) = if in_appimage {
                match crate::onboarding::stage_appimage_setup_dir(
                    &src_dir,
                    &card_slug,
                    &std::env::temp_dir(),
                ) {
                    Ok(dir) => {
                        let c = dir.join("everlive-ctl");
                        staged_temp = Some(dir.clone());
                        (c, dir)
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("Failed to stage setup binaries: {e}")));
                        return;
                    }
                }
            } else {
                (ctl_path, src_dir)
            };

            let cmd_args = crate::onboarding::build_setup_system_args(
                &run_ctl,
                &card_slug,
                pci_bdf.as_deref(),
                &run_src,
            );
            let out = std::process::Command::new("pkexec")
                .args(&cmd_args)
                .stdin(std::process::Stdio::null())
                .output();

            if let Some(ref dir) = staged_temp {
                let _ = std::fs::remove_dir_all(dir);
            }

            let res = match out {
                Ok(o) if o.status.success() => Ok(card_name),
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    let out_s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    let detail = if !err.is_empty() {
                        err
                    } else if !out_s.is_empty() {
                        out_s
                    } else {
                        format!("pkexec exited with {:?}", o.status.code())
                    };
                    Err(detail)
                }
                Err(e) => Err(format!("Failed to invoke pkexec: {e}")),
            };
            let _ = tx.send(res);
        });
    }

    /// Resolve the PulseAudio/PipeWire source for recording.
    fn resolve_audio_source(&self) -> Option<String> {
        let mode = self.settings.rec_audio.trim().to_ascii_lowercase();
        match mode.as_str() {
            "mute" => None,
            "desktop" => {
                let out = std::process::Command::new("pactl")
                    .arg("get-default-sink")
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output()
                    .ok()?;
                let sink = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if sink.is_empty() || sink.starts_with('@') {
                    None
                } else {
                    Some(format!("{}.monitor", sink))
                }
            }
            _ => {
                let card = self.selected_card()?;
                let res = everlive_core::card::card_resources_for(&card.model_slug)?;
                let tap = if res.audio_tap.is_empty() {
                    "everlive-capture-audio"
                } else {
                    res.audio_tap
                };
                Some(format!("{}.monitor", tap))
            }
        }
    }

    /// Start or stop a recording (unchanged from slice 3).
    fn toggle_recording(&mut self) {
        if self.multiview {
            if let Some(mgr) = &mut self.multi_mgr {
                if mgr.is_recording() {
                    mgr.stop_all_recordings();
                    self.status_message = "Stopped multi-card recording".to_string();
                } else {
                    let n = mgr.start_all_recordings(&self.settings);
                    self.status_message = format!("Recording {n} card(s)");
                }
                return;
            }
        }
        if let Some(rec) = &mut self.recorder {
            if rec.is_recording() {
                let (ok, msg) = rec.stop();
                self.status_message = msg;
                self.recorder = None;
                self.send_command("record.state", Some("{\"active\":false}".to_string()));
                let _ = ok;
                return;
            }
        }
        let Some(card) = self.selected_card().cloned() else {
            self.status_message = "No capture card selected".to_string();
            return;
        };
        let t = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !t.ok {
            self.status_message = "Start the engine before recording".to_string();
            return;
        }
        let media = crate::cardmedia::card_media(&card.model_slug);
        let (width, height, source_fps) = if t.signal_locked && t.width > 0 && t.height > 0 {
            (
                t.width,
                t.height,
                if t.rate_hz > 0.0 { t.rate_hz } else { 60.0 },
            )
        } else {
            (1920, 1080, 60.0)
        };
        let fg_mode = if t.fg_mode.is_empty() {
            self.settings.framegen_mode.clone()
        } else {
            t.fg_mode.clone()
        };
        let fg_mult = if t.fg_multiplier >= 2 {
            t.fg_multiplier
        } else {
            self.settings.fg_multiplier
        };
        let audio_source = self.resolve_audio_source();
        let (v4l2_device, preload_library, shm_name, default_v4l2, preload_nodes, shm_env) =
            match &media {
                Some(m) => (
                    None,
                    if m.preload_library.is_empty() {
                        None
                    } else {
                        Some(m.preload_library.as_str())
                    },
                    if m.shm_name.is_empty() {
                        None
                    } else {
                        Some(m.shm_name.as_str())
                    },
                    m.v4l2_node(),
                    m.preload_node_refs(),
                    crate::cardmedia::card_shm_env(&card.model_slug, &m.shm_name),
                ),
                None => (
                    None,
                    None,
                    None,
                    "/dev/video10",
                    vec!["/dev/video65"],
                    Vec::new(),
                ),
            };
        let v4l2_device = if v4l2_device.is_none()
            && media
                .as_ref()
                .map_or(true, |m| m.preload_library.is_empty())
        {
            if !t.v4l2_path.is_empty() && t.v4l2_configured {
                Some(t.v4l2_path.as_str())
            } else {
                None
            }
        } else {
            v4l2_device
        };
        let mut input = crate::recorder::plan_input_from_hub(
            &self.settings,
            crate::recorder::HubRecordParams {
                model: &card.model_slug,
                width,
                height,
                source_fps,
                framegen_mode: &fg_mode,
                fg_multiplier: fg_mult,
                window_id: if self.settings.rec_source == "window" && self.stage_xid != 0 {
                    Some(self.stage_xid)
                } else {
                    None
                },
                audio_source,
                v4l2_device,
                preload_library,
                shm_name,
                default_v4l2_node: default_v4l2,
                preload_nodes: &preload_nodes,
                shm_env,
            },
        );
        if self.pip_enabled && self.cam_bridge.is_some() {
            input.pip = Some(crate::recorder::PipOverlay {
                corner: self.pip_corner.clone(),
                size_pct: self.pip_size_pct,
                preload_library: crate::engine::resolve_sibling_lib("libeverlive-cam-v4l2.so")
                    .map(|p| p.to_string_lossy().into_owned()),
                ..Default::default()
            });
        }
        let plan = crate::recorder::build_recording_plan(&input);
        let plan_desc = format!(
            "{}x{}@{} {} ({}){}",
            plan.width,
            plan.height,
            plan.fps,
            plan.encoder,
            plan.source,
            if plan.audio_source.is_some() {
                " +audio"
            } else {
                ""
            }
        );
        let plan_desc = if plan.pip.is_some() {
            format!("{} +PiP", plan_desc)
        } else {
            plan_desc
        };
        let log_path = crate::settings::config_dir().join("recorder.log");
        let mut rec = crate::recorder::Recorder::new(log_path);
        let (ok, msg) = rec.start(plan, std::time::Duration::from_millis(400));
        self.status_message = if ok {
            format!("{} — {}", msg, plan_desc)
        } else {
            msg
        };
        if ok {
            self.recorder = Some(rec);
            self.send_command("record.state", Some("{\"active\":true}".to_string()));
        }
    }

    /// Onboarding checklist state from live Hub data.
    fn compute_onboarding_state(&self) -> crate::onboarding::OnboardingState {
        let cards: Vec<crate::onboarding::CardInfo> = self
            .cards
            .iter()
            .map(|c| crate::onboarding::CardInfo {
                model: c.model_slug.clone(),
                name: c.display_name.clone(),
                pci: c.pci_bdf.clone(),
                driver: if c.is_usb {
                    String::new()
                } else if c.is_vfio_bound {
                    "vfio-pci".to_string()
                } else {
                    "unknown".to_string()
                },
            })
            .collect();
        let t = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let card = self.selected_card().cloned();
        let engine_bin_found = card
            .as_ref()
            .map(|c| crate::engine::resolve_engine_bin(&c.model_slug).is_file());
        let searched = card
            .as_ref()
            .map(|c| {
                let bin = crate::theme::engine_bin_name(&c.model_slug);
                crate::onboarding::engine_search_paths(bin, "", None)
            })
            .unwrap_or_default();
        let install_cmd = card
            .as_ref()
            .map(|c| crate::onboarding::install_command_for_model(&c.model_slug))
            .unwrap_or("");
        let input = crate::onboarding::OnboardingInput {
            cards: &cards,
            perm_failure: self.perm_failure.as_ref(),
            engine_binary_found: engine_bin_found,
            engine_running: Some(t.ok),
            engine_searched_paths: &searched,
            engine_install_cmd: install_cmd,
            capture_node_ready: if t.ok {
                Some(t.v4l2_configured || !t.v4l2_path.is_empty())
            } else {
                None
            },
            capture_node_detail: if t.v4l2_path.is_empty() {
                ""
            } else {
                t.v4l2_path.as_str()
            },
            audio_tap_ready: None,
            audio_present: if t.ok && !t.audio_state.is_empty() {
                Some(t.audio_active())
            } else {
                None
            },
            record_test_ok: None,
            record_test_detail: "",
            record_test_fix: "",
            dismissed: self.settings.onboarding_dismissed,
            completed: self.settings.onboarding_completed,
        };
        crate::onboarding::evaluate_onboarding_state(&input)
    }

    /// Integrations status rows (OBS / preload camera / loopback / audio).
    fn refresh_integrations(&mut self) {
        let obs = crate::recorder::which("obs").map_or_else(
            || ("Not found".to_string(), "idle"),
            |p| (format!("Installed: {}", p), "active"),
        );
        let card = self.selected_card();
        let media = card.and_then(|c| crate::cardmedia::card_media(&c.model_slug));
        let preload = match (card, media.as_ref()) {
            (Some(c), _) if c.is_usb => (
                "Native USB UVC — preload not required".to_string(),
                "active",
            ),
            (Some(c), Some(m)) if !m.preload_library.is_empty() => {
                if let Some(found) = crate::cardmedia::find_preload_library(
                    &c.model_slug,
                    &m.preload_library,
                    &m.engine_dir,
                ) {
                    let lib_name = found
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&m.preload_library);
                    let nodes = m.format_preload_nodes();
                    if nodes.is_empty() {
                        (format!("Ready: {}", lib_name), "active")
                    } else {
                        (format!("{} → {}", lib_name, nodes), "active")
                    }
                } else {
                    (
                        format!(
                            "{} not found — run 'make rust' or install",
                            m.preload_library
                        ),
                        "warn",
                    )
                }
            }
            _ => ("Not defined for this card".to_string(), "idle"),
        };
        let loopback = match (card, media.as_ref()) {
            (Some(c), _) if c.is_usb => ("Native UVC node".to_string(), "idle"),
            (_, Some(m)) if self.settings.v4l2_loopback && !m.v4l2_nodes.is_empty() => {
                let present = m
                    .v4l2_nodes
                    .iter()
                    .any(|n| std::path::Path::new(n).exists());
                let nodes = m.format_v4l2_nodes();
                if present {
                    (format!("{} present", nodes), "active")
                } else {
                    (format!("Enabled but {} missing", nodes), "warn")
                }
            }
            _ if self.settings.v4l2_loopback => {
                if std::path::Path::new("/dev/video10").exists() {
                    ("/dev/video10 present".to_string(), "active")
                } else {
                    ("Enabled but /dev/video10 missing".to_string(), "warn")
                }
            }
            _ => ("Disabled (legacy)".to_string(), "idle"),
        };
        let audio = if self.settings.audio_tap {
            ("Virtual track enabled (PipeWire)".to_string(), "active")
        } else {
            ("HDMI audio direct".to_string(), "idle")
        };
        self.integrations = vec![
            IntegrationRow {
                name: "OBS Studio",
                detail: obs.0,
                tone: obs.1,
            },
            IntegrationRow {
                name: "Preload Camera",
                detail: preload.0,
                tone: preload.1,
            },
            IntegrationRow {
                name: "V4L2 Loopback",
                detail: loopback.0,
                tone: loopback.1,
            },
            IntegrationRow {
                name: "Audio Routing",
                detail: audio.0,
                tone: audio.1,
            },
        ];
    }

    fn refresh_service_status(&mut self) {
        if self.service_busy || self.service_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.service_rx = Some(rx);
        std::thread::spawn(move || {
            let st = crate::service::status();
            let cfg = crate::service::read_config();
            let _ = tx.send(ServiceResult::Status(st, cfg));
        });
    }

    fn dispatch_service_action(
        &mut self,
        action_label: &str,
        f: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        if self.service_busy {
            return;
        }
        self.service_busy = true;
        self.service_action_label = action_label.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        self.service_rx = Some(rx);
        std::thread::spawn(move || {
            let res = f();
            let status = crate::service::status();
            let (ok, message) = match res {
                Ok(m) => (true, m),
                Err(e) => (false, e),
            };
            let _ = tx.send(ServiceResult::Action {
                ok,
                message,
                status,
            });
        });
    }

    fn fetch_service_logs(&mut self) {
        if self.service_logs_loading {
            return;
        }
        self.service_logs_loading = true;
        let (tx, rx) = std::sync::mpsc::channel();
        self.service_rx = Some(rx);
        std::thread::spawn(move || {
            let res = crate::service::read_logs(120);
            let _ = tx.send(ServiceResult::Logs(res));
        });
    }

    /// FrameGen readiness badge text (lbl_fg_ready).
    fn fg_ready_text(&self, t: &Telemetry) -> (String, Color32) {
        if t.ok && !t.fg_backend.is_empty() {
            if t.fg_vulkan_active {
                return ("Native Ready".to_string(), colors::MINT);
            }
            if t.fg_layer_found || t.fg_dll_found {
                return ("Ready".to_string(), colors::MINT);
            }
            return ("No Layer".to_string(), colors::WARN);
        }
        match self.settings.fg_backend.as_str() {
            "native" => {
                let exe_dir_lib = std::env::current_exe()
                    .ok()
                    .and_then(|p| {
                        p.parent().map(|d| {
                            d.join("libeverlive-fg-native.so").is_file()
                                || d.join("../lib/libeverlive-fg-native.so").is_file()
                        })
                    })
                    .unwrap_or(false);
                let found = exe_dir_lib
                    || std::path::Path::new("/usr/local/lib/libeverlive-fg-native.so").is_file()
                    || std::path::Path::new("/usr/lib/libeverlive-fg-native.so").is_file()
                    || std::path::Path::new("native/framegen/libeverlive-fg-native.so").is_file()
                    || std::path::Path::new("tools/opengc573-userd/libeverlive-fg-native.so")
                        .is_file();
                if found {
                    ("Native Ready".to_string(), colors::MINT)
                } else {
                    ("Build Native Lib".to_string(), colors::WARN)
                }
            }
            _ => ("Checking…".to_string(), colors::TEXT_MUTED),
        }
    }

    // ------------------------------------------------------------------
    // Header bar (headerBar, 64px)
    // ------------------------------------------------------------------

    fn draw_header(&mut self, ui: &mut egui::Ui) {
        let t = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        ui.add_space((crate::theme::HEADER_HEIGHT - crate::theme::CONTROL_H) / 2.0);
        // Set `interact_size.y = CONTROL_H` *before* entering `ui.horizontal` so
        // early smaller items (26x26 logo, EVERLIVE wordmark, version) center on
        // the exact same 34px vertical midline as the 34px card pill and action group.
        ui.spacing_mut().interact_size.y = crate::theme::CONTROL_H;
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = crate::theme::CONTROL_H;
            ui.spacing_mut().item_spacing.x = 10.0;

            // 1. App icon 26x26.
            if let Some(tex) = &self.logo {
                ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(26.0)));
            }
            // 2/3. Wordmark + version.
            ui.label(crate::theme::logo_title("EVERLIVE"));
            ui.label(crate::theme::logo_version(&format!(
                "v{}",
                env!("CARGO_PKG_VERSION")
            )));
            ui.add_space(12.0);

            // 5. Source group: card breadcrumb + badges + bind.
            let group_frame = egui::Frame::none()
                .fill(colors::SURFACE)
                .stroke(Stroke::NONE)
                .rounding(crate::theme::CONTROL_RADIUS)
                .inner_margin(egui::Margin {
                    left: 8.0,
                    right: 4.0,
                    top: 4.0,
                    bottom: 4.0,
                });
            let group_resp = group_frame.show(ui, |ui| {
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = 26.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if self.cards.is_empty() {
                            ui.label(
                                RichText::new("NO CAPTURE CARD")
                                    .size(12.5)
                                    .family(egui::FontFamily::Name(
                                        crate::theme::FONT_SANS_EXTRABOLD.into(),
                                    ))
                                    .color(colors::DANGER),
                            );
                        } else {
                            self.draw_card_breadcrumb(ui, &t);
                            if self.cards.len() >= 2 || self.multiview {
                                let mv_label = if self.multiview {
                                    "Multiview: ON"
                                } else {
                                    "Multiview"
                                };
                                let mv_role = if self.multiview {
                                    ButtonRole::Primary
                                } else {
                                    ButtonRole::Ghost
                                };
                                if widgets::styled_button(ui, mv_label, mv_role, 24.0).clicked() {
                                    self.multiview = !self.multiview;
                                    if self.multiview {
                                        self.stop_engine();
                                        let mut mgr = crate::multi::MultiSessionManager::from_cards(
                                            &self.cards,
                                        );
                                        mgr.launch_all(
                                            self.hub_xid,
                                            self.stage_rect,
                                            self.ppp,
                                            &self.settings,
                                        );
                                        self.multi_mgr = Some(mgr);
                                    } else if let Some(mut mgr) = self.multi_mgr.take() {
                                        mgr.stop_all();
                                    }
                                }
                            }
                            let card = self.selected_card().cloned();
                            if let Some(c) = &card {
                                if c.supports_dual_input() {
                                    ui.label(RichText::new("/").size(13.0).color(colors::TEXT_DIM));
                                    let mut input_idx =
                                        if self.settings.duo_input == 1 { 1 } else { 0 };
                                    if widgets::segmented_track(
                                        ui,
                                        &["HDMI 1", "HDMI 2"],
                                        &mut input_idx,
                                        26.0,
                                        12.0,
                                    ) {
                                        self.settings.duo_input = input_idx as i64;
                                        crate::settings::save(&self.settings);
                                        let port = (input_idx + 1) as i64;
                                        self.last_telem_input = Some(port);
                                        if t.ok || self.engine.is_some() {
                                            let params = format!("{{\"port\":{}}}", port);
                                            self.send_command("input.set", Some(params));
                                        }
                                    }
                                }
                                if c.is_usb {
                                    // sourceBusBadge "USB".
                                    let f = egui::Frame::none()
                                        .fill(colors::SURFACE_SUNKEN)
                                        .stroke(Stroke::new(1.0_f32, colors::BORDER))
                                        .rounding(4.0)
                                        .inner_margin(egui::Margin::symmetric(6.0, 2.0));
                                    f.show(ui, |ui| {
                                        ui.label(
                                            RichText::new("USB")
                                                .size(10.5)
                                                .family(egui::FontFamily::Name(
                                                    crate::theme::FONT_SANS_SEMIBOLD.into(),
                                                ))
                                                .color(colors::TEXT_MUTED),
                                        );
                                    });
                                }
                                if !c.is_usb && !c.is_vfio_bound {
                                    // sourceBindBtn "Bind".
                                    let label = if self.bind_running {
                                        "Binding…"
                                    } else {
                                        "Bind"
                                    };
                                    ui.add_enabled_ui(!self.bind_running, |ui| {
                                        if widgets::styled_button(
                                            ui,
                                            label,
                                            ButtonRole::Primary,
                                            24.0,
                                        )
                                        .clicked()
                                        {
                                            self.bind_selected_card();
                                        }
                                    });
                                }
                            }
                        }
                    });
                });
            });
            widgets::stroke_framed_rect(
                ui.painter(),
                group_resp.response.rect,
                crate::theme::CONTROL_RADIUS,
                colors::CONTROL_BORDER,
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;

                // 12-14. Help / GitHub / Discord (right edge).
                if widgets::icon_button(
                    ui,
                    "help",
                    crate::theme::CONTROL_H,
                    18.0,
                    "Help and keyboard shortcuts",
                    colors::TEXT_DIM,
                )
                .clicked()
                {
                    self.show_shortcuts = true;
                }
                if widgets::icon_button(
                    ui,
                    "github",
                    crate::theme::CONTROL_H,
                    18.0,
                    "EverLive on GitHub",
                    colors::TEXT_DIM,
                )
                .clicked()
                {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(
                        "https://github.com/everlite/everlive",
                    ));
                }
                if widgets::icon_button(
                    ui,
                    "discord",
                    crate::theme::CONTROL_H,
                    18.0,
                    "Join the EverLive Discord community",
                    colors::TEXT_DIM,
                )
                .clicked()
                {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(
                        "https://discord.com/invite/D2XFhkPMmc",
                    ));
                }
                ui.add_space(4.0);

                // 10. UI mode combo (Simple / Advanced).
                let mut mode_idx = if self.settings.ui_mode == "advanced" {
                    1
                } else {
                    0
                };
                if widgets::combo_on_raised(
                    ui,
                    "ui_mode",
                    ["Simple", "Advanced"][mode_idx],
                    112.0,
                    &["Simple", "Advanced"],
                    &mut mode_idx,
                ) {
                    self.settings.ui_mode =
                        if mode_idx == 1 { "advanced" } else { "simple" }.to_string();
                    crate::settings::save(&self.settings);
                }
                ui.add_space(6.0);

                // 8. Fused action group.
                self.draw_action_group(ui);
            });
        });
    }

    /// The header card breadcrumb (_BreadcrumbCardCombo): status dot,
    /// short name, chevron; popup lists every detected card.
    fn draw_card_breadcrumb(&mut self, ui: &mut egui::Ui, t: &Telemetry) {
        let card = self.selected_card().cloned();
        let (dot_color, label) = match &card {
            Some(c) => (
                card_status_dot_color(c, t.ok),
                crate::theme::model_short_name(&c.model_slug).to_string(),
            ),
            None => (colors::DANGER, "NO CARD".to_string()),
        };
        let galley = ui.painter().layout_no_wrap(
            label.clone(),
            egui::FontId::new(
                13.0,
                egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
            ),
            colors::TEXT,
        );
        let width = 6.0 + 7.0 + 7.0 + galley.size().x + 6.0 + 12.0 + 6.0;
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(width.max(76.0), 26.0), Sense::click());
        let tip = match &card {
            Some(c) => {
                let bound = if c.is_usb {
                    "USB UVC"
                } else if c.is_vfio_bound {
                    "VFIO"
                } else {
                    "Unbound"
                };
                format!(
                    "{} ({})\nBound: {} · IOMMU group: {} · Inputs: {}\n{}\n\nCapture card used by the Console Hub. Inspector and bottom-bar controls affect the selected card.",
                    c.display_name,
                    if c.is_usb { "USB".to_string() } else { c.pci_bdf.clone() },
                    bound,
                    c.iommu_group,
                    c.num_input_ports,
                    c.capability_labels().join(" · ")
                )
            }
            None => "No capture card detected".to_string(),
        };
        let response = response.on_hover_text(tip);
        let painter = ui.painter_at(rect);
        let popup_id = response.id.with("card_picker");
        let open = ui.memory(|m| m.is_popup_open(popup_id));
        if response.hovered() || open {
            painter.rect_filled(
                rect,
                4.0,
                Color32::from_rgba_unmultiplied(255, 255, 255, 10),
            );
        }
        painter.circle_filled(
            egui::pos2(rect.min.x + 6.0 + 3.5, rect.center().y),
            3.5,
            dot_color,
        );
        painter.galley(
            egui::pos2(rect.min.x + 20.0, rect.center().y - galley.size().y / 2.0),
            galley,
            colors::TEXT,
        );
        let (ch, brands) = widgets::fa_glyph("chevron-down");
        painter.text(
            egui::pos2(rect.max.x - 12.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            ch.to_string(),
            egui::FontId::new(
                10.0,
                egui::FontFamily::Name(
                    if brands {
                        crate::theme::FONT_FA_BRANDS
                    } else {
                        crate::theme::FONT_FA_SOLID
                    }
                    .into(),
                ),
            ),
            colors::TEXT_MUTED,
        );
        if response.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup_id));
        }
        let selected = self.selected;
        let mut pick: Option<usize> = None;
        let cards_snapshot: Vec<(String, String, Color32)> = self
            .cards
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let live = t.ok && idx == selected;
                let dot = card_status_dot_color(c, live);
                let slot = if c.is_usb {
                    "USB".to_string()
                } else {
                    c.pci_bdf.trim_start_matches("0000:").to_string()
                };
                (c.display_name.clone(), slot, dot)
            })
            .collect();
        if open {
            let max_row_w = cards_snapshot
                .iter()
                .map(|(name, slot, _)| {
                    let ng = ui.painter().layout_no_wrap(
                        name.clone(),
                        egui::FontId::new(
                            13.0,
                            egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
                        ),
                        colors::TEXT,
                    );
                    let sg = ui.painter().layout_no_wrap(
                        slot.clone(),
                        egui::FontId::new(11.0, egui::FontFamily::Monospace),
                        colors::TEXT_MUTED,
                    );
                    25.0 + ng.size().x + 14.0 + (sg.size().x + 12.0) + 10.0
                })
                .fold(280.0_f32, f32::max);
            let mut close_popup = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let area_resp = egui::Area::new(popup_id)
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(rect.min.x, rect.max.y + 4.0))
                .show(ui.ctx(), |ui| {
                    let frame = egui::Frame::none()
                        .fill(colors::SURFACE_RAISED)
                        .stroke(Stroke::NONE)
                        .rounding(crate::theme::CONTROL_RADIUS)
                        .inner_margin(egui::Margin::same(5.0))
                        .shadow(ui.style().visuals.popup_shadow);
                    let frame_resp = frame.show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 3.0);
                        ui.set_min_width(max_row_w);
                        for (i, (name, slot, dot)) in cards_snapshot.iter().enumerate() {
                            let row_h = 32.0;
                            let (rrect, rresp) =
                                ui.allocate_exact_size(Vec2::new(max_row_w, row_h), Sense::click());
                            let rp = ui.painter_at(rrect);
                            if i == selected {
                                rp.rect_filled(rrect, 5.0, colors::BLUE);
                            } else if rresp.hovered() {
                                rp.rect_filled(rrect, 5.0, Color32::from_rgb(0x2A, 0x35, 0x48));
                            }
                            rp.circle_filled(
                                egui::pos2(rrect.min.x + 10.0 + 3.5, rrect.center().y),
                                3.5,
                                *dot,
                            );
                            rp.text(
                                egui::pos2(rrect.min.x + 25.0, rrect.center().y),
                                egui::Align2::LEFT_CENTER,
                                name,
                                egui::FontId::new(
                                    13.0,
                                    egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
                                ),
                                if i == selected {
                                    colors::BLUE_TEXT
                                } else {
                                    colors::TEXT
                                },
                            );
                            // Slot pill, right-aligned.
                            let slot_galley = ui.painter().layout_no_wrap(
                                slot.clone(),
                                egui::FontId::new(11.0, egui::FontFamily::Monospace),
                                colors::TEXT_MUTED,
                            );
                            let pill_w = slot_galley.size().x + 12.0;
                            let pill = Rect::from_min_size(
                                egui::pos2(rrect.max.x - 6.0 - pill_w, rrect.center().y - 10.0),
                                Vec2::new(pill_w, 20.0),
                            );
                            let (pill_fill, pill_stroke, pill_fg) = if i == selected {
                                (
                                    Color32::from_rgba_unmultiplied(12, 15, 26, 130),
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 55),
                                    colors::TEXT,
                                )
                            } else {
                                (
                                    colors::SURFACE_SUNKEN,
                                    colors::CONTROL_BORDER,
                                    colors::TEXT_MUTED,
                                )
                            };
                            widgets::paint_framed_rect(
                                ui.painter(),
                                pill,
                                4.0,
                                pill_fill,
                                pill_stroke,
                            );
                            ui.painter().galley(
                                pill.center() - slot_galley.size() / 2.0,
                                slot_galley,
                                pill_fg,
                            );
                            if rresp.clicked() {
                                pick = Some(i);
                                close_popup = true;
                            }
                        }
                    });
                    widgets::stroke_framed_rect(
                        ui.painter(),
                        frame_resp.response.rect,
                        crate::theme::CONTROL_RADIUS,
                        colors::BORDER_STRONG,
                    );
                });
            widgets::push_stage_occluder(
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
        if let Some(i) = pick {
            if i != self.selected {
                let was_running = self.engine.is_some();
                if was_running {
                    self.stop_engine();
                }
                self.selected = i;
                self.refresh_vfio_binding();
                if let Some(c) = self.selected_card() {
                    self.settings.card_pci = c.pci_bdf.clone();
                    crate::settings::save(&self.settings);
                }
                self.start_poller();
                self.refresh_integrations();
                let name = self
                    .selected_card()
                    .map(|c| c.display_name.clone())
                    .unwrap_or_default();
                if was_running {
                    self.launch_selected(self.launch_headless);
                } else {
                    self.status_message = format!("Switched to {}", name);
                }
            }
        }
    }

    /// Fused header action group (actionGroup): launch / studio / pip /
    /// record / resync joined inside one unified rounded pill.
    fn draw_action_group(&mut self, ui: &mut egui::Ui) {
        let running = self.engine.is_some();
        let recording = self
            .recorder
            .as_mut()
            .map(|r| r.is_recording())
            .unwrap_or(false);
        let btn_h = crate::theme::CONTROL_H;
        let group_w = 40.0 + 36.0 * 4.0;
        ui.allocate_ui_with_layout(
            Vec2::new(group_w, btn_h),
            Layout::left_to_right(Align::Center),
            |ui| {
                let raw_pill = Rect::from_min_size(ui.cursor().min, Vec2::new(group_w, btn_h));
                let pill_rect = widgets::snap_rect_to_pixels(ui.painter(), raw_pill);
                let (fill_outer, fill_r, _, _, _) = widgets::inner_border_metrics(
                    ui.painter(),
                    pill_rect,
                    crate::theme::CONTROL_RADIUS,
                );
                let left_fill_round = egui::Rounding {
                    nw: fill_r,
                    sw: fill_r,
                    ne: 0.0,
                    se: 0.0,
                };
                let right_fill_round = egui::Rounding {
                    nw: 0.0,
                    sw: 0.0,
                    ne: fill_r,
                    se: fill_r,
                };
                ui.painter()
                    .rect_filled(fill_outer, egui::Rounding::same(fill_r), colors::SURFACE);
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                // 1. Launch (actionStart): smooth emerald gradient (or solid
                // danger red while running), rounded left corners.
                let (lrect, lresp) = ui.allocate_exact_size(Vec2::new(40.0, btn_h), Sense::click());
                let lresp = lresp.on_hover_text(if running {
                    "Stop Gaming"
                } else {
                    "Start Gaming"
                });
                let fill_rect =
                    Rect::from_min_max(fill_outer.min, egui::pos2(lrect.max.x, fill_outer.max.y));
                if running {
                    let stop_fill = if lresp.hovered() {
                        colors::DANGER_SOLID_HOVER
                    } else {
                        colors::DANGER_SOLID
                    };
                    ui.painter()
                        .rect_filled(fill_rect, left_fill_round, stop_fill);
                } else {
                    let (ga, gb) = if lresp.hovered() {
                        (colors::LAUNCH_GRAD_HOVER_A, colors::LAUNCH_GRAD_HOVER_B)
                    } else {
                        (colors::LAUNCH_GRAD_A, colors::LAUNCH_GRAD_B)
                    };
                    widgets::paint_horizontal_gradient(
                        ui.painter(),
                        fill_rect,
                        left_fill_round,
                        ga,
                        gb,
                    );
                }
                let (ch, _) = widgets::fa_glyph(if running { "stop" } else { "play" });
                ui.painter().text(
                    lrect.center(),
                    egui::Align2::CENTER_CENTER,
                    ch.to_string(),
                    egui::FontId::new(
                        16.0,
                        egui::FontFamily::Name(crate::theme::FONT_FA_SOLID.into()),
                    ),
                    colors::ON_ACCENT,
                );
                if lresp.clicked() {
                    if running {
                        self.stop_engine();
                    } else {
                        self.launch_selected(false);
                    }
                }

                // Generic joined segment helper (studio/pip/record/resync).
                let action_btn = |ui: &mut egui::Ui,
                                  icon: &str,
                                  icon_px: f32,
                                  tooltip: &str,
                                  fg: Color32,
                                  active_fill: Option<Color32>,
                                  draw_left_divider: bool,
                                  is_last: bool|
                 -> bool {
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(36.0, btn_h), Sense::click());
                    let resp = resp.on_hover_text(tooltip);
                    let p = ui.painter();
                    let seg_fill_rect = Rect::from_min_max(
                        egui::pos2(r.min.x, fill_outer.min.y),
                        egui::pos2(
                            if is_last { fill_outer.max.x } else { r.max.x },
                            fill_outer.max.y,
                        ),
                    );
                    let rounding = if is_last {
                        right_fill_round
                    } else {
                        egui::Rounding::ZERO
                    };
                    if let Some(fill) = active_fill {
                        p.rect_filled(seg_fill_rect, rounding, fill);
                    } else if resp.hovered() {
                        p.rect_filled(seg_fill_rect, rounding, colors::SURFACE_HOVER);
                    }
                    if draw_left_divider {
                        widgets::paint_vdivider_1px(
                            p,
                            r.min.x,
                            fill_outer.min.y,
                            fill_outer.max.y,
                            colors::CONTROL_BORDER,
                        );
                    }
                    let (ch, _) = widgets::fa_glyph(icon);
                    let col = if active_fill.is_some() {
                        colors::ON_ACCENT
                    } else if resp.hovered() {
                        colors::TEXT
                    } else {
                        fg
                    };
                    p.text(
                        r.center(),
                        egui::Align2::CENTER_CENTER,
                        ch.to_string(),
                        egui::FontId::new(
                            icon_px,
                            egui::FontFamily::Name(crate::theme::FONT_FA_SOLID.into()),
                        ),
                        col,
                    );
                    resp.clicked()
                };

                // 2. Studio / headless (tower-broadcast) — no divider against solid Launch cap.
                if action_btn(
                    ui,
                    "tower-broadcast",
                    15.0,
                    "Start Studio / Headless (OBS)",
                    colors::TEXT_MUTED,
                    None,
                    false,
                    false,
                ) {
                    if running {
                        self.stop_engine();
                    } else {
                        self.launch_selected(true);
                    }
                }
                // 3. PiP (window-restore): opens the Capture tab.
                if action_btn(
                    ui,
                    "window-restore",
                    15.0,
                    "Picture-in-picture overlay (Capture tab)",
                    colors::TEXT_MUTED,
                    None,
                    true,
                    false,
                ) {
                    self.inspector_tab = 1;
                    if self.settings.ui_mode != "advanced" {
                        self.settings.ui_mode = "advanced".to_string();
                        crate::settings::save(&self.settings);
                    }
                }
                // 4. Record (actionRecord).
                let rec_fill = if recording {
                    Some(colors::DANGER_BG)
                } else {
                    None
                };
                if action_btn(
                    ui,
                    "record",
                    15.0,
                    "Start Video Recording (Ctrl+R)",
                    colors::DANGER,
                    rec_fill,
                    true,
                    false,
                ) {
                    self.toggle_recording();
                }
                // 5. Resync (rotate): restart the engine.
                if action_btn(
                    ui,
                    "rotate",
                    16.0,
                    "Restart the userspace VFIO engine. HDMI hot-switching is automatic.",
                    colors::TEXT_MUTED,
                    None,
                    true,
                    true,
                ) {
                    if running {
                        self.stop_engine();
                        self.launch_selected(self.launch_headless);
                    } else {
                        self.status_message = "Start the engine first".to_string();
                    }
                }

                // Single crisp outer border around all 5 joined buttons.
                widgets::stroke_framed_rect(
                    ui.painter(),
                    pill_rect,
                    crate::theme::CONTROL_RADIUS,
                    colors::CONTROL_BORDER,
                );
            },
        );
    }

    // ------------------------------------------------------------------
    // Bottom bar (bottomBar, 56px)
    // ------------------------------------------------------------------

    fn draw_bottom_bar(&mut self, ui: &mut egui::Ui) {
        let t = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let recording = self
            .recorder
            .as_mut()
            .map(|r| r.is_recording())
            .unwrap_or(false);
        ui.add_space(11.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = crate::theme::CONTROL_H;
            ui.spacing_mut().item_spacing.x = 10.0;

            // 1. Mute button.
            let mute_icon = if t.audio_muted { "mute" } else { "volume" };
            if widgets::icon_button(
                ui,
                mute_icon,
                crate::theme::CONTROL_H,
                16.0,
                "Mute HDMI audio",
                colors::TEXT_MUTED,
            )
            .clicked()
            {
                let muted = !t.audio_muted;
                let params = format!("{{\"muted\":{}}}", muted);
                self.send_command("audio.mute.set", Some(params));
            }

            // 2/3. Volume slider 0-150 + label.
            if t.ok && self.last_volume_edit.elapsed() >= Duration::from_millis(600) {
                self.volume = (t.audio_gain * 100.0) as f32;
            }
            let resp = widgets::volume_slider(
                ui,
                &mut self.volume,
                0.0..=150.0,
                140.0,
                crate::theme::CONTROL_H,
            );
            if resp.changed() || resp.drag_stopped() {
                self.last_volume_edit = std::time::Instant::now();
                let gain = (self.volume as f64 / 100.0).clamp(0.0, 1.5);
                self.settings.volume = gain;
                if resp.drag_stopped() {
                    crate::settings::save(&self.settings);
                }
                if t.ok || self.engine.is_some() {
                    let params = format!("{{\"gain\":{:.2}}}", gain);
                    self.send_command("audio.volume.set", Some(params));
                }
            }
            let vol_text = format!("{:.0}%", self.volume);
            ui.allocate_ui_with_layout(
                Vec2::new(42.0, crate::theme::CONTROL_H),
                Layout::centered_and_justified(Direction::TopDown),
                |ui| {
                    ui.label(crate::theme::numeric_value(&vol_text));
                },
            );

            // 4. Audio format chip.
            let (audio_text, audio_tone) = if t.ok && t.audio_muted {
                ("Audio Muted".to_string(), "warn")
            } else if t.audio_active() {
                (
                    format!(
                        "{} · {} Hz",
                        if t.audio_layout.is_empty() {
                            format!("{}ch", t.audio_channels)
                        } else {
                            t.audio_layout.clone()
                        },
                        t.audio_rate_hz
                    ),
                    "active",
                )
            } else {
                ("No Audio".to_string(), "idle")
            };
            widgets::status_chip(ui, &audio_text, tone(audio_tone), 28.0);

            // 5. Capture status chip (Simple mode only; Advanced mode shows this in Telemetry Deck).
            if self.settings.ui_mode != "advanced" {
                let (cap_text, cap_tone) = if t.ok && t.signal_locked {
                    (
                        format!(
                            "CAPTURE ACTIVE · {}x{} @ {:.0}",
                            t.width, t.height, t.rate_hz
                        ),
                        "active",
                    )
                } else if t.ok {
                    ("CAPTURE ACTIVE · No Signal".to_string(), "warn")
                } else {
                    ("Standby · No Signal".to_string(), "idle")
                };
                let dot_color = match cap_tone {
                    "active" => colors::MINT,
                    "warn" => colors::WARN,
                    _ => Color32::from_rgb(0x7C, 0x82, 0x94),
                };
                widgets::status_chip_with_dot(ui, Some(dot_color), &cap_text, tone(cap_tone), 28.0);
            }

            // Paused handoff: another user holds the card (everlive_handoff).
            if let Some(p) = crate::ipc::paused_state(None) {
                widgets::status_chip(
                    ui,
                    &format!("Card held by {} (pid {})", p.holder, p.pid),
                    tone("warn"),
                    28.0,
                );
            }

            // Remote / standalone engine dock, release, and takeover controls.
            if t.ok && self.engine.is_none() {
                if self.stage_xid == 0 {
                    if widgets::styled_button(ui, "Dock Preview", ButtonRole::Primary, 28.0)
                        .clicked()
                    {
                        let ppp = self.ppp;
                        if let Some(xid) = self.ensure_stage(ppp) {
                            let params =
                                format!("{{\"mode\":\"gaming\",\"parent_winid\":{}}}", xid);
                            self.send_command("mode.set", Some(params));
                        }
                    }
                } else if widgets::styled_button(ui, "Release", ButtonRole::Ghost, 28.0).clicked() {
                    self.send_command("mode.set", Some("{\"mode\":\"headless\"}".to_string()));
                    self.destroy_stage();
                }
                if widgets::styled_button(ui, "Take Over", ButtonRole::Ghost, 28.0).clicked() {
                    crate::engine::stop_vfio_daemon(Duration::from_secs(2));
                    let _ = std::process::Command::new("pkill")
                        .args(["-x", "gc573_user_streamer"])
                        .status();
                    self.launch_selected(false);
                }
            }

            // 6. Recording chip.
            if recording {
                let elapsed = self
                    .recorder
                    .as_ref()
                    .map(|r| crate::recorder::format_duration(r.elapsed_seconds()))
                    .unwrap_or_default();
                widgets::status_chip(ui, &format!("● REC {}", elapsed), tone("danger"), 28.0);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;

                // 10. Cinema fullscreen.
                if widgets::icon_button(
                    ui,
                    "maximize",
                    crate::theme::CONTROL_H,
                    15.0,
                    "Cinema Fullscreen (F / F11)",
                    colors::TEXT_MUTED,
                )
                .clicked()
                {
                    self.toggle_cinema_fullscreen(ui.ctx());
                }
                // 9. Pop-out toggle (embedding is ON by default; this is
                // the Python chk_popout bottom-bar control).
                let popout = self.settings.popout_window;
                if widgets::icon_toggle(
                    ui,
                    "external",
                    crate::theme::CONTROL_H,
                    15.0,
                    "Pop-out video window",
                    popout,
                    colors::TEXT_MUTED,
                )
                .clicked()
                {
                    self.settings.popout_window = !popout;
                    crate::settings::save(&self.settings);
                    if self.engine.is_some() {
                        self.status_message =
                            "Pop-out applies to the next launch (stop the engine first)"
                                .to_string();
                    }
                }
                // Transient action feedback/errors (auto-clears after 5 s; no
                // persistent "Engine stopped" or summary clutter).
                let show_transient = !self.status_message.is_empty()
                    && self.status_message_at.elapsed() < Duration::from_secs(5);
                if show_transient {
                    let max_w = ui.available_width().min(460.0);
                    let galley =
                        egui::WidgetText::from(crate::theme::footer_text(&self.status_message))
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                max_w,
                                egui::FontSelection::Default,
                            );
                    let (_, rect) = ui.allocate_space(galley.size());
                    ui.painter().galley(rect.min, galley, colors::TEXT_DIM);
                }
            });
        });
    }

    // ------------------------------------------------------------------
    // Center stage column
    // ------------------------------------------------------------------

    fn draw_stage_column(&mut self, ui: &mut egui::Ui) {
        let t = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        ui.spacing_mut().item_spacing.y = 10.0;

        // Onboarding banner (hidden unless the checklist needs attention).
        let onboarding = self.compute_onboarding_state();
        if onboarding.needs_banner
            && !self.settings.onboarding_dismissed
            && self.engine.is_none()
            && !t.ok
            && !self.cinema
        {
            self.draw_onboarding_banner(ui, &onboarding);
        }

        // Error recovery panel.
        if !self.cinema {
            if let Some(err) = self.engine_error.clone() {
                self.draw_error_panel(ui, &err);
            }
        }

        // Video stage frame (stretch) filling the allocated stage rect.
        let avail = ui.available_rect_before_wrap();
        let stage_h = avail.height().max(60.0);
        let raw_host_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), stage_h));
        ui.allocate_exact_size(raw_host_rect.size(), Sense::hover());
        let host_rect = widgets::snap_rect_to_pixels(ui.painter(), raw_host_rect);
        widgets::paint_framed_rect(
            ui.painter(),
            host_rect,
            crate::theme::RADIUS,
            colors::VIDEO_BG,
            colors::BORDER,
        );
        let px = 1.0_f32 / self.ppp.max(1.0_f32);
        if self.multiview {
            let inner = host_rect.shrink(4.0);
            self.stage_rect = inner;
            if self.multi_mgr.is_none() && self.hub_xid != 0 && !self.cards.is_empty() {
                let mut mgr = crate::multi::MultiSessionManager::from_cards(&self.cards);
                mgr.launch_all(self.hub_xid, inner, self.ppp, &self.settings);
                self.multi_mgr = Some(mgr);
            }
            let mut expand_idx: Option<usize> = None;
            let mut focus_idx: Option<usize> = None;
            if let Some(mgr) = &mut self.multi_mgr {
                let rects = crate::multi::tile_grid_layout(mgr.sessions.len(), inner, 8.0);
                for (i, (sess, r)) in mgr.sessions.iter_mut().zip(rects.iter()).enumerate() {
                    let video_r = Rect::from_min_max(
                        egui::pos2(r.min.x + 2.0, r.min.y + 24.0),
                        egui::pos2(r.max.x - 2.0, r.max.y - 2.0),
                    );
                    sess.sync_rect(video_r, self.ppp);
                    let focused = i == mgr.focused_idx;
                    let border = if focused {
                        colors::MINT
                    } else {
                        colors::BORDER
                    };
                    ui.painter()
                        .rect_stroke(*r, 6.0, Stroke::new(1.5_f32, border));
                    let st = sess
                        .telemetry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let badge = if st.ok && st.signal_locked {
                        format!("{} · {:.0} fps", sess.card.display_name, st.fps)
                    } else {
                        sess.card.display_name.clone()
                    };
                    let header_r = Rect::from_min_size(r.min, Vec2::new(r.width(), 22.0));
                    let resp = ui.interact(header_r, egui::Id::new(("mv_tile", i)), Sense::click());
                    ui.painter().text(
                        egui::pos2(r.min.x + 8.0, r.min.y + 11.0),
                        egui::Align2::LEFT_CENTER,
                        badge,
                        egui::FontId::new(11.5, egui::FontFamily::Proportional),
                        colors::TEXT,
                    );
                    if resp.clicked() {
                        focus_idx = Some(i);
                    }
                    if resp.double_clicked() {
                        expand_idx = Some(i);
                    }
                }
                if let Some(fi) = focus_idx {
                    mgr.focus_card(fi);
                }
            }
            if let Some(ei) = expand_idx {
                if let Some(mut mgr) = self.multi_mgr.take() {
                    mgr.stop_all();
                }
                self.multiview = false;
                self.selected = ei.min(self.cards.len().saturating_sub(1));
                self.launch_selected(false);
            }
            return;
        }
        let inner_rect = host_rect.shrink(px);
        let painter = ui.painter_at(inner_rect);
        self.stage_rect = inner_rect;

        {
            let embedded = self.engine.is_some()
                && !self.settings.popout_window
                && !self.launch_headless
                && self.stage_xid != 0;
            if !embedded {
                // Standby hero (NoSignalCanvas) inside 24px margins.
                let (title, subtitle) = if self.engine.is_some() && self.launch_headless {
                    (
                        "STUDIO HEADLESS ACTIVE",
                        "Publishing zero-copy video & audio to OBS / PipeWire",
                    )
                } else if self.engine.is_some() && self.settings.popout_window {
                    (
                        "EXTERNAL POP-OUT ACTIVE",
                        "Video is playing in a separate window",
                    )
                } else {
                    (crate::hero::DEFAULT_TITLE, crate::hero::DEFAULT_SUBTITLE)
                };
                crate::hero::paint_standby_hero(
                    &painter,
                    inner_rect.shrink(24.0),
                    title,
                    subtitle,
                    crate::hero::DEFAULT_FOOTER,
                );
            }
        }
    }

    fn draw_onboarding_banner(
        &mut self,
        ui: &mut egui::Ui,
        state: &crate::onboarding::OnboardingState,
    ) {
        let any_action = state.steps.iter().any(|s| s.status == "action");
        let border = if any_action {
            colors::WARN_BORDER
        } else {
            colors::BLUE
        };
        let frame = egui::Frame::none()
            .fill(colors::SURFACE)
            .stroke(Stroke::new(1.0_f32, border))
            .rounding(crate::theme::RADIUS)
            .inner_margin(egui::Margin::symmetric(16.0, 12.0));
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (badge, bton) = if any_action {
                            ("Action Needed", "warn")
                        } else {
                            ("First-Run", "accent")
                        };
                        widgets::status_chip(ui, badge, tone(bton), 22.0);
                        ui.label(
                            RichText::new(state.headline.as_str())
                                .size(15.0)
                                .family(egui::FontFamily::Name(
                                    crate::theme::FONT_SANS_SEMIBOLD.into(),
                                ))
                                .color(colors::TEXT),
                        );
                    });
                    ui.add(
                        egui::Label::new(
                            RichText::new(&state.summary)
                                .size(13.0)
                                .color(colors::TEXT_MUTED),
                        )
                        .wrap(),
                    );
                    let steps_line = state
                        .steps
                        .iter()
                        .enumerate()
                        .map(|(i, s)| {
                            let mark = match s.status {
                                "done" => "✓",
                                "action" => "!",
                                _ => "○",
                            };
                            format!("{}. {} {}", i + 1, s.title, mark)
                        })
                        .collect::<Vec<_>>()
                        .join("  ·  ");
                    if !state.unbound_cards.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{} card(s) awaiting VFIO binding",
                                    state.unbound_cards.len()
                                ))
                                .size(12.0)
                                .color(colors::WARN),
                            )
                            .wrap(),
                        );
                    }
                    let setup_need = self.selected_driver_setup_need();
                    if let crate::onboarding::DriverSetupKind::PcieDriver {
                        iommu_missing: true,
                    } = setup_need
                    {
                        ui.add(
                            egui::Label::new(
                                RichText::new("Warning: IOMMU appears disabled in BIOS/UEFI (VT-d / AMD-Vi required for VFIO).")
                                    .size(12.0)
                                    .color(colors::WARN),
                            )
                            .wrap(),
                        );
                    }
                    if let Some(ref err) = self.setup_system_error {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Setup error: {err}"))
                                    .size(12.0)
                                    .color(colors::DANGER),
                            )
                            .wrap(),
                        );
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(steps_line)
                                .size(12.0)
                                .family(egui::FontFamily::Name(
                                    crate::theme::FONT_SANS_SEMIBOLD.into(),
                                ))
                                .color(colors::TEXT_DIM),
                        )
                        .wrap(),
                    );
                });
                let setup_need = self.selected_driver_setup_need();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::styled_button(ui, "Dismiss", ButtonRole::Ghost, 36.0).clicked() {
                        self.settings.onboarding_dismissed = true;
                        crate::settings::save(&self.settings);
                    }
                    if widgets::styled_button(ui, "Run Diagnostics", ButtonRole::Ghost, 36.0)
                        .clicked()
                    {
                        self.show_diagnostics = true;
                    }
                    match setup_need {
                        crate::onboarding::DriverSetupKind::UsbPermissions => {
                            let lbl = if self.setup_system_running {
                                "Installing…"
                            } else {
                                "Install USB Permissions"
                            };
                            if ui
                                .add_enabled_ui(!self.setup_system_running, |ui| {
                                    widgets::styled_button(ui, lbl, ButtonRole::Primary, 36.0)
                                })
                                .inner
                                .clicked()
                            {
                                self.run_driver_setup();
                            }
                        }
                        crate::onboarding::DriverSetupKind::PcieDriver { .. } => {
                            let lbl = if self.setup_system_running {
                                "Installing…"
                            } else {
                                "Install PCIe Driver Support"
                            };
                            if ui
                                .add_enabled_ui(!self.setup_system_running, |ui| {
                                    widgets::styled_button(ui, lbl, ButtonRole::Primary, 36.0)
                                })
                                .inner
                                .clicked()
                            {
                                self.run_driver_setup();
                            }
                        }
                        crate::onboarding::DriverSetupKind::None => {
                            if widgets::styled_button(ui, "Setup Wizard", ButtonRole::Primary, 36.0)
                                .clicked()
                            {
                                self.show_diagnostics = true;
                            }
                        }
                    }
                });
            });
        });
    }

    fn draw_error_panel(&mut self, ui: &mut egui::Ui, err: &str) {
        let frame = egui::Frame::none()
            .fill(colors::SURFACE)
            .stroke(Stroke::new(1.0_f32, colors::DANGER_BORDER))
            .rounding(crate::theme::RADIUS)
            .inner_margin(egui::Margin::symmetric(16.0, 12.0));
        frame.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                widgets::status_chip(ui, "Error", tone("danger"), 22.0);
                ui.label(
                    RichText::new("Capture Error")
                        .size(14.0)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(colors::TEXT),
                );
            });
            ui.add(
                egui::Label::new(RichText::new(err).size(13.0).color(colors::TEXT_MUTED)).wrap(),
            );
            let log_path = crate::settings::config_dir().join("streamer.log");
            let tail = crate::onboarding::read_log_tail(&log_path.to_string_lossy(), 6);
            if !tail.is_empty() {
                let f = egui::Frame::none()
                    .fill(colors::SURFACE_SUNKEN)
                    .stroke(Stroke::new(1.0_f32, colors::BORDER))
                    .rounding(8.0)
                    .inner_margin(egui::Margin::same(8.0));
                f.show(ui, |ui| {
                    for line in tail {
                        ui.label(
                            RichText::new(line)
                                .size(11.5)
                                .family(egui::FontFamily::Monospace)
                                .color(colors::TEXT_MUTED),
                        );
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if widgets::styled_button(ui, "Retry", ButtonRole::Primary, 36.0).clicked() {
                    let headless = self.launch_headless;
                    self.engine_error = None;
                    self.launch_selected(headless);
                }
                if widgets::styled_button(ui, "Run Diagnostics", ButtonRole::Ghost, 36.0).clicked()
                {
                    self.show_diagnostics = true;
                }
                if widgets::styled_button(ui, "Dismiss", ButtonRole::Ghost, 36.0).clicked() {
                    self.engine_error = None;
                }
            });
        });
    }

    /// Telemetry deck (telemetryDeck, 140px, Advanced mode).
    fn draw_telemetry_deck(&mut self, ui: &mut egui::Ui, t: &Telemetry) {
        if t.ok {
            self.fps_history.push_back(t.fps as f32);
            while self.fps_history.len() > 64 {
                self.fps_history.pop_front();
            }
        } else {
            self.fps_history.clear();
        }
        // Explicit fixed-height rect: Frame::show sizes to content, which
        // let the pipeline column overflow past the deck and under the
        // bottom bar.
        let avail = ui.available_rect_before_wrap();
        let deck_h = avail
            .height()
            .clamp(128.0, crate::theme::TELEMETRY_DECK_HEIGHT);
        let deck_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), deck_h));
        ui.allocate_exact_size(deck_rect.size(), Sense::hover());
        widgets::paint_framed_rect(
            ui.painter(),
            deck_rect,
            crate::theme::RADIUS,
            colors::SURFACE,
            colors::BORDER,
        );
        let inner = deck_rect.shrink2(Vec2::new(18.0, 12.0));
        ui.allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(inner)
                .id_salt("telemetry_deck"),
            |ui| {
                ui.set_clip_rect(inner);
                ui.spacing_mut().interact_size.y = 18.0;
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.label(crate::theme::section_title("TELEMETRY DECK"));
                let row_h = (inner.height() - 20.0).max(64.0);
                let total_w = inner.width();
                let gap = if total_w < 720.0 { 8.0_f32 } else { 14.0_f32 };
                let orbs_w = if total_w < 640.0 {
                    156.0_f32
                } else {
                    176.0_f32
                };
                // Pin Orbs on the right and divide the remaining width among
                // STATUS / FPS / Pipeline in explicit clipped Rects so long
                // labels truncate instead of pushing Orbs off-screen.
                let sep_pad = gap * 6.0 + 3.0;
                let rem = (total_w - orbs_w - sep_pad).max(120.0);
                let status_w = (rem * 0.35).floor();
                let fps_w = (rem * 0.31).floor();
                let pipe_w = (rem - status_w - fps_w).max(40.0);

                let (_, content_rect) = ui.allocate_space(Vec2::new(total_w, row_h));
                let y0 = content_rect.min.y;
                let y1 = y0 + row_h;

                let orbs_rect = Rect::from_min_max(
                    egui::pos2((content_rect.max.x - orbs_w).max(content_rect.min.x), y0),
                    egui::pos2(content_rect.max.x, y1),
                );
                let status_x0 = content_rect.min.x;
                let status_x1 = (status_x0 + status_w).min(orbs_rect.min.x);
                let sep1_x = status_x1 + gap;
                let fps_x0 = sep1_x + 1.0 + gap;
                let fps_x1 = (fps_x0 + fps_w).min(orbs_rect.min.x);
                let sep2_x = fps_x1 + gap;
                let pipe_x0 = sep2_x + 1.0 + gap;
                let pipe_x1 =
                    (pipe_x0 + pipe_w).min((orbs_rect.min.x - gap * 2.0 - 1.0).max(pipe_x0));
                let sep3_x = (orbs_rect.min.x - gap - 1.0).max(pipe_x1);

                let status_rect =
                    Rect::from_min_max(egui::pos2(status_x0, y0), egui::pos2(status_x1, y1));
                let fps_rect = Rect::from_min_max(egui::pos2(fps_x0, y0), egui::pos2(fps_x1, y1));
                let pipe_rect =
                    Rect::from_min_max(egui::pos2(pipe_x0, y0), egui::pos2(pipe_x1, y1));

                let p = ui.painter();
                for sx in [sep1_x, sep2_x, sep3_x] {
                    if sx > status_x0 && sx < orbs_rect.min.x {
                        p.line_segment(
                            [egui::pos2(sx, y0 + 2.0), egui::pos2(sx, y1 - 2.0)],
                            Stroke::new(1.0_f32, colors::BORDER),
                        );
                    }
                }

                // STATUS segment.
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(status_rect)
                        .id_salt("telemetry_status"),
                    |ui| {
                        ui.set_clip_rect(status_rect);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (tag, tag_color) = if t.ok && t.signal_locked {
                                ("● LIVE", colors::MINT)
                            } else if t.ok {
                                ("● NO SIGNAL", colors::WARN)
                            } else {
                                ("● STANDBY", colors::TEXT_MUTED)
                            };
                            ui.label(
                                RichText::new(tag)
                                    .size(11.0)
                                    .family(egui::FontFamily::Name(
                                        crate::theme::FONT_SANS_SEMIBOLD.into(),
                                    ))
                                    .color(tag_color),
                            );
                            let signal = if t.ok && t.signal_locked {
                                format!(
                                    "· {}x{} @ {:.2} Hz{}",
                                    t.width,
                                    t.height,
                                    t.rate_hz,
                                    if t.interlaced { " (i)" } else { "" }
                                )
                            } else {
                                "· No HDMI Signal".to_string()
                            };
                            ui.add(egui::Label::new(crate::theme::hero_signal(&signal)).truncate());
                        });
                        let card = self.selected_card();
                        let has_hdr = card.map(|c| c.supports_hdr()).unwrap_or(true);
                        let uses_edid_policy = card.map(|c| c.uses_edid_policy()).unwrap_or(false);
                        let edid_label = if uses_edid_policy {
                            let is_copy = (t.ok && t.edid == "copy")
                                || (!t.ok && !self.settings.duo_edid_bridge);
                            if is_copy {
                                "Downstream Copy"
                            } else {
                                "Bridge EDID"
                            }
                        } else {
                            edid_profile_label(&self.settings.edid_profile)
                        };
                        let route = card
                            .and_then(|c| crate::cardmedia::card_media(&c.model_slug))
                            .map(|m| {
                                if m.shm_name.is_empty() {
                                    "SHM".to_string()
                                } else {
                                    format!("SHM ({})", m.shm_name)
                                }
                            })
                            .unwrap_or_else(|| "SHM".to_string());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            let fmt_label = if has_hdr && self.settings.hdr_tonemap {
                                "YUV 4:2:2 · HDR→SDR"
                            } else {
                                "YUV 4:2:2 · SDR"
                            };
                            ui.label(crate::theme::kv_key(fmt_label));
                            ui.add(
                                egui::Label::new(crate::theme::kv_key(&format!(
                                    "EDID: {}",
                                    edid_label
                                )))
                                .truncate(),
                            );
                        });
                        ui.add(egui::Label::new(crate::theme::kv_key(&route)).truncate());
                    },
                );

                // FPS segment.
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(fps_rect)
                        .id_salt("telemetry_fps"),
                    |ui| {
                        ui.set_clip_rect(fps_rect);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        let disp_fps = if t.ok { t.fps } else { 0.0 };
                        let drops = if t.ok { t.dropped } else { 0 };
                        let underruns = if t.ok { t.audio_underruns } else { 0 };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(crate::theme::fps_hero(&format!("{:.1}", disp_fps)));
                            ui.label(
                                RichText::new("fps")
                                    .size(12.5)
                                    .family(egui::FontFamily::Name(
                                        crate::theme::FONT_SANS_SEMIBOLD.into(),
                                    ))
                                    .color(colors::TEXT_MUTED),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{} drops · {} underrun",
                                            drops, underruns
                                        ))
                                        .size(12.0)
                                        .family(egui::FontFamily::Monospace)
                                        .color(colors::DROPS),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                        let spark_w = (fps_w - 2.0).max(40.0);
                        let spark_h = (fps_rect.max.y - ui.cursor().top() - 2.0).clamp(36.0, 56.0);
                        let (srect, _) =
                            ui.allocate_exact_size(Vec2::new(spark_w, spark_h), Sense::hover());
                        let sp = ui.painter();
                        widgets::paint_framed_rect(
                            sp,
                            srect,
                            4.0,
                            colors::SURFACE_SUNKEN,
                            colors::BORDER,
                        );
                        let hist: Vec<f32> = self.fps_history.iter().copied().collect();
                        if t.ok && hist.len() >= 2 {
                            let max_v = hist.iter().copied().fold(1.0_f32, f32::max);
                            let n = hist.len();
                            let pts: Vec<egui::Pos2> = hist
                                .iter()
                                .enumerate()
                                .map(|(i, v)| {
                                    egui::pos2(
                                        srect.min.x + srect.width() * (i as f32 / (n - 1) as f32),
                                        srect.max.y - (v / max_v) * (srect.height() - 4.0) - 2.0,
                                    )
                                })
                                .collect();
                            sp.add(egui::Shape::line(pts, Stroke::new(1.5_f32, colors::MINT)));
                        }
                    },
                );

                // Pipeline bars segment.
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(pipe_rect)
                        .id_salt("telemetry_pipe"),
                    |ui| {
                        ui.set_clip_rect(pipe_rect);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        let running_telem = t.ok && t.signal_locked;
                        let budget = frame_budget_ms(running_telem, t);
                        let eff_lat_ms = if !t.ok {
                            0.0
                        } else if t.latency_ms > 0.0 {
                            t.latency_ms
                        } else if t.fg_mode != "off" && t.fg_output_fps > 0.0 {
                            1000.0 / t.fg_output_fps
                        } else if t.fps > 0.0 {
                            1000.0 / t.fps
                        } else {
                            0.0
                        };
                        let dma_mb = if t.ok { t.dma_mb_s() } else { 0.0 };
                        let lat_frac = (eff_lat_ms as f32 / budget as f32).clamp(0.0, 1.0);
                        let dma_frac = (dma_mb as f32 / 1000.0).clamp(0.0, 1.0);
                        let dma_label = format!("{:.0} MB/s", dma_mb);
                        let lat_label = if t.ok && eff_lat_ms > 0.0 {
                            format!("{:.1} ms", eff_lat_ms)
                        } else {
                            "Idle".to_string()
                        };
                        let bar_w = (pipe_w - 2.0).max(40.0);
                        metric_bar(
                            ui,
                            "PCIe DMA",
                            &dma_label,
                            dma_frac,
                            bar_w,
                            Color32::from_rgb(0x38, 0xBD, 0xF8),
                        );
                        metric_bar(
                            ui,
                            "Latency",
                            &lat_label,
                            lat_frac,
                            bar_w,
                            Color32::from_rgb(0x5E, 0xD4, 0xB2),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Budget {:.1} ms / frame", budget))
                                    .size(12.0)
                                    .family(egui::FontFamily::Monospace)
                                    .color(colors::KV_KEY),
                            )
                            .truncate(),
                        );
                        let sub_line = t.vram_summary().unwrap_or_else(|| {
                            if t.ok && t.fg_mode != "off" && !t.fg_mode.is_empty() {
                                format!(
                                    "{} {}x: {:.0}→{:.0} FPS",
                                    if t.fg_backend == "native" {
                                        "Native"
                                    } else {
                                        "LSFG"
                                    },
                                    t.fg_multiplier,
                                    t.fg_raw_fps,
                                    t.fg_output_fps
                                )
                            } else {
                                "FrameGen off".to_string()
                            }
                        });
                        ui.add(
                            egui::Label::new(
                                RichText::new(sub_line)
                                    .size(12.0)
                                    .family(egui::FontFamily::Monospace)
                                    .color(colors::TEXT_MUTED),
                            )
                            .truncate(),
                        );
                    },
                );

                // Orbs segment (pinned right).
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(orbs_rect)
                        .id_salt("telemetry_orbs"),
                    |ui| {
                        ui.set_clip_rect(orbs_rect);
                        let y_pad = ((orbs_rect.height() - 58.0) * 0.5).max(0.0);
                        ui.add_space(y_pad);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let dma_active = t.ok && t.signal_locked;
                            let dma_frac = if dma_active {
                                (t.dma_mb_s() as f32 / 1000.0).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let gpu_frac = t
                                .gpu_pct
                                .map(|g| (g as f32 / 100.0).clamp(0.0, 1.0))
                                .unwrap_or(0.0);
                            let cpu_frac = (t.cpu_pct as f32 / 100.0).clamp(0.0, 1.0);
                            perf_orb(
                                ui,
                                "DMA",
                                dma_frac,
                                if dma_active { None } else { Some("—") },
                                Color32::from_rgb(0x38, 0xBD, 0xF8),
                            );
                            perf_orb(
                                ui,
                                "GPU",
                                gpu_frac,
                                None,
                                Color32::from_rgb(0x5E, 0xD4, 0xB2),
                            );
                            perf_orb(
                                ui,
                                "CPU",
                                cpu_frac,
                                None,
                                Color32::from_rgb(0xA7, 0x8B, 0xFA),
                            );
                        });
                    },
                );
            },
        );
    }

    // ------------------------------------------------------------------
    // Right dock: inspector tabs + pinned EDID card
    // ------------------------------------------------------------------

    fn draw_inspector(&mut self, ui: &mut egui::Ui) {
        let t = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;

        // Inspector tabbar (SegmentedControl "inspectorTabbar").
        let mut tab = self.inspector_tab;
        let labels = ["Video", "Capture", "Integrations", "System"];
        let count = labels.len();
        let total_w = ui.available_width().max(160.0);
        let (outer_rect, _) =
            ui.allocate_exact_size(Vec2::new(total_w, crate::theme::CONTROL_H), Sense::hover());
        let aligned_outer = widgets::snap_rect_to_pixels(ui.painter(), outer_rect);
        let (fill_outer, fill_r, _, _, _) = widgets::inner_border_metrics(
            ui.painter(),
            aligned_outer,
            crate::theme::CONTROL_RADIUS,
        );
        ui.painter()
            .rect_filled(fill_outer, fill_r, colors::SURFACE);
        for (i, label) in labels.iter().enumerate() {
            let (x0, x1) = widgets::segment_x_bounds(aligned_outer.width(), count, i);
            let seg_rect = Rect::from_min_max(
                egui::pos2(aligned_outer.min.x + x0, aligned_outer.min.y),
                egui::pos2(aligned_outer.min.x + x1, aligned_outer.max.y),
            );
            let response =
                ui.interact(seg_rect, ui.id().with(("inspector_tab", i)), Sense::click());
            let selected = i == tab;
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
            if i + 1 < count && !selected && i + 1 != tab {
                widgets::paint_vdivider_1px(
                    painter,
                    seg_rect.max.x,
                    fill_outer.min.y,
                    fill_outer.max.y,
                    colors::CONTROL_BORDER,
                );
            }
            painter.text(
                seg_rect.center(),
                egui::Align2::CENTER_CENTER,
                *label,
                egui::FontId::new(
                    13.0,
                    egui::FontFamily::Name(crate::theme::FONT_SANS_SEMIBOLD.into()),
                ),
                if selected {
                    colors::BLUE_TEXT
                } else if hovered {
                    colors::TEXT
                } else {
                    colors::TEXT_MUTED
                },
            );
            if response.clicked() {
                tab = i;
            }
        }
        widgets::stroke_framed_rect(
            ui.painter(),
            aligned_outer,
            crate::theme::CONTROL_RADIUS,
            colors::CONTROL_BORDER,
        );
        if tab != self.inspector_tab {
            self.inspector_tab = tab;
            if tab == 2 {
                self.refresh_integrations();
            }
            if tab == 3 {
                self.refresh_service_status();
            }
        }

        // Scrollable tab page.
        egui::ScrollArea::vertical()
            .id_salt(("inspector_scroll", self.inspector_tab))
            .max_height(ui.available_height())
            .show(ui, |ui| {
                ui.add_space(2.0);
                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                match self.inspector_tab {
                    0 => self.draw_tab_video(ui, &t),
                    1 => self.draw_tab_capture(ui, &t),
                    2 => self.draw_tab_integrations(ui),
                    _ => self.draw_tab_system(ui, &t),
                }
                ui.add_space(4.0);
            });
    }

    fn draw_tab_video(&mut self, ui: &mut egui::Ui, t: &Telemetry) {
        // Live controls must keep working while telemetry is still
        // catching up after launch (t.ok lags a second or two).
        let running = t.ok || self.engine.is_some();

        let card_caps = self.selected_card().cloned();
        let has_edid_presets = card_caps
            .as_ref()
            .map(|c| c.supports_edid_presets())
            .unwrap_or(true);
        let has_edid_policy = card_caps
            .as_ref()
            .map(|c| c.uses_edid_policy())
            .unwrap_or(false);
        let has_framegen = card_caps
            .as_ref()
            .map(|c| c.supports_framegen())
            .unwrap_or(true);
        let has_hdr = card_caps.as_ref().map(|c| c.supports_hdr()).unwrap_or(true);

        // PICTURE & HDR.
        widgets::section_card(
            ui,
            "PICTURE & HDR",
            colors::DOT_PINK,
            |_| {},
            |ui| {
                ui.spacing_mut().item_spacing.y = crate::theme::FIELD_GAP;
                if has_edid_presets {
                    // EDID profile.
                    let edid_items = [
                        "Default (4K60 / 1440p120)",
                        "Force 1440p @ 120 Hz",
                        "Force 1080p @ 240 Hz",
                        "Load Custom EDID (.bin)...",
                    ];
                    let edid_keys = ["default", "1440p120", "1080p240", "custom"];
                    let mut idx = edid_keys
                        .iter()
                        .position(|k| *k == self.settings.edid_profile)
                        .unwrap_or(0);
                    let before = idx;
                    widgets::stacked_field(ui, "EDID Profile", |ui| {
                        widgets::combo(
                            ui,
                            "edid_profile",
                            edid_items[idx],
                            ui.available_width(),
                            &edid_items,
                            &mut idx,
                        );
                    });
                    if idx != before {
                        let chosen = edid_keys[idx];
                        if chosen == "custom" {
                            let p = self.settings.edid_custom_path.trim().to_string();
                            if p.is_empty() || !std::path::Path::new(&p).is_file() {
                                self.settings.edid_profile = "default".to_string();
                                crate::settings::save(&self.settings);
                                self.status_message =
                                    "Custom EDID path missing or unreadable — using default"
                                        .to_string();
                                if running {
                                    self.send_command(
                                        "edid.set",
                                        Some("{\"profile\":\"default\"}".to_string()),
                                    );
                                }
                            } else {
                                self.settings.edid_profile = "custom".to_string();
                                crate::settings::save(&self.settings);
                                if running {
                                    let params = format!(
                                        "{{\"profile\":\"custom\",\"path\":\"{}\"}}",
                                        p.replace('\\', "\\\\").replace('"', "\\\"")
                                    );
                                    self.send_command("edid.set", Some(params));
                                }
                            }
                        } else {
                            self.settings.edid_profile = chosen.to_string();
                            crate::settings::save(&self.settings);
                            if running {
                                let params = format!("{{\"profile\":\"{}\"}}", chosen);
                                self.send_command("edid.set", Some(params));
                            }
                        }
                    }
                    if self.settings.edid_profile == "custom" {
                        widgets::stacked_field(ui, "Custom EDID path", |ui| {
                            let r = widgets::text_input(
                                ui,
                                &mut self.settings.edid_custom_path,
                                "/path/to/edid.bin",
                                ui.available_width(),
                                crate::theme::CONTROL_H,
                            );
                            if r.has_focus() {
                                self.text_input_focused = true;
                            }
                            if r.lost_focus() {
                                crate::settings::save(&self.settings);
                            }
                        });
                    }
                } else if has_edid_policy {
                    ui.add(
                        egui::Label::new(
                            RichText::new("EDID mode is managed in EDID & HANDSHAKE below.")
                                .size(12.0)
                                .color(colors::TEXT_DIM),
                        )
                        .wrap(),
                    );
                }
                // Aspect ratio.
                let aspect_items = [
                    "Auto (Native HDMI)",
                    "16:9 Anamorphic (RetroTINK / OSSC)",
                    "4:3 Retro",
                    "Stretch to Fill",
                ];
                let mut aidx = crate::settings::ASPECT_KEYS
                    .iter()
                    .position(|k| *k == self.settings.aspect_ratio)
                    .unwrap_or(0);
                let abefore = aidx;
                widgets::stacked_field(ui, "Aspect Ratio", |ui| {
                    widgets::combo(
                        ui,
                        "aspect",
                        aspect_items[aidx],
                        ui.available_width(),
                        &aspect_items,
                        &mut aidx,
                    );
                });
                if aidx != abefore {
                    let mode = crate::settings::ASPECT_KEYS[aidx];
                    self.settings.aspect_ratio = mode.to_string();
                    crate::settings::save(&self.settings);
                    if running {
                        let params = format!("{{\"mode\":\"{}\"}}", mode);
                        self.send_command("aspect.set", Some(params));
                    }
                }
                // Scaling mode.
                let scale_items = ["Aspect Fit (Bilinear)", "Integer Scale (Nearest)"];
                let mut sidx = crate::settings::SCALE_KEYS
                    .iter()
                    .position(|k| *k == self.settings.scale_mode)
                    .unwrap_or(0);
                let sbefore = sidx;
                widgets::stacked_field(ui, "Scaling Mode", |ui| {
                    widgets::combo(
                        ui,
                        "scale",
                        scale_items[sidx],
                        ui.available_width(),
                        &scale_items,
                        &mut sidx,
                    );
                });
                if sidx != sbefore {
                    let mode = crate::settings::SCALE_KEYS[sidx];
                    self.settings.scale_mode = mode.to_string();
                    crate::settings::save(&self.settings);
                    if running {
                        let params = format!("{{\"mode\":\"{}\"}}", mode);
                        self.send_command("scale.set", Some(params));
                    }
                }
                if has_hdr {
                    // HDR tonemap toggle.
                    let mut hdr = self.settings.hdr_tonemap;
                    if widgets::toggle_row(
                        ui,
                        "HDR → SDR Tonemapping",
                        "Hotkey H",
                        &mut hdr,
                        running,
                    ) {
                        self.settings.hdr_tonemap = hdr;
                        crate::settings::save(&self.settings);
                        let mode = if hdr { "auto" } else { "off" };
                        let params = format!("{{\"mode\":\"{}\"}}", mode);
                        self.send_command("hdr.set", Some(params));
                    }
                    // Exposure bias.
                    ui.horizontal(|ui| {
                        ui.label(crate::theme::field_label("Exposure Bias"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(crate::theme::numeric_value(&format!(
                                "{:+.1} EV",
                                self.settings.hdr_exposure
                            )));
                        });
                    });
                    let mut ev = self.settings.hdr_exposure as f32;
                    let ev_resp =
                        widgets::styled_slider(ui, &mut ev, -2.0..=2.0, ui.available_width(), 24.0);
                    if ev_resp.drag_stopped() || (ev_resp.changed() && !ev_resp.dragged()) {
                        let snapped = (ev * 10.0).round() as f64 / 10.0;
                        self.settings.hdr_exposure = snapped;
                        crate::settings::save(&self.settings);
                        if running {
                            let params = format!("{{\"exposure\":{:.1}}}", snapped);
                            self.send_command("hdr.exposure", Some(params));
                        }
                    } else if ev_resp.changed() {
                        self.settings.hdr_exposure = (ev * 10.0).round() as f64 / 10.0;
                    }
                    if widgets::styled_button(ui, "Reset", ButtonRole::Ghost, 36.0).clicked() {
                        self.settings.hdr_exposure = 0.0;
                        crate::settings::save(&self.settings);
                        if running {
                            self.send_command(
                                "hdr.exposure",
                                Some("{\"exposure\":0.0}".to_string()),
                            );
                        }
                    }
                }
            },
        );

        if has_framegen {
            // FRAME GENERATION.
            let (fg_ready, fg_color) = self.fg_ready_text(t);
            widgets::section_card_with_badge(
                ui,
                "FRAME GENERATION",
                colors::DOT_VIOLET,
                Some(("EXPERIMENTAL", colors::DOT_VIOLET)),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        widgets::status_dot(ui, fg_color);
                        ui.label(RichText::new(&fg_ready).size(11.0).color(fg_color));
                    });
                },
                |ui| {
                    ui.spacing_mut().item_spacing.y = crate::theme::FIELD_GAP;
                    // Engine backend.
                    let backend_items = [
                        "LSFG-VK (External, Beta)",
                        "EverLive Native (Vulkan Compute, Experimental)",
                    ];
                    let mut bidx = crate::settings::FG_BACKEND_KEYS
                        .iter()
                        .position(|k| *k == self.settings.fg_backend)
                        .unwrap_or(0);
                    let bbefore = bidx;
                    widgets::stacked_field(ui, "Engine", |ui| {
                        widgets::combo(
                            ui,
                            "fg_backend",
                            backend_items[bidx],
                            ui.available_width(),
                            &backend_items,
                            &mut bidx,
                        );
                    });
                    if bidx != bbefore {
                        let backend = crate::settings::FG_BACKEND_KEYS[bidx];
                        self.settings.fg_backend = backend.to_string();
                        crate::settings::save(&self.settings);
                        if running {
                            self.send_framegen_state();
                        }
                    }
                    // Multiplier.
                    let fg_items = [
                        "Off — Native Ultra-Low Latency",
                        "2× Frame Gen",
                        "3× Frame Gen",
                        "4× Frame Gen",
                    ];
                    let mut fidx = crate::settings::FRAMEGEN_KEYS
                        .iter()
                        .position(|k| *k == self.settings.framegen_mode)
                        .unwrap_or(0);
                    let fbefore = fidx;
                    widgets::stacked_field(ui, "Multiplier", |ui| {
                        widgets::combo(
                            ui,
                            "fg_mode",
                            fg_items[fidx],
                            ui.available_width(),
                            &fg_items,
                            &mut fidx,
                        );
                    });
                    if fidx != fbefore {
                        let mode = crate::settings::FRAMEGEN_KEYS[fidx];
                        self.settings.framegen_mode = mode.to_string();
                        if mode.len() == 2 && mode.ends_with('x') {
                            if let Ok(m) = mode[..1].parse::<i64>() {
                                self.settings.fg_multiplier = m;
                            }
                        }
                        crate::settings::save(&self.settings);
                        if running {
                            self.send_framegen_state();
                        }
                    }
                    let is_native = self.settings.fg_backend == "native";
                    // Toggles (applied live via framegen.set when the engine
                    // runs, and via the environment at launch).
                    let mut dedup = self.settings.fg_dedup;
                    if widgets::toggle_row(ui, "30 FPS Dedup (PS5 / PS4)", "", &mut dedup, true) {
                        self.settings.fg_dedup = dedup;
                        crate::settings::save(&self.settings);
                        if running {
                            self.send_framegen_state();
                        }
                    }
                    if !is_native {
                        // Flow scale (LSFG-VK).
                        let mut flow_pct = (self.settings.fg_flow_scale * 100.0).round() as f32;
                        ui.horizontal(|ui| {
                            ui.label(crate::theme::field_label("Flow Scale"));
                            let slider_w = (ui.available_width() - 42.0).max(80.0);
                            let resp = widgets::styled_slider(
                                ui,
                                &mut flow_pct,
                                50.0..=100.0,
                                slider_w,
                                24.0,
                            );
                            ui.label(crate::theme::numeric_value(&format!(
                                "{}%",
                                flow_pct.round() as i32
                            )));
                            if resp.changed() {
                                self.settings.fg_flow_scale =
                                    (flow_pct.round() as f64 / 100.0).clamp(0.5, 1.0);
                                crate::settings::save(&self.settings);
                                if running {
                                    self.send_framegen_state();
                                }
                            }
                        });
                        let mut perf = self.settings.fg_perf_mode;
                        if widgets::toggle_row(ui, "Performance Mode (LSFG)", "", &mut perf, true) {
                            self.settings.fg_perf_mode = perf;
                            crate::settings::save(&self.settings);
                            if running {
                                self.send_framegen_state();
                            }
                        }
                        let mut ll = self.settings.fg_low_latency;
                        if widgets::toggle_row(ui, "Low-Latency Swapchain (2×)", "", &mut ll, true)
                        {
                            self.settings.fg_low_latency = ll;
                            crate::settings::save(&self.settings);
                            if running {
                                self.send_framegen_state();
                            }
                        }
                    } else {
                        // HUD protection (EverLive Native).
                        let hud_items = [
                            "Auto Heuristic",
                            "Crosshair Guard",
                            "Bottom Subtitles",
                            "4 Corner Zones",
                            "Crosshair + Corners",
                        ];
                        let hud_keys = ["auto", "crosshair", "subtitles", "corners", "all"];
                        let mut hidx = hud_keys
                            .iter()
                            .position(|k| *k == self.settings.fg_hud_preset)
                            .unwrap_or(0);
                        let hbefore = hidx;
                        widgets::stacked_field(ui, "HUD Protection (Native)", |ui| {
                            widgets::combo(
                                ui,
                                "fg_hud",
                                hud_items[hidx],
                                ui.available_width(),
                                &hud_items,
                                &mut hidx,
                            );
                        });
                        if hidx != hbefore {
                            self.settings.fg_hud_preset = hud_keys[hidx].to_string();
                            crate::settings::save(&self.settings);
                            self.write_native_fg_live_cfg();
                        }
                    }
                },
            );
        }

        // AUDIO.
        widgets::section_card(
            ui,
            "AUDIO",
            colors::DOT_SKY,
            |_| {},
            |ui| {
                let audio_items = [
                    "Auto (HDMI Source)",
                    "Stereo (BS.775 Downmix)",
                    "5.1 Surround",
                    "7.1 Surround",
                ];
                let mut aidx = crate::settings::AUDIO_CHANNEL_KEYS
                    .iter()
                    .position(|k| *k == self.settings.audio_channels)
                    .unwrap_or(0);
                let abefore = aidx;
                widgets::stacked_field(ui, "Audio Layout", |ui| {
                    widgets::combo(
                        ui,
                        "audio_channels",
                        audio_items[aidx],
                        ui.available_width(),
                        &audio_items,
                        &mut aidx,
                    );
                });
                if aidx != abefore {
                    let mode = crate::settings::AUDIO_CHANNEL_KEYS[aidx];
                    self.settings.audio_channels = mode.to_string();
                    crate::settings::save(&self.settings);
                    if running {
                        let params = format!("{{\"mode\":\"{}\"}}", mode);
                        self.send_command("audio.channels.set", Some(params));
                    }
                }
            },
        );

        // ON-SCREEN OVERLAY.
        widgets::section_card(
            ui,
            "ON-SCREEN OVERLAY",
            colors::DOT_PINK,
            |_| {},
            |ui| {
                ui.spacing_mut().item_spacing.y = crate::theme::FIELD_GAP;
                let mut osd = self.settings.osd_enabled;
                if widgets::toggle_row(
                    ui,
                    "Show On-Screen Stats",
                    "Hotkeys Tab / O",
                    &mut osd,
                    true,
                ) {
                    self.settings.osd_enabled = osd;
                    crate::settings::save(&self.settings);
                    if running {
                        let params = format!("{{\"enabled\":{}}}", osd);
                        self.send_command("osd.set", Some(params));
                    }
                }
                let pos_items = ["Top", "Bottom"];
                let mut pidx = crate::settings::OSD_POSITIONS
                    .iter()
                    .position(|k| *k == self.settings.osd_position)
                    .unwrap_or(0);
                let pbefore = pidx;
                widgets::stacked_field(ui, "OSD Position", |ui| {
                    widgets::combo(
                        ui,
                        "osd_pos",
                        pos_items[pidx],
                        ui.available_width(),
                        &pos_items,
                        &mut pidx,
                    );
                });
                if pidx != pbefore {
                    let pos = crate::settings::OSD_POSITIONS[pidx];
                    self.settings.osd_position = pos.to_string();
                    crate::settings::save(&self.settings);
                    if running {
                        let params = format!("{{\"pos\":\"{}\"}}", pos);
                        self.send_command("osd.position.set", Some(params));
                    }
                }
                let mut qn = self.settings.quicknav_enabled;
                if widgets::toggle_row(
                    ui,
                    "Quick Navigation Bar (Auto-Hide)",
                    "Alt+Z toggles",
                    &mut qn,
                    true,
                ) {
                    self.settings.quicknav_enabled = qn;
                    crate::settings::save(&self.settings);
                    let connected = t.ok || self.engine.is_some();
                    let cinema = self.cinema;
                    self.sync_osd_mode(connected, cinema);
                }
                let mut qnfs = self.settings.quicknav_fs_only;
                if widgets::toggle_row(ui, "Quick Navigation: Fullscreen Only", "", &mut qnfs, true)
                {
                    self.settings.quicknav_fs_only = qnfs;
                    crate::settings::save(&self.settings);
                    let connected = t.ok || self.engine.is_some();
                    let cinema = self.cinema;
                    self.sync_osd_mode(connected, cinema);
                }
                let mut clean = self.settings.streamer_mode;
                if widgets::toggle_row(
                    ui,
                    "Clean Feed (Hide All Overlays)",
                    "Hides mouse cursor, HUD and overlays for clean recordings.",
                    &mut clean,
                    true,
                ) {
                    self.settings.streamer_mode = clean;
                    crate::settings::save(&self.settings);
                    let connected = t.ok || self.engine.is_some();
                    if connected {
                        let osd_on = !clean && self.settings.osd_enabled;
                        self.send_command("osd.set", Some(format!("{{\"enabled\":{}}}", osd_on)));
                    }
                    let cinema = self.cinema;
                    self.sync_osd_mode(connected, cinema);
                }
            },
        );

        // GC553G2 USB / HDMI 2.1 CONTROL (only when a GC553G2 is selected).
        let is_gc553g2 = self
            .selected_card()
            .is_some_and(|c| c.model_slug == crate::theme::MODEL_GC553G2);
        if is_gc553g2 {
            if let Some(rx) = &self.gc553g2_rx {
                if let Ok(res) = rx.try_recv() {
                    self.gc553g2_rx = None;
                    match res {
                        Ok(msg) => self.status_message = msg,
                        Err(st) => {
                            if let Some(h) = st.hdcp_detection {
                                self.gc553g2_hdcp = h;
                            }
                            if let Some(hdr) = st.hdr_to_sdr {
                                self.gc553g2_hdr_to_sdr = hdr;
                            }
                            self.gc553g2_status = Some(st);
                        }
                    }
                }
            }
            let mut query_clicked = false;
            widgets::section_card(
                ui,
                "GC553G2 USB / HDMI 2.1",
                colors::DOT_SKY,
                |ui| {
                    if widgets::styled_button(ui, "Query USB", ButtonRole::Ghost, 24.0).clicked() {
                        query_clicked = true;
                    }
                },
                |ui| {
                    ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                    if let Some(st) = &self.gc553g2_status {
                        if let Some(fw) = &st.firmware {
                            ui.label(crate::theme::kv_key(&format!("Firmware: {fw}")));
                        }
                        if let Some(tm) = &st.timing {
                            ui.label(crate::theme::kv_key(&format!(
                                "HDMI: {}x{} @ {:.2} Hz",
                                tm.width, tm.height, tm.refresh_hz
                            )));
                        }
                        if let Some(err) = &st.at_error {
                            ui.label(RichText::new(err).size(11.0).color(colors::WARN));
                        }
                    } else {
                        ui.label(crate::theme::hint_text(
                            "Click Query USB to inspect GC553G2 HDMI timing & firmware.",
                        ));
                    }
                    ui.horizontal(|ui| {
                        for mode in ["merge", "copy", "internal"] {
                            if widgets::styled_button(
                                ui,
                                &format!("EDID: {mode}"),
                                ButtonRole::Ghost,
                                26.0,
                            )
                            .clicked()
                            {
                                let m = mode.to_string();
                                let (tx, rx) = std::sync::mpsc::channel();
                                self.gc553g2_rx = Some(rx);
                                std::thread::spawn(move || {
                                    let msg = match everlive_uvc::gc553g2::set_edid_mode(&m) {
                                        Ok(()) => format!("GC553G2 EDID mode set to {m}"),
                                        Err(e) => format!("GC553G2 EDID error: {e}"),
                                    };
                                    let _ = tx.send(Ok(msg));
                                });
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        for preset in ["2.1-144", "2.1-120", "2.0"] {
                            if widgets::styled_button(ui, preset, ButtonRole::Ghost, 26.0).clicked()
                            {
                                let p = preset.to_string();
                                let (tx, rx) = std::sync::mpsc::channel();
                                self.gc553g2_rx = Some(rx);
                                std::thread::spawn(move || {
                                    let msg = match everlive_uvc::gc553g2::set_hdmi_preset(&p) {
                                        Ok(()) => format!("GC553G2 HDMI preset: {p}"),
                                        Err(e) => format!("GC553G2 preset error: {e}"),
                                    };
                                    let _ = tx.send(Ok(msg));
                                });
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if widgets::styled_button(
                            ui,
                            "144 Hz Descriptor",
                            ButtonRole::Primary,
                            26.0,
                        )
                        .clicked()
                        {
                            let (tx, rx) = std::sync::mpsc::channel();
                            self.gc553g2_rx = Some(rx);
                            std::thread::spawn(move || {
                                let msg = match everlive_uvc::gc553g2::set_descriptor_index(1) {
                                    Ok(()) => "GC553G2 switched to 120/144Hz USB descriptor".into(),
                                    Err(e) => format!("GC553G2 descriptor error: {e}"),
                                };
                                let _ = tx.send(Ok(msg));
                            });
                        }
                        if widgets::styled_button(ui, "60 Hz Descriptor", ButtonRole::Ghost, 26.0)
                            .clicked()
                        {
                            let (tx, rx) = std::sync::mpsc::channel();
                            self.gc553g2_rx = Some(rx);
                            std::thread::spawn(move || {
                                let msg = match everlive_uvc::gc553g2::set_descriptor_index(0) {
                                    Ok(()) => "GC553G2 restored to 60Hz USB descriptor".into(),
                                    Err(e) => format!("GC553G2 descriptor error: {e}"),
                                };
                                let _ = tx.send(Ok(msg));
                            });
                        }
                    });
                    let mut hdcp = self.gc553g2_hdcp;
                    if widgets::toggle_row(
                        ui,
                        "HDCP Detection",
                        "Enable or bypass HDCP handshake on the GC553G2 HDMI input",
                        &mut hdcp,
                        true,
                    ) {
                        self.gc553g2_hdcp = hdcp;
                        let (tx, rx) = std::sync::mpsc::channel();
                        self.gc553g2_rx = Some(rx);
                        std::thread::spawn(move || {
                            let msg = match everlive_uvc::gc553g2::set_hdcp_detection(hdcp) {
                                Ok(()) => format!(
                                    "GC553G2 HDCP detection {}",
                                    if hdcp { "enabled" } else { "disabled" }
                                ),
                                Err(e) => format!("GC553G2 HDCP error: {e}"),
                            };
                            let _ = tx.send(Ok(msg));
                        });
                    }
                    let mut hdr_to_sdr = self.gc553g2_hdr_to_sdr;
                    if widgets::toggle_row(
                        ui,
                        "HW HDR-to-SDR",
                        "Hardware tone-mapping on GC553G2 before USB transfer",
                        &mut hdr_to_sdr,
                        true,
                    ) {
                        self.gc553g2_hdr_to_sdr = hdr_to_sdr;
                        let (tx, rx) = std::sync::mpsc::channel();
                        self.gc553g2_rx = Some(rx);
                        std::thread::spawn(move || {
                            let msg = match everlive_uvc::gc553g2::set_hdr_to_sdr(hdr_to_sdr) {
                                Ok(()) => format!(
                                    "GC553G2 HW HDR-to-SDR {}",
                                    if hdr_to_sdr { "enabled" } else { "disabled" }
                                ),
                                Err(e) => format!("GC553G2 HDR-to-SDR error: {e}"),
                            };
                            let _ = tx.send(Ok(msg));
                        });
                    }
                },
            );
            if query_clicked {
                let (tx, rx) = std::sync::mpsc::channel();
                self.gc553g2_rx = Some(rx);
                std::thread::spawn(move || {
                    let st = everlive_uvc::gc553g2::query_device_status(true);
                    let _ = tx.send(Err(st));
                });
            }
        }
    }

    fn draw_tab_capture(&mut self, ui: &mut egui::Ui, t: &Telemetry) {
        let recording = self
            .recorder
            .as_mut()
            .map(|r| r.is_recording())
            .unwrap_or(false);
        let rec_status = if recording {
            self.recorder
                .as_ref()
                .map(|r| crate::recorder::format_duration(r.elapsed_seconds()))
                .unwrap_or_default()
        } else {
            "Standby".to_string()
        };

        // VIDEO RECORDING.
        widgets::section_card(
            ui,
            "VIDEO RECORDING",
            colors::DOT_RED,
            |ui| {
                let (dot_col, txt_col) = if recording {
                    (colors::DANGER, colors::DANGER)
                } else {
                    (colors::TEXT_DIM, colors::TEXT_MUTED)
                };
                ui.label(
                    RichText::new(&rec_status)
                        .size(11.5)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(txt_col),
                );
                widgets::status_dot(ui, dot_col);
            },
            |ui| {
                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                // Frame rate + format row.
                let row_total_w = ui.available_width();
                let gap = 12.0_f32;
                let fps_w = ((row_total_w - gap) * 0.62).floor();
                let fmt_w = (row_total_w - gap - fps_w).max(80.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    // Frame rate choices filtered to what the current
                    // signal/display can deliver (fps_options_for_refresh),
                    // falling back to the full REC_FPS_OPTIONS list.
                    let max_hz = if t.signal_locked && t.rate_hz > 0.0 {
                        t.rate_hz
                    } else {
                        0.0
                    };
                    let mut fps_options = crate::recorder::fps_options_for_refresh(max_hz);
                    if fps_options.len() <= 1 {
                        fps_options = vec![
                            crate::recorder::REC_FPS_OPTIONS[0],
                            crate::recorder::REC_FPS_OPTIONS[5],
                            crate::recorder::REC_FPS_OPTIONS[6],
                        ];
                    }
                    let fps_labels: Vec<&str> = fps_options.iter().map(|(l, _)| *l).collect();
                    let fps_keys: Vec<&str> = fps_options.iter().map(|(_, k)| *k).collect();
                    let mut fidx = fps_keys
                        .iter()
                        .position(|k| *k == self.settings.rec_fps)
                        .unwrap_or(0);
                    let fbefore = fidx;
                    widgets::stacked_field(ui, "Frame Rate", |ui| {
                        widgets::combo(
                            ui,
                            "rec_fps",
                            fps_labels[fidx],
                            fps_w,
                            &fps_labels,
                            &mut fidx,
                        );
                    });
                    if fidx != fbefore {
                        self.settings.rec_fps = fps_keys[fidx].to_string();
                        crate::settings::save(&self.settings);
                    }
                    let fmt_labels: Vec<&str> = crate::recorder::REC_FORMAT_OPTIONS
                        .iter()
                        .map(|(l, _)| *l)
                        .collect();
                    let fmt_keys: Vec<&str> = crate::recorder::REC_FORMAT_OPTIONS
                        .iter()
                        .map(|(_, k)| *k)
                        .collect();
                    let mut cidx = fmt_keys
                        .iter()
                        .position(|k| *k == self.settings.rec_format)
                        .unwrap_or(0);
                    let cbefore = cidx;
                    widgets::stacked_field(ui, "Format", |ui| {
                        widgets::combo(
                            ui,
                            "rec_format",
                            fmt_labels[cidx],
                            fmt_w,
                            &fmt_labels,
                            &mut cidx,
                        );
                    });
                    if cidx != cbefore {
                        self.settings.rec_format = fmt_keys[cidx].to_string();
                        crate::settings::save(&self.settings);
                    }
                });
                // Capture source.
                let src_labels: Vec<&str> = crate::recorder::REC_SOURCE_OPTIONS
                    .iter()
                    .map(|(l, _)| *l)
                    .collect();
                let src_keys: Vec<&str> = crate::recorder::REC_SOURCE_OPTIONS
                    .iter()
                    .map(|(_, k)| *k)
                    .collect();
                let mut sidx = src_keys
                    .iter()
                    .position(|k| *k == self.settings.rec_source)
                    .unwrap_or(0);
                let sbefore = sidx;
                widgets::stacked_field(ui, "Capture Source", |ui| {
                    widgets::combo(
                        ui,
                        "rec_source",
                        src_labels[sidx],
                        ui.available_width(),
                        &src_labels,
                        &mut sidx,
                    );
                });
                if sidx != sbefore {
                    self.settings.rec_source = src_keys[sidx].to_string();
                    crate::settings::save(&self.settings);
                }
                // Encoder.
                let enc_labels: Vec<&str> = crate::recorder::REC_ENCODER_OPTIONS
                    .iter()
                    .map(|(l, _)| *l)
                    .collect();
                let enc_keys: Vec<&str> = crate::recorder::REC_ENCODER_OPTIONS
                    .iter()
                    .map(|(_, k)| *k)
                    .collect();
                let mut eidx = enc_keys
                    .iter()
                    .position(|k| *k == self.settings.rec_encoder)
                    .unwrap_or(0);
                let ebefore = eidx;
                widgets::stacked_field(ui, "Encoder", |ui| {
                    widgets::combo(
                        ui,
                        "rec_encoder",
                        enc_labels[eidx],
                        ui.available_width(),
                        &enc_labels,
                        &mut eidx,
                    );
                });
                if eidx != ebefore {
                    self.settings.rec_encoder = enc_keys[eidx].to_string();
                    crate::settings::save(&self.settings);
                }
                // Audio track.
                let aud_labels: Vec<&str> = crate::recorder::REC_AUDIO_OPTIONS
                    .iter()
                    .map(|(l, _)| *l)
                    .collect();
                let aud_keys: Vec<&str> = crate::recorder::REC_AUDIO_OPTIONS
                    .iter()
                    .map(|(_, k)| *k)
                    .collect();
                let mut auidx = aud_keys
                    .iter()
                    .position(|k| *k == self.settings.rec_audio)
                    .unwrap_or(0);
                let ubefore = auidx;
                widgets::stacked_field(ui, "Audio Track", |ui| {
                    widgets::combo(
                        ui,
                        "rec_audio",
                        aud_labels[auidx],
                        ui.available_width(),
                        &aud_labels,
                        &mut auidx,
                    );
                });
                if auidx != ubefore {
                    self.settings.rec_audio = aud_keys[auidx].to_string();
                    crate::settings::save(&self.settings);
                }
                // Quality.
                let q_labels: Vec<&str> = crate::recorder::REC_QUALITY_OPTIONS
                    .iter()
                    .map(|(l, _)| *l)
                    .collect();
                let q_keys: Vec<&str> = crate::recorder::REC_QUALITY_OPTIONS
                    .iter()
                    .map(|(_, k)| *k)
                    .collect();
                let mut qidx = q_keys
                    .iter()
                    .position(|k| *k == self.settings.rec_quality)
                    .unwrap_or(0);
                let qbefore = qidx;
                widgets::stacked_field(ui, "Quality", |ui| {
                    widgets::combo(
                        ui,
                        "rec_quality",
                        q_labels[qidx],
                        ui.available_width(),
                        &q_labels,
                        &mut qidx,
                    );
                });
                if qidx != qbefore {
                    self.settings.rec_quality = q_keys[qidx].to_string();
                    crate::settings::save(&self.settings);
                }
                // Output folder (default ~/Videos/EverLive + inline Browse & Open Folder).
                if self.settings.rec_dir.trim().is_empty() {
                    self.settings.rec_dir = crate::settings::DEFAULT_REC_DIR.to_string();
                }
                widgets::stacked_field(ui, "Output Folder", |ui| {
                    let row_h = crate::theme::CONTROL_H;
                    let total_w = ui.available_width();
                    let browse_w = 88.0_f32;
                    let open_w = row_h;
                    let edit_w = (total_w - browse_w - open_w - 16.0).max(80.0);
                    ui.scope(|ui| {
                        ui.spacing_mut().interact_size.y = row_h;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let r = widgets::text_input(
                                ui,
                                &mut self.settings.rec_dir,
                                crate::settings::DEFAULT_REC_DIR,
                                edit_w,
                                row_h,
                            );
                            if r.has_focus() {
                                self.text_input_focused = true;
                            }
                            if r.lost_focus() {
                                if self.settings.rec_dir.trim().is_empty() {
                                    self.settings.rec_dir =
                                        crate::settings::DEFAULT_REC_DIR.to_string();
                                }
                                crate::settings::save(&self.settings);
                            }
                            ui.add_enabled_ui(self.browse_dir_rx.is_none(), |ui| {
                                if widgets::styled_button_exact(
                                    ui,
                                    "Browse…",
                                    ButtonRole::Ghost,
                                    browse_w,
                                    row_h,
                                )
                                .clicked()
                                {
                                    self.browse_recording_dir();
                                }
                            });
                            if widgets::icon_button_framed(
                                ui,
                                "folder",
                                row_h,
                                14.0,
                                "Open recordings folder",
                                colors::TEXT_MUTED,
                            )
                            .clicked()
                            {
                                self.open_recording_dir();
                            }
                        });
                    });
                });
                if recording {
                    if let Some(rec) = &self.recorder {
                        let f = egui::Frame::none()
                            .fill(colors::SURFACE_SUNKEN)
                            .stroke(Stroke::new(1.0_f32, colors::BORDER))
                            .rounding(8.0)
                            .inner_margin(egui::Margin::symmetric(10.0, 8.0));
                        f.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            ui.label(
                                RichText::new(format!(
                                    "● REC {}  {}",
                                    crate::recorder::format_duration(rec.elapsed_seconds()),
                                    crate::recorder::format_bytes(rec.file_size_bytes())
                                ))
                                .size(11.0)
                                .family(egui::FontFamily::Monospace)
                                .color(colors::TEXT_MUTED),
                            );
                            let name = rec
                                .output_path()
                                .and_then(|p| std::path::Path::new(p).file_name())
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default();
                            ui.add(
                                egui::Label::new(
                                    RichText::new(name)
                                        .size(11.5)
                                        .family(egui::FontFamily::Monospace)
                                        .color(colors::TEXT),
                                )
                                .wrap(),
                            );
                        });
                    }
                }
            },
        );

        // PICTURE-IN-PICTURE (PiP) — webcam overlay via everlive_camd.
        let mut refresh_pip = false;
        widgets::section_card(
            ui,
            "PICTURE-IN-PICTURE (PiP)",
            colors::DOT_BLUE,
            |ui| {
                if widgets::styled_button(ui, "Refresh", ButtonRole::Ghost, 24.0).clicked() {
                    refresh_pip = true;
                }
            },
            |ui| {
                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                let has_camd = crate::cam::resolve_camd_bin().is_some();
                let mut pip = self.pip_enabled;
                if widgets::toggle_row(ui, "Enable Overlay (PiP)", "", &mut pip, has_camd) {
                    if pip {
                        let dev = self
                            .pip_devices
                            .get(self.pip_device_idx)
                            .map(|d| d.path.as_str())
                            .unwrap_or("");
                        match crate::cam::CamBridge::start(dev, "/everlive_cam_v4l2_shm") {
                            Ok(bridge) => {
                                self.cam_bridge = Some(bridge);
                                self.pip_enabled = true;
                                self.status_message = "Webcam PiP bridge started".to_string();
                            }
                            Err(e) => {
                                self.pip_enabled = false;
                                self.status_message = format!("PiP start failed: {e}");
                            }
                        }
                    } else {
                        if let Some(mut mgr) = self.multi_mgr.take() {
                            mgr.stop_all();
                        }
                        if let Some(mut b) = self.cam_bridge.take() {
                            b.stop();
                        }
                        self.pip_enabled = false;
                        self.status_message = "Webcam PiP bridge stopped".to_string();
                    }
                }
                if !has_camd {
                    ui.add(
                        egui::Label::new(crate::theme::hint_text(
                            "everlive_camd not found: run `make rust` or `make cam`.",
                        ))
                        .wrap(),
                    );
                } else if self.pip_devices.is_empty() {
                    ui.add(
                        egui::Label::new(crate::theme::hint_text(
                            "No V4L2 webcam detected (click Refresh after plugging one in).",
                        ))
                        .wrap(),
                    );
                } else {
                    let labels: Vec<String> = self
                        .pip_devices
                        .iter()
                        .map(|d| format!("{} ({})", d.name, d.path))
                        .collect();
                    let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                    let mut idx = self.pip_device_idx.min(label_refs.len().saturating_sub(1));
                    let before = idx;
                    widgets::stacked_field(ui, "Webcam Device", |ui| {
                        widgets::combo(
                            ui,
                            "pip_cam_dev",
                            label_refs[idx],
                            ui.available_width(),
                            &label_refs,
                            &mut idx,
                        );
                    });
                    if idx != before {
                        self.pip_device_idx = idx;
                        if let Some(d) = self.pip_devices.get(idx) {
                            self.pip_controls = crate::cam::query_controls(&d.path);
                        }
                    }

                    let corners = ["tl", "tr", "bl", "br"];
                    let corner_labels = ["Top-Left", "Top-Right", "Bottom-Left", "Bottom-Right"];
                    let mut cidx = corners
                        .iter()
                        .position(|c| *c == self.pip_corner)
                        .unwrap_or(3);
                    let cbefore = cidx;
                    widgets::stacked_field(ui, "Corner", |ui| {
                        widgets::combo(
                            ui,
                            "pip_corner",
                            corner_labels[cidx],
                            ui.available_width(),
                            &corner_labels,
                            &mut cidx,
                        );
                    });
                    if cidx != cbefore {
                        self.pip_corner = corners[cidx].to_string();
                    }

                    let mut pct = self.pip_size_pct as i32;
                    widgets::stacked_field(ui, &format!("Size ({}%)", pct), |ui| {
                        if ui
                            .add(egui::Slider::new(&mut pct, 10..=45).show_value(false))
                            .changed()
                        {
                            self.pip_size_pct = pct as i64;
                        }
                    });

                    if !self.pip_controls.is_empty() {
                        egui::CollapsingHeader::new("Camera Controls")
                            .id_salt("pip_cam_controls")
                            .show(ui, |ui| {
                                let dev_path = self
                                    .pip_devices
                                    .get(self.pip_device_idx)
                                    .map(|d| d.path.clone())
                                    .unwrap_or_default();
                                for ctrl in &mut self.pip_controls {
                                    let mut val = ctrl.value;
                                    ui.horizontal(|ui| {
                                        ui.label(crate::theme::field_label(&ctrl.name));
                                        let resp = ui.add(
                                            egui::Slider::new(&mut val, ctrl.min..=ctrl.max)
                                                .step_by(ctrl.step as f64),
                                        );
                                        if resp.changed() {
                                            ctrl.value = val;
                                            let _ =
                                                crate::cam::set_control(&dev_path, ctrl.id, val);
                                        }
                                    });
                                }
                                if widgets::styled_button(
                                    ui,
                                    "Reset Defaults",
                                    ButtonRole::Ghost,
                                    24.0,
                                )
                                .clicked()
                                {
                                    let n = crate::cam::reset_controls_to_defaults(
                                        &dev_path,
                                        &mut self.pip_controls,
                                    );
                                    self.status_message =
                                        format!("Reset {n} camera control(s) to defaults");
                                }
                            });
                    }
                }
            },
        );
        if refresh_pip {
            self.pip_devices = crate::cam::enumerate_webcams();
            self.pip_device_idx = 0;
            self.pip_controls = self
                .pip_devices
                .first()
                .map(|d| crate::cam::query_controls(&d.path))
                .unwrap_or_default();
        }
    }

    fn draw_tab_integrations(&mut self, ui: &mut egui::Ui) {
        if self.frame_nr % 300 == 0 {
            self.refresh_integrations();
        }
        let mut refresh_clicked = false;

        // INTEGRATIONS STATUS.
        widgets::section_card(
            ui,
            "INTEGRATIONS STATUS",
            colors::DOT_MINT,
            |ui| {
                if widgets::icon_button(
                    ui,
                    "rotate",
                    24.0,
                    12.0,
                    "Re-check integration status",
                    colors::TEXT_MUTED,
                )
                .clicked()
                {
                    refresh_clicked = true;
                }
            },
            |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let rows = std::mem::take(&mut self.integrations);
                for row in &rows {
                    let f = egui::Frame::none()
                        .fill(colors::SURFACE_SUNKEN)
                        .stroke(Stroke::new(1.0_f32, colors::BORDER))
                        .rounding(8.0)
                        .inner_margin(egui::Margin::symmetric(12.0, 8.0));
                    f.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(row.name)
                                        .size(13.0)
                                        .family(egui::FontFamily::Name(
                                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                                        ))
                                        .color(colors::TEXT),
                                );
                                ui.add(
                                    egui::Label::new(crate::theme::hint_text(&row.detail)).wrap(),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (text, tn) = match row.tone {
                                    "active" => ("OK", "active"),
                                    "warn" => ("Check", "warn"),
                                    _ => ("Idle", "idle"),
                                };
                                widgets::status_chip(ui, text, tone(tn), 24.0);
                            });
                        });
                    });
                }
                self.integrations = rows;
            },
        );
        if refresh_clicked {
            self.refresh_integrations();
        }

        // OBS STUDIO SETUP.
        widgets::section_card(
            ui,
            "OBS STUDIO SETUP",
            colors::DOT_SKY,
            |_| {},
            |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                let obs_installed = crate::recorder::which("obs").is_some();
                ui.add(
                    egui::Label::new(crate::theme::hint_text(if obs_installed {
                        "OBS Studio detected."
                    } else {
                        "Checking OBS installation…"
                    }))
                    .wrap(),
                );
                let snippet = self.obs_snippet();
                let f = egui::Frame::none()
                    .fill(colors::SURFACE_SUNKEN)
                    .stroke(Stroke::new(1.0_f32, colors::BORDER))
                    .rounding(8.0)
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0));
                f.show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&snippet)
                                .size(11.0)
                                .family(egui::FontFamily::Monospace)
                                .color(colors::TEXT),
                        )
                        .wrap(),
                    );
                });
                let col_w = ((ui.available_width() - 8.0) * 0.5).max(60.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::styled_button_exact(
                            ui,
                            "Copy Snippet",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            ui.ctx().copy_text(snippet.clone());
                            self.status_message = "OBS snippet copied to the clipboard".to_string();
                        }
                        if widgets::styled_button_exact(
                            ui,
                            "Create Shortcut",
                            ButtonRole::Primary,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            match self.create_obs_shortcut(&snippet) {
                                Ok(path) => {
                                    self.status_message = format!("Shortcut written to {}", path);
                                }
                                Err(e) => {
                                    self.status_message =
                                        format!("Failed to create shortcut: {}", e);
                                }
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::styled_button_exact(
                            ui,
                            "docs/OBS.md",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(
                                "https://github.com/everlite/everlive/blob/main/docs/OBS.md",
                            ));
                        }
                        if widgets::styled_button_exact(
                            ui,
                            "Troubleshooting",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            self.show_diagnostics = true;
                        }
                    });
                });
            },
        );

        // VIRTUAL CAMERA & AUDIO ROUTING.
        widgets::section_card(
            ui,
            "VIRTUAL CAMERA & AUDIO ROUTING",
            colors::DOT_MINT,
            |_| {},
            |ui| {
                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                let mut tap = self.settings.audio_tap;
                if widgets::toggle_row(ui, "Virtual Audio Track (PipeWire)", "", &mut tap, true) {
                    self.settings.audio_tap = tap;
                    crate::settings::save(&self.settings);
                    self.refresh_integrations();
                }
                if self.settings.audio_tap {
                    ui.horizontal(|ui| {
                        if widgets::styled_button(
                            ui,
                            "Link PipeWire Audio (pw-link)",
                            ButtonRole::Ghost,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            let out = std::process::Command::new("pw-link")
                                .arg("-o")
                                .stdin(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .output();
                            match out {
                                Ok(o) if o.status.success() => {
                                    let txt = String::from_utf8_lossy(&o.stdout);
                                    let count = txt
                                        .lines()
                                        .filter(|l| l.contains("everlive"))
                                        .count();
                                    self.status_message = if count > 0 {
                                        format!("PipeWire: {} EverLive port(s) active", count)
                                    } else {
                                        "PipeWire: start capture with Virtual Audio Track to expose ports".to_string()
                                    };
                                }
                                _ => {
                                    self.status_message =
                                        "pw-link not found (install pipewire-utils)".to_string();
                                }
                            }
                        }
                    });
                }
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = crate::theme::TOGGLE_ROW_H;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let mut v4l2 = self.settings.v4l2_loopback;
                        if widgets::toggle_row(ui, "Legacy V4L2 Loopback", "", &mut v4l2, true) {
                            self.settings.v4l2_loopback = v4l2;
                            crate::settings::save(&self.settings);
                            self.refresh_integrations();
                        }
                        // legacyBadge.
                        let f = egui::Frame::none()
                            .fill(Color32::from_rgb(0x2A, 0x2A, 0x33))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x4A, 0x44, 0x36)))
                            .rounding(crate::theme::SEGMENT_RADIUS)
                            .inner_margin(egui::Margin::symmetric(7.0, 1.0));
                        f.show(ui, |ui| {
                            ui.label(
                                RichText::new("Legacy")
                                    .size(10.0)
                                    .family(egui::FontFamily::Name(
                                        crate::theme::FONT_SANS_SEMIBOLD.into(),
                                    ))
                                    .color(Color32::from_rgb(0xC9, 0xA9, 0x6B)),
                            );
                        });
                    });
                });
                ui.add(
                egui::Label::new(crate::theme::hint_text(
                    "The virtual camera and audio track let OBS/Discord capture EverLive output without a capture card loopback.",
                ))
                .wrap(),
            );
            },
        );

        // PRELOAD APP LAUNCHERS.
        widgets::section_card(
            ui,
            "PRELOAD APP LAUNCHERS",
            colors::DOT_MINT,
            |_| {},
            |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.add(
                egui::Label::new(crate::theme::hint_text(
                    "Create per-app LD_PRELOAD launchers for OBS, Discord, and browsers (never set session-wide).",
                ))
                .wrap(),
            );
                if widgets::styled_button_full_width(
                    ui,
                    "Manage App Shortcuts…",
                    ButtonRole::Ghost,
                    crate::theme::CONTROL_H,
                )
                .clicked()
                {
                    self.show_shortcuts_mgr = true;
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.shortcut_apps_rx = Some(rx);
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::integrations::find_camera_apps());
                    });
                }
            },
        );
    }

    fn draw_tab_system(&mut self, ui: &mut egui::Ui, t: &Telemetry) {
        let running = t.ok || self.engine.is_some();

        // HARDWARE RGB LED.
        widgets::section_card(
            ui,
            "HARDWARE RGB LED",
            colors::DOT_PINK,
            |_| {},
            |ui| {
                let led_items = [
                    "Off (Dark)",
                    "Blue",
                    "Green",
                    "Red",
                    "Cyan",
                    "Magenta",
                    "Yellow",
                    "White",
                    "Rainbow Wave (Multi-Zone)",
                    "Spectrum Cycle (Breathing)",
                ];
                let led_dots = [
                    Color32::from_rgb(0x47, 0x55, 0x69),
                    Color32::from_rgb(0x3B, 0x82, 0xF6),
                    Color32::from_rgb(0x22, 0xC5, 0x5E),
                    Color32::from_rgb(0xEF, 0x44, 0x44),
                    Color32::from_rgb(0x06, 0xB6, 0xD4),
                    Color32::from_rgb(0xD9, 0x46, 0xEF),
                    Color32::from_rgb(0xFA, 0xCC, 0x15),
                    Color32::from_rgb(0xF8, 0xFA, 0xFC),
                    Color32::from_rgb(0xA8, 0x55, 0xF7),
                    Color32::from_rgb(0x22, 0xD3, 0xEE),
                ];
                let mut idx = self.ctrl_led_mode.clamp(0, 9) as usize;
                let before = idx;
                widgets::stacked_field(ui, "Card RGB LED", |ui| {
                    widgets::combo_with_dots(
                        ui,
                        "led_mode",
                        led_items[idx],
                        ui.available_width(),
                        &led_items,
                        &led_dots,
                        &mut idx,
                    );
                });
                if idx != before {
                    let mode = idx as i64;
                    if running {
                        match mode {
                            8 => {
                                self.send_command(
                                    "led.mode.set",
                                    Some("{\"mode\":\"wave\"}".to_string()),
                                );
                            }
                            9 => {
                                self.send_command(
                                    "led.mode.set",
                                    Some("{\"mode\":\"rainbow\"}".to_string()),
                                );
                            }
                            _ => {
                                let (r, g, b) = led_mode_rgb(mode);
                                let params = format!("{{\"r\":{},\"g\":{},\"b\":{}}}", r, g, b);
                                self.send_command("led.set", Some(params));
                            }
                        }
                    }
                    self.ctrl_led_mode = mode;
                    self.settings.led_mode = mode;
                    crate::settings::save(&self.settings);
                }
            },
        );

        // WINDOW & STARTUP.
        widgets::section_card(
            ui,
            "WINDOW & STARTUP",
            colors::DOT_SKY,
            |_| {},
            |ui| {
                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                let mut vsync = self.settings.vsync;
                if widgets::toggle_row(ui, "VSync (Display Pacing)", "", &mut vsync, true) {
                    self.settings.vsync = vsync;
                    crate::settings::save(&self.settings);
                }
                let mut fs = self.settings.fullscreen;
                if widgets::toggle_row(
                    ui,
                    "Fullscreen on Launch",
                    "F / F11 or double-click the stage",
                    &mut fs,
                    true,
                ) {
                    self.settings.fullscreen = fs;
                    crate::settings::save(&self.settings);
                }
                let mut autostart = self.settings.autostart;
                if widgets::toggle_row(ui, "Auto-start Stream on Launch", "", &mut autostart, true)
                {
                    self.settings.autostart = autostart;
                    crate::settings::save(&self.settings);
                }
                let mut tray = self.settings.minimize_to_tray;
                if widgets::toggle_row(ui, "Close to System Tray", "", &mut tray, true) {
                    self.settings.minimize_to_tray = tray;
                    crate::settings::save(&self.settings);
                }
                let mut rm = self.settings.reduced_motion;
                if widgets::toggle_row(
                    ui,
                    "Reduced Motion",
                    "Disable animated transitions on switches and overlays.",
                    &mut rm,
                    true,
                ) {
                    self.settings.reduced_motion = rm;
                    crate::settings::save(&self.settings);
                }
            },
        );

        // BACKGROUND SERVICE (hidden for USB/UVC cards).
        let is_usb_card = self.selected_card().map(|c| c.is_usb).unwrap_or(false);
        if !is_usb_card {
            widgets::section_card(
                ui,
                "BACKGROUND SERVICE",
                colors::DOT_MINT,
                |_| {},
                |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let st = self.service_status.clone();
                    let dot = match st.tone() {
                        "live" => colors::MINT,
                        "idle" => colors::WARN,
                        _ => colors::TEXT_DIM,
                    };
                    let label_color = match st.tone() {
                        "live" => colors::MINT,
                        "idle" => colors::WARN,
                        _ => colors::TEXT_DIM,
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        widgets::status_dot(ui, dot);
                        ui.label(
                            RichText::new(st.label())
                                .size(13.5)
                                .family(egui::FontFamily::Name(
                                    crate::theme::FONT_SANS_SEMIBOLD.into(),
                                ))
                                .color(label_color),
                        );
                    });
                    if !st.detail.is_empty() {
                        ui.add(egui::Label::new(crate::theme::hint_text(&st.detail)).wrap());
                    }

                    if !st.systemd_available {
                        ui.add(
                            egui::Label::new(crate::theme::hint_text(
                                "systemctl --user is unavailable in this session.",
                            ))
                            .wrap(),
                        );
                    } else if !st.installed {
                        let btn_text = if self.service_busy {
                            "Installing…"
                        } else {
                            "Install Background Service"
                        };
                        let resp = ui
                            .add_enabled_ui(!self.service_busy, |ui| {
                                widgets::styled_button_full_width(
                                    ui,
                                    btn_text,
                                    ButtonRole::Primary,
                                    crate::theme::CONTROL_H,
                                )
                            })
                            .inner;
                        if resp.clicked() {
                            match crate::service::find_service_exec() {
                                Some(exec) => {
                                    self.dispatch_service_action("Installing…", move || {
                                        crate::service::install(&exec)
                                    });
                                }
                                None => {
                                    self.status_message =
                                        "everlive-service was not found; reinstall EverLive first."
                                            .to_string();
                                }
                            }
                        }
                    } else {
                        let (toggle_text, toggle_role) =
                            if self.service_busy && !self.service_action_label.is_empty() {
                                (
                                    self.service_action_label.as_str(),
                                    if st.active {
                                        ButtonRole::LaunchStop
                                    } else {
                                        ButtonRole::Primary
                                    },
                                )
                            } else if st.active {
                                ("Stop Service", ButtonRole::LaunchStop)
                            } else {
                                ("Start Service", ButtonRole::Primary)
                            };
                        let toggle_resp = ui
                            .add_enabled_ui(!self.service_busy, |ui| {
                                widgets::styled_button_full_width(
                                    ui,
                                    toggle_text,
                                    toggle_role,
                                    crate::theme::CONTROL_H,
                                )
                            })
                            .inner;
                        if toggle_resp.clicked() {
                            if st.active {
                                self.dispatch_service_action("Stopping…", crate::service::stop);
                            } else if self.engine.is_some() {
                                self.status_message =
                                    "Stop the local engine first — the background service needs exclusive access to the card."
                                        .to_string();
                            } else {
                                self.dispatch_service_action("Starting…", crate::service::start);
                            }
                        }

                        let mut autostart = st.enabled;
                        if widgets::toggle_row(
                            ui,
                            "Start at Login",
                            "Enable or disable the background capture service at user login.",
                            &mut autostart,
                            !self.service_busy,
                        ) {
                            let label = if autostart {
                                "Enabling…"
                            } else {
                                "Disabling…"
                            };
                            self.dispatch_service_action(label, move || {
                                crate::service::set_enabled(autostart)
                            });
                        }

                        let mut v4l2 = self.service_cfg.v4l2_enabled;
                        if widgets::toggle_row(
                            ui,
                            "Publish to /dev/video10",
                            "Pass --v4l2 /dev/video10 to the background engine when available.",
                            &mut v4l2,
                            !self.service_busy,
                        ) {
                            self.service_cfg.v4l2_enabled = v4l2;
                            let cfg = self.service_cfg.clone();
                            let was_active = st.active;
                            self.dispatch_service_action("Applying…", move || {
                                crate::service::write_config(&cfg)?;
                                if was_active {
                                    crate::service::restart()?;
                                    Ok("Service config updated and restarted.".to_string())
                                } else {
                                    Ok("Service config updated.".to_string())
                                }
                            });
                        }

                        let supports_audio_tap = self
                            .selected_card()
                            .map(|c| c.model_slug == crate::theme::MODEL_GC573)
                            .unwrap_or(false);
                        if supports_audio_tap {
                            let mut tap = self.service_cfg.audio_tap;
                            if widgets::toggle_row(
                                ui,
                                "Virtual Audio Track",
                                "Publish clean HDMI audio to the PipeWire source for OBS.",
                                &mut tap,
                                !self.service_busy,
                            ) {
                                self.service_cfg.audio_tap = tap;
                                let cfg = self.service_cfg.clone();
                                let was_active = st.active;
                                self.dispatch_service_action("Applying…", move || {
                                    crate::service::write_config(&cfg)?;
                                    if was_active {
                                        crate::service::restart()?;
                                        Ok("Service config updated and restarted.".to_string())
                                    } else {
                                        Ok("Service config updated.".to_string())
                                    }
                                });
                            }
                        }

                        let col_w = ((ui.available_width() - 8.0) * 0.5).max(60.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if widgets::styled_button_exact(
                                ui,
                                "View Logs",
                                ButtonRole::Ghost,
                                col_w,
                                crate::theme::CONTROL_H,
                            )
                            .clicked()
                            {
                                self.show_service_logs = true;
                                self.fetch_service_logs();
                            }

                            let can_uninstall = !self.service_busy && st.user_owned;
                            let mut uninstall_resp = ui
                                .add_enabled_ui(can_uninstall, |ui| {
                                    widgets::styled_button_exact(
                                        ui,
                                        "Uninstall",
                                        ButtonRole::DangerGhost,
                                        col_w,
                                        crate::theme::CONTROL_H,
                                    )
                                })
                                .inner;
                            if !st.user_owned {
                                uninstall_resp = uninstall_resp.on_disabled_hover_text(
                                    "Package-owned unit — remove via your package manager",
                                );
                            }
                            if uninstall_resp.clicked() {
                                self.dispatch_service_action(
                                    "Uninstalling…",
                                    crate::service::uninstall,
                                );
                            }
                        });
                    }
                },
            );
        }

        // DIAGNOSTICS & HELP.
        widgets::section_card(
            ui,
            "DIAGNOSTICS & HELP",
            colors::DOT_VIOLET,
            |_| {},
            |ui| {
                let col_w = ((ui.available_width() - 8.0) * 0.5).max(60.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::styled_button_exact(
                            ui,
                            "Keyboard Shortcuts",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            self.show_shortcuts = true;
                        }
                        if widgets::styled_button_exact(
                            ui,
                            "Copy Diagnostic Report",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            let report = self.build_diagnostic_report(t);
                            ui.ctx().copy_text(report);
                            self.status_message =
                                "Diagnostic report copied to the clipboard".to_string();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::styled_button_exact(
                            ui,
                            "Run Diagnostics",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            self.start_doctor();
                        }
                        if widgets::styled_button_exact(
                            ui,
                            "Setup Wizard",
                            ButtonRole::Ghost,
                            col_w,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            self.show_diagnostics = true;
                        }
                    });
                });
            },
        );
    }

    /// Pinned EDID & HANDSHAKE card (edidCard), rendered inside the
    /// bottom-right slot beside Telemetry Deck.
    fn draw_edid_card(&mut self, ui: &mut egui::Ui, t: &Telemetry) {
        let running = t.ok || self.engine.is_some();
        let avail = ui.available_rect_before_wrap();
        let card_h = avail
            .height()
            .clamp(128.0, crate::theme::TELEMETRY_DECK_HEIGHT);
        let card_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), card_h));
        ui.allocate_exact_size(card_rect.size(), Sense::hover());
        widgets::paint_framed_rect(
            ui.painter(),
            card_rect,
            crate::theme::RADIUS,
            colors::SURFACE,
            colors::BORDER,
        );
        let inner = card_rect.shrink2(Vec2::new(16.0, 14.0));
        ui.allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(inner)
                .id_salt("edid_handshake_card"),
            |ui| {
                ui.set_clip_rect(inner);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.horizontal(|ui| {
                    ui.label(crate::theme::section_title("EDID & HANDSHAKE"));
                });
                let uses_edid_policy = self
                    .selected_card()
                    .map(|c| c.uses_edid_policy())
                    .unwrap_or(false);
                if uses_edid_policy {
                    let mut idx = if t.ok && !t.edid.is_empty() {
                        if t.edid == "copy" {
                            1
                        } else {
                            0
                        }
                    } else if self.settings.duo_edid_bridge {
                        0
                    } else {
                        1
                    };
                    if widgets::segmented(
                        ui,
                        &["Bridge EDID", "Downstream Copy"],
                        &mut idx,
                        crate::theme::CONTROL_H,
                        true,
                        12.5,
                    ) {
                        self.settings.duo_edid_bridge = idx == 0;
                        crate::settings::save(&self.settings);
                        if running {
                            let mode = if idx == 0 { "default" } else { "copy" };
                            let params = format!("{{\"mode\":\"{}\"}}", mode);
                            self.send_command("edid.set", Some(params));
                        }
                    }
                } else {
                    let mode_label = edid_profile_label(&self.settings.edid_profile);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Mode: {}", mode_label))
                                .size(13.0)
                                .color(colors::TEXT_DIM),
                        )
                        .wrap(),
                    );
                }
                if widgets::styled_button_full_width(
                    ui,
                    "Pulse HPD",
                    ButtonRole::Ghost,
                    crate::theme::CONTROL_H,
                )
                .clicked()
                {
                    if running {
                        self.send_command("hotplug", Some("{\"pulse\":true}".to_string()));
                        self.status_message = "HPD pulse sent".to_string();
                    } else {
                        self.status_message = "Start the engine first".to_string();
                    }
                }
            },
        );
    }

    // ------------------------------------------------------------------
    // Dialogs
    // ------------------------------------------------------------------

    fn window_frame() -> egui::Frame {
        egui::Frame::none()
            .fill(colors::SURFACE)
            .stroke(Stroke::NONE)
            .rounding(crate::theme::RADIUS)
            .inner_margin(egui::Margin::symmetric(20.0, 18.0))
            .shadow(egui::Shadow {
                offset: Vec2::new(0.0, 8.0),
                blur: 24.0,
                spread: 0.0,
                color: Color32::from_black_alpha(120),
            })
    }

    fn finish_modal_frame(ctx: &egui::Context, rect: Rect) {
        let fg = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("everlive_modal_borders"),
        ));
        widgets::stroke_framed_rect(&fg, rect, crate::theme::RADIUS, colors::BORDER_STRONG);
        widgets::push_stage_occluder(ctx, rect, crate::theme::RADIUS);
    }

    /// Render the darkened full-Hub backdrop scrim and any open centered modal.
    fn draw_modals(&mut self, ctx: &egui::Context, was_modal_open: bool) {
        if !self.any_modal_open() {
            return;
        }
        let screen = ctx.screen_rect();
        let mut scrim_clicked = false;
        egui::Area::new(egui::Id::new("everlive_modal_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(155));
                if was_modal_open && resp.clicked() {
                    scrim_clicked = true;
                }
            });

        self.draw_shortcuts_window(ctx);
        self.draw_shortcuts_mgr_window(ctx);
        self.draw_checklist_window(ctx);
        self.draw_doctor_window(ctx);
        self.draw_service_logs_window(ctx);
        self.draw_settings_window(ctx);
        self.draw_about_window(ctx);

        if scrim_clicked {
            self.close_top_modal();
        }
    }

    /// Keyboard shortcuts dialog (viewer_dialogs.py _open_shortcuts_dialog):
    /// centered, non-collapsible modal with a single bottom Close button.
    fn draw_shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts {
            return;
        }
        let mut close = false;
        let resp = egui::Window::new("EverLive Keyboard Shortcuts")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Foreground)
            .frame(Self::window_frame())
            .fixed_size(Vec2::new(560.0, 0.0))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new("Keyboard Shortcuts")
                        .size(16.5)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_EXTRABOLD.into(),
                        ))
                        .color(colors::TEXT),
                );
                ui.add(
                    egui::Label::new(crate::theme::hint_text(
                        "Hub shortcuts work while EverLive has focus. Engine-window keys work when the video window has focus.",
                    ))
                    .wrap(),
                );
                ui.add_space(4.0);
                ui.label(crate::theme::section_title("HUB"));
                shortcut_grid(ui, HUB_SHORTCUTS);
                ui.add_space(4.0);
                ui.label(crate::theme::section_title("ENGINE WINDOW"));
                shortcut_grid(ui, ENGINE_SHORTCUTS);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::styled_button(
                        ui,
                        "Run Diagnostics",
                        ButtonRole::Ghost,
                        crate::theme::CONTROL_H,
                    )
                    .clicked()
                    {
                        close = true;
                        self.start_doctor();
                    }
                    if widgets::styled_button(
                        ui,
                        "Setup Wizard",
                        ButtonRole::Ghost,
                        crate::theme::CONTROL_H,
                    )
                    .clicked()
                    {
                        close = true;
                        self.show_diagnostics = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(
                            ui,
                            "Close",
                            ButtonRole::Default,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if let Some(r) = resp {
            Self::finish_modal_frame(ctx, r.response.rect);
        }
        if close {
            self.show_shortcuts = false;
        }
    }

    /// First-run checklist dialog (viewer_dialogs.py onboarding wizard).
    fn draw_shortcuts_mgr_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.shortcut_apps_rx {
            if let Ok(apps) = rx.try_recv() {
                self.shortcut_apps = apps;
                self.shortcut_apps_rx = None;
            }
        }
        if !self.show_shortcuts_mgr {
            return;
        }
        let (preload_lib, shm_name) = self
            .selected_card()
            .and_then(|c| crate::cardmedia::card_media(&c.model_slug))
            .map(|m| (m.preload_library.clone(), m.shm_name.clone()))
            .unwrap_or_else(|| {
                (
                    "libgc573-v4l2.so".to_string(),
                    "/gc573_v4l2_shm".to_string(),
                )
            });
        let resolved_lib = crate::engine::resolve_sibling_lib(&preload_lib)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| preload_lib.clone());

        let mut close = false;
        let resp = egui::Window::new("Manage App Shortcuts")
            .id(egui::Id::new("everlive_shortcuts_mgr_modal"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(600.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.horizontal(|ui| {
                    ui.label(crate::theme::hint_text(
                        "Create per-app LD_PRELOAD launchers in ~/.local/share/applications.",
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(ui, "Refresh", ButtonRole::Ghost, 28.0).clicked()
                        {
                            let (tx, rx) = std::sync::mpsc::channel();
                            self.shortcut_apps_rx = Some(rx);
                            std::thread::spawn(move || {
                                let _ = tx.send(crate::integrations::find_camera_apps());
                            });
                        }
                        if widgets::styled_button(ui, "Test Camera", ButtonRole::Ghost, 28.0)
                            .clicked()
                        {
                            match crate::integrations::test_camera(&resolved_lib, &shm_name) {
                                Ok(msg) | Err(msg) => self.status_message = msg,
                            }
                        }
                    });
                });

                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        if self.shortcut_apps_rx.is_some() && self.shortcut_apps.is_empty() {
                            ui.label(crate::theme::hint_text("Scanning installed applications…"));
                        } else if self.shortcut_apps.is_empty() {
                            ui.label(crate::theme::hint_text(
                                "No known camera/streaming apps found.",
                            ));
                        } else {
                            let mut changed_idx: Option<(usize, bool)> = None;
                            for (i, app) in self.shortcut_apps.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} ({})",
                                            app.name, app.source_kind
                                        ))
                                        .size(13.0)
                                        .color(colors::TEXT),
                                    );
                                    let badge = if app.shortcut_installed {
                                        "Installed"
                                    } else {
                                        "Not installed"
                                    };
                                    let tone_col = if app.shortcut_installed {
                                        colors::MINT
                                    } else {
                                        colors::TEXT_MUTED
                                    };
                                    ui.label(RichText::new(badge).size(11.0).color(tone_col));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if app.shortcut_installed {
                                            if widgets::styled_button(
                                                ui,
                                                "Remove",
                                                ButtonRole::LaunchStop,
                                                26.0,
                                            )
                                            .clicked()
                                            {
                                                changed_idx = Some((i, false));
                                            }
                                        } else if widgets::styled_button(
                                            ui,
                                            "Create",
                                            ButtonRole::Primary,
                                            26.0,
                                        )
                                        .clicked()
                                        {
                                            changed_idx = Some((i, true));
                                        }
                                        if widgets::styled_button(
                                            ui,
                                            "Copy",
                                            ButtonRole::Ghost,
                                            26.0,
                                        )
                                        .clicked()
                                        {
                                            let cmd = crate::integrations::launch_command_for(
                                                app,
                                                &resolved_lib,
                                                &shm_name,
                                            );
                                            ui.ctx().copy_text(cmd);
                                            self.status_message =
                                                format!("Copied launch command for {}", app.name);
                                        }
                                    });
                                });
                                ui.separator();
                            }
                            if let Some((i, create)) = changed_idx {
                                if let Some(user_dir) = crate::integrations::user_applications_dir()
                                {
                                    let app = &mut self.shortcut_apps[i];
                                    if create {
                                        match crate::integrations::create_launcher(
                                            app,
                                            &resolved_lib,
                                            &shm_name,
                                            &user_dir,
                                        ) {
                                            Ok(p) => {
                                                app.shortcut_installed = true;
                                                self.status_message =
                                                    format!("Created {}", p.display());
                                            }
                                            Err(e) => self.status_message = e,
                                        }
                                    } else {
                                        match crate::integrations::remove_launcher(app, &user_dir) {
                                            Ok(()) => {
                                                app.shortcut_installed = false;
                                                self.status_message =
                                                    format!("Removed shortcut for {}", app.name);
                                            }
                                            Err(e) => self.status_message = e,
                                        }
                                    }
                                }
                            }
                        }
                    });

                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(ui, "Close", ButtonRole::Ghost, 32.0).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if let Some(inner) = resp {
            widgets::push_stage_occluder(ctx, inner.response.rect, crate::theme::RADIUS);
        }
        if close {
            self.show_shortcuts_mgr = false;
        }
    }

    fn draw_checklist_window(&mut self, ctx: &egui::Context) {
        if !self.show_diagnostics {
            return;
        }
        let mut close = false;
        let resp = egui::Window::new("EverLive First-Run Setup Wizard — Checklist")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Foreground)
            .frame(Self::window_frame())
            .fixed_size(Vec2::new(700.0, 0.0))
            .show(ctx, |ui| {
                let state = self.compute_onboarding_state();
                let done = state.steps.iter().filter(|s| s.status == "done").count();
                let total = state.steps.len();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(
                        RichText::new("First-Run Checklist")
                            .size(16.0)
                            .family(egui::FontFamily::Name(
                                crate::theme::FONT_SANS_SEMIBOLD.into(),
                            ))
                            .color(colors::TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let all_done = done == total && total > 0;
                        let any_action = state.steps.iter().any(|s| s.status == "action");
                        let tn = if all_done {
                            "active"
                        } else if any_action {
                            "warn"
                        } else {
                            "idle"
                        };
                        widgets::status_chip(ui, &format!("{} / {} Ready", done, total), tone(tn), 24.0);
                    });
                });
                ui.add(
                    egui::Label::new(crate::theme::hint_text(
                        "Complete these 6 checks to go from fresh hardware to live capture and recording.",
                    ))
                    .wrap(),
                );
                ui.add_space(4.0);
                // Missing-engine recovery card (describe_missing_engine).
                let card = self.selected_card().cloned();
                if let Some(c) = &card {
                    if !crate::engine::resolve_engine_bin(&c.model_slug).is_file() {
                        let bin = crate::theme::engine_bin_name(&c.model_slug);
                        let info = crate::onboarding::describe_missing_engine(
                            bin,
                            "",
                            &c.model_slug,
                            None,
                        );
                        let f = egui::Frame::none()
                            .fill(colors::SURFACE)
                            .stroke(Stroke::new(1.0_f32, colors::DANGER_BORDER))
                            .rounding(8.0)
                            .inner_margin(egui::Margin::same(12.0));
                        f.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.label(
                                RichText::new(format!("[{}] {}", info.kind, info.title))
                                    .size(14.0)
                                    .family(egui::FontFamily::Name(
                                        crate::theme::FONT_SANS_SEMIBOLD.into(),
                                    ))
                                    .color(colors::DANGER),
                            );
                            ui.add(egui::Label::new(crate::theme::hint_text(&info.summary)).wrap());
                            ui.add(egui::Label::new(crate::theme::hint_text(&info.fix_note)).wrap());
                            let f2 = egui::Frame::none()
                                .fill(colors::KBD_BG)
                                .stroke(Stroke::new(1.0_f32, colors::BORDER))
                                .rounding(crate::theme::SEGMENT_RADIUS)
                                .inner_margin(egui::Margin::symmetric(8.0, 4.0));
                            f2.show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&info.fix_command)
                                            .size(11.5)
                                            .family(egui::FontFamily::Monospace)
                                            .color(colors::TEXT),
                                    )
                                    .wrap(),
                                );
                            });
                            for path in info.searched_paths.iter().take(5) {
                                ui.label(
                                    RichText::new(path)
                                        .size(11.0)
                                        .family(egui::FontFamily::Monospace)
                                        .color(colors::TEXT_DIM),
                                );
                            }
                        });
                        ui.add_space(4.0);
                    }
                }
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let steps = state.steps.clone();
                        let primary = state.primary_step.clone();
                        for st in &steps {
                            self.draw_step_card(ui, st, st.key == primary);
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    match self.selected_driver_setup_need() {
                        crate::onboarding::DriverSetupKind::UsbPermissions => {
                            let lbl = if self.setup_system_running {
                                "Installing…"
                            } else {
                                "Install USB Permissions"
                            };
                            if ui
                                .add_enabled_ui(!self.setup_system_running, |ui| {
                                    widgets::styled_button(ui, lbl, ButtonRole::Primary, 36.0)
                                })
                                .inner
                                .clicked()
                            {
                                self.run_driver_setup();
                            }
                        }
                        crate::onboarding::DriverSetupKind::PcieDriver { .. } => {
                            let lbl = if self.setup_system_running {
                                "Installing…"
                            } else {
                                "Install PCIe Driver Support"
                            };
                            if ui
                                .add_enabled_ui(!self.setup_system_running, |ui| {
                                    widgets::styled_button(ui, lbl, ButtonRole::Primary, 36.0)
                                })
                                .inner
                                .clicked()
                            {
                                self.run_driver_setup();
                            }
                        }
                        crate::onboarding::DriverSetupKind::None => {}
                    }
                    if widgets::styled_button(ui, "Run Diagnostics", ButtonRole::Ghost, 36.0).clicked() {
                        self.start_doctor();
                    }
                    if widgets::styled_button(ui, "Copy Diagnostics", ButtonRole::Ghost, 36.0).clicked() {
                        let t = self
                            .telemetry
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        let report = self.build_diagnostic_report(&t);
                        ui.ctx().copy_text(report);
                        self.status_message = "Diagnostics copied to the clipboard".to_string();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(
                            ui,
                            "Close",
                            ButtonRole::Ghost,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                        if widgets::styled_button(
                            ui,
                            "Mark Setup Complete",
                            ButtonRole::Primary,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            self.settings.onboarding_completed = true;
                            self.settings.onboarding_dismissed = true;
                            crate::settings::save(&self.settings);
                            close = true;
                        }
                    });
                });
            });
        if let Some(r) = resp {
            Self::finish_modal_frame(ctx, r.response.rect);
        }
        if close {
            self.show_diagnostics = false;
        }
    }

    fn draw_step_card(
        &mut self,
        ui: &mut egui::Ui,
        st: &crate::onboarding::OnboardingStep,
        is_primary: bool,
    ) {
        let border = match st.status {
            "action" => colors::WARN_BORDER,
            "done" => colors::MINT_BORDER,
            _ => colors::BORDER,
        };
        let frame = egui::Frame::none()
            .fill(colors::SURFACE)
            .stroke(Stroke::new(1.0_f32, border))
            .rounding(8.0)
            .inner_margin(egui::Margin::symmetric(12.0, 9.0));
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                // Badge (fixed width 72).
                let (badge, tn) = match st.status {
                    "done" => ("Pass", "active"),
                    "action" => ("Fail", "warn"),
                    _ => ("Todo", "idle"),
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(72.0, 24.0),
                    Layout::centered_and_justified(Direction::TopDown),
                    |ui| {
                        widgets::status_chip(ui, badge, tone(tn), 24.0);
                    },
                );
                // Text column.
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.set_max_width((ui.available_width() - 150.0).max(120.0));
                    ui.label(
                        RichText::new(&st.title)
                            .size(14.0)
                            .family(egui::FontFamily::Name(
                                crate::theme::FONT_SANS_SEMIBOLD.into(),
                            ))
                            .color(colors::TEXT),
                    );
                    ui.add(egui::Label::new(crate::theme::hint_text(&st.detail)).wrap());
                    if !st.fix.is_empty() && st.status != "done" {
                        ui.add(
                            egui::Label::new(crate::theme::hint_text(&format!("Fix: {}", st.fix)))
                                .wrap(),
                        );
                    }
                    if !st.command.is_empty() {
                        let f = egui::Frame::none()
                            .fill(colors::KBD_BG)
                            .stroke(Stroke::new(1.0_f32, colors::BORDER))
                            .rounding(crate::theme::SEGMENT_RADIUS)
                            .inner_margin(egui::Margin::symmetric(8.0, 4.0));
                        f.show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&st.command)
                                        .size(11.5)
                                        .family(egui::FontFamily::Monospace)
                                        .color(colors::TEXT),
                                )
                                .wrap(),
                            );
                        });
                    }
                });
                // Action button.
                let label = match st.key {
                    "detect" => "Re-Detect",
                    "bind" => {
                        if self.bind_running {
                            "Binding…"
                        } else {
                            "Bind"
                        }
                    }
                    "engine" => "Start Engine",
                    "capture_node" => "Check Node",
                    "audio" => "Test Audio",
                    "record_test" => "Record Test",
                    _ => "Run",
                };
                let role = if is_primary && st.status != "done" {
                    ButtonRole::Primary
                } else {
                    ButtonRole::Ghost
                };
                let enabled = st.key != "bind" || !self.bind_running;
                ui.allocate_ui_with_layout(
                    Vec2::new(144.0, 36.0),
                    Layout::centered_and_justified(Direction::TopDown),
                    |ui| {
                        ui.add_enabled_ui(enabled, |ui| {
                            if widgets::styled_button(ui, label, role, 36.0).clicked() {
                                match st.key {
                                    "detect" => self.rescan(),
                                    "bind" => self.bind_selected_card(),
                                    "engine" => self.launch_selected(false),
                                    "capture_node" => {
                                        let t = self
                                            .telemetry
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .clone();
                                        self.status_message = if t.v4l2_path.is_empty() {
                                            "No capture node published yet".to_string()
                                        } else {
                                            format!("Capture node: {}", t.v4l2_path)
                                        };
                                    }
                                    "audio" => {
                                        let t = self
                                            .telemetry
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .clone();
                                        self.status_message = format!(
                                            "Audio: {} {} Hz {}ch",
                                            t.audio_state, t.audio_rate_hz, t.audio_channels
                                        );
                                    }
                                    "record_test" => self.toggle_recording(),
                                    _ => {}
                                }
                            }
                        });
                    },
                );
            });
        });
    }

    /// `everlive-ctl doctor` dialog.
    fn start_doctor(&mut self) {
        self.show_doctor = true;
        if self.doctor_running {
            return;
        }
        self.doctor_running = true;
        self.doctor_output.clear();
        let (tx, rx) = std::sync::mpsc::channel();
        self.doctor_rx = Some(rx);
        std::thread::spawn(move || {
            let out = match find_ctl_bin() {
                Some(b) => std::process::Command::new(b)
                    .args(["doctor", "--verbose"])
                    .stdin(std::process::Stdio::null())
                    .output()
                    .map(|o| {
                        format!(
                            "{}{}",
                            String::from_utf8_lossy(&o.stdout),
                            String::from_utf8_lossy(&o.stderr)
                        )
                    })
                    .unwrap_or_else(|e| format!("failed to run everlive-ctl: {}", e)),
                None => "everlive-ctl not found in PATH or next to the Hub binary".to_string(),
            };
            let _ = tx.send(out);
        });
    }

    fn draw_doctor_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.doctor_rx {
            match rx.try_recv() {
                Ok(text) => {
                    self.doctor_output = text;
                    self.doctor_rx = None;
                    self.doctor_running = false;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.doctor_rx = None;
                    self.doctor_running = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(200));
                }
            }
        }
        if !self.show_doctor {
            return;
        }
        let mut close = false;
        let resp = egui::Window::new("EverLive Diagnostics (everlive-ctl doctor)")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Foreground)
            .frame(Self::window_frame())
            .fixed_size(Vec2::new(680.0, 0.0))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("EverLive Diagnostics")
                        .size(16.0)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(colors::TEXT),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(380.0)
                    .show(ui, |ui| {
                        let text = if self.doctor_running {
                            "Running everlive-ctl doctor --verbose…".to_string()
                        } else {
                            self.doctor_output.clone()
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(text)
                                    .size(11.5)
                                    .family(egui::FontFamily::Monospace)
                                    .color(colors::TEXT),
                            )
                            .wrap(),
                        );
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(
                            ui,
                            "Close",
                            ButtonRole::Default,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                        if !self.doctor_running
                            && widgets::styled_button(
                                ui,
                                "Copy Report",
                                ButtonRole::Ghost,
                                crate::theme::CONTROL_H,
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(self.doctor_output.clone());
                            self.status_message =
                                "Doctor output copied to the clipboard".to_string();
                        }
                    });
                });
            });
        if let Some(r) = resp {
            Self::finish_modal_frame(ctx, r.response.rect);
        }
        if close {
            self.show_doctor = false;
        }
    }

    fn draw_service_logs_window(&mut self, ctx: &egui::Context) {
        if !self.show_service_logs {
            return;
        }
        let mut close = false;
        let resp = egui::Window::new("EverLive Background Service Logs")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Foreground)
            .frame(Self::window_frame())
            .fixed_size(Vec2::new(680.0, 0.0))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("EverLive Background Service Logs")
                        .size(16.0)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(colors::TEXT),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(380.0)
                    .show(ui, |ui| {
                        let text = if self.service_logs_loading && self.service_logs_text.is_empty()
                        {
                            "Loading journalctl --user -u everlive.service…".to_string()
                        } else {
                            self.service_logs_text.clone()
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(text)
                                    .size(11.5)
                                    .family(egui::FontFamily::Monospace)
                                    .color(colors::TEXT),
                            )
                            .wrap(),
                        );
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(
                            ui,
                            "Close",
                            ButtonRole::Default,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                        if widgets::styled_button(
                            ui,
                            "Copy",
                            ButtonRole::Ghost,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            ui.ctx().copy_text(self.service_logs_text.clone());
                            self.status_message =
                                "Service logs copied to the clipboard".to_string();
                        }
                        let refresh_resp = ui
                            .add_enabled_ui(!self.service_logs_loading, |ui| {
                                widgets::styled_button(
                                    ui,
                                    if self.service_logs_loading {
                                        "Refreshing…"
                                    } else {
                                        "Refresh"
                                    },
                                    ButtonRole::Ghost,
                                    crate::theme::CONTROL_H,
                                )
                            })
                            .inner;
                        if refresh_resp.clicked() {
                            self.fetch_service_logs();
                        }
                    });
                });
            });
        if let Some(r) = resp {
            Self::finish_modal_frame(ctx, r.response.rect);
        }
        if close {
            self.show_service_logs = false;
        }
    }

    /// Hub settings dialog (themed; most live controls now live in the
    /// inspector tabs like the Python Hub).
    fn draw_settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut close = false;
        let resp = egui::Window::new("Hub Settings")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Foreground)
            .frame(Self::window_frame())
            .fixed_size(Vec2::new(460.0, 0.0))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Hub Settings")
                        .size(16.0)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(colors::TEXT),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(520.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                        widgets::section_card(
                            ui,
                            "PRESENTATION",
                            colors::DOT_SKY,
                            |_| {},
                            |ui| {
                                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                                let mut v4l2 = self.settings.v4l2_loopback;
                                if widgets::toggle_row(
                                    ui,
                                    "V4L2 loopback output",
                                    "",
                                    &mut v4l2,
                                    true,
                                ) {
                                    self.settings.v4l2_loopback = v4l2;
                                }
                                let mut tray = self.settings.minimize_to_tray;
                                if widgets::toggle_row(ui, "Minimize to tray", "", &mut tray, true)
                                {
                                    self.settings.minimize_to_tray = tray;
                                }
                                let mut idx = if self.settings.ui_mode == "advanced" {
                                    1
                                } else {
                                    0
                                };
                                widgets::stacked_field(ui, "UI mode", |ui| {
                                    widgets::combo(
                                        ui,
                                        "settings_ui_mode",
                                        ["Simple", "Advanced"][idx],
                                        ui.available_width(),
                                        &["Simple", "Advanced"],
                                        &mut idx,
                                    );
                                });
                                self.settings.ui_mode =
                                    if idx == 1 { "advanced" } else { "simple" }.to_string();
                            },
                        );
                        widgets::section_card(
                            ui,
                            "FRAMEGEN DEFAULTS",
                            colors::DOT_VIOLET,
                            |_| {},
                            |ui| {
                                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                                let hud_items = [
                                    "Auto Heuristic",
                                    "Crosshair Guard",
                                    "Bottom Subtitles",
                                    "4 Corner Zones",
                                    "Crosshair + Corners",
                                ];
                                let hud_keys = ["auto", "crosshair", "subtitles", "corners", "all"];
                                let mut hidx = hud_keys
                                    .iter()
                                    .position(|k| *k == self.settings.fg_hud_preset)
                                    .unwrap_or(0);
                                widgets::stacked_field(ui, "HUD preset", |ui| {
                                    widgets::combo(
                                        ui,
                                        "settings_fg_hud",
                                        hud_items[hidx],
                                        ui.available_width(),
                                        &hud_items,
                                        &mut hidx,
                                    );
                                });
                                self.settings.fg_hud_preset = hud_keys[hidx].to_string();
                                let mut dedup = self.settings.fg_dedup;
                                if widgets::toggle_row(
                                    ui,
                                    "Frame dedup (30to60)",
                                    "",
                                    &mut dedup,
                                    true,
                                ) {
                                    self.settings.fg_dedup = dedup;
                                }
                                let mut perf = self.settings.fg_perf_mode;
                                if widgets::toggle_row(ui, "Performance mode", "", &mut perf, true)
                                {
                                    self.settings.fg_perf_mode = perf;
                                }
                                let mut ll = self.settings.fg_low_latency;
                                if widgets::toggle_row(ui, "Low latency", "", &mut ll, true) {
                                    self.settings.fg_low_latency = ll;
                                }
                                ui.horizontal(|ui| {
                                    ui.label(crate::theme::field_label("Flow scale"));
                                    let mut fs = self.settings.fg_flow_scale as f32;
                                    let slider_w = (ui.available_width() - 42.0).max(80.0);
                                    let resp = widgets::styled_slider(
                                        ui,
                                        &mut fs,
                                        0.5..=1.0,
                                        slider_w,
                                        24.0,
                                    );
                                    if resp.changed() {
                                        self.settings.fg_flow_scale =
                                            ((fs * 20.0).round() as f64 / 20.0).clamp(0.5, 1.0);
                                    }
                                    ui.label(crate::theme::numeric_value(&format!(
                                        "{:.0}%",
                                        self.settings.fg_flow_scale * 100.0
                                    )));
                                });
                            },
                        );
                        widgets::section_card(
                            ui,
                            "EDID",
                            colors::DOT_SKY,
                            |_| {},
                            |ui| {
                                ui.spacing_mut().item_spacing.y = crate::theme::CARD_GAP;
                                let edid_items = [
                                    "Default (4K60 / 1440p120)",
                                    "Force 1440p @ 120 Hz",
                                    "Force 1080p @ 240 Hz",
                                    "Load Custom EDID (.bin)...",
                                ];
                                let edid_keys = ["default", "1440p120", "1080p240", "custom"];
                                let mut idx = edid_keys
                                    .iter()
                                    .position(|k| *k == self.settings.edid_profile)
                                    .unwrap_or(0);
                                widgets::stacked_field(ui, "Profile", |ui| {
                                    widgets::combo(
                                        ui,
                                        "settings_edid",
                                        edid_items[idx],
                                        ui.available_width(),
                                        &edid_items,
                                        &mut idx,
                                    );
                                });
                                self.settings.edid_profile = edid_keys[idx].to_string();
                                if self.settings.edid_profile == "custom" {
                                    widgets::stacked_field(ui, "Custom EDID path", |ui| {
                                        let r = widgets::text_input(
                                            ui,
                                            &mut self.settings.edid_custom_path,
                                            "/path/to/edid.bin",
                                            ui.available_width(),
                                            crate::theme::CONTROL_H,
                                        );
                                        if r.has_focus() {
                                            self.text_input_focused = true;
                                        }
                                    });
                                }
                            },
                        );
                        ui.add_space(4.0);
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::styled_button(
                        ui,
                        "Save Settings",
                        ButtonRole::Primary,
                        crate::theme::CONTROL_H,
                    )
                    .clicked()
                    {
                        crate::settings::save(&self.settings);
                        self.status_message = "Settings saved".to_string();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(
                            ui,
                            "Close",
                            ButtonRole::Default,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if let Some(r) = resp {
            Self::finish_modal_frame(ctx, r.response.rect);
        }
        if close {
            self.show_settings = false;
            crate::settings::save(&self.settings);
        }
    }

    /// About dialog.
    fn draw_about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut close = false;
        let resp = egui::Window::new("About EverLive")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .order(egui::Order::Foreground)
            .frame(Self::window_frame())
            .fixed_size(Vec2::new(460.0, 0.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if let Some(tex) = &self.logo {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(48.0)));
                    }
                    ui.vertical(|ui| {
                        ui.label(crate::theme::logo_title("EVERLIVE"));
                        ui.label(crate::theme::logo_version(&format!(
                            "v{} — native Rust Hub (eframe/egui)",
                            env!("CARGO_PKG_VERSION")
                        )));
                    });
                });
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(crate::theme::hint_text(
                        "Strangler-fig port of the Python/PySide6 Hub; wire-, SHM- and settings-compatible with the C engines and the Python Hub.",
                    ))
                    .wrap(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::styled_button(
                        ui,
                        "Keyboard Shortcuts",
                        ButtonRole::Ghost,
                        crate::theme::CONTROL_H,
                    )
                    .clicked()
                    {
                        close = true;
                        self.show_shortcuts = true;
                    }
                    if widgets::styled_button(
                        ui,
                        "Hub Settings",
                        ButtonRole::Ghost,
                        crate::theme::CONTROL_H,
                    )
                    .clicked()
                    {
                        close = true;
                        self.show_settings = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::styled_button(
                            ui,
                            "Close",
                            ButtonRole::Default,
                            crate::theme::CONTROL_H,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if let Some(r) = resp {
            Self::finish_modal_frame(ctx, r.response.rect);
        }
        if close {
            self.show_about = false;
        }
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    fn resolved_recording_dir(&self) -> String {
        let trimmed = self.settings.rec_dir.trim();
        if trimmed.is_empty() {
            crate::recorder::default_recording_dir()
        } else {
            crate::recorder::expand_home(trimmed)
        }
    }

    fn browse_recording_dir(&mut self) {
        if self.browse_dir_rx.is_some() {
            return;
        }
        let current = self.resolved_recording_dir();
        let (tx, rx) = std::sync::mpsc::channel();
        self.browse_dir_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&current);
            if let Some(zenity) = crate::recorder::which("zenity") {
                let mut arg = current.clone();
                if !arg.ends_with('/') {
                    arg.push('/');
                }
                let out = std::process::Command::new(zenity)
                    .args([
                        "--file-selection",
                        "--directory",
                        "--title",
                        "Select Recording Output Folder",
                        "--filename",
                        &arg,
                    ])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output();
                let res = match out {
                    Ok(o) if o.status.success() => {
                        let chosen = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        if chosen.is_empty() {
                            Ok(None)
                        } else {
                            Ok(Some(chosen))
                        }
                    }
                    Ok(_) => Ok(None),
                    Err(e) => Err(format!("Folder picker failed: {}", e)),
                };
                let _ = tx.send(res);
                return;
            }
            if let Some(kdialog) = crate::recorder::which("kdialog") {
                let out = std::process::Command::new(kdialog)
                    .args([
                        "--getexistingdirectory",
                        &current,
                        "--title",
                        "Select Recording Output Folder",
                    ])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output();
                let res = match out {
                    Ok(o) if o.status.success() => {
                        let chosen = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        if chosen.is_empty() {
                            Ok(None)
                        } else {
                            Ok(Some(chosen))
                        }
                    }
                    Ok(_) => Ok(None),
                    Err(e) => Err(format!("Folder picker failed: {}", e)),
                };
                let _ = tx.send(res);
                return;
            }
            let _ = std::process::Command::new("xdg-open")
                .arg(&current)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            let _ = tx.send(Err(
                "Install zenity or kdialog to browse folders; opened current folder".to_string(),
            ));
        });
    }

    fn open_recording_dir(&mut self) {
        let dir = self.resolved_recording_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status_message = format!("Failed to create folder {}: {}", dir, e);
            return;
        }
        match std::process::Command::new("xdg-open")
            .arg(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(_) => {
                self.status_message = format!("Opened {}", dir);
            }
            Err(e) => {
                self.status_message = format!("Failed to open folder {}: {}", dir, e);
            }
        }
    }

    fn obs_snippet(&self) -> String {
        format_obs_snippet(self.selected_card())
    }

    fn create_obs_shortcut(&self, snippet: &str) -> Result<String, String> {
        let home = std::env::var("HOME").map_err(|_| "HOME not set".to_string())?;
        let dir = std::path::Path::new(&home)
            .join(".local")
            .join("share")
            .join("applications");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("everlive-obs.desktop");
        let exec_line = snippet
            .lines()
            .find(|l| l.contains("LD_PRELOAD"))
            .unwrap_or("obs")
            .trim()
            .to_string();
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=EverLive OBS\nComment=OBS with the EverLive preload camera\nExec=env {}\nTerminal=false\nCategories=AudioVideo;\n",
            exec_line
        );
        std::fs::write(&path, content).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().to_string())
    }

    fn build_diagnostic_report(&self, t: &Telemetry) -> String {
        let card = self.selected_card();
        let model = card
            .map(|c| c.display_name.clone())
            .unwrap_or_else(|| "—".to_string());
        fn fmt(v: &str) -> &str {
            if v.is_empty() {
                "—"
            } else {
                v
            }
        }
        format!(
            "EverLive Diagnostic Report\nVersion: {}\nCard: {}\nEngine: {}\nIPC: {}\nSignal: {}\nFormat: {} @ {:.2}\nAudio: {}\nFrame generation: {} x{} ({})\nScaling: {}\nHDR tonemap: {}\nExposure: {:+.1} EV\nOSD: {} ({})\nVideo node: {}\n",
            env!("CARGO_PKG_VERSION"),
            model,
            if t.ok { "userspace VFIO" } else { "not running" },
            if t.ok { "connected" } else { "disconnected" },
            if t.signal_locked { "locked" } else { "no signal" },
            if t.width > 0 {
                format!("{}x{}", t.width, t.height)
            } else {
                "—".to_string()
            },
            t.rate_hz,
            fmt(&t.audio_layout),
            fmt(&t.fg_mode),
            t.fg_multiplier,
            fmt(&t.fg_backend),
            fmt(&t.scale),
            if self.settings.hdr_tonemap { "on" } else { "off" },
            self.settings.hdr_exposure,
            if self.settings.osd_enabled { "on" } else { "off" },
            fmt(&self.settings.osd_position),
            fmt(&t.v4l2_path),
        )
    }
}

// ---------------------------------------------------------------------------
// Small painting helpers
// ---------------------------------------------------------------------------

fn frame_budget_ms(running: bool, t: &Telemetry) -> f64 {
    if running && t.ok && t.signal_locked && t.fps >= 1.0 && t.rate_hz >= 1.0 {
        1000.0 / t.rate_hz
    } else {
        16.7
    }
}

fn card_status_dot_color(card: &HubCard, live: bool) -> Color32 {
    if live || card.is_usb || card.is_vfio_bound {
        colors::MINT
    } else {
        colors::TEXT_DIM
    }
}

fn format_obs_snippet(card: Option<&HubCard>) -> String {
    if card.is_some_and(|c| c.is_usb) {
        return "# USB UVC — add Video Capture Device (V4L2) directly in OBS".to_string();
    }
    let slug = card.map(|c| c.model_slug.as_str()).unwrap_or("gc573");
    let media =
        crate::cardmedia::card_media(slug).or_else(|| crate::cardmedia::card_media("gc573"));
    let Some(m) = media else {
        return "LD_PRELOAD=libgc573-v4l2.so EVERLIVE_SHM=/gc573_v4l2_shm obs\n# OBS V4L2: /dev/video63"
            .to_string();
    };
    let lib = crate::cardmedia::find_preload_library(slug, &m.preload_library, &m.engine_dir)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| m.preload_library.clone());
    let shm = m.shm_name.as_str();
    if m.preload_nodes.len() > 1 {
        format!(
            "LD_PRELOAD={} EVERLIVE_SHM={} obs\n# OBS V4L2: {} (HDMI 1) or {} (HDMI 2)",
            lib, shm, m.preload_nodes[0], m.preload_nodes[1]
        )
    } else {
        format!(
            "LD_PRELOAD={} EVERLIVE_SHM={} obs\n# OBS V4L2: {}",
            lib,
            shm,
            m.format_preload_nodes()
        )
    }
}

fn tone(name: &str) -> (Color32, Color32, Color32) {
    match name {
        "active" | "live" => colors::TONE_ACTIVE,
        "warn" => colors::TONE_WARN,
        "danger" => colors::TONE_DANGER,
        "accent" => colors::TONE_ACCENT,
        _ => colors::TONE_IDLE,
    }
}

fn metric_bar(
    ui: &mut egui::Ui,
    label: &str,
    value_text: &str,
    frac: f32,
    bar_w: f32,
    color: Color32,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.allocate_ui_with_layout(
            Vec2::new(bar_w, 16.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(label)
                        .size(11.5)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(colors::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(value_text)
                            .size(11.5)
                            .family(egui::FontFamily::Monospace)
                            .color(colors::TEXT),
                    );
                });
            },
        );
        let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 5.0), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 2.5, colors::SURFACE_HOVER);
        if frac > 0.0 {
            let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
            p.rect_filled(fill, 2.5, color);
        }
    });
}

fn perf_orb(
    ui: &mut egui::Ui,
    label: &str,
    frac: f32,
    value_override: Option<&str>,
    color: Color32,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
        let p = ui.painter_at(rect);
        let c = rect.center();
        let r = 19.5_f32;
        p.circle_stroke(c, r, Stroke::new(3.2_f32, colors::BORDER_STRONG));
        if frac > 0.0 {
            let steps = 32;
            let n = ((frac * steps as f32).round() as usize).max(1);
            for i in 0..n {
                let a0 = -std::f32::consts::FRAC_PI_2
                    + (i as f32 / steps as f32) * std::f32::consts::TAU;
                let a1 = -std::f32::consts::FRAC_PI_2
                    + ((i + 1) as f32 / steps as f32) * std::f32::consts::TAU;
                p.line_segment(
                    [
                        egui::pos2(c.x + r * a0.cos(), c.y + r * a0.sin()),
                        egui::pos2(c.x + r * a1.cos(), c.y + r * a1.sin()),
                    ],
                    Stroke::new(3.2_f32, color),
                );
            }
        }
        let val_text = value_override
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{:.0}%", frac * 100.0));
        p.text(
            c,
            egui::Align2::CENTER_CENTER,
            val_text,
            egui::FontId::new(11.5, egui::FontFamily::Monospace),
            colors::TEXT,
        );
        ui.allocate_ui_with_layout(
            Vec2::new(46.0, 14.0),
            Layout::centered_and_justified(Direction::TopDown),
            |ui| {
                ui.label(
                    RichText::new(label)
                        .size(10.5)
                        .family(egui::FontFamily::Name(
                            crate::theme::FONT_SANS_SEMIBOLD.into(),
                        ))
                        .color(colors::TEXT_MUTED),
                );
            },
        );
    });
}

fn edid_profile_label(key: &str) -> &'static str {
    match key {
        "default" => "Default (4K60 / 1440p120)",
        "1440p120" => "Force 1440p @ 120 Hz",
        "1080p240" => "Force 1080p @ 240 Hz",
        "custom" => "Custom EDID",
        _ => "Default (4K60 / 1440p120)",
    }
}

/// LED mode -> (r, g, b) for led.set (viewer_audio.py LED_RGB_VALUES).
fn led_mode_rgb(mode: i64) -> (i64, i64, i64) {
    match mode {
        0 => (0, 0, 0),
        1 => (0, 0, 255),
        2 => (0, 255, 0),
        3 => (255, 0, 0),
        4 => (0, 204, 255),
        5 => (255, 0, 255),
        6 => (255, 255, 0),
        7 => (255, 255, 255),
        8 => (168, 85, 247),
        9 => (0, 204, 255),
        _ => (0, 204, 255),
    }
}

/// Shortcut rows for the shortcuts dialog (card_profile_data.py).
const HUB_SHORTCUTS: &[(&str, &str)] = &[
    ("Toggle Cinema Fullscreen", "F / F11 / Double-click"),
    ("Exit Fullscreen", "Esc"),
    ("Cycle Frame Generation", "G"),
    ("Toggle On-Screen Stats", "I"),
    ("Toggle HDR Tonemapping", "H"),
    ("Mute Or Unmute Audio", "M"),
    ("Cycle Aspect Ratio", "A"),
    ("Volume Up / Down (5%)", "+ / -"),
    ("Toggle Simple / Advanced View", "Ctrl+Shift+A"),
    ("Start / Stop Video Recording", "Ctrl+R"),
    ("Dock Remote Video", "T"),
    ("Open Keyboard Shortcuts", "F1 / ?"),
];

const ENGINE_SHORTCUTS: &[(&str, &str)] = &[
    ("Toggle Performance HUD", "I"),
    ("Cycle Scaling Mode", "L"),
    ("Toggle Quick Navigation Bar", "Alt + Z"),
    ("Toggle OSD Position (Top / Bottom)", "P"),
];

fn shortcut_grid(ui: &mut egui::Ui, rows: &[(&str, &str)]) {
    egui::Grid::new("shortcut_grid")
        .num_columns(2)
        .spacing([16.0, 9.0])
        .show(ui, |ui| {
            for (desc, keys) in rows {
                ui.label(crate::theme::field_label(desc));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for part in keys.split(" / ") {
                        widgets::kbd(ui, part);
                    }
                });
                ui.end_row();
            }
        });
}

/// Locate the everlive-ctl binary (next to the Hub, or in PATH).
fn find_ctl_bin() -> Option<String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let cand = dir.join("everlive-ctl");
            if cand.is_file() {
                return Some(cand.to_string_lossy().to_string());
            }
        }
    }
    crate::recorder::which("everlive-ctl")
}

impl eframe::App for HubApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.frame_nr = self.frame_nr.wrapping_add(1);
        crate::theme::apply_theme(ctx);
        widgets::clear_stage_occluders(ctx);
        let was_modal_open = self.any_modal_open();

        // System tray command handling + close-to-tray interception.
        while let Ok(cmd) = self.tray_rx.try_recv() {
            match cmd {
                crate::tray::TrayCommand::ToggleVisible => {
                    self.window_visible = !self.window_visible;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(self.window_visible));
                    if self.window_visible {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
                crate::tray::TrayCommand::ToggleCapture => {
                    if self.engine.is_some() {
                        self.stop_engine();
                    } else {
                        self.launch_selected(self.launch_headless);
                    }
                }
                crate::tray::TrayCommand::ToggleRecord => {
                    self.toggle_recording();
                }
                crate::tray::TrayCommand::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested())
            && self.settings.minimize_to_tray
            && self.tray.is_some()
            && !self.quitting
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.window_visible = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        if let Some(tray) = &mut self.tray {
            tray.update_state(crate::tray::TrayState {
                visible: self.window_visible,
                capturing: self.engine.is_some(),
                recording: self.recorder.is_some(),
            });
        }

        // Capture the Hub's own X11 XID once (needed for the embed stage).
        if self.hub_xid == 0 {
            use raw_window_handle::HasWindowHandle;
            if let Ok(h) = frame.window_handle() {
                if let Some(xid) = crate::x11_stage::xid_from_raw_handle(h.as_raw()) {
                    self.hub_xid = xid;
                }
            }
        }
        let ppp = ctx.pixels_per_point();
        self.ppp = ppp;

        // Keyboard shortcuts (Python Hub _init_shortcuts).
        // `text_input_focused` reflects the PREVIOUS frame (text edits set
        // it while panels draw below): only real text inputs suppress the
        // letter hotkeys — egui's wants_keyboard_input() is true for any
        // focused widget (buttons, sliders), which killed the hotkeys after
        // any click, unlike the Python Hub's QShortcut behaviour.
        let mods = ctx.input(|i| i.modifiers);
        let typing = self.text_input_focused;
        let key = |k: egui::Key| ctx.input(|i| i.key_pressed(k));
        if key(egui::Key::F11) || (key(egui::Key::F) && !typing) {
            self.toggle_cinema_fullscreen(ctx);
        }
        if key(egui::Key::Escape) && !self.close_top_modal() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            if self.cinema {
                self.cinema = false;
                let connected = self.engine.is_some();
                self.sync_osd_mode(connected, false);
            }
        }
        if mods.alt && key(egui::Key::Z) {
            let connected = self.engine.is_some();
            if connected {
                self.send_command("osd.quicknav.toggle", None);
            }
        }
        if mods.ctrl && key(egui::Key::Q) {
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if mods.ctrl && key(egui::Key::R) {
            self.toggle_recording();
        }
        if mods.ctrl && mods.shift && key(egui::Key::A) {
            self.settings.ui_mode = if self.settings.ui_mode == "advanced" {
                "simple".to_string()
            } else {
                "advanced".to_string()
            };
            crate::settings::save(&self.settings);
        }
        if key(egui::Key::F1) {
            self.show_shortcuts = !self.show_shortcuts;
        }
        if mods.ctrl && key(egui::Key::D) {
            self.show_diagnostics = !self.show_diagnostics;
        }
        // Poll background pkexec bind worker so the header Bind button hides
        // as soon as vfio-pci binding completes or surfaces errors on failure.
        if self.bind_running {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let bind_event = self.bind_rx.as_ref().map(|rx| rx.try_recv());
        if let Some(ev) = bind_event {
            match ev {
                Ok(Ok(card_name)) => {
                    self.bind_rx = None;
                    self.bind_running = false;
                    let prev_bdf = self.selected_card().map(|c| c.pci_bdf.clone());
                    self.cards = cards::detect_capture_cards(None, None);
                    self.refresh_vfio_binding();
                    if let Some(bdf) = prev_bdf {
                        if let Some(idx) = self.cards.iter().position(|c| c.pci_bdf == bdf) {
                            self.selected = idx;
                        }
                    }
                    if self.selected >= self.cards.len() {
                        self.selected = 0;
                    }
                    self.refresh_integrations();
                    self.status_message = format!("{} bound to vfio-pci", card_name);
                }
                Ok(Err(err_msg)) => {
                    self.bind_rx = None;
                    self.bind_running = false;
                    self.refresh_vfio_binding();
                    self.status_message = err_msg;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.bind_rx = None;
                    self.bind_running = false;
                    self.refresh_vfio_binding();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if self.setup_system_running {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let setup_event = self.setup_system_rx.as_ref().map(|rx| rx.try_recv());
        if let Some(ev) = setup_event {
            match ev {
                Ok(Ok(card_name)) => {
                    self.setup_system_rx = None;
                    self.setup_system_running = false;
                    self.setup_system_error = None;
                    crate::engine::invalidate_engine_bin_cache();
                    self.rescan();
                    self.refresh_vfio_binding();
                    self.status_message = format!("Driver support installed for {}", card_name);
                }
                Ok(Err(err_msg)) => {
                    self.setup_system_rx = None;
                    self.setup_system_running = false;
                    self.setup_system_error = Some(err_msg.clone());
                    self.status_message = format!("Driver setup failed: {}", err_msg);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.setup_system_rx = None;
                    self.setup_system_running = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if self.service_busy || self.service_rx.is_some() || self.service_logs_loading {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let service_event = self.service_rx.as_ref().map(|rx| rx.try_recv());
        if let Some(ev) = service_event {
            match ev {
                Ok(ServiceResult::Status(st, cfg)) => {
                    self.service_rx = None;
                    self.service_status = st;
                    self.service_cfg = cfg;
                }
                Ok(ServiceResult::Action {
                    ok,
                    message,
                    status,
                }) => {
                    self.service_rx = None;
                    self.service_busy = false;
                    self.service_action_label.clear();
                    self.service_status = status;
                    if !message.is_empty() {
                        self.status_message = if ok {
                            message
                        } else {
                            format!("Service error: {}", message)
                        };
                    }
                }
                Ok(ServiceResult::Logs(res)) => {
                    self.service_rx = None;
                    self.service_logs_loading = false;
                    self.service_logs_text = match res {
                        Ok(t) => t,
                        Err(e) => format!("Failed to read service logs: {}", e),
                    };
                }
                Ok(ServiceResult::TakeoverStopped {
                    ok,
                    message,
                    status,
                    headless,
                }) => {
                    self.service_rx = None;
                    self.service_busy = false;
                    self.service_action_label.clear();
                    self.service_status = status;
                    if ok || !self.service_status.active {
                        self.launch_selected_now(headless);
                    } else {
                        self.engine_error = Some(format!(
                            "Failed to stop everlive.service before takeover: {}",
                            message
                        ));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.service_rx = None;
                    self.service_busy = false;
                    self.service_action_label.clear();
                    self.service_logs_loading = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if self.browse_dir_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let browse_event = self.browse_dir_rx.as_ref().map(|rx| rx.try_recv());
        if let Some(ev) = browse_event {
            match ev {
                Ok(Ok(Some(chosen))) => {
                    self.browse_dir_rx = None;
                    self.settings.rec_dir = crate::settings::format_rec_dir_display(&chosen);
                    crate::settings::save(&self.settings);
                    self.status_message = format!("Output folder set to {}", self.settings.rec_dir);
                }
                Ok(Ok(None)) => {
                    self.browse_dir_rx = None;
                }
                Ok(Err(msg)) => {
                    self.browse_dir_rx = None;
                    self.status_message = msg;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.browse_dir_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        // Engine hotkeys (work while the Hub has focus, like the Python
        // Hub's window-wide shortcuts; suppressed while typing).
        let t_now = self
            .telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if t_now.ok {
            if let Some(inp) = t_now.input {
                if (inp == 1 || inp == 2) && self.last_telem_input != Some(inp) {
                    self.last_telem_input = Some(inp);
                    self.settings.duo_input = inp - 1;
                }
            }
        }
        let cinema_now = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        self.cinema = cinema_now;
        self.sync_osd_cards(t_now.ok);
        self.sync_osd_mode(t_now.ok, cinema_now);
        let has_hdr = self
            .selected_card()
            .map(|c| c.supports_hdr())
            .unwrap_or(true);
        if (t_now.ok || self.engine.is_some()) && !typing && !mods.ctrl && !mods.shift && !mods.alt
        {
            if key(egui::Key::M) {
                let params = format!("{{\"muted\":{}}}", !t_now.audio_muted);
                self.send_command("audio.mute.set", Some(params));
            }
            if has_hdr && key(egui::Key::H) {
                let mode = if self.settings.hdr_tonemap {
                    "off"
                } else {
                    "auto"
                };
                self.settings.hdr_tonemap = !self.settings.hdr_tonemap;
                crate::settings::save(&self.settings);
                let params = format!("{{\"mode\":\"{}\"}}", mode);
                self.send_command("hdr.set", Some(params));
            }
            if key(egui::Key::I) {
                let enabled = !self.settings.osd_enabled;
                self.settings.osd_enabled = enabled;
                crate::settings::save(&self.settings);
                let params = format!("{{\"enabled\":{}}}", enabled);
                self.send_command("osd.set", Some(params));
            }
            if key(egui::Key::P) {
                let pos = if self.settings.osd_position == "top" {
                    "bottom"
                } else {
                    "top"
                };
                self.settings.osd_position = pos.to_string();
                crate::settings::save(&self.settings);
                let params = format!("{{\"pos\":\"{}\"}}", pos);
                self.send_command("osd.position.set", Some(params));
            }
            if key(egui::Key::G) {
                let keys = crate::settings::FRAMEGEN_KEYS;
                let idx = keys
                    .iter()
                    .position(|k| *k == self.settings.framegen_mode)
                    .unwrap_or(0);
                let next = keys[(idx + 1) % keys.len()];
                self.settings.framegen_mode = next.to_string();
                match next {
                    "2x" => self.settings.fg_multiplier = 2,
                    "3x" => self.settings.fg_multiplier = 3,
                    "4x" => self.settings.fg_multiplier = 4,
                    _ => {}
                }
                crate::settings::save(&self.settings);
                self.send_framegen_state();
            }
            if key(egui::Key::A) {
                let keys = crate::settings::ASPECT_KEYS;
                let idx = keys
                    .iter()
                    .position(|k| *k == self.settings.aspect_ratio)
                    .unwrap_or(0);
                let next = keys[(idx + 1) % keys.len()];
                self.settings.aspect_ratio = next.to_string();
                crate::settings::save(&self.settings);
                let params = format!("{{\"mode\":\"{}\"}}", next);
                self.send_command("aspect.set", Some(params));
            }
            if key(egui::Key::L) {
                let keys = crate::settings::SCALE_KEYS;
                let idx = keys
                    .iter()
                    .position(|k| *k == self.settings.scale_mode)
                    .unwrap_or(0);
                let next = keys[(idx + 1) % keys.len()];
                self.settings.scale_mode = next.to_string();
                crate::settings::save(&self.settings);
                let params = format!("{{\"mode\":\"{}\"}}", next);
                self.send_command("scale.set", Some(params));
            }
            if key(egui::Key::Plus) || key(egui::Key::Equals) {
                let gain = (t_now.audio_gain + 0.05).min(1.5);
                self.volume = (gain * 100.0) as f32;
                self.settings.volume = gain;
                self.last_volume_edit = std::time::Instant::now();
                crate::settings::save(&self.settings);
                let params = format!("{{\"gain\":{:.2}}}", gain);
                self.send_command("audio.volume.set", Some(params));
            }
            if key(egui::Key::Minus) {
                let gain = (t_now.audio_gain - 0.05).max(0.0);
                self.volume = (gain * 100.0) as f32;
                self.settings.volume = gain;
                self.last_volume_edit = std::time::Instant::now();
                crate::settings::save(&self.settings);
                let params = format!("{{\"gain\":{:.2}}}", gain);
                self.send_command("audio.volume.set", Some(params));
            }
        }

        // Auto-start stream on launch (settings.autostart).
        if self.settings.autostart && !self.autostart_done && self.engine.is_none() {
            self.autostart_done = true;
            if !self.cards.is_empty() {
                self.launch_selected(false);
            }
        }

        // Poll the recorder; surface unexpected ffmpeg exits.
        if let Some(rec) = &mut self.recorder {
            if !rec.poll() {
                if !rec.last_error.is_empty() {
                    self.status_message = format!("Recording ended: {}", rec.last_error);
                }
                self.recorder = None;
                self.send_command("record.state", Some("{\"active\":false}".to_string()));
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        // Repaint periodically while an engine runs so telemetry, the
        // stage geometry and the [HUB] stdout actions stay live (100 ms
        // like the Python Hub's action poll timer).
        if self.engine.is_some() || self.doctor_running {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        // Reset the text-input focus flag; the text edits below set it
        // again while the panels draw (hotkeys above read last frame's
        // value).
        self.text_input_focused = false;

        // Reap an engine that exited on its own.
        if let Some(p) = &mut self.engine {
            if !p.is_running() {
                let tail = p.log_tail(4096);
                let last = tail.lines().last().unwrap_or("").to_string();
                self.status_message = if last.is_empty() {
                    String::new()
                } else {
                    format!("Engine exited — last log: {}", last)
                };
                self.engine = None;
                self.fps_history.clear();
                {
                    let mut guard = self.telemetry.lock().unwrap_or_else(|e| e.into_inner());
                    guard.reset_capture_state();
                }
                self.active_socket = None;
                self.destroy_stage();
                self.start_poller();
            }
        }

        // Track status message timestamps so transient footer feedback expires cleanly.
        if self.status_message != self.last_status_message {
            self.last_status_message = self.status_message.clone();
            if !self.status_message.is_empty() {
                self.status_message_at = std::time::Instant::now();
            }
        }

        // Cinema fullscreen (F / F11 / Esc): hide all Hub chrome and let
        // the video stage fill 100% of the screen.
        let cinema = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        self.cinema = cinema;

        // [HUB] action lines from the engine's stdout (100 ms poll like
        // the Python Hub's timer).
        if self.last_hub_action_poll.elapsed() >= Duration::from_millis(100) {
            self.last_hub_action_poll = std::time::Instant::now();
            self.poll_streamer_hub_actions(ctx);
        }

        // Header bar (full-bleed, 64px).
        let header_frame = egui::Frame::none()
            .fill(colors::SURFACE_RAISED)
            .inner_margin(egui::Margin::symmetric(16.0, 0.0));
        if !cinema {
            egui::TopBottomPanel::top("header_bar")
                .exact_height(crate::theme::HEADER_HEIGHT)
                .frame(header_frame)
                .show(ctx, |ui| {
                    let r = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            egui::pos2(r.min.x, r.max.y - 0.5),
                            egui::pos2(r.max.x, r.max.y - 0.5),
                        ],
                        Stroke::new(1.0_f32, colors::BORDER),
                    );
                    self.draw_header(ui);
                });
        }

        // Bottom bar (full-bleed, 56px).
        let bottom_frame = egui::Frame::none()
            .fill(colors::SURFACE_RAISED)
            .inner_margin(egui::Margin::symmetric(16.0, 0.0));
        if !cinema {
            egui::TopBottomPanel::bottom("bottom_bar")
                .exact_height(crate::theme::BOTTOM_BAR_HEIGHT)
                .frame(bottom_frame)
                .show(ctx, |ui| {
                    let r = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            egui::pos2(r.min.x, r.min.y + 0.5),
                            egui::pos2(r.max.x, r.min.y + 0.5),
                        ],
                        Stroke::new(1.0_f32, colors::BORDER),
                    );
                    self.draw_bottom_bar(ui);
                });
        }

        // Central workspace: stage column + right inspector dock.
        // In cinema fullscreen the stage fills the whole screen.
        let central_margin = if cinema {
            egui::Margin::symmetric(0.0, 0.0)
        } else {
            egui::Margin::symmetric(16.0, 12.0)
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::none().inner_margin(central_margin))
            .show(ctx, |ui| {
                // Explicit rects: nested horizontal/vertical layouts give
                // children a shrunken max_rect (ui.horizontal() sizes its
                // child to interact_size.y), which collapsed the stage and
                // pushed the inspector dock past the window's right edge.
                let avail = ui.available_rect_before_wrap();
                let advanced = self.settings.ui_mode == "advanced" && !cinema;
                let gap = crate::theme::WORKSPACE_GAP;
                let dock_w = if advanced {
                    crate::theme::INSPECTOR_WIDTH + gap
                } else {
                    0.0
                };
                let stage_w = (avail.width() - dock_w).max(200.0);
                if advanced {
                    let t_panel = self
                        .telemetry
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let telemetry_h =
                        (avail.height() - 60.0).clamp(132.0, crate::theme::TELEMETRY_DECK_HEIGHT);
                    let top_h = (avail.height() - telemetry_h - gap).max(60.0);
                    let bottom_y = avail.min.y + top_h + gap;
                    let show_edid = self
                        .selected_card()
                        .map(|c| c.supports_edid())
                        .unwrap_or(false);

                    let stage_rect = Rect::from_min_size(avail.min, Vec2::new(stage_w, top_h));
                    ui.allocate_new_ui(
                        egui::UiBuilder::new()
                            .max_rect(stage_rect)
                            .id_salt("stage_column"),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            self.draw_stage_column(ui);
                        },
                    );

                    let telemetry_rect = Rect::from_min_size(
                        egui::pos2(avail.min.x, bottom_y),
                        Vec2::new(stage_w, telemetry_h),
                    );
                    ui.allocate_new_ui(
                        egui::UiBuilder::new()
                            .max_rect(telemetry_rect)
                            .id_salt("telemetry_slot"),
                        |ui| {
                            self.draw_telemetry_deck(ui, &t_panel);
                        },
                    );

                    let dock_h = if show_edid { top_h } else { avail.height() };
                    let dock_rect = Rect::from_min_size(
                        egui::pos2(avail.min.x + stage_w + gap, avail.min.y),
                        Vec2::new(crate::theme::INSPECTOR_WIDTH, dock_h),
                    );
                    ui.allocate_new_ui(
                        egui::UiBuilder::new()
                            .max_rect(dock_rect)
                            .id_salt("inspector_dock"),
                        |ui| {
                            ui.set_clip_rect(dock_rect);
                            self.draw_inspector(ui);
                        },
                    );

                    if show_edid {
                        let edid_rect = Rect::from_min_size(
                            egui::pos2(avail.min.x + stage_w + gap, bottom_y),
                            Vec2::new(crate::theme::INSPECTOR_WIDTH, telemetry_h),
                        );
                        ui.allocate_new_ui(
                            egui::UiBuilder::new()
                                .max_rect(edid_rect)
                                .id_salt("edid_dock"),
                            |ui| {
                                self.draw_edid_card(ui, &t_panel);
                            },
                        );
                    }
                } else {
                    let stage_rect =
                        Rect::from_min_size(avail.min, Vec2::new(stage_w, avail.height()));
                    ui.allocate_new_ui(
                        egui::UiBuilder::new()
                            .max_rect(stage_rect)
                            .id_salt("stage_column"),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            self.draw_stage_column(ui);
                        },
                    );
                }
            });

        // Centered modals + full-Hub darkened backdrop scrim (drawn after
        // panels so modal bounds are also recorded as X11 stage cutouts).
        self.draw_modals(ctx, was_modal_open);

        // Keep the X11 stage child geometry- and shape-synced to the egui rect.
        self.sync_stage_geometry(ctx, ppp);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_poller();
        if let Some(mut p) = self.engine.take() {
            p.stop();
        }
        if let Some(mut mgr) = self.multi_mgr.take() {
            mgr.stop_all();
        }
        if let Some(mut b) = self.cam_bridge.take() {
            b.stop();
        }
        if let Some(mut r) = self.recorder.take() {
            r.stop();
        }
        self.destroy_stage();
    }
}

impl Drop for HubApp {
    fn drop(&mut self) {
        self.stop_poller();
        self.destroy_stage();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fg_mult_mapping_matches_python() {
        // Python Hub mult_to_key: {"0": "off", "2": "2x", "3": "3x", "4": "4x"}
        assert_eq!(fg_mode_for_mult(0), Some("off"));
        assert_eq!(fg_mode_for_mult(2), Some("2x"));
        assert_eq!(fg_mode_for_mult(3), Some("3x"));
        assert_eq!(fg_mode_for_mult(4), Some("4x"));
        assert_eq!(fg_mode_for_mult(1), None);
        assert_eq!(fg_mode_for_mult(5), None);
        assert_eq!(fg_mode_for_mult(-1), None);
    }

    #[test]
    fn obs_snippet_uses_card_preload_nodes_for_gc570d_and_gc573() {
        let gc570d = HubCard {
            model_slug: "gc570d".into(),
            display_name: "GC570D • LIVE GAMER DUO".into(),
            pci_bdf: "0000:01:00.0".into(),
            is_usb: false,
            is_vfio_bound: true,
            iommu_group: 1,
            capabilities: 0,
            num_input_ports: 2,
            socket_path: None,
        };
        let s70 = format_obs_snippet(Some(&gc570d));
        assert!(s70.contains("/gc570d_v4l2_shm"), "got: {s70}");
        assert!(s70.contains("/dev/video60"), "got: {s70}");
        assert!(s70.contains("/dev/video61"), "got: {s70}");
        assert!(!s70.contains("/dev/video10"), "got: {s70}");

        let gc573 = HubCard {
            model_slug: "gc573".into(),
            display_name: "GC573 • LIVE GAMER 4K".into(),
            pci_bdf: "0000:0a:00.0".into(),
            is_usb: false,
            is_vfio_bound: true,
            iommu_group: 2,
            capabilities: 0,
            num_input_ports: 1,
            socket_path: None,
        };
        let s73 = format_obs_snippet(Some(&gc573));
        assert!(s73.contains("/gc573_v4l2_shm"), "got: {s73}");
        assert!(s73.contains("/dev/video63"), "got: {s73}");
        assert!(!s73.contains("/dev/video10"), "got: {s73}");
    }

    #[test]
    fn frame_budget_defaults_to_60hz_when_idle() {
        let idle = Telemetry {
            ok: true,
            signal_locked: true,
            fps: 0.0,
            rate_hz: 28.0,
            ..Telemetry::default()
        };
        assert!((frame_budget_ms(false, &idle) - 16.7).abs() < 1e-6);
        assert!((frame_budget_ms(true, &idle) - 16.7).abs() < 1e-6);

        let unlocked = Telemetry {
            ok: true,
            signal_locked: false,
            fps: 28.0,
            rate_hz: 28.0,
            ..Telemetry::default()
        };
        assert!((frame_budget_ms(false, &unlocked) - 16.7).abs() < 1e-6);

        let live = Telemetry {
            ok: true,
            signal_locked: true,
            fps: 119.9,
            rate_hz: 120.0,
            ..Telemetry::default()
        };
        assert!((frame_budget_ms(true, &live) - (1000.0 / 120.0)).abs() < 1e-6);
    }
}
