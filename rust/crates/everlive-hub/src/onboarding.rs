// SPDX-License-Identifier: GPL-2.0-only
//! First-run onboarding / diagnostics checklist, ported from
//! `tools/everlive/everlive_onboarding.py` (`evaluate_onboarding_state`,
//! `engine_search_paths`, `install_command_for_model`,
//! `bind_command_for_card`, `describe_missing_engine`, `read_log_tail`).
//!
//! The 6-step checklist (card detected -> VFIO bound -> engine running ->
//! capture node -> audio -> record test) is computed as a pure function of
//! Hub state so it is fully unit-testable. The doctor-check-based
//! permission-failure classification (`classify_permission_failure`) is
//! represented as an input (`Option<PermissionFailure>`); the Hub passes
//! None today and shows raw statuses instead — documented deviation from
//! the Python wizard, which shells out to `everlive-ctl doctor`.

use std::path::{Path, PathBuf};

/// `OnboardingStep` (status: "done" | "action" | "pending").
#[derive(Clone, Debug, PartialEq)]
pub struct OnboardingStep {
    pub key: &'static str,
    pub title: String,
    pub status: &'static str,
    pub detail: String,
    pub fix: String,
    pub command: String,
}

/// `OnboardingState`.
#[derive(Clone, Debug)]
pub struct OnboardingState {
    pub needs_banner: bool,
    pub headline: String,
    pub summary: String,
    pub primary_step: String,
    pub steps: Vec<OnboardingStep>,
    pub unbound_cards: Vec<CardInfo>,
}

/// One card as seen by the checklist (model/name/pci/driver).
#[derive(Clone, Debug, PartialEq)]
pub struct CardInfo {
    pub model: String,
    pub name: String,
    pub pci: String,
    /// Bound driver name ("vfio-pci" when bound); empty for USB cards.
    pub driver: String,
}

impl CardInfo {
    pub fn is_pci(&self) -> bool {
        !self.pci.is_empty()
    }
}

/// Permission failure classification result (input to the checklist).
#[derive(Clone, Debug)]
pub struct PermissionFailure {
    pub title: String,
    pub summary: String,
    pub fix_note: String,
    pub fix_command: String,
}

/// `RecoveryInfo` for a missing engine binary.
#[derive(Clone, Debug)]
pub struct RecoveryInfo {
    pub kind: &'static str,
    pub title: String,
    pub summary: String,
    pub fix_command: String,
    pub fix_note: String,
    pub searched_paths: Vec<String>,
}

/// `_VALID_MODEL_RE` = ^[a-z0-9_-]{1,32}$ (hand-rolled, no regex crate).
pub fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 32
        && model
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// `_VALID_BDF_RE` = ^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$!
pub fn valid_bdf(bdf: &str) -> bool {
    let b = bdf.as_bytes();
    if b.len() != 12 {
        return false;
    }
    let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
    // 4 hex, ':', 2 hex, ':', 2 hex, '.', [0-7]
    b[0..4].iter().all(|&c| hex(c))
        && b[4] == b':'
        && b[5..7].iter().all(|&c| hex(c))
        && b[7] == b':'
        && b[8..10].iter().all(|&c| hex(c))
        && b[10] == b'.'
        && (b'0'..=b'7').contains(&b[11])
}

/// Resolve `everlive-vfio-bind` across explicit installed paths and ancestor
/// `packaging/libexec/everlive-vfio-bind` locations under `search_roots`.
pub fn resolve_vfio_bind_helper_in(
    installed: &[&str],
    search_roots: &[std::path::PathBuf],
) -> Option<String> {
    for &candidate in installed {
        if is_executable(candidate) {
            return Some(candidate.to_string());
        }
    }
    for root in search_roots {
        for anc in root.ancestors().take(6) {
            let cand = anc.join("packaging/libexec/everlive-vfio-bind");
            let cand_str = cand.to_string_lossy();
            if is_executable(&cand_str) {
                return Some(cand_str.into_owned());
            }
        }
    }
    None
}

/// Resolve an existing, executable `everlive-vfio-bind` helper path
/// (installed `/usr/local/libexec`, `/usr/libexec`, or repo-local
/// `packaging/libexec/everlive-vfio-bind`).
pub fn resolve_vfio_bind_helper_path() -> Option<String> {
    let mut search_roots = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        search_roots.push(dir);
    }
    if let Ok(dir) = std::env::var("EVERLIVE_HUB_ENGINE_DIR") {
        if !dir.is_empty() {
            search_roots.push(std::path::PathBuf::from(dir));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        search_roots.push(cwd);
    }
    resolve_vfio_bind_helper_in(
        &[
            "/usr/local/libexec/everlive-vfio-bind",
            "/usr/libexec/everlive-vfio-bind",
        ],
        &search_roots,
    )
}

/// `resolve_vfio_bind_helper` (installed locations first, then repo-local
/// fallback, or default `/usr/local/libexec/everlive-vfio-bind` for display).
pub fn resolve_vfio_bind_helper() -> String {
    resolve_vfio_bind_helper_path()
        .unwrap_or_else(|| "/usr/local/libexec/everlive-vfio-bind".to_string())
}

fn is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// `bind_command_for_card`: validated bind argv, empty when invalid.
pub fn bind_command_for_card(card: &CardInfo) -> Vec<String> {
    let model = card.model.trim().to_ascii_lowercase();
    let pci = card.pci.trim().to_ascii_lowercase();
    if !valid_model(&model) || !valid_bdf(&pci) {
        return Vec::new();
    }
    vec![
        resolve_vfio_bind_helper(),
        "--card".to_string(),
        model,
        "--bdf".to_string(),
        pci,
        "--bind".to_string(),
    ]
}

/// `engine_search_paths`: ordered, de-duplicated search list.
pub fn engine_search_paths(
    binary_name: &str,
    engine_dir: &str,
    path_env: Option<&str>,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if !engine_dir.is_empty() {
        candidates.push(format!("{}/{}", engine_dir, binary_name));
    }
    let raw_path = path_env
        .map(|p| p.to_string())
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    for entry in raw_path.split(':') {
        if !entry.is_empty() {
            candidates.push(format!("{}/{}", entry, binary_name));
        }
    }
    for sys_dir in ["/usr/local/bin", "/usr/bin"] {
        candidates.push(format!("{}/{}", sys_dir, binary_name));
    }
    let mut seen = std::collections::HashSet::new();
    let mut unique = Vec::new();
    for cand in candidates {
        // normpath equivalent for these simple absolute paths: collapse
        // duplicate slashes and trailing slash.
        let norm = normalize_path(&cand);
        if seen.insert(norm.clone()) {
            unique.push(norm);
        }
    }
    unique
}

fn normalize_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    let mut last_slash = false;
    for c in p.chars() {
        if c == '/' {
            if last_slash {
                continue;
            }
            last_slash = true;
        } else {
            last_slash = false;
        }
        out.push(c);
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// `install_command_for_model`.
pub fn install_command_for_model(model: &str) -> &'static str {
    if model.trim().eq_ignore_ascii_case("hwsuhd") {
        "make hwsuhd && sudo make install-hws"
    } else {
        "sudo ./install.sh"
    }
}

/// `describe_missing_engine`.
pub fn describe_missing_engine(
    binary_name: &str,
    engine_dir: &str,
    model: &str,
    path_env: Option<&str>,
) -> RecoveryInfo {
    let searched = engine_search_paths(binary_name, engine_dir, path_env);
    let install_cmd = install_command_for_model(model);
    let paths_preview = searched
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    RecoveryInfo {
        kind: "engine_missing",
        title: "Userspace Engine Missing".to_string(),
        summary: format!(
            "Capture engine binary '{}' not found. Searched: {}",
            binary_name, paths_preview
        ),
        fix_command: install_cmd.to_string(),
        fix_note: "Build and install EverLive, then click Start Engine.".to_string(),
        searched_paths: searched,
    }
}

/// `read_log_tail`: last `max_lines` lines of a log file.
pub fn read_log_tail(log_path: &str, max_lines: usize) -> Vec<String> {
    if log_path.is_empty() || max_lines == 0 {
        return Vec::new();
    }
    let Ok(content) = std::fs::read_to_string(log_path) else {
        return Vec::new();
    };
    let lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].to_vec()
}

/// Inputs to `evaluate_onboarding_state` (the Python kwargs).
pub struct OnboardingInput<'a> {
    pub cards: &'a [CardInfo],
    pub perm_failure: Option<&'a PermissionFailure>,
    pub engine_binary_found: Option<bool>,
    pub engine_running: Option<bool>,
    pub engine_searched_paths: &'a [String],
    pub engine_install_cmd: &'a str,
    pub capture_node_ready: Option<bool>,
    pub capture_node_detail: &'a str,
    pub audio_tap_ready: Option<bool>,
    pub audio_present: Option<bool>,
    pub record_test_ok: Option<bool>,
    pub record_test_detail: &'a str,
    pub record_test_fix: &'a str,
    pub dismissed: bool,
    pub completed: bool,
}

fn step(key: &'static str, title: &str, status: &'static str, detail: String) -> OnboardingStep {
    OnboardingStep {
        key,
        title: title.to_string(),
        status,
        detail,
        fix: String::new(),
        command: String::new(),
    }
}

/// `evaluate_onboarding_state`: the 6-step first-run checklist, ported
/// line-for-line from the Python original.
pub fn evaluate_onboarding_state(input: &OnboardingInput<'_>) -> OnboardingState {
    let card_list = input.cards;
    let pci_cards: Vec<&CardInfo> = card_list.iter().filter(|c| c.is_pci()).collect();
    let unbound_cards: Vec<CardInfo> = pci_cards
        .iter()
        .filter(|c| c.driver != "vfio-pci")
        .map(|c| (*c).clone())
        .collect();
    let perm_failure = input.perm_failure;

    // 1. Card Detected
    let step_detect = if !card_list.is_empty() {
        let names = card_list
            .iter()
            .map(|c| {
                if !c.name.is_empty() {
                    c.name.clone()
                } else if !c.model.is_empty() {
                    c.model.clone()
                } else {
                    "Card".to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        step(
            "detect",
            "1. Card Detected",
            "done",
            format!("Detected {} card(s): {}", card_list.len(), names),
        )
    } else {
        let mut s = step(
            "detect",
            "1. Card Detected",
            "action",
            "No supported PCIe/USB capture card detected.".to_string(),
        );
        s.fix = "Check PCIe/USB connection, then click Re-Detect or run: lspci -nn | grep -iE '1461|8888|1f33'".to_string();
        s
    };

    // 2. Bound (VFIO + host permissions)
    let step_bind = if card_list.is_empty() {
        let mut s = step(
            "bind",
            "2. Card Bound",
            "pending",
            "Detect a capture card first.".to_string(),
        );
        s.fix = "Insert and detect a supported capture card.".to_string();
        s
    } else if pci_cards.is_empty() {
        if let Some(pf) = perm_failure {
            let mut s = step("bind", "2. Card Bound", "action", pf.summary.clone());
            s.fix = pf.fix_note.clone();
            s.command = pf.fix_command.clone();
            s
        } else {
            step(
                "bind",
                "2. Card Bound",
                "done",
                "USB/UVC card detected — no VFIO binding needed.".to_string(),
            )
        }
    } else if !unbound_cards.is_empty() {
        let first = &unbound_cards[0];
        let cmd = bind_command_for_card(first);
        let cmd_str = if cmd.is_empty() {
            String::new()
        } else {
            format!("sudo {}", cmd.join(" "))
        };
        let label = if !first.name.is_empty() {
            first.name.clone()
        } else if !first.model.is_empty() {
            first.model.clone()
        } else {
            first.pci.clone()
        };
        let mut s = step(
            "bind",
            "2. Card Bound",
            "action",
            format!("Card detected, not bound to vfio-pci ({}).", label),
        );
        s.fix = "Click Bind to attach vfio-pci, or run the command below.".to_string();
        s.command = cmd_str;
        s
    } else if let Some(pf) = perm_failure {
        let mut s = step("bind", "2. Card Bound", "action", pf.summary.clone());
        s.fix = pf.fix_note.clone();
        s.command = pf.fix_command.clone();
        s
    } else {
        step(
            "bind",
            "2. Card Bound",
            "done",
            format!("All {} PCIe card(s) bound to vfio-pci.", pci_cards.len()),
        )
    };

    // 3. Engine Running
    let step_engine = if input.engine_binary_found == Some(false) {
        let paths_preview = input
            .engine_searched_paths
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let extra = if paths_preview.is_empty() {
            String::new()
        } else {
            format!(" Searched: {}", paths_preview)
        };
        let mut s = step(
            "engine",
            "3. Engine Running",
            "action",
            format!("Userspace capture engine binary not found.{}", extra),
        );
        s.fix = "Build and install EverLive, then click Start Engine.".to_string();
        s.command = if input.engine_install_cmd.is_empty() {
            "sudo ./install.sh".to_string()
        } else {
            input.engine_install_cmd.to_string()
        };
        s
    } else if input.engine_running == Some(true) {
        step(
            "engine",
            "3. Engine Running",
            "done",
            "Capture engine is running.".to_string(),
        )
    } else if card_list.is_empty() || !unbound_cards.is_empty() {
        let mut s = step(
            "engine",
            "3. Engine Running",
            "pending",
            "Bind the capture card before starting the engine.".to_string(),
        );
        s.fix = "Complete step 2, then click Start Engine.".to_string();
        s
    } else {
        let mut s = step(
            "engine",
            "3. Engine Running",
            if input.engine_running == Some(false) {
                "action"
            } else {
                "pending"
            },
            "Capture engine is stopped.".to_string(),
        );
        s.fix = "Click Start Engine to launch capture.".to_string();
        s
    };

    // 4. Capture Node Present
    let step_node = match input.capture_node_ready {
        Some(true) => step(
            "capture_node",
            "4. Capture Node Present",
            "done",
            if input.capture_node_detail.is_empty() {
                "Capture node (SHM / V4L2) is present.".to_string()
            } else {
                input.capture_node_detail.to_string()
            },
        ),
        Some(false) => {
            let mut s = step(
                "capture_node",
                "4. Capture Node Present",
                "action",
                if input.capture_node_detail.is_empty() {
                    "No SHM or V4L2 capture node detected yet.".to_string()
                } else {
                    input.capture_node_detail.to_string()
                },
            );
            s.fix =
                "Start the capture engine or load v4l2loopback, then click Check Node.".to_string();
            s
        }
        None => {
            let mut s = step(
                "capture_node",
                "4. Capture Node Present",
                "pending",
                "Check SHM framestore or V4L2 loopback node.".to_string(),
            );
            s.fix = "Click Check Node after starting the engine.".to_string();
            s
        }
    };

    // 5. Audio Present
    let eff_audio = input.audio_present.or(input.audio_tap_ready);
    let step_audio = match eff_audio {
        Some(true) => step(
            "audio",
            "5. Audio Present",
            "done",
            "PipeWire capture sink 'everlive-capture-audio' is ready.".to_string(),
        ),
        Some(false) => {
            let mut s = step(
                "audio",
                "5. Audio Present",
                "action",
                "PipeWire sink 'everlive-capture-audio' not detected.".to_string(),
            );
            s.fix = "Install 50-everlive-capture.conf and restart PipeWire: systemctl --user restart pipewire".to_string();
            s
        }
        None => {
            let mut s = step(
                "audio",
                "5. Audio Present",
                "pending",
                "Verify PipeWire audio routing and capture sink.".to_string(),
            );
            s.fix = "Click Test Audio to verify PipeWire sink.".to_string();
            s
        }
    };

    // 6. Record Test
    let step_rec = match input.record_test_ok {
        Some(true) => step(
            "record_test",
            "6. Record Test",
            "done",
            if input.record_test_detail.is_empty() {
                "Synthetic ffmpeg record test passed.".to_string()
            } else {
                input.record_test_detail.to_string()
            },
        ),
        Some(false) => {
            let mut s = step(
                "record_test",
                "6. Record Test",
                "action",
                if input.record_test_detail.is_empty() {
                    "Record test failed.".to_string()
                } else {
                    input.record_test_detail.to_string()
                },
            );
            s.fix = if input.record_test_fix.is_empty() {
                "Ensure ffmpeg is installed and recording folder is writable.".to_string()
            } else {
                input.record_test_fix.to_string()
            };
            s
        }
        None => {
            let mut s = step(
                "record_test",
                "6. Record Test",
                "pending",
                "Run a quick synthetic encode test to verify recording.".to_string(),
            );
            s.fix = "Click Record Test to verify ffmpeg and recording folder.".to_string();
            s
        }
    };

    let steps = vec![
        step_detect,
        step_bind,
        step_engine,
        step_node,
        step_audio,
        step_rec,
    ];

    let mut primary_step = "done";
    for st in &steps {
        if st.status == "action" || st.status == "pending" {
            primary_step = st.key;
            break;
        }
    }

    let has_critical_issue = !unbound_cards.is_empty()
        || perm_failure.is_some()
        || card_list.is_empty()
        || input.engine_binary_found == Some(false);
    let needs_banner = if input.completed && !has_critical_issue {
        false
    } else if has_critical_issue {
        true
    } else {
        !input.dismissed
    };

    let (headline, summary) = if card_list.is_empty() {
        (
            "No Capture Card Detected".to_string(),
            "Connect a supported card or run the Setup Wizard to inspect PCI/USB devices."
                .to_string(),
        )
    } else if !unbound_cards.is_empty() {
        let n = unbound_cards.len();
        let headline = if n == 1 {
            "Card detected, not bound → Bind".to_string()
        } else {
            format!("{} cards detected, not bound → Bind", n)
        };
        (headline, steps[1].detail.clone())
    } else if let Some(pf) = perm_failure {
        (pf.title.clone(), pf.summary.clone())
    } else if input.engine_binary_found == Some(false) {
        (
            "Userspace Engine Missing".to_string(),
            steps[2].detail.clone(),
        )
    } else if !input.completed {
        (
            "Finish First-Run Checklist".to_string(),
            "Verify engine, capture node, audio, and record test.".to_string(),
        )
    } else {
        (
            "Setup Complete".to_string(),
            "Capture card, engine, node, audio, and recording are ready.".to_string(),
        )
    };

    OnboardingState {
        needs_banner,
        headline,
        summary,
        primary_step: primary_step.to_string(),
        steps,
        unbound_cards,
    }
}

/// Classify `everlive-ctl doctor --json` output into a structured
/// `PermissionFailure` when an environment/permission check fails.
pub fn classify_doctor_json(json: &str) -> Option<PermissionFailure> {
    let mut parser = everlive_core::jsmn::Parser::new();
    let mut tokens = [everlive_core::jsmn::Token::UNINITIALIZED; 512];
    let count = everlive_core::jsmn::parse(&mut parser, json.as_bytes(), Some(&mut tokens)).ok()?;
    if count == 0 {
        return None;
    }

    let mut checks_idx: Option<usize> = None;
    let mut i = 1usize;
    while i + 1 < count {
        let tok = tokens[i];
        if tok.parent == 0 && tok.typ == everlive_core::jsmn::JsmnType::String && tok.size == 1 {
            let ks = tok.start.max(0) as usize;
            let ke = tok.end.max(0) as usize;
            if ks <= ke && ke <= json.len() && &json[ks..ke] == "checks" {
                checks_idx = Some(i + 1);
                break;
            }
        }
        i += 1;
    }
    let arr_idx = checks_idx? as i32;
    if tokens[arr_idx as usize].typ != everlive_core::jsmn::JsmnType::Array {
        return None;
    }

    let mut best: Option<(u8, PermissionFailure)> = None;
    for tok in tokens.iter().take(count) {
        if tok.parent != arr_idx || tok.typ != everlive_core::jsmn::JsmnType::Object {
            continue;
        }
        let obj_slice = &json[tok.start.max(0) as usize..tok.end.max(0) as usize];
        let mut buf = [0u8; 512];
        let get = |k: &str, b: &mut [u8; 512]| -> String {
            everlive_core::json::json_get_string(obj_slice, k, b)
                .and_then(|n| std::str::from_utf8(&b[..n]).ok())
                .map(crate::ipc::json_unescape)
                .unwrap_or_default()
        };
        let status = get("status", &mut buf);
        if status != "fail" && status != "error" {
            continue;
        }
        let id = get("id", &mut buf);
        let detail = get("detail", &mut buf);
        let fix = get("fix", &mut buf);

        let (prio, title, fallback_note, fallback_cmd) = match id.as_str() {
            "kernel.iommu" => (
                0u8,
                "IOMMU is disabled in kernel/BIOS",
                "Enable Intel VT-d or AMD-Vi/IOMMU in BIOS and add iommu=pt (plus intel_iommu=on on Intel) to kernel parameters.",
                "",
            ),
            "vfio.group_node" | "user.video_group" => (
                1u8,
                "VFIO / video group permission denied",
                "Add your user to the video/render/vfio group or apply EverLive udev rules, then re-login.",
                "sudo usermod -aG video \"$USER\"",
            ),
            "user.memlock" => (
                2u8,
                "Insufficient DMA memlock / cap_ipc_lock",
                "Grant cap_ipc_lock=+ep on the engine binary or raise RLIMIT_MEMLOCK to at least 64 MB.",
                "sudo setcap cap_ipc_lock=+ep <engine-binary>",
            ),
            "deps.pipewire" => (
                3u8,
                "PipeWire runtime/CLI unavailable",
                "Install PipeWire / wireplumber / pipewire-pulse so virtual audio routing works.",
                "",
            ),
            _ => (
                4u8,
                "Environment check failed",
                "Run `everlive-ctl doctor` for full diagnostics.",
                "everlive-ctl doctor",
            ),
        };

        let cand = PermissionFailure {
            title: title.to_string(),
            summary: if detail.is_empty() {
                format!("Doctor check `{}` failed", id)
            } else {
                detail
            },
            fix_note: if fix.is_empty() {
                fallback_note.to_string()
            } else {
                fix.clone()
            },
            fix_command: if !fix.is_empty() {
                fix
            } else {
                fallback_cmd.to_string()
            },
        };
        if match &best {
            None => true,
            Some((p, _)) => prio < *p,
        } {
            best = Some((prio, cand));
        }
    }
    best.map(|(_, f)| f)
}

/// Run `everlive-ctl doctor --json` and classify any failing environment check.
pub fn run_doctor_classifier() -> Option<PermissionFailure> {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("everlive-ctl")))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned());
    let bin = sibling.or_else(|| crate::recorder::which("everlive-ctl"))?;
    let out = std::process::Command::new(bin)
        .args(["doctor", "--json"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    classify_doctor_json(&text)
}

/// Card-aware system driver setup requirement for one-click `everlive-ctl setup-system`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverSetupKind {
    None,
    UsbPermissions,
    PcieDriver { iommu_missing: bool },
}

fn udev_rule_exists(rule: &str, etc_udev_dir: Option<&Path>, usr_udev_dir: Option<&Path>) -> bool {
    let etc = etc_udev_dir.unwrap_or_else(|| Path::new("/etc/udev/rules.d"));
    let usr = usr_udev_dir.unwrap_or_else(|| Path::new("/usr/lib/udev/rules.d"));
    etc.join(rule).is_file() || usr.join(rule).is_file()
}

/// Detect whether the selected card needs one-click privileged system setup.
pub fn detect_driver_setup_need(
    card: &CardInfo,
    iommu_groups_dir: Option<&Path>,
    etc_udev_dir: Option<&Path>,
    usr_udev_dir: Option<&Path>,
) -> DriverSetupKind {
    if !card.is_pci() {
        if card.model == "gc553g2"
            && !udev_rule_exists("70-everlive-gc553.rules", etc_udev_dir, usr_udev_dir)
        {
            return DriverSetupKind::UsbPermissions;
        }
        return DriverSetupKind::None;
    }

    let iommu_dir = iommu_groups_dir.unwrap_or_else(|| Path::new("/sys/kernel/iommu_groups"));
    let iommu_missing = std::fs::read_dir(iommu_dir)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true);

    let rules_ok = udev_rule_exists("70-everlive-vfio.rules", etc_udev_dir, usr_udev_dir);
    let bound = card.driver == "vfio-pci";
    if !rules_ok || !bound {
        DriverSetupKind::PcieDriver { iommu_missing }
    } else {
        DriverSetupKind::None
    }
}

/// True when `everlive-hub` is running from inside an AppImage FUSE mount.
pub fn is_running_in_appimage(
    exe_path: &Path,
    appimage_env: Option<&str>,
    appdir_env: Option<&str>,
) -> bool {
    appimage_env.is_some_and(|s| !s.is_empty())
        || appdir_env.is_some_and(|s| !s.is_empty())
        || exe_path.to_string_lossy().contains("/.mount_")
}

/// Build the `everlive-ctl setup-system` argument list for `pkexec`.
pub fn build_setup_system_args(
    ctl_path: &Path,
    card_slug: &str,
    pci_bdf: Option<&str>,
    source_dir: &Path,
) -> Vec<String> {
    let mut args = vec![
        ctl_path.to_string_lossy().into_owned(),
        "setup-system".to_string(),
        "--card".to_string(),
        card_slug.to_string(),
        "--source-dir".to_string(),
        source_dir.to_string_lossy().into_owned(),
    ];
    if let Some(bdf) = pci_bdf.filter(|s| !s.is_empty()) {
        args.push("--pci".to_string());
        args.push(bdf.to_string());
    }
    args
}

/// Copy `everlive-ctl`, `everlive-service`, the card's engine, and its V4L2 shim
/// into a root-readable `0755` directory outside the AppImage FUSE mount.
pub fn stage_appimage_setup_dir(
    src_dir: &Path,
    card_slug: &str,
    temp_root: &Path,
) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;

    let stage_dir = temp_root.join(format!("everlive-setup-{}", std::process::id()));
    std::fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("create {}: {}", stage_dir.display(), e))?;
    std::fs::set_permissions(&stage_dir, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {}", stage_dir.display(), e))?;

    let (engine_bin, shim_so) = match card_slug {
        "gc573" => (Some("gc573_user_streamer"), Some("libgc573_v4l2.so")),
        "gc570d" => (Some("opengc570d-userd"), Some("libgc570d_v4l2.so")),
        "hwsuhd" => (Some("hws_user_streamer"), Some("libhwsuhd_v4l2.so")),
        _ => (None, None),
    };

    let mut files = vec!["everlive-ctl", "everlive-service"];
    if let Some(e) = engine_bin {
        files.push(e);
    }
    if let Some(s) = shim_so {
        files.push(s);
    }

    let ctl_src = src_dir.join("everlive-ctl");
    if !ctl_src.is_file() {
        return Err(format!("missing {}", ctl_src.display()));
    }

    for name in files {
        let src = src_dir.join(name);
        if src.is_file() {
            let dst = stage_dir.join(name);
            std::fs::copy(&src, &dst)
                .map_err(|e| format!("copy {} -> {}: {}", src.display(), dst.display(), e))?;
            std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("chmod {}: {}", dst.display(), e))?;
        }
    }

    for lib_name in ["libeverlive-fg-native.so", "libeverlive-vk-pacer.so"] {
        let direct = src_dir.join(lib_name);
        let sibling_lib = src_dir
            .parent()
            .map(|p| p.join("lib").join(lib_name))
            .filter(|p| p.is_file());
        if let Some(lib_src) = if direct.is_file() {
            Some(direct)
        } else {
            sibling_lib
        } {
            let dst = stage_dir.join(lib_name);
            std::fs::copy(&lib_src, &dst)
                .map_err(|e| format!("copy {} -> {}: {}", lib_src.display(), dst.display(), e))?;
            std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o644))
                .map_err(|e| format!("chmod {}: {}", dst.display(), e))?;
        }
    }
    Ok(stage_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(model: &str, name: &str, pci: &str, driver: &str) -> CardInfo {
        CardInfo {
            model: model.to_string(),
            name: name.to_string(),
            pci: pci.to_string(),
            driver: driver.to_string(),
        }
    }

    fn base_input<'a>(cards: &'a [CardInfo]) -> OnboardingInput<'a> {
        OnboardingInput {
            cards,
            perm_failure: None,
            engine_binary_found: Some(true),
            engine_running: Some(false),
            engine_searched_paths: &[],
            engine_install_cmd: "",
            capture_node_ready: None,
            capture_node_detail: "",
            audio_tap_ready: None,
            audio_present: None,
            record_test_ok: None,
            record_test_detail: "",
            record_test_fix: "",
            dismissed: false,
            completed: false,
        }
    }

    #[test]
    fn validators_match_python_regexes() {
        assert!(valid_model("gc573"));
        assert!(valid_model("gc570d"));
        assert!(valid_model("hws_uhd-2"));
        assert!(!valid_model(""));
        assert!(!valid_model("GC573")); // uppercase rejected
        assert!(!valid_model("gc 573")); // space rejected
        assert!(!valid_model(&"a".repeat(33))); // too long
        assert!(valid_bdf("0000:01:00.0"));
        assert!(valid_bdf("0000:af:1b.7"));
        assert!(!valid_bdf("0000:01:00.8")); // function > 7
        assert!(!valid_bdf("0000:01:00")); // missing function
        assert!(!valid_bdf("0:01:00.0")); // short domain
        assert!(!valid_bdf("0000:0G:00.0")); // bad hex
    }

    #[test]
    fn bind_command_validation() {
        let good = card("gc573", "GC573", "0000:01:00.0", "");
        let cmd = bind_command_for_card(&good);
        assert_eq!(cmd.len(), 6);
        assert_eq!(
            &cmd[1..],
            ["--card", "gc573", "--bdf", "0000:01:00.0", "--bind"]
        );
        // Invalid model/BDF -> empty (no command injection surface).
        let bad = card("gc573; rm -rf /", "x", "0000:01:00.0", "");
        assert!(bind_command_for_card(&bad).is_empty());
        let bad_bdf = card("gc573", "x", "0000:01:00.9", "");
        assert!(bind_command_for_card(&bad_bdf).is_empty());
    }

    #[test]
    fn engine_search_paths_ordered_and_deduped() {
        let paths = engine_search_paths(
            "gc573_user_streamer",
            "/opt/everlive/bin",
            Some("/usr/bin:/opt/everlive/bin:/usr/local/bin"),
        );
        assert_eq!(paths[0], "/opt/everlive/bin/gc573_user_streamer");
        // Dedup: /opt/everlive/bin appears once despite PATH + engine_dir.
        let count = paths
            .iter()
            .filter(|p| *p == "/opt/everlive/bin/gc573_user_streamer")
            .count();
        assert_eq!(count, 1);
        assert!(paths.contains(&"/usr/bin/gc573_user_streamer".to_string()));
        assert!(paths.contains(&"/usr/local/bin/gc573_user_streamer".to_string()));
        // Empty engine_dir skips the first candidate.
        let paths2 = engine_search_paths("x", "", Some(""));
        assert_eq!(paths2, vec!["/usr/local/bin/x", "/usr/bin/x"]);
    }

    #[test]
    fn install_command_per_model() {
        assert_eq!(install_command_for_model("gc573"), "sudo ./install.sh");
        assert_eq!(
            install_command_for_model("hwsuhd"),
            "make hwsuhd && sudo make install-hws"
        );
        assert_eq!(
            install_command_for_model(" HWSUHD "),
            "make hwsuhd && sudo make install-hws"
        );
    }

    #[test]
    fn checklist_no_cards() {
        let cards: Vec<CardInfo> = Vec::new();
        let input = base_input(&cards);
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.headline, "No Capture Card Detected");
        assert!(st.needs_banner);
        assert_eq!(st.steps[0].status, "action");
        assert_eq!(st.steps[1].status, "pending");
        assert_eq!(st.primary_step, "detect");
    }

    #[test]
    fn checklist_unbound_card() {
        let cards = vec![card("gc573", "GC573", "0000:01:00.0", "snd_hda_intel")];
        let input = base_input(&cards);
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.headline, "Card detected, not bound → Bind");
        assert!(st.needs_banner);
        assert_eq!(st.steps[1].status, "action");
        assert!(st.steps[1].command.contains("--bind"));
        assert_eq!(st.unbound_cards.len(), 1);
        assert_eq!(st.primary_step, "bind");
    }

    #[test]
    fn checklist_bound_card_engine_stopped() {
        let cards = vec![card("gc573", "GC573", "0000:01:00.0", "vfio-pci")];
        let input = base_input(&cards);
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.steps[0].status, "done");
        assert_eq!(st.steps[1].status, "done");
        assert_eq!(st.steps[2].status, "action"); // engine_running = Some(false)
        assert_eq!(st.headline, "Finish First-Run Checklist");
        // No critical issue -> banner depends on dismissed flag.
        assert!(st.needs_banner); // not dismissed
        let mut input2 = base_input(&cards);
        input2.dismissed = true;
        let st2 = evaluate_onboarding_state(&input2);
        assert!(!st2.needs_banner);
    }

    #[test]
    fn checklist_engine_missing() {
        let cards = vec![card("gc573", "GC573", "0000:01:00.0", "vfio-pci")];
        let searched = vec!["/a/b".to_string(), "/c/d".to_string()];
        let mut input = base_input(&cards);
        input.engine_binary_found = Some(false);
        input.engine_searched_paths = &searched;
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.headline, "Userspace Engine Missing");
        assert_eq!(st.steps[2].status, "action");
        assert!(st.steps[2].detail.contains("Searched: /a/b, /c/d"));
        assert_eq!(st.steps[2].command, "sudo ./install.sh");
        assert!(st.needs_banner); // critical issue
    }

    #[test]
    fn checklist_usb_card_needs_no_binding() {
        let cards = vec![card("gc553g2", "GC553G2", "", "")];
        let input = base_input(&cards);
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.steps[1].status, "done");
        assert!(st.steps[1].detail.contains("USB/UVC"));
    }

    #[test]
    fn checklist_all_done() {
        let cards = vec![card("gc573", "GC573", "0000:01:00.0", "vfio-pci")];
        let mut input = base_input(&cards);
        input.engine_running = Some(true);
        input.capture_node_ready = Some(true);
        input.audio_present = Some(true);
        input.record_test_ok = Some(true);
        input.completed = true;
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.headline, "Setup Complete");
        assert!(!st.needs_banner);
        assert_eq!(st.primary_step, "done");
        assert!(st.steps.iter().all(|s| s.status == "done"));
    }

    #[test]
    fn checklist_permission_failure_input() {
        let cards = vec![card("gc573", "GC573", "0000:01:00.0", "vfio-pci")];
        let pf = PermissionFailure {
            title: "VFIO permissions missing".to_string(),
            summary: "Cannot open /dev/vfio/12".to_string(),
            fix_note: "Run the setcap helper".to_string(),
            fix_command: "sudo /usr/local/libexec/everlive-setcap".to_string(),
        };
        let mut input = base_input(&cards);
        input.perm_failure = Some(&pf);
        let st = evaluate_onboarding_state(&input);
        assert_eq!(st.headline, "VFIO permissions missing");
        assert_eq!(st.steps[1].status, "action");
        assert_eq!(
            st.steps[1].command,
            "sudo /usr/local/libexec/everlive-setcap"
        );
        assert!(st.needs_banner);
    }

    #[test]
    fn missing_engine_recovery_info() {
        let info =
            describe_missing_engine("gc573_user_streamer", "/opt/ev", "gc573", Some("/usr/bin"));
        assert_eq!(info.kind, "engine_missing");
        assert_eq!(info.fix_command, "sudo ./install.sh");
        assert!(info.summary.contains("gc573_user_streamer"));
        assert!(!info.searched_paths.is_empty());
        // HWS model gets its own install command.
        let info = describe_missing_engine("hws_user_streamer", "", "hwsuhd", Some(""));
        assert_eq!(info.fix_command, "make hwsuhd && sudo make install-hws");
    }

    #[test]
    fn log_tail_reads_last_lines() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-onb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("test.log");
        std::fs::write(&log, "l1\nl2\nl3\nl4\nl5\n").unwrap();
        let tail = read_log_tail(log.to_string_lossy().as_ref(), 2);
        assert_eq!(tail, vec!["l4".to_string(), "l5".to_string()]);
        assert!(read_log_tail("", 5).is_empty());
        assert!(read_log_tail(log.to_string_lossy().as_ref(), 0).is_empty());
        assert!(read_log_tail("/nonexistent/log", 5).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_vfio_bind_helper_falls_back_to_repo_packaging() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("everlive-hub-vfio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let helper_dir = dir.join("packaging/libexec");
        let exe_dir = dir.join("rust/target/release");
        std::fs::create_dir_all(&helper_dir).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();
        let helper = helper_dir.join("everlive-vfio-bind");
        std::fs::write(&helper, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = std::fs::metadata(&helper).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&helper, perms).unwrap();

        let resolved = resolve_vfio_bind_helper_in(
            &[
                "/nonexistent/everlive-vfio-bind-a",
                "/nonexistent/everlive-vfio-bind-b",
            ],
            &[exe_dir],
        );
        assert_eq!(resolved.as_deref(), helper.to_str());

        let empty =
            std::env::temp_dir().join(format!("everlive-hub-vfio-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            resolve_vfio_bind_helper_in(
                &[
                    "/nonexistent/everlive-vfio-bind-a",
                    "/nonexistent/everlive-vfio-bind-b",
                ],
                std::slice::from_ref(&empty),
            ),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn classify_doctor_json_extracts_priority_failures() {
        let ok_json = r#"{"ok":true,"errors":0,"warnings":0,"checks":[{"id":"kernel.iommu","status":"pass","detail":"ok","fix":""}]}"#;
        assert!(classify_doctor_json(ok_json).is_none());

        let fail_json = r#"{"ok":false,"errors":2,"checks":[{"id":"user.memlock","status":"fail","detail":"RLIMIT_MEMLOCK too low","fix":"sudo setcap cap_ipc_lock=+ep gc573"},{"id":"vfio.group_node","status":"fail","detail":"/dev/vfio/25 denied","fix":"sudo usermod -aG video everlite"}]}"#;
        let f = classify_doctor_json(fail_json).expect("should classify");
        assert!(f.title.contains("VFIO"));
        assert_eq!(f.summary, "/dev/vfio/25 denied");
        assert_eq!(f.fix_command, "sudo usermod -aG video everlite");
    }

    #[test]
    fn detects_card_driver_setup_needs() {
        let tmp = std::env::temp_dir().join(format!("everlive-setup-need-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let etc_udev = tmp.join("etc_udev");
        let usr_udev = tmp.join("usr_udev");
        let iommu = tmp.join("iommu");
        std::fs::create_dir_all(&etc_udev).unwrap();
        std::fs::create_dir_all(&usr_udev).unwrap();
        std::fs::create_dir_all(&iommu).unwrap();

        let uvc = CardInfo {
            model: "uvc".into(),
            name: "Cam Link 4K".into(),
            pci: String::new(),
            driver: String::new(),
        };
        assert_eq!(
            detect_driver_setup_need(&uvc, Some(&iommu), Some(&etc_udev), Some(&usr_udev)),
            DriverSetupKind::None
        );

        let gc553 = CardInfo {
            model: "gc553g2".into(),
            name: "GC553G2".into(),
            pci: String::new(),
            driver: String::new(),
        };
        assert_eq!(
            detect_driver_setup_need(&gc553, Some(&iommu), Some(&etc_udev), Some(&usr_udev)),
            DriverSetupKind::UsbPermissions
        );
        std::fs::write(etc_udev.join("70-everlive-gc553.rules"), b"").unwrap();
        assert_eq!(
            detect_driver_setup_need(&gc553, Some(&iommu), Some(&etc_udev), Some(&usr_udev)),
            DriverSetupKind::None
        );

        let gc573 = CardInfo {
            model: "gc573".into(),
            name: "GC573".into(),
            pci: "0000:01:00.0".into(),
            driver: String::new(),
        };
        assert_eq!(
            detect_driver_setup_need(&gc573, Some(&iommu), Some(&etc_udev), Some(&usr_udev)),
            DriverSetupKind::PcieDriver {
                iommu_missing: true
            }
        );

        std::fs::create_dir_all(iommu.join("0")).unwrap();
        std::fs::write(etc_udev.join("70-everlive-vfio.rules"), b"").unwrap();
        let gc573_bound = CardInfo {
            driver: "vfio-pci".into(),
            ..gc573
        };
        assert_eq!(
            detect_driver_setup_need(&gc573_bound, Some(&iommu), Some(&etc_udev), Some(&usr_udev)),
            DriverSetupKind::None
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn appimage_staging_and_setup_system_command() {
        assert!(is_running_in_appimage(
            Path::new("/tmp/.mount_EverLi123/usr/bin/everlive-hub"),
            None,
            None
        ));
        assert!(is_running_in_appimage(
            Path::new("/usr/bin/everlive-hub"),
            Some("/home/user/EverLive.AppImage"),
            None
        ));
        assert!(!is_running_in_appimage(
            Path::new("/usr/bin/everlive-hub"),
            None,
            None
        ));

        let cmd = build_setup_system_args(
            Path::new("/tmp/everlive-setup-1/everlive-ctl"),
            "gc573",
            Some("0000:01:00.0"),
            Path::new("/tmp/everlive-setup-1"),
        );
        assert_eq!(
            cmd,
            vec![
                "/tmp/everlive-setup-1/everlive-ctl",
                "setup-system",
                "--card",
                "gc573",
                "--source-dir",
                "/tmp/everlive-setup-1",
                "--pci",
                "0000:01:00.0",
            ]
        );

        let root = std::env::temp_dir().join(format!("everlive-stage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let tmp = root.join("tmp");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(src.join("everlive-ctl"), b"ctl").unwrap();
        std::fs::write(src.join("gc573_user_streamer"), b"eng").unwrap();
        std::fs::write(src.join("libgc573_v4l2.so"), b"so").unwrap();

        let staged = stage_appimage_setup_dir(&src, "gc573", &tmp).unwrap();
        assert!(staged.join("everlive-ctl").is_file());
        assert!(staged.join("gc573_user_streamer").is_file());
        assert!(staged.join("libgc573_v4l2.so").is_file());

        let _ = std::fs::remove_dir_all(&root);
    }
}
