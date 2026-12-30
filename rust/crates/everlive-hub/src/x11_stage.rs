// SPDX-License-Identifier: GPL-2.0-only
//! X11 stage window for embedded streaming.
//!
//! The streamer's `--parent-winid <XID>` mode reparents its SDL window
//! into the given parent and sizes itself to the parent's full geometry
//! (everlive-gc573 streamer/sdl.rs `embed_window_attach` /
//! `embed_window_sync_size`). The Python Hub therefore passes the XID of
//! a dedicated native stage widget, not its top-level window. egui renders
//! everything into one window, so the Rust Hub creates a real X11 child
//! window of the Hub window, keeps it geometry-synced to the egui stage
//! rect, and passes that child XID to the streamer.
//!
//! All X11 access is isolated here with thin FFI bindings; every unsafe
//! block carries a SAFETY comment. The module degrades gracefully: if
//! XOpenDisplay fails (non-X11 session) embedding simply stays unavailable.

#[allow(non_camel_case_types)]
type c_char = libc::c_char;
#[allow(non_camel_case_types)]
type c_int = libc::c_int;
#[allow(non_camel_case_types)]
type c_short = libc::c_short;
#[allow(non_camel_case_types)]
type c_uint = libc::c_uint;
#[allow(non_camel_case_types)]
type c_ulong = libc::c_ulong;
#[allow(non_camel_case_types)]
type c_ushort = libc::c_ushort;

/// Opaque X11 Display connection.
enum Display {}

/// `<X11/Xlib.h>` `XRectangle` used by `XShapeCombineRectangles`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XRectangle {
    pub x: c_short,
    pub y: c_short,
    pub width: c_ushort,
    pub height: c_ushort,
}

const SHAPE_SET: c_int = 0;
const SHAPE_SUBTRACT: c_int = 3;
const SHAPE_BOUNDING: c_int = 0;
const SHAPE_INPUT: c_int = 2;
const UNSORTED: c_int = 0;
const YX_BANDED: c_int = 3;

#[link(name = "X11")]
extern "C" {
    fn XOpenDisplay(name: *const c_char) -> *mut Display;
    fn XCloseDisplay(dpy: *mut Display) -> c_int;
    fn XCreateSimpleWindow(
        dpy: *mut Display,
        parent: c_ulong,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        border_width: c_uint,
        border: c_ulong,
        background: c_ulong,
    ) -> c_ulong;
    fn XMoveResizeWindow(
        dpy: *mut Display,
        w: c_ulong,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
    ) -> c_int;
    fn XMapWindow(dpy: *mut Display, w: c_ulong) -> c_int;
    fn XUnmapWindow(dpy: *mut Display, w: c_ulong) -> c_int;
    fn XDestroyWindow(dpy: *mut Display, w: c_ulong) -> c_int;
    fn XFlush(dpy: *mut Display) -> c_int;
}

#[link(name = "Xext")]
extern "C" {
    fn XShapeQueryExtension(
        dpy: *mut Display,
        event_base_return: *mut c_int,
        error_base_return: *mut c_int,
    ) -> c_int;
    fn XShapeCombineRectangles(
        dpy: *mut Display,
        dest: c_ulong,
        dest_kind: c_int,
        x_off: c_int,
        y_off: c_int,
        rectangles: *const XRectangle,
        n_rects: c_int,
        op: c_int,
        ordering: c_int,
    );
    fn XShapeCombineMask(
        dpy: *mut Display,
        dest: c_ulong,
        dest_kind: c_int,
        x_off: c_int,
        y_off: c_int,
        src: c_ulong,
        op: c_int,
    );
}

#[derive(Clone, PartialEq, Eq)]
struct AppliedShape {
    w: u32,
    h: u32,
    corner_radius_px: u32,
    cutouts: Vec<(i32, i32, u32, u32, u32)>,
    passthrough_input: bool,
}

/// A live X11 connection plus the stage child window created on it.
pub struct StageWindow {
    dpy: *mut Display,
    xid: c_ulong,
    has_xshape: bool,
    last_shape: Option<AppliedShape>,
}

impl StageWindow {
    /// Open the X11 display named by $DISPLAY. Returns None when no X
    /// server is reachable (Wayland-native session, SSH without X, ...).
    pub fn open() -> Option<Self> {
        // SAFETY: XOpenDisplay takes a nullable name pointer; null asks
        // for the $DISPLAY default. The returned pointer is checked for
        // null before any use and closed exactly once in Drop.
        let dpy = unsafe { XOpenDisplay(std::ptr::null()) };
        if dpy.is_null() {
            return None;
        }
        let mut ev_base: c_int = 0;
        let mut err_base: c_int = 0;
        // SAFETY: `dpy` is non-null and live; out-pointers are valid stack ints.
        let has_xshape = unsafe { XShapeQueryExtension(dpy, &mut ev_base, &mut err_base) != 0 };
        Some(StageWindow {
            dpy,
            xid: 0,
            has_xshape,
            last_shape: None,
        })
    }

    /// Create (or recreate) the stage child window of `parent_xid` at the
    /// given pixel geometry. The window starts unmapped; call `map()`.
    pub fn create_child(&mut self, parent_xid: u64, x: i32, y: i32, w: u32, h: u32) -> Option<u64> {
        if self.xid != 0 {
            self.destroy();
        }
        // Clamp to at least 1x1: X rejects zero-sized windows.
        let w = w.max(1);
        let h = h.max(1);
        // SAFETY: `dpy` is a live connection opened in `open()`; the
        // parent XID comes from the Hub's own window handle; pixel value
        // 0 is black on the default TrueColor visual.
        let xid =
            unsafe { XCreateSimpleWindow(self.dpy, parent_xid as c_ulong, x, y, w, h, 0, 0, 0) };
        if xid == 0 {
            return None;
        }
        self.xid = xid;
        self.last_shape = None;
        // SAFETY: `dpy` live; flush so the server sees the new window
        // before the streamer queries its attributes at attach time.
        unsafe {
            XFlush(self.dpy);
        }
        Some(xid as u64)
    }

    /// Sync the stage window to a new pixel geometry (called every frame
    /// while embedded so the video follows the egui stage rect).
    pub fn move_resize(&self, x: i32, y: i32, w: u32, h: u32) {
        if self.xid == 0 {
            return;
        }
        // SAFETY: `dpy` live; `xid` created by create_child and destroyed
        // only in destroy()/Drop on this same connection.
        unsafe {
            XMoveResizeWindow(self.dpy, self.xid, x, y, w.max(1), h.max(1));
            XFlush(self.dpy);
        }
    }

    /// Clip the stage X11 window to a rounded rectangle matching the Hub's
    /// stage container radius, subtract any overlapping popup/modal regions
    /// so egui overlays always appear on top of live video, and optionally
    /// pass pointer input through to the Hub while a popup/modal is open.
    pub fn sync_shape(
        &mut self,
        w: u32,
        h: u32,
        corner_radius_px: u32,
        cutouts: Vec<(i32, i32, u32, u32, u32)>,
        passthrough_input: bool,
    ) {
        if !self.has_xshape || self.xid == 0 {
            return;
        }
        let next = AppliedShape {
            w: w.max(1),
            h: h.max(1),
            corner_radius_px,
            cutouts,
            passthrough_input,
        };
        if self.last_shape.as_ref() == Some(&next) {
            return;
        }
        let base = rounded_rect_bands(0, 0, next.w, next.h, next.corner_radius_px);
        // SAFETY: `dpy` and `xid` are live; `base` slice pointer and length match.
        unsafe {
            XShapeCombineRectangles(
                self.dpy,
                self.xid,
                SHAPE_BOUNDING,
                0,
                0,
                base.as_ptr(),
                base.len() as c_int,
                SHAPE_SET,
                YX_BANDED,
            );
        }
        for &(cx, cy, cw, ch, cr) in &next.cutouts {
            let cut = rounded_rect_bands(cx, cy, cw, ch, cr);
            if !cut.is_empty() {
                // SAFETY: `dpy` and `xid` are live; `cut` slice pointer and length match.
                unsafe {
                    XShapeCombineRectangles(
                        self.dpy,
                        self.xid,
                        SHAPE_BOUNDING,
                        0,
                        0,
                        cut.as_ptr(),
                        cut.len() as c_int,
                        SHAPE_SUBTRACT,
                        UNSORTED,
                    );
                }
            }
        }
        if next.passthrough_input {
            // Empty input region lets clicks anywhere over the video stage
            // reach the parent Hub window to interact with or dismiss popups/modals.
            // SAFETY: `dpy` and `xid` are live; `n_rects == 0` reads zero elements.
            unsafe {
                XShapeCombineRectangles(
                    self.dpy,
                    self.xid,
                    SHAPE_INPUT,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    SHAPE_SET,
                    UNSORTED,
                );
            }
        } else {
            // `src = 0` (`None` Pixmap) resets `ShapeInput` back to the default window shape.
            // SAFETY: `dpy` and `xid` are live; `0` is X11 `None`.
            unsafe {
                XShapeCombineMask(self.dpy, self.xid, SHAPE_INPUT, 0, 0, 0, SHAPE_SET);
            }
        }
        // SAFETY: `dpy` is live.
        unsafe {
            XFlush(self.dpy);
        }
        self.last_shape = Some(next);
    }

    pub fn map(&self) {
        if self.xid == 0 {
            return;
        }
        // SAFETY: `dpy` live; `xid` valid per create_child contract.
        unsafe {
            XMapWindow(self.dpy, self.xid);
            XFlush(self.dpy);
        }
    }

    fn destroy(&mut self) {
        if self.xid != 0 {
            // SAFETY: `dpy` live; `xid` is this struct's own window.
            unsafe {
                XUnmapWindow(self.dpy, self.xid);
                XDestroyWindow(self.dpy, self.xid);
                XFlush(self.dpy);
            }
            self.xid = 0;
            self.last_shape = None;
        }
    }
}

impl Drop for StageWindow {
    fn drop(&mut self) {
        self.destroy();
        if !self.dpy.is_null() {
            // SAFETY: `dpy` was returned by XOpenDisplay and is closed
            // exactly once here; no other use after Drop.
            unsafe {
                XCloseDisplay(self.dpy);
            }
            self.dpy = std::ptr::null_mut();
        }
    }
}

/// Checked version of `rect_to_x11_geometry` that refuses degenerate
/// (`<= 1.0` pt) rects so `ensure_stage` never creates a stray 1x1 or stale
/// X11 child window before layout settles.
pub fn rect_to_x11_geometry_checked(
    rect_min_x: f32,
    rect_min_y: f32,
    rect_w: f32,
    rect_h: f32,
    pixels_per_point: f32,
) -> Option<(i32, i32, u32, u32)> {
    if !rect_w.is_finite() || !rect_h.is_finite() || rect_w <= 1.0 || rect_h <= 1.0 {
        return None;
    }
    Some(rect_to_x11_geometry(
        rect_min_x,
        rect_min_y,
        rect_w,
        rect_h,
        pixels_per_point,
    ))
}

/// Convert an egui stage rect (points, origin at the Hub window's top-left)
/// into X11 child-window pixel geometry. Pure function: unit-tested
/// without an X server.
///
/// `pixels_per_point` is egui's DPI scale; X11 geometry is in physical
/// pixels relative to the parent (Hub) window origin.
pub fn rect_to_x11_geometry(
    rect_min_x: f32,
    rect_min_y: f32,
    rect_w: f32,
    rect_h: f32,
    pixels_per_point: f32,
) -> (i32, i32, u32, u32) {
    let ppp = if pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let x = (rect_min_x * ppp).round() as i32;
    let y = (rect_min_y * ppp).round() as i32;
    let w = (rect_w * ppp).round().max(1.0) as u32;
    let h = (rect_h * ppp).round().max(1.0) as u32;
    (x, y, w, h)
}

fn clamp_i16(v: i32) -> c_short {
    v.clamp(c_short::MIN as i32, c_short::MAX as i32) as c_short
}

/// Generate `YXBanded` horizontal `XRectangle` scanlines forming a rounded
/// rectangle at `(x_off, y_off)` with size `(w, h)` and corner radius
/// `radius_px`. Pure function, unit-tested without an X server.
pub fn rounded_rect_bands(
    x_off: i32,
    y_off: i32,
    w: u32,
    h: u32,
    radius_px: u32,
) -> Vec<XRectangle> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let w = w.min(c_ushort::MAX as u32);
    let h = h.min(c_ushort::MAX as u32);
    let r = radius_px.min(w / 2).min(h / 2);
    if r == 0 {
        return vec![XRectangle {
            x: clamp_i16(x_off),
            y: clamp_i16(y_off),
            width: w as c_ushort,
            height: h as c_ushort,
        }];
    }

    let mut bands = Vec::with_capacity((2 * r + 1) as usize);
    let rf = r as f64;
    let corner_inset = |row_from_edge: u32| -> u32 {
        let dy = rf - (row_from_edge as f64 + 0.5);
        let dx = (rf - (rf * rf - dy * dy).max(0.0).sqrt()).round() as u32;
        dx.min(w / 2)
    };

    for row in 0..r {
        let inset = corner_inset(row);
        let span = w.saturating_sub(inset * 2);
        if span > 0 {
            bands.push(XRectangle {
                x: clamp_i16(x_off + inset as i32),
                y: clamp_i16(y_off + row as i32),
                width: span as c_ushort,
                height: 1,
            });
        }
    }

    let mid_h = h.saturating_sub(2 * r);
    if mid_h > 0 {
        bands.push(XRectangle {
            x: clamp_i16(x_off),
            y: clamp_i16(y_off + r as i32),
            width: w as c_ushort,
            height: mid_h as c_ushort,
        });
    }

    for i in 0..r {
        let row_from_bottom = r - 1 - i;
        let inset = corner_inset(row_from_bottom);
        let span = w.saturating_sub(inset * 2);
        if span > 0 {
            let y_pos = h - r + i;
            bands.push(XRectangle {
                x: clamp_i16(x_off + inset as i32),
                y: clamp_i16(y_off + y_pos as i32),
                width: span as c_ushort,
                height: 1,
            });
        }
    }

    bands
}

/// Convert an egui overlay/popup/modal rect into `stage_xid`-local pixel
/// cutout parameters `(local_x, local_y, px_w, px_h, px_radius)` when it
/// overlaps the stage rect. Returns `None` when disjoint.
#[allow(clippy::too_many_arguments)]
pub fn occluder_to_local_cutout(
    stage_min_x: f32,
    stage_min_y: f32,
    stage_w: f32,
    stage_h: f32,
    occ_min_x: f32,
    occ_min_y: f32,
    occ_w: f32,
    occ_h: f32,
    occ_radius: f32,
    pixels_per_point: f32,
) -> Option<(i32, i32, u32, u32, u32)> {
    if stage_w <= 0.0 || stage_h <= 0.0 || occ_w <= 0.0 || occ_h <= 0.0 {
        return None;
    }
    let stage_max_x = stage_min_x + stage_w;
    let stage_max_y = stage_min_y + stage_h;
    let occ_max_x = occ_min_x + occ_w;
    let occ_max_y = occ_min_y + occ_h;
    if occ_max_x <= stage_min_x
        || occ_min_x >= stage_max_x
        || occ_max_y <= stage_min_y
        || occ_min_y >= stage_max_y
    {
        return None;
    }
    let ppp = if pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let stage_px_x = (stage_min_x * ppp).round() as i32;
    let stage_px_y = (stage_min_y * ppp).round() as i32;
    let occ_px_x = (occ_min_x * ppp).round() as i32;
    let occ_px_y = (occ_min_y * ppp).round() as i32;
    let px_w = (occ_w * ppp).round().max(1.0) as u32;
    let px_h = (occ_h * ppp).round().max(1.0) as u32;
    let px_r = (occ_radius.max(0.0) * ppp).round() as u32;
    Some((
        occ_px_x - stage_px_x,
        occ_px_y - stage_px_y,
        px_w,
        px_h,
        px_r,
    ))
}

/// Extract the X11 window XID from a raw window handle. Returns None on
/// non-X11 backends (Wayland, Windows, ...). Kept separate from the eframe
/// call site so the match logic is unit-testable.
pub fn xid_from_raw_handle(handle: raw_window_handle::RawWindowHandle) -> Option<u64> {
    match handle {
        raw_window_handle::RawWindowHandle::Xlib(h) => Some(h.window),
        raw_window_handle::RawWindowHandle::Xcb(h) => Some(h.window.get() as u64),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_conversion_scales_by_dpi() {
        // 1.0 scale: points == pixels.
        assert_eq!(
            rect_to_x11_geometry(10.0, 20.0, 640.0, 360.0, 1.0),
            (10, 20, 640, 360)
        );
        // 2.0 HiDPI scale: doubles.
        assert_eq!(
            rect_to_x11_geometry(10.0, 20.0, 640.0, 360.0, 2.0),
            (20, 40, 1280, 720)
        );
        // 1.5 fractional scale rounds.
        assert_eq!(
            rect_to_x11_geometry(11.0, 0.0, 100.0, 100.0, 1.5),
            (17, 0, 150, 150)
        );
    }

    #[test]
    fn geometry_clamps_degenerate_values() {
        // Zero/negative sizes become 1x1 (X rejects zero-sized windows).
        assert_eq!(rect_to_x11_geometry(0.0, 0.0, 0.0, 0.0, 1.0), (0, 0, 1, 1));
        assert_eq!(
            rect_to_x11_geometry(5.0, 5.0, -3.0, -7.0, 1.0),
            (5, 5, 1, 1)
        );
        // Invalid DPI scale falls back to 1.0.
        assert_eq!(rect_to_x11_geometry(1.0, 2.0, 3.0, 4.0, 0.0), (1, 2, 3, 4));
        assert_eq!(rect_to_x11_geometry(1.0, 2.0, 3.0, 4.0, -2.0), (1, 2, 3, 4));
    }

    #[test]
    fn checked_geometry_rejects_degenerate_rects() {
        assert_eq!(rect_to_x11_geometry_checked(0.0, 0.0, 0.0, 0.0, 1.0), None);
        assert_eq!(
            rect_to_x11_geometry_checked(0.0, 0.0, 1.0, 100.0, 1.0),
            None
        );
        assert_eq!(
            rect_to_x11_geometry_checked(0.0, 0.0, 100.0, 1.0, 1.0),
            None
        );
        assert_eq!(
            rect_to_x11_geometry_checked(0.0, 0.0, -10.0, 50.0, 1.0),
            None
        );
        assert_eq!(
            rect_to_x11_geometry_checked(14.0, 74.0, 800.0, 450.0, 1.0),
            Some((14, 74, 800, 450))
        );
    }

    #[test]
    fn xid_extraction_matches_xlib_and_xcb() {
        // Xlib handle with window XID 0x2a00001.
        let xlib = raw_window_handle::XlibWindowHandle::new(0x2a00001);
        assert_eq!(
            xid_from_raw_handle(raw_window_handle::RawWindowHandle::Xlib(xlib)),
            Some(0x2a00001)
        );
        let xcb =
            raw_window_handle::XcbWindowHandle::new(std::num::NonZeroU32::new(0x1234).unwrap());
        assert_eq!(
            xid_from_raw_handle(raw_window_handle::RawWindowHandle::Xcb(xcb)),
            Some(0x1234)
        );
        // Wayland handle yields no XID.
        let wl = raw_window_handle::WaylandWindowHandle::new(std::ptr::NonNull::dangling());
        assert_eq!(
            xid_from_raw_handle(raw_window_handle::RawWindowHandle::Wayland(wl)),
            None
        );
    }

    #[test]
    fn rounded_rect_bands_are_yx_banded_and_symmetric() {
        let bands = rounded_rect_bands(0, 0, 200, 100, 11);
        assert_eq!(bands.len(), 23); // 11 top + 1 middle + 11 bottom
                                     // Top row is inset at the corners; middle band spans full width.
        assert!(bands[0].x > 0);
        assert!((bands[0].width as u32) < 200);
        let mid = bands[11];
        assert_eq!(mid.x, 0);
        assert_eq!(mid.y, 11);
        assert_eq!(mid.width, 200);
        assert_eq!(mid.height, 78);
        // Strictly monotonic non-overlapping Y spans covering 0..100.
        let mut cursor_y = 0_i32;
        for b in &bands {
            assert_eq!(b.y as i32, cursor_y);
            cursor_y += b.height as i32;
        }
        assert_eq!(cursor_y, 100);
        // Top and bottom corner rows mirror each other.
        for i in 0..11 {
            assert_eq!(bands[i].x, bands[22 - i].x);
            assert_eq!(bands[i].width, bands[22 - i].width);
        }
    }

    #[test]
    fn occluder_cutout_detects_overlap_and_computes_stage_local_coords() {
        // Non-overlapping popup above the stage returns None.
        assert_eq!(
            occluder_to_local_cutout(16.0, 76.0, 800.0, 450.0, 200.0, 10.0, 120.0, 40.0, 6.0, 1.0),
            None
        );
        // Card-picker popup starting in the header (y=53) and overlapping top of stage (y=76).
        assert_eq!(
            occluder_to_local_cutout(16.0, 76.0, 800.0, 450.0, 200.0, 53.0, 280.0, 84.0, 6.0, 1.0),
            Some((184, -23, 280, 84, 6))
        );
        // Centered modal at 2.0 HiDPI scale.
        assert_eq!(
            occluder_to_local_cutout(
                16.0, 76.0, 800.0, 450.0, 360.0, 150.0, 560.0, 500.0, 12.0, 2.0
            ),
            Some((688, 148, 1120, 1000, 24))
        );
    }
}
