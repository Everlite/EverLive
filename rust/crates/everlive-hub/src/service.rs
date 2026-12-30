// SPDX-License-Identifier: GPL-2.0-only
//! Background systemd user service (`everlive.service`) management, ported from
//! `tools/everlive/service_manager.py`.
//!
//! Pure-Rust, GUI-free, and shell-safe (`std::process::Command` with
//! `Stdio::null()` stdin, never `sh -c`) so it can be unit-tested and run
//! off-thread without blocking the Hub UI.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const UNIT_NAME: &str = "everlive.service";
pub const AUDIO_TAP_NODE: &str = "everlive-capture-audio";
pub const V4L2_DEFAULT_DEVICE: &str = "/dev/video10";

const UNIT_TEMPLATE: &str = "\
[Unit]
Description=EverLive Universal Userspace Capture Service
After=graphical-session.target pipewire.service wireplumber.service
Wants=pipewire.service
StartLimitIntervalSec=60
StartLimitBurst=5

[Service]
Type=simple
ExecStart={exec_start}
Restart=on-failure
RestartSec=2
# In an unprivileged systemd --user manager, seccomp filters and
# RestrictSUIDSGID= implicitly set PR_SET_NO_NEW_PRIVS=1 in the kernel,
# stripping cap_ipc_lock=+ep on execve() and breaking VFIO_IOMMU_MAP_DMA.
# Keep NoNewPrivileges=, seccomp/SUID directives, and filesystem namespaces
# (ProtectSystem=, ProtectHome=, PrivateTmp=) off until the VFIO memlock
# path no longer depends on file capabilities.

[Install]
WantedBy=default.target
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceStatus {
    pub installed: bool,
    pub enabled: bool,
    pub active: bool,
    pub user_owned: bool,
    pub unit_path: String,
    pub detail: String,
    pub systemd_available: bool,
}

impl Default for ServiceStatus {
    fn default() -> Self {
        Self {
            installed: false,
            enabled: false,
            active: false,
            user_owned: false,
            unit_path: String::new(),
            detail: String::new(),
            systemd_available: true,
        }
    }
}

impl ServiceStatus {
    pub fn label(&self) -> &'static str {
        if self.active {
            "Background service active"
        } else if self.enabled {
            "Background service enabled · waiting to start"
        } else if self.installed {
            "Background service installed · disabled"
        } else {
            "Background service not installed"
        }
    }

    pub fn tone(&self) -> &'static str {
        if self.active {
            "live"
        } else if self.installed {
            "idle"
        } else {
            "muted"
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServiceConfig {
    pub v4l2_enabled: bool,
    pub audio_tap: bool,
}

pub fn config_dir() -> PathBuf {
    crate::settings::config_dir()
}

pub fn service_env_path() -> PathBuf {
    config_dir().join("service.env")
}

pub fn user_unit_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config/systemd/user");
        }
    }
    PathBuf::from(".config/systemd/user")
}

pub fn user_unit_path() -> PathBuf {
    user_unit_dir().join(UNIT_NAME)
}

fn local_unit_fragment_path() -> String {
    let candidates = [
        user_unit_path(),
        PathBuf::from("/usr/local/lib/systemd/user").join(UNIT_NAME),
        PathBuf::from("/usr/lib/systemd/user").join(UNIT_NAME),
    ];
    for cand in candidates {
        if cand.is_file() {
            return cand.to_string_lossy().to_string();
        }
    }
    String::new()
}

fn run_cmd(bin: &str, args: &[&str]) -> Result<Output, String> {
    Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Failed to run {}: {}", bin, e))
}

fn run_systemctl_user(args: &[&str], ok_message: &str) -> Result<String, String> {
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push("--user");
    full_args.extend_from_slice(args);
    let out = run_cmd("systemctl", &full_args)?;
    if out.status.success() {
        return Ok(ok_message.to_string());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let msg = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("systemctl --user {} failed", args.join(" "))
    };
    Err(msg)
}

/// Parse `systemctl --user show` key-value output into a `ServiceStatus`.
pub fn parse_systemctl_show(
    output: &str,
    user_dir: &Path,
    local_fallback_fragment: &str,
) -> ServiceStatus {
    let mut props: HashMap<&str, &str> = HashMap::new();
    for line in output.lines() {
        if let Some((k, v)) = line.split_once('=') {
            props.insert(k.trim(), v.trim());
        }
    }

    let fragment_prop = props.get("FragmentPath").copied().unwrap_or("");
    let fragment = if !fragment_prop.is_empty() {
        fragment_prop
    } else {
        local_fallback_fragment
    };

    let unit_file_state = props.get("UnitFileState").copied().unwrap_or("");
    let enabled = matches!(
        unit_file_state,
        "enabled"
            | "enabled-runtime"
            | "linked"
            | "linked-runtime"
            | "alias"
            | "static"
            | "indirect"
            | "generated"
    );

    let active_state = props.get("ActiveState").copied().unwrap_or("");
    let sub_state = props.get("SubState").copied().unwrap_or("");
    let active = matches!(active_state, "active" | "reloading");

    let installed = !fragment.is_empty() || enabled || active;
    let user_owned = !fragment.is_empty() && Path::new(fragment).starts_with(user_dir);

    let detail = if !installed {
        "Install the background service to keep OBS fed after the Hub closes.".to_string()
    } else if active_state == "failed" {
        if sub_state.is_empty() {
            "Service failed".to_string()
        } else {
            format!("Service failed ({})", sub_state)
        }
    } else {
        String::new()
    };

    ServiceStatus {
        installed,
        enabled,
        active,
        user_owned,
        unit_path: fragment.to_string(),
        detail,
        systemd_available: true,
    }
}

/// Parse `~/.config/everlive/service.env` text into `ServiceConfig`.
pub fn parse_service_env(text: &str) -> ServiceConfig {
    let mut cfg = ServiceConfig::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("EVERLIVE_SERVICE_ARGS=") {
            let mut val = rest.trim();
            if val.len() >= 2
                && ((val.starts_with('"') && val.ends_with('"'))
                    || (val.starts_with('\'') && val.ends_with('\'')))
            {
                val = &val[1..val.len() - 1];
            }
            for tok in val.split_whitespace() {
                if tok == "--v4l2" || tok.starts_with("--v4l2=") {
                    cfg.v4l2_enabled = true;
                } else if tok == "--audio-tap" || tok.starts_with("--audio-tap=") {
                    cfg.audio_tap = true;
                }
            }
            break;
        }
    }
    cfg
}

/// Serialize `ServiceConfig` into `service.env` format, preserving any unknown
/// `KEY=VALUE` lines and comments from `existing`.
pub fn serialize_service_env(cfg: &ServiceConfig, existing: Option<&str>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if cfg.v4l2_enabled {
        parts.push("--v4l2");
        parts.push(V4L2_DEFAULT_DEVICE);
    }
    if cfg.audio_tap {
        parts.push("--audio-tap");
        parts.push(AUDIO_TAP_NODE);
    }
    let args_line = format!("EVERLIVE_SERVICE_ARGS=\"{}\"", parts.join(" "));

    if let Some(prev) = existing.filter(|s| !s.is_empty()) {
        let mut out_lines: Vec<String> = Vec::new();
        let mut replaced = false;
        for raw_line in prev.lines() {
            if raw_line.trim_start().starts_with("EVERLIVE_SERVICE_ARGS=") {
                if !replaced {
                    out_lines.push(args_line.clone());
                    replaced = true;
                }
            } else {
                out_lines.push(raw_line.to_string());
            }
        }
        if !replaced {
            out_lines.push(args_line);
        }
        let mut out = out_lines.join("\n");
        out.push('\n');
        out
    } else {
        format!("# Managed by the EverLive Console Hub.\n{}\n", args_line)
    }
}

/// Render the `everlive.service` unit file with the exact template from
/// `tools/everlive/service_manager.py`.
pub fn render_unit(exec_start: &str) -> String {
    UNIT_TEMPLATE.replace("{exec_start}", exec_start)
}

/// Locate the `everlive-service` entrypoint script or binary.
pub fn find_service_exec() -> Option<String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("everlive-service");
            if sibling.is_file() {
                return Some(sibling.to_string_lossy().to_string());
            }
        }
    }
    if let Some(found) = crate::recorder::which("everlive-service") {
        return Some(found);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut anc = exe.parent().map(|p| p.to_path_buf());
        let mut depth = 0;
        while let Some(dir) = anc {
            let sibling = dir.join("everlive-service");
            if sibling.is_file() {
                return Some(sibling.to_string_lossy().to_string());
            }
            let repo_script = dir
                .join("tools")
                .join("libeverlive-core")
                .join("everlive-service.sh");
            if repo_script.is_file() {
                return Some(repo_script.to_string_lossy().to_string());
            }
            anc = dir.parent().map(|p| p.to_path_buf());
            depth += 1;
            if depth > 6 {
                break;
            }
        }
    }
    for cand in [
        "/usr/local/bin/everlive-service",
        "/usr/bin/everlive-service",
        "/usr/lib/everlive/tools/libeverlive-core/everlive-service.sh",
        "/usr/local/lib/everlive/tools/libeverlive-core/everlive-service.sh",
    ] {
        if Path::new(cand).is_file() {
            return Some(cand.to_string());
        }
    }
    None
}

pub fn systemd_available() -> bool {
    let Ok(out) = run_cmd("systemctl", &["--user", "show-environment"]) else {
        return false;
    };
    out.status.success()
}

pub fn status() -> ServiceStatus {
    let user_dir = user_unit_dir();
    let local_frag = local_unit_fragment_path();
    let out = run_cmd(
        "systemctl",
        &[
            "--user",
            "show",
            UNIT_NAME,
            "--property=LoadState,UnitFileState,ActiveState,SubState,FragmentPath",
        ],
    );
    match out {
        Ok(o) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            parse_systemctl_show(&stdout, &user_dir, &local_frag)
        }
        _ => {
            let avail = systemd_available();
            let installed = !local_frag.is_empty();
            let user_owned = installed && Path::new(&local_frag).starts_with(&user_dir);
            let detail = if !avail {
                "systemd user session unavailable".to_string()
            } else if !installed {
                "Install the background service to keep OBS fed after the Hub closes.".to_string()
            } else {
                String::new()
            };
            ServiceStatus {
                installed,
                enabled: false,
                active: false,
                user_owned,
                unit_path: local_frag,
                detail,
                systemd_available: avail,
            }
        }
    }
}

pub fn read_config() -> ServiceConfig {
    let path = service_env_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        parse_service_env(&text)
    } else {
        ServiceConfig {
            v4l2_enabled: Path::new(V4L2_DEFAULT_DEVICE).exists(),
            audio_tap: false,
        }
    }
}

pub fn write_config(cfg: &ServiceConfig) -> Result<(), String> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create {}: {}", dir.display(), e))?;
    let path = service_env_path();
    let existing = std::fs::read_to_string(&path).ok();
    let content = serialize_service_env(cfg, existing.as_deref());
    std::fs::write(&path, content).map_err(|e| format!("Could not write {}: {}", path.display(), e))
}

pub fn install(exec_start: &str) -> Result<String, String> {
    if !systemd_available() {
        return Err("The systemd user session is not available.".to_string());
    }
    let dir = user_unit_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not create {}: {}", dir.display(), e))?;
    let path = user_unit_path();
    std::fs::write(&path, render_unit(exec_start))
        .map_err(|e| format!("Could not write {}: {}", path.display(), e))?;
    run_systemctl_user(&["daemon-reload"], &format!("Installed {}", path.display()))
}

pub fn uninstall() -> Result<String, String> {
    let st = status();
    if !st.user_owned {
        return Err("Package-owned unit — remove via your package manager".to_string());
    }
    let _ = run_systemctl_user(&["disable", "--now", UNIT_NAME], "");
    let path = user_unit_path();
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| format!("Could not remove {}: {}", path.display(), e))?;
    }
    run_systemctl_user(&["daemon-reload"], "Background service unit removed.")
}

pub fn start() -> Result<String, String> {
    run_systemctl_user(&["start", UNIT_NAME], "Background service started.")
}

pub fn stop() -> Result<String, String> {
    run_systemctl_user(&["stop", UNIT_NAME], "Background service stopped.")
}

pub fn restart() -> Result<String, String> {
    run_systemctl_user(&["restart", UNIT_NAME], "Background service restarted.")
}

pub fn set_enabled(enable: bool) -> Result<String, String> {
    if enable {
        run_systemctl_user(
            &["enable", UNIT_NAME],
            "Background service enabled at login.",
        )
    } else {
        run_systemctl_user(
            &["disable", UNIT_NAME],
            "Background service disabled at login.",
        )
    }
}

pub fn read_logs(lines: usize) -> Result<String, String> {
    let n = lines.max(1).to_string();
    let out = run_cmd(
        "journalctl",
        &["--user", "-u", UNIT_NAME, "-n", &n, "--no-pager"],
    )?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !stdout.is_empty() {
        return Ok(stdout);
    }
    if let Ok(st) = run_cmd("systemctl", &["--user", "status", UNIT_NAME, "--no-pager"]) {
        let s_out = String::from_utf8_lossy(&st.stdout).trim().to_string();
        if !s_out.is_empty() {
            return Ok(s_out);
        }
        let s_err = String::from_utf8_lossy(&st.stderr).trim().to_string();
        if !s_err.is_empty() {
            return Ok(s_err);
        }
    }
    Ok("No service log is available yet.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_systemctl_show_all_four_states_and_ownership() {
        let user_dir = Path::new("/home/alice/.config/systemd/user");

        // 1. Not found
        let not_found = "\
LoadState=not-found
UnitFileState=
ActiveState=inactive
SubState=dead
FragmentPath=
";
        let st = parse_systemctl_show(not_found, user_dir, "");
        assert!(!st.installed);
        assert!(!st.enabled);
        assert!(!st.active);
        assert!(!st.user_owned);
        assert_eq!(st.label(), "Background service not installed");
        assert_eq!(st.tone(), "muted");

        // 2. Installed + disabled (user-owned)
        let installed_disabled = "\
LoadState=loaded
UnitFileState=disabled
ActiveState=inactive
SubState=dead
FragmentPath=/home/alice/.config/systemd/user/everlive.service
";
        let st = parse_systemctl_show(installed_disabled, user_dir, "");
        assert!(st.installed);
        assert!(!st.enabled);
        assert!(!st.active);
        assert!(st.user_owned);
        assert_eq!(st.label(), "Background service installed · disabled");
        assert_eq!(st.tone(), "idle");

        // 3. Enabled + inactive (package-owned)
        let enabled_inactive = "\
LoadState=loaded
UnitFileState=enabled
ActiveState=inactive
SubState=dead
FragmentPath=/usr/lib/systemd/user/everlive.service
";
        let st = parse_systemctl_show(enabled_inactive, user_dir, "");
        assert!(st.installed);
        assert!(st.enabled);
        assert!(!st.active);
        assert!(!st.user_owned);
        assert_eq!(st.label(), "Background service enabled · waiting to start");
        assert_eq!(st.tone(), "idle");

        // 4. Active (user-owned)
        let active = "\
LoadState=loaded
UnitFileState=enabled
ActiveState=active
SubState=running
FragmentPath=/home/alice/.config/systemd/user/everlive.service
";
        let st = parse_systemctl_show(active, user_dir, "");
        assert!(st.installed);
        assert!(st.enabled);
        assert!(st.active);
        assert!(st.user_owned);
        assert_eq!(st.label(), "Background service active");
        assert_eq!(st.tone(), "live");
    }

    #[test]
    fn service_env_round_trip_preserves_unrelated_keys() {
        let initial = "\
# Custom user overrides
FOO=bar
EVERLIVE_CARD=gc573
EVERLIVE_SERVICE_ARGS=\"--v4l2 /dev/video10\"
OTHER_FLAG='hello world'
";
        let parsed = parse_service_env(initial);
        assert_eq!(
            parsed,
            ServiceConfig {
                v4l2_enabled: true,
                audio_tap: false,
            }
        );

        let updated_cfg = ServiceConfig {
            v4l2_enabled: true,
            audio_tap: true,
        };
        let serialized = serialize_service_env(&updated_cfg, Some(initial));
        assert!(serialized.contains("# Custom user overrides\n"));
        assert!(serialized.contains("FOO=bar\n"));
        assert!(serialized.contains("EVERLIVE_CARD=gc573\n"));
        assert!(serialized.contains("OTHER_FLAG='hello world'\n"));
        assert!(serialized.contains(
            "EVERLIVE_SERVICE_ARGS=\"--v4l2 /dev/video10 --audio-tap everlive-capture-audio\"\n"
        ));

        let reparsed = parse_service_env(&serialized);
        assert_eq!(reparsed, updated_cfg);

        // Fresh write without existing content
        let empty_cfg = ServiceConfig {
            v4l2_enabled: false,
            audio_tap: false,
        };
        let fresh = serialize_service_env(&empty_cfg, None);
        assert_eq!(
            fresh,
            "# Managed by the EverLive Console Hub.\nEVERLIVE_SERVICE_ARGS=\"\"\n"
        );
        assert_eq!(parse_service_env(&fresh), empty_cfg);
    }

    #[test]
    fn render_unit_keeps_vfio_memlock_privileges_intact() {
        let unit = render_unit("/usr/local/bin/everlive-service");
        assert!(unit.contains("ExecStart=/usr/local/bin/everlive-service\n"));
        for line in unit.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') || trimmed.is_empty() {
                continue;
            }
            for forbidden in [
                "NoNewPrivileges",
                "ProtectSystem",
                "ProtectHome",
                "PrivateTmp",
                "RestrictSUIDSGID",
                "SystemCallFilter",
            ] {
                assert!(
                    !trimmed.contains(forbidden),
                    "directive {} must stay absent in unit: {}",
                    forbidden,
                    trimmed
                );
            }
        }
    }
}
