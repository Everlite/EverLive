// SPDX-License-Identifier: GPL-2.0-only
//! Shared PipeWire capture tap — port of `everlive_audio_tap.c`.
//!
//! Mirrors the mixed HDMI audio into a dedicated PipeWire node so
//! OBS/Discord/FFmpeg can record it as its own track.
//!
//! Architecture (identical to C):
//!   audio worker ──(SPSC ring)──> PipeWire RT thread ──> capture node
//!
//! The audio worker owns the write side, the PipeWire data-loop thread the
//! read side. No mutex is taken on the audio path; the control plane runs
//! under the PipeWire thread-loop lock (plus a Rust Mutex serializing the
//! control calls themselves).
//!
//! FFI notes:
//! - Stream/context/thread-loop `pw_*` entry points used here are real exported
//!   symbols of `libpipewire-0.3` (verified with `nm -D`).
//! - `pw_core_add_listener`, `pw_core_get_registry`, `pw_core_sync`, and
//!   `pw_registry_add_listener` are `PW_API_*_IMPL` (`static inline`)
//!   `spa_interface` vtable dispatchers in PipeWire 1.0 (Ubuntu 24.04) and only
//!   became exported symbols in PipeWire 1.2+, so they are dispatched through
//!   `spa_interface` here for PipeWire 1.0 ABI compatibility.
//! - The SPA helpers the C code uses (`spa_dict_lookup`, `spa_strerror`,
//!   `spa_pod_builder_init`, `spa_format_audio_raw_build`) are `static
//!   inline` in the SPA headers (no libspa on this system), so they are
//!   re-implemented here. The pod serializer was verified byte-for-byte
//!   against the C inline implementation (see `pod_serializer_matches_c`).
//! - All `#[repr(C)]` mirrors were verified against the installed headers
//!   with a C offsetof program (see `ffi_layout_matches_headers`).

use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

pub const AUDIO_TAP_DEFAULT: &str = "everlive-capture-audio";

const TAP_RING_BYTES: usize = 65536; // power of two, ~340 ms at 48 kHz stereo
const TAP_SAMPLE_BYTES: usize = 2;
const TAP_MAX_CHANNELS: u32 = 8;
const NODE_NAME_MAX: usize = 96;
const CONVERT_BYTES: usize = 65536;

/* ------------------------------------------------------------------ */
/* FFI: opaque types and exported libpipewire symbols                  */
/* ------------------------------------------------------------------ */

#[allow(non_camel_case_types)]
mod sys {
    use std::os::raw::{c_char, c_int, c_void};

    pub enum pw_thread_loop {}
    pub enum pw_context {}
    pub enum pw_core {}
    pub enum pw_registry {}
    pub enum pw_stream {}
    pub enum pw_properties {}
    pub enum spa_loop {}

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct spa_list {
        pub next: *mut spa_list,
        pub prev: *mut spa_list,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct spa_callbacks {
        pub funcs: *const c_void,
        pub data: *mut c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct spa_interface {
        pub type_: *const c_char,
        pub version: u32,
        pub cb: spa_callbacks,
    }

    #[repr(C)]
    pub struct spa_hook {
        pub link: spa_list,
        pub cb: spa_callbacks,
        pub removed: Option<unsafe extern "C" fn(*mut spa_hook)>,
        pub priv_: *mut c_void,
    }

    impl spa_hook {
        pub const fn zeroed() -> Self {
            spa_hook {
                link: spa_list {
                    next: std::ptr::null_mut(),
                    prev: std::ptr::null_mut(),
                },
                cb: spa_callbacks {
                    funcs: std::ptr::null(),
                    data: std::ptr::null_mut(),
                },
                removed: None,
                priv_: std::ptr::null_mut(),
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct spa_pod {
        pub size: u32,
        pub type_: u32,
    }

    pub type StreamStateChangedFn =
        Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>;
    pub type StreamProcessFn = Option<unsafe extern "C" fn(*mut c_void)>;

    /// Mirrors `struct pw_stream_events` (96 bytes, verified).
    #[repr(C)]
    pub struct pw_stream_events {
        pub version: u32,
        pub _pad: u32,
        pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
        pub state_changed: StreamStateChangedFn,
        pub control_info: *const c_void,
        pub io_changed: *const c_void,
        pub param_changed: *const c_void,
        pub add_buffer: *const c_void,
        pub remove_buffer: *const c_void,
        pub process: StreamProcessFn,
        pub drained: *const c_void,
        pub command: *const c_void,
        pub trigger_done: *const c_void,
    }

    pub type CoreDoneFn = Option<unsafe extern "C" fn(*mut c_void, u32, c_int)>;

    /// Mirrors `struct pw_core_events` (80 bytes, verified).
    #[repr(C)]
    pub struct pw_core_events {
        pub version: u32,
        pub _pad: u32,
        pub info: *const c_void,
        pub done: CoreDoneFn,
        pub ping: *const c_void,
        pub error: *const c_void,
        pub remove_id: *const c_void,
        pub bound_id: *const c_void,
        pub add_mem: *const c_void,
        pub remove_mem: *const c_void,
        pub bound_props: *const c_void,
    }

    pub type RegistryGlobalFn =
        Option<unsafe extern "C" fn(*mut c_void, u32, u32, *const c_char, u32, *const spa_dict)>;

    /// Mirrors `struct pw_registry_events` (24 bytes, verified).
    #[repr(C)]
    pub struct pw_registry_events {
        pub version: u32,
        pub _pad: u32,
        pub global: RegistryGlobalFn,
        pub global_remove: *const c_void,
    }

    /// Mirrors `struct spa_chunk` (16 bytes, verified).
    #[repr(C)]
    pub struct spa_chunk {
        pub offset: u32,
        pub size: u32,
        pub stride: i32,
        pub flags: u32,
    }

    /// Mirrors `struct spa_data` (40 bytes, verified).
    #[repr(C)]
    pub struct spa_data {
        pub type_: u32,
        pub flags: u32,
        pub fd: i64,
        pub mapoffset: u32,
        pub maxsize: u32,
        pub data: *mut c_void,
        pub chunk: *mut spa_chunk,
    }

    /// Mirrors `struct spa_buffer` (24 bytes, verified).
    #[repr(C)]
    pub struct spa_buffer {
        pub n_metas: u32,
        pub n_datas: u32,
        pub metas: *mut c_void,
        pub datas: *mut spa_data,
    }

    /// Mirrors `struct pw_buffer` (40 bytes; only the first fields are read).
    #[repr(C)]
    pub struct pw_buffer {
        pub buffer: *mut spa_buffer,
        pub user_data: *mut c_void,
        pub size: u64,
        pub _rest: [u8; 16],
    }

    /// Mirrors `struct spa_dict_item` (16 bytes, verified).
    #[repr(C)]
    pub struct spa_dict_item {
        pub key: *const c_char,
        pub value: *const c_char,
    }

    /// Mirrors `struct spa_dict` (16 bytes, verified).
    #[repr(C)]
    pub struct spa_dict {
        pub flags: u32,
        pub n_items: u32,
        pub items: *const spa_dict_item,
    }

    pub const PW_VERSION_STREAM_EVENTS: u32 = 2;
    pub const PW_VERSION_CORE_EVENTS: u32 = 1;
    pub const PW_VERSION_REGISTRY_EVENTS: u32 = 0;
    pub const PW_VERSION_REGISTRY: u32 = 3;
    pub const PW_ID_CORE: u32 = 0;
    pub const PW_ID_ANY: u32 = 0xFFFF_FFFF;
    pub const PW_DIRECTION_OUTPUT: u32 = 1;
    pub const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1;
    pub const PW_STREAM_FLAG_DONT_RECONNECT: u32 = 128;
    pub const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 4;
    pub const PW_STREAM_FLAG_RT_PROCESS: u32 = 16;
    pub const PW_STREAM_STATE_ERROR: c_int = -1;
    pub const PW_STREAM_STATE_STREAMING: c_int = 3;

    pub const SPA_PARAM_ENUM_FORMAT: u32 = 3;
    pub const SPA_AUDIO_FORMAT_UNKNOWN: u32 = 0;
    pub const SPA_AUDIO_FORMAT_S16_LE: u32 = 259;
    pub const SPA_AUDIO_MAX_CHANNELS: usize = 64;
    pub const SPA_AUDIO_CHANNEL_UNKNOWN: u32 = 0;
    pub const SPA_AUDIO_CHANNEL_FL: u32 = 3;
    pub const SPA_AUDIO_CHANNEL_FR: u32 = 4;
    pub const SPA_AUDIO_CHANNEL_FC: u32 = 5;
    pub const SPA_AUDIO_CHANNEL_LFE: u32 = 6;
    pub const SPA_AUDIO_CHANNEL_SL: u32 = 7;
    pub const SPA_AUDIO_CHANNEL_SR: u32 = 8;
    pub const SPA_AUDIO_CHANNEL_RL: u32 = 12;
    pub const SPA_AUDIO_CHANNEL_RR: u32 = 13;

    pub const SPA_TYPE_ID: u32 = 3;
    pub const SPA_TYPE_INT: u32 = 4;
    pub const SPA_TYPE_ARRAY: u32 = 13;
    pub const SPA_TYPE_OBJECT: u32 = 15;
    pub const SPA_TYPE_OBJECT_FORMAT: u32 = 0x0004_0003;

    pub const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
    pub const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
    pub const SPA_FORMAT_AUDIO_FORMAT: u32 = 65537;
    pub const SPA_FORMAT_AUDIO_RATE: u32 = 65539;
    pub const SPA_FORMAT_AUDIO_CHANNELS: u32 = 65540;
    pub const SPA_FORMAT_AUDIO_POSITION: u32 = 65541;
    pub const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
    pub const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;

    pub const PW_KEY_MEDIA_TYPE: &str = "media.type";
    pub const PW_KEY_MEDIA_CATEGORY: &str = "media.category";
    pub const PW_KEY_MEDIA_ROLE: &str = "media.role";
    pub const PW_KEY_APP_NAME: &str = "application.name";
    pub const PW_KEY_APP_ICON_NAME: &str = "application.icon-name";
    pub const PW_KEY_NODE_NAME: &str = "node.name";
    pub const PW_KEY_NODE_DESCRIPTION: &str = "node.description";
    pub const PW_KEY_NODE_VIRTUAL: &str = "node.virtual";
    pub const PW_KEY_TARGET_OBJECT: &str = "target.object";

    // SAFETY: the event tables are immutable statics; PipeWire only reads
    // them through the const pointers passed at listener registration.
    unsafe impl Sync for pw_stream_events {}
    unsafe impl Sync for pw_core_events {}
    unsafe impl Sync for pw_registry_events {}

    /// Mirrors `struct pw_core_methods` (`pipewire/core.h`).
    #[repr(C)]
    pub struct pw_core_methods {
        pub version: u32,
        pub add_listener: Option<
            unsafe extern "C" fn(
                *mut c_void,
                *mut spa_hook,
                *const pw_core_events,
                *mut c_void,
            ) -> c_int,
        >,
        pub hello: *const c_void,
        pub sync: Option<unsafe extern "C" fn(*mut c_void, u32, c_int) -> c_int>,
        pub pong: *const c_void,
        pub error: *const c_void,
        pub get_registry: Option<unsafe extern "C" fn(*mut c_void, u32, usize) -> *mut pw_registry>,
        pub create_object: *const c_void,
        pub destroy: *const c_void,
    }

    /// Mirrors `struct pw_registry_methods` (`pipewire/core.h`).
    #[repr(C)]
    pub struct pw_registry_methods {
        pub version: u32,
        pub add_listener: Option<
            unsafe extern "C" fn(
                *mut c_void,
                *mut spa_hook,
                *const pw_registry_events,
                *mut c_void,
            ) -> c_int,
        >,
        pub bind: *const c_void,
        pub destroy: *const c_void,
    }

    #[link(name = "pipewire-0.3")]
    extern "C" {
        pub fn pw_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
        pub fn pw_thread_loop_new(name: *const c_char, props: *const c_void)
            -> *mut pw_thread_loop;
        pub fn pw_thread_loop_start(loop_: *mut pw_thread_loop) -> c_int;
        pub fn pw_thread_loop_stop(loop_: *mut pw_thread_loop);
        pub fn pw_thread_loop_destroy(loop_: *mut pw_thread_loop);
        pub fn pw_thread_loop_lock(loop_: *mut pw_thread_loop);
        pub fn pw_thread_loop_unlock(loop_: *mut pw_thread_loop);
        pub fn pw_thread_loop_timed_wait(loop_: *mut pw_thread_loop, sec: c_int) -> c_int;
        pub fn pw_thread_loop_signal(loop_: *mut pw_thread_loop, wait_for_accept: bool);
        pub fn pw_thread_loop_get_loop(loop_: *mut pw_thread_loop) -> *mut spa_loop;
        pub fn pw_context_new(
            loop_: *mut spa_loop,
            props: *mut c_void,
            user_data_size: usize,
        ) -> *mut pw_context;
        pub fn pw_context_connect(
            context: *mut pw_context,
            props: *mut c_void,
            user_data_size: usize,
        ) -> *mut pw_core;
        pub fn pw_context_destroy(context: *mut pw_context);
        pub fn pw_core_disconnect(core: *mut pw_core);
        pub fn pw_proxy_destroy(proxy: *mut c_void);
        pub fn pw_stream_new(
            core: *mut pw_core,
            name: *const c_char,
            props: *mut pw_properties,
        ) -> *mut pw_stream;
        pub fn pw_stream_add_listener(
            stream: *mut pw_stream,
            listener: *mut spa_hook,
            events: *const pw_stream_events,
            data: *mut c_void,
        );
        pub fn pw_stream_connect(
            stream: *mut pw_stream,
            direction: u32,
            target_id: u32,
            flags: u32,
            params: *const *const spa_pod,
            n_params: u32,
        ) -> c_int;
        pub fn pw_stream_disconnect(stream: *mut pw_stream);
        pub fn pw_stream_destroy(stream: *mut pw_stream);
        pub fn pw_stream_dequeue_buffer(stream: *mut pw_stream) -> *mut pw_buffer;
        pub fn pw_stream_queue_buffer(stream: *mut pw_stream, buffer: *mut pw_buffer) -> c_int;
        pub fn pw_properties_new(key: *const c_char, ...) -> *mut pw_properties;
    }

    pub unsafe fn pw_core_add_listener(
        core: *mut pw_core,
        listener: *mut spa_hook,
        events: *const pw_core_events,
        data: *mut c_void,
    ) -> c_int {
        if core.is_null() {
            return -libc::EINVAL;
        }
        let iface = &*(core as *const spa_interface);
        if iface.cb.funcs.is_null() {
            return -libc::ENOTSUP;
        }
        let methods = &*(iface.cb.funcs as *const pw_core_methods);
        match methods.add_listener {
            Some(f) => f(iface.cb.data, listener, events, data),
            None => -libc::ENOTSUP,
        }
    }

    pub unsafe fn pw_core_get_registry(
        core: *mut pw_core,
        version: u32,
        user_data_size: usize,
    ) -> *mut pw_registry {
        if core.is_null() {
            return std::ptr::null_mut();
        }
        let iface = &*(core as *const spa_interface);
        if iface.cb.funcs.is_null() {
            return std::ptr::null_mut();
        }
        let methods = &*(iface.cb.funcs as *const pw_core_methods);
        match methods.get_registry {
            Some(f) => f(iface.cb.data, version, user_data_size),
            None => std::ptr::null_mut(),
        }
    }

    pub unsafe fn pw_core_sync(core: *mut pw_core, id: u32, seq: c_int) -> c_int {
        if core.is_null() {
            return -libc::EINVAL;
        }
        let iface = &*(core as *const spa_interface);
        if iface.cb.funcs.is_null() {
            return -libc::ENOTSUP;
        }
        let methods = &*(iface.cb.funcs as *const pw_core_methods);
        match methods.sync {
            Some(f) => f(iface.cb.data, id, seq),
            None => -libc::ENOTSUP,
        }
    }

    pub unsafe fn pw_registry_add_listener(
        registry: *mut pw_registry,
        listener: *mut spa_hook,
        events: *const pw_registry_events,
        data: *mut c_void,
    ) -> c_int {
        if registry.is_null() {
            return -libc::EINVAL;
        }
        let iface = &*(registry as *const spa_interface);
        if iface.cb.funcs.is_null() {
            return -libc::ENOTSUP;
        }
        let methods = &*(iface.cb.funcs as *const pw_registry_methods);
        match methods.add_listener {
            Some(f) => f(iface.cb.data, listener, events, data),
            None => -libc::ENOTSUP,
        }
    }
}

use sys::*;

/* ------------------------------------------------------------------ */
/* Re-implemented SPA inline helpers                                   */
/* ------------------------------------------------------------------ */

/// `spa_dict_lookup` (static inline in spa/utils/dict.h).
///
/// # SAFETY
/// `dict` must be a valid spa_dict with `n_items` readable items.
unsafe fn spa_dict_lookup<'a>(dict: *const spa_dict, key: &str) -> Option<&'a str> {
    if dict.is_null() {
        return None;
    }
    let d = &*dict;
    if d.items.is_null() {
        return None;
    }
    for i in 0..d.n_items as usize {
        let item = &*d.items.add(i);
        if item.key.is_null() {
            continue;
        }
        let k = std::ffi::CStr::from_ptr(item.key).to_bytes();
        if k == key.as_bytes() {
            if item.value.is_null() {
                return None;
            }
            return std::ffi::CStr::from_ptr(item.value).to_str().ok();
        }
    }
    None
}

/// `spa_strerror` (static inline in spa/utils/result.h):
/// `strerror(-err)`, or `strerror(EINPROGRESS)` for async results.
fn spa_strerror(err: i32) -> String {
    const SPA_ASYNC_BIT: u32 = 1 << 30;
    const SPA_ASYNC_SEQ_MASK: u32 = SPA_ASYNC_BIT - 1;
    const SPA_ASYNC_MASK: u32 = !SPA_ASYNC_SEQ_MASK;
    let mut e = err.wrapping_neg();
    if ((err as u32) & SPA_ASYNC_MASK) == SPA_ASYNC_BIT {
        e = libc::EINPROGRESS;
    }
    // SAFETY: strerror returns a valid static C string for any errnum.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            return format!("errno {}", e);
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/* ------------------------------------------------------------------ */
/* SPA pod serializer (replaces spa_pod_builder_init +                 */
/* spa_format_audio_raw_build, both static inline in the headers)      */
/* ------------------------------------------------------------------ */

/// Append a u32 at the current offset.
fn pod_u32(buf: &mut [u8], o: &mut usize, v: u32) {
    buf[*o..*o + 4].copy_from_slice(&v.to_le_bytes());
    *o += 4;
}

/// Pad the global offset to 8 bytes with zeros (spa_pod_builder_pad).
fn pod_pad(buf: &mut [u8], o: &mut usize) {
    let aligned = (*o + 7) & !7;
    while *o < aligned {
        buf[*o] = 0;
        *o += 1;
    }
}

/// One object property with an Id value pod (24 bytes incl. padding).
fn pod_prop_id(buf: &mut [u8], o: &mut usize, key: u32, val: u32) {
    pod_u32(buf, o, key);
    pod_u32(buf, o, 0); // flags
    pod_u32(buf, o, 4); // value pod size
    pod_u32(buf, o, SPA_TYPE_ID);
    pod_u32(buf, o, val);
    pod_pad(buf, o);
}

/// One object property with an Int value pod (24 bytes incl. padding).
fn pod_prop_int(buf: &mut [u8], o: &mut usize, key: u32, val: i32) {
    pod_u32(buf, o, key);
    pod_u32(buf, o, 0);
    pod_u32(buf, o, 4);
    pod_u32(buf, o, SPA_TYPE_INT);
    pod_u32(buf, o, val as u32);
    pod_pad(buf, o);
}

/// One object property with an Array-of-Id value pod.
fn pod_prop_id_array(buf: &mut [u8], o: &mut usize, key: u32, elems: &[u32]) {
    pod_u32(buf, o, key);
    pod_u32(buf, o, 0);
    pod_u32(buf, o, 8 + 4 * elems.len() as u32); // pod size
    pod_u32(buf, o, SPA_TYPE_ARRAY);
    pod_u32(buf, o, 4); // child size
    pod_u32(buf, o, SPA_TYPE_ID); // child type
    for &e in elems {
        pod_u32(buf, o, e);
    }
    pod_pad(buf, o);
}

/// Serialize the EnumFormat object pod exactly like the C inline
/// `spa_format_audio_raw_build(builder, SPA_PARAM_EnumFormat, &info)` for an
/// info with flags == 0. Returns the total byte length.
///
/// Verified byte-for-byte against the C implementation for a matrix of
/// formats in `pod_serializer_matches_c`.
fn build_enum_format_pod(
    buf: &mut [u8],
    format: u32,
    rate: u32,
    channels: u32,
    positions: &[u32],
) -> usize {
    let mut o = 0usize;
    // Object pod header; size patched at the end (body size = total - 8).
    pod_u32(buf, &mut o, 0);
    pod_u32(buf, &mut o, SPA_TYPE_OBJECT);
    // Object body: type SPA_TYPE_OBJECT_Format, id SPA_PARAM_EnumFormat.
    pod_u32(buf, &mut o, SPA_TYPE_OBJECT_FORMAT);
    pod_u32(buf, &mut o, SPA_PARAM_ENUM_FORMAT);

    pod_prop_id(buf, &mut o, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_AUDIO);
    pod_prop_id(buf, &mut o, SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    if format != SPA_AUDIO_FORMAT_UNKNOWN {
        pod_prop_id(buf, &mut o, SPA_FORMAT_AUDIO_FORMAT, format);
    }
    if rate != 0 {
        pod_prop_int(buf, &mut o, SPA_FORMAT_AUDIO_RATE, rate as i32);
    }
    if channels != 0 {
        pod_prop_int(buf, &mut o, SPA_FORMAT_AUDIO_CHANNELS, channels as i32);
        // C: positions emitted when !UNPOSITIONED (flags == 0 here) and
        // channels <= SPA_AUDIO_INFO_RAW_MAX_POSITION (64).
        if channels as usize <= SPA_AUDIO_MAX_CHANNELS && channels as usize <= positions.len() {
            pod_prop_id_array(
                buf,
                &mut o,
                SPA_FORMAT_AUDIO_POSITION,
                &positions[..channels as usize],
            );
        }
    }

    let total = o;
    let body = (total - 8) as u32;
    buf[0..4].copy_from_slice(&body.to_le_bytes());
    total
}

/* ------------------------------------------------------------------ */
/* Tap state                                                           */
/* ------------------------------------------------------------------ */

/// Fields read by PipeWire callbacks (RT thread) are atomic or written only
/// when no callback can run — the same discipline as the C original, which
/// reads them lock-free. See the SAFETY comments at each access.
struct TapState {
    // Callback-visible (atomics / write-when-quiescent):
    stream: AtomicPtr<pw_stream>,
    loop_: AtomicPtr<pw_thread_loop>,
    channels: AtomicU32,
    rate: AtomicI32,
    pending_seq: AtomicI32,
    target_seen: AtomicU64,
    running: AtomicI32,
    written_bytes: AtomicU64,
    dropped_bytes: AtomicU64,
    /// Written in start() before the loop thread exists and in stop() after
    /// it is destroyed; read by callbacks only while a stream exists.
    node_name: std::cell::UnsafeCell<[u8; NODE_NAME_MAX]>,

    // Control-plane only (Rust Mutex + PW thread-loop lock held):
    context: *mut pw_context,
    core: *mut pw_core,
    registry: *mut pw_registry,
    core_listener: spa_hook,
    registry_listener: spa_hook,
    stream_listener: spa_hook,
}

// SAFETY: the callback-visible fields are atomic or follow the C discipline
// documented above (node_name is written only when no stream exists, i.e. no
// callback can be running); control-plane fields are only touched with the
// TapState mutex held. This mirrors the C original's locking exactly.
unsafe impl Send for TapState {}
unsafe impl Sync for TapState {}

impl TapState {
    fn new() -> Self {
        TapState {
            stream: AtomicPtr::new(std::ptr::null_mut()),
            loop_: AtomicPtr::new(std::ptr::null_mut()),
            channels: AtomicU32::new(0),
            rate: AtomicI32::new(0),
            pending_seq: AtomicI32::new(0),
            target_seen: AtomicU64::new(0),
            running: AtomicI32::new(0),
            written_bytes: AtomicU64::new(0),
            dropped_bytes: AtomicU64::new(0),
            node_name: std::cell::UnsafeCell::new([0; NODE_NAME_MAX]),
            context: std::ptr::null_mut(),
            core: std::ptr::null_mut(),
            registry: std::ptr::null_mut(),
            core_listener: spa_hook::zeroed(),
            registry_listener: spa_hook::zeroed(),
            stream_listener: spa_hook::zeroed(),
        }
    }

    /// C-string view of node_name.
    ///
    /// # SAFETY
    /// See the struct-level discipline: callers are either the control plane
    /// (mutex held) or callbacks running while node_name is immutable.
    unsafe fn node_name_str(&self) -> &str {
        let arr = &*self.node_name.get();
        let end = arr.iter().position(|&b| b == 0).unwrap_or(arr.len());
        std::str::from_utf8(&arr[..end]).unwrap_or("")
    }

    fn set_node_name(&self, name: &str) {
        // SAFETY: control plane only (mutex held); no callback can run while
        // node_name is being written (start: loop not yet created; stop:
        // loop thread already destroyed).
        unsafe {
            let arr = &mut *self.node_name.get();
            let n = name.len().min(NODE_NAME_MAX - 1);
            arr[..n].copy_from_slice(&name.as_bytes()[..n]);
            arr[n] = 0;
        }
    }
}

/// The boxed state keeps a stable address for the callback userdata pointer
/// across start/stop cycles (C uses a static struct for the same reason).
static TAP: Mutex<Option<Box<TapState>>> = Mutex::new(None);

fn with_tap<R>(f: impl FnOnce(&mut TapState) -> R) -> R {
    let mut g = TAP.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(Box::new(TapState::new()));
    }
    f(g.as_mut().expect("tap state initialised"))
}

/* ------------------------------------------------------------------ */
/* Lock-free SPSC ring (audio worker -> PipeWire RT thread)            */
/* ------------------------------------------------------------------ */

struct Ring {
    buf: std::cell::UnsafeCell<[u8; TAP_RING_BYTES]>,
    head: AtomicU64,
    tail: AtomicU64,
}

// SAFETY: SPSC discipline identical to C — exactly one writer (the audio
// worker, via ring_write) and one reader (the PipeWire RT thread, via
// ring_read). head is only written by the writer, tail only by the reader;
// the Release store of head / Acquire load of tail publishes the bytes.
unsafe impl Sync for Ring {}

static RING: Ring = Ring {
    buf: std::cell::UnsafeCell::new([0; TAP_RING_BYTES]),
    head: AtomicU64::new(0),
    tail: AtomicU64::new(0),
};

/// S32->S16 conversion buffer, audio worker only (single writer, like C).
struct ConvertBuf(std::cell::UnsafeCell<[u8; CONVERT_BYTES]>);
// SAFETY: single writer thread (the audio worker) as in C; readers none.
unsafe impl Sync for ConvertBuf {}
static CONVERT: ConvertBuf = ConvertBuf(std::cell::UnsafeCell::new([0; CONVERT_BYTES]));

fn ring_write(data: &[u8], dropped: &AtomicU64, written: &AtomicU64) {
    let head = RING.head.load(Ordering::Relaxed);
    let tail = RING.tail.load(Ordering::Acquire);
    let bytes = data.len() as u64;
    // C: bytes > (size_t)(TAP_RING_BYTES - (head - tail)) with u64 arithmetic.
    if bytes > (TAP_RING_BYTES as u64).wrapping_sub(head.wrapping_sub(tail)) {
        // Never stall the audio path for a slow reader.
        dropped.fetch_add(bytes, Ordering::Relaxed);
        return;
    }

    let offset = (head as usize) & (TAP_RING_BYTES - 1);
    let mut first = TAP_RING_BYTES - offset;
    if first > data.len() {
        first = data.len();
    }
    // SAFETY: single writer; [offset, offset+first) and [0, len-first) are
    // inside the ring and not owned by the reader (capacity checked above).
    unsafe {
        let ring = &mut *RING.buf.get();
        ring[offset..offset + first].copy_from_slice(&data[..first]);
        ring[..data.len() - first].copy_from_slice(&data[first..]);
    }
    RING.head.store(head + bytes, Ordering::Release);
    written.fetch_add(bytes, Ordering::Relaxed);
}

/// Read up to `bytes` from the ring into `dst`; returns the byte count.
fn ring_read(dst: &mut [u8]) -> usize {
    let tail = RING.tail.load(Ordering::Relaxed);
    let head = RING.head.load(Ordering::Acquire);
    let avail = head.wrapping_sub(tail) as usize;
    let mut bytes = dst.len();
    if bytes > avail {
        bytes = avail;
    }
    if bytes == 0 {
        return 0;
    }

    let offset = (tail as usize) & (TAP_RING_BYTES - 1);
    let mut first = TAP_RING_BYTES - offset;
    if first > bytes {
        first = bytes;
    }
    // SAFETY: single reader; the range was published by the writer's Release
    // store of head (Acquire load above).
    unsafe {
        let ring = &*RING.buf.get();
        dst[..first].copy_from_slice(&ring[offset..offset + first]);
        dst[first..bytes].copy_from_slice(&ring[..bytes - first]);
    }
    RING.tail.store(tail + bytes as u64, Ordering::Release);
    bytes
}

/* ------------------------------------------------------------------ */
/* PipeWire callbacks                                                  */
/* ------------------------------------------------------------------ */

unsafe extern "C" fn tap_process(userdata: *mut std::os::raw::c_void) {
    // SAFETY: userdata is the stable Boxed TapState pointer passed at
    // listener registration; the stream pointer is atomic.
    let tap = &*(userdata as *const TapState);
    let stream = tap.stream.load(Ordering::Acquire);
    if stream.is_null() {
        return;
    }

    let pwbuf = pw_stream_dequeue_buffer(stream);
    if pwbuf.is_null() {
        return;
    }

    let buf = (*pwbuf).buffer;
    if buf.is_null() || (*buf).n_datas == 0 {
        pw_stream_queue_buffer(stream, pwbuf);
        return;
    }

    let data = &mut *(*buf).datas;
    if data.data.is_null() {
        pw_stream_queue_buffer(stream, pwbuf);
        return;
    }

    let channels = match tap.channels.load(Ordering::Relaxed) {
        0 => 2,
        c => c,
    };
    let frame_bytes = channels as usize * TAP_SAMPLE_BYTES;

    let mut n = data.maxsize as usize;
    n -= n % frame_bytes;
    // SAFETY: data.data is a valid buffer of data.maxsize bytes (MAP_BUFFERS);
    // n was clamped to maxsize and to whole frames.
    let dst = std::slice::from_raw_parts_mut(data.data as *mut u8, n);
    let n = ring_read(dst);
    if !data.chunk.is_null() {
        (*data.chunk).offset = 0;
        (*data.chunk).size = n as u32;
        (*data.chunk).stride = frame_bytes as i32;
    }

    pw_stream_queue_buffer(stream, pwbuf);
}

unsafe extern "C" fn tap_stream_state_changed(
    userdata: *mut std::os::raw::c_void,
    _old: std::os::raw::c_int,
    state: std::os::raw::c_int,
    error: *const std::os::raw::c_char,
) {
    let tap = &*(userdata as *const TapState);
    if state == PW_STREAM_STATE_ERROR {
        let msg = if error.is_null() {
            "unknown".to_string()
        } else {
            std::ffi::CStr::from_ptr(error)
                .to_string_lossy()
                .into_owned()
        };
        eprintln!("[AUDIO-TAP][WARN] stream error: {}", msg);
    } else if state == PW_STREAM_STATE_STREAMING {
        // SAFETY: node_name is immutable while a stream exists (see struct
        // discipline); rate/channels are atomic.
        eprintln!(
            "[AUDIO-TAP] connected to '{}' at {} Hz S16 {} ch",
            tap.node_name_str(),
            tap.rate.load(Ordering::Relaxed),
            match tap.channels.load(Ordering::Relaxed) {
                0 => 2,
                c => c,
            }
        );
    }
}

unsafe extern "C" fn tap_core_done(
    userdata: *mut std::os::raw::c_void,
    id: u32,
    seq: std::os::raw::c_int,
) {
    let tap = &*(userdata as *const TapState);
    if id == PW_ID_CORE && seq == tap.pending_seq.load(Ordering::Relaxed) {
        let loop_ = tap.loop_.load(Ordering::Acquire);
        if !loop_.is_null() {
            pw_thread_loop_signal(loop_, false);
        }
    }
}

unsafe extern "C" fn tap_registry_global(
    userdata: *mut std::os::raw::c_void,
    _id: u32,
    _permissions: u32,
    _type: *const std::os::raw::c_char,
    _version: u32,
    props: *const spa_dict,
) {
    let tap = &*(userdata as *const TapState);
    if props.is_null() {
        return;
    }
    // SAFETY: props is a valid registry dict for the duration of the callback.
    if let Some(name) = spa_dict_lookup(props, PW_KEY_NODE_NAME) {
        // SAFETY: node_name immutable while registered (struct discipline).
        if name == tap.node_name_str() {
            tap.target_seen.store(1, Ordering::Relaxed);
        }
    }
}

static TAP_STREAM_EVENTS: pw_stream_events = pw_stream_events {
    version: PW_VERSION_STREAM_EVENTS,
    _pad: 0,
    destroy: None,
    state_changed: Some(tap_stream_state_changed),
    control_info: std::ptr::null(),
    io_changed: std::ptr::null(),
    param_changed: std::ptr::null(),
    add_buffer: std::ptr::null(),
    remove_buffer: std::ptr::null(),
    process: Some(tap_process),
    drained: std::ptr::null(),
    command: std::ptr::null(),
    trigger_done: std::ptr::null(),
};

static TAP_CORE_EVENTS: pw_core_events = pw_core_events {
    version: PW_VERSION_CORE_EVENTS,
    _pad: 0,
    info: std::ptr::null(),
    done: Some(tap_core_done),
    ping: std::ptr::null(),
    error: std::ptr::null(),
    remove_id: std::ptr::null(),
    bound_id: std::ptr::null(),
    add_mem: std::ptr::null(),
    remove_mem: std::ptr::null(),
    bound_props: std::ptr::null(),
};

static TAP_REGISTRY_EVENTS: pw_registry_events = pw_registry_events {
    version: PW_VERSION_REGISTRY_EVENTS,
    _pad: 0,
    global: Some(tap_registry_global),
    global_remove: std::ptr::null(),
};

/* ------------------------------------------------------------------ */
/* Lifecycle                                                           */
/* ------------------------------------------------------------------ */

static PW_INITIALIZED: AtomicI32 = AtomicI32::new(0);

fn tap_pw_init_once() {
    if PW_INITIALIZED.load(Ordering::Acquire) != 0 {
        return;
    }
    // SAFETY: argc/argv are valid writable pointers; pw_init may rewrite them.
    unsafe {
        let mut argc: std::os::raw::c_int = 0;
        let mut argv_data: [*mut std::os::raw::c_char; 1] = [std::ptr::null_mut()];
        let mut argv: *mut *mut std::os::raw::c_char = argv_data.as_mut_ptr();
        pw_init(&mut argc, &mut argv);
    }
    PW_INITIALIZED.store(1, Ordering::Release);
}

/// Caller must hold the PW thread-loop lock (and the TapState mutex).
unsafe fn tap_teardown_locked(tap: &mut TapState) {
    let stream = tap.stream.load(Ordering::Acquire);
    if !stream.is_null() {
        pw_stream_disconnect(stream);
        pw_stream_destroy(stream);
        tap.stream.store(std::ptr::null_mut(), Ordering::Release);
    }
    if !tap.registry.is_null() {
        pw_proxy_destroy(tap.registry as *mut std::os::raw::c_void);
        tap.registry = std::ptr::null_mut();
    }
    if !tap.core.is_null() {
        pw_core_disconnect(tap.core);
        tap.core = std::ptr::null_mut();
    }
    if !tap.context.is_null() {
        pw_context_destroy(tap.context);
        tap.context = std::ptr::null_mut();
    }
}

/// `format_sink_description` from C.
fn format_sink_description(node_name: &str) -> String {
    if node_name.is_empty() || node_name == AUDIO_TAP_DEFAULT {
        return "EverLive Capture Audio".to_string();
    }
    let truncated: String = node_name.chars().take(64).collect();
    let mut s = format!("EverLive Capture Audio ({})", truncated);
    // C replaces these characters with '_' in the whole buffer.
    s = s
        .chars()
        .map(|c| match c {
            '"' | '{' | '}' | '\\' => '_',
            c => c,
        })
        .collect();
    s
}

/// Fork/exec helper mirroring the C child path: redirect stdout/stderr to
/// /dev/null, then exec. Returns only in the parent.
///
/// # SAFETY
/// Between fork and exec only async-signal-safe libc calls are made, exactly
/// like the C original.
unsafe fn spawn_quiet(argv: &[&str]) -> i32 {
    let pid = libc::fork();
    if pid == 0 {
        // Child.
        let devnull = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        if devnull >= 0 {
            libc::dup2(devnull, libc::STDOUT_FILENO);
            libc::dup2(devnull, libc::STDERR_FILENO);
            if devnull > libc::STDERR_FILENO {
                libc::close(devnull);
            }
        }
        let cargs: Vec<std::ffi::CString> = argv
            .iter()
            .map(|a| std::ffi::CString::new(*a).unwrap_or_default())
            .collect();
        let mut ptrs: Vec<*const std::os::raw::c_char> = cargs.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        libc::execvp(ptrs[0], ptrs.as_ptr());
        libc::_exit(127);
    }
    pid
}

fn wait_success(pid: i32) -> bool {
    // SAFETY: waitpid with a valid pid and status pointer.
    unsafe {
        let mut status: std::os::raw::c_int = 0;
        if libc::waitpid(pid, &mut status, 0) > 0
            && libc::WIFEXITED(status)
            && libc::WEXITSTATUS(status) == 0
        {
            return true;
        }
    }
    false
}

/// `tap_ensure_sink` from C: create the sink in-process when the config
/// drop-in is not installed (pactl first, pw-cli fallback).
unsafe fn tap_ensure_sink(tap: &TapState) {
    if tap.target_seen.load(Ordering::Relaxed) != 0 {
        return;
    }
    // SAFETY: node_name immutable while registered (struct discipline).
    let node_name = tap.node_name_str().to_string();

    let sink_arg = format!("sink_name={}", node_name);
    let sink_desc = format_sink_description(&node_name);
    let sink_props = format!("sink_properties=device.description=\"{}\"", sink_desc);

    // 1. Try pactl.
    let pid = spawn_quiet(&[
        "pactl",
        "load-module",
        "module-null-sink",
        &sink_arg,
        "channels=6",
        "channel_map=front-left,front-right,front-center,lfe,rear-left,rear-right",
        &sink_props,
    ]);
    if pid > 0 && wait_success(pid) {
        eprintln!(
            "[AUDIO-TAP] created persistent sink '{}' via pactl",
            node_name
        );
        return;
    }

    // 2. Fallback to pw-cli.
    let args = format!(
        "{{ factory.name = support.null-audio-sink node.name = {} node.description = \"{}\" media.class = Audio/Sink audio.position = [ FL FR FC LFE RL RR ] monitor.channel-volumes = true node.virtual = false }}",
        node_name, sink_desc
    );
    let pid = spawn_quiet(&["pw-cli", "load-module", "libpipewire-module-adapter", &args]);
    if pid > 0 && wait_success(pid) {
        eprintln!("[AUDIO-TAP] created sink '{}' via pw-cli", node_name);
        return;
    }

    eprintln!(
        "[AUDIO-TAP][WARN] sink '{}' not found; install the PipeWire drop-in (sudo ./install.sh) for a persistent node",
        node_name
    );
}

/// `everlive_audio_tap_start`. Returns 0 on success, negative errno otherwise.
/// Safe to call twice.
pub fn audio_tap_start(node_name: Option<&str>) -> i32 {
    with_tap(|tap| {
        if !tap.loop_.load(Ordering::Acquire).is_null() {
            return 0;
        }

        // Reset the state (C: memset(tap, 0, sizeof(*tap))).
        let fresh = TapState::new();
        tap.stream = fresh.stream;
        tap.loop_ = fresh.loop_;
        tap.channels = fresh.channels;
        tap.rate = fresh.rate;
        tap.pending_seq = fresh.pending_seq;
        tap.target_seen = fresh.target_seen;
        tap.running = fresh.running;
        tap.written_bytes = fresh.written_bytes;
        tap.dropped_bytes = fresh.dropped_bytes;
        tap.context = std::ptr::null_mut();
        tap.core = std::ptr::null_mut();
        tap.registry = std::ptr::null_mut();
        tap.core_listener = spa_hook::zeroed();
        tap.registry_listener = spa_hook::zeroed();
        tap.stream_listener = spa_hook::zeroed();
        tap.channels.store(2, Ordering::Relaxed);
        tap.set_node_name(match node_name {
            Some(n) if !n.is_empty() => n,
            _ => AUDIO_TAP_DEFAULT,
        });

        RING.head.store(0, Ordering::Relaxed);
        RING.tail.store(0, Ordering::Relaxed);

        tap_pw_init_once();

        // SAFETY: all pw_* calls follow the C call sequence; pointers are
        // either null-checked or owned by the tap state.
        unsafe {
            let loop_name = std::ffi::CString::new("everlive-audio-tap").unwrap();
            let loop_ = pw_thread_loop_new(loop_name.as_ptr(), std::ptr::null());
            if loop_.is_null() {
                return -libc::ENOMEM;
            }
            tap.loop_.store(loop_, Ordering::Release);

            if pw_thread_loop_start(loop_) < 0 {
                pw_thread_loop_destroy(loop_);
                tap.loop_.store(std::ptr::null_mut(), Ordering::Release);
                return -libc::EIO;
            }

            pw_thread_loop_lock(loop_);

            let mut ret: i32 = 0;
            tap.context = pw_context_new(pw_thread_loop_get_loop(loop_), std::ptr::null_mut(), 0);
            if tap.context.is_null() {
                ret = -libc::ENOMEM;
            } else {
                tap.core = pw_context_connect(tap.context, std::ptr::null_mut(), 0);
                if tap.core.is_null() {
                    ret = -libc::EIO;
                }
            }

            if ret == 0 {
                let ud = tap as *mut TapState as *mut std::os::raw::c_void;
                pw_core_add_listener(tap.core, &mut tap.core_listener, &TAP_CORE_EVENTS, ud);

                tap.registry = pw_core_get_registry(tap.core, PW_VERSION_REGISTRY, 0);
                if !tap.registry.is_null() {
                    pw_registry_add_listener(
                        tap.registry,
                        &mut tap.registry_listener,
                        &TAP_REGISTRY_EVENTS,
                        ud,
                    );
                }

                // Round-trip so the registry is fully populated before we
                // decide whether the drop-in sink exists.
                tap.pending_seq
                    .store(pw_core_sync(tap.core, PW_ID_CORE, 0), Ordering::Relaxed);
                if pw_thread_loop_timed_wait(loop_, 2) != 0 {
                    eprintln!("[AUDIO-TAP][WARN] PipeWire did not answer the registry sync");
                }

                tap_ensure_sink(tap);

                tap.running.store(1, Ordering::Release);
                pw_thread_loop_unlock(loop_);

                // SAFETY: node_name immutable while running.
                eprintln!(
                    "[AUDIO-TAP] '{}' ready ({})",
                    tap.node_name_str(),
                    if tap.target_seen.load(Ordering::Relaxed) != 0 {
                        "sink from PipeWire config"
                    } else {
                        "runtime sink"
                    }
                );
                return 0;
            }

            // fail path
            tap_teardown_locked(tap);
            pw_thread_loop_unlock(loop_);
            pw_thread_loop_stop(loop_);
            pw_thread_loop_destroy(loop_);
            tap.loop_.store(std::ptr::null_mut(), Ordering::Release);
            ret
        }
    })
}

/// `tap_set_positions` from C: speaker positions for the published layout.
/// Writes position[0] and [1] unconditionally (C does too, even for
/// channels == 1; the array has 64 entries so this is in bounds).
fn tap_set_positions(position: &mut [u32; SPA_AUDIO_MAX_CHANNELS], channels: u32) {
    let n = (channels as usize).min(SPA_AUDIO_MAX_CHANNELS);
    for p in position.iter_mut().take(n) {
        *p = SPA_AUDIO_CHANNEL_UNKNOWN;
    }
    position[0] = SPA_AUDIO_CHANNEL_FL;
    position[1] = SPA_AUDIO_CHANNEL_FR;
    if channels >= 6 {
        position[2] = SPA_AUDIO_CHANNEL_FC;
        position[3] = SPA_AUDIO_CHANNEL_LFE;
        position[4] = SPA_AUDIO_CHANNEL_RL;
        position[5] = SPA_AUDIO_CHANNEL_RR;
    }
    if channels >= 8 {
        position[6] = SPA_AUDIO_CHANNEL_SL;
        position[7] = SPA_AUDIO_CHANNEL_SR;
    }
}

/// `everlive_audio_tap_set_format`. No-op when the tap is disabled or both
/// rate and channel count are unchanged.
pub fn audio_tap_set_format(rate_hz: u32, channels: u32) {
    with_tap(|tap| {
        let loop_ = tap.loop_.load(Ordering::Acquire);
        if loop_.is_null() || tap.core.is_null() {
            return;
        }
        let rate_hz = if rate_hz == 0 { 48000 } else { rate_hz };
        let channels = if channels != 2 && channels != 6 && channels != 8 {
            2
        } else {
            channels
        };

        if !tap.stream.load(Ordering::Acquire).is_null()
            && tap.rate.load(Ordering::Relaxed) == rate_hz as i32
            && tap.channels.load(Ordering::Relaxed) == channels
        {
            return;
        }

        // Drop whatever is still queued in the old layout; the new stream
        // uses a different frame size and would otherwise play the tail as
        // garbage. Safe: the RT thread is stopped under the loop lock below.
        let head = RING.head.load(Ordering::Acquire);
        RING.tail.store(head, Ordering::Release);

        // SAFETY: mirrors the C call sequence under the thread-loop lock.
        unsafe {
            pw_thread_loop_lock(loop_);

            let stream = tap.stream.load(Ordering::Acquire);
            if !stream.is_null() {
                pw_stream_disconnect(stream);
                pw_stream_destroy(stream);
                tap.stream.store(std::ptr::null_mut(), Ordering::Release);
            }

            tap.rate.store(rate_hz as i32, Ordering::Relaxed);
            tap.channels.store(channels, Ordering::Relaxed);

            // SAFETY: node_name immutable while registered.
            let node_name = tap.node_name_str().to_string();
            let (stream_name, stream_desc) = if node_name == AUDIO_TAP_DEFAULT {
                (
                    "everlive-capture-tap".to_string(),
                    "EverLive Capture Tap".to_string(),
                )
            } else {
                (
                    format!("{}-tap", node_name.chars().take(90).collect::<String>()),
                    format!(
                        "EverLive Capture Tap ({})",
                        node_name.chars().take(64).collect::<String>()
                    ),
                )
            };

            let c_media_type = std::ffi::CString::new(PW_KEY_MEDIA_TYPE).unwrap();
            let c_audio = std::ffi::CString::new("Audio").unwrap();
            let c_media_category = std::ffi::CString::new(PW_KEY_MEDIA_CATEGORY).unwrap();
            let c_capture = std::ffi::CString::new("Capture").unwrap();
            let c_media_role = std::ffi::CString::new(PW_KEY_MEDIA_ROLE).unwrap();
            let c_production = std::ffi::CString::new("Production").unwrap();
            let c_app_name = std::ffi::CString::new(PW_KEY_APP_NAME).unwrap();
            let c_everlive_capture = std::ffi::CString::new("EverLive-Capture").unwrap();
            let c_app_icon = std::ffi::CString::new(PW_KEY_APP_ICON_NAME).unwrap();
            let c_everlive = std::ffi::CString::new("everlive").unwrap();
            let c_node_name_key = std::ffi::CString::new(PW_KEY_NODE_NAME).unwrap();
            let c_stream_name = std::ffi::CString::new(stream_name.as_str()).unwrap();
            let c_node_desc_key = std::ffi::CString::new(PW_KEY_NODE_DESCRIPTION).unwrap();
            let c_stream_desc = std::ffi::CString::new(stream_desc.as_str()).unwrap();
            let c_node_virtual_key = std::ffi::CString::new(PW_KEY_NODE_VIRTUAL).unwrap();
            let c_true = std::ffi::CString::new("true").unwrap();
            let c_target_key = std::ffi::CString::new(PW_KEY_TARGET_OBJECT).unwrap();
            let c_node_name = std::ffi::CString::new(node_name.as_str()).unwrap();
            let c_dont_reconnect = std::ffi::CString::new("node.dont-reconnect").unwrap();

            let props = pw_properties_new(
                c_media_type.as_ptr(),
                c_audio.as_ptr(),
                c_media_category.as_ptr(),
                c_capture.as_ptr(),
                c_media_role.as_ptr(),
                c_production.as_ptr(),
                c_app_name.as_ptr(),
                c_everlive_capture.as_ptr(),
                c_app_icon.as_ptr(),
                c_everlive.as_ptr(),
                c_node_name_key.as_ptr(),
                c_stream_name.as_ptr(),
                c_node_desc_key.as_ptr(),
                c_stream_desc.as_ptr(),
                c_node_virtual_key.as_ptr(),
                c_true.as_ptr(),
                c_target_key.as_ptr(),
                c_node_name.as_ptr(),
                c_dont_reconnect.as_ptr(),
                c_true.as_ptr(),
                std::ptr::null::<std::os::raw::c_char>(),
            );
            if props.is_null() {
                pw_thread_loop_unlock(loop_);
                return;
            }

            let stream = pw_stream_new(tap.core, c_stream_desc.as_ptr(), props);
            tap.stream.store(stream, Ordering::Release);
            if stream.is_null() {
                pw_thread_loop_unlock(loop_);
                return;
            }

            let ud = tap as *mut TapState as *mut std::os::raw::c_void;
            pw_stream_add_listener(stream, &mut tap.stream_listener, &TAP_STREAM_EVENTS, ud);

            // Build the EnumFormat pod (C: spa_audio_info_raw + inline
            // spa_format_audio_raw_build; re-implemented and verified
            // byte-for-byte above).
            let mut position = [0u32; SPA_AUDIO_MAX_CHANNELS];
            tap_set_positions(&mut position, channels);
            let mut pod_buf = [0u8; 1024];
            let pod_len = build_enum_format_pod(
                &mut pod_buf,
                SPA_AUDIO_FORMAT_S16_LE,
                rate_hz,
                channels,
                &position,
            );
            let pod = pod_buf.as_ptr() as *const spa_pod;
            let params: [*const spa_pod; 1] = [pod];
            let _ = pod_len;

            let res = pw_stream_connect(
                stream,
                PW_DIRECTION_OUTPUT,
                PW_ID_ANY,
                PW_STREAM_FLAG_AUTOCONNECT
                    | PW_STREAM_FLAG_DONT_RECONNECT
                    | PW_STREAM_FLAG_MAP_BUFFERS
                    | PW_STREAM_FLAG_RT_PROCESS,
                params.as_ptr(),
                1,
            );

            pw_thread_loop_unlock(loop_);

            if res < 0 {
                eprintln!("[AUDIO-TAP][WARN] connect failed ({})", spa_strerror(res));
            } else {
                eprintln!(
                    "[AUDIO-TAP] publishing {} Hz S16 {} ch to '{}'",
                    rate_hz, channels, node_name
                );
            }
        }
    })
}

/// `everlive_audio_tap_write`. Lock-free: called from the audio worker, read
/// from the PipeWire RT thread. The block is truncated to whole frames of
/// the active channel count.
pub fn audio_tap_write(data: &[u8], sample_bits: u32) {
    with_tap(|tap| {
        if tap.running.load(Ordering::Relaxed) == 0 || data.is_empty() {
            return;
        }

        let mut channels = tap.channels.load(Ordering::Relaxed);
        if !(2..=TAP_MAX_CHANNELS).contains(&channels) {
            channels = 2;
        }
        let frame_bytes = channels as usize * TAP_SAMPLE_BYTES;

        if sample_bits > 16 {
            // The streamer hands us left-aligned S32LSB (S24_3LE was widened
            // for SDL), so the top 16 bits are exactly the S16 sample.
            let mut samples = data.len() / 4;
            samples -= samples % channels as usize;
            if samples * 2 > CONVERT_BYTES {
                samples = CONVERT_BYTES / 2;
                samples -= samples % channels as usize;
            }

            // SAFETY: single writer (audio worker) as in C; `samples * 2`
            // was clamped to CONVERT_BYTES.
            unsafe {
                let conv = &mut *CONVERT.0.get();
                for i in 0..samples {
                    let v = i32::from_le_bytes([
                        data[i * 4],
                        data[i * 4 + 1],
                        data[i * 4 + 2],
                        data[i * 4 + 3],
                    ]);
                    let out = ((v as u32) >> 16) as u16;
                    conv[i * 2..i * 2 + 2].copy_from_slice(&out.to_le_bytes());
                }
                ring_write(&conv[..samples * 2], &tap.dropped_bytes, &tap.written_bytes);
            }
        } else {
            // Whole frames only: never split a channel group.
            let mut bytes = data.len();
            bytes -= bytes % frame_bytes;
            ring_write(&data[..bytes], &tap.dropped_bytes, &tap.written_bytes);
        }
    })
}

/// `everlive_audio_tap_stop`.
pub fn audio_tap_stop() {
    with_tap(|tap| {
        let loop_ = tap.loop_.load(Ordering::Acquire);
        if loop_.is_null() {
            return;
        }

        tap.running.store(0, Ordering::Release);

        // SAFETY: mirrors the C teardown sequence.
        unsafe {
            pw_thread_loop_lock(loop_);
            tap_teardown_locked(tap);
            pw_thread_loop_unlock(loop_);

            pw_thread_loop_stop(loop_);
            pw_thread_loop_destroy(loop_);
        }
        tap.loop_.store(std::ptr::null_mut(), Ordering::Release);
        tap.set_node_name("");
        tap.rate.store(0, Ordering::Relaxed);
        tap.channels.store(0, Ordering::Relaxed);
    })
}

/// `everlive_audio_tap_active`.
pub fn audio_tap_active() -> bool {
    with_tap(|tap| tap.running.load(Ordering::Relaxed) != 0)
}

/// Test hook: ring statistics (written/dropped bytes).
#[doc(hidden)]
pub fn audio_tap_stats_for_test() -> (u64, u64) {
    with_tap(|tap| {
        (
            tap.written_bytes.load(Ordering::Relaxed),
            tap.dropped_bytes.load(Ordering::Relaxed),
        )
    })
}

/// Test hook: reset ring + counters without touching PipeWire.
#[doc(hidden)]
pub fn audio_tap_reset_for_test() {
    with_tap(|tap| {
        tap.running.store(0, Ordering::Relaxed);
        tap.written_bytes.store(0, Ordering::Relaxed);
        tap.dropped_bytes.store(0, Ordering::Relaxed);
        tap.channels.store(2, Ordering::Relaxed);
    });
    RING.head.store(0, Ordering::Relaxed);
    RING.tail.store(0, Ordering::Relaxed);
}

/// Test hook: set the running flag + channel count without PipeWire.
#[doc(hidden)]
pub fn audio_tap_set_running_for_test(running: bool, channels: u32) {
    with_tap(|tap| {
        tap.running.store(running as i32, Ordering::Relaxed);
        tap.channels.store(channels, Ordering::Relaxed);
    });
}

/// Test hook: read currently queued ring bytes (drains the ring).
#[doc(hidden)]
pub fn audio_tap_drain_ring_for_test(dst: &mut [u8]) -> usize {
    ring_read(dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};
    use std::sync::Mutex as StdMutex;

    /// Tests share the global ring/tap state.
    static TEST_SERIAL: StdMutex<()> = StdMutex::new(());

    /// All `#[repr(C)]` mirrors verified against a C offsetof program
    /// compiled against the installed PipeWire/SPA headers
    /// (/tmp/audiodiff/pwoffsets.c output).
    #[test]
    fn ffi_layout_matches_headers() {
        assert_eq!(size_of::<spa_list>(), 16);
        assert_eq!(align_of::<spa_list>(), 8);
        assert_eq!(size_of::<spa_callbacks>(), 16);
        assert_eq!(size_of::<spa_hook>(), 48);
        assert_eq!(align_of::<spa_hook>(), 8);
        assert_eq!(size_of::<spa_pod>(), 8);
        assert_eq!(size_of::<pw_stream_events>(), 96);
        assert_eq!(size_of::<pw_core_events>(), 80);
        assert_eq!(size_of::<pw_registry_events>(), 24);
        assert_eq!(size_of::<spa_chunk>(), 16);
        assert_eq!(size_of::<spa_data>(), 40);
        assert_eq!(size_of::<spa_buffer>(), 24);
        assert_eq!(size_of::<pw_buffer>(), 40);
        assert_eq!(size_of::<spa_dict>(), 16);
        assert_eq!(size_of::<spa_dict_item>(), 16);

        // spa_hook field offsets.
        assert_eq!(offset_of!(spa_hook, link), 0);
        assert_eq!(offset_of!(spa_hook, cb), 16);
        assert_eq!(offset_of!(spa_hook, removed), 32);
        assert_eq!(offset_of!(spa_hook, priv_), 40);
        assert_eq!(offset_of!(spa_callbacks, funcs), 0);
        assert_eq!(offset_of!(spa_callbacks, data), 8);

        // pw_stream_events offsets.
        assert_eq!(offset_of!(pw_stream_events, version), 0);
        assert_eq!(offset_of!(pw_stream_events, destroy), 8);
        assert_eq!(offset_of!(pw_stream_events, state_changed), 16);
        assert_eq!(offset_of!(pw_stream_events, process), 64);
        assert_eq!(offset_of!(pw_stream_events, trigger_done), 88);

        // pw_core_events offsets.
        assert_eq!(offset_of!(pw_core_events, version), 0);
        assert_eq!(offset_of!(pw_core_events, info), 8);
        assert_eq!(offset_of!(pw_core_events, done), 16);
        assert_eq!(offset_of!(pw_core_events, bound_props), 72);

        // pw_registry_events offsets.
        assert_eq!(offset_of!(pw_registry_events, version), 0);
        assert_eq!(offset_of!(pw_registry_events, global), 8);
        assert_eq!(offset_of!(pw_registry_events, global_remove), 16);

        // spa_data / spa_chunk / spa_buffer / pw_buffer offsets.
        assert_eq!(offset_of!(spa_data, type_), 0);
        assert_eq!(offset_of!(spa_data, flags), 4);
        assert_eq!(offset_of!(spa_data, fd), 8);
        assert_eq!(offset_of!(spa_data, mapoffset), 16);
        assert_eq!(offset_of!(spa_data, maxsize), 20);
        assert_eq!(offset_of!(spa_data, data), 24);
        assert_eq!(offset_of!(spa_data, chunk), 32);
        assert_eq!(offset_of!(spa_chunk, offset), 0);
        assert_eq!(offset_of!(spa_chunk, size), 4);
        assert_eq!(offset_of!(spa_chunk, stride), 8);
        assert_eq!(offset_of!(spa_chunk, flags), 12);
        assert_eq!(offset_of!(spa_buffer, n_metas), 0);
        assert_eq!(offset_of!(spa_buffer, n_datas), 4);
        assert_eq!(offset_of!(spa_buffer, datas), 16);
        assert_eq!(offset_of!(pw_buffer, buffer), 0);
        assert_eq!(offset_of!(pw_buffer, user_data), 8);

        // spa_dict offsets.
        assert_eq!(offset_of!(spa_dict, flags), 0);
        assert_eq!(offset_of!(spa_dict, n_items), 4);
        assert_eq!(offset_of!(spa_dict, items), 8);
        assert_eq!(offset_of!(spa_dict_item, key), 0);
        assert_eq!(offset_of!(spa_dict_item, value), 8);

        // spa_pod offsets.
        assert_eq!(offset_of!(spa_pod, size), 0);
        assert_eq!(offset_of!(spa_pod, type_), 4);
    }

    /// Byte-exact comparison against the C inline
    /// `spa_format_audio_raw_build` output (ground truth generated with
    /// /tmp/audiodiff/podground.c against the installed headers).
    #[test]
    fn pod_serializer_matches_c() {
        let pos2 = [SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR];
        let pos6 = [
            SPA_AUDIO_CHANNEL_FL,
            SPA_AUDIO_CHANNEL_FR,
            SPA_AUDIO_CHANNEL_FC,
            SPA_AUDIO_CHANNEL_LFE,
            SPA_AUDIO_CHANNEL_RL,
            SPA_AUDIO_CHANNEL_RR,
        ];
        let pos8 = [
            SPA_AUDIO_CHANNEL_FL,
            SPA_AUDIO_CHANNEL_FR,
            SPA_AUDIO_CHANNEL_FC,
            SPA_AUDIO_CHANNEL_LFE,
            SPA_AUDIO_CHANNEL_RL,
            SPA_AUDIO_CHANNEL_RR,
            SPA_AUDIO_CHANNEL_SL,
            SPA_AUDIO_CHANNEL_SR,
        ];

        type PodCase<'a> = (&'a str, u32, u32, u32, &'a [u32], &'a str);
        let cases: &[PodCase] = &[
            (
                "s16_48k_2ch",
                SPA_AUDIO_FORMAT_S16_LE,
                48000,
                2,
                &pos2,
                "a00000000f00000003000400030000000100000000000000040000000300000001000000000000000200000000000000040000000300000001000000000000000100010000000000040000000300000003010000000000000300010000000000040000000400000080bb0000000000000400010000000000040000000400000002000000000000000500010000000000100000000d00000004000000030000000300000004000000",
            ),
            (
                "s16_44k_2ch",
                SPA_AUDIO_FORMAT_S16_LE,
                44100,
                2,
                &pos2,
                "a00000000f00000003000400030000000100000000000000040000000300000001000000000000000200000000000000040000000300000001000000000000000100010000000000040000000300000003010000000000000300010000000000040000000400000044ac0000000000000400010000000000040000000400000002000000000000000500010000000000100000000d00000004000000030000000300000004000000",
            ),
            (
                "s16_48k_6ch",
                SPA_AUDIO_FORMAT_S16_LE,
                48000,
                6,
                &pos6,
                "b00000000f00000003000400030000000100000000000000040000000300000001000000000000000200000000000000040000000300000001000000000000000100010000000000040000000300000003010000000000000300010000000000040000000400000080bb0000000000000400010000000000040000000400000006000000000000000500010000000000200000000d0000000400000003000000030000000400000005000000060000000c0000000d000000",
            ),
            (
                "s16_48k_8ch",
                SPA_AUDIO_FORMAT_S16_LE,
                48000,
                8,
                &pos8,
                "b80000000f00000003000400030000000100000000000000040000000300000001000000000000000200000000000000040000000300000001000000000000000100010000000000040000000300000003010000000000000300010000000000040000000400000080bb0000000000000400010000000000040000000400000008000000000000000500010000000000280000000d0000000400000003000000030000000400000005000000060000000c0000000d0000000700000008000000",
            ),
            (
                "s16_32k_2ch",
                SPA_AUDIO_FORMAT_S16_LE,
                32000,
                2,
                &pos2,
                "a00000000f000000030004000300000001000000000000000400000003000000010000000000000002000000000000000400000003000000010000000000000001000100000000000400000003000000030100000000000003000100000000000400000004000000007d0000000000000400010000000000040000000400000002000000000000000500010000000000100000000d00000004000000030000000300000004000000",
            ),
            (
                "unknown_0_0",
                SPA_AUDIO_FORMAT_UNKNOWN,
                0,
                0,
                &[],
                "380000000f0000000300040003000000010000000000000004000000030000000100000000000000020000000000000004000000030000000100000000000000",
            ),
        ];

        for (tag, format, rate, channels, pos, expected_hex) in cases {
            let mut buf = [0u8; 1024];
            let n = build_enum_format_pod(&mut buf, *format, *rate, *channels, pos);
            let hex: String = buf[..n].iter().map(|b| format!("{:02x}", b)).collect();
            assert_eq!(&hex, expected_hex, "pod mismatch for {}", tag);
        }
    }

    #[test]
    fn format_sink_description_matches_c() {
        assert_eq!(format_sink_description(""), "EverLive Capture Audio");
        assert_eq!(
            format_sink_description(AUDIO_TAP_DEFAULT),
            "EverLive Capture Audio"
        );
        assert_eq!(
            format_sink_description("my-sink"),
            "EverLive Capture Audio (my-sink)"
        );
        // '"', '{', '}', '\\' are replaced with '_'.
        assert_eq!(
            format_sink_description("a\"b{c}d\\e"),
            "EverLive Capture Audio (a_b_c_d_e)"
        );
        // Node name truncated to 64 chars inside the parentheses.
        let long = "x".repeat(100);
        let desc = format_sink_description(&long);
        assert_eq!(desc, format!("EverLive Capture Audio ({})", "x".repeat(64)));
    }

    #[test]
    fn positions_match_c_layouts() {
        let mut p = [99u32; SPA_AUDIO_MAX_CHANNELS];
        tap_set_positions(&mut p, 2);
        assert_eq!(&p[..4], &[FL, FR, 99, 99]);
        let mut p = [99u32; SPA_AUDIO_MAX_CHANNELS];
        tap_set_positions(&mut p, 6);
        assert_eq!(&p[..8], &[FL, FR, FC, LFE, RL, RR, 99, 99]);
        let mut p = [99u32; SPA_AUDIO_MAX_CHANNELS];
        tap_set_positions(&mut p, 8);
        assert_eq!(&p[..8], &[FL, FR, FC, LFE, RL, RR, SL, SR]);
        // C writes position[0]/[1] unconditionally, even for channels == 1.
        let mut p = [99u32; SPA_AUDIO_MAX_CHANNELS];
        tap_set_positions(&mut p, 1);
        assert_eq!(&p[..3], &[FL, FR, 99]);
        const FL: u32 = SPA_AUDIO_CHANNEL_FL;
        const FR: u32 = SPA_AUDIO_CHANNEL_FR;
        const FC: u32 = SPA_AUDIO_CHANNEL_FC;
        const LFE: u32 = SPA_AUDIO_CHANNEL_LFE;
        const RL: u32 = SPA_AUDIO_CHANNEL_RL;
        const RR: u32 = SPA_AUDIO_CHANNEL_RR;
        const SL: u32 = SPA_AUDIO_CHANNEL_SL;
        const SR: u32 = SPA_AUDIO_CHANNEL_SR;
    }

    #[test]
    fn ring_wraparound_and_full_drop() {
        let _g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        audio_tap_reset_for_test();
        audio_tap_set_running_for_test(true, 2);

        // Fill most of the ring, then wrap around.
        let block = vec![0xABu8; 60000];
        audio_tap_write(&block, 16);
        let (written, dropped) = audio_tap_stats_for_test();
        assert_eq!(written, 60000);
        assert_eq!(dropped, 0);

        let mut dst = vec![0u8; 60000];
        let n = audio_tap_drain_ring_for_test(&mut dst);
        assert_eq!(n, 60000);
        assert!(dst.iter().all(|&b| b == 0xAB));

        // Now write across the wrap boundary.
        let block2 = vec![0xCDu8; 20000];
        audio_tap_write(&block2, 16);
        let mut dst2 = vec![0u8; 20000];
        let n2 = audio_tap_drain_ring_for_test(&mut dst2);
        assert_eq!(n2, 20000);
        assert!(dst2.iter().all(|&b| b == 0xCD));

        // Overfill: 70000 > 65536 capacity -> dropped, nothing queued.
        let big = vec![0xEFu8; 70000];
        audio_tap_write(&big, 16);
        let (written, dropped) = audio_tap_stats_for_test();
        assert_eq!(written, 60000 + 20000);
        assert_eq!(dropped, 70000);
        let mut dst3 = vec![0u8; 16];
        assert_eq!(audio_tap_drain_ring_for_test(&mut dst3), 0);

        audio_tap_reset_for_test();
    }

    #[test]
    fn write_s16_truncates_to_whole_frames() {
        let _g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        audio_tap_reset_for_test();
        audio_tap_set_running_for_test(true, 2);

        // 7 bytes at 2ch S16 (frame = 4 bytes) -> 4 bytes queued.
        let data = [1u8, 2, 3, 4, 5, 6, 7];
        audio_tap_write(&data, 16);
        let mut dst = [0u8; 16];
        let n = audio_tap_drain_ring_for_test(&mut dst);
        assert_eq!(n, 4);
        assert_eq!(&dst[..4], &[1, 2, 3, 4]);

        // 6 channels: frame = 12 bytes; 13 bytes -> 12 queued.
        audio_tap_reset_for_test();
        audio_tap_set_running_for_test(true, 6);
        let data = [0x55u8; 13];
        audio_tap_write(&data, 16);
        let mut dst = [0u8; 16];
        let n = audio_tap_drain_ring_for_test(&mut dst);
        assert_eq!(n, 12);

        // Inactive tap drops everything silently.
        audio_tap_reset_for_test();
        audio_tap_write(&data, 16);
        let (written, dropped) = audio_tap_stats_for_test();
        assert_eq!((written, dropped), (0, 0));
        audio_tap_reset_for_test();
    }

    #[test]
    fn write_s24_takes_top_16_bits() {
        let _g = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        audio_tap_reset_for_test();
        audio_tap_set_running_for_test(true, 2);

        // Left-aligned S32LSB samples: 0x12345678 -> S16 0x1234,
        // 0xFFFF0000 (negative) -> 0xFFFF, 0x00FF00FF -> 0x00FF,
        // 0x7FFFFFFF -> 0x7FFF. 4 samples at 2ch = whole groups.
        let mut data = Vec::new();
        data.extend_from_slice(&0x12345678i32.to_le_bytes());
        data.extend_from_slice(&(-65536i32).to_le_bytes()); // 0xFFFF0000
        data.extend_from_slice(&0x00FF00FFi32.to_le_bytes()); // -> 0x00FF
        data.extend_from_slice(&0x7FFFFFFFi32.to_le_bytes()); // -> 0x7FFF
        audio_tap_write(&data, 24);

        let mut dst = [0u8; 16];
        let n = audio_tap_drain_ring_for_test(&mut dst);
        assert_eq!(n, 8);
        assert_eq!(&dst[..2], &0x1234u16.to_le_bytes());
        assert_eq!(&dst[2..4], &0xFFFFu16.to_le_bytes());
        assert_eq!(&dst[4..6], &0x00FFu16.to_le_bytes());
        assert_eq!(&dst[6..8], &0x7FFFu16.to_le_bytes());

        // Samples truncated to whole channel groups: 3 samples at 2ch -> 2.
        audio_tap_reset_for_test();
        audio_tap_set_running_for_test(true, 2);
        let mut data = Vec::new();
        for v in [1i32, 2, 3] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        audio_tap_write(&data, 24);
        let mut dst = [0u8; 16];
        let n = audio_tap_drain_ring_for_test(&mut dst);
        assert_eq!(n, 4); // 2 samples * 2 bytes

        audio_tap_reset_for_test();
    }

    #[test]
    fn dict_lookup_finds_keys() {
        let k1 = std::ffi::CString::new("node.name").unwrap();
        let v1 = std::ffi::CString::new("everlive-capture-audio").unwrap();
        let k2 = std::ffi::CString::new("other").unwrap();
        let v2 = std::ffi::CString::new("x").unwrap();
        let items = [
            spa_dict_item {
                key: k1.as_ptr(),
                value: v1.as_ptr(),
            },
            spa_dict_item {
                key: k2.as_ptr(),
                value: v2.as_ptr(),
            },
        ];
        let dict = spa_dict {
            flags: 0,
            n_items: 2,
            items: items.as_ptr(),
        };
        // SAFETY: dict and items are valid for the duration of the calls.
        unsafe {
            assert_eq!(
                spa_dict_lookup(&dict, "node.name"),
                Some("everlive-capture-audio")
            );
            assert_eq!(spa_dict_lookup(&dict, "other"), Some("x"));
            assert_eq!(spa_dict_lookup(&dict, "missing"), None);
            assert!(spa_dict_lookup(std::ptr::null(), "node.name").is_none());
        }
    }

    #[test]
    fn strerror_matches_c_helper() {
        // spa_strerror(-ENOENT) == strerror(ENOENT).
        assert_eq!(spa_strerror(-libc::ENOENT), "No such file or directory");
        assert_eq!(spa_strerror(-libc::EINVAL), "Invalid argument");
        // Async result -> EINPROGRESS text.
        let async_err: i32 = (1 << 30) | 5;
        assert_eq!(spa_strerror(async_err), "Operation now in progress");
    }

    #[test]
    fn spa_interface_dispatches_core_and_registry_methods() {
        use std::os::raw::{c_int, c_void};

        struct MockData {
            core_listener_called: bool,
            sync_seq: c_int,
            reg_listener_called: bool,
        }

        unsafe extern "C" fn mock_core_add_listener(
            obj: *mut c_void,
            _listener: *mut spa_hook,
            _events: *const pw_core_events,
            _data: *mut c_void,
        ) -> c_int {
            (*(obj as *mut MockData)).core_listener_called = true;
            0
        }

        unsafe extern "C" fn mock_core_sync(obj: *mut c_void, _id: u32, seq: c_int) -> c_int {
            (*(obj as *mut MockData)).sync_seq = seq;
            42
        }

        unsafe extern "C" fn mock_get_registry(
            obj: *mut c_void,
            _version: u32,
            _user_data_size: usize,
        ) -> *mut pw_registry {
            obj as *mut pw_registry
        }

        unsafe extern "C" fn mock_reg_add_listener(
            obj: *mut c_void,
            _listener: *mut spa_hook,
            _events: *const pw_registry_events,
            _data: *mut c_void,
        ) -> c_int {
            (*(obj as *mut MockData)).reg_listener_called = true;
            0
        }

        let mut mock = MockData {
            core_listener_called: false,
            sync_seq: 0,
            reg_listener_called: false,
        };
        let core_methods = pw_core_methods {
            version: 0,
            add_listener: Some(mock_core_add_listener),
            hello: std::ptr::null(),
            sync: Some(mock_core_sync),
            pong: std::ptr::null(),
            error: std::ptr::null(),
            get_registry: Some(mock_get_registry),
            create_object: std::ptr::null(),
            destroy: std::ptr::null(),
        };
        let mut core_iface = spa_interface {
            type_: std::ptr::null(),
            version: 0,
            cb: spa_callbacks {
                funcs: (&core_methods as *const pw_core_methods).cast(),
                data: (&mut mock as *mut MockData).cast(),
            },
        };
        let reg_methods = pw_registry_methods {
            version: 0,
            add_listener: Some(mock_reg_add_listener),
            bind: std::ptr::null(),
            destroy: std::ptr::null(),
        };
        let mut reg_iface = spa_interface {
            type_: std::ptr::null(),
            version: 0,
            cb: spa_callbacks {
                funcs: (&reg_methods as *const pw_registry_methods).cast(),
                data: (&mut mock as *mut MockData).cast(),
            },
        };

        let mut hook = spa_hook::zeroed();
        unsafe {
            assert_eq!(
                pw_core_add_listener(
                    std::ptr::null_mut(),
                    &mut hook,
                    &TAP_CORE_EVENTS,
                    std::ptr::null_mut()
                ),
                -libc::EINVAL
            );
            assert!(pw_core_get_registry(std::ptr::null_mut(), PW_VERSION_REGISTRY, 0).is_null());
            assert_eq!(pw_core_sync(std::ptr::null_mut(), 0, 1), -libc::EINVAL);
            assert_eq!(
                pw_registry_add_listener(
                    std::ptr::null_mut(),
                    &mut hook,
                    &TAP_REGISTRY_EVENTS,
                    std::ptr::null_mut()
                ),
                -libc::EINVAL
            );

            let core_ptr = (&mut core_iface as *mut spa_interface).cast::<pw_core>();
            assert_eq!(
                pw_core_add_listener(core_ptr, &mut hook, &TAP_CORE_EVENTS, std::ptr::null_mut()),
                0
            );
            assert_eq!(pw_core_sync(core_ptr, PW_ID_CORE, 7), 42);
            let reg_out = pw_core_get_registry(core_ptr, PW_VERSION_REGISTRY, 0);
            assert_eq!(reg_out, (&mut mock as *mut MockData).cast::<pw_registry>());

            let reg_ptr = (&mut reg_iface as *mut spa_interface).cast::<pw_registry>();
            assert_eq!(
                pw_registry_add_listener(
                    reg_ptr,
                    &mut hook,
                    &TAP_REGISTRY_EVENTS,
                    std::ptr::null_mut()
                ),
                0
            );
        }

        assert!(mock.core_listener_called);
        assert_eq!(mock.sync_seq, 7);
        assert!(mock.reg_listener_called);
    }
}
