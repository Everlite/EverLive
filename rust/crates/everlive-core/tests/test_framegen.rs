// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_framegen.c (exp/native-framegen) — phase-locked 2:1
//! HDMI parity deduplicator tests, ring contract, wait() wakeup, pacer ABI,
//! auto-dedup, and apply_env() native vs lsfg.
//!
//! Adaptations vs the C original (documented per section):
//! * Tests are serialized through SUITE_LOCK because several sections mutate
//!   process-global environment variables and cargo runs tests in threads.
//! * Section 8 resolves `libeverlive-vk-pacer.so` relative to the crate
//!   manifest dir (cargo sets CWD to the crate root, unlike the C test's
//!   `tests/` directory); when the in-tree C build artifact is absent the
//!   section prints a skip note instead of failing (the C test hard-fails).
//! * Section 10 symlinks the in-tree `libeverlive-fg-native.so` next to the
//!   test executable so `fg_resolve_layer_lib`'s exe-dir candidate finds it
//!   (the C test binary sits in `tests/` where `../opengc573-userd` does not
//!   resolve either, so the C original usually skips this path too).

use std::sync::{Arc, Mutex, MutexGuard};

use everlive_core::framegen::*;

const TEST_W: usize = 320;
const TEST_H: usize = 180;
const TEST_FRAME_US: u64 = 16667;
const TEST_START_US: u64 = 1_000_000;

static SUITE_LOCK: Mutex<()> = Mutex::new(());

fn suite() -> MutexGuard<'static, ()> {
    SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Frame generators (ports of luma_at / fill_yuyv / noise_sample / clamp_u8)
// ---------------------------------------------------------------------------

fn luma_at(x: i32, y: i32, bar_x: i32, bias: i32) -> i32 {
    let base = 32 + (y * 80) / TEST_H as i32 + bias;
    if x >= bar_x && x < bar_x + 28 {
        return 225;
    }
    if y > TEST_H as i32 - 30 && x > 20 && x < 120 {
        return 190; // static HUD block
    }
    base.clamp(0, 255)
}

fn fill_yuyv(buf: &mut [u8], bar_x: i32, bias: i32) {
    for y in 0..TEST_H {
        let row = &mut buf[y * TEST_W * 2..(y + 1) * TEST_W * 2];
        let mut x = 0usize;
        while x < TEST_W {
            row[x * 2] = luma_at(x as i32, y as i32, bar_x, bias) as u8;
            row[x * 2 + 1] = 128;
            row[x * 2 + 2] = luma_at(x as i32 + 1, y as i32, bar_x, bias) as u8;
            row[x * 2 + 3] = 128;
            x += 2;
        }
    }
}

/// Deterministic dither/grain, emulating the console capture chain
/// (C: static uint32_t g_lcg).
fn noise_sample(lcg: &mut u32, amp: i32) -> i32 {
    *lcg = lcg.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*lcg >> 16) % (2 * amp + 1) as u32) as i32 - amp
}

fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn fill_yuyv_noisy(buf: &mut [u8], bar_x: i32, amp: i32, lcg: &mut u32) {
    for y in 0..TEST_H {
        let row = &mut buf[y * TEST_W * 2..(y + 1) * TEST_W * 2];
        let mut x = 0usize;
        while x < TEST_W {
            row[x * 2] = clamp_u8(luma_at(x as i32, y as i32, bar_x, 0) + noise_sample(lcg, amp));
            row[x * 2 + 1] = 128;
            row[x * 2 + 2] =
                clamp_u8(luma_at(x as i32 + 1, y as i32, bar_x, 0) + noise_sample(lcg, amp));
            row[x * 2 + 3] = 128;
            x += 2;
        }
    }
}

// ---------------------------------------------------------------------------
// Environment snapshot/restore for the env-mutating sections
// ---------------------------------------------------------------------------

struct EnvSnapshot {
    saved: Vec<(String, Option<String>)>,
}

impl EnvSnapshot {
    fn new(vars: &[&str]) -> Self {
        EnvSnapshot {
            saved: vars
                .iter()
                .map(|v| (v.to_string(), std::env::var(v).ok()))
                .collect(),
        }
    }
}

impl Drop for EnvSnapshot {
    fn drop(&mut self) {
        for (k, v) in self.saved.drain(..) {
            match v {
                Some(val) => std::env::set_var(&k, val),
                None => std::env::remove_var(&k),
            }
        }
    }
}

const FG_ENV_VARS: &[&str] = &[
    "EVERLIVE_FG_NATIVE",
    "DISABLE_EVERLIVE_FG_NATIVE",
    "DISABLE_LSFGVK",
    "EVERLIVE_FG_NATIVE_MULT",
    "EVERLIVE_FG_NATIVE_FLOW_SCALE",
    "EVERLIVE_FG_NATIVE_PERF",
    "EVERLIVE_FG_SOURCE_HZ",
    "EVERLIVE_VK_PACER_HZ",
    "LSFGVK_ENV",
    "LSFGVK_MULTIPLIER",
    "LSFGVK_FLOW_SCALE",
    "LSFGVK_PERFORMANCE_MODE",
    "LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT",
    "LSFGVK_DLL_PATH",
    "LSFGVK_NO_FP16",
    "VK_INSTANCE_LAYERS",
    "VK_ADD_LAYER_PATH",
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
];

// ---------------------------------------------------------------------------
// 1) Clean 30-in-60 HDMI container (A, A, B, B, ...)
// ---------------------------------------------------------------------------

#[test]
fn test_clean_30_in_60() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];
    let mut t = TEST_START_US;
    let mut cad = FgCadence::new(TEST_W as u32, TEST_H as u32);

    let mut accepted = 0;
    let mut rejected = 0;
    for i in 0..30 {
        for _ in 0..2 {
            fill_yuyv(&mut frame, 20 + i * 9, 0);
            let cls = cad.classify(&frame, t);
            if cls == EVERLIVE_FG_UNIQUE {
                accepted += 1;
            } else {
                rejected += 1;
            }
            t += TEST_FRAME_US;
        }
    }
    let fps = cad.unique_fps();

    assert_eq!(cad.raw_frames, 60, "60 raw HDMI frames counted");
    assert_eq!(
        (accepted, rejected),
        (30, 30),
        "exact 30/60 accepted (steady 2:1 cadence)"
    );
    assert!(
        fps > 28.5 && fps < 31.5,
        "unique cadence reported as ~30.0 FPS (got {})",
        fps
    );
}

// ---------------------------------------------------------------------------
// 2) Noisy/dithered 30-in-60
// ---------------------------------------------------------------------------

#[test]
fn test_noisy_30_in_60() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];
    let mut t = TEST_START_US;
    let mut cad = FgCadence::new(TEST_W as u32, TEST_H as u32);
    let mut lcg: u32 = 0x1234_5678;

    let mut accepted = 0;
    let mut rejected = 0;
    for i in 0..30 {
        for _ in 0..2 {
            fill_yuyv_noisy(&mut frame, 20 + (i * 9) % 260, 2, &mut lcg);
            let cls = cad.classify(&frame, t);
            if cls == EVERLIVE_FG_UNIQUE {
                accepted += 1;
            } else {
                rejected += 1;
            }
            t += TEST_FRAME_US;
        }
    }

    assert_eq!(cad.raw_frames, 60, "60 noisy raw frames counted");
    assert_eq!(
        (accepted, rejected),
        (30, 30),
        "dither/grain does not break the 2:1 lock"
    );
    assert!(
        cad.parity_flips <= 2,
        "parity stays locked under noise (flips={})",
        cad.parity_flips
    );
}

// ---------------------------------------------------------------------------
// 3) Phase slip A, A, A, B, B, C, C
// ---------------------------------------------------------------------------

#[test]
fn test_phase_slip() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];
    let mut t = TEST_START_US;
    let mut cad = FgCadence::new(TEST_W as u32, TEST_H as u32);

    let bars = [20, 20, 20, 150, 150, 240, 240];
    let mut accepted = [false; 7];
    let mut count = 0;
    for (i, &bar) in bars.iter().enumerate() {
        fill_yuyv(&mut frame, bar, 0);
        let cls = cad.classify(&frame, t);
        accepted[i] = cls == EVERLIVE_FG_UNIQUE;
        if accepted[i] {
            count += 1;
        }
        t += TEST_FRAME_US;
    }

    assert!(accepted[3], "first B frame is not lost on the slip");
    assert!(!accepted[4], "second B frame is recognised as the repeat");
    assert!(accepted[5], "first C frame is presented");
    assert!(!accepted[6], "second C frame is recognised as the repeat");
    assert_eq!(cad.active_parity, 1, "parity re-locked onto the new phase");
    assert!(cad.parity_flips >= 1, "parity flip was recorded");
    assert!(
        (3..=4).contains(&count),
        "at most one redundant frame during the slip (count={})",
        count
    );

    // Continue with a normal A, A, B, B stream: 2:1 must resume.
    let mut steady = 0;
    for i in 0..20 {
        for _ in 0..2 {
            fill_yuyv(&mut frame, 20 + (i * 7) % 260, 0);
            if cad.classify(&frame, t) == EVERLIVE_FG_UNIQUE {
                steady += 1;
            }
            t += TEST_FRAME_US;
        }
    }
    assert_eq!(steady, 20, "2:1 cadence resumes after the slip");
}

// ---------------------------------------------------------------------------
// 4) Frozen scene (no motion at all)
// ---------------------------------------------------------------------------

#[test]
fn test_frozen_scene() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];
    let mut t = TEST_START_US;
    let mut cad = FgCadence::new(TEST_W as u32, TEST_H as u32);

    fill_yuyv(&mut frame, 40, 0);
    let mut accepted = 0;
    let mut rejected = 0;
    for _ in 0..60 {
        if cad.classify(&frame, t) == EVERLIVE_FG_UNIQUE {
            accepted += 1;
        } else {
            rejected += 1;
        }
        t += TEST_FRAME_US;
    }
    let fps = cad.unique_fps();

    assert_eq!(
        (accepted, rejected),
        (30, 30),
        "frozen 30-in-60 keeps a steady 2:1 heartbeat"
    );
    assert!(
        fps > 28.5 && fps < 31.5,
        "frozen heartbeat stays at ~30.0 FPS (got {})",
        fps
    );
    assert!(
        cad.parity_flips <= 1,
        "frozen scene never flips the parity (flips={})",
        cad.parity_flips
    );
}

// ---------------------------------------------------------------------------
// 5) Ring accept/present contract
// ---------------------------------------------------------------------------

#[test]
fn test_ring_contract() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];
    let mut t = TEST_START_US;

    let cfg = FgConfig {
        mode: EVERLIVE_FG_60_TO_120,
        flow_scale: 1.0,
        perf_mode: false,
        ..Default::default()
    };
    let fg = Framegen::new(Some(&cfg));

    fg.resize(TEST_W as u32, TEST_H as u32).unwrap();
    fg.set_source_hz(5994);
    for i in 0..3 {
        fill_yuyv(&mut frame, 20 + i * 40, 0);
        fg.input(&frame, t);
        t += TEST_FRAME_US;
    }
    let st = fg.get_stats();
    assert_eq!(st.queued, 3, "60to120 queues every captured frame");

    let mut takes = 0;
    while fg.take().is_some() && takes < 10 {
        takes += 1;
        // guard drops here -> release()
    }
    assert_eq!(takes, 1, "take() coalesces to exactly one present");

    // Fast HDMI source in 30to60: A, A, B -> two accepted.
    let cfg2 = FgConfig {
        mode: EVERLIVE_FG_30_TO_60,
        ..cfg
    };
    fg.set_config(&cfg2);
    for i in 0..3 {
        // Frame 1 repeats frame 0.
        let bar = if i == 1 { 20 } else { 20 + i * 40 };
        fill_yuyv(&mut frame, bar, 0);
        fg.input(&frame, t);
        t += TEST_FRAME_US;
    }
    let st = fg.get_stats();
    assert_eq!(st.queued, 2, "30to60 drops the repeated HDMI frame");
}

// ---------------------------------------------------------------------------
// 6) Low-latency swapchain (env + profile)
// ---------------------------------------------------------------------------

#[test]
fn test_low_latency_env_and_toml() {
    let _g = suite();
    let _env = EnvSnapshot::new(FG_ENV_VARS);

    let mut probe = FgProbe::default();
    // C uses a designated initializer without .multiplier, so it is 0
    // (not the everlive_fg_config_default() value of 2). The quirky
    // `cfg->multiplier >= 2` term in everlive_fg_apply_env() only lets
    // LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1 through when multiplier < 2,
    // so the port must reproduce that zero-init exactly.
    let mut cfg = FgConfig {
        mode: EVERLIVE_FG_60_TO_120,
        multiplier: 0,
        flow_scale: 1.0,
        perf_mode: false,
        low_latency: true,
        native_backend: false,
    };

    let _ = apply_env(&cfg, &mut probe);
    assert_eq!(
        std::env::var("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT").as_deref(),
        Ok("1"),
        "low_latency exports LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1"
    );

    cfg.low_latency = false;
    let _ = apply_env(&cfg, &mut probe);
    assert!(
        std::env::var("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT").is_err(),
        "low_latency=false unsets the variable"
    );

    cfg.mode = EVERLIVE_FG_OFF;
    cfg.low_latency = true;
    let _ = apply_env(&cfg, &mut probe);
    assert!(
        std::env::var("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT").is_err(),
        "EVERLIVE_FG_OFF leaves the variable unset"
    );

    // TOML profile under a temporary HOME.
    let home = std::env::temp_dir().join(format!("everlive-fgtest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("HOME", &home);

    let path = home.join(".config/everlive/lsfg.toml");

    cfg.mode = EVERLIVE_FG_60_TO_120;
    cfg.low_latency = true;
    write_toml(&cfg, Some(&probe));
    let content = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        content.contains("preserve_swapchain_image_count = true"),
        "lsfg.toml emits preserve_swapchain_image_count = true"
    );

    cfg.low_latency = false;
    write_toml(&cfg, Some(&probe));
    let content = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        content.contains("preserve_swapchain_image_count = false"),
        "lsfg.toml mirrors low_latency=false"
    );

    let _ = std::fs::remove_dir_all(&home);
}

// ---------------------------------------------------------------------------
// 7) Event-driven wait() wakeup
// ---------------------------------------------------------------------------

#[test]
fn test_wait_wakeup() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];

    let cfg = FgConfig {
        mode: EVERLIVE_FG_60_TO_120,
        flow_scale: 1.0,
        perf_mode: false,
        low_latency: true,
        ..Default::default()
    };
    let fg = Arc::new(Framegen::new(Some(&cfg)));

    fg.resize(TEST_W as u32, TEST_H as u32).unwrap();
    fg.set_source_hz(5994);

    let a = std::time::Instant::now();
    let ready = fg.wait(20_000);
    let elapsed_ms = a.elapsed().as_millis();
    assert!(!ready, "wait() returns false when idle");
    assert!(
        (15..500).contains(&elapsed_ms),
        "idle wait honours the ~20 ms timeout (took {} ms)",
        elapsed_ms
    );

    // Producer thread delivers one frame after ~5 ms.
    let fg2 = Arc::clone(&fg);
    let sent = Arc::new(Mutex::new(false));
    let sent2 = Arc::clone(&sent);
    let producer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut frame = vec![0u8; TEST_W * TEST_H * 2];
        fill_yuyv(&mut frame, 100, 0);
        fg2.input(&frame, 0);
        *sent2.lock().unwrap() = true;
    });

    let a = std::time::Instant::now();
    let ready = fg.wait(500_000);
    let elapsed_ms = a.elapsed().as_millis();
    producer.join().unwrap();

    assert!(
        ready && *sent.lock().unwrap(),
        "wait() wakes on a producer frame"
    );
    assert!(
        elapsed_ms < 200,
        "wakeup is prompt (< 200 ms, took {} ms)",
        elapsed_ms
    );
    assert!(fg.take().is_some(), "frame is takeable after wait()");

    // Keep `frame` used (mirrors the C test's shared buffer).
    fill_yuyv(&mut frame, 0, 0);
}

// ---------------------------------------------------------------------------
// 8) Vulkan present pacer target Hz & layer ABI
// ---------------------------------------------------------------------------

#[test]
fn test_pacer_target_hz_and_abi() {
    let _g = suite();

    let mut cfg = FgConfig {
        mode: EVERLIVE_FG_OFF,
        multiplier: 2,
        native_backend: false,
        flow_scale: 1.0,
        low_latency: true,
        ..Default::default()
    };

    assert_eq!(
        target_output_hz(&cfg, 59.94),
        0.0,
        "OFF mode targets 0.0 Hz"
    );

    cfg.mode = EVERLIVE_FG_30_TO_60;
    cfg.multiplier = 2;
    assert!(
        (target_output_hz(&cfg, 59.94) - 59.94).abs() < 0.05,
        "30to60 2x at 59.94 Hz targets ~59.94 Hz"
    );
    cfg.multiplier = 3;
    assert!(
        (target_output_hz(&cfg, 59.94) - 89.91).abs() < 0.05,
        "30to60 3x at 59.94 Hz targets ~89.91 Hz"
    );
    cfg.multiplier = 4;
    assert!(
        (target_output_hz(&cfg, 59.94) - 119.88).abs() < 0.05,
        "30to60 4x at 59.94 Hz targets ~119.88 Hz"
    );

    cfg.mode = EVERLIVE_FG_60_TO_120;
    cfg.multiplier = 2;
    assert!(
        (target_output_hz(&cfg, 60.0) - 120.0).abs() < 0.05,
        "60to120 2x at 60.0 Hz targets 120.0 Hz"
    );
    cfg.multiplier = 4;
    assert!(
        (target_output_hz(&cfg, 60.0) - 240.0).abs() < 0.05,
        "60to120 4x at 60.0 Hz targets 240.0 Hz"
    );

    // dlopen the in-tree pacer layer and check its ABI (C test section 8).
    // Cargo runs tests with CWD = crate root, so resolve relative to
    // CARGO_MANIFEST_DIR instead of the C test's relative paths.
    let manifest = env!("CARGO_MANIFEST_DIR");
    let candidates = [
        format!(
            "{}/../../../tools/opengc573-userd/libeverlive-vk-pacer.so",
            manifest
        ),
        "./libeverlive-vk-pacer.so".to_string(),
        format!("{}/libeverlive-vk-pacer.so", manifest),
    ];

    let mut lib: *mut libc::c_void = std::ptr::null_mut();
    for cand in &candidates {
        let Ok(c) = std::ffi::CString::new(cand.as_str()) else {
            continue;
        };
        // SAFETY: valid NUL-terminated path; RTLD_NOW|RTLD_LOCAL like C.
        lib = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if !lib.is_null() {
            break;
        }
    }

    if lib.is_null() {
        eprintln!(
            "  [skip] libeverlive-vk-pacer.so not found beside the Rust test \
             (C test hard-fails here; skipped for portability)"
        );
        return;
    }

    #[repr(C)]
    struct VkNegotiate {
        s_type: u32,
        p_next: *mut libc::c_void,
        version: u32,
        gipa: *mut libc::c_void,
        gdpa: *mut libc::c_void,
        gpdpa: *mut libc::c_void,
    }

    // SAFETY: all dlsym lookups use static NUL-terminated names; the
    // transmuted signatures are the ones published by libeverlive-vk-pacer.so
    // and asserted by the C test (vkNegotiateLoaderLayerInterfaceVersion,
    // everlive_vk_pacer_set_hz(double), everlive_vk_pacer_get_period_ns(void)).
    unsafe {
        let neg_sym = libc::dlsym(
            lib,
            b"vkNegotiateLoaderLayerInterfaceVersion\0".as_ptr() as *const libc::c_char,
        );
        let set_hz_sym = libc::dlsym(
            lib,
            b"everlive_vk_pacer_set_hz\0".as_ptr() as *const libc::c_char,
        );
        let get_period_sym = libc::dlsym(
            lib,
            b"everlive_vk_pacer_get_period_ns\0".as_ptr() as *const libc::c_char,
        );

        assert!(
            !neg_sym.is_null(),
            "pacer exports vkNegotiateLoaderLayerInterfaceVersion"
        );
        let neg: extern "C" fn(*mut VkNegotiate) -> i32 = std::mem::transmute(neg_sym);
        let mut iface = VkNegotiate {
            s_type: 1,
            p_next: std::ptr::null_mut(),
            version: 2,
            gipa: std::ptr::null_mut(),
            gdpa: std::ptr::null_mut(),
            gpdpa: std::ptr::null_mut(),
        };
        assert_eq!(neg(&mut iface), 0, "layer negotiation returns 0");
        assert_eq!(iface.version, 2, "negotiated version is 2");
        assert!(
            !iface.gipa.is_null() && !iface.gdpa.is_null(),
            "vkNegotiateLoaderLayerInterfaceVersion returns v2 proc addrs"
        );

        assert!(
            !set_hz_sym.is_null() && !get_period_sym.is_null(),
            "pacer exports set_hz and get_period_ns"
        );
        let set_hz: extern "C" fn(f64) = std::mem::transmute(set_hz_sym);
        let get_period: extern "C" fn() -> u64 = std::mem::transmute(get_period_sym);

        set_hz(120.0);
        let p = get_period();
        assert!(
            (7_900_000..=8_300_000).contains(&p),
            "120 Hz sets pacing period within [7.9, 8.3] ms (got {} ns)",
            p
        );

        set_hz(0.0);
        assert_eq!(get_period(), 0, "0 Hz disables pacing period");

        set_hz(240.0);
        assert_eq!(
            get_period(),
            0,
            "240 Hz disables pacing period (FIFO handles native)"
        );

        libc::dlclose(lib);
    }
}

// ---------------------------------------------------------------------------
// 9) Auto-detect 30-in-60 inside 60to120 and unlock on 60p
// ---------------------------------------------------------------------------

#[test]
fn test_auto_dedup_and_unlock() {
    let _g = suite();
    let mut frame = vec![0u8; TEST_W * TEST_H * 2];
    let mut t = TEST_START_US;

    let cfg = FgConfig {
        mode: EVERLIVE_FG_60_TO_120,
        multiplier: 4,
        native_backend: false,
        flow_scale: 1.0,
        perf_mode: false,
        low_latency: true,
    };
    let fg = Framegen::new(Some(&cfg));

    fg.resize(TEST_W as u32, TEST_H as u32).unwrap();
    fg.set_source_hz(5994);
    assert!(!fg.has_unread(), "has_unread() is false on empty ring");

    let mut taken_30in60 = 0;
    for i in 0..20 {
        for rep in 0..2 {
            fill_yuyv(&mut frame, 20 + (i * 9) % 240, 0);
            fg.input(&frame, t);
            if i == 0 && rep == 0 {
                assert!(fg.has_unread(), "has_unread() becomes true after input");
            }
            if fg.take().is_some() {
                taken_30in60 += 1;
            }
            t += TEST_FRAME_US;
        }
    }
    let st = fg.get_stats();
    assert!(
        st.deduplicator_active,
        "60to120 auto-engages dedup on A,A,B,B cadence"
    );
    assert!(
        st.duplicates >= 12 && taken_30in60 < 30,
        "60to120 drops duplicate HDMI frames once locked (dups={}, taken={})",
        st.duplicates,
        taken_30in60
    );
    assert!(
        st.unique_fps > 28.5 && st.unique_fps < 31.5,
        "auto-dedup measures ~30.0 unique FPS (got {})",
        st.unique_fps
    );

    // 30-in-60 with water/noise ripple on the repeat: must stay locked.
    for i in 0..15 {
        for rep in 0..2 {
            let bar = 20 + (i * 9) % 240 + if rep == 1 { 2 } else { 0 };
            fill_yuyv(&mut frame, bar, 0);
            fg.input(&frame, t);
            let _ = fg.take();
            t += TEST_FRAME_US;
        }
    }
    let st = fg.get_stats();
    assert!(
        st.deduplicator_active,
        "30-in-60 stays locked under water/noise ripple on duplicate"
    );

    // Switch to genuine 60p motion: unlock within <= 12 frames.
    for i in 0..12 {
        fill_yuyv(&mut frame, 20 + (i * 11) % 240, 0);
        fg.input(&frame, t);
        let _ = fg.take();
        t += TEST_FRAME_US;
    }
    let mut taken_60p = 0;
    for i in 0..10 {
        fill_yuyv(&mut frame, 30 + (i * 11) % 240, 0);
        fg.input(&frame, t);
        if fg.take().is_some() {
            taken_60p += 1;
        }
        t += TEST_FRAME_US;
    }
    let st = fg.get_stats();
    assert!(
        !st.deduplicator_active,
        "60to120 unlocks dedup on sustained 60p motion"
    );
    assert_eq!(
        taken_60p, 10,
        "60p stream passes all 10/10 frames after unlock"
    );
}

// ---------------------------------------------------------------------------
// 10) everlive_fg_apply_env() native vs lsfg
// ---------------------------------------------------------------------------

#[test]
fn test_apply_env_native_vs_lsfg() {
    let _g = suite();
    let _env = EnvSnapshot::new(FG_ENV_VARS);

    let tmpdir = std::env::temp_dir().join(format!("everlive-fg-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmpdir);
    std::fs::create_dir_all(&tmpdir).unwrap();
    std::env::set_var("XDG_CONFIG_HOME", &tmpdir);

    let mut ncfg = FgConfig {
        mode: EVERLIVE_FG_60_TO_120,
        multiplier: 3,
        native_backend: true,
        flow_scale: 0.75,
        perf_mode: true,
        low_latency: true,
    };
    let mut probe = FgProbe::default();

    // lsfg mode sets DISABLE_EVERLIVE_FG_NATIVE=1.
    ncfg.native_backend = false;
    let _ = apply_env(&ncfg, &mut probe);
    assert!(
        std::env::var("EVERLIVE_FG_NATIVE").is_err(),
        "lsfg backend unsets EVERLIVE_FG_NATIVE"
    );
    assert_eq!(
        std::env::var("DISABLE_EVERLIVE_FG_NATIVE").as_deref(),
        Ok("1"),
        "lsfg backend sets DISABLE_EVERLIVE_FG_NATIVE=1"
    );
    assert_eq!(
        std::env::var("LSFGVK_MULTIPLIER").as_deref(),
        Ok("3"),
        "lsfg backend exports LSFGVK_MULTIPLIER=3"
    );

    // Native backend: make the in-tree libeverlive-fg-native.so resolvable
    // via the exe-dir candidate (symlink next to the test binary).
    ncfg.native_backend = true;
    let repo_so = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tools/opengc573-userd/libeverlive-fg-native.so");
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));

    let mut linked = false;
    if repo_so.exists() {
        if let Some(dir) = &exe_dir {
            let link = dir.join("libeverlive-fg-native.so");
            let _ = std::fs::remove_file(&link);
            if std::os::unix::fs::symlink(&repo_so, &link).is_ok() {
                linked = true;
            }
        }
    }

    if linked {
        assert!(
            apply_env(&ncfg, &mut probe),
            "native backend resolves libeverlive-fg-native.so"
        );
        assert!(
            probe.layer_found && probe.dll_found,
            "native backend finds libeverlive-fg-native.so"
        );
        assert_eq!(
            std::env::var("EVERLIVE_FG_NATIVE").as_deref(),
            Ok("1"),
            "native backend sets EVERLIVE_FG_NATIVE=1"
        );
        assert_eq!(
            std::env::var("DISABLE_LSFGVK").as_deref(),
            Ok("1"),
            "native backend sets DISABLE_LSFGVK=1"
        );
        assert_eq!(
            std::env::var("EVERLIVE_FG_NATIVE_MULT").as_deref(),
            Ok("3"),
            "native backend sets EVERLIVE_FG_NATIVE_MULT=3"
        );
        let layers = std::env::var("VK_INSTANCE_LAYERS").unwrap_or_default();
        assert!(
            layers.contains("VK_LAYER_EVERLIVE_fg_native"),
            "native backend appends VK_LAYER_EVERLIVE_fg_native"
        );

        if let Some(dir) = &exe_dir {
            let _ = std::fs::remove_file(dir.join("libeverlive-fg-native.so"));
        }
    } else {
        eprintln!("  [skip] libeverlive-fg-native.so not built in-tree");
    }

    let _ = std::fs::remove_dir_all(&tmpdir);
}

// ---------------------------------------------------------------------------
// Mode/spec parsing helpers (public API surface used by the streamer IPC)
// ---------------------------------------------------------------------------

#[test]
fn test_mode_spec_parsing() {
    let _g = suite();

    assert_eq!(mode_name(EVERLIVE_FG_OFF), "off");
    assert_eq!(mode_name(EVERLIVE_FG_60_TO_120), "60to120");
    assert_eq!(mode_name(EVERLIVE_FG_30_TO_60), "30to60");
    assert_eq!(mode_name(99), "off");

    assert_eq!(clamp_multiplier(0), 2);
    assert_eq!(clamp_multiplier(1), 2);
    assert_eq!(clamp_multiplier(2), 2);
    assert_eq!(clamp_multiplier(3), 3);
    assert_eq!(clamp_multiplier(4), 4);
    assert_eq!(clamp_multiplier(5), 4);

    assert_eq!(parse_spec("off"), Some((EVERLIVE_FG_OFF, 2)));
    assert_eq!(parse_spec("none"), Some((EVERLIVE_FG_OFF, 2)));
    assert_eq!(parse_spec("native"), Some((EVERLIVE_FG_OFF, 2)));
    assert_eq!(parse_spec("0"), Some((EVERLIVE_FG_OFF, 2)));
    assert_eq!(parse_spec("60to120"), Some((EVERLIVE_FG_60_TO_120, 2)));
    assert_eq!(parse_spec("2x"), Some((EVERLIVE_FG_60_TO_120, 2)));
    assert_eq!(parse_spec("3x"), Some((EVERLIVE_FG_60_TO_120, 3)));
    assert_eq!(parse_spec("4x"), Some((EVERLIVE_FG_60_TO_120, 4)));
    assert_eq!(parse_spec("60to180"), Some((EVERLIVE_FG_60_TO_120, 3)));
    assert_eq!(parse_spec("60to240"), Some((EVERLIVE_FG_60_TO_120, 4)));
    assert_eq!(parse_spec("30to60"), Some((EVERLIVE_FG_30_TO_60, 2)));
    assert_eq!(parse_spec("ps5"), Some((EVERLIVE_FG_30_TO_60, 2)));
    assert_eq!(parse_spec("30to90"), Some((EVERLIVE_FG_30_TO_60, 3)));
    assert_eq!(parse_spec("30to120"), Some((EVERLIVE_FG_30_TO_60, 4)));
    assert_eq!(parse_spec("2X"), Some((EVERLIVE_FG_60_TO_120, 2)));
    assert_eq!(parse_spec("bogus"), None);
    assert_eq!(parse_spec(""), None);

    assert_eq!(mode_parse("30to60"), EVERLIVE_FG_30_TO_60);
    assert_eq!(mode_parse("bogus"), -1);

    assert_eq!(format_scale(0.75), "0.75");
    assert_eq!(format_scale(1.0), "1.00");
    assert_eq!(format_scale(0.5), "0.50");
    assert_eq!(format_scale(0.1), "0.50"); // clamped
    assert_eq!(format_scale(2.0), "1.00"); // clamped
    assert_eq!(format_scale(0.854), "0.85");
}
