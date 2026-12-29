//! Port of `gc573_streamer_framegen.c` — Frame generation (lsfg-vk) config,
//! Vulkan window & pacer control.
//!
//! Locking design (documented deviation from C): C guards `g_fg_config` and
//! `g_framegen` with the single `g_framegen_lock`; the Rust port uses two
//! mutexes (`FG_CONFIG` and `FRAMEGEN_LOCK`, see `streamer/mod.rs`) and
//! **never holds both at once** — config and framegen are accessed
//! sequentially. Individual values are identical to C; only the atomicity of
//! a (config, framegen) pair across the two locks differs, and every writer
//! re-pushes the config to the framegen via [`framegen_apply_config`].
//!
//! **Vulkan pacer layer boundary (deferred to a dedicated step):** the
//! `VK_LAYER_EVERLIVE_pacer` layer itself (`everlive_vk_pacer.c`, built as
//! the separate `libeverlive-vk-pacer.so`) is a runtime-loaded Vulkan layer,
//! not part of the userd binary. The userd side is fully ported here and in
//! `everlive_core::framegen` (`update_pacer_hz` exports
//! `EVERLIVE_VK_PACER_HZ` and calls `everlive_vk_pacer_set_hz` via dlsym;
//! `prepare_pacer` writes the layer JSON manifest). The Rust cdylib port of
//! the layer proper is deferred like `everlive_fg_native.c` — the existing
//! C-built `.so` keeps working through the same manifest/dlsym path.

use std::ffi::CString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use everlive_core::framegen::{
    apply_env, mode_name, target_output_hz, update_native_config, update_native_source_hz,
    update_pacer_hz, write_toml, FgProbe, EVERLIVE_FG_30_TO_60, EVERLIVE_FG_60_TO_120,
    EVERLIVE_FG_OFF,
};

use crate::hdr::{hdr_active, hdr_tonemap_yuyv};

use super::led::StandbyState;
use super::osd::osd_destroy;
use super::sdl::{embed_window_attach, presentation_destroy, presentation_open, set_window_icon};
use super::sdl_ffi::*;
use super::{
    osd::osd_card_invalidate, with_framegen, PresentDriver, DEFAULT_WINDOW_HEIGHT,
    DEFAULT_WINDOW_WIDTH, EMBED_LAST_H, EMBED_LAST_W, EVERLIVE_WINDOW_TITLE, FG_CONFIG,
    FG_FALLBACK, FRAMEGEN_LOCK, FULLSCREEN, HAS_SAVED_WIN, HEADLESS, PARENT_WINID, PRESENT_DRIVER,
    PRESENT_REBUILD, SAVED_WIN_H, SAVED_WIN_MAX, SAVED_WIN_W, SAVED_WIN_X, SAVED_WIN_Y,
    STATS_DIRTY,
};

/// C: `framegen_mode_name`.
pub fn framegen_mode_name(mode: i32) -> &'static str {
    mode_name(mode)
}

/// C: `framegen_path_wanted` — C reads `g_fg_config.mode` without the lock;
/// the Rust port takes the config mutex (strictly stronger, same value).
pub fn framegen_path_wanted() -> bool {
    FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner()).mode != EVERLIVE_FG_OFF
}

/// C: `framegen_desired_driver` — driver the current mode asks for; a
/// Vulkan failure pins us to OpenGL.
pub fn framegen_desired_driver() -> PresentDriver {
    if !FG_FALLBACK.load(Ordering::Relaxed) && framegen_path_wanted() {
        PresentDriver::Vulkan
    } else {
        PresentDriver::OpenGl
    }
}

/// C: `static unsigned int g_fg_source_hz_x100`.
static FG_SOURCE_HZ_X100: AtomicU32 = AtomicU32::new(0);

/// C: `framegen_sync_pacer`.
pub fn framegen_sync_pacer() {
    let cfg = *FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    // C: memset(&st, 0, sizeof(st)) when g_framegen == NULL — FgStats::default
    // is the all-zero equivalent.
    let st = with_framegen(|fg| fg.map(|f| f.get_stats()).unwrap_or_default());

    let mut source_hz = FG_SOURCE_HZ_X100.load(Ordering::Relaxed) as f64 / 100.0;
    if st.deduplicator_active
        && cfg.mode != EVERLIVE_FG_30_TO_60
        && (source_hz <= 0.0 || source_hz > 45.0)
    {
        source_hz = (if source_hz >= 20.0 { source_hz } else { 60.0 }) * 0.5;
    }
    let target_hz = target_output_hz(&cfg, source_hz);
    update_pacer_hz(target_hz);
}

/// C: `framegen_apply_config`.
pub fn framegen_apply_config() {
    let cfg = *FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    with_framegen(|fg| {
        if let Some(fg) = fg {
            fg.set_config(&cfg);
        }
    });
    update_native_config(&cfg);
    framegen_sync_pacer();
}

/// C: `framegen_frame_filter` — runs on the capture thread for every
/// accepted frame copied into the ring. Registration happens in the main
/// loop slice via `Framegen::set_frame_filter` (C:
/// `everlive_framegen_set_frame_filter(g_framegen, framegen_frame_filter,
/// NULL)` in gc573_user_streamer.c).
pub fn framegen_frame_filter(yuyv: &mut [u8], width: u32, height: u32) {
    if hdr_active() {
        hdr_tonemap_yuyv(yuyv, width, height);
    }
}

/// C: `framegen_describe(char *out, size_t len)` — returns the description
/// string; the caller applies the C buffer truncation (`snprintf` into
/// `char fg[128]`, i.e. 127 bytes) like every other format call site.
///
/// With no framegen instantiated (`g_framegen == NULL`) or mode OFF the
/// result is empty, exactly like C.
pub fn framegen_describe() -> String {
    with_framegen(|fg| {
        let Some(fg) = fg else {
            return String::new();
        };
        let st = fg.get_stats();
        if st.mode == EVERLIVE_FG_OFF {
            return String::new();
        }

        let mult = if st.multiplier > 1 { st.multiplier } else { 2 };
        let tag = if st.native_backend {
            "Native FG"
        } else {
            "LSFG"
        };
        let ready = st.layer_found && (st.dll_found || st.native_backend) && st.vulkan_active;
        let mut out = String::new();
        if !ready {
            let why = if !st.layer_found {
                "LAYER"
            } else if !st.dll_found {
                "DLL"
            } else {
                "VULKAN"
            };
            // C: snprintf(out, len, "%s %dx [MISSING %s]", tag, mult, why)
            let _ = write!(out, "{tag} {mult}x [MISSING {why}]");
            return out;
        }

        if st.deduplicator_active {
            // C: "%s %dx (30p): %.1f -> %.1f FPS | Flow %d%%" with
            // (int)(st.flow_scale * 100.0f + 0.5f) — f32 arithmetic.
            let unique = if st.unique_fps > 0.5 {
                st.unique_fps
            } else {
                st.present_fps
            };
            let flow_pct = (st.flow_scale * 100.0 + 0.5) as i32;
            let _ = write!(
                out,
                "{tag} {mult}x (30p): {unique:.1} -> {:.1} FPS | Flow {flow_pct}%",
                st.output_fps
            );
        } else {
            // C: "%s %dx: %.1f -> %.1f FPS"
            let _ = write!(
                out,
                "{tag} {mult}x: {:.1} -> {:.1} FPS",
                st.present_fps, st.output_fps
            );
        }
        out
    })
}

/// C: `framegen_teardown` — dropping the boxed `Framegen` frees the slot
/// buffers exactly like C's `everlive_framegen_destroy` + `g_framegen = NULL`.
pub fn framegen_teardown() {
    FRAMEGEN_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    PRESENT_DRIVER.store(PresentDriver::OpenGl as i32, Ordering::Relaxed);
}

/// C: `framegen_prepare_vulkan` — point the process at lsfg-vk before SDL
/// creates the Vulkan instance. The probe is re-run on every open so
/// installing the layer or Lossless Scaling while the Hub is running is
/// picked up by the next presentation rebuild.
pub fn framegen_prepare_vulkan() -> bool {
    let cfg = *FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    // C: uninitialized stack `struct everlive_fg_probe probe` filled by
    // apply_env; FgProbe::default() is the safe equivalent (C only reads
    // fields apply_env has written).
    let mut probe = FgProbe::default();

    let ready = apply_env(&cfg, &mut probe);
    write_toml(&cfg, Some(&probe));
    // Pacer Layer: disabled for both LSFG and AFMF when input is high
    // refresh (> 90 Hz). LSFG-VK and AFMF have their own internal
    // presentation pacing; a downstream pacer layer would intercept both
    // real and companion frames and sleep in the render thread, cutting
    // 120 FPS in half (C comment).
    update_pacer_hz(0.0);

    with_framegen(|fg| {
        if let Some(fg) = fg {
            fg.set_probe(&probe);
            fg.set_config(&cfg);
        }
    });

    if !ready {
        pr_warn!(
            "lsfg-vk incomplete: layer {}, lsfg-vk.dll {} (select 'lsfg-vk' beta in Steam -> Lossless Scaling -> Properties -> Betas)",
            if probe.layer_found { "found" } else { "missing" },
            if probe.dll_found {
                probe.dll_path.as_str()
            } else {
                "missing"
            }
        );
        pr_warn!("Frame generation will present without 2x until this is fixed");
    }
    ready
}

/// C: `framegen_create_window` — native child-window embedding (Veyra
/// videoHost pattern): when `g_parent_winid` is non-zero the SDL2
/// presentation window is created borderless and reparented directly into
/// the Qt host widget's native X11 window.
///
/// # Safety
/// `window` must be a valid out-pointer; the created window is stored
/// there exactly like C (NULL on failure).
pub unsafe fn framegen_create_window(window: *mut *mut SDL_Window, flags: u32) -> i32 {
    let parent_winid = PARENT_WINID.load(Ordering::Relaxed);
    let mut x: libc::c_int = if parent_winid != 0 {
        0
    } else {
        SDL_WINDOWPOS_CENTERED
    };
    let mut y: libc::c_int = if parent_winid != 0 {
        0
    } else {
        SDL_WINDOWPOS_CENTERED
    };
    let mut w: libc::c_int = DEFAULT_WINDOW_WIDTH as libc::c_int;
    let mut h: libc::c_int = DEFAULT_WINDOW_HEIGHT as libc::c_int;
    let mut flags = flags;

    if parent_winid != 0 {
        flags &= !SDL_WINDOW_SHOWN;
        flags |= SDL_WINDOW_HIDDEN | SDL_WINDOW_BORDERLESS;
        let last_w = EMBED_LAST_W.load(Ordering::Relaxed);
        let last_h = EMBED_LAST_H.load(Ordering::Relaxed);
        if last_w > 1 && last_h > 1 {
            w = last_w;
            h = last_h;
        }
    } else if HAS_SAVED_WIN.load(Ordering::Relaxed) {
        x = SAVED_WIN_X.load(Ordering::Relaxed);
        y = SAVED_WIN_Y.load(Ordering::Relaxed);
        let saved_w = SAVED_WIN_W.load(Ordering::Relaxed);
        let saved_h = SAVED_WIN_H.load(Ordering::Relaxed);
        if saved_w > 1 && saved_h > 1 {
            w = saved_w;
            h = saved_h;
        }
    }

    let title = CString::new(EVERLIVE_WINDOW_TITLE).expect("window title has no interior NUL");
    // SAFETY: `title` is a live CString; x/y/w/h/flags are plain values.
    let win = unsafe { SDL_CreateWindow(title.as_ptr(), x, y, w, h, flags) };
    // SAFETY: caller contract — `window` is a valid out-pointer.
    unsafe { *window = win };
    if win.is_null() {
        // SAFETY: SDL_GetError returns a valid static string.
        let err = unsafe { sdl_error_string() };
        pr_err!("SDL_CreateWindow failed: {}", err);
        return -libc::EIO;
    }
    if parent_winid != 0 {
        // SAFETY: `win` is the live window created above.
        if !unsafe { embed_window_attach(win) } {
            // SAFETY: `win` live; `window` a valid out-pointer.
            unsafe {
                SDL_DestroyWindow(win);
                *window = null_mut();
            }
            return -libc::EIO;
        }
    } else {
        // SAFETY: `win` live.
        unsafe { set_window_icon(win) };
        if FULLSCREEN.load(Ordering::Relaxed) {
            // SAFETY: `win` live.
            unsafe { SDL_SetWindowFullscreen(win, SDL_WINDOW_FULLSCREEN_DESKTOP) };
        } else if HAS_SAVED_WIN.load(Ordering::Relaxed) && SAVED_WIN_MAX.load(Ordering::Relaxed) {
            // SAFETY: `win` live.
            unsafe { SDL_MaximizeWindow(win) };
        }
    }
    0
}

/// C: `framegen_set_source_hz`.
pub fn framegen_set_source_hz(hz_x100: u32) {
    let prev = FG_SOURCE_HZ_X100.swap(hz_x100, Ordering::Relaxed);
    update_native_source_hz(hz_x100 as f64 / 100.0);
    with_framegen(|fg| {
        if let Some(fg) = fg {
            fg.set_source_hz(hz_x100);
        }
    });
    let rebuild = {
        let cfg = FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        cfg.native_backend && cfg.mode != EVERLIVE_FG_OFF && ((prev > 9000) != (hz_x100 > 9000))
    };
    if rebuild {
        PRESENT_REBUILD.store(true, Ordering::Relaxed);
    }
}

/// C: `framegen_maybe_rebuild_presentation` — tear down and reopen the
/// presentation layer when the desired driver changed or a rebuild was
/// requested (mode cycle, >90 Hz source switch). The main loop owns
/// window/renderer/texture, so the switch happens on that thread.
///
/// # Safety
/// `window`/`renderer`/`texture` must be valid out-pointers to the main
/// loop's SDL objects (or pointers to NULL); `standby` is the main loop's
/// standby state.
pub unsafe fn framegen_maybe_rebuild_presentation(
    window: *mut *mut SDL_Window,
    renderer: *mut *mut SDL_Renderer,
    texture: *mut *mut SDL_Texture,
    standby: &mut StandbyState,
    output_width: u32,
    output_height: u32,
) {
    let want = framegen_desired_driver();
    let rebuild = PRESENT_REBUILD.load(Ordering::Relaxed)
        || (want as i32) != PRESENT_DRIVER.load(Ordering::Relaxed);

    // SAFETY: caller contract — `window` is a valid out-pointer.
    if rebuild && !HEADLESS.load(Ordering::Relaxed) && !unsafe { *window }.is_null() {
        if PARENT_WINID.load(Ordering::Relaxed) == 0 {
            let mut x: libc::c_int = 0;
            let mut y: libc::c_int = 0;
            let mut w: libc::c_int = 0;
            let mut h: libc::c_int = 0;
            // SAFETY: *window is a live window per the check above.
            unsafe {
                SDL_GetWindowPosition(*window, &mut x, &mut y);
                SDL_GetWindowSize(*window, &mut w, &mut h);
            }
            SAVED_WIN_X.store(x, Ordering::Relaxed);
            SAVED_WIN_Y.store(y, Ordering::Relaxed);
            SAVED_WIN_W.store(w, Ordering::Relaxed);
            SAVED_WIN_H.store(h, Ordering::Relaxed);
            // SAFETY: *window live.
            let flags = unsafe { SDL_GetWindowFlags(*window) };
            SAVED_WIN_MAX.store(flags & SDL_WINDOW_MAXIMIZED != 0, Ordering::Relaxed);
            HAS_SAVED_WIN.store(true, Ordering::Relaxed);
        }
        if !standby.texture.is_null() {
            // SAFETY: standby texture owned by the main-loop thread.
            unsafe { SDL_DestroyTexture(standby.texture) };
            standby.texture = null_mut();
        }
        // SAFETY: single-writer render-thread contract for the OSD module.
        unsafe { osd_destroy() };
        // SAFETY: caller contract.
        unsafe { presentation_destroy(window, renderer, texture) };
        // SAFETY: caller contract.
        if unsafe { presentation_open(window, renderer, texture, output_width, output_height) } < 0
        {
            pr_warn!("Presentation rebuild failed; continuing headless");
            HEADLESS.store(true, Ordering::Relaxed);
        } else {
            let is_native = FG_CONFIG
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_backend;
            println!(
                "[FRAMEGEN] Presentation: {}",
                if PRESENT_DRIVER.load(Ordering::Relaxed) == PresentDriver::Vulkan as i32 {
                    if is_native {
                        "Vulkan (Native FG)"
                    } else {
                        "Vulkan (lsfg-vk)"
                    }
                } else {
                    "OpenGL"
                }
            );
        }
        let _ = std::io::stdout().flush();
    }
    PRESENT_REBUILD.store(false, Ordering::Relaxed);
}

/// C: `framegen_cycle_mode` — OFF -> last active mode (2x) -> 3x -> 4x ->
/// OFF. `last_active_mode` is C's function-local static.
static LAST_ACTIVE_MODE: AtomicI32 = AtomicI32::new(EVERLIVE_FG_60_TO_120);

/// C: `framegen_cycle_mode`.
pub fn framegen_cycle_mode() {
    let (cur_mode, cur_mult, next_mult) = {
        let mut cfg = FG_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur_mode = cfg.mode;
        // C: uint32_t cur_mult = g_fg_config.multiplier — the int field is
        // converted to uint32_t at the read, so mirror that conversion.
        let cur_mult = cfg.multiplier as u32;
        if cur_mode != EVERLIVE_FG_OFF {
            LAST_ACTIVE_MODE.store(cur_mode, Ordering::Relaxed);
        }

        let next_mult: u32 = if cur_mode == EVERLIVE_FG_OFF {
            cfg.mode = LAST_ACTIVE_MODE.load(Ordering::Relaxed);
            cfg.multiplier = 2;
            2
        } else if cur_mult < 2 {
            cfg.multiplier = 2;
            2
        } else if cur_mult < 4 {
            cfg.multiplier = (cur_mult + 1) as i32;
            cfg.multiplier as u32
        } else {
            cfg.mode = EVERLIVE_FG_OFF;
            cfg.multiplier = 2;
            0
        };
        // C re-reads cur_mode/cur_mult from g_fg_config after the mutation.
        cur_mode = cfg.mode;
        (cur_mode, cfg.multiplier as u32, next_mult)
    };
    FG_FALLBACK.store(false, Ordering::Relaxed);
    PRESENT_REBUILD.store(true, Ordering::Relaxed);
    framegen_apply_config();
    STATS_DIRTY.store(true, Ordering::Relaxed);
    osd_card_invalidate();
    println!(
        "[FRAMEGEN] Mode: {} ({}x)",
        framegen_mode_name(cur_mode),
        if cur_mode == EVERLIVE_FG_OFF {
            1
        } else {
            cur_mult
        }
    );
    if PARENT_WINID.load(Ordering::Relaxed) != 0 {
        println!("[HUB] FG_MULT {next_mult}");
    }
    let _ = std::io::stdout().flush();
}
