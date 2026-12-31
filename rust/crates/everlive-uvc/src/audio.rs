// SPDX-License-Identifier: GPL-2.0-only
//! PipeWire / ALSA USB audio capture, SDL2 playback, and `everlive_core::audio_tap`
//! publishing for `everlive-display` (port of `tools/everlive/everlive_display_audio.c`).

use std::ffi::CString;
use std::io::Read;
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use everlive_core::audio_probe::{
    audio_graph_find_name_by_id, audio_parse_node_id, audio_probe_graph, audio_validate_node_name,
};
use everlive_core::audio_tap::{
    audio_tap_active, audio_tap_set_format, audio_tap_start, audio_tap_stop, audio_tap_write,
};
use everlive_osd::sdl_ffi::{
    SDL_AudioDeviceID, SDL_AudioSpec, SDL_ClearQueuedAudio, SDL_CloseAudioDevice,
    SDL_GetQueuedAudioSize, SDL_InitSubSystem, SDL_OpenAudioDevice, SDL_PauseAudioDevice,
    SDL_QueueAudio, SDL_SetHint, AUDIO_S16LSB, SDL_AUDIO_ALLOW_SAMPLES_CHANGE, SDL_INIT_AUDIO,
};

pub const AUDIO_RATE_HZ: u32 = 48_000;
pub const AUDIO_CHANNELS: u32 = 2;
const CHUNK_BYTES: usize = 3_840; // 20 ms @ 48 kHz stereo S16LE
const MAX_QUEUED_BYTES: u32 = 38_400; // 200 ms @ 48 kHz stereo S16LE
const RAMP_FRAMES: usize = 240; // ~5 ms @ 48 kHz

const STATE_IDLE: u8 = 0;
const STATE_STREAMING: u8 = 1;
const STATE_DISABLED: u8 = 2;

static AUDIO_MUTED: AtomicBool = AtomicBool::new(false);
static AUDIO_GAIN_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0f
static AUDIO_STATE: AtomicU8 = AtomicU8::new(STATE_IDLE);
static AUDIO_UNDERRUNS: AtomicU64 = AtomicU64::new(0);
static AUDIO_LABEL: Mutex<String> = Mutex::new(String::new());

pub fn set_muted(muted: bool) {
    AUDIO_MUTED.store(muted, Ordering::Relaxed);
}

pub fn is_muted() -> bool {
    AUDIO_MUTED.load(Ordering::Relaxed)
}

pub fn set_gain(gain: f32) {
    let clamped = gain.clamp(0.0, 1.5);
    AUDIO_GAIN_BITS.store(clamped.to_bits(), Ordering::Relaxed);
}

pub fn gain() -> f32 {
    f32::from_bits(AUDIO_GAIN_BITS.load(Ordering::Relaxed))
}

fn set_audio_status(state: u8, label: &str) {
    AUDIO_STATE.store(state, Ordering::Relaxed);
    let mut guard = AUDIO_LABEL.lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
    guard.push_str(label);
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioSnapshot {
    pub state: &'static str,
    pub label: String,
    pub rate_hz: u32,
    pub channels: u32,
    pub layout: &'static str,
    pub gain: f32,
    pub muted: bool,
    pub underruns: u64,
}

pub fn snapshot() -> AudioSnapshot {
    let st = match AUDIO_STATE.load(Ordering::Relaxed) {
        STATE_STREAMING => "streaming",
        STATE_DISABLED => "disabled",
        _ => "idle",
    };
    let label = {
        let guard = AUDIO_LABEL.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            if st == "disabled" {
                "Disabled".to_string()
            } else {
                "48kHz Stereo".to_string()
            }
        } else {
            guard.clone()
        }
    };
    AudioSnapshot {
        state: st,
        label,
        rate_hz: AUDIO_RATE_HZ,
        channels: AUDIO_CHANNELS,
        layout: "stereo",
        gain: gain(),
        muted: is_muted(),
        underruns: AUDIO_UNDERRUNS.load(Ordering::Relaxed),
    }
}

/// Convert `hw:CARD,DEV` to `plughw:CARD,DEV` for ALSA format conversion.
pub fn alsa_plug_device(adev: Option<&str>) -> String {
    match adev {
        Some(d) if !d.is_empty() && d != "none" => {
            if let Some(rest) = d.strip_prefix("hw:") {
                format!("plughw:{rest}")
            } else {
                d.to_string()
            }
        }
        _ => "default".to_string(),
    }
}

/// Resolve the PipeWire capture source node name from `pw-dump Node` JSON,
/// honoring an explicit `--pw-node` (numeric object ID or validated node name).
pub fn resolve_audio_source_from_dump(
    dump_json: &[u8],
    pw_override: Option<&str>,
) -> Option<String> {
    if let Some(ovr) = pw_override.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(id) = audio_parse_node_id(ovr) {
            if let Some(name) = audio_graph_find_name_by_id(dump_json, id) {
                return Some(name);
            }
        } else if audio_validate_node_name(ovr) {
            return Some(ovr.to_string());
        }
    }
    let graph = audio_probe_graph(dump_json)?;
    if graph.have_source && !graph.source.name.is_empty() {
        Some(graph.source.name)
    } else {
        None
    }
}

/// Apply smooth per-frame gain ramping to stereo S16LE PCM samples to avoid
/// clicks/pops on mute or volume changes.
pub fn apply_gain_ramp_s16le(pcm: &mut [u8], current_gain: &mut f32, target_gain: f32) {
    let frames = pcm.len() / 4;
    if frames == 0 {
        return;
    }
    let start_g = *current_gain;
    let delta = target_gain - start_g;
    if delta.abs() < 1e-5 && (target_gain - 1.0).abs() < 1e-5 {
        *current_gain = target_gain;
        return;
    }
    let ramp_len = frames.min(RAMP_FRAMES);
    for f in 0..frames {
        let g = if delta.abs() < 1e-5 {
            target_gain
        } else if f < ramp_len {
            start_g + delta * ((f + 1) as f32 / ramp_len as f32)
        } else {
            target_gain
        };
        let off = f * 4;
        for ch in 0..2 {
            let idx = off + ch * 2;
            let s = i16::from_le_bytes([pcm[idx], pcm[idx + 1]]) as f32;
            let scaled = (s * g).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            pcm[idx..idx + 2].copy_from_slice(&scaled.to_le_bytes());
        }
    }
    *current_gain = target_gain;
}

fn probe_pipewire_source(pw_override: Option<&str>) -> Option<String> {
    let out = Command::new("pw-dump")
        .arg("Node")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    resolve_audio_source_from_dump(&out.stdout, pw_override)
}

fn open_sdl_audio_playback() -> SDL_AudioDeviceID {
    unsafe {
        for (k, v) in [
            ("SDL_AUDIO_DEVICE_APP_NAME", "EverLive"),
            ("SDL_AUDIO_DEVICE_STREAM_NAME", "HDMI Game Audio"),
            ("SDL_AUDIO_DEVICE_STREAM_ROLE", "game"),
        ] {
            if let (Ok(kc), Ok(vc)) = (CString::new(k), CString::new(v)) {
                SDL_SetHint(kc.as_ptr(), vc.as_ptr());
            }
        }
        if SDL_InitSubSystem(SDL_INIT_AUDIO) != 0 {
            return 0;
        }
        let desired = SDL_AudioSpec {
            freq: AUDIO_RATE_HZ as i32,
            format: AUDIO_S16LSB,
            channels: AUDIO_CHANNELS as u8,
            silence: 0,
            samples: 512,
            padding: 0,
            size: 0,
            callback: None,
            userdata: null_mut(),
        };
        let mut obtained = SDL_AudioSpec::zeroed();
        let dev = SDL_OpenAudioDevice(
            null_mut(),
            0,
            &desired,
            &mut obtained,
            SDL_AUDIO_ALLOW_SAMPLES_CHANGE,
        );
        if dev != 0 {
            SDL_PauseAudioDevice(dev, 0);
        }
        dev
    }
}

pub struct AudioPipeline {
    stop: Arc<AtomicBool>,
    child_pid: Arc<AtomicI32>,
    worker: Option<JoinHandle<()>>,
}

impl AudioPipeline {
    pub fn start(
        no_audio: bool,
        audio_dev: Option<String>,
        pw_node: Option<String>,
        audio_tap: Option<String>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let child_pid = Arc::new(AtomicI32::new(0));
        AUDIO_UNDERRUNS.store(0, Ordering::Relaxed);

        if no_audio || audio_dev.as_deref() == Some("none") {
            set_audio_status(STATE_DISABLED, "Disabled");
            return Self {
                stop,
                child_pid,
                worker: None,
            };
        }

        set_audio_status(STATE_IDLE, "Initializing…");
        let stop_w = Arc::clone(&stop);
        let pid_w = Arc::clone(&child_pid);

        let worker = std::thread::Builder::new()
            .name("uvc-audio".into())
            .spawn(move || {
                let mut tap_started = false;
                if let Some(ref node) = audio_tap {
                    if audio_tap_start(Some(node)) == 0 {
                        audio_tap_set_format(AUDIO_RATE_HZ, AUDIO_CHANNELS);
                        tap_started = true;
                    }
                }

                let sdl_dev = open_sdl_audio_playback();
                let mut cur_gain = if is_muted() { 0.0 } else { gain() };
                let mut backoff_ms = 500u64;

                while !stop_w.load(Ordering::Relaxed) {
                    let pw_source = probe_pipewire_source(pw_node.as_deref());
                    let (mut cmd, label) = if let Some(ref node) = pw_source {
                        let mut c = Command::new("pw-record");
                        c.args([
                            "--target",
                            node,
                            "--rate",
                            "48000",
                            "--channels",
                            "2",
                            "--format",
                            "s16",
                            "--raw",
                            "-",
                        ]);
                        (c, "PipeWire 48kHz")
                    } else {
                        let dev = alsa_plug_device(audio_dev.as_deref());
                        let mut c = Command::new("arecord");
                        c.args([
                            "-D",
                            &dev,
                            "-t",
                            "raw",
                            "-f",
                            "S16_LE",
                            "-c",
                            "2",
                            "-r",
                            "48000",
                            "--period-time=20000",
                            "--buffer-time=200000",
                            "-q",
                            "-",
                        ]);
                        (c, "ALSA 48kHz")
                    };

                    cmd.stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());

                    match cmd.spawn() {
                        Ok(mut child) => {
                            pid_w.store(child.id() as i32, Ordering::SeqCst);
                            let mut stdout = child.stdout.take();
                            let mut buf = [0u8; CHUNK_BYTES];
                            let mut streamed = false;

                            if let Some(ref mut reader) = stdout {
                                while !stop_w.load(Ordering::Relaxed) {
                                    match reader.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(n) => {
                                            if !streamed {
                                                streamed = true;
                                                backoff_ms = 500;
                                                set_audio_status(STATE_STREAMING, label);
                                            }
                                            let aligned = n - (n % 4);
                                            if aligned == 0 {
                                                continue;
                                            }
                                            if tap_started && audio_tap_active() {
                                                audio_tap_write(&buf[..aligned], 16);
                                            }
                                            let target = if is_muted() { 0.0 } else { gain() };
                                            apply_gain_ramp_s16le(
                                                &mut buf[..aligned],
                                                &mut cur_gain,
                                                target,
                                            );
                                            if sdl_dev != 0 {
                                                unsafe {
                                                    if SDL_GetQueuedAudioSize(sdl_dev)
                                                        > MAX_QUEUED_BYTES
                                                    {
                                                        SDL_ClearQueuedAudio(sdl_dev);
                                                        AUDIO_UNDERRUNS
                                                            .fetch_add(1, Ordering::Relaxed);
                                                    }
                                                    SDL_QueueAudio(
                                                        sdl_dev,
                                                        buf.as_ptr().cast(),
                                                        aligned as u32,
                                                    );
                                                }
                                            }
                                        }
                                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                                            continue;
                                        }
                                        Err(_) => break,
                                    }
                                }
                            }

                            pid_w.store(0, Ordering::SeqCst);
                            let _ = child.kill();
                            let _ = child.wait();
                            set_audio_status(STATE_IDLE, "Reconnecting…");
                        }
                        Err(_) => {
                            set_audio_status(STATE_IDLE, "No audio capture");
                        }
                    }

                    let mut slept = 0u64;
                    while slept < backoff_ms && !stop_w.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                        slept += 50;
                    }
                    backoff_ms = (backoff_ms * 2).min(4_000);
                }

                if sdl_dev != 0 {
                    unsafe { SDL_CloseAudioDevice(sdl_dev) };
                }
                if tap_started {
                    audio_tap_stop();
                }
                set_audio_status(STATE_IDLE, "Stopped");
            })
            .ok();

        Self {
            stop,
            child_pid,
            worker,
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let pid = self.child_pid.swap(0, Ordering::SeqCst);
        if pid > 0 {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioPipeline {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alsa_plug_device_maps_hw_prefix() {
        assert_eq!(alsa_plug_device(None), "default");
        assert_eq!(alsa_plug_device(Some("none")), "default");
        assert_eq!(alsa_plug_device(Some("hw:2,0")), "plughw:2,0");
        assert_eq!(alsa_plug_device(Some("pulse")), "pulse");
    }

    #[test]
    fn apply_gain_ramp_mutes_boosts_and_clamps() {
        // Unity is a no-op.
        let mut pcm = [0x00, 0x10, 0x00, 0xF0, 0x00, 0x20, 0x00, 0xE0];
        let orig = pcm;
        let mut cur = 1.0;
        apply_gain_ramp_s16le(&mut pcm, &mut cur, 1.0);
        assert_eq!(pcm, orig);

        // Mute ramps down to zero.
        let mut buf = vec![0u8; 4 * 300];
        for f in 0..300 {
            let s = 10_000i16.to_le_bytes();
            buf[f * 4..f * 4 + 2].copy_from_slice(&s);
            buf[f * 4 + 2..f * 4 + 4].copy_from_slice(&s);
        }
        let mut g = 1.0;
        apply_gain_ramp_s16le(&mut buf, &mut g, 0.0);
        assert_eq!(g, 0.0);
        let first = i16::from_le_bytes([buf[0], buf[1]]);
        let last = i16::from_le_bytes([buf[299 * 4], buf[299 * 4 + 1]]);
        assert!(first > 0 && first < 10_000);
        assert_eq!(last, 0);

        // Boost clamps to i16::MAX.
        let mut loud = [0x00, 0x70, 0x00, 0x70];
        let mut g2 = 1.5;
        apply_gain_ramp_s16le(&mut loud, &mut g2, 1.5);
        assert_eq!(i16::from_le_bytes([loud[0], loud[1]]), i16::MAX);
    }

    #[test]
    fn resolve_audio_source_prefers_override_or_probed_usb_card() {
        let dump = br#"[
            {
                "id": 42,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source",
                        "node.name": "alsa_input.usb-AVerMedia_Live_Gamer_ULTRA_2.1-00.analog-stereo",
                        "node.description": "Live Gamer 4K",
                        "alsa.id": "A4K"
                    }
                }
            }
        ]"#;
        assert_eq!(
            resolve_audio_source_from_dump(dump, None).as_deref(),
            Some("alsa_input.usb-AVerMedia_Live_Gamer_ULTRA_2.1-00.analog-stereo")
        );
        assert_eq!(
            resolve_audio_source_from_dump(dump, Some("42")).as_deref(),
            Some("alsa_input.usb-AVerMedia_Live_Gamer_ULTRA_2.1-00.analog-stereo")
        );
        assert_eq!(
            resolve_audio_source_from_dump(dump, Some("custom.node.name")).as_deref(),
            Some("custom.node.name")
        );
    }

    #[test]
    fn snapshot_reflects_atomics() {
        set_muted(true);
        set_gain(1.25);
        let snap = snapshot();
        assert!(snap.muted);
        assert!((snap.gain - 1.25).abs() < 1e-4);
        assert_eq!(snap.rate_hz, 48_000);
        assert_eq!(snap.channels, 2);
        set_muted(false);
        set_gain(1.0);
    }
}
