// SPDX-License-Identifier: GPL-2.0-only
//! SDL2 UVC presenter, shared `everlive-osd` overlay, `FrameStore` SHM
//! publisher, and JSON-RPC control socket for `everlive-display`.

use std::ffi::CString;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use everlive_core::framestore::{FrameStore, FrameStoreConfig};
use everlive_core::ipc_server::{send_error, send_result, DispatchCtx, IpcServer, IpcServerConfig};
use everlive_osd::sdl_ffi::{
    SDL_CreateRenderer, SDL_CreateTexture, SDL_CreateWindow, SDL_DestroyRenderer,
    SDL_DestroyTexture, SDL_DestroyWindow, SDL_Event, SDL_GetWindowSize, SDL_Init, SDL_PollEvent,
    SDL_Quit, SDL_Rect, SDL_RenderClear, SDL_RenderCopy, SDL_RenderPresent, SDL_SetHint,
    SDL_SetRenderDrawColor, SDL_UpdateTexture, SDLK_ESCAPE, SDLK_F, SDLK_F11, SDLK_M, SDLK_Q,
    SDLK_TAB, SDL_INIT_VIDEO, SDL_KEYDOWN, SDL_QUIT, SDL_RENDERER_ACCELERATED,
    SDL_RENDERER_PRESENTVSYNC, SDL_TEXTUREACCESS_STREAMING, SDL_WINDOWPOS_CENTERED,
    SDL_WINDOW_HIDDEN, SDL_WINDOW_RESIZABLE, SDL_WINDOW_SHOWN,
};

use crate::audio;
use crate::capture::{detect_uvc_device, UvcCapture};
use crate::cli::{parse_args, usage, CliAction, DisplayConfig};

const SDL_PIXELFORMAT_YUY2: u32 = 0x3259_5559;

static QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sig(_sig: libc::c_int) {
    QUIT.store(true, Ordering::SeqCst);
}

static OSD_ENABLED: AtomicBool = AtomicBool::new(true);

fn ipc_dispatch(fd: i32, id: Option<&str>, method: &str, line: &str, _ctx: &DispatchCtx) -> bool {
    match method {
        "ping" => {
            send_result(fd, id, "\"pong\"");
        }
        "hello" => {
            send_result(
                fd,
                id,
                "{\"proto\":1,\"app\":\"everlive\",\"card\":\"uvc\",\"methods\":[\"hello\",\"ping\",\"status.get\",\"audio.volume.set\",\"audio.mute.set\",\"osd.set\"]}",
            );
        }
        "status.get" => {
            let muted = audio::is_muted();
            let gain = audio::gain();
            let osd = OSD_ENABLED.load(Ordering::Relaxed);
            let body = format!(
                "{{\"ok\":true,\"card\":\"uvc\",\"audio\":{{\"gain\":{gain:.3},\"muted\":{muted}}},\"osd\":{{\"enabled\":{osd}}}}}"
            );
            send_result(fd, id, &body);
        }
        "audio.volume.set" => {
            if let Some(g) = everlive_core::json::json_get_double(line, "gain") {
                audio::set_gain(g as f32);
            }
            send_result(fd, id, "{\"ok\":true}");
        }
        "audio.mute.set" => {
            if let Some(m) = everlive_core::json::json_get_bool(line, "muted") {
                audio::set_muted(m);
            }
            send_result(fd, id, "{\"ok\":true}");
        }
        "osd.set" => {
            if let Some(e) = everlive_core::json::json_get_bool(line, "enabled") {
                OSD_ENABLED.store(e, Ordering::Relaxed);
            }
            send_result(fd, id, "{\"ok\":true}");
        }
        _ => {
            send_error(fd, id, -32601, "method not found");
        }
    }
    true
}

pub fn run() -> i32 {
    let cfg: DisplayConfig = match parse_args(std::env::args()) {
        Ok(CliAction::Help) => {
            print!("{}", usage("everlive-display"));
            return 0;
        }
        Ok(CliAction::Run(c)) => *c,
        Err(e) => {
            eprintln!("[UVC] {e}");
            return 2;
        }
    };

    unsafe {
        libc::signal(libc::SIGINT, on_sig as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_sig as *const () as libc::sighandler_t);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    audio::set_gain(cfg.volume);

    let Some(dev) = cfg.device.clone().or_else(detect_uvc_device) else {
        eprintln!("[UVC] No USB/UVC capture device found.");
        return 1;
    };

    let Ok(mut cap) = UvcCapture::open(&dev, cfg.pixel_pref) else {
        eprintln!("[UVC] Failed to open V4L2 capture device {dev}");
        return 1;
    };

    let frame_stride = cap.width * cap.height * 2;
    let fs = FrameStore::create(&FrameStoreConfig {
        name: &cfg.shm_name,
        pci_bdf: Some("everlive:uvc"),
        port_count: 1,
        slot_count: 3,
        frame_stride,
    });

    let running = Arc::new(AtomicBool::new(true));
    OSD_ENABLED.store(cfg.osd_enabled, Ordering::Relaxed);
    let mut ipc = IpcServer::new();
    let ipc_cfg = IpcServerConfig {
        version: env!("CARGO_PKG_VERSION").to_string(),
        socket_override: cfg.ipc_socket.clone(),
        log_prefix: "UVC".to_string(),
        dispatch: Some(Arc::new(ipc_dispatch)),
    };
    if ipc.init(&ipc_cfg) >= 0 {
        let _ = ipc.start_thread();
    }

    let mut yuyv = vec![0u8; (cap.width * cap.height * 2) as usize];

    if cfg.headless {
        while !QUIT.load(Ordering::SeqCst) && running.load(Ordering::Relaxed) {
            if let Ok(true) = cap.poll_frame(&mut yuyv, 50) {
                if let Some(store) = fs.as_ref() {
                    let _ = store.publish(0, &yuyv, cap.width, cap.height, false, true);
                }
            }
        }
        return 0;
    }

    unsafe {
        if cfg.parent_winid != 0 {
            let k = CString::new("SDL_VIDEODRIVER").unwrap();
            let v = CString::new("x11").unwrap();
            SDL_SetHint(k.as_ptr(), v.as_ptr());
        }
        if SDL_Init(SDL_INIT_VIDEO) != 0 {
            return 1;
        }
    }

    let title = CString::new("EverLive UVC").unwrap();
    let flags = if cfg.parent_winid != 0 {
        SDL_WINDOW_HIDDEN | SDL_WINDOW_RESIZABLE
    } else {
        SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE
    };
    let win = unsafe {
        SDL_CreateWindow(
            title.as_ptr(),
            SDL_WINDOWPOS_CENTERED,
            SDL_WINDOWPOS_CENTERED,
            cap.width as i32,
            cap.height as i32,
            flags,
        )
    };
    if win.is_null() {
        unsafe { SDL_Quit() };
        return 1;
    }
    let ren_flags = if cfg.vsync {
        SDL_RENDERER_ACCELERATED | SDL_RENDERER_PRESENTVSYNC
    } else {
        SDL_RENDERER_ACCELERATED
    };
    let ren = unsafe { SDL_CreateRenderer(win, -1, ren_flags) };
    if ren.is_null() {
        unsafe {
            SDL_DestroyWindow(win);
            SDL_Quit();
        }
        return 1;
    }
    let tex = unsafe {
        SDL_CreateTexture(
            ren,
            SDL_PIXELFORMAT_YUY2,
            SDL_TEXTUREACCESS_STREAMING,
            cap.width as i32,
            cap.height as i32,
        )
    };

    let mut last_fps_tick = Instant::now();
    let mut frames = 0u64;

    while !QUIT.load(Ordering::SeqCst) && running.load(Ordering::Relaxed) {
        let mut ev: SDL_Event = unsafe { std::mem::zeroed() };
        while unsafe { SDL_PollEvent(&mut ev) } != 0 {
            let etype = unsafe { ev.type_ };
            if etype == SDL_QUIT {
                QUIT.store(true, Ordering::SeqCst);
            } else if etype == SDL_KEYDOWN {
                let sym = unsafe { ev.key.keysym.sym };
                if sym == SDLK_Q || sym == SDLK_ESCAPE {
                    QUIT.store(true, Ordering::SeqCst);
                } else if sym == SDLK_M {
                    audio::set_muted(!audio::is_muted());
                } else if sym == SDLK_TAB {
                    let prev = OSD_ENABLED.load(Ordering::Relaxed);
                    OSD_ENABLED.store(!prev, Ordering::Relaxed);
                } else if sym == SDLK_F || sym == SDLK_F11 {
                    // Standalone fullscreen toggle handled by Hub in embedded mode.
                }
            }
        }

        if let Ok(true) = cap.poll_frame(&mut yuyv, 16) {
            if let Some(store) = fs.as_ref() {
                let _ = store.publish(0, &yuyv, cap.width, cap.height, false, true);
            }
            if !tex.is_null() {
                unsafe {
                    SDL_UpdateTexture(
                        tex,
                        null_mut(),
                        yuyv.as_ptr() as *const libc::c_void,
                        (cap.width * 2) as i32,
                    );
                }
            }
            frames += 1;
        }

        if last_fps_tick.elapsed() >= Duration::from_secs(1) {
            frames = 0;
            last_fps_tick = Instant::now();
        }
        let _ = frames;

        unsafe {
            let mut ww = 0;
            let mut wh = 0;
            SDL_GetWindowSize(win, &mut ww, &mut wh);
            SDL_SetRenderDrawColor(ren, 0, 0, 0, 255);
            SDL_RenderClear(ren);
            if !tex.is_null() {
                let dst = SDL_Rect {
                    x: 0,
                    y: 0,
                    w: ww.max(1),
                    h: wh.max(1),
                };
                SDL_RenderCopy(ren, tex, null_mut(), &dst);
            }
            SDL_RenderPresent(ren);
        }
    }

    unsafe {
        if !tex.is_null() {
            SDL_DestroyTexture(tex);
        }
        SDL_DestroyRenderer(ren);
        SDL_DestroyWindow(win);
        SDL_Quit();
    }
    0
}
