// SPDX-License-Identifier: GPL-2.0-only
//! everlive-ctl — Unified Control & Diagnostic CLI for EverLive Capture Cards
//!
//! Rust port of `everlive_ctl.c`. Maintains exact CLI flag and JSON output
//! compatibility with the C implementation.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::exit;

use everlive_core::card::{
    capability_names, card_audio_node_name, card_audio_tap_name, card_resources_for, card_shm_name,
    card_socket_name, detect_installed_cards, detect_usb_cards, get_card_registry,
};
use everlive_core::ctl_proto::*;
use everlive_core::doctor::*;
use everlive_core::ipc;

mod setup;

fn print_json_str(s: &str) {
    print!("\"");
    for c in s.chars() {
        if c == '"' || c == '\\' {
            print!("\\");
        }
        print!("{}", c);
    }
    print!("\"");
}

fn print_capabilities(caps: u32) {
    let names = capability_names(caps);
    print!("    Capabilities: ");
    if names.is_empty() {
        println!("None");
    } else {
        println!("{}", names.join(", "));
    }
}

fn print_capabilities_json(caps: u32) {
    // JSON capability names use the manifest-style lowercase names.
    let table: &[(u32, &str)] = &[
        (everlive_core::CAP_VIDEO_CAPTURE, "video"),
        (everlive_core::CAP_AUDIO_CAPTURE, "audio"),
        (everlive_core::CAP_PASSTHROUGH, "passthrough"),
        (everlive_core::CAP_EDID_PASSTHROUGH, "edid"),
        (everlive_core::CAP_4K60, "4k60"),
        (everlive_core::CAP_4K120, "4k120"),
        (everlive_core::CAP_1440P120, "1440p120"),
        (everlive_core::CAP_1080P240, "1080p240"),
        (everlive_core::CAP_1080P60, "1080p60"),
        (everlive_core::CAP_HDR10, "hdr"),
        (everlive_core::CAP_DUAL_INPUT, "dual_input"),
        (everlive_core::CAP_RGB_LED, "rgb_led"),
        (everlive_core::CAP_BITSTREAM_AUDIO, "bitstream_audio"),
        (everlive_core::CAP_FRAMEGEN, "framegen"),
        (everlive_core::CAP_HARDWARE_SPLITTER, "hardware_splitter"),
    ];
    print!("[");
    let mut first = true;
    for &(bit, name) in table {
        if caps & bit != 0 {
            if !first {
                print!(",");
            }
            print!("\"{}\"", name);
            first = false;
        }
    }
    print!("]");
}

fn cmd_detect(json_mode: bool) -> i32 {
    let pci_cards = detect_installed_cards(None);
    let usb_root = std::env::var("EVERLIVE_USB_SYSFS_ROOT").ok();
    let usb_cards = detect_usb_cards(usb_root.as_deref());
    let total = pci_cards.len() + usb_cards.len();

    if json_mode {
        print!("{{\"cards\":[");
        let mut first = true;

        for dev in &pci_cards {
            if !first {
                print!(",");
            }
            first = false;
            let res = card_resources_for(dev.desc.model_slug);

            print!("{{\"bus\":\"pci\",\"model\":");
            print_json_str(dev.desc.model_slug);
            print!(",\"name\":");
            print_json_str(dev.desc.name);
            print!(",\"pci\":");
            print_json_str(&dev.pci_bdf);
            print!(",\"vendor_id\":\"0x{:04x}\"", dev.desc.vendor_id);
            print!(",\"device_id\":\"0x{:04x}\"", dev.desc.device_id);
            print!(",\"subsystem_id\":\"0x{:04x}\"", dev.desc.subsystem_id);
            print!(",\"iommu_group\":{}", dev.iommu_group);
            print!(
                ",\"vfio_bound\":{}",
                if dev.is_vfio_bound { "true" } else { "false" }
            );
            print!(
                ",\"driver\":\"{}\"",
                if dev.is_vfio_bound {
                    "vfio-pci"
                } else {
                    "kernel"
                }
            );
            print!(",\"num_input_ports\":{}", dev.desc.num_input_ports);

            let mut buf = [0u8; 256];
            match card_socket_name(dev.desc.model_slug, Some(&dev.pci_bdf), &mut buf) {
                Ok(_) => {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    print!(",\"socket\":");
                    print_json_str(&String::from_utf8_lossy(&buf[..end]));
                }
                Err(_) => print!(",\"socket\":null"),
            }
            match card_shm_name(dev.desc.model_slug, Some(&dev.pci_bdf), &mut buf) {
                Ok(_) => {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    print!(",\"shm\":");
                    print_json_str(&String::from_utf8_lossy(&buf[..end]));
                }
                Err(_) => print!(",\"shm\":null"),
            }
            match card_audio_tap_name(dev.desc.model_slug, Some(&dev.pci_bdf), &mut buf) {
                Ok(_) => {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    print!(",\"audio_tap\":");
                    print_json_str(&String::from_utf8_lossy(&buf[..end]));
                }
                Err(_) => print!(",\"audio_tap\":null"),
            }
            print!(",\"audio_nodes\":[");
            if let Some(res) = res {
                for j in 0..res.audio_node_count {
                    if j > 0 {
                        print!(",");
                    }
                    match card_audio_node_name(dev.desc.model_slug, j, Some(&dev.pci_bdf), &mut buf)
                    {
                        Ok(_) => {
                            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                            print_json_str(&String::from_utf8_lossy(&buf[..end]));
                        }
                        Err(_) => print!("null"),
                    }
                }
            }
            print!("]");
            print!(",\"capabilities\":");
            print_capabilities_json(dev.desc.capabilities);
            print!("}}");
        }

        for udev in &usb_cards {
            if !first {
                print!(",");
            }
            first = false;
            print!("{{\"bus\":\"usb\",\"model\":");
            print_json_str(udev.desc.model_slug);
            print!(",\"name\":");
            print_json_str(udev.desc.name);
            print!(",\"pci\":null,\"sysfs_name\":");
            print_json_str(&udev.sysfs_name);
            print!(",\"busnum\":{},\"devnum\":{}", udev.busnum, udev.devnum);
            print!(",\"vendor_id\":\"0x{:04x}\"", udev.desc.vendor_id);
            print!(",\"device_id\":\"0x{:04x}\"", udev.desc.device_id);
            print!(",\"subsystem_id\":\"0x{:04x}\"", udev.desc.subsystem_id);
            print!(",\"iommu_group\":-1,\"vfio_bound\":false");
            print!(",\"driver\":\"usb\"");
            print!(",\"num_input_ports\":{}", udev.desc.num_input_ports);
            let mut buf = [0u8; 256];
            match card_socket_name(udev.desc.model_slug, Some(&udev.sysfs_name), &mut buf) {
                Ok(_) => {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    print!(",\"socket\":");
                    print_json_str(&String::from_utf8_lossy(&buf[..end]));
                }
                Err(_) => print!(",\"socket\":null"),
            }
            print!(",\"shm\":null,\"audio_tap\":null,\"audio_nodes\":[]");
            print!(",\"capabilities\":");
            print_capabilities_json(udev.desc.capabilities);
            print!("}}");
        }

        println!("]}}");
        return 0;
    }

    println!("=== EverLive Capture Card Discovery ===");
    if total == 0 {
        println!("No supported EverLive capture cards detected.");
        return 1;
    }

    println!(
        "Found {} supported capture card{}:\n",
        total,
        if total > 1 { "s" } else { "" }
    );
    let mut idx = 1;
    for dev in &pci_cards {
        println!("[{}] {}", idx, dev.desc.name);
        idx += 1;
        println!("    Model Slug:   {}", dev.desc.model_slug);
        println!("    PCI BDF:      {}", dev.pci_bdf);
        println!("    IOMMU Group:  {}", dev.iommu_group);
        println!(
            "    Driver Bound: {}",
            if dev.is_vfio_bound {
                "vfio-pci (Ready)"
            } else {
                "Kernel driver (Needs bind)"
            }
        );
        println!("    Input Ports:  {}", dev.desc.num_input_ports);
        print_capabilities(dev.desc.capabilities);
        println!();
    }
    for udev in &usb_cards {
        println!("[{}] {}", idx, udev.desc.name);
        idx += 1;
        println!("    Model Slug:   {}", udev.desc.model_slug);
        println!(
            "    USB Device:   {} (Bus {:03} Dev {:03})",
            udev.sysfs_name,
            if udev.busnum >= 0 { udev.busnum } else { 0 },
            if udev.devnum >= 0 { udev.devnum } else { 0 }
        );
        println!("    Driver Bound: usb (Userspace libusb)");
        println!("    Input Ports:  {}", udev.desc.num_input_ports);
        print_capabilities(udev.desc.capabilities);
        println!();
    }
    0
}

fn cmd_list_models() -> i32 {
    println!("=== EverLive Supported Card Registry ===");
    for desc in get_card_registry() {
        println!("- {} ({})", desc.name, desc.model_slug);
        println!(
            "  PCI ID: 0x{:04x}:0x{:04x} (Subsystem: 0x{:04x})",
            desc.vendor_id, desc.device_id, desc.subsystem_id
        );
        print_capabilities(desc.capabilities);
    }
    0
}

fn cmd_doctor(json_mode: bool, verbose: bool) -> i32 {
    let env = DoctorEnv::default();
    let (report, rc) = doctor_collect(&env);
    if json_mode {
        print!("{}", doctor_format_json(&report));
    } else {
        print!("{}", doctor_format_text(&report, verbose));
    }
    let _ = std::io::stdout().flush();
    rc
}

fn run_command(args: &[&str], quiet: bool) -> i32 {
    let mut cmd = std::process::Command::new(args[0]);
    cmd.args(&args[1..]);
    if quiet {
        cmd.stderr(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::null());
    }
    match cmd.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(_) => -1,
    }
}

fn systemctl_unit_active(unit: &str) -> bool {
    run_command(&["systemctl", "--user", "is-active", "--quiet", unit], true) == 0
}

fn ctl_resolve_socket(buf: &mut [u8]) -> Result<(), i32> {
    let ret = ipc::ipc_resolve_socket_path(buf, None);
    if ret == 0 {
        Ok(())
    } else {
        Err(ret)
    }
}

fn ctl_connect() -> Result<(UnixStream, String), i32> {
    let mut path_buf = [0u8; ipc::IPC_PATH_MAX];
    ctl_resolve_socket(&mut path_buf)?;
    let end = path_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(path_buf.len());
    let path = String::from_utf8_lossy(&path_buf[..end]).into_owned();
    let stream = UnixStream::connect(&path).map_err(|e| -e.raw_os_error().unwrap_or(libc::EIO))?;
    Ok((stream, path))
}

fn cmd_status() -> i32 {
    println!("=== EverLive Background Engine Status ===");

    match ctl_connect() {
        Ok((_stream, path)) => {
            println!("Active Process:   EverLive engine (running at {})", path);
        }
        Err(_) => {
            println!("Active Process:   None (Engine is idle/standby)");
        }
    }

    print!("Service State:    ");
    if systemctl_unit_active("everlive.service")
        || systemctl_unit_active("opengc570d-userd.service")
    {
        println!("active");
    } else {
        println!("inactive");
    }

    println!();
    cmd_detect(false)
}

fn ctl_call(method: &str, params: Option<&str>) -> i32 {
    let (mut stream, _path) = match ctl_connect() {
        Ok(v) => v,
        Err(e) => {
            if e == -libc::ENAMETOOLONG {
                eprintln!("EverLive control socket path is too long");
            } else {
                eprintln!(
                    "Cannot connect to the EverLive engine at {}: {}\nIs the capture engine running?",
                    path_display(&path_buf_to_string()),
                    errno_str(e)
                );
            }
            return 1;
        }
    };

    let mut request_buf = [0u8; 2048];
    if ctl_build_request(method, params, &mut request_buf).is_err() {
        eprintln!("Request too long");
        return 1;
    }
    let req_end = request_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(request_buf.len());
    let request = &request_buf[..req_end];

    use std::io::{Read, Write};
    if let Err(e) = stream.write_all(request) {
        eprintln!("write: {}", e);
        return 1;
    }

    let mut response = Vec::with_capacity(8192);
    let mut byte = [0u8; 1];
    loop {
        if response.len() >= 8191 {
            eprintln!("Response too large");
            return 1;
        }
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                response.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                eprintln!("read: {}", e);
                return 1;
            }
        }
    }

    // Trim trailing newline/CR.
    while response.last() == Some(&b'\n') || response.last() == Some(&b'\r') {
        response.pop();
    }

    let response_str = String::from_utf8_lossy(&response).into_owned();
    println!("{}", response_str);
    if ctl_response_has_error(&response_str) {
        1
    } else {
        0
    }
}

fn path_buf_to_string() -> String {
    let mut path_buf = [0u8; ipc::IPC_PATH_MAX];
    let _ = ipc::ipc_resolve_socket_path(&mut path_buf, None);
    let end = path_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(path_buf.len());
    String::from_utf8_lossy(&path_buf[..end]).into_owned()
}

fn path_display(s: &str) -> &str {
    s
}

fn errno_str(err: i32) -> String {
    let e = -err;
    std::io::Error::from_raw_os_error(e).to_string()
}

fn parse_switch(value: Option<&str>) -> i32 {
    let v = match value {
        Some(v) => v,
        None => return -1,
    };
    let lower = v.to_ascii_lowercase();
    match lower.as_str() {
        "on" | "true" | "1" | "yes" | "enable" | "enabled" => 1,
        "off" | "false" | "0" | "no" | "disable" | "disabled" => 0,
        _ => -1,
    }
}

fn cmd_runtime(args: &[String]) -> i32 {
    if args.len() < 3 {
        eprintln!(
            "Usage: everlive-ctl runtime <topic> [value]\n\
             \x20 status                     Show the engine JSON status\n\
             \x20 led <RRGGBB|off>           Set the static LED colour\n\
             \x20 led-mode <static|wave|rainbow|off>\n\
             \x20 edid <default|1440p120|1080p240|bitstream|/path.edid>\n\
             \x20 hdr <auto|off|passthrough> Toggle HDR processing\n\
             \x20 hdr-ev <-2.0..2.0>         Set tonemap exposure in EV\n\
             \x20 hdr-passthrough <0|1>      Toggle BT.2020 HDR passthrough\n\
             \x20 hotplug                    Pulse HDMI HPD / replay EDID\n\
             \x20 toast <text>               Show an on-screen notification\n\
             \x20 volume <0..150>            Set desktop audio volume %\n\
             \x20 mute <0|1>                 Mute/unmute desktop audio\n\
             \x20 osd <0|1>                  Toggle the on-screen overlay\n\
             \x20 osd-mode <auto|compact|card>\n\
             \x20 mode <gaming|headless> [winid]"
        );
        return 1;
    }

    let topic = args[2].as_str();
    let value = args.get(3).map(|s| s.as_str());

    match topic {
        "status" => ctl_call("status.get", Some("{}")),
        "led" => {
            let v = match value {
                Some(v) => v,
                None => {
                    eprintln!("runtime led needs RRGGBB or off");
                    return 1;
                }
            };
            if v.eq_ignore_ascii_case("off") {
                return ctl_call("led.mode.set", Some("{\"mode\":\"off\"}"));
            }
            let rgb = match ctl_parse_hex_rgb(v) {
                Some(r) => r,
                None => {
                    eprintln!("runtime led needs RRGGBB or off");
                    return 1;
                }
            };
            let mut params = [0u8; 1536];
            if ctl_format_led(rgb, &mut params).is_err() {
                eprintln!("runtime led needs RRGGBB or off");
                return 1;
            }
            let end = params.iter().position(|&b| b == 0).unwrap_or(params.len());
            let params_str = String::from_utf8_lossy(&params[..end]).into_owned();
            ctl_call("led.set", Some(&params_str))
        }
        "led-mode" => {
            let v = match value {
                Some(v) => v,
                None => {
                    eprintln!("runtime led-mode needs static|wave|rainbow|off");
                    return 1;
                }
            };
            let mut escaped = [0u8; 512];
            ctl_json_escape(v, &mut escaped);
            let end = escaped
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(escaped.len());
            let esc_str = String::from_utf8_lossy(&escaped[..end]).into_owned();
            let params = format!("{{\"mode\":\"{}\"}}", esc_str);
            ctl_call("led.mode.set", Some(&params))
        }
        "edid" => {
            let v = match value {
                Some(v) => v,
                None => {
                    eprintln!("runtime edid needs a profile name or path");
                    return 1;
                }
            };
            let mut escaped = [0u8; 512];
            ctl_json_escape(v, &mut escaped);
            let end = escaped
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(escaped.len());
            let esc_str = String::from_utf8_lossy(&escaped[..end]).into_owned();
            let params = format!("{{\"profile\":\"{}\"}}", esc_str);
            ctl_call("edid.set", Some(&params))
        }
        "hdr" => {
            let mode = value.unwrap_or("auto");
            let mut escaped = [0u8; 512];
            ctl_json_escape(mode, &mut escaped);
            let end = escaped
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(escaped.len());
            let esc_str = String::from_utf8_lossy(&escaped[..end]).into_owned();
            let params = format!("{{\"mode\":\"{}\"}}", esc_str);
            ctl_call("hdr.set", Some(&params))
        }
        "hdr-ev" => {
            let v = match value {
                Some(v) => v,
                None => {
                    eprintln!("runtime hdr-ev needs an EV value");
                    return 1;
                }
            };
            let ev = match ctl_parse_double(v) {
                Some(e) => e,
                None => {
                    eprintln!("runtime hdr-ev needs a numeric EV value");
                    return 1;
                }
            };
            let mut params = [0u8; 1536];
            if ctl_format_exposure(ev, &mut params).is_err() {
                eprintln!("runtime hdr-ev needs a numeric EV value");
                return 1;
            }
            let end = params.iter().position(|&b| b == 0).unwrap_or(params.len());
            let params_str = String::from_utf8_lossy(&params[..end]).into_owned();
            ctl_call("hdr.exposure", Some(&params_str))
        }
        "hdr-passthrough" => {
            let on = parse_switch(value);
            if on < 0 {
                eprintln!("runtime hdr-passthrough needs 0 or 1");
                return 1;
            }
            let params = format!("{{\"enabled\":{}}}", if on == 1 { "true" } else { "false" });
            ctl_call("hdr.passthrough", Some(&params))
        }
        "hotplug" => ctl_call("hotplug", Some("{\"pulse\":true}")),
        "toast" => {
            let v = match value {
                Some(v) => v,
                None => {
                    eprintln!("runtime toast needs text");
                    return 1;
                }
            };
            let mut escaped = [0u8; 512];
            ctl_json_escape(v, &mut escaped);
            let end = escaped
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(escaped.len());
            let esc_str = String::from_utf8_lossy(&escaped[..end]).into_owned();
            let params = format!("{{\"message\":\"{}\"}}", esc_str);
            ctl_call("toast.show", Some(&params))
        }
        "volume" => {
            let v = match value {
                Some(v) => v,
                None => {
                    eprintln!("runtime volume needs 0..150");
                    return 1;
                }
            };
            let percent = match ctl_parse_double(v) {
                Some(p) => p,
                None => {
                    eprintln!("runtime volume needs a number in 0..150");
                    return 1;
                }
            };
            let mut params = [0u8; 1536];
            if ctl_format_volume(percent, &mut params).is_err() {
                eprintln!("runtime volume needs a number in 0..150");
                return 1;
            }
            let end = params.iter().position(|&b| b == 0).unwrap_or(params.len());
            let params_str = String::from_utf8_lossy(&params[..end]).into_owned();
            ctl_call("audio.volume.set", Some(&params_str))
        }
        "mute" => {
            let on = parse_switch(value);
            if on < 0 {
                eprintln!("runtime mute needs 0 or 1");
                return 1;
            }
            let params = format!("{{\"muted\":{}}}", if on == 1 { "true" } else { "false" });
            ctl_call("audio.mute.set", Some(&params))
        }
        "osd" => {
            let on = parse_switch(value);
            if on < 0 {
                eprintln!("runtime osd needs 0 or 1");
                return 1;
            }
            let params = format!("{{\"enabled\":{}}}", if on == 1 { "true" } else { "false" });
            ctl_call("osd.set", Some(&params))
        }
        "osd-mode" => {
            let mode = match value {
                Some(m)
                    if m.eq_ignore_ascii_case("auto")
                        || m.eq_ignore_ascii_case("compact")
                        || m.eq_ignore_ascii_case("card")
                        || m.eq_ignore_ascii_case("full") =>
                {
                    m
                }
                _ => {
                    eprintln!("runtime osd-mode needs auto, compact or card");
                    return 1;
                }
            };
            let params = format!("{{\"mode\":\"{}\"}}", mode);
            ctl_call("osd.mode.set", Some(&params))
        }
        "mode" => {
            let mode = match value {
                Some(m)
                    if m.eq_ignore_ascii_case("gaming")
                        || m.eq_ignore_ascii_case("window")
                        || m.eq_ignore_ascii_case("headless")
                        || m.eq_ignore_ascii_case("studio") =>
                {
                    m
                }
                _ => {
                    eprintln!("runtime mode needs gaming or headless");
                    return 1;
                }
            };
            let winid: u64 = match args.get(4) {
                Some(w) => match w.parse() {
                    Ok(v) => v,
                    Err(_) => {
                        eprintln!("runtime mode winid must be a number");
                        return 1;
                    }
                },
                None => 0,
            };
            let params = format!("{{\"mode\":\"{}\",\"parent_winid\":{}}}", mode, winid);
            ctl_call("mode.set", Some(&params))
        }
        _ => {
            eprintln!("Unknown runtime topic: {}", topic);
            1
        }
    }
}

fn cmd_service(args: &[String]) -> i32 {
    let action = if args.len() < 3 {
        "status"
    } else {
        args[2].as_str()
    };

    match action {
        "status" => run_command(
            &[
                "systemctl",
                "--user",
                "status",
                "everlive.service",
                "opengc570d-userd.service",
            ],
            false,
        ),
        "start" => {
            if run_command(&["systemctl", "--user", "start", "everlive.service"], true) == 0 {
                0
            } else {
                run_command(
                    &["systemctl", "--user", "start", "opengc570d-userd.service"],
                    false,
                )
            }
        }
        "stop" => run_command(
            &[
                "systemctl",
                "--user",
                "stop",
                "everlive.service",
                "opengc570d-userd.service",
            ],
            true,
        ),
        "enable" => {
            if run_command(
                &["systemctl", "--user", "enable", "--now", "everlive.service"],
                true,
            ) == 0
            {
                0
            } else {
                run_command(
                    &[
                        "systemctl",
                        "--user",
                        "enable",
                        "--now",
                        "opengc570d-userd.service",
                    ],
                    false,
                )
            }
        }
        "disable" => run_command(
            &[
                "systemctl",
                "--user",
                "disable",
                "--now",
                "everlive.service",
                "opengc570d-userd.service",
            ],
            true,
        ),
        _ => {
            eprintln!("Unknown service action: {}", action);
            1
        }
    }
}

fn cmd_init() -> i32 {
    println!("[*] Initializing EverLive capture hardware in background...");

    if let Ok((_stream, _)) = ctl_connect() {
        println!("[+] Capture engine is already running and hardware is initialized.");
        return 0;
    }

    let everlive_enabled = run_command(
        &[
            "systemctl",
            "--user",
            "is-enabled",
            "--quiet",
            "everlive.service",
        ],
        true,
    );
    let gc570d_enabled = run_command(
        &[
            "systemctl",
            "--user",
            "is-enabled",
            "--quiet",
            "opengc570d-userd.service",
        ],
        true,
    );

    if everlive_enabled == 0 || gc570d_enabled == 0 {
        println!("[*] Starting via systemd user service...");
        let start1 = run_command(&["systemctl", "--user", "start", "everlive.service"], true);
        let start2 = run_command(
            &["systemctl", "--user", "start", "opengc570d-userd.service"],
            false,
        );
        if start1 == 0 || start2 == 0 {
            println!("[+] EverLive background service started.");
            return 0;
        }
        eprintln!("Failed to start the EverLive systemd user service.");
        return 1;
    }

    eprintln!("Could not locate everlive-service; install it or run from the source tree.");
    1
}

fn print_usage(prog: &str) {
    println!(
        "Usage: {} <command> [arguments]\n\
         \n\
         Hardware & Diagnostics:\n\
         \x20 detect [--json]         List all installed capture cards and capabilities\n\
         \x20 doctor [--json] [--verbose]\n\
         \x20                         Check IOMMU, VFIO, permissions, PipeWire & binaries\n\
         \x20 list-models             Display all supported card models in EverLive registry\n\
         \x20 status                  Display capture daemon status and active hardware\n\
         \n\
         Runtime control (JSON-RPC to the running engine):\n\
         \x20 runtime status          Engine status (signal, audio, V4L2, HDR...)\n\
         \x20 runtime led <RRGGBB|off>\n\
         \x20 runtime led-mode <static|wave|rainbow|off>\n\
         \x20 runtime edid <profile|/path.edid>\n\
         \x20 runtime hdr <auto|off|passthrough>\n\
         \x20 runtime hdr-ev <-2.0..2.0>\n\
         \x20 runtime hdr-passthrough <0|1>\n\
         \x20 runtime hotplug         Pulse HDMI HPD and replay the EDID\n\
         \x20 runtime toast <text>\n\
         \x20 runtime volume <0..150>\n\
         \x20 runtime mute <0|1>\n\
         \x20 runtime osd <0|1>\n\
         \x20 runtime osd-mode <auto|compact|card>\n\
         \x20 runtime mode <gaming|headless> [winid]\n\
         \n\
         Service & Bringup:\n\
         \x20 init                    Initialize capture card in background (passthrough/audio)\n\
         \x20 service status          Show systemd user service status\n\
         \x20 service start           Start the background capture service\n\
         \x20 service stop            Stop the background capture service\n\
         \x20 service enable          Enable background capture service at user login\n\
         \x20 service disable         Disable background capture autostart\n\
         \x20 setup-system            Install card-specific udev/VFIO rules & setcap (via pkexec)\n\
         \x20 help                    Show this help message\n",
        prog
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let prog = args.first().map(|s| s.as_str()).unwrap_or("everlive-ctl");

    if args.len() < 2 {
        exit(cmd_detect(false));
    }

    let cmd = args[1].as_str();
    let rc = match cmd {
        "detect" | "-d" => {
            let mut json_mode = false;
            for arg in args.iter().skip(2) {
                if arg == "--json" {
                    json_mode = true;
                } else {
                    eprintln!("Unknown detect option: {}", arg);
                    exit(1);
                }
            }
            cmd_detect(json_mode)
        }
        "doctor" => {
            let mut json_mode = false;
            let mut verbose = false;
            for arg in args.iter().skip(2) {
                match arg.as_str() {
                    "--json" => json_mode = true,
                    "--verbose" | "-v" => verbose = true,
                    _ => {
                        eprintln!("Unknown doctor option: {}", arg);
                        exit(1);
                    }
                }
            }
            cmd_doctor(json_mode, verbose)
        }
        "status" | "-s" => cmd_status(),
        "init" | "-i" => cmd_init(),
        "service" => cmd_service(&args),
        "setup-system" => setup::cmd_setup_system(&args[2..]),
        "list-models" => cmd_list_models(),
        "runtime" | "ctl" => cmd_runtime(&args),
        "help" | "-h" | "--help" => {
            print_usage(prog);
            0
        }
        _ => {
            eprintln!("Unknown command: {}\n", cmd);
            print_usage(prog);
            1
        }
    };
    exit(rc);
}
