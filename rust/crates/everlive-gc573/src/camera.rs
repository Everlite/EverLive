// SPDX-License-Identifier: GPL-2.0-only
//! GC573 virtual-camera frame-store publisher.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_camera.c`
//! (exp/native-framegen). The streamer publishes post-tonemap frames from
//! the preview thread; idle periods publish the generated standby card
//! from the main loop, which keeps the heartbeat fresh and prevents
//! OBS/Discord from showing a frozen picture.
//!
//! Differences from C, all semantics-preserving:
//! - C file-scope globals (`g_camera_fs`, `g_camera_shm_name[64]`) live in
//!   `CameraState` behind a `Mutex`. The C code accesses them unlocked
//!   from the preview/LED/main threads (a stop racing a publish would be
//!   a use-after-free in C); the mutex makes the port race-free. The lock
//!   is held for the duration of a publish (one frame copy into SHM).
//! - `camera_shm_name` returns an owned `String` (C returns the raw
//!   `char *`); `camera_start`/`camera_publish` take `Option<&str>`/`&[u8]`
//!   where C takes nullable pointers, making the C null checks
//!   unrepresentable.
//! - The create-failure warning reproduces C's errno dance exactly:
//!   `errno = 0; fs = create(...); err = errno ? errno : EIO` — the Rust
//!   `FrameStore::create` performs the same syscalls in the same order,
//!   so the errno observed after a `None` return matches what C would
//!   report (validation failures leave errno untouched -> EIO, syscall
//!   failures report the syscall's errno).

use std::sync::{Mutex, MutexGuard};

use everlive_core::framestore::{FrameStore, FrameStoreConfig};

/// C: `static char g_camera_shm_name[64] = "/gc573_v4l2_shm";`.
const SHM_NAME_CAP: usize = 64;
const DEFAULT_SHM_NAME: &[u8] = b"/gc573_v4l2_shm";
/// C: config `frame_stride = 3840U * 2160U * 2U` (4K YUYV).
const FRAME_STRIDE: u32 = 3840 * 2160 * 2;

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
        // C: snprintf(g_camera_shm_name, sizeof(g_camera_shm_name), "%s",
        // resolved) — resolved is NUL-terminated within the same 64-byte
        // capacity (validate_shm_candidate rejects longer names), so the
        // copy always fits.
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

/// Port of `gc573_camera_start`. `pci_bdf`/`shm_override` map C's nullable
/// `const char *` parameters. Returns `Ok(())` on success (including the
/// already-started no-op) or the negative errno C would return.
pub fn camera_start(pci_bdf: Option<&str>, shm_override: Option<&str>) -> Result<(), i32> {
    let mut st = state();
    if st.fs.is_some() {
        return Ok(());
    }

    let mut resolved = [0u8; SHM_NAME_CAP];
    let ret = FrameStore::resolve_name("gc573", pci_bdf, shm_override, &mut resolved);
    if ret < 0 {
        // C: fprintf(stderr, "[gc573 WARN] Virtual camera SHM name
        // invalid: %s\n", strerror(-ret));
        eprintln!(
            "[gc573 WARN] Virtual camera SHM name invalid: {}",
            strerror(-ret)
        );
        return Err(ret);
    }
    st.set_shm_name(&resolved);

    // C: struct everlive_framestore_config cfg = { .name = g_camera_shm_name,
    // .pci_bdf = pci_bdf, .port_count = 1, .slot_count = 3,
    // .frame_stride = 3840U * 2160U * 2U }.
    // errno = 0; g_camera_fs = everlive_framestore_create(&cfg);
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
            // C: err = errno ? errno : EIO; fprintf(stderr, "[gc573 WARN]
            // Virtual camera frame store unavailable: %s\n", strerror(err));
            // return -err;
            // SAFETY: see the zeroing above; reads the thread-local errno.
            let errno = unsafe { *libc::__errno_location() };
            let err = if errno != 0 { errno } else { libc::EIO };
            eprintln!(
                "[gc573 WARN] Virtual camera frame store unavailable: {}",
                strerror(err)
            );
            Err(-err)
        }
    }
}

/// Port of `gc573_camera_stop`.
pub fn camera_stop() {
    let mut st = state();
    // C: everlive_framestore_destroy(g_camera_fs); g_camera_fs = NULL.
    // Dropping the Box runs FrameStore's Drop (munmap/close/unlink),
    // which mirrors everlive_framestore_destroy.
    st.fs.take();
}

/// Port of `gc573_camera_shm_name` (C returns the internal `char *`).
pub fn camera_shm_name() -> String {
    state().shm_name_str().to_string()
}

/// Port of `gc573_camera_active`.
pub fn camera_active() -> bool {
    state().fs.is_some()
}

/// Port of `gc573_camera_publish`: publish one post-tonemap YUYV frame.
/// `frame.len()` is C's `bytes` parameter.
pub fn camera_publish(frame: &[u8], width: u32, height: u32, no_signal: bool) -> bool {
    let st = state();
    let Some(fs) = st.fs.as_ref() else {
        return false;
    };
    // C: if (!g_camera_fs || !frame || bytes == 0) return false;
    if frame.is_empty() {
        return false;
    }
    // C: if (bytes > everlive_framestore_frame_stride(g_camera_fs))
    //        return false;
    if frame.len() > fs.frame_stride() as usize {
        return false;
    }

    // C: everlive_framestore_publish(g_camera_fs, 0, frame, bytes, width,
    // height, no_signal, !no_signal)
    fs.publish(0, frame, width, height, no_signal, !no_signal)
}

/// Port of `gc573_camera_mark_no_signal`.
pub fn camera_mark_no_signal() {
    let st = state();
    if let Some(fs) = st.fs.as_ref() {
        fs.mark_no_signal(0);
    }
}

/// Port of `gc573_camera_reset`.
pub fn camera_reset() {
    let st = state();
    if let Some(fs) = st.fs.as_ref() {
        fs.reset(0);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::MutexGuard;

    /// Serialize tests: they all share the global camera state (cargo runs
    /// tests in parallel threads). Also taken by tests in other modules
    /// whose assertions depend on `camera_active()` (e.g. the streamer
    /// throttle test).
    pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Unique SHM name for a test (parallel-safe, cleaned up on stop).
    fn test_name(tag: &str) -> String {
        format!("/gc573_camera_test_{}_{}", std::process::id(), tag)
    }

    fn shm_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("/dev/shm/{}", &name[1..]))
    }

    #[test]
    fn default_state() {
        let _g = serial();
        // Order-independent: tests share the global state, and C's
        // camera_stop does not reset the name, so capture it first.
        // (The fresh-process default name "/gc573_v4l2_shm" is verified
        // by the differential harness, which runs each side standalone.)
        let name_before = camera_shm_name();
        assert!(name_before.starts_with('/'));
        assert!(name_before.len() < SHM_NAME_CAP);

        camera_stop();
        assert!(!camera_active());
        // C: stop clears only g_camera_fs, not g_camera_shm_name.
        assert_eq!(camera_shm_name(), name_before);
        // Publish/mark/reset while inactive are no-ops.
        assert!(!camera_publish(&[0u8; 64], 8, 4, false));
        camera_mark_no_signal();
        camera_reset();
        assert!(!camera_active());
    }

    #[test]
    fn start_publish_readback_stop() {
        let _g = serial();
        camera_stop();
        let name = test_name("cycle");
        let _ = std::fs::remove_file(shm_path(&name));

        // Start with an explicit override and a BDF.
        assert_eq!(camera_start(Some("0000:0a:00.0"), Some(&name)), Ok(()));
        assert!(camera_active());
        assert_eq!(camera_shm_name(), name);
        assert!(shm_path(&name).exists());

        // Second start is a no-op success (C: if (g_camera_fs) return 0).
        assert_eq!(camera_start(None, None), Ok(()));
        assert_eq!(camera_shm_name(), name);

        // The created store has the C config geometry.
        let fs = FrameStore::attach(&name).expect("attach");
        assert_eq!(fs.port_count(), 1);
        assert_eq!(fs.slot_count(), 3);
        assert_eq!(fs.frame_stride(), FRAME_STRIDE); // 64-aligned already
        assert_eq!(fs.bdf(), "0000:0a:00.0");

        // Publish a valid YUYV frame (bytes == width*height*2) and read it
        // back through a second attach.
        let mut frame = [0u8; 64];
        for (i, b) in frame.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        assert!(camera_publish(&frame, 8, 4, false));
        let mut dst = [0u8; 64];
        let mut view = everlive_core::framestore::FrameView::default();
        assert!(fs.read_snapshot(0, &mut dst, &mut view));
        assert_eq!(view.bytes, 64);
        assert_eq!(view.width, 8);
        assert_eq!(view.height, 4);
        assert_eq!(view.no_signal, 0);
        assert_eq!(view.streaming, 1); // C: streaming = !no_signal
        assert_eq!(dst, frame);

        // no_signal publish flips both flags.
        assert!(camera_publish(&frame, 8, 4, true));
        assert!(fs.read_snapshot(0, &mut dst, &mut view));
        assert_eq!(view.no_signal, 1);
        assert_eq!(view.streaming, 0);

        // mark_no_signal marks the port without a new frame.
        camera_mark_no_signal();
        assert!(fs.read_snapshot(0, &mut dst, &mut view));
        assert_eq!(view.no_signal, 1);

        // reset clears the port state.
        camera_reset();

        camera_stop();
        assert!(!camera_active());
        assert!(!shm_path(&name).exists()); // owner drop unlinks
    }

    #[test]
    fn publish_rejections() {
        let _g = serial();
        camera_stop();
        let name = test_name("reject");
        let _ = std::fs::remove_file(shm_path(&name));
        assert_eq!(camera_start(None, Some(&name)), Ok(()));

        // Empty frame.
        assert!(!camera_publish(&[], 8, 4, false));
        // Inconsistent geometry (bytes != width*height*2).
        assert!(!camera_publish(&[0u8; 64], 8, 8, false));
        // Zero width/height.
        assert!(!camera_publish(&[0u8; 64], 0, 4, false));
        // Larger than the frame stride (16 MiB + 1 alloc).
        let big = vec![0u8; FRAME_STRIDE as usize + 1];
        assert!(!camera_publish(&big, 3840, 2160, false));

        camera_stop();
        // Publish while inactive.
        assert!(!camera_publish(&[0u8; 64], 8, 4, false));
    }

    #[test]
    fn start_invalid_override() {
        let _g = serial();
        camera_stop();
        let before = camera_shm_name();

        // No leading slash.
        assert_eq!(camera_start(None, Some("bad")), Err(-libc::EINVAL));
        // Slash inside the name.
        assert_eq!(camera_start(None, Some("/a/b")), Err(-libc::EINVAL));
        // Too long (>= FRAMESTORE_NAME_MAX).
        let long = format!("/{}", "x".repeat(70));
        assert_eq!(camera_start(None, Some(&long)), Err(-libc::ENAMETOOLONG));
        // Failed starts leave the previous name and inactive state.
        assert!(!camera_active());
        assert_eq!(camera_shm_name(), before);
    }

    #[test]
    fn start_create_failure_reports_errno() {
        let _g = serial();
        camera_stop();
        // A directory at the SHM path makes shm_open fail; the name itself
        // passes resolve_name validation. Verified against C
        // (everlive_framestore_create on a directory): this glibc's
        // shm_open fails with EINVAL, and the C create reports the same
        // errno through the camera's `errno ? errno : EIO` dance.
        let name = test_name("dir");
        let path = shm_path(&name);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&path);
        std::fs::create_dir(&path).expect("mkdir");

        let ret = camera_start(None, Some(&name));
        assert_eq!(ret, Err(-libc::EINVAL));
        assert!(!camera_active());
        // The resolved name was stored before the failed create (C order).
        assert_eq!(camera_shm_name(), name);

        std::fs::remove_dir(&path).expect("rmdir");
    }
}
