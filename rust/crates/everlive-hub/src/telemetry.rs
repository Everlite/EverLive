// SPDX-License-Identifier: GPL-2.0-only
//! Telemetry polling: a background thread calls `status.get` on the
//! engine's control socket every ~500 ms and publishes a parsed snapshot
//! behind an `Arc<Mutex<...>>`, mirroring the Python Hub's QTimer-driven
//! `EverLiveIpcClient` polling. Parsing is tolerant: any field that fails
//! to parse keeps its previous/default value, because status.get responses
//! can exceed the core JSON parser's token budget.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::ipc;

/// Parsed snapshot of one `status.get` result.
#[derive(Clone, Debug, Default)]
pub struct Telemetry {
    pub ok: bool,
    pub pid: i64,
    pub headless: bool,
    pub streaming: bool,
    // signal{}
    pub signal_locked: bool,
    pub width: i64,
    pub height: i64,
    pub interlaced: bool,
    pub rate_hz: f64,
    pub pixel_clock_khz: i64,
    // video{}
    pub fps: f64,
    pub frames: i64,
    pub dropped: i64,
    pub latency_ms: f64,
    pub output_width: i64,
    pub output_height: i64,
    // audio{}
    pub audio_state: String,
    pub audio_label: String,
    pub audio_rate_hz: i64,
    pub audio_channels: i64,
    pub audio_layout: String,
    pub audio_gain: f64,
    pub audio_muted: bool,
    // v4l2{}
    pub v4l2_path: String,
    pub v4l2_configured: bool,
    pub v4l2_width: i64,
    pub v4l2_height: i64,
    pub v4l2_frames: i64,
    // osd / aspect / scale
    pub osd_enabled: bool,
    pub osd_position: String,
    pub aspect: String,
    pub scale: String,
    pub vsync: bool,
    pub fullscreen: bool,
    // framegen{}
    pub fg_mode: String,
    pub fg_multiplier: i64,
    pub fg_present_fps: f64,
    pub fg_output_fps: f64,
    pub fg_unique_fps: f64,
    pub fg_raw_fps: f64,
    pub fg_flow_scale: f64,
    pub fg_perf_mode: bool,
    pub fg_low_latency: bool,
    pub fg_layer_found: bool,
    pub fg_dll_found: bool,
    pub fg_vulkan_active: bool,
    pub fg_backend: String,
    pub fg_dedup_active: bool,
    // led{}
    pub led_r: i64,
    pub led_g: i64,
    pub led_b: i64,
    pub age_ms: i64,
}

impl Telemetry {
    /// Short summary line for the status bar.
    pub fn summary(&self) -> String {
        if !self.ok {
            return "no engine".to_string();
        }
        if self.signal_locked {
            format!(
                "{}x{} @ {:.2} Hz • {:.1} fps{}{}",
                self.width,
                self.height,
                self.rate_hz,
                self.fps,
                if self.fg_mode != "off" && !self.fg_mode.is_empty() {
                    format!(
                        " • FG {} ({} -> {:.0} fps)",
                        self.fg_mode, self.fg_raw_fps, self.fg_output_fps
                    )
                } else {
                    String::new()
                },
                if self.audio_state == "streaming" || self.audio_state == "running" {
                    format!(" • audio {}", self.audio_layout)
                } else {
                    String::new()
                }
            )
        } else {
            "no signal".to_string()
        }
    }
}

/// Shared telemetry handle: the polling thread writes, the UI reads.
pub type SharedTelemetry = Arc<Mutex<Telemetry>>;

pub fn shared() -> SharedTelemetry {
    Arc::new(Mutex::new(Telemetry::default()))
}

/// Parse one status.get result object into a Telemetry snapshot. Nested
/// objects are extracted as raw text first, then searched within, because
/// the core parser's pass-1 only sees root-object keys.
pub fn parse_status(raw: &str) -> Telemetry {
    let mut t = Telemetry {
        ok: true,
        ..Telemetry::default()
    };
    let r = ipc::CallResult {
        raw: raw.to_string(),
    };
    t.pid = r.get_long("pid").unwrap_or(0);
    t.headless = r.get_bool("headless").unwrap_or(false);
    t.streaming = r.get_bool("streaming").unwrap_or(false);
    t.aspect = r.get_string("aspect").unwrap_or_default();
    t.scale = r.get_string("scale").unwrap_or_default();
    t.vsync = r.get_bool("vsync").unwrap_or(false);
    t.fullscreen = r.get_bool("fullscreen").unwrap_or(false);
    t.age_ms = r.get_long("age_ms").unwrap_or(0);

    if let Some(sig) = r.get_raw("signal") {
        let s = ipc::CallResult { raw: sig };
        t.signal_locked = s.get_bool("locked").unwrap_or(false);
        t.width = s.get_long("width").unwrap_or(0);
        t.height = s.get_long("height").unwrap_or(0);
        t.interlaced = s.get_bool("interlaced").unwrap_or(false);
        t.rate_hz = s.get_double("rate_hz").unwrap_or(0.0);
        t.pixel_clock_khz = s.get_long("pixel_clock_khz").unwrap_or(0);
    }
    if let Some(v) = r.get_raw("video") {
        let s = ipc::CallResult { raw: v };
        t.fps = s.get_double("fps").unwrap_or(0.0);
        t.frames = s.get_long("frames").unwrap_or(0);
        t.dropped = s.get_long("dropped").unwrap_or(0);
        t.latency_ms = s.get_double("latency_ms").unwrap_or(0.0);
        t.output_width = s.get_long("output_width").unwrap_or(0);
        t.output_height = s.get_long("output_height").unwrap_or(0);
    }
    if let Some(a) = r.get_raw("audio") {
        let s = ipc::CallResult { raw: a };
        t.audio_state = s.get_string("state").unwrap_or_default();
        t.audio_label = s.get_string("label").unwrap_or_default();
        t.audio_rate_hz = s.get_long("rate_hz").unwrap_or(0);
        t.audio_channels = s.get_long("channels").unwrap_or(0);
        t.audio_layout = s.get_string("layout").unwrap_or_default();
        t.audio_gain = s.get_double("gain").unwrap_or(1.0);
        t.audio_muted = s.get_bool("muted").unwrap_or(false);
    }
    if let Some(v) = r.get_raw("v4l2") {
        let s = ipc::CallResult { raw: v };
        t.v4l2_path = s.get_string("path").unwrap_or_default();
        t.v4l2_configured = s.get_bool("configured").unwrap_or(false);
        t.v4l2_width = s.get_long("width").unwrap_or(0);
        t.v4l2_height = s.get_long("height").unwrap_or(0);
        t.v4l2_frames = s.get_long("frames").unwrap_or(0);
    }
    if let Some(o) = r.get_raw("osd") {
        let s = ipc::CallResult { raw: o };
        t.osd_enabled = s.get_bool("enabled").unwrap_or(false);
        t.osd_position = s.get_string("position").unwrap_or_default();
    }
    if let Some(f) = r.get_raw("framegen") {
        let s = ipc::CallResult { raw: f };
        t.fg_mode = s.get_string("mode").unwrap_or_default();
        t.fg_multiplier = s.get_long("multiplier").unwrap_or(2);
        t.fg_present_fps = s.get_double("present_fps").unwrap_or(0.0);
        t.fg_output_fps = s.get_double("output_fps").unwrap_or(0.0);
        t.fg_unique_fps = s.get_double("unique_fps").unwrap_or(0.0);
        t.fg_raw_fps = s.get_double("raw_fps").unwrap_or(0.0);
        t.fg_flow_scale = s.get_double("flow_scale").unwrap_or(1.0);
        t.fg_perf_mode = s.get_bool("perf_mode").unwrap_or(false);
        t.fg_low_latency = s.get_bool("low_latency").unwrap_or(true);
        t.fg_layer_found = s.get_bool("layer_found").unwrap_or(false);
        t.fg_dll_found = s.get_bool("dll_found").unwrap_or(false);
        t.fg_vulkan_active = s.get_bool("vulkan_active").unwrap_or(false);
        t.fg_backend = s.get_string("backend").unwrap_or_default();
        t.fg_dedup_active = s.get_bool("deduplicator_active").unwrap_or(false);
    }
    if let Some(l) = r.get_raw("led") {
        let s = ipc::CallResult { raw: l };
        t.led_r = s.get_long("r").unwrap_or(0);
        t.led_g = s.get_long("g").unwrap_or(0);
        t.led_b = s.get_long("b").unwrap_or(0);
    }
    t
}

/// Spawn the polling thread. `socket` is the per-card control socket path;
/// `stop` is flipped to true to end the thread (the JoinHandle is returned
/// so the caller can join it on shutdown).
pub fn spawn_poller(
    socket: Option<String>,
    shared: SharedTelemetry,
    stop: Arc<std::sync::atomic::AtomicBool>,
    repaint: impl Fn() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        while !stop.load(Ordering::Relaxed) {
            let next = ipc::status_get(socket.as_deref(), Duration::from_millis(500));
            {
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                match next {
                    Some(r) => *guard = parse_status(&r.raw),
                    None => {
                        guard.ok = false;
                    }
                }
            }
            repaint();
            std::thread::sleep(Duration::from_millis(500));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A status.get response shaped exactly like the Rust streamer's
    /// ipc_send_status output.
    const SAMPLE: &str = "{\"proto\":1,\"version\":\"0.1\",\"pid\":4321,\"headless\":false,\"streaming\":true,\"signal\":{\"locked\":true,\"width\":2560,\"height\":1440,\"interlaced\":false,\"rate_hz\":59.94,\"pixel_clock_khz\":241500},\"video\":{\"fps\":59.93,\"frames\":10000,\"dropped\":3,\"latency_ms\":8.5,\"ring_buffers\":4,\"ring_channels\":1,\"output_width\":2560,\"output_height\":1440},\"audio\":{\"state\":\"streaming\",\"label\":\"GC573 Audio\",\"rate_hz\":48000,\"channels\":8,\"out_channels\":8,\"layout\":\"7.1\",\"bits\":16,\"gain\":1.0,\"muted\":false},\"v4l2\":{\"path\":\"/dev/video2\",\"configured\":true,\"width\":2560,\"height\":1440,\"frames\":9999,\"dropped\":0},\"osd\":{\"enabled\":true,\"position\":\"top\"},\"aspect\":\"auto\",\"scale\":\"fit\",\"vsync\":false,\"fullscreen\":false,\"framegen\":{\"mode\":\"2x\",\"multiplier\":2,\"present_fps\":119.88,\"output_fps\":119.88,\"unique_fps\":59.94,\"raw_fps\":59.94,\"flow_scale\":1.0,\"perf_mode\":false,\"low_latency\":true,\"layer_found\":true,\"dll_found\":true,\"dll_path\":\"/usr/lib/libeverlive-fg-native.so\",\"vulkan_active\":true,\"backend\":\"native\",\"deduplicator_active\":false},\"led\":{\"r\":0,\"g\":204,\"b\":255},\"clients\":1,\"age_ms\":12}";

    #[test]
    fn parses_full_status_snapshot() {
        let t = parse_status(SAMPLE);
        assert!(t.ok);
        assert_eq!(t.pid, 4321);
        assert!(t.streaming);
        assert!(t.signal_locked);
        assert_eq!(t.width, 2560);
        assert_eq!(t.height, 1440);
        assert!((t.rate_hz - 59.94).abs() < 0.001);
        assert_eq!(t.pixel_clock_khz, 241500);
        assert!((t.fps - 59.93).abs() < 0.001);
        assert_eq!(t.frames, 10000);
        assert_eq!(t.dropped, 3);
        assert_eq!(t.audio_state, "streaming");
        assert_eq!(t.audio_channels, 8);
        assert_eq!(t.audio_layout, "7.1");
        assert_eq!(t.v4l2_path, "/dev/video2");
        assert!(t.v4l2_configured);
        assert!(t.osd_enabled);
        assert_eq!(t.osd_position, "top");
        assert_eq!(t.aspect, "auto");
        assert_eq!(t.fg_mode, "2x");
        assert_eq!(t.fg_multiplier, 2);
        assert!((t.fg_output_fps - 119.88).abs() < 0.001);
        assert_eq!(t.fg_backend, "native");
        assert!(t.fg_vulkan_active);
        assert!(t.fg_layer_found);
        assert_eq!(t.led_g, 204);
        assert_eq!(t.led_b, 255);
        assert_eq!(t.age_ms, 12);
    }

    #[test]
    fn summary_shows_signal_and_framegen() {
        let t = parse_status(SAMPLE);
        let s = t.summary();
        assert!(s.contains("2560x1440"), "{}", s);
        assert!(s.contains("59.94"), "{}", s);
        assert!(s.contains("FG 2x"), "{}", s);
    }

    #[test]
    fn summary_without_signal() {
        let mut t = Telemetry {
            ok: true,
            ..Telemetry::default()
        };
        t.signal_locked = false;
        assert_eq!(t.summary(), "no signal");
        let t2 = Telemetry::default();
        assert_eq!(t2.summary(), "no engine");
    }

    #[test]
    fn parse_tolerates_partial_json() {
        // Only a few fields present; everything else stays default.
        let t = parse_status("{\"pid\":7,\"signal\":{\"locked\":true,\"width\":1920}}");
        assert!(t.ok);
        assert_eq!(t.pid, 7);
        assert!(t.signal_locked);
        assert_eq!(t.width, 1920);
        assert_eq!(t.height, 0);
        assert_eq!(t.fg_multiplier, 0); // untouched default
    }
}
