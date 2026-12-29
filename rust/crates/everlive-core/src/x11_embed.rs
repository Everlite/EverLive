// SPDX-License-Identifier: GPL-2.0-only
//! X11 embedded-viewport pointer visibility/hit-test — Rust port of
//! `tools/libeverlive-core/everlive_x11_embed.h`.
//!
//! Thin `extern "C"` FFI bindings to libX11 (no wrapper crate), used by the
//! SDL preview to decide whether the embedded viewport is actually under the
//! pointer (not hidden in tray/minimized or occluded by another X11 window
//! such as OBS).

#![allow(non_camel_case_types)]

use std::ffi::c_void;

/// Opaque X11 Display.
#[repr(C)]
pub struct Display {
    _private: [u8; 0],
}

/// XID (window, colormap, ...).
pub type XID = libc::c_ulong;
/// Window handle.
pub type Window = XID;
/// Bool (int in X11).
pub type Bool = libc::c_int;
/// Status (int in X11).
pub type Status = libc::c_int;

pub const NONE: Window = 0;
pub const IS_UNMAPPED: libc::c_int = 0;
pub const IS_UNVIEWABLE: libc::c_int = 1;
pub const IS_VIEWABLE: libc::c_int = 2;

/// `XWindowAttributes` from `<X11/Xlib.h>` (x86_64 layout; verified against
/// the system header by `tests::xwindowattributes_layout`).
#[repr(C)]
pub struct XWindowAttributes {
    pub x: libc::c_int,
    pub y: libc::c_int,
    pub width: libc::c_int,
    pub height: libc::c_int,
    pub border_width: libc::c_int,
    pub depth: libc::c_int,
    pub visual: *mut c_void,
    pub root: Window,
    pub class: libc::c_int,
    pub bit_gravity: libc::c_int,
    pub win_gravity: libc::c_int,
    pub backing_store: libc::c_int,
    pub backing_planes: libc::c_ulong,
    pub backing_pixel: libc::c_ulong,
    pub save_under: Bool,
    pub colormap: XID,
    pub map_installed: Bool,
    pub map_state: libc::c_int,
    pub all_event_masks: libc::c_long,
    pub your_event_mask: libc::c_long,
    pub do_not_propagate_mask: libc::c_long,
    pub override_redirect: Bool,
    pub screen: *mut c_void,
}

#[link(name = "X11")]
extern "C" {
    fn XDefaultRootWindow(dpy: *mut Display) -> Window;
    fn XGetWindowAttributes(
        dpy: *mut Display,
        w: Window,
        attributes: *mut XWindowAttributes,
    ) -> Status;
    fn XQueryPointer(
        dpy: *mut Display,
        w: Window,
        root_return: *mut Window,
        child_return: *mut Window,
        root_x_return: *mut libc::c_int,
        root_y_return: *mut libc::c_int,
        win_x_return: *mut libc::c_int,
        win_y_return: *mut libc::c_int,
        mask_return: *mut libc::c_uint,
    ) -> Bool;
}

/// Root window of the default screen (`DefaultRootWindow` macro).
///
/// # Safety
/// `dpy` must be a valid open X11 display connection.
pub unsafe fn default_root_window(dpy: *mut Display) -> Window {
    // SAFETY: forwarded caller contract; XDefaultRootWindow is the function
    // behind the DefaultRootWindow macro.
    unsafe { XDefaultRootWindow(dpy) }
}

/// Return true only when `xwin` is viewable on screen and is actually the
/// window under the pointer (not hidden in tray/minimized or occluded by
/// another X11 window such as OBS).
///
/// # Safety
/// `dpy` must be a valid open X11 display connection; `xwin` must be a
/// window on that display (or [`NONE`]).
pub unsafe fn pointer_hits_window(dpy: *mut Display, xwin: Window) -> bool {
    if dpy.is_null() || xwin == NONE {
        return false;
    }
    let mut xa = std::mem::MaybeUninit::<XWindowAttributes>::uninit();
    // SAFETY: `xa` is a valid out-pointer; dpy/xwin per caller contract.
    if unsafe { XGetWindowAttributes(dpy, xwin, xa.as_mut_ptr()) } == 0 {
        return false;
    }
    // SAFETY: XGetWindowAttributes succeeded, so the struct is initialized.
    let xa = unsafe { xa.assume_init() };
    if xa.map_state != IS_VIEWABLE {
        return false;
    }

    // SAFETY: dpy per caller contract.
    let mut cur = unsafe { default_root_window(dpy) };
    for _depth in 0..32 {
        if cur == NONE {
            break;
        }
        let mut root_ret: Window = NONE;
        let mut child_ret: Window = NONE;
        let mut rx: libc::c_int = 0;
        let mut ry: libc::c_int = 0;
        let mut wx: libc::c_int = 0;
        let mut wy: libc::c_int = 0;
        let mut mask: libc::c_uint = 0;
        // SAFETY: all out-pointers are valid; dpy/cur per caller contract.
        if unsafe {
            XQueryPointer(
                dpy,
                cur,
                &mut root_ret,
                &mut child_ret,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            )
        } == 0
        {
            return false;
        }
        if cur == xwin || child_ret == xwin {
            return true;
        }
        cur = child_ret;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Layout verified against `/usr/include/X11/Xlib.h` on x86_64 with a C
    /// probe (sizeof/offsetof).
    #[test]
    fn xwindowattributes_layout() {
        use std::mem::offset_of;
        assert_eq!(std::mem::size_of::<XWindowAttributes>(), 136);
        assert_eq!(std::mem::align_of::<XWindowAttributes>(), 8);
        assert_eq!(offset_of!(XWindowAttributes, visual), 24);
        assert_eq!(offset_of!(XWindowAttributes, root), 32);
        assert_eq!(offset_of!(XWindowAttributes, map_state), 92);
        assert_eq!(offset_of!(XWindowAttributes, screen), 128);
    }
}
