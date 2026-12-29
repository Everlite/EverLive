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
type c_uint = libc::c_uint;
#[allow(non_camel_case_types)]
type c_ulong = libc::c_ulong;

/// Opaque X11 Display connection.
enum Display {}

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
    fn XDestroyWindow(dpy: *mut Display, w: c_ulong) -> c_int;
    fn XFlush(dpy: *mut Display) -> c_int;
}

/// A live X11 connection plus the stage child window created on it.
pub struct StageWindow {
    dpy: *mut Display,
    xid: c_ulong,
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
        Some(StageWindow { dpy, xid: 0 })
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
                XDestroyWindow(self.dpy, self.xid);
                XFlush(self.dpy);
            }
            self.xid = 0;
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
}
