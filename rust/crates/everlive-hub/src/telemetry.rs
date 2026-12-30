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
    pub input: Option<i64>,
    pub edid: String,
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
    pub audio_underruns: i64,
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
    // host metrics (sampled in poller)
    pub cpu_pct: f64,
    pub gpu_pct: Option<u32>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
}

impl Telemetry {
    /// True when the engine reports an active audio capture/playback state.
    pub fn audio_active(&self) -> bool {
        self.ok
            && matches!(
                self.audio_state.as_str(),
                "streaming" | "running" | "lpcm" | "pcm" | "bitstream" | "ac3" | "dts"
            )
    }

    /// Estimated PCIe DMA throughput in MB/s (YUY2 = 2 bytes/pixel).
    pub fn dma_mb_s(&self) -> f64 {
        if !self.ok || !self.signal_locked || self.fps <= 0.0 {
            return 0.0;
        }
        let w = if self.output_width > 0 {
            self.output_width
        } else {
            self.width
        };
        let h = if self.output_height > 0 {
            self.output_height
        } else {
            self.height
        };
        if w <= 0 || h <= 0 {
            return 0.0;
        }
        (w as f64) * (h as f64) * 2.0 * self.fps / (1024.0 * 1024.0)
    }

    /// Clear capture/signal metrics when the engine stops while preserving
    /// host CPU/GPU/VRAM samples.
    pub fn reset_capture_state(&mut self) {
        self.ok = false;
        self.streaming = false;
        self.signal_locked = false;
        self.fps = 0.0;
        self.dropped = 0;
        self.audio_underruns = 0;
        self.latency_ms = 0.0;
        self.rate_hz = 0.0;
        self.width = 0;
        self.height = 0;
    }

    /// Formatted VRAM usage (`"VRAM: X.X / Y.Y GB"`) when sysfs reports it.
    pub fn vram_summary(&self) -> Option<String> {
        let used = self.vram_used_bytes?;
        let total = self.vram_total_bytes?;
        if total == 0 {
            return None;
        }
        const GIB: f64 = 1_073_741_824.0;
        Some(format!(
            "VRAM: {:.1} / {:.1} GB",
            used as f64 / GIB,
            total as f64 / GIB
        ))
    }

    /// Short summary line for the status bar.
    #[allow(dead_code)]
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
                if self.audio_active() {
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
    t.input = r.get_long("input");
    t.edid = r.get_string("edid").unwrap_or_default();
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
        t.audio_underruns = s.get_long("underruns").unwrap_or(0);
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

/// Lightweight host CPU (`/proc/stat`) and DRM GPU (`/sys/class/drm/.../gpu_busy_percent`) sampler.
#[derive(Default)]
struct HostSampler {
    prev_cpu: Option<(u64, u64)>,
    last_cpu_pct: f64,
    gpu_busy_path: Option<std::path::PathBuf>,
    vram_used_path: Option<std::path::PathBuf>,
    vram_total_path: Option<std::path::PathBuf>,
    gpu_probed: bool,
}

impl HostSampler {
    fn sample_cpu(&mut self) -> f64 {
        let Ok(content) = std::fs::read_to_string("/proc/stat") else {
            return self.last_cpu_pct;
        };
        if let Some((total, idle)) = parse_proc_stat_line(&content) {
            if let Some((prev_total, prev_idle)) = self.prev_cpu {
                let dt = total.saturating_sub(prev_total);
                let di = idle.saturating_sub(prev_idle);
                if dt > 0 {
                    self.last_cpu_pct =
                        ((dt.saturating_sub(di)) as f64 / dt as f64 * 100.0).clamp(0.0, 100.0);
                }
            }
            self.prev_cpu = Some((total, idle));
        }
        self.last_cpu_pct
    }

    fn sample_gpu(&mut self) -> Option<u32> {
        if !self.gpu_probed {
            self.gpu_probed = true;
            if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
                let mut cards: Vec<std::path::PathBuf> = entries
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name();
                        let s = name.to_str()?;
                        if s.starts_with("card") && !s.contains('-') {
                            Some(e.path().join("device"))
                        } else {
                            None
                        }
                    })
                    .collect();
                cards.sort();
                let candidates: Vec<(std::path::PathBuf, Option<u64>, bool)> = cards
                    .into_iter()
                    .map(|dev| {
                        let used = dev.join("mem_info_vram_used");
                        let total = dev.join("mem_info_vram_total");
                        let vram_total = if used.is_file() && total.is_file() {
                            std::fs::read_to_string(&total)
                                .ok()
                                .and_then(|s| s.trim().parse::<u64>().ok())
                        } else {
                            None
                        };
                        let has_busy = dev.join("gpu_busy_percent").is_file();
                        (dev, vram_total, has_busy)
                    })
                    .collect();
                if let Some(best_idx) = select_best_drm_card(&candidates) {
                    let (ref dev, vram_total, has_busy) = candidates[best_idx];
                    if vram_total.is_some() {
                        self.vram_used_path = Some(dev.join("mem_info_vram_used"));
                        self.vram_total_path = Some(dev.join("mem_info_vram_total"));
                    }
                    if has_busy {
                        self.gpu_busy_path = Some(dev.join("gpu_busy_percent"));
                    } else if let Some((fb_dev, _, _)) =
                        candidates.iter().find(|(_, _, busy)| *busy)
                    {
                        self.gpu_busy_path = Some(fb_dev.join("gpu_busy_percent"));
                    }
                }
            }
        }
        let path = self.gpu_busy_path.as_ref()?;
        let raw = std::fs::read_to_string(path).ok()?;
        raw.trim().parse::<u32>().ok().map(|v| v.min(100))
    }

    fn sample_vram(&mut self) -> (Option<u64>, Option<u64>) {
        let Some(used_p) = self.vram_used_path.as_ref() else {
            return (None, None);
        };
        let Some(total_p) = self.vram_total_path.as_ref() else {
            return (None, None);
        };
        let used = std::fs::read_to_string(used_p)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        let total = std::fs::read_to_string(total_p)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        (used, total)
    }
}

fn select_best_drm_card(candidates: &[(std::path::PathBuf, Option<u64>, bool)]) -> Option<usize> {
    let mut best_vram: Option<(usize, u64, bool)> = None;
    for (idx, (_, vram_total, has_busy)) in candidates.iter().enumerate() {
        if let Some(total) = *vram_total {
            if total > 0 {
                let better = match best_vram {
                    None => true,
                    Some((_, best_total, best_busy)) => {
                        total > best_total || (total == best_total && *has_busy && !best_busy)
                    }
                };
                if better {
                    best_vram = Some((idx, total, *has_busy));
                }
            }
        }
    }
    if let Some((idx, _, _)) = best_vram {
        return Some(idx);
    }
    candidates.iter().position(|(_, _, has_busy)| *has_busy)
}

fn parse_proc_stat_line(content: &str) -> Option<(u64, u64)> {
    let first = content.lines().next()?;
    let mut parts = first.split_whitespace();
    if parts.next()? != "cpu" {
        return None;
    }
    let vals: Vec<u64> = parts.filter_map(|s| s.parse::<u64>().ok()).collect();
    if vals.len() < 4 {
        return None;
    }
    let total: u64 = vals.iter().sum();
    let idle = vals[3].saturating_add(*vals.get(4).unwrap_or(&0));
    Some((total, idle))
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
        // Default everlive.sock, resolved once: the fallback target when
        // the configured (per-card) socket does not answer — e.g. the Hub
        // attached to a standalone engine that was started without
        // --ipc-socket and therefore listens on the default path.
        let default_sock = ipc::socket_path();
        let mut host = HostSampler::default();
        while !stop.load(Ordering::Relaxed) {
            // Try the configured socket first; on ANY failure retry the
            // default everlive.sock (ipc::call returns None early when the
            // path does not exist, so no separate exists() gate needed).
            let next =
                ipc::status_get(socket.as_deref(), Duration::from_millis(500)).or_else(|| {
                    let default = default_sock.as_deref()?;
                    if socket.as_deref() == Some(default) {
                        return None;
                    }
                    ipc::status_get(Some(default), Duration::from_millis(500))
                });
            let cpu_pct = host.sample_cpu();
            let gpu_pct = host.sample_gpu();
            let (vram_used, vram_total) = host.sample_vram();
            {
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                match next {
                    Some(r) => *guard = parse_status(&r.raw),
                    None => guard.reset_capture_state(),
                }
                guard.cpu_pct = cpu_pct;
                guard.gpu_pct = gpu_pct;
                guard.vram_used_bytes = vram_used;
                guard.vram_total_bytes = vram_total;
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
    fn parses_gc570d_input_and_edid_fields() {
        let t = parse_status("{\"pid\":99,\"input\":2,\"edid\":\"copy\"}");
        assert!(t.ok);
        assert_eq!(t.input, Some(2));
        assert_eq!(t.edid, "copy");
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

    #[test]
    fn audio_active_and_dma_throughput() {
        let mut t = Telemetry {
            ok: true,
            signal_locked: true,
            width: 2560,
            height: 1440,
            output_width: 2560,
            output_height: 1440,
            fps: 60.0,
            audio_state: "lpcm".into(),
            ..Telemetry::default()
        };
        assert!(t.audio_active());
        t.audio_state = "idle".into();
        assert!(!t.audio_active());
        // 2560 * 1440 * 2 * 60 / (1024*1024) = 421.875 MB/s
        assert!((t.dma_mb_s() - 421.875).abs() < 0.01);
    }

    #[test]
    fn parse_proc_stat_cpu_line() {
        let sample = "cpu  1000 50 300 8000 200 0 50 0 0 0\ncpu0 500 ...\n";
        assert_eq!(parse_proc_stat_line(sample), Some((9600, 8200)));
    }

    #[test]
    fn reset_capture_state_clears_fps_and_preserves_host_metrics() {
        let mut t = parse_status(SAMPLE);
        t.cpu_pct = 23.5;
        t.gpu_pct = Some(41);
        t.vram_used_bytes = Some(4 * 1_073_741_824);
        t.vram_total_bytes = Some(16 * 1_073_741_824);
        t.audio_underruns = 2;

        t.reset_capture_state();
        assert!(!t.ok);
        assert!(!t.signal_locked);
        assert_eq!(t.fps, 0.0);
        assert_eq!(t.dropped, 0);
        assert_eq!(t.audio_underruns, 0);
        assert_eq!(t.cpu_pct, 23.5);
        assert_eq!(t.gpu_pct, Some(41));
        assert_eq!(t.vram_summary().as_deref(), Some("VRAM: 4.0 / 16.0 GB"));
    }

    #[test]
    fn select_best_drm_card_prefers_largest_vram_over_igpu_carveout() {
        let igpu = (
            std::path::PathBuf::from("/sys/class/drm/card0/device"),
            Some(512 * 1024 * 1024),
            true,
        );
        let dgpu = (
            std::path::PathBuf::from("/sys/class/drm/card1/device"),
            Some(8 * 1024 * 1024 * 1024),
            true,
        );
        assert_eq!(select_best_drm_card(&[igpu, dgpu]), Some(1));
    }

    #[test]
    fn select_best_drm_card_falls_back_to_gpu_busy_only() {
        let c0 = (
            std::path::PathBuf::from("/sys/class/drm/card0/device"),
            None,
            false,
        );
        let c1 = (
            std::path::PathBuf::from("/sys/class/drm/card1/device"),
            None,
            true,
        );
        assert_eq!(select_best_drm_card(&[c0, c1]), Some(1));
        assert_eq!(select_best_drm_card(&[]), None);
    }
}
