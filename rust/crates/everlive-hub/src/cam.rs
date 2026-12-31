// SPDX-License-Identifier: GPL-2.0-only
//! PiP webcam enumeration, `everlive_camd` child-process lifecycle, and V4L2
//! camera control helpers (`VIDIOC_QUERYCAP`, `QUERYCTRL`, `G_CTRL`, `S_CTRL`).

use std::ffi::CStr;
use std::fs;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use everlive_core::v4l2::abi::{v4l2_capability, xioctl, V4L2_CAP_VIDEO_CAPTURE, VIDIOC_QUERYCAP};

const VIDIOC_QUERYCTRL: u64 = 0xC044_5624;
const VIDIOC_G_CTRL: u64 = 0xC008_561B;
const VIDIOC_S_CTRL: u64 = 0xC008_561C;

const V4L2_CTRL_FLAG_DISABLED: u32 = 0x0001;
const V4L2_CTRL_FLAG_READ_ONLY: u32 = 0x0004;
const V4L2_CID_BRIGHTNESS: u32 = 0x0098_0900;
const V4L2_CID_CONTRAST: u32 = 0x0098_0901;
const V4L2_CID_SATURATION: u32 = 0x0098_0902;
const V4L2_CID_HUE: u32 = 0x0098_0903;
const V4L2_CID_AUTO_WHITE_BALANCE: u32 = 0x0098_090C;
const V4L2_CID_GAIN: u32 = 0x0098_0913;
const V4L2_CID_WHITE_BALANCE_TEMPERATURE: u32 = 0x0098_091A;
const V4L2_CID_EXPOSURE_AUTO: u32 = 0x009A_0901;
const V4L2_CID_EXPOSURE_ABSOLUTE: u32 = 0x009A_0902;

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2QueryCtrl {
    id: u32,
    type_: u32,
    name: [u8; 32],
    minimum: i32,
    maximum: i32,
    step: i32,
    default_value: i32,
    flags: u32,
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2Control {
    id: u32,
    value: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebcamDevice {
    pub path: String,
    pub name: String,
    pub driver: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CamControl {
    pub id: u32,
    pub name: String,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default_value: i32,
    pub value: i32,
}

pub fn is_everlive_virtual_device(driver: &str, card: &str) -> bool {
    let d = driver.to_ascii_lowercase();
    let c = card.to_ascii_lowercase();
    d.contains("v4l2 loopback")
        || d.contains("v4l2loopback")
        || c.contains("everlive")
        || c.contains("gc573")
        || c.contains("gc570d")
        || c.contains("hwsuhd")
}

fn cstr_lossy(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    CStr::from_bytes_with_nul(&buf[..=end.min(buf.len().saturating_sub(1))])
        .ok()
        .and_then(|s| s.to_str().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| String::from_utf8_lossy(&buf[..end]).trim().to_string())
}

/// Enumerate real V4L2 capture webcams under `/dev/video*`.
pub fn enumerate_webcams() -> Vec<WebcamDevice> {
    let Ok(entries) = fs::read_dir("/dev") else {
        return Vec::new();
    };
    let mut paths: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("video") {
                Some(format!("/dev/{name}"))
            } else {
                None
            }
        })
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for path in paths {
        let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        let mut cap = unsafe { std::mem::zeroed::<v4l2_capability>() };
        let rc = unsafe {
            xioctl(
                file.as_raw_fd(),
                VIDIOC_QUERYCAP,
                &mut cap as *mut _ as *mut std::ffi::c_void,
            )
        };
        if rc < 0 {
            continue;
        }
        let caps = if cap.device_caps != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        if caps & V4L2_CAP_VIDEO_CAPTURE == 0 {
            continue;
        }
        let driver = cstr_lossy(&cap.driver);
        let card = cstr_lossy(&cap.card);
        if is_everlive_virtual_device(&driver, &card) {
            continue;
        }
        out.push(WebcamDevice {
            path,
            name: if card.is_empty() {
                driver.clone()
            } else {
                card
            },
            driver,
        });
    }
    out
}

pub fn query_controls(dev_path: &str) -> Vec<CamControl> {
    let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(dev_path) else {
        return Vec::new();
    };
    let fd = file.as_raw_fd();
    let ids = [
        (V4L2_CID_BRIGHTNESS, "Brightness"),
        (V4L2_CID_CONTRAST, "Contrast"),
        (V4L2_CID_SATURATION, "Saturation"),
        (V4L2_CID_HUE, "Hue"),
        (V4L2_CID_GAIN, "Gain"),
        (V4L2_CID_AUTO_WHITE_BALANCE, "Auto White Balance"),
        (V4L2_CID_WHITE_BALANCE_TEMPERATURE, "White Balance Temp"),
        (V4L2_CID_EXPOSURE_AUTO, "Auto Exposure"),
        (V4L2_CID_EXPOSURE_ABSOLUTE, "Exposure"),
    ];
    let mut out = Vec::new();
    for (id, fallback_name) in ids {
        let mut q: V4l2QueryCtrl = unsafe { std::mem::zeroed() };
        q.id = id;
        let rc = unsafe {
            xioctl(
                fd,
                VIDIOC_QUERYCTRL,
                &mut q as *mut _ as *mut std::ffi::c_void,
            )
        };
        if rc < 0 || (q.flags & (V4L2_CTRL_FLAG_DISABLED | V4L2_CTRL_FLAG_READ_ONLY)) != 0 {
            continue;
        }
        if q.maximum <= q.minimum {
            continue;
        }
        let mut ctrl = V4l2Control {
            id,
            value: q.default_value,
        };
        let _ = unsafe {
            xioctl(
                fd,
                VIDIOC_G_CTRL,
                &mut ctrl as *mut _ as *mut std::ffi::c_void,
            )
        };
        let raw_name = cstr_lossy(&q.name);
        out.push(CamControl {
            id,
            name: if raw_name.is_empty() {
                fallback_name.to_string()
            } else {
                raw_name
            },
            min: q.minimum,
            max: q.maximum,
            step: q.step.max(1),
            default_value: q.default_value,
            value: ctrl.value,
        });
    }
    out
}

pub fn reset_controls_to_defaults(dev_path: &str, controls: &mut [CamControl]) -> usize {
    let mut reset_ok = 0usize;
    for ctrl in controls.iter_mut() {
        ctrl.value = ctrl.default_value;
        if !dev_path.is_empty() && set_control(dev_path, ctrl.id, ctrl.default_value).is_ok() {
            reset_ok += 1;
        }
    }
    reset_ok
}

pub fn set_control(dev_path: &str, id: u32, value: i32) -> Result<(), String> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dev_path)
        .map_err(|e| format!("open {dev_path}: {e}"))?;
    let mut ctrl = V4l2Control { id, value };
    let rc = unsafe {
        xioctl(
            file.as_raw_fd(),
            VIDIOC_S_CTRL,
            &mut ctrl as *mut _ as *mut std::ffi::c_void,
        )
    };
    if rc < 0 {
        Err(format!("VIDIOC_S_CTRL failed for 0x{id:x}"))
    } else {
        Ok(())
    }
}

pub fn resolve_camd_bin() -> Option<String> {
    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("everlive_camd")))
        .filter(|p| p.is_file())
    {
        return Some(p.to_string_lossy().into_owned());
    }
    if let Ok(dir) = std::env::var("EVERLIVE_HUB_ENGINE_DIR") {
        let p = Path::new(&dir).join("everlive_camd");
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    crate::recorder::which("everlive_camd")
}

pub fn build_camd_args(device: &str, size: &str, fps: u32, shm: &str) -> Vec<String> {
    let mut args = Vec::new();
    if !device.is_empty() {
        args.push("-d".into());
        args.push(device.to_string());
    }
    args.extend([
        "-s".into(),
        size.to_string(),
        "-r".into(),
        fps.to_string(),
        "--shm".into(),
        shm.to_string(),
    ]);
    args
}

pub struct CamBridge {
    child: Child,
}

impl CamBridge {
    pub fn start(device: &str, shm_name: &str) -> Result<Self, String> {
        let bin = resolve_camd_bin().ok_or_else(|| {
            "everlive_camd binary not found (run `make rust` or `make cam`)".to_string()
        })?;
        let args = build_camd_args(device, "1280x720", 30, shm_name);
        let child = Command::new(&bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn {bin}: {e}"))?;
        Ok(Self { child })
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for CamBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_everlive_virtual_devices() {
        assert!(is_everlive_virtual_device(
            "v4l2 loopback",
            "EverLive Capture"
        ));
        assert!(is_everlive_virtual_device("uvcvideo", "GC573 Virtual"));
        assert!(!is_everlive_virtual_device(
            "uvcvideo",
            "NexiGo N60 FHD Webcam"
        ));
    }

    #[test]
    fn builds_expected_camd_argv() {
        let args = build_camd_args("/dev/video0", "1280x720", 30, "/everlive_cam_v4l2_shm");
        assert_eq!(
            args,
            vec![
                "-d",
                "/dev/video0",
                "-s",
                "1280x720",
                "-r",
                "30",
                "--shm",
                "/everlive_cam_v4l2_shm"
            ]
        );
    }

    #[test]
    fn reset_controls_updates_slider_values_to_defaults() {
        let mut ctrls = vec![CamControl {
            id: V4L2_CID_BRIGHTNESS,
            name: "Brightness".into(),
            min: 0,
            max: 255,
            step: 1,
            default_value: 128,
            value: 200,
        }];
        let _ = reset_controls_to_defaults("", &mut ctrls);
        assert_eq!(ctrls[0].value, 128);
    }
}
