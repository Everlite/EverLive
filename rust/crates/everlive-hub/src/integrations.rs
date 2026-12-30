// SPDX-License-Identifier: GPL-2.0-only
//! Per-app `LD_PRELOAD` shortcut manager, ported from
//! `tools/everlive/app_integrations.py`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Discovered camera/streaming application from XDG `.desktop` files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraApp {
    pub desktop_id: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    pub source_kind: &'static str,
    pub shortcut_installed: bool,
}

const KNOWN_MATCHERS: &[(&str, &str)] = &[
    ("com.obsproject.studio", "OBS Studio"),
    ("obs", "OBS Studio"),
    ("discord", "Discord"),
    ("vesktop", "Vesktop"),
    ("google-chrome", "Google Chrome"),
    ("chromium", "Chromium"),
    ("brave", "Brave"),
    ("firefox", "Firefox"),
    ("zoom", "Zoom"),
    ("teams", "Microsoft Teams"),
    ("slack", "Slack"),
    ("telegram", "Telegram"),
    ("v4l2", "V4L2 App"),
];

/// Standard XDG, Flatpak, and Snap `.desktop` directories.
pub fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home);
        dirs.push(h.join(".local/share/applications"));
        dirs.push(h.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs
}

pub fn user_applications_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".local/share/applications"))
}

fn strip_desktop_field_codes(exec: &str) -> String {
    let mut out = Vec::new();
    for tok in exec.split_whitespace() {
        if tok.starts_with('%') && tok.len() == 2 {
            continue;
        }
        out.push(tok);
    }
    out.join(" ")
}

fn parse_desktop_file(path: &Path) -> Option<(String, String, String, &'static str)> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = String::new();
    let mut exec = String::new();
    let mut icon = String::new();
    let mut hidden = false;
    let mut no_display = false;
    let mut is_flatpak = false;
    let mut is_snap = false;

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Name" if name.is_empty() => name = val.to_string(),
            "Exec" if exec.is_empty() => exec = strip_desktop_field_codes(val),
            "Icon" if icon.is_empty() => icon = val.to_string(),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "X-Flatpak" => is_flatpak = true,
            "X-SnapInstanceName" => is_snap = true,
            _ => {}
        }
    }
    if hidden || no_display || name.is_empty() || exec.is_empty() {
        return None;
    }
    let kind = if is_flatpak {
        "Flatpak"
    } else if is_snap {
        "Snap"
    } else {
        "Native"
    };
    Some((name, exec, icon, kind))
}

fn matches_known_app(desktop_id: &str, name: &str, exec: &str) -> bool {
    let id_l = desktop_id.to_ascii_lowercase();
    let name_l = name.to_ascii_lowercase();
    let exec_l = exec.to_ascii_lowercase();
    if id_l.contains("everlive") {
        return false;
    }
    KNOWN_MATCHERS
        .iter()
        .any(|(pat, _)| id_l.contains(pat) || name_l.contains(pat) || exec_l.contains(pat))
}

pub fn shortcut_filename(desktop_id: &str) -> String {
    let stem = desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id);
    format!("{stem}.desktop-everlive.desktop")
}

/// Scan `dirs` for known camera/streaming apps and check whether their
/// per-app EverLive wrapper already exists in `user_apps_dir`.
pub fn find_camera_apps_in(dirs: &[PathBuf], user_apps_dir: &Path) -> Vec<CameraApp> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let path = ent.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
            else {
                continue;
            };
            if id.ends_with("-everlive.desktop") || !seen.insert(id.clone()) {
                continue;
            }
            let Some((name, exec, icon, source_kind)) = parse_desktop_file(&path) else {
                continue;
            };
            if !matches_known_app(&id, &name, &exec) {
                continue;
            }
            let installed = user_apps_dir.join(shortcut_filename(&id)).is_file();
            apps.push(CameraApp {
                desktop_id: id,
                name,
                exec,
                icon,
                source_kind,
                shortcut_installed: installed,
            });
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

pub fn find_camera_apps() -> Vec<CameraApp> {
    let dirs = application_dirs();
    let Some(user_dir) = user_applications_dir() else {
        return Vec::new();
    };
    find_camera_apps_in(&dirs, &user_dir)
}

/// Escape special characters for `.desktop` `Exec=` / string fields.
pub fn escape_desktop_value(val: &str) -> String {
    val.replace('\\', "\\\\").replace(['\n', '\r'], " ")
}

/// Build the per-app `env LD_PRELOAD=... EVERLIVE_SHM=... <exec>` command line.
pub fn launch_command_for(app: &CameraApp, preload_lib: &str, shm_name: &str) -> String {
    format!(
        "env LD_PRELOAD={} EVERLIVE_SHM={} {}",
        preload_lib, shm_name, app.exec
    )
}

pub fn create_launcher(
    app: &CameraApp,
    preload_lib: &str,
    shm_name: &str,
    user_apps_dir: &Path,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(user_apps_dir)
        .map_err(|e| format!("create dir {}: {e}", user_apps_dir.display()))?;
    let target = user_apps_dir.join(shortcut_filename(&app.desktop_id));
    let exec_cmd = escape_desktop_value(&launch_command_for(app, preload_lib, shm_name));
    let icon_line = if app.icon.is_empty() {
        String::new()
    } else {
        format!("Icon={}\n", escape_desktop_value(&app.icon))
    };
    let content = format!(
        "[Desktop Entry]\nType=Application\nName={} (EverLive)\nComment=Launch {} with EverLive preload camera\nExec={}\n{}Terminal=false\nCategories=AudioVideo;Video;\nX-EverLive-Preload=true\n",
        escape_desktop_value(&app.name),
        escape_desktop_value(&app.name),
        exec_cmd,
        icon_line,
    );
    std::fs::write(&target, content).map_err(|e| format!("write {}: {e}", target.display()))?;
    refresh_desktop_db(user_apps_dir);
    Ok(target)
}

pub fn remove_launcher(app: &CameraApp, user_apps_dir: &Path) -> Result<(), String> {
    let target = user_apps_dir.join(shortcut_filename(&app.desktop_id));
    if target.exists() {
        std::fs::remove_file(&target).map_err(|e| format!("remove {}: {e}", target.display()))?;
        refresh_desktop_db(user_apps_dir);
    }
    Ok(())
}

fn refresh_desktop_db(user_apps_dir: &Path) {
    let _ = std::process::Command::new("update-desktop-database")
        .arg(user_apps_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Verify preload library and SHM path readiness.
pub fn test_camera(preload_lib: &str, shm_name: &str) -> Result<String, String> {
    let lib_ok = Path::new(preload_lib).exists()
        || crate::engine::resolve_sibling_lib(preload_lib).is_some();
    if !lib_ok {
        return Err(format!("Preload library not found: {preload_lib}"));
    }
    let shm_rel = shm_name.trim_start_matches('/');
    let shm_path = Path::new("/dev/shm").join(shm_rel);
    if shm_path.exists() {
        Ok(format!("Ready: {} + {}", preload_lib, shm_path.display()))
    } else {
        Ok(format!(
            "Library ready ({}); start capture to populate {}",
            preload_lib,
            shm_path.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_known_apps_and_creates_removes_launcher() {
        let root =
            std::env::temp_dir().join(format!("everlive-hub-int-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sys_dir = root.join("sys");
        let user_dir = root.join("user");
        std::fs::create_dir_all(&sys_dir).unwrap();
        std::fs::create_dir_all(&user_dir).unwrap();

        std::fs::write(
            sys_dir.join("com.obsproject.Studio.desktop"),
            "[Desktop Entry]\nName=OBS Studio\nExec=obs %U\nIcon=com.obsproject.Studio\n",
        )
        .unwrap();
        std::fs::write(
            sys_dir.join("org.gnome.Calculator.desktop"),
            "[Desktop Entry]\nName=Calculator\nExec=gnome-calculator\n",
        )
        .unwrap();

        let apps = find_camera_apps_in(&[sys_dir], &user_dir);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "OBS Studio");
        assert_eq!(apps[0].exec, "obs");
        assert!(!apps[0].shortcut_installed);

        let created =
            create_launcher(&apps[0], "libgc573-v4l2.so", "/gc573_v4l2_shm", &user_dir).unwrap();
        assert!(created.is_file());
        let text = std::fs::read_to_string(&created).unwrap();
        assert!(text.contains("LD_PRELOAD=libgc573-v4l2.so"));
        assert!(text.contains("EVERLIVE_SHM=/gc573_v4l2_shm"));

        remove_launcher(&apps[0], &user_dir).unwrap();
        assert!(!created.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
