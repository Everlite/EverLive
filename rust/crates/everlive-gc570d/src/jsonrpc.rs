// SPDX-License-Identifier: GPL-2.0-only
//! JSON-RPC 2.0 Unix domain socket control plane for GC570D (`gc570d-jsonrpc.c`).
//!
//! Built on `everlive_core::ipc_server::{IpcServer, send_result, send_error}`
//! and `everlive_core::ipc::ipc_resolve_card_socket_path`, preserving the exact
//! wire contract expected by `everlive-hub` (Rust) and `tools/everlive/`
//! (Python Hub).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use everlive_core::framegen::{clamp_multiplier, mode_parse, parse_spec, EVERLIVE_FG_OFF};
use everlive_core::ipc::ipc_resolve_card_socket_path;
use everlive_core::ipc_server::{
    send_error, send_result, DispatchCtx, IpcServer, IpcServerConfig, IPC_SERVER_MAX_CLIENTS,
    IPC_SERVER_PROTO_VERSION,
};
use everlive_core::json::{
    json_escape_into, json_find_value, json_get_bool, json_get_double, json_get_long,
    json_get_string,
};
use everlive_core::EVERLIVE_VERSION_STRING;

use crate::dev::Gc570dDev;
use crate::everlive::{
    aspect_mode_name, format_framegen_json, osd_pos_name, parse_aspect_mode, parse_osd_mode,
    parse_osd_pos, parse_scale_mode, scale_mode_name, AspectMode, EverliveState, OsdPos, ScaleMode,
};
use crate::led::{led_current_rgb, led_set_effect, led_set_rgb};
use crate::regs::{GC570D_HEIGHT, GC570D_WIDTH};

pub struct JsonRpcServer {
    server: IpcServer,
}

impl JsonRpcServer {
    /// Start the GC570D JSON-RPC IPC server on `socket_override` (or the
    /// card-resolved `everlive-gc570d.sock` / per-BDF socket when `None`).
    pub fn start(
        dev: Arc<Gc570dDev>,
        state: Arc<EverliveState>,
        socket_override: Option<&str>,
    ) -> Result<Self, i32> {
        let resolved_sock = match socket_override {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => {
                let isolated = std::env::var("EVERLIVE_CARD_ISOLATE")
                    .map(|v| {
                        let t = v.trim();
                        t == "1"
                            || t.eq_ignore_ascii_case("true")
                            || t.eq_ignore_ascii_case("yes")
                            || t.eq_ignore_ascii_case("on")
                    })
                    .unwrap_or(false);
                let iso_bdf = if isolated && !dev.pdev.bdf.is_empty() {
                    Some(dev.pdev.bdf.as_str())
                } else {
                    None
                };
                let mut buf = [0u8; 256];
                let rc = ipc_resolve_card_socket_path("gc570d", iso_bdf, &mut buf);
                if rc < 0 {
                    return Err(rc);
                }
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                String::from_utf8_lossy(&buf[..end]).into_owned()
            }
        };

        let mut server = IpcServer::new();
        let clients_active = server.clients_active_handle();
        let dispatch = Arc::new(
            move |fd: i32, id: Option<&str>, method: &str, line: &str, ctx: &DispatchCtx| -> bool {
                let active_clients = clients_active
                    .iter()
                    .filter(|f| f.load(Ordering::Acquire))
                    .count()
                    .min(IPC_SERVER_MAX_CLIENTS);
                dispatch_request(fd, id, method, line, ctx, &dev, &state, active_clients)
            },
        );

        let cfg = IpcServerConfig {
            socket_override: Some(resolved_sock),
            version: EVERLIVE_VERSION_STRING.to_string(),
            log_prefix: "GC570D-IPC".to_string(),
            dispatch: Some(dispatch),
        };
        let rc = server.init(&cfg);
        if rc < 0 {
            return Err(rc);
        }
        let rc = server.start_thread();
        if rc < 0 {
            server.stop();
            return Err(rc);
        }
        Ok(JsonRpcServer { server })
    }

    pub fn socket_path(&self) -> &str {
        self.server.socket_path()
    }

    pub fn stop(&mut self) {
        self.server.stop();
    }
}

impl Drop for JsonRpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn json_escape(s: &str) -> String {
    let mut buf = [0u8; 384];
    json_escape_into(&mut buf, s);
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn extract_params(line: &str) -> Option<String> {
    let mut buf = [0u8; 2048];
    json_find_value(line, "params", &mut buf)?;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn param_str(params: &str, key: &str) -> Option<String> {
    let mut buf = [0u8; 512];
    json_get_string(params, key, &mut buf)?;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn param_str_large(params: &str, key: &str) -> Option<String> {
    let mut buf = [0u8; 1536];
    json_get_string(params, key, &mut buf)?;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn build_hello_json(ctx: &DispatchCtx) -> String {
    let ver = json_escape(ctx.version);
    let sock = json_escape(ctx.path);
    format!(
        "{{\"proto\":{},\"app\":\"everlive\",\"version\":\"{}\",\"pid\":{},\"socket\":\"{}\",\"methods\":[\"hello\",\"ping\",\"status.get\",\"led.set\",\"led.mode.set\",\"audio.volume.set\",\"audio.mute.set\",\"audio.channels.set\",\"osd.set\",\"osd.position.set\",\"osd.mode.set\",\"osd.cards.set\",\"aspect.set\",\"scale.set\",\"input.set\",\"pip.set\",\"framegen.set\",\"mode.set\",\"hotplug\",\"edid.set\",\"record.state\"]}}",
        IPC_SERVER_PROTO_VERSION,
        ver,
        std::process::id(),
        sock
    )
}

fn port_signal_tuple(dev: &Gc570dDev, port: usize) -> (bool, u32, u32, bool, u32, u32) {
    if port == 0 {
        let no_sig = dev.video0_no_signal.load(Ordering::Relaxed);
        let w = dev.video0_source_width.load(Ordering::Relaxed);
        let h = dev.video0_source_height.load(Ordering::Relaxed);
        let locked = !no_sig && w > 0 && h > 0;
        let inter = dev.video0_input_interlaced.load(Ordering::Relaxed);
        let fps = dev.video0_source_fps.load(Ordering::Relaxed);
        let pclk = dev.splitter_pclk[1].load(Ordering::Relaxed);
        (locked, w, h, inter, fps, pclk)
    } else {
        let no_sig = dev.video_no_signal.load(Ordering::Relaxed);
        let w = dev.video_source_width.load(Ordering::Relaxed);
        let h = dev.video_source_height.load(Ordering::Relaxed);
        let locked = !no_sig && w > 0 && h > 0;
        let inter = dev.video_input_interlaced.load(Ordering::Relaxed);
        let fps = dev.video_source_fps.load(Ordering::Relaxed);
        let pclk = dev.splitter_pclk[2].load(Ordering::Relaxed);
        (locked, w, h, inter, fps, pclk)
    }
}

fn build_status_json(
    ctx: &DispatchCtx,
    dev: &Gc570dDev,
    st: &EverliveState,
    active_clients: usize,
) -> String {
    let port = st.active_port() as usize;
    let pip = st.pip.load(Ordering::Relaxed);
    let edid = if dev.copy_edid.load(Ordering::Relaxed) {
        "copy"
    } else {
        "default"
    };
    let (locked, w, h, interlaced, rate_hz, pclk) = port_signal_tuple(dev, port);
    let (l0, w0, h0, i0, r0, p0) = port_signal_tuple(dev, 0);
    let (l1, w1, h1, i1, r1, p1) = port_signal_tuple(dev, 1);

    let fps = st.fps_x100.load(Ordering::Relaxed) as f64 / 100.0;
    let frames = st.frames.load(Ordering::Relaxed);
    let out_w = {
        let v = st.output_w.load(Ordering::Relaxed);
        if v != 0 {
            v
        } else if port == 0 {
            dev.video0_width.load(Ordering::Relaxed)
        } else {
            GC570D_WIDTH
        }
    };
    let out_h = {
        let v = st.output_h.load(Ordering::Relaxed);
        if v != 0 {
            v
        } else if port == 0 {
            dev.video0_height.load(Ordering::Relaxed)
        } else {
            GC570D_HEIGHT
        }
    };

    let audio_rate = if port == 0 {
        dev.audio0_rate.load(Ordering::Relaxed)
    } else {
        dev.audio_rate.load(Ordering::Relaxed)
    };
    let audio_ch = if port == 0 {
        dev.audio0_channels.load(Ordering::Relaxed)
    } else {
        dev.audio_channels.load(Ordering::Relaxed)
    };
    let gain = st.volume_pct.load(Ordering::Relaxed) as f64 / 100.0;
    let muted = st.muted.load(Ordering::Relaxed);

    let v4l2 = st.v4l2_snapshot(port);
    let v4l2_path = json_escape(&v4l2.path);

    let osd_enabled = st.osd.load(Ordering::Relaxed);
    let osd_pos = osd_pos_name(OsdPos::from_i32(st.osd_pos.load(Ordering::Relaxed)));
    let aspect = aspect_mode_name(AspectMode::from_i32(st.aspect.load(Ordering::Relaxed)));
    let scale = scale_mode_name(ScaleMode::from_i32(st.scale.load(Ordering::Relaxed)));
    let vsync = st.vsync.load(Ordering::Relaxed);
    let fullscreen = st.fullscreen.load(Ordering::Relaxed);
    let headless = st.headless.load(Ordering::Relaxed);
    let streaming =
        dev.video_streaming.load(Ordering::Relaxed) || dev.video0_streaming.load(Ordering::Relaxed);

    let fg_stats = st.get_framegen_stats();
    let fg_json = format_framegen_json(&fg_stats);
    let (led_r, led_g, led_b) = led_current_rgb(dev);

    format!(
        "{{\"proto\":{},\"version\":\"{}\",\"pid\":{},\"headless\":{},\"streaming\":{},\"input\":{},\"pip\":{},\"edid\":\"{}\",\"signal\":{{\"locked\":{},\"width\":{},\"height\":{},\"interlaced\":{},\"rate_hz\":{:.2},\"pixel_clock_khz\":{}}},\"inputs\":[{{\"port\":1,\"locked\":{},\"width\":{},\"height\":{},\"interlaced\":{},\"rate_hz\":{:.2},\"pixel_clock_khz\":{}}},{{\"port\":2,\"locked\":{},\"width\":{},\"height\":{},\"interlaced\":{},\"rate_hz\":{:.2},\"pixel_clock_khz\":{}}}],\"video\":{{\"fps\":{:.2},\"frames\":{},\"ring_buffers\":4,\"ring_channels\":4,\"output_width\":{},\"output_height\":{}}},\"audio\":{{\"state\":\"lpcm\",\"label\":\"L-PCM 48kHz\",\"rate_hz\":{},\"channels\":{},\"out_channels\":{},\"layout\":\"stereo\",\"bits\":16,\"gain\":{:.3},\"muted\":{}}},\"v4l2\":{{\"path\":\"{}\",\"configured\":{},\"width\":{},\"height\":{},\"frames\":{},\"dropped\":{}}},\"osd\":{{\"enabled\":{},\"position\":\"{}\"}},\"aspect\":\"{}\",\"scale\":\"{}\",\"vsync\":{},\"fullscreen\":{},\"framegen\":{},\"led\":{{\"r\":{},\"g\":{},\"b\":{}}},\"clients\":{},\"age_ms\":0}}",
        IPC_SERVER_PROTO_VERSION,
        json_escape(ctx.version),
        std::process::id(),
        headless,
        streaming,
        port + 1,
        pip,
        edid,
        locked,
        w,
        h,
        interlaced,
        rate_hz as f64,
        pclk,
        l0,
        w0,
        h0,
        i0,
        r0 as f64,
        p0,
        l1,
        w1,
        h1,
        i1,
        r1 as f64,
        p1,
        fps,
        frames,
        out_w,
        out_h,
        if audio_rate != 0 { audio_rate } else { 48000 },
        if audio_ch != 0 { audio_ch } else { 2 },
        if audio_ch != 0 { audio_ch } else { 2 },
        gain,
        muted,
        v4l2_path,
        v4l2.configured,
        v4l2.width,
        v4l2.height,
        v4l2.frames,
        v4l2.dropped,
        osd_enabled,
        osd_pos,
        aspect,
        scale,
        vsync,
        fullscreen,
        fg_json,
        led_r,
        led_g,
        led_b,
        active_clients
    )
}

#[allow(clippy::too_many_arguments)]
pub fn dispatch_request(
    fd: i32,
    id: Option<&str>,
    method: &str,
    line: &str,
    ctx: &DispatchCtx,
    dev: &Arc<Gc570dDev>,
    st: &Arc<EverliveState>,
    active_clients: usize,
) -> bool {
    let params_opt = extract_params(line);
    let params = params_opt.as_deref().unwrap_or("");

    let rc = match method {
        "hello" => send_result(fd, id, &build_hello_json(ctx)),
        "ping" => send_result(fd, id, "{\"ok\":true}"),
        "status.get" => {
            let body = build_status_json(ctx, dev, st, active_clients);
            send_result(fd, id, &body)
        }
        "led.set" => {
            let r = json_get_long(params, "r");
            let g = json_get_long(params, "g");
            let b = json_get_long(params, "b");
            match (r, g, b) {
                (Some(rv), Some(gv), Some(bv))
                    if (0..=255).contains(&rv)
                        && (0..=255).contains(&gv)
                        && (0..=255).contains(&bv) =>
                {
                    let err = led_set_rgb(dev, rv as u8, gv as u8, bv as u8);
                    if err != 0 {
                        send_error(fd, id, -32000, &format!("led.set failed ({})", err))
                    } else {
                        send_result(
                            fd,
                            id,
                            &format!("{{\"ok\":true,\"r\":{},\"g\":{},\"b\":{}}}", rv, gv, bv),
                        )
                    }
                }
                _ => send_error(fd, id, -32602, "expected r, g, b in 0..255"),
            }
        }
        "led.mode.set" => {
            if let Some(mode) = param_str(params, "mode") {
                let mapped = if mode == "wave" {
                    "breathing"
                } else if mode == "rainbow" {
                    "colorful"
                } else {
                    mode.as_str()
                };
                let err = led_set_effect(dev, mapped);
                if err == -libc::EINVAL {
                    send_error(
                        fd,
                        id,
                        -32602,
                        "unknown mode (expected static|wave|breathing|rainbow|colorful|off)",
                    )
                } else if err != 0 {
                    send_error(fd, id, -32000, &format!("led.mode.set failed ({})", err))
                } else {
                    send_result(
                        fd,
                        id,
                        &format!("{{\"ok\":true,\"mode\":\"{}\"}}", json_escape(&mode)),
                    )
                }
            } else {
                send_error(fd, id, -32602, "expected mode")
            }
        }
        "audio.volume.set" => {
            let pct = if let Some(g) = json_get_double(params, "gain") {
                if !g.is_finite() || !(0.0..=1.5).contains(&g) {
                    return send_error(fd, id, -32602, "expected gain in 0.0..1.5") != -libc::EPIPE;
                }
                (g * 100.0 + 0.5) as i32
            } else if let Some(v) = json_get_long(params, "volume") {
                if !(0..=100).contains(&v) {
                    return send_error(fd, id, -32602, "expected volume in 0..100") != -libc::EPIPE;
                }
                v as i32
            } else {
                return send_error(fd, id, -32602, "expected gain or volume") != -libc::EPIPE;
            };
            st.set_volume(pct);
            let actual = st.volume_pct.load(Ordering::Relaxed);
            send_result(
                fd,
                id,
                &format!("{{\"ok\":true,\"gain\":{:.3}}}", actual as f64 / 100.0),
            )
        }
        "audio.mute.set" => {
            if let Some(m) = json_get_bool(params, "muted") {
                st.set_mute(m);
                send_result(fd, id, &format!("{{\"ok\":true,\"muted\":{}}}", m))
            } else {
                send_error(fd, id, -32602, "expected boolean muted")
            }
        }
        "audio.channels.set" => {
            if let Some(mode) = param_str(params, "mode") {
                if mode == "stereo" || mode.is_empty() || mode == "auto" {
                    send_result(fd, id, "{\"ok\":true,\"mode\":\"stereo\"}")
                } else {
                    send_error(fd, id, -32602, "GC570D only supports stereo audio")
                }
            } else {
                send_error(fd, id, -32602, "expected mode")
            }
        }
        "osd.set" => {
            if let Some(en) = json_get_bool(params, "enabled") {
                st.set_osd(en);
                send_result(fd, id, &format!("{{\"ok\":true,\"enabled\":{}}}", en))
            } else {
                send_error(fd, id, -32602, "expected boolean enabled")
            }
        }
        "osd.position.set" => {
            if let Some(pos_str) = param_str(params, "position") {
                if let Some(pos) = parse_osd_pos(&pos_str) {
                    st.set_osd_pos(pos);
                    send_result(
                        fd,
                        id,
                        &format!("{{\"ok\":true,\"position\":\"{}\"}}", osd_pos_name(pos)),
                    )
                } else {
                    send_error(fd, id, -32602, "expected position 'top' or 'bottom'")
                }
            } else {
                send_error(fd, id, -32602, "expected position")
            }
        }
        "osd.mode.set" => {
            if let Some(mode_str) = param_str(params, "mode") {
                if let Some(mode) = parse_osd_mode(&mode_str) {
                    st.set_osd_mode(mode);
                    send_result(
                        fd,
                        id,
                        &format!("{{\"ok\":true,\"mode\":\"{}\"}}", json_escape(&mode_str)),
                    )
                } else {
                    send_error(fd, id, -32602, "expected mode auto|compact|card")
                }
            } else {
                send_error(fd, id, -32602, "expected mode")
            }
        }
        "osd.cards.set" => {
            if let Some(spec) = param_str_large(params, "cards") {
                let active = json_get_long(params, "active").unwrap_or(-1) as i32;
                st.set_cards(&spec, active);
                send_result(fd, id, "{\"ok\":true}")
            } else {
                send_error(fd, id, -32602, "expected cards")
            }
        }
        "record.state" => {
            if let Some(active) = json_get_bool(params, "active") {
                st.set_recording(active);
                send_result(fd, id, &format!("{{\"ok\":true,\"active\":{}}}", active))
            } else {
                send_error(fd, id, -32602, "expected boolean active")
            }
        }
        "aspect.set" => {
            if let Some(aspect_str) = param_str(params, "aspect") {
                if let Some(aspect) = parse_aspect_mode(&aspect_str) {
                    st.set_aspect(aspect);
                    send_result(
                        fd,
                        id,
                        &format!(
                            "{{\"ok\":true,\"aspect\":\"{}\"}}",
                            aspect_mode_name(aspect)
                        ),
                    )
                } else {
                    send_error(fd, id, -32602, "expected aspect auto|16:9|4:3|stretch")
                }
            } else {
                send_error(fd, id, -32602, "expected aspect")
            }
        }
        "scale.set" => {
            if let Some(scale_str) = param_str(params, "scale") {
                if let Some(scale) = parse_scale_mode(&scale_str) {
                    st.set_scale(scale);
                    send_result(
                        fd,
                        id,
                        &format!("{{\"ok\":true,\"scale\":\"{}\"}}", scale_mode_name(scale)),
                    )
                } else {
                    send_error(fd, id, -32602, "expected scale fit|integer")
                }
            } else {
                send_error(fd, id, -32602, "expected scale")
            }
        }
        "input.set" => {
            let port_1based = if let Some(p) = json_get_long(params, "port") {
                p
            } else if let Some(inp) = param_str(params, "input") {
                if inp.eq_ignore_ascii_case("hdmi1") || inp == "1" {
                    1
                } else if inp.eq_ignore_ascii_case("hdmi2") || inp == "2" {
                    2
                } else {
                    0
                }
            } else {
                0
            };
            if port_1based != 1 && port_1based != 2 {
                send_error(fd, id, -32602, "expected port 1 or 2")
            } else {
                st.set_port((port_1based - 1) as u8);
                send_result(
                    fd,
                    id,
                    &format!("{{\"ok\":true,\"input\":{}}}", port_1based),
                )
            }
        }
        "pip.set" => {
            if let Some(en) = json_get_bool(params, "enabled") {
                st.set_pip(en);
                send_result(fd, id, &format!("{{\"ok\":true,\"pip\":{}}}", en))
            } else {
                send_error(fd, id, -32602, "expected boolean enabled")
            }
        }
        "framegen.set" => {
            let mut mode_opt: Option<i32> = None;
            let mut mult_opt: Option<i32> = None;
            let mut backend_opt: Option<bool> = None;
            let mut flow_opt: Option<f32> = None;
            let mut perf_opt: Option<bool> = None;
            let mut ll_opt: Option<bool> = None;

            if let Some(m_str) = param_str(params, "mode") {
                if let Some((parsed_mode, parsed_mult)) = parse_spec(&m_str) {
                    mode_opt = Some(parsed_mode);
                    if parsed_mode != EVERLIVE_FG_OFF {
                        mult_opt = Some(parsed_mult);
                    }
                } else {
                    let parsed = mode_parse(&m_str);
                    if parsed == EVERLIVE_FG_OFF
                        && !m_str.eq_ignore_ascii_case("off")
                        && m_str != "0"
                    {
                        return send_error(
                            fd,
                            id,
                            -32602,
                            "expected mode off|60to120|30to60|2x|3x|4x",
                        ) != -libc::EPIPE;
                    }
                    mode_opt = Some(parsed);
                }
            }
            if let Some(mult_v) = json_get_long(params, "multiplier") {
                if !(2..=4).contains(&mult_v) {
                    return send_error(fd, id, -32602, "expected multiplier in 2..4")
                        != -libc::EPIPE;
                }
                mult_opt = Some(clamp_multiplier(mult_v as i32));
            }
            if let Some(backend) = param_str(params, "backend") {
                if backend.eq_ignore_ascii_case("native") {
                    backend_opt = Some(true);
                } else if backend.eq_ignore_ascii_case("lsfg") {
                    backend_opt = Some(false);
                } else {
                    return send_error(fd, id, -32602, "expected backend 'lsfg' or 'native'")
                        != -libc::EPIPE;
                }
            }
            if let Some(fs) = json_get_double(params, "flow_scale") {
                if !fs.is_finite() || !(0.5..=1.0).contains(&fs) {
                    return send_error(fd, id, -32602, "expected flow_scale in 0.5..1.0")
                        != -libc::EPIPE;
                }
                flow_opt = Some(fs as f32);
            }
            if let Some(perf) = json_get_bool(params, "perf_mode") {
                perf_opt = Some(perf);
            }
            if let Some(ll) = json_get_bool(params, "low_latency") {
                ll_opt = Some(ll);
            }

            st.set_framegen(mode_opt, mult_opt, backend_opt, flow_opt, perf_opt, ll_opt);
            let fg_json = format_framegen_json(&st.get_framegen_stats());
            send_result(fd, id, &fg_json)
        }
        "hotplug" => {
            let port_1based = match json_get_long(params, "port") {
                Some(1) => 1,
                Some(2) => 2,
                Some(_) => {
                    return send_error(fd, id, -32602, "expected port 1 or 2") != -libc::EPIPE;
                }
                None => (st.active_port() + 1) as i64,
            };
            let _cap = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
            let err = if port_1based == 1 {
                crate::receiver::it68051_pulse_hpd(dev)
            } else {
                crate::receiver::it6802_pulse_hpd(dev)
            };
            if err != 0 {
                send_error(fd, id, -32000, &format!("hotplug failed ({})", err))
            } else {
                send_result(fd, id, &format!("{{\"ok\":true,\"port\":{}}}", port_1based))
            }
        }
        "edid.set" => {
            let Some(mode) = param_str(params, "mode") else {
                return send_error(fd, id, -32602, "expected mode") != -libc::EPIPE;
            };
            let want_copy = if mode == "default" || mode == "bridge" || mode == "internal" {
                false
            } else if mode == "copy" || mode == "passthrough" || mode == "downstream" {
                true
            } else {
                return send_error(fd, id, -32602, "expected mode 'default' or 'copy'")
                    != -libc::EPIPE;
            };
            let _cap = dev.capture_lock.lock().unwrap_or_else(|e| e.into_inner());
            dev.copy_edid.store(want_copy, Ordering::SeqCst);
            let err = if want_copy {
                crate::splitter::windows_edid_copy(dev)
            } else {
                crate::splitter::windows_bridge_edid(dev)
            };
            if err != 0 {
                send_error(fd, id, -32000, &format!("edid.set failed ({})", err))
            } else {
                send_result(
                    fd,
                    id,
                    &format!(
                        "{{\"ok\":true,\"edid\":\"{}\"}}",
                        if want_copy { "copy" } else { "default" }
                    ),
                )
            }
        }
        "mode.set" => {
            let Some(mode) = param_str(params, "mode") else {
                return send_error(fd, id, -32602, "expected mode 'gaming' or 'headless'")
                    != -libc::EPIPE;
            };
            let want_gaming = if mode == "gaming" {
                true
            } else if mode == "headless" {
                false
            } else {
                return send_error(fd, id, -32602, "expected mode 'gaming' or 'headless'")
                    != -libc::EPIPE;
            };
            let pwid = if let Some(s) = param_str(params, "parent_winid") {
                let trimmed = s.trim();
                if let Some(hex) = trimmed
                    .strip_prefix("0x")
                    .or_else(|| trimmed.strip_prefix("0X"))
                {
                    u64::from_str_radix(hex, 16).unwrap_or(0)
                } else {
                    trimmed.parse::<u64>().unwrap_or(0)
                }
            } else if let Some(n) = json_get_long(params, "parent_winid") {
                if n > 0 {
                    n as u64
                } else {
                    0
                }
            } else {
                0
            };
            st.request_mode(want_gaming, pwid);
            send_result(
                fd,
                id,
                &format!(
                    "{{\"ok\":true,\"mode\":\"{}\",\"headless\":{}}}",
                    if want_gaming { "gaming" } else { "headless" },
                    !want_gaming
                ),
            )
        }
        "v4l2.set" | "hdr.set" | "hdr.passthrough" | "hdr.exposure" | "toast.show" => {
            send_error(fd, id, -32601, "method not supported on the GC570D engine")
        }
        _ => send_error(fd, id, -32601, "unknown method"),
    };

    let _ = rc;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev::PciDev;
    use crate::mmio::{Mmio, MockMmio};
    use crate::regs::{
        GC570D_I2C_COMMAND, GC570D_I2C_READ_COMMAND, GC570D_I2C_READ_FIFO, GC570D_I2C_READ_OK,
        GC570D_I2C_STATUS, GC570D_I2C_WRITE_COMMAND, GC570D_I2C_WRITE_OK, GC570D_LED_BUS,
        GC570D_RECEIVER_BUSES, GC570D_SPLITTER_BUS,
    };
    use crate::userspace::Gc570dOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct ArcMmio(Arc<MockMmio>);
    impl Mmio for ArcMmio {
        fn readl(&self, offset: u32) -> u32 {
            self.0.readl(offset)
        }
        fn writel(&self, offset: u32, val: u32) {
            self.0.writel(offset, val)
        }
        fn len(&self) -> usize {
            self.0.len()
        }
    }

    fn temp_sock_path() -> String {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        format!(
            "/tmp/everlive-gc570d-rpc-test-{}-{}.sock",
            std::process::id(),
            seq
        )
    }

    fn rpc_call(stream: &mut UnixStream, reader: &mut BufReader<UnixStream>, req: &str) -> String {
        stream.write_all(req.as_bytes()).expect("write request");
        stream.write_all(b"\n").expect("write newline");
        stream.flush().expect("flush");
        let mut line = String::new();
        reader.read_line(&mut line).expect("read response");
        line
    }

    #[test]
    fn jsonrpc_dispatch_roundtrip_over_unix_socket() {
        let mock = Arc::new(MockMmio::new(0x10000));
        mock.set_hook(Some(Box::new(move |m2, off, val| {
            let mut buses = vec![GC570D_LED_BUS, GC570D_SPLITTER_BUS];
            buses.extend_from_slice(&GC570D_RECEIVER_BUSES);
            for bus in buses {
                let base = bus.base;
                if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_READ_COMMAND {
                    m2.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_READ_OK);
                    if base == GC570D_SPLITTER_BUS.base {
                        m2.set_reg(base + GC570D_I2C_READ_FIFO, 0x01);
                    }
                    m2.raise_irq(bus.irq);
                } else if off == base + GC570D_I2C_COMMAND && val == GC570D_I2C_WRITE_COMMAND {
                    m2.set_reg(base + GC570D_I2C_STATUS, GC570D_I2C_WRITE_OK);
                    m2.raise_irq(bus.irq);
                }
            }
        })));
        let pdev = PciDev {
            bdf: String::new(),
            vfio: everlive_core::vfio::VfioContext::new(),
            irq_event_valid: std::sync::atomic::AtomicBool::new(false),
            resource0_flags: 0,
        };
        let mut dev_inner = Gc570dDev::new(pdev, Box::new(ArcMmio(mock)), 0x10000);
        dev_inner.control_irq_timeout_us = 10_000;
        let dev = Arc::new(dev_inner);
        let state = EverliveState::new(Arc::clone(&dev), &Gc570dOptions::default());

        let sock = temp_sock_path();
        let mut srv = JsonRpcServer::start(Arc::clone(&dev), Arc::clone(&state), Some(&sock))
            .expect("start jsonrpc server");

        let mut writer = UnixStream::connect(&sock).expect("connect to test socket");
        let mut reader = BufReader::new(writer.try_clone().expect("clone stream"));

        let hello = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":1,"method":"hello"}"#,
        );
        assert!(hello.contains("\"proto\":1"));
        assert!(hello.contains("\"app\":\"everlive\""));
        assert!(hello.contains("\"edid.set\""));

        let ping = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        );
        assert!(ping.contains("\"result\":{\"ok\":true}"));

        let status = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":3,"method":"status.get"}"#,
        );
        assert!(status.contains("\"signal\":{"));
        assert!(status.contains("\"video\":{"));
        assert!(status.contains("\"audio\":{"));
        assert!(status.contains("\"framegen\":{"));
        assert!(status.contains("\"deduplicator_active\":false"));
        assert!(status.contains("\"led\":{"));

        let inp = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":4,"method":"input.set","params":{"port":2}}"#,
        );
        assert!(inp.contains("\"input\":2"));
        assert_eq!(state.active_port(), 1);
        assert_eq!(crate::audio::audio_active_port(&dev), 1);

        let bad_inp = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":5,"method":"input.set","params":{"port":9}}"#,
        );
        assert!(bad_inp.contains("\"code\":-32602"));

        let edid_copy = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":6,"method":"edid.set","params":{"mode":"copy"}}"#,
        );
        assert!(edid_copy.contains("\"edid\":\"copy\"") || edid_copy.contains("\"code\":-32000"));
        assert!(dev.copy_edid.load(Ordering::Relaxed));

        let edid_def = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":7,"method":"edid.set","params":{"mode":"default"}}"#,
        );
        assert!(edid_def.contains("\"edid\":\"default\"") || edid_def.contains("\"code\":-32000"));
        assert!(!dev.copy_edid.load(Ordering::Relaxed));

        let edid_bad = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":70,"method":"edid.set","params":{"mode":"bogus"}}"#,
        );
        assert!(edid_bad.contains("\"code\":-32602"));

        let led = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":8,"method":"led.set","params":{"r":255,"g":128,"b":64}}"#,
        );
        assert!(led.contains("\"r\":255"));
        assert_eq!(led_current_rgb(&dev), (255, 128, 64));

        let fg = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":9,"method":"framegen.set","params":{"mode":"2x","backend":"native","flow_scale":0.75,"perf_mode":true,"low_latency":false}}"#,
        );
        assert!(fg.contains("\"mode\":\"60to120\""));
        assert!(fg.contains("\"backend\":\"native\""));
        assert!(fg.contains("\"flow_scale\":0.75"));
        assert!(fg.contains("\"perf_mode\":true"));
        assert!(fg.contains("\"low_latency\":false"));

        let status2 = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":10,"method":"status.get"}"#,
        );
        assert!(status2.contains("\"input\":2"));
        assert!(status2.contains("\"r\":255,\"g\":128,\"b\":64"));
        assert!(status2.contains("\"backend\":\"native\""));

        let unsup = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":11,"method":"hdr.set"}"#,
        );
        assert!(unsup.contains("\"code\":-32601"));
        assert!(unsup.contains("not supported"));

        let unknown = rpc_call(
            &mut writer,
            &mut reader,
            r#"{"jsonrpc":"2.0","id":12,"method":"bogus.method"}"#,
        );
        assert!(unknown.contains("\"code\":-32601"));

        drop(reader);
        drop(writer);
        srv.stop();
        let _ = std::fs::remove_file(&sock);
    }
}
