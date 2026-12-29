// SPDX-License-Identifier: GPL-2.0-only
//! Card descriptor for the shared V4L2 preload engine.
//!
//! Port of `everlive_v4l2_card.h` plus the per-card descriptor translation
//! units (`gc573-v4l2.c`, `gc570d-v4l2.c`, `hwsuhd-v4l2.c`,
//! `everlive-cam-v4l2.c`). Each preload DSO binds exactly one descriptor;
//! the state machine and the libc interposer use it for node numbers, names,
//! formats, mmap layout and the shared frame-store name.

/// Maximum number of ports (HDMI inputs) per card.
pub const V4L2_MAX_PORTS: usize = 2;
/// Maximum number of discrete frame sizes advertised.
pub const V4L2_MAX_SIZES: usize = 8;
/// Maximum number of discrete frame intervals advertised.
pub const V4L2_MAX_FPS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V4l2Size {
    pub width: u32,
    pub height: u32,
}

/// S_FMT/TRY_FMT clamp bucket.
///
/// Requests up to `request_width` x `request_height` are answered with
/// `width` x `height`. Buckets are listed smallest first; the last bucket is
/// also the fallback for larger requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V4l2Clamp {
    pub request_width: u32,
    pub request_height: u32,
    pub width: u32,
    pub height: u32,
}

/// Per-card descriptor, mirroring `struct everlive_v4l2_card`.
///
/// This is a Rust-internal type shared between `everlive-core`, the preload
/// library and the per-card cdylib crates; it is intentionally NOT a stable
/// C ABI (the C struct is only ever consumed inside one DSO as well).
#[derive(Debug)]
pub struct V4l2Card {
    pub shm_name: &'static str,
    pub slug: &'static str,
    pub driver: &'static str,
    pub card_name: &'static str,
    pub port_names: [&'static str; V4L2_MAX_PORTS],
    pub bus_suffixes: [&'static str; V4L2_MAX_PORTS],
    pub fallback_bdf: &'static str,
    pub node_base: u32,
    pub port_count: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub default_width: u32,
    pub default_height: u32,
    pub mmap_base: u32,
    pub mmap_stride: u32,
    pub sizes: &'static [V4l2Size],
    pub fps_denominators: &'static [u32],
    pub clamps: &'static [V4l2Clamp],
}

const NO_SUFFIX: [&str; V4L2_MAX_PORTS] = ["", ""];

// ---------------------------------------------------------------------------
// GC573 (Live Gamer 4K) — /dev/video63
// ---------------------------------------------------------------------------

static GC573_SIZES: &[V4l2Size] = &[
    V4l2Size {
        width: 3840,
        height: 2160,
    },
    V4l2Size {
        width: 2560,
        height: 1440,
    },
    V4l2Size {
        width: 1920,
        height: 1080,
    },
    V4l2Size {
        width: 1280,
        height: 720,
    },
    V4l2Size {
        width: 640,
        height: 360,
    },
];

static GC573_FPS: &[u32] = &[60, 120, 240, 144, 30, 50];

static GC573_CLAMPS: &[V4l2Clamp] = &[
    V4l2Clamp {
        request_width: 640,
        request_height: 480,
        width: 640,
        height: 360,
    },
    V4l2Clamp {
        request_width: 1280,
        request_height: 720,
        width: 1280,
        height: 720,
    },
    V4l2Clamp {
        request_width: 1920,
        request_height: 1080,
        width: 1920,
        height: 1080,
    },
    V4l2Clamp {
        request_width: 2560,
        request_height: 1440,
        width: 2560,
        height: 1440,
    },
    V4l2Clamp {
        request_width: 3840,
        request_height: 2160,
        width: 3840,
        height: 2160,
    },
];

pub static GC573_CARD: V4l2Card = V4l2Card {
    shm_name: "/gc573_v4l2_shm",
    slug: "gc573",
    driver: "gc573-user",
    card_name: "EverLive GC573 Live Gamer 4K",
    port_names: ["EverLive GC573 Live Gamer 4K", ""],
    bus_suffixes: NO_SUFFIX,
    fallback_bdf: "everlive:gc573",
    node_base: 63,
    port_count: 1,
    max_width: 3840,
    max_height: 2160,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x5000_0000,
    mmap_stride: 0x0200_0000, // 32 MB stride for 4K frames
    sizes: GC573_SIZES,
    fps_denominators: GC573_FPS,
    clamps: GC573_CLAMPS,
};

// ---------------------------------------------------------------------------
// GC570D (Live Gamer DUO) — /dev/video60 + /dev/video61
// ---------------------------------------------------------------------------

static GC570D_SIZES: &[V4l2Size] = &[
    V4l2Size {
        width: 1920,
        height: 1080,
    },
    V4l2Size {
        width: 1280,
        height: 720,
    },
    V4l2Size {
        width: 640,
        height: 360,
    },
];

static GC570D_FPS: &[u32] = &[60, 30, 50];

static GC570D_CLAMPS: &[V4l2Clamp] = &[
    V4l2Clamp {
        request_width: 640,
        request_height: 480,
        width: 640,
        height: 360,
    },
    V4l2Clamp {
        request_width: 1280,
        request_height: 720,
        width: 1280,
        height: 720,
    },
    V4l2Clamp {
        request_width: 1920,
        request_height: 1080,
        width: 1920,
        height: 1080,
    },
];

pub static GC570D_CARD: V4l2Card = V4l2Card {
    shm_name: "/gc570d_v4l2_shm",
    slug: "gc570d",
    driver: "gc570d-user",
    card_name: "EverLive GC570D",
    port_names: ["GC570D HDMI 1 (Passthrough)", "GC570D HDMI 2 (Capture)"],
    bus_suffixes: ["-hdmi1", "-hdmi2"],
    fallback_bdf: "0000:06:00.0",
    node_base: 60,
    port_count: 2,
    max_width: 1920,
    max_height: 1080,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x4000_0000,
    mmap_stride: 0x0080_0000,
    sizes: GC570D_SIZES,
    fps_denominators: GC570D_FPS,
    clamps: GC570D_CLAMPS,
};

// ---------------------------------------------------------------------------
// HWS UHD (ACASIS VS2583 / AVMatrix VC12-4K) — /dev/video64
// ---------------------------------------------------------------------------

static HWSUHD_SIZES: &[V4l2Size] = &[
    V4l2Size {
        width: 3840,
        height: 2160,
    },
    V4l2Size {
        width: 2560,
        height: 1440,
    },
    V4l2Size {
        width: 1920,
        height: 1080,
    },
    V4l2Size {
        width: 1280,
        height: 720,
    },
    V4l2Size {
        width: 640,
        height: 360,
    },
];

static HWSUHD_FPS: &[u32] = &[60, 120, 144, 240, 30, 50];

static HWSUHD_CLAMPS: &[V4l2Clamp] = &[
    V4l2Clamp {
        request_width: 640,
        request_height: 480,
        width: 640,
        height: 360,
    },
    V4l2Clamp {
        request_width: 1280,
        request_height: 720,
        width: 1280,
        height: 720,
    },
    V4l2Clamp {
        request_width: 1920,
        request_height: 1080,
        width: 1920,
        height: 1080,
    },
    V4l2Clamp {
        request_width: 2560,
        request_height: 1440,
        width: 2560,
        height: 1440,
    },
    V4l2Clamp {
        request_width: 3840,
        request_height: 2160,
        width: 3840,
        height: 2160,
    },
];

pub static HWSUHD_CARD: V4l2Card = V4l2Card {
    shm_name: "/hwsuhd_v4l2_shm",
    slug: "hwsuhd",
    driver: "hwsuhd-user",
    card_name: "EverLive HWS UHD Capture",
    port_names: ["EverLive HWS UHD Capture", ""],
    bus_suffixes: NO_SUFFIX,
    fallback_bdf: "everlive:hwsuhd",
    node_base: 64,
    port_count: 1,
    max_width: 3840,
    max_height: 2160,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x6000_0000,
    mmap_stride: 0x0200_0000, // 32 MB: 4K RGB32 is 33,177,600 bytes
    sizes: HWSUHD_SIZES,
    fps_denominators: HWSUHD_FPS,
    clamps: HWSUHD_CLAMPS,
};

// ---------------------------------------------------------------------------
// EverLive webcam bridge — /dev/video65
// ---------------------------------------------------------------------------

static CAM_SIZES: &[V4l2Size] = &[
    V4l2Size {
        width: 1920,
        height: 1080,
    },
    V4l2Size {
        width: 1280,
        height: 720,
    },
    V4l2Size {
        width: 2560,
        height: 1440,
    },
    V4l2Size {
        width: 3840,
        height: 2160,
    },
    V4l2Size {
        width: 960,
        height: 540,
    },
    V4l2Size {
        width: 640,
        height: 360,
    },
];

static CAM_FPS: &[u32] = &[30, 60, 25, 24];

static CAM_CLAMPS: &[V4l2Clamp] = &[
    V4l2Clamp {
        request_width: 640,
        request_height: 480,
        width: 640,
        height: 360,
    },
    V4l2Clamp {
        request_width: 960,
        request_height: 540,
        width: 960,
        height: 540,
    },
    V4l2Clamp {
        request_width: 1280,
        request_height: 720,
        width: 1280,
        height: 720,
    },
    V4l2Clamp {
        request_width: 1920,
        request_height: 1080,
        width: 1920,
        height: 1080,
    },
    V4l2Clamp {
        request_width: 2560,
        request_height: 1440,
        width: 2560,
        height: 1440,
    },
    V4l2Clamp {
        request_width: 3840,
        request_height: 2160,
        width: 3840,
        height: 2160,
    },
];

pub static CAM_CARD: V4l2Card = V4l2Card {
    shm_name: "/everlive_cam_v4l2_shm",
    slug: "everlive-cam",
    driver: "everlive-cam",
    card_name: "EverLive Webcam",
    port_names: ["EverLive Webcam", ""],
    bus_suffixes: NO_SUFFIX,
    fallback_bdf: "everlive:cam",
    node_base: 65,
    port_count: 1,
    max_width: 3840,
    max_height: 2160,
    default_width: 1920,
    default_height: 1080,
    mmap_base: 0x7000_0000,
    mmap_stride: 0x0200_0000, // 32 MB: 4K RGB32 is 33,177,600 bytes
    sizes: CAM_SIZES,
    fps_denominators: CAM_FPS,
    clamps: CAM_CLAMPS,
};
