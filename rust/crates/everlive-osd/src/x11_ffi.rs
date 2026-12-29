// SPDX-License-Identifier: GPL-2.0-only
//! Thin `extern "C"` FFI bindings to libX11 for the GC573 streamer's
//! embedded-viewport functions (`gc573_streamer_sdl.c`: embed_poll_pointer,
//! embed_revert_focus, embed_forward_key, embed_window_attach,
//! embed_window_sync_size).
//!
//! No wrapper crate — raw declarations only, mirroring the core
//! `x11_embed` module's approach. Struct layouts and constants verified
//! against the system headers with a C ground-truth program
//! (/tmp/sdlgt/gt):
//!   XKeyEvent: type@0 serial@8 send_event@16 display@24 window@32
//!     root@40 subwindow@48 time@56 x@64 y@68 x_root@72 y_root@76
//!     state u32@80 keycode u32@84 same_screen@88 (96B)
//!   XEvent union: 192B; XErrorEvent: 40B
//!   XWMHints: flags c_long@0 input Bool@8 initial_state@12
//!     icon_pixmap@16 icon_window@24 icon_x@32 icon_y@36 icon_mask@40
//!     window_group@48 (56B)

#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

pub use everlive_core::x11_embed::{
    default_root_window, pointer_hits_window, Bool, Display, Status, Window, XWindowAttributes,
    IS_VIEWABLE, NONE,
};
use libc::{c_int, c_long, c_uint, c_ulong};

/// KeySym (X11 keysym, <X11/X.h>).
pub type KeySym = c_ulong;

/// `XErrorHandler` function pointer typedef.
pub type XErrorHandler = Option<unsafe extern "C" fn(*mut Display, *mut XErrorEvent) -> c_int>;

/// `XErrorEvent` (<X11/Xlib.h>): type@0 display@8 resourceid@16
/// serial@24 error_code u8@32 request_code u8@33 minor_code u8@34 (40B).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XErrorEvent {
    pub type_: c_int,
    pub display: *mut Display,
    pub resourceid: c_ulong,
    pub serial: c_ulong,
    pub error_code: u8,
    pub request_code: u8,
    pub minor_code: u8,
}

/// `XKeyEvent` (<X11/Xlib.h>) — layout in the module docs (96B).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XKeyEvent {
    pub type_: c_int,
    pub serial: c_ulong,
    pub send_event: Bool,
    pub display: *mut Display,
    pub window: Window,
    pub root: Window,
    pub subwindow: Window,
    pub time: c_ulong,
    pub x: c_int,
    pub y: c_int,
    pub x_root: c_int,
    pub y_root: c_int,
    pub state: c_uint,
    pub keycode: c_uint,
    pub same_screen: Bool,
}

/// `XEvent` union (<X11/Xlib.h>) — 192 bytes; only the type tag and the
/// XKeyEvent member are ever used here.
#[repr(C)]
#[derive(Clone, Copy)]
pub union XEvent {
    pub type_: c_int,
    pub xkey: XKeyEvent,
    pub padding: [u8; 192],
}

/// `XWMHints` (<X11/Xutil.h>) — layout in the module docs (56B).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XWMHints {
    pub flags: c_long,
    pub input: Bool,
    pub initial_state: c_int,
    pub icon_pixmap: c_ulong,
    pub icon_window: Window,
    pub icon_x: c_int,
    pub icon_y: c_int,
    pub icon_mask: c_ulong,
    pub window_group: c_ulong,
}

/* Event types */
pub const KEY_PRESS: c_int = 2;
pub const KEY_RELEASE: c_int = 3;

/* Event masks */
pub const KEY_PRESS_MASK: c_long = 1;
pub const KEY_RELEASE_MASK: c_long = 2;
pub const BUTTON1_MASK: c_uint = 1 << 8;

/* Modifier masks */
pub const SHIFT_MASK: c_uint = 1;
pub const CONTROL_MASK: c_uint = 4;
pub const MOD1_MASK: c_uint = 8;

/* Misc constants */
pub const REVERT_TO_PARENT: c_int = 2;
pub const CURRENT_TIME: c_ulong = 0;
pub const NO_SYMBOL: KeySym = 0;
pub const TRUE: c_int = 1;
pub const FALSE: c_int = 0;
pub const INPUT_HINT: c_long = 1;

/* Keysyms used by embed_forward_key (ground truth: /tmp/sdlgt/gt) */
pub const XK_F1: KeySym = 65470;
pub const XK_F11: KeySym = 65480;
pub const XK_ESCAPE: KeySym = 65307;
pub const XK_TAB: KeySym = 65289;
pub const XK_PLUS: KeySym = 43;
pub const XK_MINUS: KeySym = 45;
pub const XK_1: KeySym = 49;
pub const XK_A: KeySym = 97;
pub const XK_F: KeySym = 102;
pub const XK_G: KeySym = 103;
pub const XK_H: KeySym = 104;
pub const XK_I: KeySym = 105;
pub const XK_L: KeySym = 108;
pub const XK_M: KeySym = 109;
pub const XK_P: KeySym = 112;
pub const XK_R: KeySym = 114;
pub const XK_T: KeySym = 116;
pub const XK_Z: KeySym = 122;

#[link(name = "X11")]
extern "C" {
    pub fn XGetWindowAttributes(
        dpy: *mut Display,
        w: Window,
        attributes: *mut XWindowAttributes,
    ) -> Status;
    pub fn XQueryPointer(
        dpy: *mut Display,
        w: Window,
        root_return: *mut Window,
        child_return: *mut Window,
        root_x_return: *mut c_int,
        root_y_return: *mut c_int,
        win_x_return: *mut c_int,
        win_y_return: *mut c_int,
        mask_return: *mut c_uint,
    ) -> Bool;
    pub fn XTranslateCoordinates(
        dpy: *mut Display,
        src_w: Window,
        dest_w: Window,
        src_x: c_int,
        src_y: c_int,
        dest_x_return: *mut c_int,
        dest_y_return: *mut c_int,
        child_return: *mut Window,
    ) -> Bool;
    pub fn XSetInputFocus(dpy: *mut Display, focus: Window, revert_to: c_int, time: c_ulong);
    pub fn XSetErrorHandler(handler: XErrorHandler) -> XErrorHandler;
    pub fn XKeysymToKeycode(dpy: *mut Display, keysym: KeySym) -> u8;
    pub fn XSendEvent(
        dpy: *mut Display,
        w: Window,
        propagate: Bool,
        event_mask: c_long,
        event: *mut XEvent,
    ) -> Status;
    pub fn XAddToSaveSet(dpy: *mut Display, w: Window);
    pub fn XReparentWindow(dpy: *mut Display, w: Window, parent: Window, x: c_int, y: c_int);
    pub fn XMoveResizeWindow(
        dpy: *mut Display,
        w: Window,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
    );
    pub fn XSelectInput(dpy: *mut Display, w: Window, event_mask: c_long);
    pub fn XSetWMHints(dpy: *mut Display, w: Window, hints: *mut XWMHints);
    pub fn XMapRaised(dpy: *mut Display, w: Window);
    pub fn XSync(dpy: *mut Display, discard: Bool);
    pub fn XFlush(dpy: *mut Display);
    pub fn XQueryTree(
        dpy: *mut Display,
        w: Window,
        root_return: *mut Window,
        parent_return: *mut Window,
        children_return: *mut *mut Window,
        nchildren_return: *mut c_uint,
    ) -> Status;
    pub fn XFree(data: *mut libc::c_void) -> c_int;
}
