/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_x11_embed.h — X11 embedded-viewport pointer visibility/hit-test
 */

#ifndef EVERLIVE_X11_EMBED_H
#define EVERLIVE_X11_EMBED_H

#include <X11/Xlib.h>
#include <stdbool.h>

/*
 * Return true only when @xwin is viewable on screen and is actually the window
 * under the pointer (not hidden in tray/minimized or occluded by another X11
 * window such as OBS).
 */
static inline bool everlive_x11_embed_pointer_hits_window(Display *dpy,
							  Window xwin)
{
	XWindowAttributes xa;
	Window cur;

	if (!dpy || xwin == None)
		return false;
	if (!XGetWindowAttributes(dpy, xwin, &xa) || xa.map_state != IsViewable)
		return false;

	cur = DefaultRootWindow(dpy);
	for (int depth = 0; cur != None && depth < 32; depth++) {
		Window root_ret = None;
		Window child_ret = None;
		int rx = 0;
		int ry = 0;
		int wx = 0;
		int wy = 0;
		unsigned int mask = 0;

		if (!XQueryPointer(dpy, cur, &root_ret, &child_ret,
				   &rx, &ry, &wx, &wy, &mask))
			return false;
		if (cur == xwin || child_ret == xwin)
			return true;
		cur = child_ret;
	}
	return false;
}

#endif /* EVERLIVE_X11_EMBED_H */
