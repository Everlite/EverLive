/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_sdl.c — SDL2 presentation, scaling, and X11 embedding */

#include "gc573_streamer_internal.h"

const char *scale_name(enum stream_scale mode)
{
	switch (mode) {
	case SCALE_INTEGER:
		return "integer";
	default:
		return "fit";
	}
}

bool parse_scale(const char *value, enum stream_scale *out)
{
	if (!value || !*value)
		return false;
	if (!strcasecmp(value, "fit") || !strcasecmp(value, "aspect") ||
	    !strcasecmp(value, "linear")) {
		*out = SCALE_FIT;
		return true;
	}
	if (!strcasecmp(value, "integer") || !strcasecmp(value, "nearest") ||
	    !strcasecmp(value, "pixel")) {
		*out = SCALE_INTEGER;
		return true;
	}
	return false;
}

/*
 * SDL evaluates SDL_HINT_RENDER_SCALE_QUALITY when the texture is created, so
 * the live path is SDL_SetTextureScaleMode().  Both are kept in sync: the
 * hint covers textures created later by a signal hot-switch.
 */
void apply_scale_mode(SDL_Texture *texture, enum stream_scale mode)
{
	SDL_SetHint(SDL_HINT_RENDER_SCALE_QUALITY,
		    mode == SCALE_INTEGER ? "0" : "1");
	if (texture)
		SDL_SetTextureScaleMode(texture,
			mode == SCALE_INTEGER ? SDL_ScaleModeNearest :
						SDL_ScaleModeLinear);
}


const char *osd_pos_name(enum osd_position pos)
{
	return pos == OSD_POS_BOTTOM ? "bottom" : "top";
}

bool parse_osd_pos(const char *value, enum osd_position *out)
{
	if (!value || !*value)
		return false;
	if (!strcasecmp(value, "top") || !strcasecmp(value, "tr") ||
	    !strcasecmp(value, "tl") || !strcasecmp(value, "top-right") ||
	    !strcasecmp(value, "top-left")) {
		*out = OSD_POS_TOP;
		return true;
	}
	if (!strcasecmp(value, "bottom") || !strcasecmp(value, "br") ||
	    !strcasecmp(value, "bl") || !strcasecmp(value, "bottom-right") ||
	    !strcasecmp(value, "bottom-left")) {
		*out = OSD_POS_BOTTOM;
		return true;
	}
	return false;
}

const char *aspect_name(enum stream_aspect aspect)
{
	switch (aspect) {
	case ASPECT_16_9:
		return "16:9";
	case ASPECT_4_3:
		return "4:3";
	case ASPECT_STRETCH:
		return "stretch";
	default:
		return "auto";
	}
}

/* A return value <= 0 means "fill the window" (stretch). */
float aspect_ratio(enum stream_aspect aspect, float auto_aspect)
{
	switch (aspect) {
	case ASPECT_16_9:
		return 16.0f / 9.0f;
	case ASPECT_4_3:
		return 4.0f / 3.0f;
	case ASPECT_STRETCH:
		return 0.0f;
	default:
		return auto_aspect;
	}
}

bool parse_aspect(const char *value, enum stream_aspect *out)
{
	if (!value || !*value)
		return false;
	if (!strcasecmp(value, "auto")) {
		*out = ASPECT_AUTO;
		return true;
	}
	if (!strcasecmp(value, "16:9") || !strcasecmp(value, "16/9")) {
		*out = ASPECT_16_9;
		return true;
	}
	if (!strcasecmp(value, "4:3") || !strcasecmp(value, "4/3")) {
		*out = ASPECT_4_3;
		return true;
	}
	if (!strcasecmp(value, "stretch") || !strcasecmp(value, "fill")) {
		*out = ASPECT_STRETCH;
		return true;
	}
	return false;
}


int ensure_texture(SDL_Renderer *renderer, SDL_Texture **texture,
			  unsigned int width, unsigned int height)
{
	SDL_Texture *new_texture;
	int tw = 0, th = 0;

	if (*texture) {
		SDL_QueryTexture(*texture, NULL, NULL, &tw, &th);
		if (tw == (int)width && th == (int)height)
			return 0;
	}

	new_texture = SDL_CreateTexture(renderer, SDL_PIXELFORMAT_YUY2,
					SDL_TEXTUREACCESS_STREAMING,
					(int)width, (int)height);
	if (!new_texture) {
		pr_err("SDL_CreateTexture(%ux%u) failed: %s",
		       width, height, SDL_GetError());
		return -EIO;
	}

	/* New textures are created with the current filtering mode. */
	apply_scale_mode(new_texture, g_scale_mode);
	g_scale_applied = g_scale_mode;

	if (*texture)
		SDL_DestroyTexture(*texture);
	*texture = new_texture;
	return 0;
}


static bool g_embed_mouse_down;
static uint64_t g_embed_click_ms;
static int g_embed_click_x;
static int g_embed_click_y;

void embed_poll_pointer(SDL_Window *window)
{
#if defined(SDL_VIDEO_DRIVER_X11)
	SDL_SysWMinfo info;
	Display *dpy;
	Window xwin;
	Window root_ret;
	Window child_ret;
	int root_x = 0;
	int root_y = 0;
	int win_x = 0;
	int win_y = 0;
	int local_x = 0;
	int local_y = 0;
	unsigned int mask = 0;
	bool down;

	if (!window || g_parent_winid == 0) {
		g_embed_mouse_down = false;
		return;
	}
	{
		static uint64_t last_poll_ms;
		uint64_t poll_now = now_ms();

		if (poll_now - last_poll_ms < 33)
			return;
		last_poll_ms = poll_now;
	}
	SDL_VERSION(&info.version);
	if (!SDL_GetWindowWMInfo(window, &info) ||
	    info.subsystem != SDL_SYSWM_X11 || !info.info.x11.display)
		return;
	dpy = info.info.x11.display;
	xwin = info.info.x11.window;
	if (!everlive_x11_embed_pointer_hits_window(dpy, xwin)) {
		g_embed_mouse_down = false;
		g_embed_click_ms = 0;
		return;
	}
	if (!XQueryPointer(dpy, DefaultRootWindow(dpy), &root_ret, &child_ret,
			   &root_x, &root_y, &win_x, &win_y, &mask))
		return;
	if (!XTranslateCoordinates(dpy, DefaultRootWindow(dpy), xwin,
				   root_x, root_y, &local_x, &local_y,
				   &child_ret))
		return;
	{
		int ww = 0;
		int wh = 0;

		/* X11 reports physical pixels; SDL mouse events are logical. */
		SDL_GetWindowSize(window, &ww, &wh);
		if (g_embed_last_w > 0 && g_embed_last_h > 0 && ww > 0 && wh > 0) {
			local_x = (local_x * ww + g_embed_last_w / 2) / g_embed_last_w;
			local_y = (local_y * wh + g_embed_last_h / 2) / g_embed_last_h;
		}
	}
	(void)win_x;
	(void)win_y;
	{
		static int last_local_x = -1;
		static int last_local_y = -1;

		if (abs(local_x - last_local_x) > 1 || abs(local_y - last_local_y) > 1) {
			quicknav_wake();
			last_local_x = local_x;
			last_local_y = local_y;
		}
	}
	osd_update_hover(window, local_x, local_y);
	if (g_popup_open)
		osd_update_popup_hover(local_x, local_y);
	down = (mask & Button1Mask) != 0;
	if (down && !g_embed_mouse_down) {
		SDL_Event event;
		uint64_t now = now_ms();
		int clicks = (now - g_embed_click_ms < 450ULL &&
			      abs(local_x - g_embed_click_x) < 8 &&
			      abs(local_y - g_embed_click_y) < 8) ? 2 : 1;

		memset(&event, 0, sizeof(event));
		event.type = SDL_MOUSEBUTTONDOWN;
		event.button.button = SDL_BUTTON_LEFT;
		event.button.state = SDL_PRESSED;
		event.button.clicks = (Uint8)clicks;
		event.button.x = local_x;
		event.button.y = local_y;
		osd_handle_mouse(window, &event);
		g_embed_click_ms = now;
		g_embed_click_x = local_x;
		g_embed_click_y = local_y;
	} else if (down && g_embed_mouse_down) {
		SDL_Event event;

		memset(&event, 0, sizeof(event));
		event.type = SDL_MOUSEMOTION;
		event.motion.x = local_x;
		event.motion.y = local_y;
		event.motion.state = SDL_BUTTON_LMASK;
		osd_handle_mouse(window, &event);
	} else if (!down && g_embed_mouse_down) {
		SDL_Event event;

		memset(&event, 0, sizeof(event));
		event.type = SDL_MOUSEBUTTONUP;
		event.button.button = SDL_BUTTON_LEFT;
		event.button.state = SDL_RELEASED;
		event.button.x = local_x;
		event.button.y = local_y;
		osd_handle_mouse(window, &event);
	}
	g_embed_mouse_down = down;
#else
	(void)window;
#endif
}

void fit_destination(SDL_Rect *dst, int win_w, int win_h,
			    float src_aspect)
{
	dst->x = 0;
	dst->y = 0;
	dst->w = win_w;
	dst->h = win_h;

	/* "stretch": use the whole window, ignoring the source aspect. */
	if (src_aspect <= 0.0f)
		return;

	float win_aspect = (float)win_w / (float)win_h;

	if (win_aspect > src_aspect) {
		dst->h = win_h;
		dst->w = (int)(win_h * src_aspect);
		dst->x = (win_w - dst->w) / 2;
	} else {
		dst->w = win_w;
		dst->h = (int)(win_w / src_aspect);
		dst->y = (win_h - dst->h) / 2;
	}
}

/*
 * Largest whole multiple of the source that still fits.
 *
 * @display_aspect is the *display* aspect (4:3 for 480i/576i, 16:9 for the
 * anamorphic 3840x1080 RetroTINK mode).  The logical width in square pixels
 * is therefore src_h * display_aspect, which may differ from src_w.
 *
 * Returns false when the monitor cannot hold one full copy: integer scaling
 * cannot shrink, so the caller falls back to the bilinear aspect fit.
 */
static bool fit_destination_integer(SDL_Rect *dst, int win_w, int win_h,
				    int src_w, int src_h,
				    float display_aspect)
{
	int disp_w, scale_x, scale_y, scale;

	if (src_w <= 0 || src_h <= 0 || win_w <= 0 || win_h <= 0)
		return false;
	if (!(display_aspect > 0.0f))
		return false;		/* ASPECT_STRETCH: no integer grid */

	/* Picture width measured in square pixels (pixel-aspect correction). */
	disp_w = (int)lroundf((float)src_h * display_aspect);
	if (disp_w <= 0)
		return false;

	/*
	 * Anamorphic content (e.g. 3840x1080 squeezed into 16:9) would need a
	 * fractional horizontal factor; integer scaling would halve the width.
	 * Fall back to the aspect fit instead of producing a wrong picture.
	 */
	if (disp_w < src_w)
		return false;

	scale_x = win_w / disp_w;
	scale_y = win_h / src_h;
	scale = scale_x < scale_y ? scale_x : scale_y;

	if (scale < 1)
		return false;		/* downscale is never integer */

	dst->w = disp_w * scale;
	dst->h = src_h * scale;
	dst->x = (win_w - dst->w) / 2;
	dst->y = (win_h - dst->h) / 2;

	/*
	 * YUYV is 4:2:2: an odd destination x shifts the chroma pairing by one
	 * source pixel per column, which shows up as colour fringing on text.
	 */
	dst->x &= ~1;

	return true;
}

void render_frame(SDL_Window *window, SDL_Renderer *renderer,
			 SDL_Texture *texture, float src_aspect,
			 int src_w, int src_h)
{
	SDL_Rect dst;
	int win_w = 0;
	int win_h = 0;

	SDL_GetWindowSize(window, &win_w, &win_h);
	if (win_w <= 0 || win_h <= 0)
		return;

	if (g_scale_applied != g_scale_mode) {
		apply_scale_mode(texture, g_scale_mode);
		g_scale_applied = g_scale_mode;
	}

	if (g_scale_mode != SCALE_INTEGER ||
	    !fit_destination_integer(&dst, win_w, win_h, src_w, src_h, src_aspect))
		fit_destination(&dst, win_w, win_h, src_aspect);

	SDL_SetRenderDrawColor(renderer, 0, 0, 0, 255);
	SDL_RenderClear(renderer);
	SDL_RenderCopy(renderer, texture, NULL, &dst);
	osd_render(renderer, window);
	help_render(renderer, window);
	toast_render(renderer, window);
	SDL_RenderPresent(renderer);
}

void apply_app_identity(void)
{
	SDL_SetHint(SDL_HINT_APP_NAME, EVERLIVE_APP_NAME);
	SDL_SetHint("SDL_AUDIO_DEVICE_APP_NAME", EVERLIVE_APP_NAME);
	SDL_SetHint("SDL_AUDIO_DEVICE_STREAM_NAME", EVERLIVE_APP_NAME " Audio");
	SDL_SetHint("SDL_AUDIO_DEVICE_STREAM_ROLE", "game");
	SDL_SetHint("SDL_VIDEO_X11_WMCLASS", EVERLIVE_WM_CLASS);
	SDL_SetHint("SDL_VIDEO_WAYLAND_WMCLASS", EVERLIVE_WM_CLASS);

	/*
	 * PipeWire and PulseAudio read these while creating the stream.  A
	 * non-overwriting setenv() keeps an explicit user override intact.
	 */
	(void)setenv("PIPEWIRE_PROPS",
		     "{ application.name = \"" EVERLIVE_APP_NAME "\" "
		     "application.icon-name = \"everlive\" "
		     "application.id = \"everlive\" "
		     "media.role = \"game\" }",
		     0);
	(void)setenv("PULSE_PROP_application.name", EVERLIVE_APP_NAME, 0);
	(void)setenv("PULSE_PROP_application.icon_name", "everlive", 0);
	(void)setenv("PULSE_PROP_media.role", "game", 0);
}

static bool icon_file_readable(const char *path)
{
	return path && path[0] && access(path, R_OK) == 0;
}

static const char *find_window_icon(void)
{
	static const char *const local_paths[] = {
		"tools/everlive/everlive.bmp",
		"everlive.bmp",
	};
	static const char *const system_paths[] = {
		"/usr/share/pixmaps/everlive.bmp",
	};
	/* PATH_MAX for the executable directory plus the longest suffix. */
	static char path[PATH_MAX + 64];
	char exe_path[PATH_MAX];
	char exe_dir[PATH_MAX];
	ssize_t len;

	len = readlink("/proc/self/exe", exe_path, sizeof(exe_path) - 1);
	if (len > 0) {
		char *slash;

		exe_path[len] = '\0';
		slash = strrchr(exe_path, '/');
		if (slash) {
			*slash = '\0';
			snprintf(exe_dir, sizeof(exe_dir), "%s", exe_path);
		} else {
			snprintf(exe_dir, sizeof(exe_dir), ".");
		}
	} else {
		snprintf(exe_dir, sizeof(exe_dir), ".");
	}

	/* Source tree: tools/opengc573-userd/../everlive/everlive.bmp */
	snprintf(path, sizeof(path), "%s/../everlive/everlive.bmp", exe_dir);
	if (icon_file_readable(path))
		return path;

	/* Installed next to the binary. */
	snprintf(path, sizeof(path), "%s/everlive.bmp", exe_dir);
	if (icon_file_readable(path))
		return path;

	for (size_t i = 0; i < ARRAY_SIZE(local_paths); i++) {
		if (icon_file_readable(local_paths[i]))
			return local_paths[i];
	}
	for (size_t i = 0; i < ARRAY_SIZE(system_paths); i++) {
		if (icon_file_readable(system_paths[i]))
			return system_paths[i];
	}

	return NULL;
}

void set_window_icon(SDL_Window *window)
{
	const char *icon_path;
	SDL_Surface *icon;

	if (!window)
		return;

	icon_path = find_window_icon();
	if (!icon_path) {
		pr_warn("Window icon everlive.bmp not found; keeping the default");
		return;
	}

	icon = SDL_LoadBMP(icon_path);
	if (!icon) {
		pr_warn("Cannot load window icon %s: %s", icon_path,
			SDL_GetError());
		return;
	}

	/* SDL_SetWindowIcon copies the surface, so it can be freed right away. */
	SDL_SetWindowIcon(window, icon);
	SDL_FreeSurface(icon);
	pr_info("Window icon: %s", icon_path);
}

static uint64_t g_embed_last_sync_ms;
bool g_has_saved_win;
int g_saved_win_x;
int g_saved_win_y;
int g_saved_win_w;
int g_saved_win_h;
bool g_saved_win_max;

#if defined(SDL_VIDEO_DRIVER_X11)
static int x11_ignore_error(Display *dpy, XErrorEvent *ev)
{
	(void)dpy;
	(void)ev;
	return 0;
}

void embed_revert_focus(SDL_Window *window)
{
	SDL_SysWMinfo wminfo;
	SDL_VERSION(&wminfo.version);
	if (!window || !g_parent_winid)
		return;
	if (SDL_GetWindowWMInfo(window, &wminfo) &&
	    wminfo.subsystem == SDL_SYSWM_X11) {
		Display *dpy = wminfo.info.x11.display;
		int (*old_handler)(Display *, XErrorEvent *) =
			XSetErrorHandler(x11_ignore_error);
		XSetInputFocus(dpy, (Window)g_parent_winid, RevertToParent, CurrentTime);
		XFlush(dpy);
		XSetErrorHandler(old_handler);
	}
}

void embed_forward_key(SDL_Window *window, const SDL_Event *ev, KeySym fallback_sym)
{
	SDL_SysWMinfo wminfo;
	SDL_VERSION(&wminfo.version);
	if (!window || !g_parent_winid)
		return;
	if (!SDL_GetWindowWMInfo(window, &wminfo) ||
	    wminfo.subsystem != SDL_SYSWM_X11)
		return;

	Display *dpy = wminfo.info.x11.display;
	Window parent = (Window)g_parent_winid;
	XKeyEvent xev;
	int (*old_handler)(Display *, XErrorEvent *) =
		XSetErrorHandler(x11_ignore_error);
	KeySym sym = fallback_sym;

	if (sym == NoSymbol && ev && (ev->type == SDL_KEYDOWN || ev->type == SDL_KEYUP)) {
		switch (ev->key.keysym.sym) {
		case SDLK_f: sym = XK_f; break;
		case SDLK_F11: sym = XK_F11; break;
		case SDLK_ESCAPE: sym = XK_Escape; break;
		case SDLK_m: sym = XK_m; break;
		case SDLK_TAB: sym = XK_Tab; break;
		case SDLK_g: sym = XK_g; break;
		case SDLK_q: sym = XK_Escape; break;
		case SDLK_p: sym = XK_p; break;
		case SDLK_z: sym = XK_z; break;
		case SDLK_a: sym = XK_a; break;
		case SDLK_l: sym = XK_l; break;
		case SDLK_1: sym = XK_1; break;
		case SDLK_i: sym = XK_i; break;
		case SDLK_h: sym = XK_h; break;
		case SDLK_PLUS:
		case SDLK_KP_PLUS:
		case SDLK_EQUALS: sym = XK_plus; break;
		case SDLK_MINUS:
		case SDLK_KP_MINUS: sym = XK_minus; break;
		case SDLK_F1: sym = XK_F1; break;
		case SDLK_r: sym = XK_r; break;
		case SDLK_t: sym = XK_t; break;
		default: break;
		}
	}

	memset(&xev, 0, sizeof(xev));
	xev.type = (ev && ev->type == SDL_KEYUP) ? KeyRelease : KeyPress;
	xev.display = dpy;
	xev.window = parent;
	xev.root = DefaultRootWindow(dpy);
	xev.subwindow = 0L;
	xev.time = CurrentTime;
	xev.x = 1;
	xev.y = 1;
	xev.x_root = 1;
	xev.y_root = 1;
	xev.state = 0;
	if (ev) {
		if (ev->key.keysym.mod & KMOD_SHIFT)
			xev.state |= ShiftMask;
		if (ev->key.keysym.mod & KMOD_CTRL)
			xev.state |= ControlMask;
		if (ev->key.keysym.mod & KMOD_ALT)
			xev.state |= Mod1Mask;
	}

	if (sym != NoSymbol) {
		xev.keycode = XKeysymToKeycode(dpy, sym);
		if (xev.keycode)
			XSendEvent(dpy, parent, True, KeyPressMask | KeyReleaseMask,
				   (XEvent *)&xev);
	}
	XSetInputFocus(dpy, parent, RevertToParent, CurrentTime);
	XFlush(dpy);
	XSetErrorHandler(old_handler);
}
#endif

bool embed_window_attach(SDL_Window *window)
{
#if defined(SDL_VIDEO_DRIVER_X11)
	SDL_SysWMinfo wminfo;
	Display *dpy;
	Window sdl_xwin;
	Window parent_xwin;
	XWindowAttributes attr;
	XWindowAttributes self_attr;
	int (*old_handler)(Display *, XErrorEvent *);

	if (!window || !g_parent_winid)
		return true;

	SDL_VERSION(&wminfo.version);
	if (!SDL_GetWindowWMInfo(window, &wminfo) ||
	    wminfo.subsystem != SDL_SYSWM_X11) {
		pr_warn("Embedded mode requested (0x%lx), but SDL is not using X11",
			g_parent_winid);
		return false;
	}

	dpy = wminfo.info.x11.display;
	sdl_xwin = wminfo.info.x11.window;
	parent_xwin = (Window)g_parent_winid;

	old_handler = XSetErrorHandler(x11_ignore_error);
	memset(&attr, 0, sizeof(attr));
	if (!XGetWindowAttributes(dpy, parent_xwin, &attr)) {
		XSetErrorHandler(old_handler);
		pr_warn("Embedded parent X11 window 0x%lx is unavailable",
			g_parent_winid);
		return false;
	}
	if (attr.width > 1 && attr.height > 1) {
		g_embed_last_w = attr.width;
		g_embed_last_h = attr.height;
	} else {
		g_embed_last_w = DEFAULT_WINDOW_WIDTH;
		g_embed_last_h = DEFAULT_WINDOW_HEIGHT;
	}

	XAddToSaveSet(dpy, sdl_xwin);
	XReparentWindow(dpy, sdl_xwin, parent_xwin, 0, 0);
	XMoveResizeWindow(dpy, sdl_xwin, 0, 0,
			  (unsigned int)g_embed_last_w,
			  (unsigned int)g_embed_last_h);
	SDL_SetWindowSize(window, g_embed_last_w, g_embed_last_h);

	/*
	 * Let mouse clicks, double-clicks, pointer motion and key events
	 * propagate up to the hosting Qt widget so UI controls, fullscreen
	 * hotkeys, double-click fullscreen and cursor visibility stay owned
	 * by the Control Hub.
	 */
	/* Keep pointer events on the child so the OSD card stays clickable
	 * inside the Hub viewport.  Keep keyboard focus with the Hub. */
	memset(&self_attr, 0, sizeof(self_attr));
	if (XGetWindowAttributes(dpy, sdl_xwin, &self_attr)) {
		long mask = self_attr.your_event_mask &
			    ~(KeyPressMask | KeyReleaseMask);
		XSelectInput(dpy, sdl_xwin, mask);
	}

	{
		XWMHints hints;
		memset(&hints, 0, sizeof(hints));
		hints.flags = InputHint;
		hints.input = False;
		XSetWMHints(dpy, sdl_xwin, &hints);
	}

	SDL_ShowWindow(window);
	XMoveResizeWindow(dpy, sdl_xwin, 0, 0,
			  (unsigned int)g_embed_last_w,
			  (unsigned int)g_embed_last_h);
	XMapRaised(dpy, sdl_xwin);
	XSync(dpy, False);
	XSetErrorHandler(old_handler);

	g_embed_last_sync_ms = now_ms();
	pr_info("Embedded SDL viewport (0x%lx) into parent X11 window 0x%lx (%dx%d)",
		(unsigned long)sdl_xwin, g_parent_winid,
		g_embed_last_w, g_embed_last_h);
	return true;
#else
	(void)window;
	return g_parent_winid == 0;
#endif
}

void embed_window_sync_size(SDL_Window *window)
{
#if defined(SDL_VIDEO_DRIVER_X11)
	SDL_SysWMinfo wminfo;
	Display *dpy;
	Window sdl_xwin;
	Window parent_xwin;
	XWindowAttributes attr;
	XWindowAttributes self_attr;
	int (*old_handler)(Display *, XErrorEvent *);
	uint64_t now;

	if (!window || !g_parent_winid || g_headless)
		return;

	now = now_ms();
	if (now - g_embed_last_sync_ms < 250)
		return;
	g_embed_last_sync_ms = now;

	SDL_VERSION(&wminfo.version);
	if (!SDL_GetWindowWMInfo(window, &wminfo) ||
	    wminfo.subsystem != SDL_SYSWM_X11)
		return;

	dpy = wminfo.info.x11.display;
	sdl_xwin = wminfo.info.x11.window;
	parent_xwin = (Window)g_parent_winid;

	old_handler = XSetErrorHandler(x11_ignore_error);
	memset(&attr, 0, sizeof(attr));
	if (XGetWindowAttributes(dpy, parent_xwin, &attr) &&
	    attr.width > 1 && attr.height > 1 &&
	    (g_embed_last_w == 0 || g_embed_last_h == 0 ||
	     abs(attr.width - g_embed_last_w) > 1 ||
	     abs(attr.height - g_embed_last_h) > 1)) {
		g_embed_last_w = attr.width;
		g_embed_last_h = attr.height;
		XMoveResizeWindow(dpy, sdl_xwin, 0, 0,
				  (unsigned int)attr.width,
				  (unsigned int)attr.height);
		SDL_SetWindowSize(window, attr.width, attr.height);
		memset(&self_attr, 0, sizeof(self_attr));
		if (XGetWindowAttributes(dpy, sdl_xwin, &self_attr) &&
		    self_attr.map_state != IsViewable)
			XMapRaised(dpy, sdl_xwin);
		XFlush(dpy);
	}
	XSetErrorHandler(old_handler);
#else
	(void)window;
#endif
}


int presentation_open(SDL_Window **window, SDL_Renderer **renderer,
			     SDL_Texture **texture,
			     unsigned int tex_w, unsigned int tex_h)
{
	const Uint32 base_flags = SDL_WINDOW_SHOWN | SDL_WINDOW_RESIZABLE;
	const Uint32 gl_flags = base_flags | SDL_WINDOW_OPENGL;
	bool want_vk = framegen_desired_driver() == PRESENT_DRIVER_VULKAN &&
		       !g_headless;
	Uint32 flags = base_flags;
	Uint32 renderer_flags = SDL_RENDERER_ACCELERATED;

	(void)tex_w;
	(void)tex_h;
	*texture = NULL;

	bool use_gl_vsync = g_vsync;

	if (want_vk) {
		(void)framegen_prepare_vulkan();
		SDL_SetHint(SDL_HINT_RENDER_DRIVER, "vulkan");
		/* Vulkan frame generation requires FIFO presentation (VSync) to pace frames into VBlanks. */
		SDL_SetHint(SDL_HINT_RENDER_VSYNC, "1");
		flags |= SDL_WINDOW_VULKAN;
		renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
	} else {
		SDL_SetHint(SDL_HINT_RENDER_DRIVER, "opengl");
		SDL_SetHint(SDL_HINT_RENDER_VSYNC, use_gl_vsync ? "1" : "0");
		flags |= SDL_WINDOW_OPENGL;
		if (use_gl_vsync)
			renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
	}

	if (framegen_create_window(window, flags) < 0 && want_vk) {
		pr_warn("Vulkan window creation failed; falling back to opengl");
		g_fg_fallback = true;
		want_vk = false;
		g_present_driver = PRESENT_DRIVER_OPENGL;
		SDL_SetHint(SDL_HINT_RENDER_DRIVER, "opengl");
		renderer_flags = SDL_RENDERER_ACCELERATED;
		if (g_vsync)
			renderer_flags |= SDL_RENDERER_PRESENTVSYNC;
		if (framegen_create_window(window, gl_flags) < 0)
			return -EIO;
	} else if (!*window) {
		return -EIO;
	}

	*renderer = SDL_CreateRenderer(*window, -1, renderer_flags);
	if (!*renderer && want_vk) {
		pr_warn("Vulkan renderer unavailable (%s); falling back to opengl",
			SDL_GetError());
		g_fg_fallback = true;
		SDL_DestroyWindow(*window);
		*window = NULL;
		SDL_SetHint(SDL_HINT_RENDER_DRIVER, "opengl");
		if (framegen_create_window(window, gl_flags) < 0)
			return -EIO;
		*renderer = SDL_CreateRenderer(*window, -1,
					       SDL_RENDERER_ACCELERATED);
	}
	if (!*renderer && g_vsync)
		*renderer = SDL_CreateRenderer(*window, -1,
					       SDL_RENDERER_ACCELERATED);
	if (!*renderer)
		*renderer = SDL_CreateRenderer(*window, -1, 0);
	if (!*renderer) {
		pr_err("SDL_CreateRenderer failed: %s", SDL_GetError());
		SDL_DestroyWindow(*window);
		*window = NULL;
		return -EIO;
	}

	/*
	 * Ensure the final X11 window owned by the renderer is reparented into
	 * the host container even if SDL_CreateRenderer recreated the window.
	 */
	if (g_parent_winid && !embed_window_attach(*window)) {
		SDL_DestroyRenderer(*renderer);
		*renderer = NULL;
		SDL_DestroyWindow(*window);
		*window = NULL;
		return -EIO;
	}

	if (want_vk && !g_fg_fallback) {
		SDL_RendererInfo info;

		/* A driver hint can silently degrade; verify it really is Vulkan. */
		if (SDL_GetRendererInfo(*renderer, &info) == 0 && info.name &&
		    !strstr(info.name, "vulkan")) {
			pr_warn("Renderer '%s' is not Vulkan; frame generation disabled",
				info.name);
			g_fg_fallback = true;
		}
	}

	if (want_vk && !g_fg_fallback) {
		g_present_driver = PRESENT_DRIVER_VULKAN;
		/* Vulkan frame generation requires FIFO presentation (VSync) to pace frames into VBlanks. */
		if (SDL_RenderSetVSync(*renderer, 1) < 0)
			pr_warn("Vulkan renderer rejected VSync; framegen pacing may jitter");
	} else {
		g_present_driver = PRESENT_DRIVER_OPENGL;
		if (SDL_RenderSetVSync(*renderer, use_gl_vsync ? 1 : 0) < 0 &&
		    use_gl_vsync) {
			pr_warn("VSync not available on this renderer; using present-on-new-frame pacing");
			g_vsync = false;
		}
	}

	pthread_mutex_lock(&g_framegen_lock);
	if (g_framegen)
		everlive_framegen_set_vulkan_active(g_framegen,
						 g_present_driver ==
						 PRESENT_DRIVER_VULKAN);
	pthread_mutex_unlock(&g_framegen_lock);

	quicknav_sync_cursor();
	return 0;
}

void presentation_destroy(SDL_Window **window, SDL_Renderer **renderer,
				 SDL_Texture **texture)
{
	if (*texture) {
		SDL_DestroyTexture(*texture);
		*texture = NULL;
	}
	if (*renderer) {
		SDL_DestroyRenderer(*renderer);
		*renderer = NULL;
	}
	if (*window) {
		SDL_DestroyWindow(*window);
		*window = NULL;
	}
	g_present_driver = PRESENT_DRIVER_OPENGL;
	pthread_mutex_lock(&g_framegen_lock);
	if (g_framegen)
		everlive_framegen_set_vulkan_active(g_framegen, false);
	pthread_mutex_unlock(&g_framegen_lock);
	if (!framegen_path_wanted())
		everlive_fg_update_pacer_hz(0.0);
}

/*
 * Switch the presentation layer between the interactive window and headless
 * operation without touching the DMA ring, the V4L2 sink or the audio path.
 *
 * The main loop owns window/renderer/texture, so the switch happens on that
 * thread and the render path can never observe a half-torn triple.  The SDL
 * video subsystem is never shut down once initialised: tearing it down would
 * drop the compositor connection and make a later switch fragile.
 */
void switch_output_mode(bool want_gaming, SDL_Window **window,
			       SDL_Renderer **renderer, SDL_Texture **texture,
			       struct standby_state *standby)
{
	if (want_gaming == !g_headless)
		return;		/* already in the requested mode */

	if (!want_gaming) {
		if (standby->texture) {
			SDL_DestroyTexture(standby->texture);
			standby->texture = NULL;
		}
		osd_destroy();
		help_destroy();
		presentation_destroy(window, renderer, texture);
		g_headless = true;
		printf("[MODE] Headless: DMA, V4L2 and audio keep running\n");
		fflush(stdout);
		return;
	}

	/*
	 * A process started with --headless never initialised SDL video, so do
	 * it on demand; the subsystem then stays up for later switches.
	 */
	if (g_parent_winid) {
		SDL_SetHint(SDL_HINT_VIDEODRIVER, "x11");
		(void)setenv("SDL_VIDEODRIVER", "x11", 1);
	}
	if (!SDL_WasInit(SDL_INIT_VIDEO) &&
	    SDL_InitSubSystem(SDL_INIT_VIDEO) < 0) {
		pr_warn("Mode switch: SDL video unavailable (%s)",
			SDL_GetError());
		return;
	}

	/*
	 * presentation_open() derives the renderer driver from g_headless and
	 * g_fg_fallback, so both must describe the TARGET mode before the window
	 * exists.  Leaving g_headless set made every Studio -> Gaming switch open
	 * an OpenGL window and silently lose lsfg-vk.  Resetting the fallback
	 * flag gives the fresh window a clean Vulkan attempt.
	 */
	g_headless = false;
	g_fg_fallback = false;
	if (presentation_open(window, renderer, texture, 0, 0) < 0) {
		pr_warn("Mode switch: presentation setup failed; staying headless");
		g_headless = true;
		return;
	}

	printf("[MODE] Gaming window opened; DMA ring untouched\n");
	fflush(stdout);
}

/*
 * Publish a coherent snapshot for the control socket.  Called once per second
 * from the stats block, so the control thread never takes a lock in the
 * render or DMA path.
 */

const char *colorspace_short(uint8_t colorspace)
{
	switch (colorspace) {
	case GC573_USER_COLORSPACE_RGB:
		return "RGB";
	case GC573_USER_COLORSPACE_YCBCR422:
		return "YUV422";
	case GC573_USER_COLORSPACE_YCBCR444:
		return "YUV444";
	case GC573_USER_COLORSPACE_YCBCR420:
		return "YUV420";
	default:
		return NULL;
	}
}

void sdl_present_active_frame(SDL_Window *window, SDL_Renderer *renderer,
			      SDL_Texture *texture, struct audio_stream *audio,
			      struct everlive_v4l2out *v4l2_sink,
			      const struct gc573_user_video_signal *current_sig,
			      uint32_t input_width, uint32_t input_height,
			      uint32_t input_rate_x100, uint32_t output_width,
			      uint32_t output_height, double displayed_fps,
			      float video_aspect, bool fg_live,
			      bool *have_frame)
{
	void *pixels = NULL;
	int ph;

	if (fg_live) {
		const uint8_t *fg_pixels = NULL;

		if (everlive_framegen_take(g_framegen, &fg_pixels)) {
			if (texture && output_width && output_height) {
				static uint64_t last_osd_update_us = 0;
				uint64_t now_osd_us = now_us();

				if (now_osd_us - last_osd_update_us >= 50000ULL) {
					char audio_text[64];
					const char *audio_desc =
						audio_osd_text(audio, audio_text,
							       sizeof(audio_text));

					last_osd_update_us = now_osd_us;
					osd_update(
						renderer, window,
						input_width, input_height,
						output_width, output_height,
						current_sig->interlaced,
						input_rate_x100,
						displayed_fps,
						audio_desc,
						audio->playback.channels ?
							audio->playback.channels : 2,
						audio->format_rate ?
							audio->format_rate : 48000,
						gc573_hdr_active() ?
						gc573_hdr_label() :
						NULL,
						colorspace_short(
							current_sig->colorspace));
				}
				if (SDL_UpdateTexture(texture, NULL,
						      fg_pixels,
						      output_width * 2) < 0) {
					static bool reported;

					if (!reported) {
						printf("[SDL-ERR] SDL_UpdateTexture failed: %s\n",
						       SDL_GetError());
						reported = true;
					}
				}
				render_frame(
					window, renderer, texture,
					aspect_ratio(g_aspect, video_aspect),
					output_width, output_height);
			}
			everlive_framegen_release(g_framegen);
		} else {
			(void)everlive_framegen_wait(g_framegen, 1500);
		}
	} else if (!g_headless) {
		ph = preview_take(&pixels);

		if (ph > 0) {
			*have_frame = true;
			osd_note_dma_age(g_preview.taken_age_us);
			if (v4l2_sink->path[0])
				v4l2_sink_write_guarded(
					v4l2_sink, pixels,
					g_preview.bytes, output_width,
					output_height);
			if (texture) {
				int uret = SDL_UpdateTexture(
					texture, NULL, pixels,
					output_width * 2);

				if (uret < 0) {
					static bool reported = false;

					if (!reported) {
						printf("[SDL-ERR] SDL_UpdateTexture failed: %s\n",
						       SDL_GetError());
						reported = true;
					}
				}
			}
			preview_release(ph);
		}

		if (texture && (*have_frame || (g_vsync && !framegen_path_wanted()))) {
			char audio_text[64];
			const char *audio_desc =
				audio_osd_text(audio, audio_text,
					       sizeof(audio_text));

			if (audio->streaming &&
			    __atomic_load_n(&g_audio_mute_flag,
					    __ATOMIC_RELAXED) &&
			    !strstr(audio_text, "(Muted)"))
				snprintf(audio_text + strlen(audio_text),
					 sizeof(audio_text) - strlen(audio_text),
					 " (Muted)");

			osd_update(renderer, window,
				   input_width, input_height,
				   output_width, output_height,
				   current_sig->interlaced,
				   input_rate_x100,
				   displayed_fps, audio_desc,
				   audio->playback.channels ?
					audio->playback.channels : 2,
				   audio->format_rate ?
					audio->format_rate : 48000,
				   gc573_hdr_active() ?
				   gc573_hdr_label() : NULL,
				   colorspace_short(current_sig->colorspace));
			render_frame(window, renderer, texture,
				     aspect_ratio(g_aspect, video_aspect),
				     (int)output_width,
				     (int)output_height);
		} else {
			SDL_Delay(1);
		}
	} else {
		if (!v4l2_pump_running()) {
			ph = preview_take(&pixels);
			if (ph > 0) {
				if (v4l2_sink->path[0])
					v4l2_sink_write_guarded(
						v4l2_sink, pixels,
						g_preview.bytes,
						output_width,
						output_height);
				preview_release(ph);
			}
		}
		SDL_Delay(1);
	}
}
