// SPDX-License-Identifier: GPL-2.0-only
//! `everlive-service` — native Rust replacement for
//! `tools/libeverlive-core/everlive-service.sh`.
//!
//! Reads `~/.config/everlive/service.env`, detects the active PCIe capture
//! card (`EVERLIVE_CARD_PCI` / `EVERLIVE_CARD` / `CARD_PCI` / auto-detect),
//! verifies `vfio-pci` binding, resolves the matching Rust engine binary, and
//! `exec`s it in headless mode.

use std::collections::HashMap;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use everlive_core::card::{detect_installed_cards, is_pci_vfio_bound};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ServiceEnv {
    v4l2: Option<String>,
    audio_tap: bool,
    card_pci: Option<String>,
    edid: Option<String>,
    led: Option<String>,
}

fn parse_service_env(content: &str) -> ServiceEnv {
    let mut map: HashMap<String, String> = HashMap::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
        map.insert(k.trim().to_string(), val);
    }
    let truthy = |s: &str| matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
    ServiceEnv {
        v4l2: map.get("V4L2").filter(|s| !s.is_empty()).cloned(),
        audio_tap: map.get("AUDIO_TAP").is_some_and(|s| truthy(s)),
        card_pci: map.get("CARD_PCI").filter(|s| !s.is_empty()).cloned(),
        edid: map.get("EDID").filter(|s| !s.is_empty()).cloned(),
        led: map.get("LED").filter(|s| !s.is_empty()).cloned(),
    }
}

fn load_service_env() -> ServiceEnv {
    let Ok(home) = std::env::var("HOME") else {
        return ServiceEnv::default();
    };
    let path = PathBuf::from(home).join(".config/everlive/service.env");
    fs::read_to_string(path)
        .map(|s| parse_service_env(&s))
        .unwrap_or_default()
}

fn is_vfio_bound(bdf: &str) -> bool {
    let link = format!("/sys/bus/pci/devices/{bdf}/driver");
    fs::read_link(link)
        .ok()
        .and_then(|p| p.file_name().map(|n| n == "vfio-pci"))
        .unwrap_or(false)
}

fn resolve_engine_bin(name: &str) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for dir in ["/usr/local/bin", "/usr/bin", "/usr/local/lib/everlive"] {
        let cand = Path::new(dir).join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn engine_bin_for_model(slug: &str) -> Option<&'static str> {
    match slug {
        "gc573" => Some("gc573_user_streamer"),
        "gc570d" => Some("opengc570d-userd"),
        "hwsuhd" => Some("hws_user_streamer"),
        _ => None,
    }
}

fn main() {
    let env_cfg = load_service_env();
    let explicit_pci = std::env::var("EVERLIVE_CARD_PCI")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| env_cfg.card_pci.clone());
    let explicit_model = std::env::var("EVERLIVE_CARD")
        .ok()
        .filter(|s| !s.is_empty());

    let all_cards = detect_installed_cards(None);
    let detected = if let Some(bdf) = explicit_pci.as_deref() {
        all_cards
            .iter()
            .find(|d| d.pci_bdf == bdf)
            .cloned()
            .or_else(|| all_cards.first().cloned())
    } else if let Some(slug) = explicit_model.as_deref() {
        all_cards
            .iter()
            .find(|d| d.desc.model_slug == slug)
            .cloned()
            .or_else(|| all_cards.first().cloned())
    } else {
        all_cards.first().cloned()
    };

    let Some(card) = detected else {
        eprintln!("[!] everlive-service: No supported EverLive capture card detected.");
        std::process::exit(1);
    };

    let slug = card.desc.model_slug;
    let bdf = card.pci_bdf.as_str();
    if !is_pci_vfio_bound(bdf, None) && !is_vfio_bound(bdf) {
        eprintln!("[!] everlive-service: Card {slug} ({bdf}) is not bound to vfio-pci.");
        std::process::exit(1);
    }

    let Some(bin_name) = engine_bin_for_model(slug) else {
        eprintln!("[!] everlive-service: Unsupported card model '{slug}'.");
        std::process::exit(1);
    };
    let Some(bin_path) = resolve_engine_bin(bin_name) else {
        eprintln!("[!] everlive-service: Engine binary '{bin_name}' not found.");
        std::process::exit(1);
    };

    let mut cmd = Command::new(&bin_path);
    cmd.arg(bdf).arg("--headless");
    if let Some(v4l2) = &env_cfg.v4l2 {
        cmd.arg("--v4l2").arg(v4l2);
    }
    if env_cfg.audio_tap {
        cmd.arg("--audio-tap");
    }
    if let Some(edid) = &env_cfg.edid {
        cmd.arg("--edid").arg(edid);
    }
    if let Some(led) = &env_cfg.led {
        cmd.arg("--led").arg(led);
    }

    let err = cmd.exec();
    eprintln!(
        "[!] everlive-service: exec {} failed: {}",
        bin_path.display(),
        err
    );
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_service_env_keys() {
        let raw = "\
# comment
V4L2=\"/dev/video10\"
AUDIO_TAP=1
CARD_PCI=0000:0a:00.0
EDID=default
LED=#00ccff
";
        let cfg = parse_service_env(raw);
        assert_eq!(cfg.v4l2.as_deref(), Some("/dev/video10"));
        assert!(cfg.audio_tap);
        assert_eq!(cfg.card_pci.as_deref(), Some("0000:0a:00.0"));
        assert_eq!(cfg.edid.as_deref(), Some("default"));
        assert_eq!(cfg.led.as_deref(), Some("#00ccff"));
    }
}
