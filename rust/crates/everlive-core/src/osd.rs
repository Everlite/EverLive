// SPDX-License-Identifier: GPL-2.0-only
//! Rust port of the pure (non-rendering) core of
//! `tools/libeverlive-core/osd/everlive_osd.c` + `everlive_osd_theme.h`:
//! shared OSD layout placement, card-list parsing, stats formatting,
//! action labels, and the theme constants.
//!
//! Scope split (deliberate): the C file also contains the SDL_ttf
//! rendering builders (`everlive_osd_build_card`/`build_stats`/
//! `build_popup`/`build_tooltip`/`build_details`/`build_toast`/
//! `build_text`, the render/destroy helpers, font loading). Those need
//! SDL2 + SDL_ttf FFI, which this crate deliberately does not grow (the C
//! header says the same: the OSD lives outside the core library so the
//! core does not gain an SDL/TTF dependency). They land with the
//! streamer OSD slice in `everlive-gc573`, which already owns the SDL
//! FFI. Everything on the pure side — including every function
//! `tests/test_osd_layout.c` exercises — is ported here exactly.
//!
//! Deviations from C (documented, behavior-identical):
//! - C writes formatted text into caller buffers with `snprintf`
//!   truncation; the Rust functions return `String` (no truncation).
//!   The truncation only matters at the deferred rendering call sites,
//!   which will re-apply it with their fixed-size cache-key buffers.
//! - C reads `SDL_Rect`; [`OsdRect`] is layout-identical (`repr(C)`,
//!   four `c_int`) so the rendering slice can convert field-wise.
//! - NULL pointer checks are unrepresentable with references/`Option`.
//! - [`parse_cards`] takes `&str` instead of a nullable `const char *`;
//!   an empty spec returns 0 like C's `!spec || !*spec` check.

use std::os::raw::c_int;

// ---------------------------------------------------------------------------
// Theme constants (everlive_osd_theme.h, generated from ui_theme.py)
// ---------------------------------------------------------------------------

pub const EVERLIVE_OSD_HUB_SCALE: f32 = 1.0;

pub const EVERLIVE_OSD_CARD_BG: u32 = 0x202334;
pub const EVERLIVE_OSD_CARD_BORDER: u32 = 0x2A2D3E;
pub const EVERLIVE_OSD_GROUP_BORDER: u32 = 0x3F455C;
pub const EVERLIVE_OSD_TITLE: u32 = 0xE7EBF2;
pub const EVERLIVE_OSD_TEXT_MUTED: u32 = 0x9AA0B0;
pub const EVERLIVE_OSD_TEXT_DIM: u32 = 0x969CAE;
pub const EVERLIVE_OSD_INPUT_BG: u32 = 0x25334A;
pub const EVERLIVE_OSD_INPUT_BG_HOVER: u32 = 0x2D3E5A;
pub const EVERLIVE_OSD_INPUT_BORDER: u32 = 0x334155;
pub const EVERLIVE_OSD_SEGMENT_BG: u32 = 0x161927;
pub const EVERLIVE_OSD_CHIP_BG: u32 = 0x202334;
pub const EVERLIVE_OSD_CHIP_BORDER: u32 = 0x3A3650;
pub const EVERLIVE_OSD_HOVER_BG: u32 = 0x262A3C;
pub const EVERLIVE_OSD_HOVER_BORDER: u32 = 0x3A3E54;
pub const EVERLIVE_OSD_TOOLTIP_BG: u32 = 0x202334;
pub const EVERLIVE_OSD_TOOLTIP_BORDER: u32 = 0x3F455C;
pub const EVERLIVE_OSD_KBD_BG: u32 = 0x1E2634;
pub const EVERLIVE_OSD_DIVIDER: u32 = 0x3F455C;
pub const EVERLIVE_OSD_TRACK: u32 = 0x262A3C;
pub const EVERLIVE_OSD_KNOB: u32 = 0xF8FAFC;
pub const EVERLIVE_OSD_LIVE: u32 = 0x7FD8C0;
pub const EVERLIVE_OSD_LIVE_OFF: u32 = 0x969CAE;
pub const EVERLIVE_OSD_MINT_BG: u32 = 0x23423B;
pub const EVERLIVE_OSD_MINT_BORDER: u32 = 0x3C6B63;
pub const EVERLIVE_OSD_MINT: u32 = 0x7FD8C0;
pub const EVERLIVE_OSD_WARN_BG: u32 = 0x3A2E1C;
pub const EVERLIVE_OSD_WARN_BORDER: u32 = 0x6B5734;
pub const EVERLIVE_OSD_WARN: u32 = 0xE8B36B;
pub const EVERLIVE_OSD_DANGER_BG: u32 = 0x3B1D25;
pub const EVERLIVE_OSD_DANGER_BORDER: u32 = 0x7A2A38;
pub const EVERLIVE_OSD_DANGER: u32 = 0xFF6B7A;
pub const EVERLIVE_OSD_BLUE: u32 = 0x3B5B8C;
pub const EVERLIVE_OSD_BLUE_BORDER: u32 = 0x4A6FA5;
pub const EVERLIVE_OSD_BLUE_TEXT: u32 = 0xE4EEFF;
pub const EVERLIVE_OSD_ON_ACCENT: u32 = 0xFFFFFF;
pub const EVERLIVE_OSD_CARD_ALPHA: u32 = 240;

pub const EVERLIVE_OSD_BAR_PAD_X: f32 = 16.0;
pub const EVERLIVE_OSD_BAR_PAD_Y: f32 = 14.0;
pub const EVERLIVE_OSD_GAP: f32 = 10.0;
pub const EVERLIVE_OSD_INFO_GAP: f32 = 20.0;
pub const EVERLIVE_OSD_CONTROL_H: f32 = 36.0;
pub const EVERLIVE_OSD_CONTROL_PAD_X: f32 = 14.0;
pub const EVERLIVE_OSD_CONTROL_GAP: f32 = 8.0;
pub const EVERLIVE_OSD_ICON_BUTTON: f32 = 36.0;
pub const EVERLIVE_OSD_ICON_GAP: f32 = 10.0;
pub const EVERLIVE_OSD_ICON_SIZE: f32 = 18.0;
pub const EVERLIVE_OSD_CHEVRON_SIZE: f32 = 12.0;
pub const EVERLIVE_OSD_RADIUS_CARD: f32 = 12.0;
pub const EVERLIVE_OSD_RADIUS_GROUP: f32 = 6.0;
pub const EVERLIVE_OSD_RADIUS_CONTROL: f32 = 8.0;
pub const EVERLIVE_OSD_RADIUS_POPUP: f32 = 6.0;
pub const EVERLIVE_OSD_RADIUS_TOOLTIP: f32 = 8.0;
pub const EVERLIVE_OSD_RADIUS_TOAST: f32 = 8.0;
pub const EVERLIVE_OSD_TITLE_SIZE: f32 = 15.0;
pub const EVERLIVE_OSD_TITLE_TRACKING: f32 = 0.6;
pub const EVERLIVE_OSD_LABEL_SIZE: f32 = 14.0;
pub const EVERLIVE_OSD_DETAIL_SIZE: f32 = 12.5;
pub const EVERLIVE_OSD_TOOLTIP_SIZE: f32 = 13.0;
pub const EVERLIVE_OSD_KEY_SIZE: f32 = 12.0;
pub const EVERLIVE_OSD_TOAST_SIZE: f32 = 12.5;
pub const EVERLIVE_OSD_TOAST_H: f32 = 36.0;
pub const EVERLIVE_OSD_TOAST_PAD_X: f32 = 12.0;
pub const EVERLIVE_OSD_TOAST_DOT: f32 = 6.0;
pub const EVERLIVE_OSD_POPUP_ROW_H: f32 = 32.0;
pub const EVERLIVE_OSD_POPUP_PAD: f32 = 5.0;
pub const EVERLIVE_OSD_POPUP_TEXT_SIZE: f32 = 14.0;
pub const EVERLIVE_OSD_POPUP_ITEM_PAD_X: f32 = 14.0;
pub const EVERLIVE_OSD_VOLUME_W: f32 = 250.0;
pub const EVERLIVE_OSD_VOLUME_H: f32 = 56.0;
pub const EVERLIVE_OSD_TRACK_H: f32 = 4.0;
pub const EVERLIVE_OSD_KNOB_SIZE: f32 = 14.0;
pub const EVERLIVE_OSD_DOT_SIZE: f32 = 8.0;
pub const EVERLIVE_OSD_DIVIDER_W: f32 = 1.0;
pub const EVERLIVE_OSD_DETAIL_PAD_X: f32 = 12.0;
pub const EVERLIVE_OSD_DETAIL_PAD_Y: f32 = 9.0;
pub const EVERLIVE_OSD_TOOLTIP_PAD: f32 = 8.0;
pub const EVERLIVE_OSD_TOOLTIP_GAP: f32 = 10.0;
pub const EVERLIVE_OSD_KEY_PAD_X: f32 = 6.0;
pub const EVERLIVE_OSD_NOTIFY_GAP: f32 = 10.0;

// ---------------------------------------------------------------------------
// Header constants (everlive_osd.h)
// ---------------------------------------------------------------------------

pub const EVERLIVE_OSD_MAX_CARDS: usize = 8;
pub const EVERLIVE_OSD_VOLUME_MAX: i32 = 100;

// Font Awesome Free 6 solid codepoints.
pub const EVERLIVE_OSD_ICON_CHEVRON: u32 = 0xF078;
pub const EVERLIVE_OSD_ICON_PIP: u32 = 0xF2D2;
pub const EVERLIVE_OSD_ICON_VOLUME: u32 = 0xF028;
pub const EVERLIVE_OSD_ICON_MUTE: u32 = 0xF6A9;
pub const EVERLIVE_OSD_ICON_EXPAND: u32 = 0xF065;
pub const EVERLIVE_OSD_ICON_COMPRESS: u32 = 0xF066;
pub const EVERLIVE_OSD_ICON_ARROW_RIGHT: u32 = 0xF061;
pub const EVERLIVE_OSD_ICON_RECORD: u32 = 0xF111;
pub const EVERLIVE_OSD_ICON_STOP: u32 = 0xF04D;
pub const EVERLIVE_OSD_ICON_DOT: u32 = 0xF111;
pub const EVERLIVE_OSD_ICON_HIDE: u32 = 0xF070;
pub const EVERLIVE_OSD_ICON_CHART: u32 = 0xF080;
pub const EVERLIVE_OSD_ICON_XMARK: u32 = 0xF00D;
pub const EVERLIVE_OSD_ICON_INPUT: u32 = 0xF2F6;
pub const EVERLIVE_OSD_ICON_TABLE_CELLS: u32 = 0xF00A;
pub const EVERLIVE_OSD_ICON_MAXIMIZE: u32 = 0xF31E;
pub const EVERLIVE_OSD_ICON_MINIMIZE: u32 = 0xF78C;

// ---------------------------------------------------------------------------
// Enums (everlive_osd.h)
// ---------------------------------------------------------------------------

/// `enum everlive_osd_action` (discriminants match C exactly).
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OsdAction {
    #[default]
    None = 0,
    Card = 1,
    Input1 = 2,
    Input2 = 3,
    Aspect = 4,
    Scale = 5,
    Pip = 6,
    Volume = 7,
    Mute = 8,
    Fullscreen = 9,
    Record = 10,
    Stats = 11,
    Hide = 12,
    StatsClose = 13,
    Info = 14,
    Count = 15,
}

pub const EVERLIVE_OSD_ACTION_COUNT: usize = OsdAction::Count as i32 as usize;

/// `enum everlive_osd_tone`.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OsdTone {
    #[default]
    Neutral = 0,
    Mint = 1,
    Warn = 2,
    Danger = 3,
}

/// `enum everlive_osd_popup_kind`.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OsdPopupKind {
    #[default]
    None = 0,
    Aspect = 1,
    Cards = 2,
}

// ---------------------------------------------------------------------------
// Structs (everlive_osd.h). Texture fields are opaque `*mut c_void`
// (SDL_Texture*) owned by the deferred rendering slice; the pure functions
// below never touch them.
// ---------------------------------------------------------------------------

/// `SDL_Rect` — layout-identical (`repr(C)`, four `c_int`, 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OsdRect {
    pub x: c_int,
    pub y: c_int,
    pub w: c_int,
    pub h: c_int,
}

/// `struct everlive_osd_card_entry` — fixed-size C char arrays; fields
/// hold NUL-padded bytes exactly like `snprintf` into the C arrays.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OsdCardEntry {
    pub id: [u8; 64],
    pub short_label: [u8; 32],
    pub display_name: [u8; 96],
    pub bus: [u8; 32],
}

impl Default for OsdCardEntry {
    fn default() -> Self {
        OsdCardEntry {
            id: [0; 64],
            short_label: [0; 32],
            display_name: [0; 96],
            bus: [0; 32],
        }
    }
}

impl OsdCardEntry {
    /// Bytes of a C char array up to its first NUL.
    fn c_bytes(field: &[u8]) -> &[u8] {
        let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
        &field[..end]
    }

    /// `snprintf(dst, size, "%s", src)` semantics: copy at most
    /// `size - 1` bytes; the rest of the (zeroed) array stays NUL.
    fn set_field(dst: &mut [u8], src: &[u8]) {
        let n = src.len().min(dst.len() - 1);
        dst[..n].copy_from_slice(&src[..n]);
    }

    /// Raw bytes of `id` up to its NUL (byte-exact C string view).
    pub fn id_bytes(&self) -> &[u8] {
        Self::c_bytes(&self.id)
    }

    pub fn short_label_bytes(&self) -> &[u8] {
        Self::c_bytes(&self.short_label)
    }

    pub fn display_name_bytes(&self) -> &[u8] {
        Self::c_bytes(&self.display_name)
    }

    pub fn bus_bytes(&self) -> &[u8] {
        Self::c_bytes(&self.bus)
    }

    pub fn id_str(&self) -> String {
        String::from_utf8_lossy(Self::c_bytes(&self.id)).into_owned()
    }

    pub fn short_label_str(&self) -> String {
        String::from_utf8_lossy(Self::c_bytes(&self.short_label)).into_owned()
    }

    pub fn display_name_str(&self) -> String {
        String::from_utf8_lossy(Self::c_bytes(&self.display_name)).into_owned()
    }

    pub fn bus_str(&self) -> String {
        String::from_utf8_lossy(Self::c_bytes(&self.bus)).into_owned()
    }
}

/// `struct everlive_osd_hitbox`.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsdHitbox {
    pub rect: OsdRect,
    pub action: OsdAction,
}

/// `struct everlive_osd_stats`. `hits` is a 1-element array exactly like
/// the C struct (the stats card has a single close hitbox).
#[derive(Clone, Copy)]
pub struct OsdStats {
    pub texture: *mut std::ffi::c_void,
    pub width: c_int,
    pub height: c_int,
    pub scale: f32,
    pub viewport_w: c_int,
    pub viewport_h: c_int,
    pub generation: u32,
    pub cache_key: [u8; 768],
    pub hits: [OsdHitbox; 1],
    pub hit_count: c_int,
    pub hover_action: OsdAction,
}

impl Default for OsdStats {
    fn default() -> Self {
        OsdStats {
            texture: std::ptr::null_mut(),
            width: 0,
            height: 0,
            scale: 0.0,
            viewport_w: 0,
            viewport_h: 0,
            generation: 0,
            cache_key: [0; 768],
            hits: [OsdHitbox::default(); 1],
            hit_count: 0,
            hover_action: OsdAction::None,
        }
    }
}

/// `struct everlive_osd_card`.
#[derive(Clone, Copy)]
pub struct OsdCard {
    pub texture: *mut std::ffi::c_void,
    pub width: c_int,
    pub height: c_int,
    pub scale: f32,
    pub viewport_w: c_int,
    pub viewport_h: c_int,
    pub generation: u32,
    pub cache_key: [u8; 768],
    pub tooltip: *mut std::ffi::c_void,
    pub tooltip_width: c_int,
    pub tooltip_height: c_int,
    pub tooltip_action: OsdAction,
    pub tooltip_scale: f32,
    pub tooltip_key: [u8; 96],
    pub details: *mut std::ffi::c_void,
    pub details_width: c_int,
    pub details_height: c_int,
    pub details_scale: f32,
    pub details_text: [u8; 192],
    pub details_key: [u8; 224],
    pub input_index: c_int,
    pub aspect_index: c_int,
    pub scale_integer: bool,
    pub volume_track: OsdRect,
    pub hits: [OsdHitbox; EVERLIVE_OSD_ACTION_COUNT],
    pub hit_count: c_int,
}

impl Default for OsdCard {
    fn default() -> Self {
        OsdCard {
            texture: std::ptr::null_mut(),
            width: 0,
            height: 0,
            scale: 0.0,
            viewport_w: 0,
            viewport_h: 0,
            generation: 0,
            cache_key: [0; 768],
            tooltip: std::ptr::null_mut(),
            tooltip_width: 0,
            tooltip_height: 0,
            tooltip_action: OsdAction::None,
            tooltip_scale: 0.0,
            tooltip_key: [0; 96],
            details: std::ptr::null_mut(),
            details_width: 0,
            details_height: 0,
            details_scale: 0.0,
            details_text: [0; 192],
            details_key: [0; 224],
            input_index: 0,
            aspect_index: 0,
            scale_integer: false,
            volume_track: OsdRect::default(),
            hits: [OsdHitbox::default(); EVERLIVE_OSD_ACTION_COUNT],
            hit_count: 0,
        }
    }
}

/// `struct everlive_osd_popup`.
#[derive(Clone, Copy)]
pub struct OsdPopup {
    pub texture: *mut std::ffi::c_void,
    pub width: c_int,
    pub height: c_int,
    pub kind: OsdPopupKind,
    pub aspect_rows: [OsdRect; 4],
    pub card_rows: [OsdRect; EVERLIVE_OSD_MAX_CARDS],
    pub card_row_count: c_int,
}

impl Default for OsdPopup {
    fn default() -> Self {
        OsdPopup {
            texture: std::ptr::null_mut(),
            width: 0,
            height: 0,
            kind: OsdPopupKind::None,
            aspect_rows: [OsdRect::default(); 4],
            card_rows: [OsdRect::default(); EVERLIVE_OSD_MAX_CARDS],
            card_row_count: 0,
        }
    }
}

/// `struct everlive_osd_snapshot` — consumed by the deferred
/// `everlive_osd_build_card`; string/card pointers mirror the C struct.
#[derive(Clone, Copy)]
pub struct OsdSnapshot {
    pub title: *const std::ffi::c_char,
    pub details: *const std::ffi::c_char,
    pub cards: *const OsdCardEntry,
    pub card_count: c_int,
    pub active_card_index: c_int,
    pub signal_live: bool,
    pub show_input: bool,
    pub input_index: c_int,
    pub aspect_index: c_int,
    pub scale_integer: bool,
    pub pip: bool,
    pub muted: bool,
    pub fullscreen: bool,
    pub recording: bool,
    pub stats_active: bool,
    pub interactive: bool,
    pub hover_action: OsdAction,
    pub volume_pct: c_int,
}

// ---------------------------------------------------------------------------
// Scale helpers (C: clamp_scale / iscale / uscale)
// ---------------------------------------------------------------------------

/// C: `clamp_scale`. `f32::clamp` is identical to the C sequential
/// early-return ifs, including NaN (both comparisons false, value passes
/// through) and -0.0 (both clamp to 0.60).
pub fn clamp_scale(scale: f32) -> f32 {
    scale.clamp(0.60, 2.00)
}

/// C: `iscale` — `(int)lroundf(value)`. `f32::round` rounds half away
/// from zero exactly like `lroundf`; the `as i32` cast saturates where C
/// would be undefined (unreachable for OSD geometry).
pub fn iscale(value: f32) -> c_int {
    value.round() as c_int
}

/// C: `uscale` — hub measurements are authored in interface pixels; the
/// OSD applies the shared overlay factor once. The multiply is f32
/// like C's `base * unit`.
pub fn uscale(base: f32, unit: f32) -> c_int {
    iscale(base * unit)
}

// ---------------------------------------------------------------------------
// Action labels (C: snapshot_hover / action_label / action_shortcut /
// action_detail)
// ---------------------------------------------------------------------------

/// C: `snapshot_hover`.
pub fn snapshot_hover(snap: Option<&OsdSnapshot>, action: OsdAction) -> bool {
    snap.is_some_and(|s| s.hover_action == action)
}

/// C: `action_label` — None where C returns NULL.
pub fn action_label(action: OsdAction) -> Option<&'static str> {
    match action {
        OsdAction::Card => Some("Switch Card"),
        OsdAction::Input1 => Some("HDMI 1"),
        OsdAction::Input2 => Some("HDMI 2"),
        OsdAction::Aspect => Some("Aspect"),
        OsdAction::Scale => Some("Scale"),
        OsdAction::Pip => Some("Picture-in-Picture"),
        OsdAction::Volume => Some("Volume"),
        OsdAction::Mute => Some("Mute"),
        OsdAction::Fullscreen => Some("Fullscreen"),
        OsdAction::Record => Some("Record"),
        OsdAction::Stats => Some("Performance Stats"),
        OsdAction::Hide => Some("Hide overlay"),
        OsdAction::StatsClose => Some("Close Stats"),
        _ => None,
    }
}

/// C: `action_shortcut` — None where C returns NULL.
pub fn action_shortcut(action: OsdAction) -> Option<&'static str> {
    match action {
        OsdAction::Input1 => Some("1"),
        OsdAction::Input2 => Some("2"),
        OsdAction::Aspect => Some("A"),
        OsdAction::Scale => Some("L"),
        OsdAction::Pip => Some("P"),
        OsdAction::Volume => Some("Up / Down"),
        OsdAction::Mute => Some("M"),
        OsdAction::Fullscreen => Some("F"),
        OsdAction::Record => Some("Ctrl+R"),
        OsdAction::Stats => Some("Tab / I"),
        OsdAction::Hide => Some("Alt+Z"),
        OsdAction::StatsClose => Some("Tab / I"),
        _ => None,
    }
}

/// C: `action_detail` — None where C returns NULL.
pub fn action_detail(card: &OsdCard, action: OsdAction) -> Option<&'static str> {
    const ASPECTS: [&str; 4] = ["Auto", "16:9", "4:3", "Stretch"];

    match action {
        OsdAction::Input1 => {
            if card.input_index == 0 {
                Some("Active")
            } else {
                None
            }
        }
        OsdAction::Input2 => {
            if card.input_index == 1 {
                Some("Active")
            } else {
                None
            }
        }
        OsdAction::Aspect => {
            let mut aspect = card.aspect_index;
            // C: if (aspect < 0 || aspect > 3) aspect = 0;
            if !(0..=3).contains(&aspect) {
                aspect = 0;
            }
            Some(ASPECTS[aspect as usize])
        }
        OsdAction::Scale => Some(if card.scale_integer {
            "Integer"
        } else {
            "Bilinear"
        }),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Card-list parsing (C: everlive_osd_parse_cards)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_parse_cards`. Parses `id|short|display|bus;`-separated
/// card specs into `out`, returning the number of entries written
/// (C returns int; `max_cards` is `out.len()`).
///
/// Exact C semantics preserved:
/// - the spec is copied through a 1024-byte `snprintf` buffer first
///   (truncated at 1023 bytes, stopped at the first NUL);
/// - `strtok_r` splitting on ';' collapses consecutive delimiters and
///   ignores leading/trailing ones;
/// - only the first three '|' per token split fields; `bus` keeps any
///   further '|' bytes;
/// - tokens with an empty id are skipped without consuming an output
///   slot;
/// - `short_label` falls back to the id, `display_name` falls back to
///   the already-truncated `short_label` written into the output entry;
/// - every field is `snprintf`-truncated to its array size - 1.
pub fn parse_cards(spec: &str, out: &mut [OsdCardEntry]) -> usize {
    if spec.is_empty() || out.is_empty() {
        return 0;
    }

    // C: snprintf(buf, 1024, "%s", spec) — stop at the first NUL, then
    // truncate to 1023 bytes.
    let bytes = spec.as_bytes();
    let nul = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let mut buf = bytes[..nul].to_vec();
    buf.truncate(1023);

    let max_cards = out.len();
    let mut count = 0usize;

    // strtok_r(buf, ";", ...): split on ';', skipping empty tokens.
    for token in buf.split(|&b| b == b';').filter(|t| !t.is_empty()) {
        if count >= max_cards {
            break;
        }

        let p1 = token.iter().position(|&b| b == b'|');
        let p2 = p1.and_then(|i| {
            token[i + 1..]
                .iter()
                .position(|&b| b == b'|')
                .map(|j| i + 1 + j)
        });
        let p3 = p2.and_then(|i| {
            token[i + 1..]
                .iter()
                .position(|&b| b == b'|')
                .map(|j| i + 1 + j)
        });

        let id = &token[..p1.unwrap_or(token.len())];
        let short_label: &[u8] = match p1 {
            Some(i) => &token[i + 1..p2.unwrap_or(token.len())],
            None => b"",
        };
        let display_name: &[u8] = match p2 {
            Some(i) => &token[i + 1..p3.unwrap_or(token.len())],
            None => b"",
        };
        let bus: &[u8] = match p3 {
            Some(i) => &token[i + 1..],
            None => b"",
        };

        if id.is_empty() {
            continue;
        }

        let entry = &mut out[count];
        *entry = OsdCardEntry::default();
        OsdCardEntry::set_field(&mut entry.id, id);
        let sl_src = if short_label.is_empty() {
            id
        } else {
            short_label
        };
        OsdCardEntry::set_field(&mut entry.short_label, sl_src);
        // C falls back to out[count].short_label — the truncated copy
        // just written, read back up to its NUL.
        let dn_src: &[u8] = if display_name.is_empty() {
            OsdCardEntry::c_bytes(&entry.short_label)
        } else {
            display_name
        };
        OsdCardEntry::set_field(&mut entry.display_name, dn_src);
        OsdCardEntry::set_field(&mut entry.bus, bus);
        count += 1;
    }

    count
}

// ---------------------------------------------------------------------------
// Stats text formatting (C: everlive_osd_format_stats_header/row1/row2)
// ---------------------------------------------------------------------------

/// Middle dot U+00B7 (C "\xC2\xB7"), multiplication sign U+00D7
/// (C "\xC3\x97"), right arrow U+2192 (C "\xE2\x86\x92").
const MIDDOT: &str = "\u{B7}";
const TIMES: &str = "\u{D7}";
const ARROW: &str = "\u{2192}";

/// `Option<&str>` with C's `s && *s` truthiness: None and Some("") are
/// both "absent".
fn present(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

/// C: `everlive_osd_format_stats_header`.
pub fn format_stats_header(card_name: Option<&str>, input_index: c_int) -> String {
    let name = present(card_name).unwrap_or("EverLive");

    if input_index >= 0 {
        format!("{} {} HDMI {}", name, MIDDOT, input_index + 1)
    } else {
        name.to_string()
    }
}

/// C: `everlive_osd_format_stats_row1`.
#[allow(clippy::too_many_arguments)]
pub fn format_stats_row1(
    signal_live: bool,
    in_w: u32,
    in_h: u32,
    out_w: u32,
    out_h: u32,
    fps: f64,
    suffix: Option<&str>,
) -> String {
    if !signal_live || in_w == 0 || in_h == 0 {
        return match present(suffix) {
            Some(s) => format!("No Signal {} {}", MIDDOT, s),
            None => "No Signal".to_string(),
        };
    }

    let mut fps_str = String::new();
    if fps > 0.05 {
        let rounded = (fps + 0.5).floor();
        if (fps - rounded).abs() < 0.05 {
            // C: snprintf(" @ %.0f FPS", rounded)
            fps_str = format!(" @ {:.0} FPS", rounded);
        } else {
            // C: snprintf(" @ %.2f FPS", fps)
            fps_str = format!(" @ {:.2} FPS", fps);
        }
    }

    // C: "%u×%u → %u×%u%s" (scaled) or "%u×%u%s" (1:1).
    let core = if out_w > 0 && out_h > 0 && (out_w != in_w || out_h != in_h) {
        format!(
            "{}{}{} {} {}{}{}",
            in_w, TIMES, in_h, ARROW, out_w, TIMES, out_h
        ) + &fps_str
    } else {
        format!("{}{}{}", in_w, TIMES, in_h) + &fps_str
    };

    match present(suffix) {
        Some(s) => format!("{} {} {}", core, MIDDOT, s),
        None => core,
    }
}

/// C: `row2_append` — appends `part` with a " · " separator when the
/// buffer is non-empty (C also truncates at the buffer size; the String
/// form never truncates, see the module docs).
fn row2_append(buf: &mut String, part: &str) {
    if part.is_empty() {
        return;
    }
    if !buf.is_empty() {
        buf.push_str(" \u{B7} ");
    }
    buf.push_str(part);
}

/// C: `everlive_osd_format_stats_row2`.
#[allow(clippy::too_many_arguments)]
pub fn format_stats_row2(
    signal_live: bool,
    pixfmt: Option<&str>,
    aspect: Option<&str>,
    scale_integer: bool,
    audio_ch: u32,
    muted: bool,
    volume_pct: c_int,
    extra: Option<&str>,
) -> String {
    let mut buf = String::new();

    if signal_live {
        if let Some(p) = present(pixfmt) {
            row2_append(&mut buf, p);
        }
    }
    if let Some(a) = present(aspect) {
        row2_append(&mut buf, a);
    }
    row2_append(&mut buf, if scale_integer { "Integer" } else { "Bilinear" });
    if audio_ch > 0 {
        row2_append(&mut buf, &format!("{} ch", audio_ch));
    }
    let vol_str = if muted || volume_pct <= 0 {
        "Muted".to_string()
    } else {
        let pct = if volume_pct > EVERLIVE_OSD_VOLUME_MAX {
            EVERLIVE_OSD_VOLUME_MAX
        } else {
            volume_pct
        };
        format!("Vol {}%", pct)
    };
    row2_append(&mut buf, &vol_str);
    if let Some(e) = present(extra) {
        row2_append(&mut buf, e);
    }

    buf
}

/// C: `stats_hash_text` (FNV-1a over the bytes plus a trailing '\n';
/// used by the deferred build_stats cache key). Takes raw bytes like
/// the C `const char *`; the walk stops at the first NUL.
pub fn stats_hash_text(mut hash: u32, text: &[u8]) -> u32 {
    for &b in text.iter().take_while(|&&b| b != 0) {
        hash = (hash ^ b as u32).wrapping_mul(16777619);
    }
    (hash ^ b'\n' as u32).wrapping_mul(16777619)
}

// ---------------------------------------------------------------------------
// Layout placement (C: everlive_osd_stats_max_width / place_card /
// place_popup / place_stats / stats_hit)
// ---------------------------------------------------------------------------

/// C: `everlive_osd_stats_max_width` — max width leaving room for the
/// centered card + right margin + gap.
pub fn stats_max_width(viewport_w: c_int, card_width: c_int, scale: f32) -> c_int {
    let s = clamp_scale(scale);
    let u = EVERLIVE_OSD_HUB_SCALE * s;
    let mut margin = uscale(34.0, u);
    let mut gap = uscale(EVERLIVE_OSD_GAP, u);

    if viewport_w <= 0 {
        return 0;
    }
    if margin < 10 {
        margin = 10;
    }
    if gap < 6 {
        gap = 6;
    }
    // C int division truncates toward zero; Rust i32 division matches.
    let mut width = if card_width > 0 {
        (viewport_w - card_width) / 2 - margin - gap
    } else {
        viewport_w / 3
    };
    if width < 160 {
        width = 160;
    }
    if width > viewport_w / 2 {
        width = viewport_w / 2;
    }
    width
}

/// C: `everlive_osd_place_card` — Quick Nav Bar centered, top or bottom.
pub fn place_card(
    dst: &mut OsdRect,
    card: &OsdCard,
    bottom: bool,
    scale: f32,
    win_w: c_int,
    win_h: c_int,
) {
    if card.width <= 0 || card.height <= 0 {
        return;
    }
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let mut margin = uscale(34.0, EVERLIVE_OSD_HUB_SCALE * clamp_scale(scale));
    if margin < 10 {
        margin = 10;
    }

    dst.w = card.width;
    dst.h = card.height;
    dst.x = (win_w - dst.w) / 2;
    dst.y = if bottom {
        win_h - margin - dst.h
    } else {
        margin
    };
    if dst.x + dst.w > win_w - 8 {
        dst.x = win_w - dst.w - 8;
    }
    if dst.x < 8 {
        dst.x = 8;
    }
    if dst.y < 8 {
        dst.y = 8;
    }
    if dst.y + dst.h > win_h - 8 {
        dst.y = win_h - dst.h - 8;
    }
    if dst.y < 8 {
        dst.y = 8;
    }
}

/// C: `everlive_osd_place_popup` — combo dropdown floating 6 px outside
/// the Quick Nav Bar, flipping side when it would leave the window.
#[allow(clippy::too_many_arguments)]
pub fn place_popup(
    dst: &mut OsdRect,
    popup: &OsdPopup,
    card_dest: &OsdRect,
    anchor_local: &OsdRect,
    above: bool,
    scale: f32,
    win_w: c_int,
    win_h: c_int,
) {
    let margin: c_int = 10;

    if popup.width <= 0 || popup.height <= 0 {
        return;
    }
    if win_w <= 0 || win_h <= 0 {
        return;
    }

    let mut gap = uscale(6.0, EVERLIVE_OSD_HUB_SCALE * clamp_scale(scale));
    if gap < 4 {
        gap = 4;
    }

    dst.w = popup.width;
    dst.h = popup.height;
    dst.x = card_dest.x + anchor_local.x;
    if above {
        dst.y = card_dest.y - dst.h - gap;
        if dst.y < margin {
            dst.y = card_dest.y + card_dest.h + gap;
        }
    } else {
        dst.y = card_dest.y + card_dest.h + gap;
        if dst.y + dst.h > win_h - margin {
            dst.y = card_dest.y - dst.h - gap;
        }
    }
    if dst.x + dst.w > win_w - margin {
        dst.x = win_w - dst.w - margin;
    }
    if dst.x < margin {
        dst.x = margin;
    }
    if dst.y + dst.h > win_h - margin {
        dst.y = win_h - dst.h - margin;
    }
    if dst.y < margin {
        dst.y = margin;
    }
}

/// C: `everlive_osd_place_stats` — Stats Card top/bottom-right, stacking
/// above/below the Quick Nav Bar on narrow viewports.
///
/// Note: unlike place_card/place_popup/stats_max_width, C applies
/// `scale` here WITHOUT clamp_scale — preserved exactly.
#[allow(clippy::too_many_arguments)]
pub fn place_stats(
    dst: &mut OsdRect,
    stats: &OsdStats,
    bottom: bool,
    card_dest: Option<&OsdRect>,
    card_visible: bool,
    scale: f32,
    win_w: c_int,
    win_h: c_int,
) {
    if stats.width <= 0 || stats.height <= 0 {
        return;
    }
    if win_w <= 0 || win_h <= 0 {
        return;
    }
    let mut margin = uscale(34.0, EVERLIVE_OSD_HUB_SCALE * scale);
    if margin < 10 {
        margin = 10;
    }
    let mut gap = uscale(EVERLIVE_OSD_GAP, EVERLIVE_OSD_HUB_SCALE * scale);
    if gap < 6 {
        gap = 6;
    }

    dst.w = stats.width;
    dst.h = stats.height;
    dst.x = win_w - margin - dst.w;
    dst.y = if bottom {
        win_h - margin - dst.h
    } else {
        margin
    };
    if card_visible {
        if let Some(cd) = card_dest {
            let min_x = cd.x + cd.w + gap;

            if min_x + dst.w > win_w - 8 {
                dst.x = win_w - margin - dst.w;
                dst.y = if bottom {
                    cd.y - dst.h - gap
                } else {
                    cd.y + cd.h + gap
                };
            } else if dst.x < min_x {
                dst.x = min_x;
            }
        }
    }
    if dst.x + dst.w > win_w - 8 {
        dst.x = win_w - dst.w - 8;
    }
    if dst.x < 8 {
        dst.x = 8;
    }
    if dst.y < 8 {
        dst.y = 8;
    }
    if dst.y + dst.h > win_h - 8 {
        dst.y = win_h - dst.h - 8;
    }
    if dst.y < 8 {
        dst.y = 8;
    }
}

/// C: `everlive_osd_stats_hit` — first hitbox containing the local
/// point, else None (C returns NULL).
///
/// Deviation: C trusts `hit_count <= array size` and would read out of
/// bounds otherwise; Rust clamps the iteration to the array length.
pub fn stats_hit(stats: &OsdStats, local_x: c_int, local_y: c_int) -> Option<&OsdHitbox> {
    let n = (stats.hit_count.max(0) as usize).min(stats.hits.len());
    for hit in stats.hits[..n].iter() {
        let r = &hit.rect;
        // wrapping_add: C int arithmetic can overflow (UB there); stay
        // panic-free in debug builds with identical wrap semantics.
        if local_x >= r.x
            && local_x < r.x.wrapping_add(r.w)
            && local_y >= r.y
            && local_y < r.y.wrapping_add(r.h)
        {
            return Some(hit);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tests — ports of tests/test_osd_layout.c (and test_osd_utf8.c lives in
// crate::utf8's test module)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn card(w: c_int, h: c_int) -> OsdCard {
        OsdCard {
            width: w,
            height: h,
            ..Default::default()
        }
    }

    fn stats(w: c_int, h: c_int) -> OsdStats {
        OsdStats {
            width: w,
            height: h,
            ..Default::default()
        }
    }

    #[test]
    fn top_and_bottom_placement() {
        let card = card(620, 48);
        let stats = stats(340, 84);
        let mut card_dest = OsdRect::default();
        let mut stats_dest = OsdRect::default();
        let (win_w, win_h) = (1920, 1080);

        // Top position: Quick Nav Bar centered, Stats Card Top-Right.
        place_card(&mut card_dest, &card, false, 1.0, win_w, win_h);
        place_stats(
            &mut stats_dest,
            &stats,
            false,
            Some(&card_dest),
            true,
            1.0,
            win_w,
            win_h,
        );
        assert_eq!(card_dest.x, (win_w - card.width) / 2);
        assert_eq!(card_dest.y, 34);
        assert_eq!(stats_dest.x, win_w - 34 - stats.width);
        assert_eq!(stats_dest.y, 34);
        assert!(card_dest.x + card_dest.w < stats_dest.x);

        // Bottom position: Quick Nav Bar centered, Stats Card Bottom-Right.
        place_card(&mut card_dest, &card, true, 1.0, win_w, win_h);
        place_stats(
            &mut stats_dest,
            &stats,
            true,
            Some(&card_dest),
            true,
            1.0,
            win_w,
            win_h,
        );
        assert_eq!(card_dest.x, (win_w - card.width) / 2);
        assert_eq!(card_dest.y, win_h - 34 - card.height);
        assert_eq!(stats_dest.x, win_w - 34 - stats.width);
        assert_eq!(stats_dest.y, win_h - 34 - stats.height);
        assert!(card_dest.x + card_dest.w < stats_dest.x);

        // Max width leaves room for centered card + right margin + gap.
        let max_w = stats_max_width(win_w, card.width, 1.0);
        assert!(max_w >= 160 && max_w <= win_w / 2);
    }

    #[test]
    fn narrow_viewport_stats_stacking() {
        let card = card(620, 66);
        let stats = stats(340, 86);
        let mut card_dest = OsdRect::default();
        let mut stats_dest = OsdRect::default();

        // Narrow 900x1080: centered card + gap + stats > 900 - 8 -> stacks.
        place_card(&mut card_dest, &card, false, 1.0, 900, 1080);
        place_stats(
            &mut stats_dest,
            &stats,
            false,
            Some(&card_dest),
            true,
            1.0,
            900,
            1080,
        );
        assert_eq!(stats_dest.x, 900 - 34 - stats.width);
        assert_eq!(stats_dest.y, card_dest.y + card_dest.h + 10);

        place_card(&mut card_dest, &card, true, 1.0, 900, 1080);
        place_stats(
            &mut stats_dest,
            &stats,
            true,
            Some(&card_dest),
            true,
            1.0,
            900,
            1080,
        );
        assert_eq!(stats_dest.x, 900 - 34 - stats.width);
        assert_eq!(stats_dest.y + stats_dest.h, card_dest.y - 10);

        // Portrait 720x1280: stays inside [8, win - 8].
        place_card(&mut card_dest, &card, false, 1.0, 720, 1280);
        place_stats(
            &mut stats_dest,
            &stats,
            false,
            Some(&card_dest),
            true,
            1.0,
            720,
            1280,
        );
        assert!(stats_dest.x >= 8 && stats_dest.x + stats_dest.w <= 720 - 8);
        assert_eq!(stats_dest.y, card_dest.y + card_dest.h + 10);
    }

    #[test]
    fn popup_direction() {
        let popup = OsdPopup {
            width: 240,
            height: 128,
            kind: OsdPopupKind::Cards,
            ..Default::default()
        };
        let card_top = OsdRect {
            x: (1920 - 620) / 2,
            y: 34,
            w: 620,
            h: 48,
        };
        let card_bot = OsdRect {
            x: (1920 - 620) / 2,
            y: 1080 - 34 - 48,
            w: 620,
            h: 48,
        };
        let anchor = OsdRect {
            x: 12,
            y: 8,
            w: 120,
            h: 32,
        };
        let mut dst = OsdRect::default();

        // osd_position == top -> floating 6px below Quick Navigation Bar.
        place_popup(&mut dst, &popup, &card_top, &anchor, false, 1.0, 1920, 1080);
        assert_eq!(dst.x, card_top.x + anchor.x);
        assert_eq!(dst.y, card_top.y + card_top.h + 6);

        // osd_position == bottom -> floating 6px above Quick Navigation Bar.
        place_popup(&mut dst, &popup, &card_bot, &anchor, true, 1.0, 1920, 1080);
        assert_eq!(dst.x, card_bot.x + anchor.x);
        assert_eq!(dst.y + dst.h, card_bot.y - 6);

        // Aspect popup floats identically with 6px gap outside the bar.
        let popup_aspect = OsdPopup {
            kind: OsdPopupKind::Aspect,
            ..popup
        };
        place_popup(
            &mut dst,
            &popup_aspect,
            &card_top,
            &anchor,
            false,
            1.0,
            1920,
            1080,
        );
        assert_eq!(dst.x, card_top.x + anchor.x);
        assert_eq!(dst.y, card_top.y + card_top.h + 6);

        place_popup(
            &mut dst,
            &popup_aspect,
            &card_bot,
            &anchor,
            true,
            1.0,
            1920,
            1080,
        );
        assert_eq!(dst.x, card_bot.x + anchor.x);
        assert_eq!(dst.y + dst.h, card_bot.y - 6);
    }

    #[test]
    fn parse_cards_spec() {
        let mut entries = [OsdCardEntry::default(); EVERLIVE_OSD_MAX_CARDS];

        let n = parse_cards(
            "0000:03:00.0|GC570D|Live Gamer DUO \u{B7} 03:00.0|0000:03:00.0;\
             |SKIP|Bad|00:00.0;\
             0000:85:00.0|GC573|Live Gamer 4K \u{B7} 85:00.0|0000:85:00.0",
            &mut entries,
        );
        assert_eq!(n, 2);
        assert_eq!(entries[0].id_str(), "0000:03:00.0");
        assert_eq!(entries[0].short_label_str(), "GC570D");
        assert_eq!(entries[0].bus_str(), "0000:03:00.0");
        assert_eq!(entries[1].id_str(), "0000:85:00.0");
        assert_eq!(entries[1].short_label_str(), "GC573");

        // Single-card spec parses cleanly.
        let n = parse_cards(
            "0000:03:00.0|GC570D|Live Gamer DUO \u{B7} 03:00.0|0000:03:00.0",
            &mut entries,
        );
        assert_eq!(n, 1);
        assert_eq!(entries[0].id_str(), "0000:03:00.0");
        assert_eq!(
            entries[0].display_name_str(),
            "Live Gamer DUO \u{B7} 03:00.0"
        );

        assert_eq!(parse_cards("", &mut entries), 0);
        // C's NULL-spec case is unrepresentable with &str.
    }

    #[test]
    fn stats_formatting() {
        // Header: dual-input vs single-input.
        assert_eq!(
            format_stats_header(Some("GC570D"), 0),
            "GC570D \u{B7} HDMI 1"
        );
        assert_eq!(
            format_stats_header(Some("GC570D"), 1),
            "GC570D \u{B7} HDMI 2"
        );
        assert_eq!(format_stats_header(Some("GC573"), -1), "GC573");

        // Row 1: No Signal never repeats resolution.
        assert_eq!(
            format_stats_row1(false, 1920, 1080, 1920, 1080, 60.0, None),
            "No Signal"
        );

        // Row 1: 1:1 omits arrow.
        let row = format_stats_row1(true, 1920, 1080, 1920, 1080, 60.0, None);
        assert_eq!(row, "1920\u{D7}1080 @ 60 FPS");
        assert!(!row.contains('\u{2192}'));

        // Row 1: scaled shows SRCxH -> DSTxH.
        assert_eq!(
            format_stats_row1(true, 3840, 2160, 1920, 1080, 59.94, None),
            "3840\u{D7}2160 \u{2192} 1920\u{D7}1080 @ 59.94 FPS"
        );

        // Row 2: No Signal omits pixel format, Muted shows Muted
        // (never Vol Muted/100%).
        let row = format_stats_row2(false, Some("YUYV"), Some("Auto"), false, 2, true, 100, None);
        assert!(!row.contains("YUYV"));
        assert!(row.contains("Bilinear"));
        assert!(row.contains("Muted"));
        assert!(!row.contains("Vol Muted"));

        // Row 2: Live includes YUYV, Integer, Vol 80%.
        let row = format_stats_row2(true, Some("YUYV"), Some("16:9"), true, 2, false, 80, None);
        assert!(row.contains("YUYV"));
        assert!(row.contains("Integer"));
        assert!(row.contains("Vol 80%"));

        // OSD volume must be capped at 100% (C static_assert).
        assert_eq!(EVERLIVE_OSD_VOLUME_MAX, 100);
        let row = format_stats_row2(true, Some("YUYV"), Some("Auto"), false, 2, false, 150, None);
        assert!(row.contains("Vol 100%"));
    }

    #[test]
    fn action_labels_and_details() {
        assert_eq!(action_label(OsdAction::Card), Some("Switch Card"));
        assert_eq!(action_label(OsdAction::Stats), Some("Performance Stats"));
        assert_eq!(action_label(OsdAction::None), None);
        assert_eq!(action_label(OsdAction::Info), None);

        assert_eq!(action_shortcut(OsdAction::Input1), Some("1"));
        assert_eq!(action_shortcut(OsdAction::Record), Some("Ctrl+R"));
        assert_eq!(action_shortcut(OsdAction::Card), None);

        let mut c = card(620, 48);
        c.input_index = 0;
        c.aspect_index = 1;
        c.scale_integer = true;
        assert_eq!(action_detail(&c, OsdAction::Input1), Some("Active"));
        assert_eq!(action_detail(&c, OsdAction::Input2), None);
        assert_eq!(action_detail(&c, OsdAction::Aspect), Some("16:9"));
        assert_eq!(action_detail(&c, OsdAction::Scale), Some("Integer"));
        c.aspect_index = 99; // out of range -> Auto
        assert_eq!(action_detail(&c, OsdAction::Aspect), Some("Auto"));
        c.aspect_index = -1;
        assert_eq!(action_detail(&c, OsdAction::Aspect), Some("Auto"));
        assert_eq!(action_detail(&c, OsdAction::Mute), None);
    }

    #[test]
    fn stats_hit_test() {
        let mut s = stats(340, 84);
        s.hits[0] = OsdHitbox {
            rect: OsdRect {
                x: 10,
                y: 10,
                w: 30,
                h: 20,
            },
            action: OsdAction::StatsClose,
        };
        s.hit_count = 1;
        assert!(stats_hit(&s, 10, 10).is_some());
        assert!(stats_hit(&s, 39, 29).is_some());
        assert!(stats_hit(&s, 40, 10).is_none()); // x == x+w is outside
        assert!(stats_hit(&s, 9, 10).is_none());
        assert!(stats_hit(&s, 10, 30).is_none()); // y == y+h is outside
        s.hit_count = 0;
        assert!(stats_hit(&s, 10, 10).is_none());
        // C would read OOB for hit_count > array size; Rust clamps.
        s.hit_count = 5;
        assert!(stats_hit(&s, 10, 10).is_some());
    }

    #[test]
    fn clamp_and_scale_helpers() {
        assert_eq!(clamp_scale(0.5), 0.60);
        assert_eq!(clamp_scale(1.0), 1.0);
        assert_eq!(clamp_scale(3.0), 2.00);
        assert!(clamp_scale(f32::NAN).is_nan());
        assert_eq!(iscale(34.0 * 1.0), 34);
        assert_eq!(iscale(0.5), 1); // lroundf rounds half away from zero
        assert_eq!(iscale(-0.5), -1);
        assert_eq!(uscale(34.0, 1.0), 34);
        assert_eq!(uscale(EVERLIVE_OSD_GAP, 1.0), 10);
    }

    #[test]
    fn stats_hash_text_fnv() {
        // FNV-1a with the C trailing-'\n' mix; 2166136261 is the FNV
        // offset basis used by build_stats.
        let h = stats_hash_text(2166136261, b"abc");
        let mut expect = 2166136261u32;
        for &b in b"abc\n" {
            expect = (expect ^ b as u32).wrapping_mul(16777619);
        }
        assert_eq!(h, expect);
        // Embedded NUL stops the hash like the C string walk.
        assert_eq!(
            stats_hash_text(2166136261, b"a\0b"),
            stats_hash_text(2166136261, b"a")
        );
    }
}
