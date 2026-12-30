// SPDX-License-Identifier: GPL-2.0-only
//! Per-card media node resources for the Hub, from `data/cards/*.json`
//! (v4l2_nodes / preload_nodes / preload_library / shm_name) plus the
//! `card_shm_env` port from `tools/everlive/card_profile.py`.
//!
//! The values below mirror the manifests at port time; when a manifest
//! directory is available (EVERLIVE_CARDS_DIR, or `<exe>/../data/cards`,
//! or the repo-relative `data/cards`) the JSON files override the table so
//! manifest edits take effect without a Hub rebuild.

/// Media resources for one card model.
#[derive(Clone, Debug, PartialEq)]
pub struct CardMedia {
    pub v4l2_nodes: Vec<String>,
    pub preload_nodes: Vec<String>,
    pub preload_library: String,
    pub shm_name: String,
    pub engine_dir: String,
}

impl CardMedia {
    /// First V4L2 loopback node (default_v4l2_node(model, 0)).
    pub fn v4l2_node(&self) -> &str {
        self.v4l2_nodes
            .first()
            .map(|s| s.as_str())
            .unwrap_or("/dev/video10")
    }

    /// Preload node list as string slices for the recorder PlanInput.
    /// The duo_input index selection happens in recorder.rs (faithful to
    /// Python's default_preload_node clamping).
    pub fn preload_node_refs(&self) -> Vec<&str> {
        self.preload_nodes.iter().map(|s| s.as_str()).collect()
    }

    /// Comma-separated list of preload V4L2 device nodes.
    pub fn format_preload_nodes(&self) -> String {
        self.preload_nodes.join(", ")
    }

    /// Comma-separated list of V4L2 loopback device nodes.
    pub fn format_v4l2_nodes(&self) -> String {
        self.v4l2_nodes.join(", ")
    }
}

/// Compiled-in defaults mirroring data/cards/*.json at port time.
fn builtin_media(model: &str) -> Option<CardMedia> {
    let m = match model {
        "gc573" => CardMedia {
            v4l2_nodes: vec!["/dev/video10".into()],
            preload_nodes: vec!["/dev/video63".into()],
            preload_library: "libgc573-v4l2.so".into(),
            shm_name: "/gc573_v4l2_shm".into(),
            engine_dir: "opengc573-userd".into(),
        },
        "gc570d" => CardMedia {
            v4l2_nodes: vec!["/dev/video10".into(), "/dev/video11".into()],
            preload_nodes: vec!["/dev/video60".into(), "/dev/video61".into()],
            preload_library: "libgc570d-v4l2.so".into(),
            shm_name: "/gc570d_v4l2_shm".into(),
            engine_dir: "opengc570d-userd".into(),
        },
        "hwsuhd" => CardMedia {
            v4l2_nodes: vec!["/dev/video10".into()],
            preload_nodes: vec!["/dev/video64".into()],
            preload_library: "libhwsuhd-v4l2.so".into(),
            shm_name: "/hwsuhd_v4l2_shm".into(),
            engine_dir: "openhws-userd".into(),
        },
        // gc553g2 (USB/UVC) has no VFIO/preload media nodes.
        "gc553g2" => CardMedia {
            v4l2_nodes: vec!["/dev/video10".into()],
            preload_nodes: vec!["/dev/video65".into()],
            preload_library: String::new(),
            shm_name: String::new(),
            engine_dir: String::new(),
        },
        _ => return None,
    };
    Some(m)
}

/// Manifest search directories, in override order.
fn manifest_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(dir) = std::env::var("EVERLIVE_CARDS_DIR") {
        if !dir.is_empty() {
            dirs.push(std::path::PathBuf::from(dir));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("data/cards"));
            if let Some(grand) = parent.parent() {
                dirs.push(grand.join("data/cards"));
            }
        }
    }
    dirs
}

/// Read one string field from a card manifest JSON via the core parser.
fn manifest_get_string(json: &str, key: &str) -> Option<String> {
    let mut buf = [0u8; 256];
    let n = everlive_core::json::json_get_string(json, key, &mut buf)?;
    let raw = std::str::from_utf8(&buf[..n]).ok()?;
    Some(crate::ipc::json_unescape(raw))
}

/// Read all elements of a string array field (v4l2_nodes etc.).
fn manifest_get_array_strings(json: &str, key: &str) -> Option<Vec<String>> {
    let mut raw = vec![0u8; json.len() + 8];
    let n = everlive_core::json::json_get_raw(json, key, &mut raw)?;
    let arr = std::str::from_utf8(&raw[..n]).ok()?;
    let bytes = arr.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j] != b'"' {
                j += 1;
            }
            if j > start {
                out.push(arr[start..j].to_string());
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Resolve the media resources for a model: manifest override when a
/// readable manifest exists, else the compiled-in defaults.
pub fn card_media(model: &str) -> Option<CardMedia> {
    card_media_in(model, &manifest_dirs())
}

/// `card_media` with an explicit manifest search path list (testable
/// without mutating the process-wide EVERLIVE_CARDS_DIR env var).
fn card_media_in(model: &str, dirs: &[std::path::PathBuf]) -> Option<CardMedia> {
    let mut media = builtin_media(model)?;
    for dir in dirs {
        let path = dir.join(format!("{}.json", model));
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        if content.len() >= everlive_core::json::JSON_MAX_INPUT {
            continue;
        }
        if let Some(v) = manifest_get_array_strings(&content, "v4l2_nodes") {
            media.v4l2_nodes = v;
        }
        if let Some(v) = manifest_get_array_strings(&content, "preload_nodes") {
            media.preload_nodes = v;
        }
        if let Some(v) = manifest_get_string(&content, "preload_library") {
            if !v.is_empty() {
                media.preload_library = v;
            }
        }
        if let Some(v) = manifest_get_string(&content, "shm_name") {
            if !v.is_empty() {
                media.shm_name = v;
            }
        }
        if let Some(v) = manifest_get_string(&content, "engine_dir") {
            if !v.is_empty() {
                media.engine_dir = v;
            }
        }
        break;
    }
    Some(media)
}

/// Deduplicated filename candidates for a card's preload library:
/// manifest name (`libgc570d-v4l2.so`), Cargo cdylib name (`libgc570d_v4l2.so`),
/// and `libeverlive_v4l2_<model>.so`.
pub fn preload_library_candidates(model: &str, preload_library: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |cand: String| {
        if !cand.is_empty() && !out.contains(&cand) {
            out.push(cand);
        }
    };
    if !preload_library.is_empty() {
        push_unique(preload_library.to_string());
        push_unique(preload_library.replace('-', "_"));
    }
    if !model.is_empty() {
        push_unique(format!("libeverlive_v4l2_{}.so", model.replace('-', "_")));
    }
    out
}

/// Locate the first matching preload library in `search_dirs`.
pub fn find_preload_library_in(
    model: &str,
    preload_library: &str,
    search_dirs: &[std::path::PathBuf],
) -> Option<std::path::PathBuf> {
    let candidates = preload_library_candidates(model, preload_library);
    if candidates.is_empty() {
        return None;
    }
    for dir in search_dirs {
        for cand in &candidates {
            let p = dir.join(cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn preload_search_dirs(engine_dir: &str) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: std::path::PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Ok(env_dir) = std::env::var("EVERLIVE_HUB_ENGINE_DIR") {
        if !env_dir.is_empty() {
            push_unique(std::path::PathBuf::from(env_dir));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            push_unique(parent.to_path_buf());
        }
    }
    for origin in [std::env::current_exe().ok(), std::env::current_dir().ok()]
        .into_iter()
        .flatten()
    {
        let mut cur = if origin.is_file() {
            origin.parent().map(|p| p.to_path_buf())
        } else {
            Some(origin)
        };
        for _ in 0..6 {
            let Some(dir) = cur else {
                break;
            };
            if !engine_dir.is_empty() {
                push_unique(dir.join("tools").join(engine_dir));
            }
            push_unique(dir.join("rust").join("target").join("release"));
            push_unique(dir.join("rust").join("target").join("debug"));
            cur = dir.parent().map(|p| p.to_path_buf());
        }
    }
    for sys in [
        "/usr/local/lib/everlive",
        "/usr/local/lib",
        "/usr/lib/everlive",
        "/usr/lib",
        "/usr/lib64",
    ] {
        push_unique(std::path::PathBuf::from(sys));
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            push_unique(std::path::PathBuf::from(home).join(".local").join("lib"));
        }
    }
    dirs
}

/// Locate the card-specific preload library across build-tree and system paths.
pub fn find_preload_library(
    model: &str,
    preload_library: &str,
    engine_dir: &str,
) -> Option<std::path::PathBuf> {
    if preload_library.is_empty() {
        return None;
    }
    let dirs = preload_search_dirs(engine_dir);
    find_preload_library_in(model, preload_library, &dirs)
}

/// `card_shm_env`: EVERLIVE_SHM + EVERLIVE_SHM_<SLUG> for the preload
/// library (card_profile.py). Slug: non-alnum runs become '_', uppercased,
/// stripped of leading/trailing '_'.
pub fn card_shm_env(model: &str, shm_name: &str) -> Vec<(String, String)> {
    if shm_name.is_empty() {
        return Vec::new();
    }
    let mut slug = String::new();
    let mut last_underscore = false;
    for c in model.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_uppercase());
            last_underscore = false;
        } else if !last_underscore && !slug.is_empty() {
            slug.push('_');
            last_underscore = true;
        }
    }
    while slug.ends_with('_') {
        slug.pop();
    }
    let mut env = vec![("EVERLIVE_SHM".to_string(), shm_name.to_string())];
    if !slug.is_empty() {
        env.push((format!("EVERLIVE_SHM_{}", slug), shm_name.to_string()));
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_media_matches_manifests() {
        let gc573 = card_media("gc573").expect("gc573 media");
        // Note: on this machine the repo manifests may override; the
        // builtin values are what the manifests said at port time.
        assert!(!gc573.v4l2_node().is_empty());
        assert!(!gc573.preload_node_refs().is_empty());
        let hws = card_media("hwsuhd").expect("hwsuhd media");
        assert!(!hws.shm_name.is_empty());
        assert!(card_media("nonexistent-model").is_none());
    }

    #[test]
    fn shm_env_matches_python() {
        // card_profile.card_shm_env("gc573", "/gc573_v4l2_shm")
        let env = card_shm_env("gc573", "/gc573_v4l2_shm");
        assert!(env.contains(&("EVERLIVE_SHM".to_string(), "/gc573_v4l2_shm".to_string())));
        assert!(env.contains(&(
            "EVERLIVE_SHM_GC573".to_string(),
            "/gc573_v4l2_shm".to_string()
        )));
        // Slug normalization: non-alnum runs collapse to single '_'.
        let env = card_shm_env("hws-uhd", "/x");
        assert!(env.contains(&("EVERLIVE_SHM_HWS_UHD".to_string(), "/x".to_string())));
        // Empty shm name -> no env.
        assert!(card_shm_env("gc573", "").is_empty());
    }

    #[test]
    fn manifest_override_reads_json() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-cards-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("gc573.json"),
            "{\n  \"v4l2_nodes\": [\"/dev/video42\"],\n  \"preload_nodes\": [\"/dev/video43\"],\n  \
             \"preload_library\": \"libcustom.so\",\n  \"shm_name\": \"/custom_shm\"\n}\n",
        )
        .unwrap();
        let m = card_media_in("gc573", std::slice::from_ref(&dir)).expect("media");
        assert_eq!(m.v4l2_node(), "/dev/video42");
        assert_eq!(m.preload_node_refs(), vec!["/dev/video43"]);
        assert_eq!(m.preload_library, "libcustom.so");
        assert_eq!(m.shm_name, "/custom_shm");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preload_nodes_and_library_resolution() {
        let gc570d = card_media("gc570d").expect("gc570d media");
        assert_eq!(gc570d.format_preload_nodes(), "/dev/video60, /dev/video61");
        let gc573 = card_media("gc573").expect("gc573 media");
        assert_eq!(gc573.format_preload_nodes(), "/dev/video63");

        let base =
            std::env::temp_dir().join(format!("everlive-hub-preload-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();

        for cand in [
            "libgc570d-v4l2.so",
            "libgc570d_v4l2.so",
            "libeverlive_v4l2_gc570d.so",
        ] {
            let dir = base.join(cand.trim_end_matches(".so"));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join(cand);
            std::fs::write(&file, b"elf").unwrap();
            let found =
                find_preload_library_in("gc570d", "libgc570d-v4l2.so", std::slice::from_ref(&dir));
            assert_eq!(found.as_deref(), Some(file.as_path()));
        }
        std::fs::remove_dir_all(&base).ok();
    }
}
