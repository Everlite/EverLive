// SPDX-License-Identifier: GPL-2.0-only
//! Privileged one-click system setup (`everlive-ctl setup-system`), designed to
//! run under `pkexec` from `everlive-hub`.
//!
//! Installs ONLY the udev rules, kernel module configs, and persistent
//! `setcap`-capable binaries applicable to the detected capture card.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use everlive_core::card::find_card_by_slug;

const RULES_GC553: &str = include_str!("../../../../packaging/70-everlive-gc553.rules");
const RULES_VFIO: &str = include_str!("../../../../packaging/70-everlive-vfio.rules");
const RULES_PCI: &str = include_str!("../../../../packaging/70-everlive.rules");
const MODULES_LOAD_VFIO: &str =
    include_str!("../../../../packaging/everlive-vfio.modules-load.conf");
const MODPROBE_BLACKLIST: &str =
    include_str!("../../../../packaging/blacklist-everlive-legacy.conf");
const LIMITS_MEMLOCK: &str =
    include_str!("../../../../packaging/99-everlive-memlock-fallback.conf");
const PIPEWIRE_CAPTURE: &str = include_str!("../../../../packaging/50-everlive-capture.conf");

const PERSISTENT_LIB_DIR: &str = "/usr/local/lib/everlive";
const SYSTEM_LIB_DIR: &str = "/usr/local/lib";
const FRAMEGEN_LIBS: [&str; 2] = ["libeverlive-fg-native.so", "libeverlive-vk-pacer.so"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupOptions {
    pub card: Option<String>,
    pub pci: Option<String>,
    pub source_dir: Option<PathBuf>,
    pub uninstall: bool,
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupAction {
    WriteFile {
        path: PathBuf,
        content: &'static str,
        mode: u32,
    },
    CopyBinary {
        src: PathBuf,
        dst: PathBuf,
        mode: u32,
    },
    Symlink {
        target: String,
        link_path: PathBuf,
    },
    RemovePath {
        path: PathBuf,
    },
    RunCmd {
        program: String,
        args: Vec<String>,
    },
    BindPciSysfs {
        bdf: String,
    },
    Message {
        text: String,
    },
}

pub fn is_valid_card_slug(slug: &str) -> bool {
    slug == "uvc" || find_card_by_slug(slug).is_some()
}

/// Strictly match `DDDD:BB:DD.F` where `F` is `0..=7`.
pub fn is_valid_pci_bdf(bdf: &str) -> bool {
    let b = bdf.as_bytes();
    if b.len() != 12 {
        return false;
    }
    b[0..4].iter().all(u8::is_ascii_hexdigit)
        && b[4] == b':'
        && b[5..7].iter().all(u8::is_ascii_hexdigit)
        && b[7] == b':'
        && b[8..10].iter().all(u8::is_ascii_hexdigit)
        && b[10] == b'.'
        && (b'0'..=b'7').contains(&b[11])
}

/// Reject empty strings, `..` traversal, and non-directories; return canonical path.
pub fn validate_source_dir(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("--source-dir cannot be empty".to_string());
    }
    let p = Path::new(raw);
    for comp in p.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("--source-dir must not contain '..'".to_string());
        }
    }
    let canon =
        fs::canonicalize(p).map_err(|e| format!("invalid --source-dir '{}': {}", raw, e))?;
    if !canon.is_dir() {
        return Err(format!("--source-dir '{}' is not a directory", raw));
    }
    Ok(canon)
}

pub fn parse_setup_args(args: &[String]) -> Result<SetupOptions, String> {
    let mut opts = SetupOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--card" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --card")?;
                if !is_valid_card_slug(v) {
                    return Err(format!("unknown card slug: {v}"));
                }
                opts.card = Some(v.clone());
            }
            "--pci" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --pci")?;
                if !is_valid_pci_bdf(v) {
                    return Err(format!("invalid PCI BDF: {v}"));
                }
                opts.pci = Some(v.clone());
            }
            "--source-dir" => {
                i += 1;
                let v = args.get(i).ok_or("missing value for --source-dir")?;
                opts.source_dir = Some(validate_source_dir(v)?);
            }
            "--uninstall" => opts.uninstall = true,
            "--dry-run" => opts.dry_run = true,
            other => return Err(format!("unknown setup-system option: {other}")),
        }
        i += 1;
    }
    if !opts.uninstall && opts.card.is_none() {
        return Err("--card <slug> is required (or pass --uninstall)".to_string());
    }
    Ok(opts)
}

fn engine_and_shim_for_card(slug: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match slug {
        "gc573" => Some((
            "gc573_user_streamer",
            "libgc573_v4l2.so",
            "libgc573-v4l2.so",
        )),
        "gc570d" => Some(("opengc570d-userd", "libgc570d_v4l2.so", "libgc570d-v4l2.so")),
        "hwsuhd" => Some((
            "hws_user_streamer",
            "libhwsuhd_v4l2.so",
            "libhwsuhd-v4l2.so",
        )),
        _ => None,
    }
}

fn default_source_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("/usr/local/bin"))
}

fn find_shared_lib(src_dir: &Path, filename: &str) -> Option<PathBuf> {
    let mut candidates = vec![
        src_dir.join(filename),
        src_dir.join("lib").join(filename),
        src_dir.join("usr").join("lib").join(filename),
    ];
    if let Some(parent) = src_dir.parent() {
        candidates.push(parent.join("lib").join(filename));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn build_plan(opts: &SetupOptions) -> Result<Vec<SetupAction>, String> {
    let mut actions = Vec::new();

    if opts.uninstall {
        for p in [
            "/etc/udev/rules.d/70-everlive-gc553.rules",
            "/etc/udev/rules.d/70-everlive-vfio.rules",
            "/etc/udev/rules.d/70-everlive.rules",
            "/etc/modules-load.d/everlive-vfio.conf",
            "/etc/modprobe.d/blacklist-everlive-legacy.conf",
            "/etc/security/limits.d/99-everlive-memlock-fallback.conf",
            "/etc/pipewire/pipewire.conf.d/50-everlive-capture.conf",
            "/usr/local/lib/libeverlive-fg-native.so",
            "/usr/local/lib/libeverlive-vk-pacer.so",
            PERSISTENT_LIB_DIR,
        ] {
            actions.push(SetupAction::RemovePath {
                path: PathBuf::from(p),
            });
        }
        actions.push(SetupAction::RunCmd {
            program: "ldconfig".into(),
            args: vec![],
        });
        actions.push(SetupAction::RunCmd {
            program: "udevadm".into(),
            args: vec!["control".into(), "--reload-rules".into()],
        });
        actions.push(SetupAction::RunCmd {
            program: "udevadm".into(),
            args: vec![
                "trigger".into(),
                "--subsystem-match=vfio".into(),
                "--subsystem-match=pci".into(),
                "--subsystem-match=usb".into(),
            ],
        });
        return Ok(actions);
    }

    let card = opts.card.as_deref().ok_or("--card <slug> is required")?;
    if !is_valid_card_slug(card) {
        return Err(format!("unknown card slug: {card}"));
    }

    if card == "uvc" {
        actions.push(SetupAction::Message {
            text: "No system driver setup required for generic UVC cards".to_string(),
        });
        return Ok(actions);
    }

    if card == "gc553g2" {
        actions.push(SetupAction::WriteFile {
            path: PathBuf::from("/etc/udev/rules.d/70-everlive-gc553.rules"),
            content: RULES_GC553,
            mode: 0o644,
        });
        let src_dir = opts.source_dir.clone().unwrap_or_else(default_source_dir);
        let sys_lib_dir = PathBuf::from(SYSTEM_LIB_DIR);
        let mut installed_fg_lib = false;
        for lib in FRAMEGEN_LIBS {
            if let Some(src) = find_shared_lib(&src_dir, lib) {
                actions.push(SetupAction::CopyBinary {
                    src,
                    dst: sys_lib_dir.join(lib),
                    mode: 0o644,
                });
                installed_fg_lib = true;
            }
        }
        if installed_fg_lib {
            actions.push(SetupAction::RunCmd {
                program: "ldconfig".into(),
                args: vec![],
            });
        }
        actions.push(SetupAction::RunCmd {
            program: "udevadm".into(),
            args: vec!["control".into(), "--reload-rules".into()],
        });
        actions.push(SetupAction::RunCmd {
            program: "udevadm".into(),
            args: vec![
                "trigger".into(),
                "--subsystem-match=usb".into(),
                "--subsystem-match=hidraw".into(),
            ],
        });
        return Ok(actions);
    }

    let Some((engine_bin, shim_so, shim_link)) = engine_and_shim_for_card(card) else {
        return Err(format!("unsupported PCIe card slug: {card}"));
    };

    actions.push(SetupAction::WriteFile {
        path: PathBuf::from("/etc/udev/rules.d/70-everlive-vfio.rules"),
        content: RULES_VFIO,
        mode: 0o644,
    });
    actions.push(SetupAction::WriteFile {
        path: PathBuf::from("/etc/udev/rules.d/70-everlive.rules"),
        content: RULES_PCI,
        mode: 0o644,
    });
    actions.push(SetupAction::WriteFile {
        path: PathBuf::from("/etc/modules-load.d/everlive-vfio.conf"),
        content: MODULES_LOAD_VFIO,
        mode: 0o644,
    });
    actions.push(SetupAction::WriteFile {
        path: PathBuf::from("/etc/modprobe.d/blacklist-everlive-legacy.conf"),
        content: MODPROBE_BLACKLIST,
        mode: 0o644,
    });
    actions.push(SetupAction::WriteFile {
        path: PathBuf::from("/etc/security/limits.d/99-everlive-memlock-fallback.conf"),
        content: LIMITS_MEMLOCK,
        mode: 0o644,
    });
    actions.push(SetupAction::WriteFile {
        path: PathBuf::from("/etc/pipewire/pipewire.conf.d/50-everlive-capture.conf"),
        content: PIPEWIRE_CAPTURE,
        mode: 0o644,
    });

    let src_dir = opts.source_dir.clone().unwrap_or_else(default_source_dir);
    let dst_dir = PathBuf::from(PERSISTENT_LIB_DIR);

    for bin in [engine_bin, "everlive-ctl", "everlive-service"] {
        let src = src_dir.join(bin);
        if opts.dry_run || src.is_file() {
            actions.push(SetupAction::CopyBinary {
                src,
                dst: dst_dir.join(bin),
                mode: 0o755,
            });
        }
    }

    let shim_src = src_dir.join(shim_so);
    if opts.dry_run || shim_src.is_file() {
        actions.push(SetupAction::CopyBinary {
            src: shim_src,
            dst: dst_dir.join(shim_so),
            mode: 0o755,
        });
        actions.push(SetupAction::Symlink {
            target: shim_so.to_string(),
            link_path: dst_dir.join(shim_link),
        });
    }

    let sys_lib_dir = PathBuf::from(SYSTEM_LIB_DIR);
    let mut installed_fg_lib = false;
    for lib in FRAMEGEN_LIBS {
        if let Some(src) = find_shared_lib(&src_dir, lib) {
            actions.push(SetupAction::CopyBinary {
                src,
                dst: sys_lib_dir.join(lib),
                mode: 0o644,
            });
            installed_fg_lib = true;
        } else if opts.dry_run {
            actions.push(SetupAction::CopyBinary {
                src: src_dir.join(lib),
                dst: sys_lib_dir.join(lib),
                mode: 0o644,
            });
            installed_fg_lib = true;
        }
    }
    if installed_fg_lib {
        actions.push(SetupAction::RunCmd {
            program: "ldconfig".into(),
            args: vec![],
        });
    }

    actions.push(SetupAction::RunCmd {
        program: "setcap".into(),
        args: vec![
            "cap_ipc_lock=+ep".into(),
            dst_dir.join(engine_bin).to_string_lossy().into_owned(),
        ],
    });
    actions.push(SetupAction::RunCmd {
        program: "udevadm".into(),
        args: vec!["control".into(), "--reload-rules".into()],
    });
    actions.push(SetupAction::RunCmd {
        program: "udevadm".into(),
        args: vec![
            "trigger".into(),
            "--subsystem-match=vfio".into(),
            "--subsystem-match=pci".into(),
        ],
    });

    if let Some(ref bdf) = opts.pci {
        actions.push(SetupAction::RunCmd {
            program: "modprobe".into(),
            args: vec!["vfio-pci".into()],
        });
        actions.push(SetupAction::BindPciSysfs { bdf: bdf.clone() });
    }

    Ok(actions)
}

fn bind_pci_to_vfio(bdf: &str) -> Result<(), String> {
    if !is_valid_pci_bdf(bdf) {
        return Err(format!("invalid PCI BDF: {bdf}"));
    }
    let dev_dir = Path::new("/sys/bus/pci/devices").join(bdf);
    if !dev_dir.is_dir() {
        return Err(format!("PCI device {} not found in sysfs", bdf));
    }
    let driver_link = dev_dir.join("driver");
    if let Ok(target) = fs::read_link(&driver_link) {
        if target.file_name().and_then(|n| n.to_str()) == Some("vfio-pci") {
            return Ok(());
        }
        let unbind = driver_link.join("unbind");
        fs::write(&unbind, bdf.as_bytes()).map_err(|e| format!("unbind {} failed: {}", bdf, e))?;
    }
    let override_path = dev_dir.join("driver_override");
    fs::write(&override_path, b"vfio-pci\n")
        .map_err(|e| format!("write driver_override for {} failed: {}", bdf, e))?;
    let bind_path = Path::new("/sys/bus/pci/drivers/vfio-pci/bind");
    fs::write(bind_path, bdf.as_bytes())
        .map_err(|e| format!("bind {} to vfio-pci failed: {}", bdf, e))?;
    Ok(())
}

fn execute_plan(actions: &[SetupAction]) -> Result<(), String> {
    for action in actions {
        match action {
            SetupAction::WriteFile {
                path,
                content,
                mode,
            } => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("mkdir {}: {}", parent.display(), e))?;
                }
                fs::write(path, content).map_err(|e| format!("write {}: {}", path.display(), e))?;
                fs::set_permissions(path, fs::Permissions::from_mode(*mode))
                    .map_err(|e| format!("chmod {}: {}", path.display(), e))?;
            }
            SetupAction::CopyBinary { src, dst, mode } => {
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("mkdir {}: {}", parent.display(), e))?;
                    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o755));
                }
                fs::copy(src, dst)
                    .map_err(|e| format!("copy {} -> {}: {}", src.display(), dst.display(), e))?;
                fs::set_permissions(dst, fs::Permissions::from_mode(*mode))
                    .map_err(|e| format!("chmod {}: {}", dst.display(), e))?;
            }
            SetupAction::Symlink { target, link_path } => {
                let _ = fs::remove_file(link_path);
                std::os::unix::fs::symlink(target, link_path)
                    .map_err(|e| format!("symlink {} -> {}: {}", link_path.display(), target, e))?;
            }
            SetupAction::RemovePath { path } => {
                if path.is_dir() {
                    fs::remove_dir_all(path)
                        .map_err(|e| format!("remove dir {}: {}", path.display(), e))?;
                } else if path.exists() || path.symlink_metadata().is_ok() {
                    fs::remove_file(path)
                        .map_err(|e| format!("remove {}: {}", path.display(), e))?;
                }
            }
            SetupAction::RunCmd { program, args } => {
                let out = Command::new(program)
                    .args(args)
                    .stdin(Stdio::null())
                    .output()
                    .map_err(|e| format!("run {} {}: {}", program, args.join(" "), e))?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    // udevadm trigger / modprobe can warn in containers; surface setcap errors.
                    if program == "setcap" {
                        return Err(format!("setcap failed: {stderr}"));
                    }
                    if !stderr.is_empty() {
                        eprintln!("[setup-system] {} warning: {}", program, stderr);
                    }
                }
            }
            SetupAction::BindPciSysfs { bdf } => {
                bind_pci_to_vfio(bdf)?;
            }
            SetupAction::Message { text } => {
                println!("{text}");
            }
        }
    }
    Ok(())
}

pub fn cmd_setup_system(args: &[String]) -> i32 {
    let opts = match parse_setup_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("setup-system error: {e}");
            return 2;
        }
    };
    let actions = match build_plan(&opts) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("setup-system error: {e}");
            return 1;
        }
    };
    if opts.dry_run {
        for a in &actions {
            match a {
                SetupAction::WriteFile { path, mode, .. } => {
                    println!("[dry-run] write {:o} {}", mode, path.display());
                }
                SetupAction::CopyBinary { src, dst, mode } => {
                    println!(
                        "[dry-run] copy {:o} {} -> {}",
                        mode,
                        src.display(),
                        dst.display()
                    );
                }
                SetupAction::Symlink { target, link_path } => {
                    println!("[dry-run] symlink {} -> {}", link_path.display(), target);
                }
                SetupAction::RemovePath { path } => {
                    println!("[dry-run] remove {}", path.display());
                }
                SetupAction::RunCmd { program, args } => {
                    println!("[dry-run] run {} {}", program, args.join(" "));
                }
                SetupAction::BindPciSysfs { bdf } => {
                    println!("[dry-run] bind PCI {} to vfio-pci via sysfs", bdf);
                }
                SetupAction::Message { text } => {
                    println!("{text}");
                }
            }
        }
        return 0;
    }

    if let Err(e) = execute_plan(&actions) {
        eprintln!("setup-system failed: {e}");
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_card_slugs_pci_bdfs_and_source_dir() {
        for ok in ["gc573", "gc570d", "hwsuhd", "gc553g2", "uvc"] {
            assert!(is_valid_card_slug(ok), "expected valid slug {ok}");
        }
        assert!(!is_valid_card_slug("unknown"));
        assert!(!is_valid_card_slug("gc573;rm"));

        assert!(is_valid_pci_bdf("0000:01:00.0"));
        assert!(is_valid_pci_bdf("0000:0a:00.7"));
        assert!(!is_valid_pci_bdf("0000:01:00.8"));
        assert!(!is_valid_pci_bdf("01:00.0"));
        assert!(!is_valid_pci_bdf("0000:01:00.0;id"));

        assert!(validate_source_dir("").is_err());
        assert!(validate_source_dir("/tmp/../etc").is_err());
        assert!(validate_source_dir("/nonexistent_everlive_dir_xyz").is_err());
        let tmp = std::env::temp_dir();
        assert!(validate_source_dir(tmp.to_str().unwrap()).is_ok());

        assert!(parse_setup_args(&[]).is_err());
        assert!(parse_setup_args(&["--card".into(), "bogus".into()]).is_err());
        assert!(parse_setup_args(&[
            "--card".into(),
            "gc573".into(),
            "--pci".into(),
            "bad".into()
        ])
        .is_err());
    }

    #[test]
    fn dry_run_plans_cover_all_card_classes_and_uninstall() {
        let uvc_plan = build_plan(&SetupOptions {
            card: Some("uvc".into()),
            dry_run: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(uvc_plan.len(), 1);
        assert!(matches!(uvc_plan[0], SetupAction::Message { .. }));

        let usb_plan = build_plan(&SetupOptions {
            card: Some("gc553g2".into()),
            dry_run: true,
            ..Default::default()
        })
        .unwrap();
        assert!(usb_plan.iter().any(|a| matches!(
            a,
            SetupAction::WriteFile { path, .. } if path.ends_with("70-everlive-gc553.rules")
        )));
        assert!(!usb_plan.iter().any(|a| matches!(
            a,
            SetupAction::WriteFile { path, .. } if path.ends_with("70-everlive-vfio.rules")
        )));

        for (slug, bin) in [
            ("gc573", "gc573_user_streamer"),
            ("gc570d", "opengc570d-userd"),
            ("hwsuhd", "hws_user_streamer"),
        ] {
            let pcie_plan = build_plan(&SetupOptions {
                card: Some(slug.into()),
                pci: Some("0000:01:00.0".into()),
                source_dir: Some(PathBuf::from("/tmp")),
                dry_run: true,
                ..Default::default()
            })
            .unwrap();
            assert!(pcie_plan.iter().any(|a| matches!(
                a,
                SetupAction::WriteFile { path, .. } if path.ends_with("70-everlive-vfio.rules")
            )));
            assert!(pcie_plan.iter().any(|a| matches!(
                a,
                SetupAction::CopyBinary { dst, .. } if dst.ends_with(bin)
            )));
            assert!(pcie_plan.iter().any(|a| matches!(
                a,
                SetupAction::RunCmd { program, args } if program == "setcap" && args[0] == "cap_ipc_lock=+ep"
            )));
            assert!(pcie_plan.iter().any(|a| matches!(
                a,
                SetupAction::BindPciSysfs { bdf } if bdf == "0000:01:00.0"
            )));
        }

        let uninst = build_plan(&SetupOptions {
            uninstall: true,
            dry_run: true,
            ..Default::default()
        })
        .unwrap();
        assert!(uninst.iter().any(|a| matches!(
            a,
            SetupAction::RemovePath { path } if path == Path::new(PERSISTENT_LIB_DIR)
        )));
        assert!(uninst.iter().any(|a| matches!(
            a,
            SetupAction::RemovePath { path }
                if path == Path::new("/usr/local/lib/libeverlive-fg-native.so")
        )));
        assert!(uninst.iter().any(|a| matches!(
            a,
            SetupAction::RemovePath { path }
                if path == Path::new("/usr/local/lib/libeverlive-vk-pacer.so")
        )));
        assert!(uninst.iter().any(|a| matches!(
            a,
            SetupAction::RunCmd { program, .. } if program == "ldconfig"
        )));
    }

    #[test]
    fn framegen_and_pacer_libs_found_across_source_layouts() {
        let base = std::env::temp_dir().join(format!("everlive-setup-fg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sub = base.join("usr").join("lib");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("libeverlive-fg-native.so"), b"elf").unwrap();
        fs::write(sub.join("libeverlive-vk-pacer.so"), b"elf").unwrap();

        let plan = build_plan(&SetupOptions {
            card: Some("gc570d".into()),
            source_dir: Some(base.clone()),
            dry_run: false,
            ..Default::default()
        })
        .unwrap();
        assert!(plan.iter().any(|a| matches!(
            a,
            SetupAction::CopyBinary { dst, mode, .. }
                if dst == Path::new("/usr/local/lib/libeverlive-fg-native.so") && *mode == 0o644
        )));
        assert!(plan.iter().any(|a| matches!(
            a,
            SetupAction::CopyBinary { dst, mode, .. }
                if dst == Path::new("/usr/local/lib/libeverlive-vk-pacer.so") && *mode == 0o644
        )));
        assert!(plan.iter().any(|a| matches!(
            a,
            SetupAction::RunCmd { program, .. } if program == "ldconfig"
        )));
        let _ = fs::remove_dir_all(&base);
    }
}
