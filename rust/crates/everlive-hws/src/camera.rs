// SPDX-License-Identifier: GPL-2.0-only
//! HWS UHD virtual-camera frame-store publisher.
//!
//! Faithful port of `tools/openhws-userd/src/hws_camera.c`. Live frames are
//! published from the output thread; with no signal the standby card is
//! published at ~30 fps, which keeps the heartbeat fresh.
//!
//! Differences from C, all semantics-preserving (same rationale as the
//! GC573 camera port):
//! - C file-scope globals (`g_fs`, `g_shm_name[64]`) live in `CameraState`
//!   behind a `Mutex`, making a stop racing a publish impossible instead of
//!   a C use-after-free.
//! - `camera_shm_name` returns an owned `String`; `camera_start` takes
//!   `Option<&str>` where C takes nullable pointers.
//! - The create-failure warning reproduces C's errno dance exactly:
//!   `errno = 0; fs = create(...); err = errno ? errno : EIO`.

use std::sync::{Mutex, MutexGuard};

use everlive_core::framestore::{FrameStore, FrameStoreConfig};

use crate::regs::{HWS_MAX_HEIGHT, HWS_MAX_WIDTH};

/// C `HWS_CAMERA_SHM_NAME` ("/hwsuhd_v4l2_shm") — also printed by the
/// streamer's usage text.
pub const CAMERA_SHM_NAME: &str = "/hwsuhd_v4l2_shm";

/// C: `static char g_shm_name[64] = HWS_CAMERA_SHM_NAME;`
/// (`"/hwsuhd_v4l2_shm"`).
const SHM_NAME_CAP: usize = 64;
const DEFAULT_SHM_NAME: &[u8] = b"/hwsuhd_v4l2_shm";
/// C: config `frame_stride = HWS_MAX_WIDTH * HWS_MAX_HEIGHT * 2U`.
const FRAME_STRIDE: u32 = HWS_MAX_WIDTH * HWS_MAX_HEIGHT * 2;

struct CameraState {
    fs: Option<Box<FrameStore>>,
    /// NUL-terminated name buffer, mirroring C's `char[64]`.
    shm_name: [u8; SHM_NAME_CAP],
}

impl CameraState {
    const fn new() -> Self {
        let mut shm_name = [0u8; SHM_NAME_CAP];
        let mut i = 0;
        while i < DEFAULT_SHM_NAME.len() {
            shm_name[i] = DEFAULT_SHM_NAME[i];
            i += 1;
        }
        CameraState { fs: None, shm_name }
    }

    fn shm_name_str(&self) -> &str {
        let len = self
            .shm_name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(SHM_NAME_CAP);
        // The buffer only ever holds bytes written from valid UTF-8
        // names (resolve_name output or the ASCII default).
        std::str::from_utf8(&self.shm_name[..len]).unwrap_or("")
    }

    fn set_shm_name(&mut self, resolved: &[u8; SHM_NAME_CAP]) {
        // C: snprintf(g_shm_name, sizeof(g_shm_name), "%s", resolved) —
        // resolved is NUL-terminated within the same 64-byte capacity, so
        // the copy always fits.
        let len = resolved
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(SHM_NAME_CAP);
        self.shm_name = [0u8; SHM_NAME_CAP];
        self.shm_name[..len].copy_from_slice(&resolved[..len]);
    }
}

static STATE: Mutex<CameraState> = Mutex::new(CameraState::new());

fn state() -> MutexGuard<'static, CameraState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `strerror(err)` as an owned String.
fn strerror(err: i32) -> String {
    // SAFETY: strerror returns a valid NUL-terminated static string for
    // any errnum (POSIX guarantees non-NULL).
    unsafe {
        let p = libc::strerror(err);
        if p.is_null() {
            return format!("unknown error {err}");
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// Port of `hws_camera_start`. `pci_bdf`/`shm_override` map C's nullable
/// `const char *` parameters. Returns `Ok(())` on success (including the
/// already-started no-op) or the negative errno C would return.
pub fn camera_start(pci_bdf: Option<&str>, shm_override: Option<&str>) -> Result<(), i32> {
    let mut st = state();
    if st.fs.is_some() {
        return Ok(());
    }

    let mut resolved = [0u8; SHM_NAME_CAP];
    let ret = FrameStore::resolve_name("hwsuhd", pci_bdf, shm_override, &mut resolved);
    if ret < 0 {
        // C: fprintf(stderr, "[HWS-USER][WARN] virtual camera SHM name
        // invalid: %s\n", strerror(-ret));
        eprintln!(
            "[HWS-USER][WARN] virtual camera SHM name invalid: {}",
            strerror(-ret)
        );
        return Err(ret);
    }
    st.set_shm_name(&resolved);

    // C: struct everlive_framestore_config cfg = { .name = g_shm_name,
    // .pci_bdf = pci_bdf, .port_count = 1, .slot_count = 3,
    // .frame_stride = HWS_MAX_WIDTH * HWS_MAX_HEIGHT * 2U }.
    // errno = 0; g_fs = everlive_framestore_create(&cfg);
    let fs = {
        let cfg = FrameStoreConfig {
            name: st.shm_name_str(),
            pci_bdf,
            port_count: 1,
            slot_count: 3,
            frame_stride: FRAME_STRIDE,
        };
        // SAFETY: __errno_location returns a valid thread-local pointer;
        // C zeroes errno before create for the same reason.
        unsafe { *libc::__errno_location() = 0 };
        FrameStore::create(&cfg)
    };

    match fs {
        Some(fs) => {
            st.fs = Some(fs);
            Ok(())
        }
        None => {
            // C: err = errno ? errno : EIO; fprintf(stderr, "[HWS-USER][WARN]
            // virtual camera frame store unavailable: %s\n", strerror(err));
            // return -err;
            // SAFETY: see the zeroing above; reads the thread-local errno.
            let errno = unsafe { *libc::__errno_location() };
            let err = if errno != 0 { errno } else { libc::EIO };
            eprintln!(
                "[HWS-USER][WARN] virtual camera frame store unavailable: {}",
                strerror(err)
            );
            Err(-err)
        }
    }
}

/// Port of `hws_camera_stop`.
pub fn camera_stop() {
    let mut st = state();
    // C: everlive_framestore_destroy(g_fs); g_fs = NULL. Dropping the Box
    // runs FrameStore's Drop (munmap/close/unlink), which mirrors
    // everlive_framestore_destroy.
    st.fs.take();
}

/// Port of `hws_camera_shm_name` (C returns the internal `char *`).
pub fn camera_shm_name() -> String {
    state().shm_name_str().to_string()
}

/// Port of `hws_camera_active`.
pub fn camera_active() -> bool {
    state().fs.is_some()
}

/// Port of `hws_camera_publish`: publish one frame on port 0.
/// `frame.len()` is C's `bytes` parameter.
pub fn camera_publish(frame: &[u8], width: u32, height: u32, no_signal: bool) -> bool {
    let st = state();
    let Some(fs) = st.fs.as_ref() else {
        return false;
    };
    // C: if (!g_fs || !frame || !bytes || bytes > frame_stride) return false;
    if frame.is_empty() {
        return false;
    }
    if frame.len() > fs.frame_stride() as usize {
        return false;
    }

    // C: everlive_framestore_publish(g_fs, 0, frame, bytes, width, height,
    // no_signal, !no_signal)
    fs.publish(0, frame, width, height, no_signal, !no_signal)
}

/// Port of `hws_camera_mark_no_signal`.
pub fn camera_mark_no_signal() {
    let st = state();
    if let Some(fs) = st.fs.as_ref() {
        fs.mark_no_signal(0);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Serialize tests: they all share the global camera state (cargo runs
    /// tests in parallel threads).
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    /// Unique SHM name for a test (parallel-safe, cleaned up on stop).
    fn test_name(tag: &str) -> String {
        format!("/hwsuhd_camera_test_{}_{}", std::process::id(), tag)
    }

    #[test]
    fn default_state() {
        let _g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // Order-independent: tests share the global state, and C's
        // camera_stop does not reset the name, so capture it first.
        let name_before = camera_shm_name();
        assert!(name_before.starts_with('/'));
        assert!(name_before.len() < SHM_NAME_CAP);

        camera_stop();
        assert!(!camera_active());
        // C: stop clears only g_fs, not g_shm_name.
        assert_eq!(camera_shm_name(), name_before);
        // Publish/mark while inactive are no-ops.
        assert!(!camera_publish(&[0u8; 64], 8, 4, false));
        camera_mark_no_signal();
    }

    #[test]
    fn start_publish_stop_roundtrip() {
        let _g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        camera_stop();
        let name = test_name("roundtrip");
        let ret = camera_start(None, Some(&name));
        assert_eq!(ret, Ok(()), "camera_start failed: {:?}", ret);
        assert!(camera_active());
        assert_eq!(camera_shm_name(), name);
        // Second start is a no-op.
        assert_eq!(camera_start(None, Some(&name)), Ok(()));

        // Publish a small frame; stride check rejects oversized buffers.
        let frame = vec![0xAB; 64 * 64 * 2];
        assert!(camera_publish(&frame, 64, 64, false));
        assert!(!camera_publish(&[], 64, 64, false));
        let big = vec![0u8; FRAME_STRIDE as usize + 1];
        assert!(!camera_publish(&big, 64, 64, false));

        camera_mark_no_signal();
        camera_stop();
        assert!(!camera_active());
        assert!(!camera_publish(&frame, 64, 64, false));
        // SHM file removed by stop (Drop unlinks).
        let path = std::path::PathBuf::from(format!("/dev/shm/{}", &name[1..]));
        assert!(!path.exists(), "SHM file should be unlinked on stop");
    }

    #[test]
    fn invalid_shm_name_rejected() {
        let _g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        camera_stop();
        // resolve_name rejects names that are not absolute / too long.
        let ret = camera_start(None, Some("relative_name"));
        assert!(ret.is_err(), "relative SHM name must be rejected");
        assert!(!camera_active());
    }
}
