// SPDX-License-Identifier: GPL-2.0-only
//! EverLive core library — Rust port of `libeverlive-core`.
//!
//! Provides the card registry, JSON-RPC protocol helpers, IPC transport,
//! shared-memory frame store, VFIO abstraction, doctor checks, cross-user
//! handoff, and the procedural no-signal frame generator.
//!
//! Wire format, SHM layout, and ABI compatibility with the C implementation
//! are maintained exactly. All `unsafe` code is isolated in small modules
//! with explicit `// SAFETY:` comments.

// Functions mirroring C signatures intentionally return Result<_, ()> and
// take many arguments to match the original API surface.
#![allow(clippy::result_unit_err)]
#![allow(clippy::too_many_arguments)]

pub mod audio_probe;
pub mod audio_tap;
pub mod card;
pub mod compat;
pub mod ctl_proto;
pub mod doctor;
pub mod frame;
pub mod framegen;
pub mod framestore;
pub mod handoff;
pub mod ipc;
pub mod ipc_server;
pub mod jsmn;
pub mod json;
pub mod log;
pub mod nosignal;
pub mod osd;
pub mod utf8;
pub mod v4l2;
pub mod version;
pub mod vfio;
pub mod x11_embed;

pub use card::{
    capability_names, card_audio_node_name, card_audio_tap_name, card_resources_for, card_shm_name,
    card_socket_name, detect_installed_cards, detect_usb_cards, find_card_by_slug, format_pci_slug,
    get_card_registry, is_pci_vfio_bound, match_card, CardDeviceDesc, CardResources,
    DetectedDevice, DetectedUsbDevice, CAP_1080P240, CAP_1080P60, CAP_1440P120, CAP_4K120,
    CAP_4K60, CAP_AUDIO_CAPTURE, CAP_BITSTREAM_AUDIO, CAP_DUAL_INPUT, CAP_EDID_PASSTHROUGH,
    CAP_FRAMEGEN, CAP_HARDWARE_SCALER, CAP_HARDWARE_SPLITTER, CAP_HDR10, CAP_PASSTHROUGH,
    CAP_RGB_LED, CAP_VIDEO_CAPTURE,
};
pub use compat::Bar0;
pub use ctl_proto::{
    ctl_build_request, ctl_format_exposure, ctl_format_led, ctl_format_volume, ctl_json_escape,
    ctl_parse_double, ctl_parse_hex_rgb, ctl_response_has_error,
};
pub use doctor::{
    doctor_collect, doctor_format_json, doctor_format_text, CheckStatus, DoctorCheck, DoctorEnv,
    DoctorReport,
};
pub use framegen::{
    apply_env, clamp_multiplier, format_scale, mode_name, mode_parse, parse_spec, prepare_pacer,
    probe_system, target_output_hz, update_native_config, update_native_ext,
    update_native_source_hz, update_pacer_hz, write_toml, FgCadence, FgConfig, FgProbe, FgStats,
    Framegen, TakenFrame, EVERLIVE_FG_30_TO_60, EVERLIVE_FG_60_TO_120,
    EVERLIVE_FG_DEDUP_MAX_HZ_X100, EVERLIVE_FG_DEDUP_MIN_HZ_X100, EVERLIVE_FG_DUPLICATE,
    EVERLIVE_FG_GRID_H, EVERLIVE_FG_GRID_MARGIN_PCT, EVERLIVE_FG_GRID_W, EVERLIVE_FG_OFF,
    EVERLIVE_FG_SCENE_CUT, EVERLIVE_FG_UNIQUE,
};
pub use framestore::{
    FrameStore, FrameStoreConfig, FrameView, FRAMESTORE_MAGIC, FRAMESTORE_VERSION,
};
pub use handoff::{
    handoff_connect, handoff_request, handoff_wait, HandoffPeer, HandoffRole, HANDOFF_GONE,
    HANDOFF_RELEASED,
};
pub use ipc::{
    ipc_acquire_socket_lock, ipc_debug_control_enabled, ipc_describe_error, ipc_is_security_error,
    ipc_peer_identity, ipc_prepare_runtime_dir, ipc_prepare_runtime_subdir,
    ipc_prepare_socket_path, ipc_resolve_card_socket_path, ipc_resolve_socket_path,
    ipc_runtime_dir, ipc_runtime_subdir, IPC_PATH_MAX, IPC_SOCKET_NAME,
};
pub use ipc_server::{
    send_error, send_result, DispatchCtx, DispatchFn, IpcServer, IpcServerConfig,
    IPC_SERVER_MAX_FRAME, IPC_SERVER_PROTO_VERSION,
};
pub use json::{
    json_escape_into, json_find_value, json_format_id, json_get_bool, json_get_double,
    json_get_long, json_get_raw, json_get_string, json_has_top_level_key,
};
pub use log::{log_err, log_init, log_out, log_prefix, log_start_time};
pub use nosignal::{NoSignal, NO_SIGNAL_DEFAULT_HEIGHT, NO_SIGNAL_DEFAULT_WIDTH};
pub use version::{
    abi_version, format_version, print_version, version_string, EVERLIVE_VERSION_STRING,
};
pub use vfio::{VfioContext, VfioLogLevel, VFIO_BAR0_MAX_SIZE, VFIO_MAX_DMA_REGIONS};
