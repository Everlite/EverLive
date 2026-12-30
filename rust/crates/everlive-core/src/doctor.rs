// SPDX-License-Identifier: GPL-2.0-only
//! Host prerequisite & health checks for `everlive-ctl doctor`.
//!
//! Port of `everlive_doctor.c`. All filesystem paths are configurable via
//! `DoctorEnv` so tests can run against a mocked sysfs/dev/shm tree.

use std::fmt::Write as _;
use std::path::Path;

pub const DOCTOR_MAX_CHECKS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass = 0,
    Info = 1,
    Warn = 2,
    Fail = 3,
}

impl CheckStatus {
    fn tag(self) -> &'static str {
        match self {
            CheckStatus::Pass => "PASS",
            CheckStatus::Info => "INFO",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        }
    }

    fn json_tag(self) -> &'static str {
        match self {
            CheckStatus::Pass => "pass",
            CheckStatus::Info => "info",
            CheckStatus::Warn => "warn",
            CheckStatus::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DoctorCheck {
    pub id: String,
    pub status: CheckStatus,
    pub detail: String,
    pub fix: String,
}

#[derive(Debug, Default)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
    pub fails: usize,
    pub warns: usize,
}

impl DoctorReport {
    fn add(&mut self, id: &str, status: CheckStatus, detail: String, fix: String) {
        if self.checks.len() >= DOCTOR_MAX_CHECKS {
            return;
        }
        match status {
            CheckStatus::Fail => self.fails += 1,
            CheckStatus::Warn => self.warns += 1,
            _ => {}
        }
        self.checks.push(DoctorCheck {
            id: id.to_string(),
            status,
            detail,
            fix,
        });
    }
}

#[derive(Debug, Clone)]
pub struct DoctorEnv {
    pub sys_root: String,
    pub dev_root: String,
    pub shm_root: String,
    pub path_env: String,
    pub app_libdir: String,
    pub libexec_dir: String,
    pub runtime_dir: Option<String>,
    pub euid: u32,
    pub use_mock_uid: bool,
    pub mock_in_video_group: i32, // -1 = check real groups
    pub mock_memlock_bytes: i64,  // -1 = check real RLIMIT_MEMLOCK
}

impl Default for DoctorEnv {
    fn default() -> Self {
        DoctorEnv {
            sys_root: "/sys".to_string(),
            dev_root: "/dev".to_string(),
            shm_root: "/dev/shm".to_string(),
            path_env: std::env::var("PATH").unwrap_or_default(),
            app_libdir: "/usr/local/lib/everlive".to_string(),
            libexec_dir: "/usr/local/libexec".to_string(),
            runtime_dir: None,
            euid: unsafe { libc::geteuid() },
            use_mock_uid: false,
            mock_in_video_group: -1,
            mock_memlock_bytes: -1,
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn read_line_trimmed(path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    let line = content.lines().next()?;
    Some(line.trim_end().to_string())
}

fn path_exists_dir(path: &Path) -> bool {
    path.is_dir()
}

fn dir_has_entries(path: &Path) -> Option<usize> {
    let entries = std::fs::read_dir(path).ok()?;
    let count = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let n = name.to_str().unwrap_or("");
            n != "." && n != ".."
        })
        .count();
    Some(count)
}

fn find_exe_in_path(path_env: &str, name: &str) -> Option<String> {
    if path_env.is_empty() || name.is_empty() {
        return None;
    }
    for dir in path_env.split(':') {
        if dir.is_empty() {
            continue;
        }
        let candidate = format!("{}/{}", dir, name);
        if Path::new(&candidate).exists() {
            // Check X_OK.
            if let Ok(c) = std::ffi::CString::new(candidate.as_bytes()) {
                // SAFETY: c is a valid NUL-terminated string.
                if unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0 {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn user_in_video_group(env: &DoctorEnv, uid: u32) -> bool {
    if env.mock_in_video_group >= 0 {
        return env.mock_in_video_group != 0;
    }
    if uid == 0 {
        return true;
    }
    // Look up the "video" group.
    let group_cstr = match std::ffi::CString::new("video") {
        Ok(c) => c,
        Err(_) => return false,
    };
    // SAFETY: group_cstr is valid; getgrnam returns a pointer to static storage.
    let grp = unsafe { libc::getgrnam(group_cstr.as_ptr()) };
    if grp.is_null() {
        return false;
    }
    // SAFETY: grp is non-null and points to a valid group struct.
    let gr_gid = unsafe { (*grp).gr_gid };
    // SAFETY: getegid() is always safe.
    if unsafe { libc::getegid() } == gr_gid {
        return true;
    }
    // SAFETY: getgroups with null list returns the count.
    let ngroups = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    if ngroups <= 0 {
        return false;
    }
    let mut groups = vec![0 as libc::gid_t; ngroups as usize];
    // SAFETY: groups buffer is valid for ngroups elements.
    if unsafe { libc::getgroups(ngroups, groups.as_mut_ptr()) } >= 0 {
        groups.contains(&gr_gid)
    } else {
        false
    }
}

fn binary_has_caps(path: &str) -> bool {
    let c_path = match std::ffi::CString::new(path.as_bytes()) {
        Ok(c) => c,
        Err(_) => return false,
    };
    // SAFETY: c_path is valid.
    if unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } != 0 {
        return false;
    }
    let name = match std::ffi::CString::new("security.capability") {
        Ok(n) => n,
        Err(_) => return false,
    };
    let mut buf = [0u8; 128];
    // SAFETY: c_path and name are valid; buf is writable.
    let ret = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            name.as_ptr(),
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len(),
        )
    };
    ret > 0
}

/// Match a card slug from vendor/device/subsystem hex strings.
/// Mirrors match_card_slug() in everlive_doctor.c.
fn match_card_slug(vendor: &str, device: &str, subsys: &str) -> Option<&'static str> {
    // Use the card registry for matching instead of hardcoded values.
    let v = u16::from_str_radix(vendor.trim_start_matches("0x"), 16).ok()?;
    let d = u16::from_str_radix(device.trim_start_matches("0x"), 16).ok()?;
    let s = u16::from_str_radix(subsys.trim_start_matches("0x"), 16).unwrap_or(0);
    crate::card::match_card(v, d, s).map(|desc| desc.model_slug)
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

fn check_iommu(env: &DoctorEnv, report: &mut DoctorReport) {
    let path = format!("{}/kernel/iommu_groups", env.sys_root);
    match dir_has_entries(Path::new(&path)) {
        Some(count) if count > 0 => {
            report.add(
                "kernel.iommu",
                CheckStatus::Pass,
                format!("IOMMU enabled ({} groups in {})", count, path),
                String::new(),
            );
        }
        _ => {
            report.add(
                "kernel.iommu",
                CheckStatus::Fail,
                format!("IOMMU disabled or no groups in {}", path),
                "Enable VT-d / AMD-Vi in BIOS and add iommu=pt (or intel_iommu=on) to kernel cmdline".to_string(),
            );
        }
    }
}

fn check_vfio_module(env: &DoctorEnv, report: &mut DoctorReport) {
    let drv = format!("{}/bus/pci/drivers/vfio-pci", env.sys_root);
    let module = format!("{}/module/vfio_pci", env.sys_root);
    if path_exists_dir(Path::new(&drv)) || path_exists_dir(Path::new(&module)) {
        report.add(
            "kernel.vfio_pci",
            CheckStatus::Pass,
            "vfio-pci driver is loaded".to_string(),
            String::new(),
        );
    } else {
        report.add(
            "kernel.vfio_pci",
            CheckStatus::Fail,
            "vfio-pci driver is not loaded".to_string(),
            "sudo modprobe vfio-pci".to_string(),
        );
    }
}

fn check_cards_and_vfio_nodes(env: &DoctorEnv, report: &mut DoctorReport) {
    let pci_dir = format!("{}/bus/pci/devices", env.sys_root);
    let entries = match std::fs::read_dir(&pci_dir) {
        Ok(e) => e,
        Err(e) => {
            report.add(
                "hardware.cards",
                CheckStatus::Fail,
                format!("Cannot scan PCI bus at {}: {}", pci_dir, e),
                "Verify sysfs is mounted at /sys".to_string(),
            );
            return;
        }
    };

    let mut found = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let bdf = match name.to_str() {
            Some(s) if !s.starts_with('.') => s,
            _ => continue,
        };
        let dev_path = entry.path();

        let vendor = match read_line_trimmed(&dev_path.join("vendor")) {
            Some(v) => v,
            None => continue,
        };
        let device = match read_line_trimmed(&dev_path.join("device")) {
            Some(d) => d,
            None => continue,
        };
        let subsys = read_line_trimmed(&dev_path.join("subsystem_device")).unwrap_or_default();

        let slug = match match_card_slug(&vendor, &device, &subsys) {
            Some(s) => s,
            None => continue,
        };
        found += 1;

        // Check driver binding.
        let drv_name = std::fs::read_link(dev_path.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "unbound".to_string());

        let vfio_bound = drv_name == "vfio-pci";
        if vfio_bound {
            report.add(
                "hardware.binding",
                CheckStatus::Pass,
                format!("{} ({}) bound to vfio-pci", slug, bdf),
                String::new(),
            );
        } else {
            report.add(
                "hardware.binding",
                CheckStatus::Fail,
                format!(
                    "{} ({}) is bound to '{}' instead of vfio-pci",
                    slug, bdf, drv_name
                ),
                format!(
                    "sudo {}/everlive-vfio-bind --card {} --bdf {} --bind",
                    env.libexec_dir, slug, bdf
                ),
            );
        }

        // Check IOMMU group node.
        if let Ok(iommu_link) = std::fs::read_link(dev_path.join("iommu_group")) {
            if let Some(grp) = iommu_link.file_name().and_then(|n| n.to_str()) {
                let vfio_node = format!("{}/vfio/{}", env.dev_root, grp);
                match std::fs::metadata(&vfio_node) {
                    Ok(md) => {
                        use std::os::unix::fs::PermissionsExt;
                        let mode = md.permissions().mode() & 0o777;
                        if mode & 0o660 == 0o660 {
                            report.add(
                                "vfio.group_node",
                                CheckStatus::Pass,
                                format!("{} present (mode {:04o})", vfio_node, mode),
                                String::new(),
                            );
                        } else {
                            report.add(
                                "vfio.group_node",
                                CheckStatus::Fail,
                                format!("{} has restrictive mode {:04o}", vfio_node, mode),
                                format!(
                                    "sudo udevadm control --reload-rules && sudo udevadm trigger {}/{}",
                                    pci_dir, bdf
                                ),
                            );
                        }
                    }
                    Err(e) => {
                        if vfio_bound {
                            report.add(
                                "vfio.group_node",
                                CheckStatus::Fail,
                                format!("Missing VFIO group node {}: {}", vfio_node, e),
                                format!(
                                    "sudo {}/everlive-vfio-bind --card {} --bdf {} --bind",
                                    env.libexec_dir, slug, bdf
                                ),
                            );
                        }
                    }
                }
            }
        }
    }

    if found == 0 {
        report.add(
            "hardware.cards",
            CheckStatus::Fail,
            format!("No supported EverLive capture card found in {}", pci_dir),
            "Check PCIe slot seating and run: lspci -nn | grep -iE '1461|8888|1f33'".to_string(),
        );
    }
}

fn check_permissions_and_memlock(env: &DoctorEnv, uid: u32, report: &mut DoctorReport) {
    if user_in_video_group(env, uid) {
        report.add(
            "user.video_group",
            CheckStatus::Pass,
            format!("User (uid={}) has video group access", uid),
            String::new(),
        );
    } else {
        report.add(
            "user.video_group",
            CheckStatus::Fail,
            format!("User (uid={}) is not in the 'video' group", uid),
            "sudo usermod -aG video \"$USER\" && log out/in".to_string(),
        );
    }

    let mut streamer_bin = resolve_engine_candidate(
        env,
        "gc573_user_streamer",
        &format!(
            "{}/tools/opengc573-userd/gc573_user_streamer",
            env.app_libdir
        ),
    );
    if !Path::new(&streamer_bin).exists() {
        if let Some(found) = find_exe_in_path(&env.path_env, "gc573_user_streamer") {
            streamer_bin = found;
        }
    }
    let has_cap = binary_has_caps(&streamer_bin);

    let memlock_bytes = if env.mock_memlock_bytes >= 0 {
        env.mock_memlock_bytes
    } else {
        let mut rl: libc::rlimit = unsafe { std::mem::zeroed() };
        // SAFETY: rl is a valid out-pointer.
        if unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut rl) } == 0 {
            if rl.rlim_cur == libc::RLIM_INFINITY {
                1024_i64 * 1024 * 1024 * 1024
            } else {
                rl.rlim_cur as i64
            }
        } else {
            0
        }
    };

    if has_cap || memlock_bytes >= 512 * 1024 * 1024 {
        report.add(
            "user.memlock",
            CheckStatus::Pass,
            format!(
                "VFIO memlock ready ({}, RLIMIT_MEMLOCK={} MB)",
                if has_cap {
                    "cap_ipc_lock=+ep"
                } else {
                    "no file cap"
                },
                memlock_bytes / (1024 * 1024)
            ),
            String::new(),
        );
    } else {
        report.add(
            "user.memlock",
            CheckStatus::Fail,
            format!(
                "RLIMIT_MEMLOCK is {} MB and {} lacks cap_ipc_lock",
                memlock_bytes / (1024 * 1024),
                streamer_bin
            ),
            format!("sudo {}/everlive-setcap {}", env.libexec_dir, streamer_bin),
        );
    }
}

fn resolve_engine_candidate(env: &DoctorEnv, name: &str, legacy_fallback: &str) -> String {
    let release_cand = format!("{}/rust/target/release/{name}", env.app_libdir);
    if Path::new(&release_cand).exists() {
        return release_cand;
    }
    if let Some(found) = find_exe_in_path(&env.path_env, name) {
        return found;
    }
    if env.mock_memlock_bytes < 0 {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let cand = dir.join(name);
                if cand.exists() {
                    return cand.to_string_lossy().into_owned();
                }
            }
        }
        for sys_dir in ["/usr/local/bin", "/usr/bin"] {
            let cand = format!("{sys_dir}/{name}");
            if Path::new(&cand).exists() {
                return cand;
            }
        }
    }
    legacy_fallback.to_string()
}

fn check_binaries_and_tools(env: &DoctorEnv, report: &mut DoctorReport) {
    let gc573_bin = resolve_engine_candidate(
        env,
        "gc573_user_streamer",
        &format!(
            "{}/tools/opengc573-userd/gc573_user_streamer",
            env.app_libdir
        ),
    );
    let gc573_ok = Path::new(&gc573_bin).exists();

    let gc570d_bin = resolve_engine_candidate(
        env,
        "opengc570d-userd",
        &format!("{}/tools/opengc570d-userd/opengc570d-userd", env.app_libdir),
    );
    let gc570d_ok = Path::new(&gc570d_bin).exists();

    if gc573_ok || gc570d_ok {
        report.add(
            "install.engines",
            CheckStatus::Pass,
            format!(
                "Engine binaries resolved (gc573={}, gc570d={})",
                if gc573_ok { "ok" } else { "missing" },
                if gc570d_ok { "ok" } else { "missing" }
            ),
            String::new(),
        );
    } else {
        report.add(
            "install.engines",
            CheckStatus::Fail,
            format!(
                "No EverLive engine binary found in {} or PATH",
                env.app_libdir
            ),
            "Run: sudo make install  (or ./install.sh)".to_string(),
        );
    }

    match find_exe_in_path(&env.path_env, "ffmpeg") {
        Some(bin) => report.add(
            "deps.ffmpeg",
            CheckStatus::Pass,
            format!("ffmpeg found at {}", bin),
            String::new(),
        ),
        None => report.add(
            "deps.ffmpeg",
            CheckStatus::Fail,
            "ffmpeg not found in PATH".to_string(),
            "Install ffmpeg via your distribution package manager".to_string(),
        ),
    }

    match find_exe_in_path(&env.path_env, "wpctl") {
        Some(bin) => report.add(
            "deps.pipewire",
            CheckStatus::Pass,
            format!("PipeWire CLI (wpctl) found at {}", bin),
            String::new(),
        ),
        None => report.add(
            "deps.pipewire",
            CheckStatus::Warn,
            "wpctl not found in PATH (audio routing may be limited)".to_string(),
            "Install wireplumber / pipewire".to_string(),
        ),
    }
}

fn check_loopback_and_runtime(env: &DoctorEnv, uid: u32, report: &mut DoctorReport) {
    let module = format!("{}/module/v4l2loopback", env.sys_root);
    let vdev = format!("{}/video10", env.dev_root);
    let vdev_exists = Path::new(&vdev).exists();
    if path_exists_dir(Path::new(&module)) || vdev_exists {
        report.add(
            "video.v4l2loopback",
            CheckStatus::Pass,
            format!(
                "v4l2loopback active ({})",
                if vdev_exists { &vdev } else { &module }
            ),
            String::new(),
        );
    } else {
        report.add(
            "video.v4l2loopback",
            CheckStatus::Warn,
            format!(
                "v4l2loopback module / {} not present (optional for Hub-only use)",
                vdev
            ),
            "sudo modprobe v4l2loopback video_nr=10 card_label=\"EverLive Capture\" exclusive_caps=1".to_string(),
        );
    }

    // Runtime directory check.
    if let Some(rdir) = &env.runtime_dir {
        if !rdir.is_empty() {
            let path = Path::new(rdir);
            let ok = path.is_dir()
                && std::fs::metadata(path)
                    .map(|md| {
                        use std::os::unix::fs::MetadataExt;
                        md.uid() == uid && md.mode() & 0o777 == 0o700
                    })
                    .unwrap_or(false);
            if ok {
                report.add(
                    "ipc.runtime_dir",
                    CheckStatus::Pass,
                    format!("Private runtime dir {} (0700)", rdir),
                    String::new(),
                );
            } else {
                report.add(
                    "ipc.runtime_dir",
                    CheckStatus::Fail,
                    format!("Runtime dir {} missing or insecure permissions", rdir),
                    "Ensure XDG_RUNTIME_DIR is a 0700 directory owned by your user".to_string(),
                );
            }
        }
    } else {
        let mut rdir_buf = [0u8; crate::ipc::IPC_PATH_MAX];
        if crate::ipc::ipc_runtime_dir(&mut rdir_buf) == 0 {
            let end = rdir_buf
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(rdir_buf.len());
            let rdir = String::from_utf8_lossy(&rdir_buf[..end]).into_owned();
            let sock = format!("{}/{}", rdir, crate::ipc::IPC_SOCKET_NAME);
            report.add(
                "ipc.runtime_dir",
                CheckStatus::Pass,
                format!(
                    "Runtime dir {} ({})",
                    rdir,
                    if Path::new(&sock).exists() {
                        "socket active"
                    } else {
                        "socket idle"
                    }
                ),
                String::new(),
            );
        } else {
            report.add(
                "ipc.runtime_dir",
                CheckStatus::Fail,
                "No private 0700 runtime directory available".to_string(),
                "Ensure XDG_RUNTIME_DIR is set and owned by your user with mode 0700".to_string(),
            );
        }
    }

    // SHM permission check.
    if let Ok(entries) = std::fs::read_dir(&env.shm_root) {
        let mut bad_shm = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !name_str.contains("_v4l2_shm") {
                continue;
            }
            let spath = entry.path();
            if let Ok(md) = std::fs::symlink_metadata(&spath) {
                use std::os::unix::fs::MetadataExt;
                if md.uid() != uid || md.mode() & 0o777 != 0o600 {
                    bad_shm += 1;
                    report.add(
                        "ipc.framestore_shm",
                        CheckStatus::Fail,
                        format!(
                            "SHM {} has uid={} mode={:04o} (expected uid={} mode=0600)",
                            spath.display(),
                            md.uid(),
                            md.mode() & 0o777,
                            uid
                        ),
                        "Remove stale SHM: rm -f /dev/shm/*_v4l2_shm".to_string(),
                    );
                }
            }
        }
        if bad_shm == 0 {
            report.add(
                "ipc.framestore_shm",
                CheckStatus::Pass,
                format!(
                    "No foreign or permissive *_v4l2_shm objects in {}",
                    env.shm_root
                ),
                String::new(),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Collect all doctor checks. Returns Ok(()) if no failures, Err(1) if any.
pub fn doctor_collect(env: &DoctorEnv) -> (DoctorReport, i32) {
    let mut report = DoctorReport::default();
    let uid = if env.use_mock_uid {
        env.euid
    } else {
        unsafe { libc::geteuid() }
    };

    check_iommu(env, &mut report);
    check_vfio_module(env, &mut report);
    check_cards_and_vfio_nodes(env, &mut report);
    check_permissions_and_memlock(env, uid, &mut report);
    check_binaries_and_tools(env, &mut report);
    check_loopback_and_runtime(env, uid, &mut report);

    let rc = if report.fails > 0 { 1 } else { 0 };
    (report, rc)
}

pub fn doctor_format_text(report: &DoctorReport, verbose: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "=== EverLive Doctor ===");
    for c in &report.checks {
        if !verbose && c.status == CheckStatus::Pass {
            let _ = writeln!(out, "[PASS] {:22} {}", c.id, c.detail);
        } else {
            let _ = writeln!(out, "[{}] {:22} {}", c.status.tag(), c.id, c.detail);
            if !c.fix.is_empty() {
                let _ = writeln!(out, "       Fix: {}", c.fix);
            }
        }
    }
    let _ = writeln!(
        out,
        "\nSummary: {} error(s), {} warning(s) across {} checks.",
        report.fails,
        report.warns,
        report.checks.len()
    );
    out
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn doctor_format_json(report: &DoctorReport) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"ok\":{},\"errors\":{},\"warnings\":{},\"checks\":[",
        if report.fails == 0 { "true" } else { "false" },
        report.fails,
        report.warns
    );
    for (i, c) in report.checks.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"id\":{},\"status\":\"{}\",\"detail\":{},\"fix\":{}}}",
            json_escape_str(&c.id),
            c.status.json_tag(),
            json_escape_str(&c.detail),
            json_escape_str(&c.fix)
        );
    }
    out.push_str("]}\n");
    out
}
