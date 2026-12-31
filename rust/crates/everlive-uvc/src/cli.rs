// SPDX-License-Identifier: GPL-2.0-only
//! CLI argument parser for `everlive-display`, matching `everlive_display.c`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelPref {
    Auto,
    Yuyv,
    Nv12,
    Mjpeg,
    Bgr24,
    Rgb32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayConfig {
    pub device: Option<String>,
    pub audio_dev: Option<String>,
    pub pw_node: Option<String>,
    pub no_audio: bool,
    pub fullscreen: bool,
    pub vsync: bool,
    pub streamer_mode: bool,
    pub headless: bool,
    pub osd_enabled: bool,
    pub osd_pos: String,
    pub hdr_mode: i32,
    pub hdr_exposure: f32,
    pub pixel_pref: PixelPref,
    pub parent_winid: u64,
    pub volume: f32,
    pub ipc_socket: Option<String>,
    pub shm_name: String,
    pub aspect: String,
    pub scale: String,
    pub audio_tap: Option<String>,
    pub fg_mode: String,
    pub fg_multiplier: i32,
    pub fg_dedup: bool,
    pub fg_hud_protect: i32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            device: None,
            audio_dev: None,
            pw_node: None,
            no_audio: false,
            fullscreen: false,
            vsync: true,
            streamer_mode: false,
            headless: false,
            osd_enabled: true,
            osd_pos: "top".into(),
            hdr_mode: 0,
            hdr_exposure: 0.0,
            pixel_pref: PixelPref::Auto,
            parent_winid: 0,
            volume: 1.0,
            ipc_socket: None,
            shm_name: "/uvc_v4l2_shm".into(),
            aspect: "auto".into(),
            scale: "fit".into(),
            audio_tap: None,
            fg_mode: "off".into(),
            fg_multiplier: 2,
            fg_dedup: false,
            fg_hud_protect: 0,
        }
    }
}

pub enum CliAction {
    Run(Box<DisplayConfig>),
    Help,
}

pub fn valid_pw_node(node: &str) -> bool {
    !node.is_empty()
        && node.len() <= 128
        && node
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'+' | b'-'))
}

pub fn usage(prog: &str) -> String {
    format!(
        "Usage: {prog} [-f|--fullscreen] [--vsync|--no-vsync] [-s|--streamer-mode] \
         [--hdr auto|on|off] [--exposure 1.0-40.0] [-F yuyv|nv12|mjpg|bgr24|rgb32] \
         [-d /dev/videoX] [-a hw:CARD,DEV|none] [--pw-node name|id] [-w wid] [--no-audio]\n"
    )
}

pub fn parse_args<I, S>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = DisplayConfig::default();
    let mut it = args.into_iter().peekable();
    let _prog = it.next();
    while let Some(raw) = it.next() {
        let a = raw.as_ref();
        match a {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-f" | "--fullscreen" => cfg.fullscreen = true,
            "--vsync" => cfg.vsync = true,
            "--no-vsync" => cfg.vsync = false,
            "-s" | "--streamer-mode" | "--clean" => {
                cfg.streamer_mode = true;
                cfg.osd_enabled = false;
            }
            "--headless" => cfg.headless = true,
            "--osd" => cfg.osd_enabled = true,
            "--no-osd" => cfg.osd_enabled = false,
            "--no-audio" | "-n" => {
                cfg.no_audio = true;
                cfg.audio_dev = Some("none".into());
            }
            "-d" | "--device" => {
                let v = it.next().ok_or("missing value for --device")?;
                cfg.device = Some(v.as_ref().to_string());
            }
            "-a" | "--audio" => {
                let v = it.next().ok_or("missing value for --audio")?;
                cfg.audio_dev = Some(v.as_ref().to_string());
            }
            "--pw-node" => {
                let v = it.next().ok_or("missing value for --pw-node")?;
                if valid_pw_node(v.as_ref()) {
                    cfg.pw_node = Some(v.as_ref().to_string());
                }
            }
            "-F" | "--format" => {
                let v = it.next().ok_or("missing value for --format")?;
                cfg.pixel_pref = match v.as_ref().to_ascii_lowercase().as_str() {
                    "yuyv" | "yuy2" => PixelPref::Yuyv,
                    "nv12" => PixelPref::Nv12,
                    "mjpg" | "mjpeg" => PixelPref::Mjpeg,
                    "bgr24" | "bgr3" | "rgb" => PixelPref::Bgr24,
                    "rgb32" | "rgb4" | "bgrx" | "rgba" => PixelPref::Rgb32,
                    _ => PixelPref::Auto,
                };
            }
            "--hdr" => {
                let v = it.next().ok_or("missing value for --hdr")?;
                cfg.hdr_mode = match v.as_ref().to_ascii_lowercase().as_str() {
                    "off" | "sdr" | "0" => 2,
                    "on" | "1" => 1,
                    _ => 0,
                };
            }
            "--no-hdr" => cfg.hdr_mode = 2,
            "--exposure" => {
                let v = it.next().ok_or("missing value for --exposure")?;
                if let Ok(x) = v.as_ref().parse::<f32>() {
                    if (-2.0..=40.0).contains(&x) {
                        cfg.hdr_exposure = x;
                    }
                }
            }
            "-w" | "--wid" | "--parent-winid" => {
                let v = it.next().ok_or("missing value for --parent-winid")?;
                if let Ok(w) = v.as_ref().parse::<u64>() {
                    cfg.parent_winid = w;
                }
            }
            "-v" | "--volume" => {
                let v = it.next().ok_or("missing value for --volume")?;
                if let Ok(vol) = v.as_ref().parse::<f32>() {
                    cfg.volume = vol.clamp(0.0, 1.5);
                }
            }
            "--ipc-socket" => {
                let v = it.next().ok_or("missing value for --ipc-socket")?;
                cfg.ipc_socket = Some(v.as_ref().to_string());
            }
            "--shm-name" => {
                let v = it.next().ok_or("missing value for --shm-name")?;
                cfg.shm_name = v.as_ref().to_string();
            }
            "--aspect" => {
                let v = it.next().ok_or("missing value for --aspect")?;
                cfg.aspect = v.as_ref().to_string();
            }
            "--scale" => {
                let v = it.next().ok_or("missing value for --scale")?;
                cfg.scale = v.as_ref().to_string();
            }
            "--osd-pos" => {
                let v = it.next().ok_or("missing value for --osd-pos")?;
                cfg.osd_pos = v.as_ref().to_string();
            }
            "--audio-tap" => {
                if let Some(next) = it.peek().map(|s| s.as_ref().to_string()) {
                    if !next.starts_with('-') && valid_pw_node(&next) {
                        it.next();
                        cfg.audio_tap = Some(next);
                    } else {
                        cfg.audio_tap =
                            Some(everlive_core::audio_tap::AUDIO_TAP_DEFAULT.to_string());
                    }
                } else {
                    cfg.audio_tap = Some(everlive_core::audio_tap::AUDIO_TAP_DEFAULT.to_string());
                }
            }
            s if s.starts_with("--audio-tap=") => {
                let node = &s["--audio-tap=".len()..];
                if valid_pw_node(node) {
                    cfg.audio_tap = Some(node.to_string());
                } else {
                    cfg.audio_tap = Some(everlive_core::audio_tap::AUDIO_TAP_DEFAULT.to_string());
                }
            }
            "--framegen" => {
                let v = it.next().ok_or("missing value for --framegen")?;
                cfg.fg_mode = v.as_ref().to_string();
            }
            "--fg-mult" => {
                let v = it.next().ok_or("missing value for --fg-mult")?;
                if let Ok(m) = v.as_ref().parse::<i32>() {
                    cfg.fg_multiplier = m.clamp(1, 4);
                }
            }
            "--fg-dedup" => {
                cfg.fg_dedup = true;
            }
            "--fg-hud" => {
                let v = it.next().ok_or("missing value for --fg-hud")?;
                cfg.fg_hud_protect = match v.as_ref().to_ascii_lowercase().as_str() {
                    "crosshair" | "1" => 1,
                    "subtitles" | "2" => 2,
                    "corners" | "3" => 3,
                    "all" | "4" => 4,
                    _ => 0,
                };
            }
            _ => {}
        }
    }
    Ok(CliAction::Run(Box::new(cfg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_everlive_display_cli_flags() {
        let act = parse_args([
            "everlive-display",
            "-d",
            "/dev/video2",
            "--pw-node",
            "alsa_input.usb-00",
            "-F",
            "mjpg",
            "--hdr",
            "on",
            "--exposure",
            "12.5",
            "-w",
            "56623105",
            "-v",
            "0.8",
            "--no-vsync",
            "-s",
            "-f",
        ])
        .unwrap();
        let CliAction::Run(cfg) = act else {
            panic!("expected Run");
        };
        assert_eq!(cfg.device.as_deref(), Some("/dev/video2"));
        assert_eq!(cfg.pw_node.as_deref(), Some("alsa_input.usb-00"));
        assert_eq!(cfg.pixel_pref, PixelPref::Mjpeg);
        assert_eq!(cfg.hdr_mode, 1);
        assert!((cfg.hdr_exposure - 12.5).abs() < 1e-4);
        assert_eq!(cfg.parent_winid, 56623105);
        assert!((cfg.volume - 0.8).abs() < 1e-4);
        assert!(!cfg.vsync);
        assert!(cfg.streamer_mode);
        assert!(cfg.fullscreen);
    }

    #[test]
    fn rejects_invalid_pw_node() {
        assert!(valid_pw_node("alsa_input.usb-00:1+2"));
        assert!(!valid_pw_node("bad node;rm"));
    }

    #[test]
    fn parses_audio_tap_and_framegen_flags() {
        let act = parse_args([
            "everlive-display",
            "--audio-tap",
            "--framegen",
            "2x",
            "--fg-mult",
            "3",
            "--fg-dedup",
            "--fg-hud",
            "crosshair",
            "--exposure",
            "-0.5",
        ])
        .unwrap();
        let CliAction::Run(cfg) = act else {
            panic!("expected Run");
        };
        assert_eq!(
            cfg.audio_tap.as_deref(),
            Some(everlive_core::audio_tap::AUDIO_TAP_DEFAULT)
        );
        assert_eq!(cfg.fg_mode, "2x");
        assert_eq!(cfg.fg_multiplier, 3);
        assert!(cfg.fg_dedup);
        assert_eq!(cfg.fg_hud_protect, 1);
        assert!((cfg.hdr_exposure + 0.5).abs() < 1e-4);
    }
}
