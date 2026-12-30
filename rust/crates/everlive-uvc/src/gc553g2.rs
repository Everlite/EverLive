// SPDX-License-Identifier: GPL-2.0-only
//! AVerMedia Live Gamer ULTRA 2.1 (GC553G2, USB `07ca:2553`) control module,
//! ported from `tools/everlive/gc553g2_control.py`.
//!
//! Uses `dlopen("libusb-1.0.so.0")` so no `libusb-1.0-dev` headers are required
//! at compile time.

use std::ffi::{c_int, c_void, CStr};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const GC553G2_VID: &str = "07ca";
pub const GC553G2_PID: &str = "2553";
pub const UVC_XU_ID: u16 = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct HdmiTiming {
    pub width: u16,
    pub height: u16,
    pub refresh_hz: f64,
    pub interlaced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gc553g2Identity {
    pub sysfs_path: String,
    pub bus_id: String,
    pub busnum: u8,
    pub devnum: u8,
    pub product: String,
    pub serial: String,
    pub video_node: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gc553g2Status {
    pub identity: Option<Gc553g2Identity>,
    pub firmware: Option<String>,
    pub timing: Option<HdmiTiming>,
    pub edid_mode: Option<String>,
    pub hdmi_preset: Option<String>,
    pub hdcp_detection: Option<bool>,
    pub hdr_to_sdr: Option<bool>,
    pub descriptor_index: Option<u8>,
    pub mjpeg_4k_rates: Vec<u32>,
    pub at_error: Option<String>,
}

fn read_sysfs_text(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn find_gc553g2_devices(sys_usb: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(sys_usb) else {
        return Vec::new();
    };
    let mut devs = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        let vid = read_sysfs_text(&p, "idVendor").to_ascii_lowercase();
        let pid = read_sysfs_text(&p, "idProduct").to_ascii_lowercase();
        if vid == GC553G2_VID && pid == GC553G2_PID {
            devs.push(p);
        }
    }
    devs.sort();
    devs
}

pub fn find_gc553g2_video_node(usb_dev: &Path, sys_video: &Path) -> Option<String> {
    let target_name = usb_dev.file_name()?.to_string_lossy();
    let entries = fs::read_dir(sys_video).ok()?;
    let mut nodes: Vec<String> = Vec::new();
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("video") {
            continue;
        }
        let Ok(real) = fs::canonicalize(ent.path().join("device")) else {
            continue;
        };
        if real.to_string_lossy().contains(target_name.as_ref()) {
            nodes.push(format!("/dev/{name}"));
        }
    }
    nodes.sort();
    nodes.into_iter().next()
}

pub fn read_usb_identity(usb_dev: &Path, sys_video: &Path) -> Gc553g2Identity {
    Gc553g2Identity {
        sysfs_path: usb_dev.to_string_lossy().into_owned(),
        bus_id: usb_dev
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        busnum: read_sysfs_text(usb_dev, "busnum").parse().unwrap_or(0),
        devnum: read_sysfs_text(usb_dev, "devnum").parse().unwrap_or(0),
        product: read_sysfs_text(usb_dev, "product"),
        serial: read_sysfs_text(usb_dev, "serial"),
        video_node: find_gc553g2_video_node(usb_dev, sys_video),
    }
}

/// Encode an AVerMedia 0xA1 AT command packet with two's-complement checksum.
pub fn build_at_packet(command: u32, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + data.len());
    body.extend_from_slice(&command.to_le_bytes());
    body.extend_from_slice(data);
    let mut payload = Vec::with_capacity(5 + body.len());
    if body.len() < 127 {
        payload.push(0xA1);
        payload.push(((body.len() + 2) & 127) as u8);
        payload.push(0);
        payload.push(0);
    } else {
        let len = body.len() + 1;
        payload.push(0xA1);
        payload.push((0x80 | (len >> 8)) as u8);
        payload.push((len & 255) as u8);
        payload.push(0);
    }
    payload.extend_from_slice(&body);
    let sum: u8 = payload.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    payload.push(0u8.wrapping_sub(sum));
    payload
}

/// Encode AT `0xB0` command to toggle USB descriptor index (`0`=60Hz, `1`=120/144Hz).
pub fn build_descriptor_switch_packet(index: u8) -> Result<Vec<u8>, String> {
    if index > 1 {
        return Err("Descriptor index must be 0 or 1".into());
    }
    let mut data = Vec::with_capacity(8);
    data.extend_from_slice(&1u32.to_le_bytes());
    data.extend_from_slice(&(index as u32).to_le_bytes());
    Ok(build_at_packet(0xB0, &data))
}

/// Validate checksum/header of an `0xA1` AT response and return its payload.
pub fn decode_at_response(raw: &[u8], allow_short: bool) -> Result<Vec<u8>, String> {
    if raw.len() < 3 || raw[0] != 0xA1 {
        return Err("Invalid AT response header".into());
    }
    let sum: u8 = raw.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    if sum != 0 {
        return Err("Invalid AT response checksum".into());
    }
    if (raw[1] & 0x80) != 0 {
        if raw.len() < 5 || raw[3] != 0 {
            return Err("Invalid extended AT response header".into());
        }
        let encoded_len = (((raw[1] & 0x7F) as usize) << 8) | (raw[2] as usize);
        if encoded_len != raw.len() - 4 {
            return Err("Extended AT response length mismatch".into());
        }
        return Ok(raw[4..raw.len() - 1].to_vec());
    }
    if !allow_short {
        return Err("Unexpected short AT response format".into());
    }
    if raw[1] as usize != raw.len() - 3 {
        return Err("Short AT response length mismatch".into());
    }
    if raw[1] == 0 {
        return Ok(Vec::new());
    }
    if raw.len() < 5 || raw[2..4] != [0, 0] {
        return Err("Invalid short AT response header".into());
    }
    Ok(raw[4..raw.len() - 1].to_vec())
}

/// Decode the 40-byte AT `0x37` HDMI input timing payload.
pub fn decode_hdmi_timing(data: &[u8]) -> Result<HdmiTiming, String> {
    if data.len() < 40 {
        return Err("Incomplete HDMI input timing response".into());
    }
    let interlaced = (data[0] & 1) != 0;
    let height = u16::from_le_bytes([data[6], data[7]]);
    let width = u16::from_le_bytes([data[8], data[9]]);
    let refresh_hz = u16::from_le_bytes([data[14], data[15]]) as f64 / 100.0;
    if width == 0 || height == 0 || refresh_hz == 0.0 {
        return Err("HDMI input timing is not available".into());
    }
    Ok(HdmiTiming {
        width,
        height: if interlaced { height * 2 } else { height },
        refresh_hz,
        interlaced,
    })
}

/// Parse `v4l2-ctl --list-formats-ext` text for 4K (`3840x2160`) MJPEG rates.
pub fn reported_4k_mjpeg_rates(v4l2_list_output: &str) -> Vec<u32> {
    let mut in_mjpeg = false;
    let mut in_4k = false;
    let mut rates = Vec::new();
    for line in v4l2_list_output.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.contains(':') {
            in_mjpeg = t.contains("MJPG");
            in_4k = false;
            continue;
        }
        if !in_mjpeg {
            continue;
        }
        if t.starts_with("Size:") {
            in_4k = t.contains("3840x2160");
            continue;
        }
        if in_4k && t.starts_with("Interval:") {
            if let Some(open) = t.find('(') {
                let rest = &t[open + 1..];
                if let Some(num) = rest.split_whitespace().next() {
                    if let Ok(f) = num.parse::<f64>() {
                        let r = f.round() as u32;
                        if r > 0 && !rates.contains(&r) {
                            rates.push(r);
                        }
                    }
                }
            }
        }
    }
    rates.sort();
    rates
}

pub fn has_high_fps_4k_mjpeg(rates: &[u32]) -> bool {
    rates.iter().any(|&r| r >= 100)
}

// ---------------------------------------------------------------------------
// Dynamic libusb-1.0 UVC Extension Unit 4 transport
// ---------------------------------------------------------------------------

type LibusbInit = unsafe extern "C" fn(*mut *mut c_void) -> c_int;
type LibusbExit = unsafe extern "C" fn(*mut c_void);
type LibusbOpenVidPid = unsafe extern "C" fn(*mut c_void, u16, u16) -> *mut c_void;
type LibusbClose = unsafe extern "C" fn(*mut c_void);
type LibusbKernelActive = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type LibusbDetach = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type LibusbAttach = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type LibusbClaim = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type LibusbRelease = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type LibusbControlTransfer =
    unsafe extern "C" fn(*mut c_void, u8, u8, u16, u16, *mut u8, u16, libc::c_uint) -> c_int;

struct LibUsb {
    dl: *mut c_void,
    ctx: *mut c_void,
    handle: *mut c_void,
    detached: bool,
    exit: LibusbExit,
    close: LibusbClose,
    attach: LibusbAttach,
    release: LibusbRelease,
    ctrl: LibusbControlTransfer,
}

impl LibUsb {
    fn open_gc553g2() -> Result<Self, String> {
        unsafe {
            let dl = libc::dlopen(
                b"libusb-1.0.so.0\0".as_ptr() as *const libc::c_char,
                libc::RTLD_NOW,
            );
            if dl.is_null() {
                return Err("libusb-1.0.so.0 not found".into());
            }
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let p = libc::dlsym(dl, concat!($name, "\0").as_ptr() as *const libc::c_char);
                    if p.is_null() {
                        libc::dlclose(dl);
                        return Err(concat!("missing libusb symbol ", $name).into());
                    }
                    std::mem::transmute::<*mut c_void, $ty>(p)
                }};
            }
            let init = sym!("libusb_init", LibusbInit);
            let exit = sym!("libusb_exit", LibusbExit);
            let open_vp = sym!("libusb_open_device_with_vid_pid", LibusbOpenVidPid);
            let close = sym!("libusb_close", LibusbClose);
            let active = sym!("libusb_kernel_driver_active", LibusbKernelActive);
            let detach = sym!("libusb_detach_kernel_driver", LibusbDetach);
            let attach = sym!("libusb_attach_kernel_driver", LibusbAttach);
            let claim = sym!("libusb_claim_interface", LibusbClaim);
            let release = sym!("libusb_release_interface", LibusbRelease);
            let ctrl = sym!("libusb_control_transfer", LibusbControlTransfer);

            let mut ctx: *mut c_void = std::ptr::null_mut();
            if init(&mut ctx) != 0 || ctx.is_null() {
                libc::dlclose(dl);
                return Err("libusb_init failed".into());
            }
            let handle = open_vp(ctx, 0x07ca, 0x2553);
            if handle.is_null() {
                exit(ctx);
                libc::dlclose(dl);
                return Err("GC553G2 (07ca:2553) could not be opened via libusb".into());
            }
            let mut detached = false;
            if active(handle, 0) == 1 && detach(handle, 0) == 0 {
                detached = true;
            }
            if claim(handle, 0) != 0 {
                if detached {
                    attach(handle, 0);
                }
                close(handle);
                exit(ctx);
                libc::dlclose(dl);
                return Err("libusb_claim_interface(0) failed".into());
            }
            Ok(Self {
                dl,
                ctx,
                handle,
                detached,
                exit,
                close,
                attach,
                release,
                ctrl,
            })
        }
    }

    fn uvc_read(&self, selector: u16, op: u8, len: usize) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; len];
        let rc = unsafe {
            (self.ctrl)(
                self.handle,
                0xA1,
                op,
                selector << 8,
                UVC_XU_ID << 8,
                buf.as_mut_ptr(),
                len as u16,
                1000,
            )
        };
        if rc < 0 {
            Err(format!("UVC control read failed ({rc})"))
        } else {
            buf.truncate(rc as usize);
            Ok(buf)
        }
    }

    fn uvc_write(&self, selector: u16, data: &[u8]) -> Result<(), String> {
        let mut buf = data.to_vec();
        let rc = unsafe {
            (self.ctrl)(
                self.handle,
                0x21,
                0x01,
                selector << 8,
                UVC_XU_ID << 8,
                buf.as_mut_ptr(),
                buf.len() as u16,
                1000,
            )
        };
        if rc < 0 {
            Err(format!("UVC control write failed ({rc})"))
        } else {
            Ok(())
        }
    }

    fn exchange_at(&self, payload: &[u8]) -> Result<Vec<u8>, String> {
        let len_bytes = (payload.len() as u16).to_le_bytes();
        self.uvc_write(2, &len_bytes)?;
        self.uvc_write(1, payload)?;
        std::thread::sleep(Duration::from_millis(50));
        let sl = self.uvc_read(2, 0x81, 2)?;
        let n = u16::from_le_bytes([sl[0], sl[1]]) as usize;
        if n == 0 || n > 1024 {
            return Err(format!("Unexpected AT response length {n}"));
        }
        self.uvc_read(1, 0x81, n)
    }

    fn read_at_reply(&self, cmd: u32, allow_short: bool) -> Result<Vec<u8>, String> {
        let pkt = build_at_packet(cmd, &[]);
        let raw = self.exchange_at(&pkt)?;
        decode_at_response(&raw, allow_short)
    }

    fn write_at_setting(&self, cmd: u32, data: &[u8]) -> Result<(), String> {
        let pkt = build_at_packet(cmd, data);
        let _ = self.exchange_at(&pkt)?;
        Ok(())
    }
}

impl Drop for LibUsb {
    fn drop(&mut self) {
        unsafe {
            (self.release)(self.handle, 0);
            if self.detached {
                (self.attach)(self.handle, 0);
            }
            (self.close)(self.handle);
            (self.exit)(self.ctx);
            libc::dlclose(self.dl);
        }
    }
}

pub fn query_device_status(include_at: bool) -> Gc553g2Status {
    let devs = find_gc553g2_devices(Path::new("/sys/bus/usb/devices"));
    let Some(dev) = devs.first() else {
        return Gc553g2Status {
            at_error: Some("No GC553G2 (07ca:2553) found".into()),
            ..Default::default()
        };
    };
    let identity = read_usb_identity(dev, Path::new("/sys/class/video4linux"));
    let mut rates = Vec::new();
    if let Some(node) = &identity.video_node {
        if let Ok(out) = std::process::Command::new("v4l2-ctl")
            .args(["-d", node, "--list-formats-ext"])
            .output()
        {
            rates = reported_4k_mjpeg_rates(&String::from_utf8_lossy(&out.stdout));
        }
    }
    let mut st = Gc553g2Status {
        identity: Some(identity),
        mjpeg_4k_rates: rates,
        ..Default::default()
    };
    if !include_at {
        return st;
    }
    match LibUsb::open_gc553g2() {
        Ok(usb) => {
            if let Ok(fw) = usb.read_at_reply(0x01, true) {
                if let Ok(s) = CStr::from_bytes_until_nul(&fw) {
                    st.firmware = Some(s.to_string_lossy().into_owned());
                } else {
                    st.firmware = Some(String::from_utf8_lossy(&fw).trim().to_string());
                }
            }
            if let Ok(t) = usb.read_at_reply(0x37, true) {
                st.timing = decode_hdmi_timing(&t).ok();
            }
            if let Ok(e) = usb.read_at_reply(0x4E, true) {
                st.edid_mode = match e.first().copied() {
                    Some(0) => Some("merge".into()),
                    Some(1) => Some("copy".into()),
                    Some(2) => Some("internal".into()),
                    _ => None,
                };
            }
            if let Ok(p) = usb.read_at_reply(0x56, true) {
                st.hdmi_preset = match p.first().copied() {
                    Some(0) => Some("2.1-144".into()),
                    Some(1) => Some("2.1-120".into()),
                    Some(2) => Some("2.0".into()),
                    _ => None,
                };
            }
            if let Ok(h) = usb.read_at_reply(0x76, true) {
                st.hdcp_detection = h.first().map(|&b| b != 0);
            }
            if let Ok(hdr) = usb.read_at_reply(0x72, true) {
                st.hdr_to_sdr = hdr.first().map(|&b| b != 0);
            }
            if let Ok(idx) = usb.read_at_reply(0xB1, false) {
                if idx.len() >= 5 {
                    st.descriptor_index = Some(idx[4]);
                }
            }
        }
        Err(e) => st.at_error = Some(e),
    }
    st
}

pub fn set_edid_mode(mode: &str) -> Result<(), String> {
    let code: u32 = match mode {
        "merge" => 0,
        "copy" => 1,
        "internal" => 2,
        _ => return Err(format!("Unsupported EDID mode: {mode}")),
    };
    let usb = LibUsb::open_gc553g2()?;
    usb.write_at_setting(0x4D, &code.to_le_bytes())
}

pub fn set_hdmi_preset(preset: &str) -> Result<(), String> {
    let code: u8 = match preset {
        "2.1-144" => 0,
        "2.1-120" => 1,
        "2.0" => 2,
        _ => return Err(format!("Unsupported HDMI preset: {preset}")),
    };
    let usb = LibUsb::open_gc553g2()?;
    usb.write_at_setting(0x55, &[code])
}

pub fn set_hdcp_detection(enabled: bool) -> Result<(), String> {
    let usb = LibUsb::open_gc553g2()?;
    usb.write_at_setting(0x03, &(enabled as u32).to_le_bytes())
}

pub fn set_hdr_to_sdr(enabled: bool) -> Result<(), String> {
    let usb = LibUsb::open_gc553g2()?;
    usb.write_at_setting(0x1F, &[enabled as u8])
}

pub fn set_descriptor_index(index: u8) -> Result<(), String> {
    let pkt = build_descriptor_switch_packet(index)?;
    let usb = LibUsb::open_gc553g2()?;
    let _ = usb.exchange_at(&pkt)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_packet_roundtrip_and_checksum() {
        let pkt = build_at_packet(0x4D, &2u32.to_le_bytes());
        assert_eq!(pkt[0], 0xA1);
        assert_eq!(pkt.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
        let decoded = decode_at_response(&pkt, true).unwrap();
        assert_eq!(decoded, [0x4D, 0, 0, 0, 2, 0, 0, 0]);
    }

    #[test]
    fn descriptor_switch_packet_validates_index() {
        assert!(build_descriptor_switch_packet(0).is_ok());
        assert!(build_descriptor_switch_packet(1).is_ok());
        assert!(build_descriptor_switch_packet(2).is_err());
    }

    #[test]
    fn decodes_hdmi_timing_payload() {
        let mut payload = [0u8; 40];
        payload[6..8].copy_from_slice(&1440u16.to_le_bytes());
        payload[8..10].copy_from_slice(&2560u16.to_le_bytes());
        payload[14..16].copy_from_slice(&11998u16.to_le_bytes());
        let t = decode_hdmi_timing(&payload).unwrap();
        assert_eq!(t.width, 2560);
        assert_eq!(t.height, 1440);
        assert!((t.refresh_hz - 119.98).abs() < 1e-4);
        assert!(!t.interlaced);
    }

    #[test]
    fn parses_4k_mjpeg_rates() {
        let txt = "\
[0]: 'MJPG' (Motion-JPEG, compressed)
    Size: Discrete 3840x2160
        Interval: Discrete 0.008s (120.000 fps)
        Interval: Discrete 0.017s (60.000 fps)
    Size: Discrete 1920x1080
        Interval: Discrete 0.004s (240.000 fps)
";
        let rates = reported_4k_mjpeg_rates(txt);
        assert_eq!(rates, vec![60, 120]);
        assert!(has_high_fps_4k_mjpeg(&rates));
    }
}
