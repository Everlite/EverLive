/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * Shared Console Hub OSD renderer.
 *
 * The card deliberately mirrors the Hub's controls (chips, icon buttons and
 * typography) instead of drawing a separate "video" language.  Text and icons
 * are rasterised from the bundled Noto Sans and Font Awesome fonts.
 */

#include "everlive_osd.h"
#include "everlive_utf8.h"

#include <SDL_ttf.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define OSD_FONT_REGULAR "NotoSans-Regular.ttf"
#define OSD_FONT_SEMIBOLD "NotoSans-SemiBold.ttf"
#define OSD_FONT_EXTRABOLD "NotoSans-ExtraBold.ttf"
#define OSD_FONT_MONO "NotoSansMono-SemiBold.ttf"
#define OSD_FONT_ICONS "fa-solid-900.ttf"

static TTF_Font *g_font_regular;
static TTF_Font *g_font_semibold;
static TTF_Font *g_font_extrabold;
static TTF_Font *g_font_mono;
static TTF_Font *g_font_icons;
static bool g_available;
static bool g_initialised;
static char g_font_dir[512];

static float clamp_scale(float scale)
{
	if (scale < 0.60f)
		return 0.60f;
	if (scale > 2.00f)
		return 2.00f;
	return scale;
}

static int iscale(float value)
{
	return (int)lroundf(value);
}

/* Hub measurements are authored in interface pixels; the OSD applies the
 * shared overlay factor once so 720p lands on the Hub's own 36 px rhythm. */
static int uscale(float base, float unit)
{
	return iscale(base * unit);
}

static uint32_t surface_color(SDL_Surface *surface, uint32_t rgb, Uint8 alpha)
{
	return SDL_MapRGBA(surface->format,
			   (Uint8)((rgb >> 16) & 0xff),
			   (Uint8)((rgb >> 8) & 0xff),
			   (Uint8)(rgb & 0xff), alpha);
}

static inline float clamp01(float v)
{
	return v < 0.0f ? 0.0f : (v > 1.0f ? 1.0f : v);
}

static inline void blend_pixel_argb(Uint32 *dst, Uint8 sr, Uint8 sg, Uint8 sb,
				    Uint8 sa)
{
	Uint32 d;
	Uint8 da;
	Uint32 inv;
	Uint32 out_a;
	Uint8 dr;
	Uint8 dg;
	Uint8 db;
	Uint8 or_;
	Uint8 og;
	Uint8 ob;

	if (sa == 0)
		return;
	d = *dst;
	da = (Uint8)(d >> 24);
	if (sa == 255 || da == 0) {
		*dst = ((Uint32)sa << 24) | ((Uint32)sr << 16) |
		       ((Uint32)sg << 8) | (Uint32)sb;
		return;
	}
	inv = 255u - (Uint32)sa;
	out_a = (Uint32)sa + (((Uint32)da * inv + 127u) / 255u);
	if (out_a == 0) {
		*dst = 0;
		return;
	}
	dr = (Uint8)((d >> 16) & 0xffu);
	dg = (Uint8)((d >> 8) & 0xffu);
	db = (Uint8)(d & 0xffu);
	or_ = (Uint8)((((Uint32)sr * sa * 255u) + ((Uint32)dr * da * inv) +
		       out_a * 127u) / (out_a * 255u));
	og = (Uint8)((((Uint32)sg * sa * 255u) + ((Uint32)dg * da * inv) +
		      out_a * 127u) / (out_a * 255u));
	ob = (Uint8)((((Uint32)sb * sa * 255u) + ((Uint32)db * da * inv) +
		      out_a * 127u) / (out_a * 255u));
	*dst = (out_a << 24) | ((Uint32)or_ << 16) | ((Uint32)og << 8) |
	       (Uint32)ob;
}

static float sdf_rounded_box(float px, float py, float cx, float cy,
			     float hx, float hy, float rtl, float rtr,
			     float rbr, float rbl)
{
	float dx = px - cx;
	float dy = py - cy;
	float r = (dx < 0.0f) ? ((dy < 0.0f) ? rtl : rbl) :
				((dy < 0.0f) ? rtr : rbr);
	float qx = fabsf(dx) - hx + r;
	float qy = fabsf(dy) - hy + r;
	float mx = qx > 0.0f ? qx : 0.0f;
	float my = qy > 0.0f ? qy : 0.0f;
	float inside = qx > qy ? qx : qy;

	if (inside > 0.0f)
		inside = 0.0f;
	return sqrtf(mx * mx + my * my) + inside - r;
}

static float aa_coverage(float dist)
{
	float t = clamp01((0.625f - dist) / 1.25f);

	return t * t * (3.0f - 2.0f * t);
}

static void draw_rounded_box_corners(SDL_Surface *surface, int x, int y,
				     int w, int h, int rtl, int rtr,
				     int rbr, int rbl,
				     uint32_t fill_rgb, Uint8 fill_a,
				     float border_w, uint32_t border_rgb,
				     Uint8 border_a)
{
	int max_r;
	int inset;
	int x0, y0, x1, y1;
	int ix0 = 0, iy0 = 0, ix1 = 0, iy1 = 0;
	bool has_fast = false;
	bool has_border = border_w > 0.0f && border_a > 0;
	float cx, cy, hx, hy;
	Uint8 fr = (Uint8)((fill_rgb >> 16) & 0xffu);
	Uint8 fg = (Uint8)((fill_rgb >> 8) & 0xffu);
	Uint8 fb = (Uint8)(fill_rgb & 0xffu);
	Uint8 br = (Uint8)((border_rgb >> 16) & 0xffu);
	Uint8 bg = (Uint8)((border_rgb >> 8) & 0xffu);
	Uint8 bb = (Uint8)(border_rgb & 0xffu);
	int pitch_px;
	Uint32 *pixels;
	bool locked = false;

	if (!surface || w <= 0 || h <= 0)
		return;
	max_r = (w < h ? w : h) / 2;
	if (rtl < 0) rtl = 0; else if (rtl > max_r) rtl = max_r;
	if (rtr < 0) rtr = 0; else if (rtr > max_r) rtr = max_r;
	if (rbr < 0) rbr = 0; else if (rbr > max_r) rbr = max_r;
	if (rbl < 0) rbl = 0; else if (rbl > max_r) rbl = max_r;

	x0 = (x - 1) < 0 ? 0 : (x - 1);
	y0 = (y - 1) < 0 ? 0 : (y - 1);
	x1 = (x + w + 1) > surface->w ? surface->w : (x + w + 1);
	y1 = (y + h + 1) > surface->h ? surface->h : (y + h + 1);
	if (x0 >= x1 || y0 >= y1)
		return;

	inset = rtl;
	if (rtr > inset) inset = rtr;
	if (rbr > inset) inset = rbr;
	if (rbl > inset) inset = rbl;
	if (has_border)
		inset += (int)ceilf(border_w) + 2;
	else
		inset += 2;

	if (fill_a == 255 && w > inset * 2 && h > inset * 2) {
		ix0 = x + inset;
		iy0 = y + inset;
		ix1 = x + w - inset;
		iy1 = y + h - inset;
		if (ix0 < x0) ix0 = x0;
		if (iy0 < y0) iy0 = y0;
		if (ix1 > x1) ix1 = x1;
		if (iy1 > y1) iy1 = y1;
		if (ix0 < ix1 && iy0 < iy1) {
			SDL_Rect inner = { ix0, iy0, ix1 - ix0, iy1 - iy0 };

			SDL_FillRect(surface, &inner,
				     surface_color(surface, fill_rgb, 255));
			has_fast = true;
		}
	}

	if (SDL_MUSTLOCK(surface)) {
		if (SDL_LockSurface(surface) == 0)
			locked = true;
		else
			return;
	}
	cx = (float)x + (float)w * 0.5f;
	cy = (float)y + (float)h * 0.5f;
	hx = (float)w * 0.5f;
	hy = (float)h * 0.5f;
	pixels = (Uint32 *)surface->pixels;
	pitch_px = surface->pitch / 4;

	for (int iy = y0; iy < y1; iy++) {
		Uint32 *row = pixels + iy * pitch_px;
		float py = (float)iy + 0.5f;

		for (int ix = x0; ix < x1; ix++) {
			float dist;
			float outer_cov;

			if (has_fast && ix >= ix0 && ix < ix1 &&
			    iy >= iy0 && iy < iy1)
				continue;
			dist = sdf_rounded_box((float)ix + 0.5f, py,
					       cx, cy, hx, hy,
					       (float)rtl, (float)rtr,
					       (float)rbr, (float)rbl);
			outer_cov = aa_coverage(dist);
			if (outer_cov <= 0.0f)
				continue;
			if (has_border) {
				float inner_cov = aa_coverage(dist + border_w);
				float wf = inner_cov * ((float)fill_a / 255.0f);
				float wb = (outer_cov - inner_cov) *
					   ((float)border_a / 255.0f);
				float oa = wf + wb;

				if (oa <= 0.0f)
					continue;
				Uint8 sa = (Uint8)lroundf(clamp01(oa) * 255.0f);
				Uint8 sr = (Uint8)lroundf(((float)fr * wf +
							   (float)br * wb) / oa);
				Uint8 sg = (Uint8)lroundf(((float)fg * wf +
							   (float)bg * wb) / oa);
				Uint8 sb = (Uint8)lroundf(((float)fb * wf +
							   (float)bb * wb) / oa);
				blend_pixel_argb(&row[ix], sr, sg, sb, sa);
			} else if (fill_a > 0) {
				Uint8 sa = (Uint8)lroundf((float)fill_a * outer_cov);

				blend_pixel_argb(&row[ix], fr, fg, fb, sa);
			}
		}
	}
	if (locked)
		SDL_UnlockSurface(surface);
}

static void draw_rounded_box(SDL_Surface *surface, int x, int y, int w, int h,
			     int radius, uint32_t fill_rgb, Uint8 fill_a,
			     float border_w, uint32_t border_rgb,
			     Uint8 border_a)
{
	draw_rounded_box_corners(surface, x, y, w, h,
				 radius, radius, radius, radius,
				 fill_rgb, fill_a, border_w, border_rgb,
				 border_a);
}

static void fill_circle_aa(SDL_Surface *surface, float cx, float cy,
			   float radius, uint32_t rgb, Uint8 alpha)
{
	int x0, y0, x1, y1;
	int pitch_px;
	Uint32 *pixels;
	Uint8 sr = (Uint8)((rgb >> 16) & 0xffu);
	Uint8 sg = (Uint8)((rgb >> 8) & 0xffu);
	Uint8 sb = (Uint8)(rgb & 0xffu);
	bool locked = false;

	if (!surface || radius <= 0.0f || alpha == 0)
		return;
	x0 = (int)floorf(cx - radius - 2.0f);
	y0 = (int)floorf(cy - radius - 2.0f);
	x1 = (int)ceilf(cx + radius + 2.0f);
	y1 = (int)ceilf(cy + radius + 2.0f);
	if (x0 < 0) x0 = 0;
	if (y0 < 0) y0 = 0;
	if (x1 > surface->w) x1 = surface->w;
	if (y1 > surface->h) y1 = surface->h;
	if (x0 >= x1 || y0 >= y1)
		return;

	if (SDL_MUSTLOCK(surface)) {
		if (SDL_LockSurface(surface) == 0)
			locked = true;
		else
			return;
	}
	pixels = (Uint32 *)surface->pixels;
	pitch_px = surface->pitch / 4;
	for (int iy = y0; iy < y1; iy++) {
		Uint32 *row = pixels + iy * pitch_px;
		float dy = ((float)iy + 0.5f) - cy;

		for (int ix = x0; ix < x1; ix++) {
			float dx = ((float)ix + 0.5f) - cx;
			float dist = sqrtf(dx * dx + dy * dy) - radius;
			float cov = aa_coverage(dist);

			if (cov <= 0.0f)
				continue;
			blend_pixel_argb(&row[ix], sr, sg, sb,
					 (Uint8)lroundf((float)alpha * cov));
		}
	}
	if (locked)
		SDL_UnlockSurface(surface);
}

static void blit_surface(SDL_Surface *dst, SDL_Surface *src, int x, int y)
{
	SDL_Rect pos = { x, y, 0, 0 };

	if (!dst || !src)
		return;
	SDL_SetSurfaceBlendMode(src, SDL_BLENDMODE_BLEND);
	SDL_BlitSurface(src, NULL, dst, &pos);
	SDL_FreeSurface(src);
}

static SDL_Surface *render_text(const char *text, TTF_Font *font, int size,
				uint32_t rgb, Uint8 alpha)
{
	SDL_Color color = {
		(Uint8)((rgb >> 16) & 0xff),
		(Uint8)((rgb >> 8) & 0xff),
		(Uint8)(rgb & 0xff),
		alpha,
	};

	if (!text || !*text || !font)
		return NULL;
	if (TTF_SetFontSize(font, size) < 0)
		return NULL;
	return TTF_RenderUTF8_Blended(font, text, color);
}

static SDL_Surface *render_glyph(uint32_t codepoint, int size, uint32_t rgb,
				 Uint8 alpha)
{
	SDL_Color color = {
		(Uint8)((rgb >> 16) & 0xff),
		(Uint8)((rgb >> 8) & 0xff),
		(Uint8)(rgb & 0xff),
		alpha,
	};

	if (!g_font_icons || TTF_SetFontSize(g_font_icons, size) < 0)
		return NULL;
	return TTF_RenderGlyph32_Blended(g_font_icons, codepoint, color);
}

static int text_width(const char *text, TTF_Font *font, int size)
{
	int w = 0;
	int h = 0;

	if (!text || !*text || !font)
		return 0;
	if (TTF_SetFontSize(font, size) < 0)
		return 0;
	if (TTF_SizeUTF8(font, text, &w, &h) < 0)
		return 0;
	return w;
}

static int text_height(TTF_Font *font, int size)
{
	if (!font || TTF_SetFontSize(font, size) < 0)
		return size;
	return TTF_FontHeight(font);
}

static int glyph_width(uint32_t codepoint, int size)
{
	int minx = 0, maxx = 0, miny = 0, maxy = 0, advance = 0;

	if (!g_font_icons || TTF_SetFontSize(g_font_icons, size) < 0)
		return size;
	if (TTF_GlyphMetrics32(g_font_icons, codepoint, &minx, &maxx,
			       &miny, &maxy, &advance) < 0)
		return size;
	(void)miny;
	(void)maxy;
	return maxx > minx ? maxx - minx : advance;
}

static void draw_text(SDL_Surface *surface, const char *text, TTF_Font *font,
		      int size, int x, int y, uint32_t rgb, Uint8 alpha,
		      int *out_w)
{
	SDL_Surface *rendered = render_text(text, font, size, rgb, alpha);

	if (!rendered) {
		if (out_w)
			*out_w = 0;
		return;
	}
	if (out_w)
		*out_w = rendered->w;
	blit_surface(surface, rendered, x, y);
}

static int text_width_tracked(const char *text, TTF_Font *font, int size,
			      int tracking)
{
	int width = 0;
	bool first = true;
	const char *p = text;

	if (!text || !*text || !font)
		return 0;
	while (*p) {
		char glyph[5] = { 0 };
		size_t n = everlive_utf8_next(p);

		if (n == 0)
			break;
		memcpy(glyph, p, n);
		if (!first)
			width += tracking;
		width += text_width(glyph, font, size);
		first = false;
		p += n;
	}
	return width;
}

static void draw_text_tracked(SDL_Surface *surface, const char *text,
			      TTF_Font *font, int size, int x, int y,
			      uint32_t rgb, Uint8 alpha, int tracking,
			      int *out_w)
{
	const char *p = text;

	if (out_w)
		*out_w = 0;
	if (!text || !*text || !font)
		return;
	while (*p) {
		char glyph[5] = { 0 };
		size_t n = everlive_utf8_next(p);
		int w = 0;

		if (n == 0)
			break;
		memcpy(glyph, p, n);
		draw_text(surface, glyph, font, size, x, y, rgb, alpha, &w);
		x += w + tracking;
		if (out_w)
			*out_w += w + tracking;
		p += n;
	}
	if (out_w && *out_w > 0)
		*out_w -= tracking;
}

static void elide_text(const char *text, TTF_Font *font, int size,
		       int max_width, char *out, size_t out_size)
{
	static const char ellipsis[] = "\xE2\x80\xA6";
	size_t len;
	int ellipsis_w;

	if (!out || out_size == 0)
		return;
	if (!text) {
		out[0] = '\0';
		return;
	}
	snprintf(out, out_size, "%s", text);
	if (max_width <= 0 || text_width(out, font, size) <= max_width)
		return;

	ellipsis_w = text_width(ellipsis, font, size);
	len = strlen(out);
	while (len > 0) {
		len = everlive_utf8_prev(out, len);
		out[len] = '\0';
		if (text_width(out, font, size) + ellipsis_w <= max_width) {
			if (strlen(out) + sizeof(ellipsis) <= out_size)
				strcat(out, ellipsis);
			return;
		}
	}
	out[0] = '\0';
}

static void draw_glyph(SDL_Surface *surface, uint32_t codepoint, int size,
		       int x, int y, uint32_t rgb, Uint8 alpha)
{
	SDL_Surface *rendered = render_glyph(codepoint, size, rgb, alpha);

	if (rendered)
		blit_surface(surface, rendered, x, y);
}

static void draw_chip(SDL_Surface *surface, int x, int y, int w, int h,
		      int radius, uint32_t fill, uint32_t border)
{
	draw_rounded_box(surface, x, y, w, h, radius,
			 fill, 255, 1.0f, border, 255);
}

static void draw_icon_button(SDL_Surface *surface, int x, int y, int size,
			     int radius, uint32_t glyph, int glyph_size,
			     uint32_t fill, uint32_t border, uint32_t color,
			     bool filled, bool hovered)
{
	SDL_Surface *rendered;

	if (filled) {
		draw_chip(surface, x, y, size, size, radius, fill, border);
	} else if (hovered) {
		draw_chip(surface, x, y, size, size, radius,
			  EVERLIVE_OSD_HOVER_BG, EVERLIVE_OSD_HOVER_BORDER);
	}
	rendered = render_glyph(glyph, glyph_size, color, 255);
	if (rendered)
		blit_surface(surface, rendered,
			     x + (size - rendered->w) / 2,
			     y + (size - rendered->h) / 2);
}

static bool snapshot_hover(const struct everlive_osd_snapshot *snap,
			   enum everlive_osd_action action)
{
	return snap && snap->hover_action == action;
}

static const char *action_label(enum everlive_osd_action action)
{
	switch (action) {
	case EVERLIVE_OSD_ACTION_CARD:
		return "Switch Card";
	case EVERLIVE_OSD_ACTION_INPUT_1:
		return "HDMI 1";
	case EVERLIVE_OSD_ACTION_INPUT_2:
		return "HDMI 2";
	case EVERLIVE_OSD_ACTION_ASPECT:
		return "Aspect";
	case EVERLIVE_OSD_ACTION_SCALE:
		return "Scale";
	case EVERLIVE_OSD_ACTION_PIP:
		return "Picture-in-Picture";
	case EVERLIVE_OSD_ACTION_VOLUME:
		return "Volume";
	case EVERLIVE_OSD_ACTION_MUTE:
		return "Mute";
	case EVERLIVE_OSD_ACTION_FULLSCREEN:
		return "Fullscreen";
	case EVERLIVE_OSD_ACTION_RECORD:
		return "Record";
	case EVERLIVE_OSD_ACTION_STATS:
		return "Performance Stats";
	case EVERLIVE_OSD_ACTION_HIDE:
		return "Hide overlay";
	case EVERLIVE_OSD_ACTION_STATS_CLOSE:
		return "Close Stats";
	default:
		return NULL;
	}
}

static const char *action_shortcut(enum everlive_osd_action action)
{
	switch (action) {
	case EVERLIVE_OSD_ACTION_CARD:
		return NULL;
	case EVERLIVE_OSD_ACTION_INPUT_1:
		return "1";
	case EVERLIVE_OSD_ACTION_INPUT_2:
		return "2";
	case EVERLIVE_OSD_ACTION_ASPECT:
		return "A";
	case EVERLIVE_OSD_ACTION_SCALE:
		return "L";
	case EVERLIVE_OSD_ACTION_PIP:
		return "P";
	case EVERLIVE_OSD_ACTION_VOLUME:
		return "Up / Down";
	case EVERLIVE_OSD_ACTION_MUTE:
		return "M";
	case EVERLIVE_OSD_ACTION_FULLSCREEN:
		return "F";
	case EVERLIVE_OSD_ACTION_RECORD:
		return "Ctrl+R";
	case EVERLIVE_OSD_ACTION_STATS:
		return "Tab / I";
	case EVERLIVE_OSD_ACTION_HIDE:
		return "Alt+Z";
	case EVERLIVE_OSD_ACTION_STATS_CLOSE:
		return "Tab / I";
	default:
		return NULL;
	}
}

static const char *action_detail(const struct everlive_osd_card *card,
				 enum everlive_osd_action action)
{
	static const char *const aspects[] = {
		"Auto", "16:9", "4:3", "Stretch"
	};
	int aspect;

	switch (action) {
	case EVERLIVE_OSD_ACTION_INPUT_1:
		return card->input_index == 0 ? "Active" : NULL;
	case EVERLIVE_OSD_ACTION_INPUT_2:
		return card->input_index == 1 ? "Active" : NULL;
	case EVERLIVE_OSD_ACTION_ASPECT:
		aspect = card->aspect_index;
		if (aspect < 0 || aspect > 3)
			aspect = 0;
		return aspects[aspect];
	case EVERLIVE_OSD_ACTION_SCALE:
		return card->scale_integer ? "Integer" : "Bilinear";
	default:
		return NULL;
	}
}

static bool file_exists(const char *path)
{
	return path && *path && access(path, R_OK) == 0;
}

static bool font_path(char *out, size_t size, const char *dir,
		      const char *name)
{
	if (!dir || !*dir)
		return false;
	if (snprintf(out, size, "%s/%s", dir, name) >= (int)size)
		return false;
	return file_exists(out);
}

static const char *font_directory(void)
{
	static const char *const candidates[] = {
		"tools/everlive/fonts",
		"../everlive/fonts",
		"/usr/local/lib/everlive/tools/everlive/fonts",
		"/usr/lib/everlive/tools/everlive/fonts",
		"/usr/share/everlive/fonts",
		NULL,
	};
	const char *env = getenv("EVERLIVE_FONT_DIR");
	char base[512];

	if (env && file_exists(env)) {
		snprintf(g_font_dir, sizeof(g_font_dir), "%s", env);
		return g_font_dir;
	}
	for (size_t i = 0; candidates[i]; i++) {
		if (file_exists(candidates[i])) {
			snprintf(g_font_dir, sizeof(g_font_dir), "%s",
				 candidates[i]);
			return g_font_dir;
		}
	}
	{
		const char *base_path = SDL_GetBasePath();

		if (base_path) {
			snprintf(base, sizeof(base), "%s../everlive/fonts",
				 base_path);
			if (file_exists(base)) {
				snprintf(g_font_dir, sizeof(g_font_dir), "%s",
					 base);
				return g_font_dir;
			}
		}
	}
	return NULL;
}

void everlive_osd_set_font_dir(const char *dir)
{
	if (dir && *dir)
		snprintf(g_font_dir, sizeof(g_font_dir), "%s", dir);
}

int everlive_osd_init(void)
{
	const char *dir;
	char path[768];

	if (g_initialised)
		return g_available ? 0 : -1;
	g_initialised = true;

	if (TTF_Init() < 0) {
		fprintf(stderr, "[OSD] SDL_ttf init failed: %s\n", TTF_GetError());
		return -1;
	}
	dir = g_font_dir[0] ? g_font_dir : font_directory();
	if (!dir) {
		fprintf(stderr, "[OSD] Font directory not found; using bitmap OSD\n");
		return -1;
	}
	if (!font_path(path, sizeof(path), dir, OSD_FONT_REGULAR) ||
	    !(g_font_regular = TTF_OpenFont(path, 32))) { // NOLINT(bugprone-assignment-in-if-condition) -- P2-3 / #103: intentional.
		fprintf(stderr, "[OSD] Cannot open %s/%s\n", dir,
			OSD_FONT_REGULAR);
		return -1;
	}
	if (!font_path(path, sizeof(path), dir, OSD_FONT_SEMIBOLD) ||
	    !(g_font_semibold = TTF_OpenFont(path, 32))) { // NOLINT(bugprone-assignment-in-if-condition) -- P2-3 / #103: intentional.
		fprintf(stderr, "[OSD] Cannot open %s/%s\n", dir,
			OSD_FONT_SEMIBOLD);
		return -1;
	}
	if (!font_path(path, sizeof(path), dir, OSD_FONT_ICONS) ||
	    !(g_font_icons = TTF_OpenFont(path, 32))) { // NOLINT(bugprone-assignment-in-if-condition) -- P2-3 / #103: intentional.
		fprintf(stderr, "[OSD] Cannot open %s/%s\n", dir,
			OSD_FONT_ICONS);
		return -1;
	}
	/* ExtraBold and Mono were added with the Hub-parity refresh.  Keep old
	 * installs working by falling back to the two original faces. */
	if (font_path(path, sizeof(path), dir, OSD_FONT_EXTRABOLD))
		g_font_extrabold = TTF_OpenFont(path, 32);
	if (font_path(path, sizeof(path), dir, OSD_FONT_MONO))
		g_font_mono = TTF_OpenFont(path, 32);
	if (!g_font_extrabold)
		g_font_extrabold = g_font_semibold;
	if (!g_font_mono)
		g_font_mono = g_font_regular;

	TTF_SetFontHinting(g_font_regular, TTF_HINTING_LIGHT);
	TTF_SetFontHinting(g_font_semibold, TTF_HINTING_LIGHT);
	TTF_SetFontHinting(g_font_extrabold, TTF_HINTING_LIGHT);
	TTF_SetFontHinting(g_font_mono, TTF_HINTING_LIGHT);
	TTF_SetFontHinting(g_font_icons, TTF_HINTING_LIGHT);
	g_available = true;
	return 0;
}

bool everlive_osd_available(void)
{
	return g_available;
}

void everlive_osd_shutdown(void)
{
	if (g_font_regular)
		TTF_CloseFont(g_font_regular);
	if (g_font_semibold)
		TTF_CloseFont(g_font_semibold);
	if (g_font_extrabold && g_font_extrabold != g_font_semibold)
		TTF_CloseFont(g_font_extrabold);
	if (g_font_mono && g_font_mono != g_font_regular)
		TTF_CloseFont(g_font_mono);
	if (g_font_icons)
		TTF_CloseFont(g_font_icons);
	g_font_regular = NULL;
	g_font_semibold = NULL;
	g_font_extrabold = NULL;
	g_font_mono = NULL;
	g_font_icons = NULL;
	g_available = false;
	if (g_initialised)
		TTF_Quit();
	g_initialised = false;
}

bool everlive_osd_build_toast(SDL_Renderer *renderer, const char *text,
			      enum everlive_osd_tone tone, int viewport_h,
			      SDL_Texture **texture, int *width, int *height,
			      int *scale_out)
{
	SDL_Surface *surface;
	SDL_Texture *built;
	float s = clamp_scale((float)viewport_h / 1080.0f);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int font_size = uscale(EVERLIVE_OSD_TOAST_SIZE, u);
	int pad_x = uscale(EVERLIVE_OSD_TOAST_PAD_X, u);
	int gap = uscale(EVERLIVE_OSD_GAP, u);
	int dot = uscale(EVERLIVE_OSD_TOAST_DOT, u);
	int radius = uscale(EVERLIVE_OSD_RADIUS_TOAST, u);
	int surf_pad = 1;
	int text_w;
	int text_h;
	int w;
	int h;
	int surf_w;
	int surf_h;
	uint32_t bg;
	uint32_t border_color;
	uint32_t fg;

	if (!renderer || !texture || !g_available || !text || !*text)
		return false;
	if (font_size < 11)
		font_size = 11;
	if (pad_x < 8)
		pad_x = 8;
	if (gap < 6)
		gap = 6;
	if (dot < 5)
		dot = 5;
	if (radius < 4)
		radius = 4;
	switch (tone) {
	case EVERLIVE_OSD_TONE_MINT:
		bg = EVERLIVE_OSD_MINT_BG;
		border_color = EVERLIVE_OSD_MINT_BORDER;
		fg = EVERLIVE_OSD_MINT;
		break;
	case EVERLIVE_OSD_TONE_WARN:
		bg = EVERLIVE_OSD_WARN_BG;
		border_color = EVERLIVE_OSD_WARN_BORDER;
		fg = EVERLIVE_OSD_WARN;
		break;
	case EVERLIVE_OSD_TONE_DANGER:
		bg = EVERLIVE_OSD_DANGER_BG;
		border_color = EVERLIVE_OSD_DANGER_BORDER;
		fg = EVERLIVE_OSD_DANGER;
		break;
	case EVERLIVE_OSD_TONE_NEUTRAL:
	default:
		bg = EVERLIVE_OSD_CHIP_BG;
		border_color = EVERLIVE_OSD_CHIP_BORDER;
		fg = EVERLIVE_OSD_TEXT_MUTED;
		break;
	}
	text_w = text_width(text, g_font_semibold, font_size);
	text_h = text_height(g_font_semibold, font_size);
	w = pad_x * 2 + dot + gap + text_w;
	h = uscale(EVERLIVE_OSD_TOAST_H, u);
	if (h < text_h + pad_x)
		h = text_h + pad_x;
	if (w < 1 || h < 1)
		return false;

	surf_w = w + surf_pad * 2;
	surf_h = h + surf_pad * 2;
	surface = SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;
	SDL_FillRect(surface, NULL, 0);
	draw_rounded_box(surface, surf_pad, surf_pad, w, h, radius,
			 bg, 255, 1.0f, border_color, 255);
	fill_circle_aa(surface, (float)(surf_pad + pad_x) + (float)dot * 0.5f,
		       (float)surf_pad + (float)h * 0.5f,
		       (float)dot * 0.5f, fg, 255);
	draw_text(surface, text, g_font_semibold, font_size,
		  surf_pad + pad_x + dot + gap,
		  surf_pad + (h - text_h) / 2, fg, 255, NULL);

	built = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!built)
		return false;
	SDL_SetTextureBlendMode(built, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(built, SDL_ScaleModeLinear);
	if (*texture)
		SDL_DestroyTexture(*texture);
	*texture = built;
	if (width)
		*width = surf_w;
	if (height)
		*height = surf_h;
	if (scale_out)
		*scale_out = (int)(s * 1000.0f + 0.5f);
	return true;
}

void everlive_osd_destroy_card(struct everlive_osd_card *card)
{
	if (!card)
		return;
	if (card->texture)
		SDL_DestroyTexture(card->texture);
	if (card->tooltip)
		SDL_DestroyTexture(card->tooltip);
	if (card->details)
		SDL_DestroyTexture(card->details);
	card->texture = NULL;
	card->tooltip = NULL;
	card->details = NULL;
	card->width = 0;
	card->height = 0;
	card->tooltip_width = 0;
	card->tooltip_height = 0;
	card->tooltip_action = EVERLIVE_OSD_ACTION_NONE;
	card->tooltip_scale = 0.0f;
	card->tooltip_key[0] = '\0';
	card->details_width = 0;
	card->details_height = 0;
	card->details_scale = 0.0f;
	card->details_text[0] = '\0';
	card->details_key[0] = '\0';
	card->scale = 0.0f;
	card->hit_count = 0;
	card->cache_key[0] = '\0';
}

void everlive_osd_destroy_popup(struct everlive_osd_popup *popup)
{
	if (!popup)
		return;
	if (popup->texture)
		SDL_DestroyTexture(popup->texture);
	popup->texture = NULL;
	popup->width = 0;
	popup->height = 0;
	popup->kind = EVERLIVE_OSD_POPUP_NONE;
	popup->card_row_count = 0;
	memset(&popup->volume_mute_rect, 0, sizeof(popup->volume_mute_rect));
	memset(popup->card_rows, 0, sizeof(popup->card_rows));
}

static void add_hit(struct everlive_osd_card *card, SDL_Rect rect,
		    enum everlive_osd_action action)
{
	if (card->hit_count >= (int)SDL_arraysize(card->hits))
		return;
	card->hits[card->hit_count].rect = rect;
	card->hits[card->hit_count].action = action;
	card->hit_count++;
}

bool everlive_osd_build_card(SDL_Renderer *renderer,
			     const struct everlive_osd_snapshot *snap,
			     float scale, int viewport_w, int viewport_h,
			     struct everlive_osd_card *out)
{
	char key[768];
	SDL_Surface *surface;
	SDL_Texture *texture;
	Uint32 bg_color;
	Uint32 card_border;
	Uint32 divider_color;
	float s = clamp_scale(scale);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int title_size;
	int label_size;
	int icon_size;
	int chevron_size;
	int pad_x;
	int pad_y;
	int gap;
	int left_gap;
	int div_pad;
	int right_gap;
	int control_h;
	int control_pad;
	int control_gap;
	int radius_card;
	int radius_group;
	int radius_control;
	int title_tracking;
	int dot_size;
	int divider_w;
	int title_h;
	int title_w;
	int input_seg_w = 0;
	int input_group_w = 0;
	int seg_pad;
	int seg_gap;
	int radius_seg;
	int vol_mute_btn;
	int vol_track_w;
	int vol_gap;
	int vol_pad_r;
	int vol_label_size;
	int vol_label_w;
	int vol_pill_w;
	int aspect_w;
	int scale_w;
	int icon_count;
	int icons_w;
	int info_w;
	int content_w;
	int width;
	int height;
	int max_width;
	int x;
	int icon_x;
	int text_x;
	int text_y;
	int title_x;
	int title_y;
	int control_y;
	int hover;
	int input_index;
	int aspect_index;
	int vol_pct;
	bool scale_integer;
	bool signal_live;
	bool audio_muted;
	const char *title = snap && snap->title ? snap->title : "";
	bool show_input = snap && snap->show_input;

	if (!renderer || !out || !g_available)
		return false;
	if (viewport_w <= 0 || viewport_h <= 0)
		return false;

	input_index = show_input && snap && snap->input_index == 1 ? 1 : 0;
	aspect_index = snap ? snap->aspect_index : 0;
	if (aspect_index < 0 || aspect_index > 3)
		aspect_index = 0;
	scale_integer = snap && snap->scale_integer;
	signal_live = snap && snap->signal_live;
	vol_pct = snap ? snap->volume_pct : 100;
	if (vol_pct < 0)
		vol_pct = 0;
	if (vol_pct > EVERLIVE_OSD_VOLUME_MAX)
		vol_pct = EVERLIVE_OSD_VOLUME_MAX;
	audio_muted = snap && (snap->muted || vol_pct <= 0);

	snprintf(out->details_text, sizeof(out->details_text), "%s",
		 snap && snap->details ? snap->details : "");
	out->input_index = input_index;
	out->aspect_index = aspect_index;
	out->scale_integer = scale_integer;
	memset(&out->volume_track, 0, sizeof(out->volume_track));

	hover = snap ? snap->hover_action : 0;
	if (hover == EVERLIVE_OSD_ACTION_INFO)
		hover = EVERLIVE_OSD_ACTION_NONE;

	snprintf(key, sizeof(key),
		 "%s|%d|%d|%d|%d|%d|%d|%d|%d|%d|%d|%d|%d|%d|%d|%.3f|%dx%d",
		 title, input_index, aspect_index, scale_integer ? 1 : 0,
		 signal_live ? 1 : 0, show_input, snap && snap->pip,
		 audio_muted ? 1 : 0, vol_pct, snap && snap->fullscreen,
		 snap && snap->recording, snap && snap->stats_active,
		 snap ? snap->card_count : 0,
		 snap ? snap->active_card_index : -1,
		 hover, s, viewport_w, viewport_h);
	if (out->texture && out->scale == s && out->viewport_w == viewport_w &&
	    out->viewport_h == viewport_h && strcmp(out->cache_key, key) == 0)
		return true;

	out->hit_count = 0;

	title_size = uscale(EVERLIVE_OSD_TITLE_SIZE, u);
	label_size = uscale(EVERLIVE_OSD_LABEL_SIZE, u);
	icon_size = uscale(EVERLIVE_OSD_ICON_SIZE, u);
	chevron_size = uscale(EVERLIVE_OSD_CHEVRON_SIZE, u);
	pad_x = uscale(EVERLIVE_OSD_BAR_PAD_X, u);
	pad_y = uscale(EVERLIVE_OSD_BAR_PAD_Y, u);
	gap = uscale(EVERLIVE_OSD_GAP, u);
	left_gap = uscale(8.0f, u);
	div_pad = uscale(10.0f, u);
	right_gap = uscale(6.0f, u);
	control_h = uscale(EVERLIVE_OSD_CONTROL_H, u);
	control_pad = uscale(EVERLIVE_OSD_CONTROL_PAD_X, u);
	control_gap = uscale(EVERLIVE_OSD_CONTROL_GAP, u);
	radius_card = uscale(EVERLIVE_OSD_RADIUS_CARD, u);
	radius_group = uscale(EVERLIVE_OSD_RADIUS_GROUP, u);
	radius_control = uscale(EVERLIVE_OSD_RADIUS_CONTROL, u);
	title_tracking = uscale(EVERLIVE_OSD_TITLE_TRACKING, u);
	dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
	divider_w = uscale(EVERLIVE_OSD_DIVIDER_W, u);
	if (title_size < 12)
		title_size = 12;
	if (label_size < 11)
		label_size = 11;
	if (icon_size < 12)
		icon_size = 12;
	if (chevron_size < 9)
		chevron_size = 9;
	if (pad_x < 10)
		pad_x = 10;
	if (pad_y < 8)
		pad_y = 8;
	if (gap < 6)
		gap = 6;
	if (left_gap < 6)
		left_gap = 6;
	if (div_pad < 8)
		div_pad = 8;
	if (right_gap < 5)
		right_gap = 5;
	if (control_h < 26)
		control_h = 26;
	if (control_pad < 8)
		control_pad = 8;
	if (control_gap < 5)
		control_gap = 5;
	if (radius_card < 6)
		radius_card = 6;
	if (radius_group < 3)
		radius_group = 3;
	if (radius_control < 4)
		radius_control = 4;
	if (dot_size < 5)
		dot_size = 5;
	if (divider_w < 1)
		divider_w = 1;

	title_h = text_height(g_font_extrabold, title_size);
	title_w = text_width_tracked(title, g_font_extrabold, title_size,
				     title_tracking);
	seg_pad = uscale(3.0f, u);
	if (seg_pad < 2)
		seg_pad = 2;
	seg_gap = uscale(4.0f, u);
	if (seg_gap < 3)
		seg_gap = 3;
	{
		int min_seg_r = uscale(4.0f, u);

		if (min_seg_r < 3)
			min_seg_r = 3;
		radius_seg = radius_control - seg_pad;
		if (radius_seg < min_seg_r)
			radius_seg = min_seg_r;
	}

	if (show_input) {
		int w1 = text_width("HDMI 1", g_font_semibold, label_size);
		int w2 = text_width("HDMI 2", g_font_semibold, label_size);
		int label_w = w1 > w2 ? w1 : w2;

		input_seg_w = control_pad * 2 + label_w;
		input_group_w = seg_pad * 2 + input_seg_w * 2 + seg_gap;
	}
	{
		int icon_w = glyph_width(EVERLIVE_OSD_ICON_EXPAND, icon_size);
		int label_w = text_width("Stretch", g_font_semibold, label_size);

		aspect_w = control_pad * 2 + icon_w + control_gap + label_w +
			   control_gap + chevron_size;
	}
	{
		int icon_w = glyph_width(EVERLIVE_OSD_ICON_TABLE_CELLS, icon_size);
		int label_w = text_width("Bilinear", g_font_semibold, label_size);

		scale_w = control_pad * 2 + icon_w + control_gap + label_w;
	}
	vol_mute_btn = control_h - seg_pad * 2;
	if (vol_mute_btn < 20)
		vol_mute_btn = 20;
	vol_track_w = uscale(58.0f, u);
	if (vol_track_w < 44)
		vol_track_w = 44;
	vol_gap = uscale(6.0f, u);
	if (vol_gap < 5)
		vol_gap = 5;
	vol_pad_r = uscale(10.0f, u);
	if (vol_pad_r < 8)
		vol_pad_r = 8;
	vol_label_size = uscale(12.0f, u);
	if (vol_label_size < 10)
		vol_label_size = 10;
	{
		int w_pct = text_width("100%", g_font_mono, vol_label_size);
		int w_mute = text_width("Mute", g_font_mono, vol_label_size);

		vol_label_w = w_pct > w_mute ? w_pct : w_mute;
	}
	vol_pill_w = seg_pad + vol_mute_btn + vol_gap + vol_track_w +
		     vol_gap + vol_label_w + vol_pad_r;

	icon_count = 4 + (show_input ? 1 : 0);
	icons_w = icon_count * control_h + icon_count * right_gap + vol_pill_w;

	info_w = control_pad + dot_size + gap + title_w + control_gap +
		 chevron_size + control_pad;
	content_w = info_w + left_gap +
		    (show_input ? input_group_w + left_gap : 0) +
		    aspect_w + left_gap +
		    scale_w + div_pad +
		    divider_w + div_pad +
		    icons_w;
	width = pad_x * 2 + content_w;
	max_width = viewport_w - uscale(10.0f, u) * 2;
	if (max_width < 1)
		max_width = viewport_w;
	if (width > max_width)
		width = max_width;
	if (width < 1)
		return false;
	height = pad_y * 2 + control_h;

	surface = SDL_CreateRGBSurfaceWithFormat(0, width, height, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;

	SDL_FillRect(surface, NULL, 0);
	divider_color = surface_color(surface, EVERLIVE_OSD_DIVIDER, 255);
	(void)bg_color;
	(void)card_border;

	draw_rounded_box(surface, 0, 0, width, height, radius_card,
			 EVERLIVE_OSD_CARD_BG, EVERLIVE_OSD_CARD_ALPHA,
			 1.0f, EVERLIVE_OSD_CARD_BORDER, 255);

	control_y = (height - control_h) / 2;
	{
		bool hot = snapshot_hover(snap, EVERLIVE_OSD_ACTION_CARD);
		int dot_x = pad_x + control_pad;
		float cx = (float)dot_x + (float)dot_size * 0.5f;
		float cy = (float)control_y + (float)control_h * 0.5f;
		uint32_t dot_color = signal_live ? EVERLIVE_OSD_LIVE :
						   EVERLIVE_OSD_LIVE_OFF;

		draw_chip(surface, pad_x, control_y, info_w, control_h,
			  radius_control,
			  hot ? EVERLIVE_OSD_HOVER_BG : EVERLIVE_OSD_CHIP_BG,
			  hot ? EVERLIVE_OSD_BLUE_BORDER :
				EVERLIVE_OSD_GROUP_BORDER);
		title_x = dot_x + dot_size + gap;
		title_y = control_y + (control_h - title_h) / 2;
		fill_circle_aa(surface, cx, cy, (float)dot_size * 0.5f,
			       dot_color, 255);
		draw_text_tracked(surface, title, g_font_extrabold, title_size,
				  title_x, title_y, EVERLIVE_OSD_TITLE, 255,
				  title_tracking, NULL);
		draw_glyph(surface, EVERLIVE_OSD_ICON_CHEVRON, chevron_size,
			   pad_x + info_w - control_pad - chevron_size,
			   control_y + (control_h - chevron_size) / 2,
			   hot ? EVERLIVE_OSD_TITLE : EVERLIVE_OSD_TEXT_MUTED,
			   255);
		add_hit(out, (SDL_Rect){ pad_x, control_y, info_w, control_h },
			EVERLIVE_OSD_ACTION_CARD);
	}

	x = pad_x + info_w + left_gap;
	if (show_input) {
		bool group_hot =
			snapshot_hover(snap, EVERLIVE_OSD_ACTION_INPUT_1) ||
			snapshot_hover(snap, EVERLIVE_OSD_ACTION_INPUT_2);
		int i;

		draw_chip(surface, x, control_y, input_group_w, control_h,
			  radius_control, EVERLIVE_OSD_SEGMENT_BG,
			  group_hot ? EVERLIVE_OSD_HOVER_BORDER :
				      EVERLIVE_OSD_CARD_BORDER);
		for (i = 0; i < 2; i++) {
			bool active = i == input_index;
			bool hot = snapshot_hover(snap,
						  i == 0 ?
						  EVERLIVE_OSD_ACTION_INPUT_1 :
						  EVERLIVE_OSD_ACTION_INPUT_2);
			uint32_t color = active ? EVERLIVE_OSD_ON_ACCENT :
						  (hot ? EVERLIVE_OSD_TITLE :
							 EVERLIVE_OSD_TEXT_MUTED);
			const char *label = i == 0 ? "HDMI 1" : "HDMI 2";
			int label_w = text_width(label, g_font_semibold,
						 label_size);
			int seg_x = x + seg_pad +
				    i * (input_seg_w + seg_gap);
			int seg_y = control_y + seg_pad;
			int seg_h = control_h - seg_pad * 2;

			if (active) {
				draw_rounded_box(surface, seg_x, seg_y,
						 input_seg_w, seg_h,
						 radius_seg,
						 EVERLIVE_OSD_BLUE, 255,
						 0.0f, 0, 0);
			} else if (hot) {
				draw_rounded_box(surface, seg_x, seg_y,
						 input_seg_w, seg_h,
						 radius_seg,
						 EVERLIVE_OSD_HOVER_BG, 255,
						 0.0f, 0, 0);
			}
			text_y = seg_y + (seg_h -
					  text_height(g_font_semibold,
						      label_size)) / 2;
			text_x = seg_x + (input_seg_w - label_w) / 2;
			draw_text(surface, label, g_font_semibold, label_size,
				  text_x, text_y, color, 255, NULL);
			add_hit(out, (SDL_Rect){ seg_x, control_y, input_seg_w,
						 control_h },
				i == 0 ? EVERLIVE_OSD_ACTION_INPUT_1 :
					 EVERLIVE_OSD_ACTION_INPUT_2);
		}
		x += input_group_w + left_gap;
	}

	{
		static const char *const names[] = {
			"Auto", "16:9", "4:3", "Stretch"
		};
		bool hot = snapshot_hover(snap, EVERLIVE_OSD_ACTION_ASPECT);
		int icon_w = glyph_width(EVERLIVE_OSD_ICON_EXPAND, icon_size);

		if (hot) {
			draw_chip(surface, x, control_y, aspect_w, control_h,
				  radius_control, EVERLIVE_OSD_HOVER_BG,
				  EVERLIVE_OSD_BLUE_BORDER);
		} else {
			draw_chip(surface, x, control_y, aspect_w, control_h,
				  radius_control, EVERLIVE_OSD_CHIP_BG,
				  EVERLIVE_OSD_INPUT_BORDER);
		}
		icon_x = x + control_pad;
		draw_glyph(surface, EVERLIVE_OSD_ICON_EXPAND, icon_size,
			   icon_x, control_y + (control_h - icon_size) / 2,
			   EVERLIVE_OSD_TEXT_MUTED, 255);
		text_x = icon_x + icon_w + control_gap;
		text_y = control_y + (control_h -
				      text_height(g_font_semibold,
						  label_size)) / 2;
		draw_text(surface, names[aspect_index], g_font_semibold,
			  label_size, text_x, text_y, EVERLIVE_OSD_TITLE, 255,
			  NULL);
		draw_glyph(surface, EVERLIVE_OSD_ICON_CHEVRON, chevron_size,
			   x + aspect_w - control_pad - chevron_size,
			   control_y + (control_h - chevron_size) / 2,
			   EVERLIVE_OSD_TEXT_MUTED, 255);
		add_hit(out, (SDL_Rect){ x, control_y, aspect_w, control_h },
			EVERLIVE_OSD_ACTION_ASPECT);
		x += aspect_w + left_gap;
	}

	{
		bool hot = snapshot_hover(snap, EVERLIVE_OSD_ACTION_SCALE);
		int icon_w = glyph_width(EVERLIVE_OSD_ICON_TABLE_CELLS,
					 icon_size);

		if (hot) {
			draw_chip(surface, x, control_y, scale_w, control_h,
				  radius_control, EVERLIVE_OSD_HOVER_BG,
				  EVERLIVE_OSD_HOVER_BORDER);
		} else {
			draw_chip(surface, x, control_y, scale_w, control_h,
				  radius_control, EVERLIVE_OSD_CHIP_BG,
				  EVERLIVE_OSD_GROUP_BORDER);
		}
		icon_x = x + control_pad;
		draw_glyph(surface, EVERLIVE_OSD_ICON_TABLE_CELLS, icon_size,
			   icon_x, control_y + (control_h - icon_size) / 2,
			   EVERLIVE_OSD_TEXT_MUTED, 255);
		text_x = icon_x + icon_w + control_gap;
		text_y = control_y + (control_h -
				      text_height(g_font_semibold,
						  label_size)) / 2;
		draw_text(surface, scale_integer ? "Integer" : "Bilinear",
			  g_font_semibold, label_size, text_x, text_y,
			  EVERLIVE_OSD_TITLE, 255, NULL);
		add_hit(out, (SDL_Rect){ x, control_y, scale_w, control_h },
			EVERLIVE_OSD_ACTION_SCALE);
		x += scale_w + div_pad;
	}

	{
		SDL_Rect divider = { x, control_y + uscale(6.0f, u), divider_w,
				     control_h - uscale(12.0f, u) };

		SDL_FillRect(surface, &divider, divider_color);
	}
	x += divider_w + div_pad;

#define DRAW_ICON_BUTTON(action, glyph, filled, fill, border, active_color, idle_color) \
	do {								\
		bool hot__ = snapshot_hover(snap, (action));		\
		uint32_t icon_color__ = (filled) ? (active_color) :	\
			(hot__ ? EVERLIVE_OSD_TITLE : (idle_color));	\
		draw_icon_button(surface, x, control_y, control_h,	\
				 radius_control, (glyph), icon_size,	\
				 (fill), (border), icon_color__,	\
				 (filled), hot__);			\
		add_hit(out, (SDL_Rect){ x, control_y, control_h,	\
					 control_h },			\
			(action));					\
		x += control_h + right_gap;				\
	} while (0)

	{
		bool rec_active = snap && snap->recording;
		bool rec_hot = snapshot_hover(snap, EVERLIVE_OSD_ACTION_RECORD);

		if (rec_active) {
			draw_icon_button(surface, x, control_y, control_h,
					 radius_control, EVERLIVE_OSD_ICON_STOP,
					 icon_size, EVERLIVE_OSD_DANGER,
					 EVERLIVE_OSD_DANGER_BORDER,
					 EVERLIVE_OSD_ON_ACCENT, true, rec_hot);
		} else {
			int rec_dot_r = (icon_size * 7) / 20;

			if (rec_dot_r < 5)
				rec_dot_r = 5;
			draw_chip(surface, x, control_y, control_h, control_h,
				  radius_control,
				  rec_hot ? EVERLIVE_OSD_DANGER_BORDER :
					    EVERLIVE_OSD_DANGER_BG,
				  EVERLIVE_OSD_DANGER_BORDER);
			fill_circle_aa(surface,
				       (float)x + (float)control_h * 0.5f,
				       (float)control_y +
				       (float)control_h * 0.5f,
				       (float)rec_dot_r,
				       EVERLIVE_OSD_DANGER, 255);
		}
		add_hit(out, (SDL_Rect){ x, control_y, control_h, control_h },
			EVERLIVE_OSD_ACTION_RECORD);
		x += control_h + right_gap;
	}
	if (show_input) {
		DRAW_ICON_BUTTON(EVERLIVE_OSD_ACTION_PIP,
				 EVERLIVE_OSD_ICON_PIP,
				 snap && snap->pip,
				 EVERLIVE_OSD_BLUE, EVERLIVE_OSD_BLUE_BORDER,
				 EVERLIVE_OSD_BLUE_TEXT, EVERLIVE_OSD_TEXT_MUTED);
	}
	{
		bool mute_hot = snapshot_hover(snap, EVERLIVE_OSD_ACTION_MUTE);
		bool vol_hot = snapshot_hover(snap, EVERLIVE_OSD_ACTION_VOLUME);
		int mute_x = x + seg_pad;
		int mute_y = control_y + seg_pad;
		int vol_icon_size = (icon_size * 85) / 100;
		int track_x = mute_x + vol_mute_btn + vol_gap;
		int track_h = uscale(EVERLIVE_OSD_TRACK_H, u);
		int track_y = control_y + (control_h - track_h) / 2;
		int knob_r = uscale(5.0f, u);
		int usable_w;
		int knob_cx;
		int fill_w;
		char vol_text[16];
		int vol_tw;
		int hit_pad = vol_gap / 2;

		if (vol_icon_size < 11)
			vol_icon_size = 11;
		if (track_h < 3)
			track_h = 3;
		if (knob_r < 4)
			knob_r = 4;
		usable_w = vol_track_w - knob_r * 2;
		if (usable_w < 1)
			usable_w = 1;

		draw_chip(surface, x, control_y, vol_pill_w, control_h,
			  radius_control, EVERLIVE_OSD_SEGMENT_BG,
			  (mute_hot || vol_hot) ? EVERLIVE_OSD_HOVER_BORDER :
						  EVERLIVE_OSD_CARD_BORDER);

		draw_icon_button(surface, mute_x, mute_y, vol_mute_btn,
				 radius_seg,
				 audio_muted ? EVERLIVE_OSD_ICON_MUTE :
					       EVERLIVE_OSD_ICON_VOLUME,
				 vol_icon_size,
				 EVERLIVE_OSD_DANGER_BG,
				 EVERLIVE_OSD_DANGER_BORDER,
				 audio_muted ? EVERLIVE_OSD_DANGER :
					       (mute_hot ? EVERLIVE_OSD_TITLE :
							   EVERLIVE_OSD_TEXT_MUTED),
				 audio_muted, mute_hot);
		add_hit(out, (SDL_Rect){ x, control_y,
					 seg_pad + vol_mute_btn + hit_pad,
					 control_h },
			EVERLIVE_OSD_ACTION_MUTE);

		knob_cx = track_x + knob_r +
			  (audio_muted ? 0 :
			   (usable_w * vol_pct + EVERLIVE_OSD_VOLUME_MAX / 2) /
			   EVERLIVE_OSD_VOLUME_MAX);
		fill_w = audio_muted ? 0 : (knob_cx - track_x);
		draw_rounded_box(surface, track_x, track_y, vol_track_w,
				 track_h, track_h / 2,
				 EVERLIVE_OSD_TRACK, 255, 0.0f, 0, 0);
		if (fill_w > 0) {
			draw_rounded_box(surface, track_x, track_y, fill_w,
					 track_h, track_h / 2,
					 EVERLIVE_OSD_BLUE, 255, 0.0f, 0, 0);
		}
		fill_circle_aa(surface, (float)knob_cx,
			       (float)track_y + (float)track_h * 0.5f,
			       (float)knob_r, EVERLIVE_OSD_KNOB, 255);
		out->volume_track = (SDL_Rect){ track_x + knob_r, control_y,
						usable_w, control_h };
		add_hit(out, (SDL_Rect){ track_x - hit_pad, control_y,
					 vol_track_w + hit_pad * 2, control_h },
			EVERLIVE_OSD_ACTION_VOLUME);

		if (audio_muted)
			snprintf(vol_text, sizeof(vol_text), "Mute");
		else
			snprintf(vol_text, sizeof(vol_text), "%d%%", vol_pct);
		vol_tw = text_width(vol_text, g_font_mono, vol_label_size);
		draw_text(surface, vol_text, g_font_mono, vol_label_size,
			  x + vol_pill_w - vol_pad_r - vol_tw,
			  control_y + (control_h -
				       text_height(g_font_mono,
						   vol_label_size)) / 2,
			  audio_muted ? EVERLIVE_OSD_DANGER :
					EVERLIVE_OSD_TITLE,
			  255, NULL);
		x += vol_pill_w + right_gap;
	}
	DRAW_ICON_BUTTON(EVERLIVE_OSD_ACTION_FULLSCREEN,
			 snap && snap->fullscreen ? EVERLIVE_OSD_ICON_MINIMIZE :
						    EVERLIVE_OSD_ICON_MAXIMIZE,
			 false, 0, 0,
			 EVERLIVE_OSD_TITLE, EVERLIVE_OSD_TEXT_MUTED);
	DRAW_ICON_BUTTON(EVERLIVE_OSD_ACTION_STATS,
			 EVERLIVE_OSD_ICON_CHART,
			 snap && snap->stats_active,
			 EVERLIVE_OSD_BLUE, EVERLIVE_OSD_BLUE_BORDER,
			 EVERLIVE_OSD_BLUE_TEXT, EVERLIVE_OSD_TEXT_MUTED);
	DRAW_ICON_BUTTON(EVERLIVE_OSD_ACTION_HIDE,
			 EVERLIVE_OSD_ICON_HIDE, false, 0, 0,
			 EVERLIVE_OSD_TEXT_MUTED, EVERLIVE_OSD_TEXT_MUTED);
#undef DRAW_ICON_BUTTON

	texture = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!texture)
		return false;
	SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(texture, SDL_ScaleModeLinear);

	if (out->texture)
		SDL_DestroyTexture(out->texture);
	out->texture = texture;
	out->width = width;
	out->height = height;
	out->scale = s;
	out->viewport_w = viewport_w;
	out->viewport_h = viewport_h;
	out->generation++;
	snprintf(out->cache_key, sizeof(out->cache_key), "%s", key);
	if (getenv("EVERLIVE_OSD_DEBUG"))
		fprintf(stderr,
			"[OSD] bar gen=%u scale=%.2f viewport=%dx%d size=%dx%d hits=%d\\n",
			out->generation, s, viewport_w, viewport_h, width,
			height, out->hit_count);
	return true;
}

const struct everlive_osd_hitbox *everlive_osd_stats_hit(
	const struct everlive_osd_stats *stats, int local_x, int local_y)
{
	int i;

	if (!stats)
		return NULL;
	for (i = 0; i < stats->hit_count; i++) {
		if (local_x >= stats->hits[i].rect.x &&
		    local_x < stats->hits[i].rect.x + stats->hits[i].rect.w &&
		    local_y >= stats->hits[i].rect.y &&
		    local_y < stats->hits[i].rect.y + stats->hits[i].rect.h)
			return &stats->hits[i];
	}
	return NULL;
}

void everlive_osd_destroy_stats(struct everlive_osd_stats *stats)
{
	if (!stats)
		return;
	if (stats->texture) {
		SDL_DestroyTexture(stats->texture);
		stats->texture = NULL;
	}
	stats->width = 0;
	stats->height = 0;
	stats->scale = 0.0f;
	stats->viewport_w = 0;
	stats->viewport_h = 0;
	stats->cache_key[0] = '\0';
	stats->hit_count = 0;
	stats->hover_action = EVERLIVE_OSD_ACTION_NONE;
}

int everlive_osd_stats_max_width(int viewport_w, int card_width,
				 float scale)
{
	float s = clamp_scale(scale);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int margin = uscale(34.0f, u);
	int gap = uscale(EVERLIVE_OSD_GAP, u);
	int width;

	if (viewport_w <= 0)
		return 0;
	if (margin < 10)
		margin = 10;
	if (gap < 6)
		gap = 6;
	if (card_width > 0)
		width = (viewport_w - card_width) / 2 - margin - gap;
	else
		width = viewport_w / 3;
	if (width < 160)
		width = 160;
	if (width > viewport_w / 2)
		width = viewport_w / 2;
	return width;
}

int everlive_osd_parse_cards(const char *spec,
			     struct everlive_osd_card_entry *out,
			     int max_cards)
{
	char buf[1024];
	char *cursor;
	char *saveptr = NULL;
	int count = 0;

	if (!spec || !*spec || !out || max_cards <= 0)
		return 0;
	snprintf(buf, sizeof(buf), "%s", spec);
	for (cursor = strtok_r(buf, ";", &saveptr);
	     cursor && count < max_cards;
	     cursor = strtok_r(NULL, ";", &saveptr)) {
		char *p1 = strchr(cursor, '|');
		char *p2 = p1 ? strchr(p1 + 1, '|') : NULL;
		char *p3 = p2 ? strchr(p2 + 1, '|') : NULL;
		const char *id = cursor;
		const char *short_label = "";
		const char *display_name = "";
		const char *bus = "";

		if (p1) {
			*p1 = '\0';
			short_label = p1 + 1;
		}
		if (p2) {
			*p2 = '\0';
			display_name = p2 + 1;
		}
		if (p3) {
			*p3 = '\0';
			bus = p3 + 1;
		}
		if (!id[0])
			continue;
		memset(&out[count], 0, sizeof(out[count]));
		snprintf(out[count].id, sizeof(out[count].id), "%s", id);
		snprintf(out[count].short_label,
			 sizeof(out[count].short_label), "%s",
			 short_label[0] ? short_label : id);
		snprintf(out[count].display_name,
			 sizeof(out[count].display_name), "%s",
			 display_name[0] ? display_name :
					   out[count].short_label);
		snprintf(out[count].bus, sizeof(out[count].bus), "%s", bus);
		count++;
	}
	return count;
}

void everlive_osd_format_stats_header(char *buf, size_t size,
				      const char *card_name,
				      int input_index)
{
	const char *name = (card_name && *card_name) ? card_name : "EverLive";

	if (!buf || size == 0)
		return;
	if (input_index >= 0)
		snprintf(buf, size, "%s \xC2\xB7 HDMI %d", name,
			 input_index + 1);
	else
		snprintf(buf, size, "%s", name);
}

void everlive_osd_format_stats_row1(char *buf, size_t size,
				    bool signal_live,
				    unsigned int in_w, unsigned int in_h,
				    unsigned int out_w, unsigned int out_h,
				    double fps, const char *suffix)
{
	char fps_str[32] = "";
	char core[192];

	if (!buf || size == 0)
		return;
	if (!signal_live || in_w == 0 || in_h == 0) {
		if (suffix && *suffix)
			snprintf(buf, size, "No Signal \xC2\xB7 %s", suffix);
		else
			snprintf(buf, size, "No Signal");
		return;
	}
	if (fps > 0.05) {
		double rounded = floor(fps + 0.5);

		if (fabs(fps - rounded) < 0.05)
			snprintf(fps_str, sizeof(fps_str), " @ %.0f FPS",
				 rounded);
		else
			snprintf(fps_str, sizeof(fps_str), " @ %.2f FPS", fps);
	}
	if (out_w > 0 && out_h > 0 && (out_w != in_w || out_h != in_h)) {
		snprintf(core, sizeof(core),
			 "%u\xC3\x97%u \xE2\x86\x92 %u\xC3\x97%u%s",
			 in_w, in_h, out_w, out_h, fps_str);
	} else {
		snprintf(core, sizeof(core), "%u\xC3\x97%u%s",
			 in_w, in_h, fps_str);
	}
	if (suffix && *suffix)
		snprintf(buf, size, "%s \xC2\xB7 %s", core, suffix);
	else
		snprintf(buf, size, "%s", core);
}

static void row2_append(char *buf, size_t size, const char *part)
{
	size_t len;

	if (!part || !*part || size == 0)
		return;
	len = strlen(buf);
	if (len >= size - 1)
		return;
	snprintf(buf + len, size - len, "%s%s", len ? " \xC2\xB7 " : "", part);
}

void everlive_osd_format_stats_row2(char *buf, size_t size,
				    bool signal_live,
				    const char *pixfmt,
				    const char *aspect,
				    bool scale_integer,
				    unsigned int audio_ch,
				    bool muted, int volume_pct,
				    const char *extra)
{
	char ch_str[24];
	char vol_str[24];

	if (!buf || size == 0)
		return;
	buf[0] = '\0';
	if (signal_live && pixfmt && *pixfmt)
		row2_append(buf, size, pixfmt);
	if (aspect && *aspect)
		row2_append(buf, size, aspect);
	row2_append(buf, size, scale_integer ? "Integer" : "Bilinear");
	if (audio_ch > 0) {
		snprintf(ch_str, sizeof(ch_str), "%u ch", audio_ch);
		row2_append(buf, size, ch_str);
	}
	if (muted || volume_pct <= 0) {
		snprintf(vol_str, sizeof(vol_str), "Muted");
	} else {
		int pct = volume_pct > EVERLIVE_OSD_VOLUME_MAX ?
			  EVERLIVE_OSD_VOLUME_MAX : volume_pct;

		snprintf(vol_str, sizeof(vol_str), "Vol %d%%", pct);
	}
	row2_append(buf, size, vol_str);
	if (extra && *extra)
		row2_append(buf, size, extra);
}

static uint32_t stats_hash_text(uint32_t hash, const char *text)
{
	const char *p;

	for (p = text; p && *p; p++)
		hash = (hash ^ (unsigned char)*p) * 16777619u;
	return (hash ^ '\n') * 16777619u;
}

bool everlive_osd_build_stats(SDL_Renderer *renderer,
			      const char *title, bool signal_live,
			      const char *row1, const char *row2,
			      int max_width,
			      enum everlive_osd_action hover_action,
			      float scale, int viewport_w, int viewport_h,
			      struct everlive_osd_stats *out)
{
	char title_text[192];
	char text1[512];
	char text2[512];
	char key[768];
	SDL_Surface *surface;
	SDL_Texture *texture;
	float s = clamp_scale(scale);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int pad_x = uscale(16.0f, u);
	int pad_y = uscale(14.0f, u);
	int button = uscale(30.0f, u);
	int icon_size = uscale(16.0f, u);
	int dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
	int dot_gap = uscale(8.0f, u);
	int radius = uscale(12.0f, u);
	int button_radius = uscale(8.0f, u);
	int title_size = uscale(14.0f, u);
	int row1_size = uscale(13.5f, u);
	int row2_size = uscale(12.0f, u);
	int text_gap = uscale(5.0f, u);
	int header_gap = uscale(9.0f, u);
	int close_gap = uscale(8.0f, u);
	int text_max_w;
	int title_max_w;
	int title_w;
	int row1_w;
	int row2_w;
	int content_w;
	int title_h;
	int row1_h;
	int row2_h;
	int header_h;
	int text_h;
	int panel_w;
	int panel_h;
	int text_x;
	int text_y;
	uint32_t hash = 2166136261u;

	if (!renderer || !out || !g_available)
		return false;
	if (viewport_w <= 0 || viewport_h <= 0)
		return false;
	if (max_width <= 0)
		max_width = viewport_w / 2;

	if (pad_x < 10)
		pad_x = 10;
	if (pad_y < 8)
		pad_y = 8;
	if (button < 22)
		button = 22;
	if (icon_size < 11)
		icon_size = 11;
	if (dot_size < 5)
		dot_size = 5;
	if (dot_gap < 5)
		dot_gap = 5;
	if (radius < 6)
		radius = 6;
	if (button_radius < 4)
		button_radius = 4;
	if (title_size < 11)
		title_size = 11;
	if (row1_size < 11)
		row1_size = 11;
	if (row2_size < 10)
		row2_size = 10;
	if (text_gap < 3)
		text_gap = 3;
	if (header_gap < 5)
		header_gap = 5;
	if (close_gap < 4)
		close_gap = 4;

	title_w = text_width(title ? title : "EverLive", g_font_semibold,
			     title_size);
	row1_w = text_width(row1 ? row1 : "", g_font_semibold, row1_size);
	row2_w = text_width(row2 ? row2 : "", g_font_mono, row2_size);
	content_w = dot_size + dot_gap + title_w + button + close_gap;
	if (row1_w > content_w)
		content_w = row1_w;
	if (row2_w > content_w)
		content_w = row2_w;
	content_w += pad_x * 2;
	panel_w = content_w < max_width ? content_w : max_width;
	if (panel_w < 1)
		return false;
	text_max_w = panel_w - pad_x * 2;
	if (text_max_w < 60)
		text_max_w = 60;
	title_max_w = text_max_w - dot_size - dot_gap - button - close_gap;
	if (title_max_w < 40)
		title_max_w = 40;

	elide_text(title ? title : "EverLive", g_font_semibold, title_size,
		   title_max_w, title_text, sizeof(title_text));
	elide_text(row1 ? row1 : "", g_font_semibold, row1_size,
		   text_max_w, text1, sizeof(text1));
	elide_text(row2 ? row2 : "", g_font_mono, row2_size,
		   text_max_w, text2, sizeof(text2));

	hash = stats_hash_text(hash, title_text);
	hash = stats_hash_text(hash, text1);
	hash = stats_hash_text(hash, text2);

	snprintf(key, sizeof(key), "%08x|%d|%d|%d|%.3f|%dx%d",
		 hash, signal_live ? 1 : 0, max_width, (int)hover_action, s,
		 viewport_w, viewport_h);
	if (out->texture && out->scale == s &&
	    out->viewport_w == viewport_w && out->viewport_h == viewport_h &&
	    strcmp(out->cache_key, key) == 0) {
		out->hover_action = hover_action;
		return true;
	}

	title_h = text_height(g_font_semibold, title_size);
	row1_h = text_height(g_font_semibold, row1_size);
	row2_h = text_height(g_font_mono, row2_size);
	header_h = button > title_h ? button : title_h;
	text_h = row1_h + text_gap + row2_h;
	panel_h = pad_y * 2 + header_h + header_gap + text_h;
	if (panel_h < 1)
		return false;

	surface = SDL_CreateRGBSurfaceWithFormat(0, panel_w, panel_h, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;
	SDL_FillRect(surface, NULL, 0);
	draw_rounded_box(surface, 0, 0, panel_w, panel_h, radius,
			 EVERLIVE_OSD_CARD_BG, EVERLIVE_OSD_CARD_ALPHA,
			 1.0f, EVERLIVE_OSD_CARD_BORDER, 255);

	draw_icon_button(surface, panel_w - pad_x - button,
			 pad_y + (header_h - button) / 2, button,
			 button_radius, EVERLIVE_OSD_ICON_XMARK, icon_size, 0, 0,
			 hover_action == EVERLIVE_OSD_ACTION_STATS_CLOSE ?
				EVERLIVE_OSD_TITLE : EVERLIVE_OSD_TEXT_MUTED,
			 false,
			 hover_action == EVERLIVE_OSD_ACTION_STATS_CLOSE);
	out->hits[0].rect = (SDL_Rect){ panel_w - pad_x - button,
				       pad_y + (header_h - button) / 2,
				       button, button };
	out->hits[0].action = EVERLIVE_OSD_ACTION_STATS_CLOSE;
	out->hit_count = 1;

	text_x = pad_x;
	{
		uint32_t dot_color = signal_live ? EVERLIVE_OSD_LIVE :
						   EVERLIVE_OSD_LIVE_OFF;

		fill_circle_aa(surface,
			       (float)text_x + (float)dot_size * 0.5f,
			       (float)pad_y + (float)header_h * 0.5f,
			       (float)dot_size * 0.5f, dot_color, 255);
	}
	draw_text(surface, title_text, g_font_semibold, title_size,
		  text_x + dot_size + dot_gap,
		  pad_y + (header_h - title_h) / 2, EVERLIVE_OSD_TITLE, 255,
		  NULL);
	text_y = pad_y + header_h + header_gap;
	draw_text(surface, text1, g_font_semibold, row1_size, text_x, text_y,
		  signal_live ? EVERLIVE_OSD_TITLE : EVERLIVE_OSD_TEXT_MUTED,
		  255, NULL);
	text_y += row1_h + text_gap;
	draw_text(surface, text2, g_font_mono, row2_size, text_x, text_y,
		  EVERLIVE_OSD_TEXT_MUTED, 255, NULL);

	texture = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!texture)
		return false;
	SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(texture, SDL_ScaleModeLinear);

	if (out->texture)
		SDL_DestroyTexture(out->texture);
	out->texture = texture;
	out->width = panel_w;
	out->height = panel_h;
	out->scale = s;
	out->viewport_w = viewport_w;
	out->viewport_h = viewport_h;
	out->hover_action = hover_action;
	out->generation++;
	snprintf(out->cache_key, sizeof(out->cache_key), "%s", key);
	if (getenv("EVERLIVE_OSD_DEBUG"))
		fprintf(stderr, "[OSD] stats gen=%u scale=%.2f %dx%d hits=%d\n",
			out->generation, s, panel_w, panel_h, out->hit_count);
	return true;
}

void everlive_osd_place_card(SDL_Rect *dst,
			     const struct everlive_osd_card *card,
			     bool bottom, float scale,
			     int win_w, int win_h)
{
	int margin;

	if (!dst || !card || card->width <= 0 || card->height <= 0)
		return;
	if (win_w <= 0 || win_h <= 0)
		return;
	margin = uscale(34.0f, EVERLIVE_OSD_HUB_SCALE * clamp_scale(scale));
	if (margin < 10)
		margin = 10;

	dst->w = card->width;
	dst->h = card->height;
	dst->x = (win_w - dst->w) / 2;
	dst->y = bottom ? win_h - margin - dst->h : margin;
	if (dst->x + dst->w > win_w - 8)
		dst->x = win_w - dst->w - 8;
	if (dst->x < 8)
		dst->x = 8;
	if (dst->y < 8)
		dst->y = 8;
	if (dst->y + dst->h > win_h - 8)
		dst->y = win_h - dst->h - 8;
	if (dst->y < 8)
		dst->y = 8;
}

void everlive_osd_place_popup(SDL_Rect *dst,
			      const struct everlive_osd_popup *popup,
			      const SDL_Rect *card_dest,
			      const SDL_Rect *anchor_local,
			      bool above, float scale,
			      int win_w, int win_h)
{
	int gap;
	int margin = 10;

	if (!dst || !popup || !card_dest || !anchor_local ||
	    popup->width <= 0 || popup->height <= 0)
		return;
	if (win_w <= 0 || win_h <= 0)
		return;

	if (popup->kind == EVERLIVE_OSD_POPUP_VOLUME) {
		gap = uscale(8.0f, EVERLIVE_OSD_HUB_SCALE * clamp_scale(scale));
		if (gap < 4)
			gap = 4;
	} else {
		gap = uscale(6.0f, EVERLIVE_OSD_HUB_SCALE * clamp_scale(scale));
		if (gap < 4)
			gap = 4;
	}

	dst->w = popup->width;
	dst->h = popup->height;
	dst->x = card_dest->x + anchor_local->x;
	if (above) {
		dst->y = card_dest->y - dst->h - gap;
		if (dst->y < margin)
			dst->y = card_dest->y + card_dest->h + gap;
	} else {
		dst->y = card_dest->y + card_dest->h + gap;
		if (dst->y + dst->h > win_h - margin)
			dst->y = card_dest->y - dst->h - gap;
	}
	if (dst->x + dst->w > win_w - margin)
		dst->x = win_w - dst->w - margin;
	if (dst->x < margin)
		dst->x = margin;
	if (dst->y + dst->h > win_h - margin)
		dst->y = win_h - dst->h - margin;
	if (dst->y < margin)
		dst->y = margin;
}

void everlive_osd_place_stats(SDL_Rect *dst,
			      const struct everlive_osd_stats *stats,
			      bool bottom, const SDL_Rect *card_dest,
			      bool card_visible, float scale,
			      int win_w, int win_h)
{
	int margin;
	int gap;

	if (!dst || !stats || stats->width <= 0 || stats->height <= 0)
		return;
	if (win_w <= 0 || win_h <= 0)
		return;
	margin = uscale(34.0f, EVERLIVE_OSD_HUB_SCALE * scale);
	if (margin < 10)
		margin = 10;
	gap = uscale(EVERLIVE_OSD_GAP, EVERLIVE_OSD_HUB_SCALE * scale);
	if (gap < 6)
		gap = 6;

	dst->w = stats->width;
	dst->h = stats->height;
	dst->x = win_w - margin - dst->w;
	dst->y = bottom ? win_h - margin - dst->h : margin;
	if (card_visible && card_dest) {
		int min_x = card_dest->x + card_dest->w + gap;

		if (dst->x < min_x)
			dst->x = min_x;
	}
	if (dst->x + dst->w > win_w - 8)
		dst->x = win_w - dst->w - 8;
	if (dst->x < 8)
		dst->x = 8;
	if (dst->y < 8)
		dst->y = 8;
	if (dst->y + dst->h > win_h - 8)
		dst->y = win_h - dst->h - 8;
	if (dst->y < 8)
		dst->y = 8;
}

void everlive_osd_render_stats(SDL_Renderer *renderer,
			       const struct everlive_osd_stats *stats,
			       const SDL_Rect *dest, int win_w, int win_h)
{
	SDL_Rect draw;
	int out_w = 0;
	int out_h = 0;

	if (!renderer || !stats || !stats->texture || !dest)
		return;
	if (win_w <= 0 || win_h <= 0)
		return;
	draw = *dest;
	if (SDL_GetRendererOutputSize(renderer, &out_w, &out_h) == 0 &&
	    out_w > 0 && out_h > 0) {
		draw.x = lroundf((float)dest->x * (float)out_w / (float)win_w);
		draw.y = lroundf((float)dest->y * (float)out_h / (float)win_h);
		draw.w = lroundf((float)dest->w * (float)out_w / (float)win_w);
		draw.h = lroundf((float)dest->h * (float)out_h / (float)win_h);
	}
	SDL_RenderCopy(renderer, stats->texture, NULL, &draw);
}

bool everlive_osd_build_tooltip(SDL_Renderer *renderer,
				struct everlive_osd_card *card,
				enum everlive_osd_action action,
				float scale)
{
	SDL_Surface *surface;
	SDL_Texture *texture;
	const char *label;
	const char *shortcut;
	const char *detail;
	char key[96];
	float s = clamp_scale(scale);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int label_size;
	int key_size;
	int pad;
	int gap;
	int key_pad;
	int radius;
	int label_w;
	int label_h;
	int detail_w = 0;
	int detail_h = 0;
	int key_w;
	int key_h;
	int cap_h;
	int cap_w;
	int content_h;
	int width;
	int height;
	int label_y;
	int detail_x = 0;
	int detail_y = 0;
	int cap_x;
	int cap_y;

	if (!renderer || !card || !g_available)
		return false;
	if (action <= EVERLIVE_OSD_ACTION_NONE ||
	    action >= EVERLIVE_OSD_ACTION_COUNT)
		return false;
	label = action_label(action);
	shortcut = action_shortcut(action);
	detail = action_detail(card, action);
	if (!label)
		return false;
	snprintf(key, sizeof(key), "%d|%s|%.3f", (int)action,
		 detail ? detail : "", s);
	if (card->tooltip && card->tooltip_action == action &&
	    card->tooltip_scale == s && strcmp(card->tooltip_key, key) == 0)
		return true;

	label_size = uscale(EVERLIVE_OSD_TOOLTIP_SIZE, u);
	key_size = uscale(EVERLIVE_OSD_KEY_SIZE, u);
	if (label_size < 11)
		label_size = 11;
	if (key_size < 10)
		key_size = 10;
	pad = uscale(EVERLIVE_OSD_TOOLTIP_PAD, u);
	gap = uscale(EVERLIVE_OSD_TOOLTIP_GAP, u);
	key_pad = uscale(EVERLIVE_OSD_KEY_PAD_X, u);
	radius = uscale(EVERLIVE_OSD_RADIUS_TOOLTIP, u);
	label_w = text_width(label, g_font_semibold, label_size);
	label_h = text_height(g_font_semibold, label_size);
	if (detail) {
		detail_w = text_width(detail, g_font_regular, label_size);
		detail_h = text_height(g_font_regular, label_size);
	}
	if (shortcut) {
		key_w = text_width(shortcut, g_font_mono, key_size);
		key_h = text_height(g_font_mono, key_size);
		cap_h = key_h + uscale(4.0f, u);
		cap_w = key_w + key_pad * 2;
	} else {
		key_w = 0;
		key_h = 0;
		cap_h = 0;
		cap_w = 0;
	}
	content_h = label_h > cap_h ? label_h : cap_h;
	if (detail_h > content_h)
		content_h = detail_h;
	width = pad * 2 + label_w;
	if (detail)
		width += gap + detail_w;
	if (shortcut)
		width += gap + cap_w;
	height = pad * 2 + content_h;
	int surf_pad = 1;
	int surf_w;
	int surf_h;

	if (width < 1 || height < 1)
		return false;

	surf_w = width + surf_pad * 2;
	surf_h = height + surf_pad * 2;
	surface = SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;
	SDL_FillRect(surface, NULL, 0);
	draw_rounded_box(surface, surf_pad, surf_pad, width, height, radius,
			 EVERLIVE_OSD_TOOLTIP_BG, 250,
			 1.0f, EVERLIVE_OSD_TOOLTIP_BORDER, 255);
	label_y = surf_pad + (height - label_h) / 2;
	draw_text(surface, label, g_font_semibold, label_size,
		  surf_pad + pad, label_y, EVERLIVE_OSD_TITLE, 255, NULL);
	detail_x = surf_pad + pad + label_w + gap;
	if (detail) {
		detail_y = surf_pad + (height - detail_h) / 2;
		draw_text(surface, detail, g_font_regular, label_size,
			  detail_x, detail_y, EVERLIVE_OSD_TEXT_MUTED, 255,
			  NULL);
	}
	if (shortcut) {
		cap_x = detail ? detail_x + detail_w + gap
			       : surf_pad + pad + label_w + gap;
		cap_y = surf_pad + (height - cap_h) / 2;
		draw_chip(surface, cap_x, cap_y, cap_w, cap_h, uscale(6.0f, u),
			  EVERLIVE_OSD_KBD_BG, EVERLIVE_OSD_GROUP_BORDER);
		draw_text(surface, shortcut, g_font_mono, key_size,
			  cap_x + key_pad, cap_y + (cap_h - key_h) / 2,
			  EVERLIVE_OSD_TITLE, 255, NULL);
	}

	texture = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!texture)
		return false;
	SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(texture, SDL_ScaleModeLinear);
	if (card->tooltip)
		SDL_DestroyTexture(card->tooltip);
	card->tooltip = texture;
	card->tooltip_width = surf_w;
	card->tooltip_height = surf_h;
	card->tooltip_action = action;
	card->tooltip_scale = s;
	snprintf(card->tooltip_key, sizeof(card->tooltip_key), "%s", key);
	return true;
}

void everlive_osd_render_tooltip(SDL_Renderer *renderer,
				 const struct everlive_osd_card *card,
				 const SDL_Rect *anchor,
				 int viewport_w, int viewport_h)
{
	SDL_Rect dst;
	SDL_Rect scaled;
	int gap;
	int margin;
	int out_w = 0;
	int out_h = 0;

	if (!renderer || !card || !card->tooltip || !anchor)
		return;
	if (viewport_w <= 0 || viewport_h <= 0)
		return;
	gap = iscale(8.0f * (card->tooltip_scale > 0.0f ?
			     card->tooltip_scale : 1.0f));
	margin = iscale(8.0f * (card->tooltip_scale > 0.0f ?
				card->tooltip_scale : 1.0f));
	dst.w = card->tooltip_width;
	dst.h = card->tooltip_height;
	dst.x = anchor->x + (anchor->w - dst.w) / 2;
	dst.y = anchor->y + anchor->h + gap;
	if (dst.x < margin)
		dst.x = margin;
	if (dst.x + dst.w > viewport_w - margin)
		dst.x = viewport_w - dst.w - margin;
	if (dst.y + dst.h > viewport_h - margin) {
		dst.y = anchor->y - dst.h - gap;
		if (dst.y < margin)
			dst.y = margin;
	}

	scaled = dst;
	if (SDL_GetRendererOutputSize(renderer, &out_w, &out_h) == 0 &&
	    out_w > 0 && out_h > 0) {
		scaled.x = lroundf((float)dst.x * (float)out_w /
				   (float)viewport_w);
		scaled.y = lroundf((float)dst.y * (float)out_h /
				   (float)viewport_h);
		scaled.w = lroundf((float)dst.w * (float)out_w /
				   (float)viewport_w);
		scaled.h = lroundf((float)dst.h * (float)out_h /
				   (float)viewport_h);
	}
	SDL_RenderCopy(renderer, card->tooltip, NULL, &scaled);
}

bool everlive_osd_build_details(SDL_Renderer *renderer,
				struct everlive_osd_card *card,
				float scale)
{
	SDL_Surface *surface;
	SDL_Texture *texture;
	char key[224];
	float s = clamp_scale(scale);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int font_size;
	int pad_x;
	int pad_y;
	int radius;
	int surf_pad = 1;
	int text_h;
	int text_w;
	int width;
	int height;
	int surf_w;
	int surf_h;

	if (!renderer || !card || !g_available || !card->details_text[0])
		return false;
	snprintf(key, sizeof(key), "%s|%.3f", card->details_text, s);
	if (card->details && card->details_scale == s &&
	    strcmp(card->details_key, key) == 0)
		return true;

	font_size = uscale(EVERLIVE_OSD_DETAIL_SIZE, u);
	if (font_size < 11)
		font_size = 11;
	pad_x = uscale(EVERLIVE_OSD_DETAIL_PAD_X, u);
	pad_y = uscale(EVERLIVE_OSD_DETAIL_PAD_Y, u);
	radius = uscale(EVERLIVE_OSD_RADIUS_CONTROL, u);
	if (pad_x < 8)
		pad_x = 8;
	if (pad_y < 6)
		pad_y = 6;
	if (radius < 4)
		radius = 4;
	text_h = text_height(g_font_mono, font_size);
	text_w = text_width(card->details_text, g_font_mono, font_size);
	width = pad_x * 2 + text_w;
	height = pad_y * 2 + text_h;
	if (height < uscale(EVERLIVE_OSD_TOAST_H, u))
		height = uscale(EVERLIVE_OSD_TOAST_H, u);
	if (width < 1 || height < 1)
		return false;

	surf_w = width + surf_pad * 2;
	surf_h = height + surf_pad * 2;
	surface = SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;
	SDL_FillRect(surface, NULL, 0);
	draw_rounded_box(surface, surf_pad, surf_pad, width, height, radius,
			 EVERLIVE_OSD_CHIP_BG, 255,
			 1.0f, EVERLIVE_OSD_CHIP_BORDER, 255);
	draw_text(surface, card->details_text, g_font_mono, font_size,
		  surf_pad + pad_x, surf_pad + (height - text_h) / 2,
		  EVERLIVE_OSD_TEXT_MUTED, 255, NULL);

	texture = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!texture)
		return false;
	SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(texture, SDL_ScaleModeLinear);
	if (card->details)
		SDL_DestroyTexture(card->details);
	card->details = texture;
	card->details_width = surf_w;
	card->details_height = surf_h;
	card->details_scale = s;
	snprintf(card->details_key, sizeof(card->details_key), "%s", key);
	if (getenv("EVERLIVE_OSD_DEBUG"))
		fprintf(stderr, "[OSD] details '%s' %dx%d\n",
			card->details_text, card->details_width,
			card->details_height);
	return true;
}

void everlive_osd_render_details(SDL_Renderer *renderer,
				 const struct everlive_osd_card *card,
				 const SDL_Rect *anchor,
				 int viewport_w, int viewport_h)
{
	SDL_Rect dst;
	SDL_Rect scaled;
	int gap;
	int margin;
	int out_w = 0;
	int out_h = 0;
	float s;

	if (!renderer || !card || !card->details || !anchor)
		return;
	if (viewport_w <= 0 || viewport_h <= 0)
		return;
	s = card->details_scale > 0.0f ? card->details_scale : 1.0f;
	gap = iscale(12.0f * s);
	margin = iscale(10.0f * s);
	dst.w = card->details_width;
	dst.h = card->details_height;
	dst.x = anchor->x;
	dst.y = anchor->y + anchor->h + gap;
	if (dst.x < margin)
		dst.x = margin;
	if (dst.x + dst.w > viewport_w - margin)
		dst.x = viewport_w - dst.w - margin;
	if (dst.y + dst.h > viewport_h - margin) {
		dst.y = anchor->y - dst.h - gap;
		if (dst.y < margin)
			dst.y = margin;
	}

	scaled = dst;
	if (SDL_GetRendererOutputSize(renderer, &out_w, &out_h) == 0 &&
	    out_w > 0 && out_h > 0) {
		scaled.x = lroundf((float)dst.x * (float)out_w /
				   (float)viewport_w);
		scaled.y = lroundf((float)dst.y * (float)out_h /
				   (float)viewport_h);
		scaled.w = lroundf((float)dst.w * (float)out_w /
				   (float)viewport_w);
		scaled.h = lroundf((float)dst.h * (float)out_h /
				   (float)viewport_h);
	}
	SDL_RenderCopy(renderer, card->details, NULL, &scaled);
}

bool everlive_osd_build_popup(SDL_Renderer *renderer,
			      enum everlive_osd_popup_kind kind,
			      int selected_input, int hover_input,
			      int volume_pct, bool muted,
			      const struct everlive_osd_card_entry *cards,
			      int card_count,
			      int min_width, bool above,
			      float scale, struct everlive_osd_popup *out)
{
	SDL_Surface *surface;
	SDL_Texture *texture;
	float s = clamp_scale(scale);
	float u = EVERLIVE_OSD_HUB_SCALE * s;
	int popup_radius = uscale(8.0f, u);
	int popup_pad = uscale(5.0f, u);
	int row_radius = uscale(5.0f, u);
	int row_pad_x = uscale(10.0f, u);
	int row_h = uscale(EVERLIVE_OSD_POPUP_ROW_H, u);
	int row_gap = uscale(4.0f, u);
	int label_size = uscale(EVERLIVE_OSD_POPUP_TEXT_SIZE, u);
	int border = 1;
	int surf_pad = 1;
	int width;
	int height;
	int surf_w;
	int surf_h;
	int i;
	int count = 0;

	(void)above;
	if (!renderer || !out || !g_available || kind == EVERLIVE_OSD_POPUP_NONE)
		return false;
	if (popup_radius < 4)
		popup_radius = 4;
	if (popup_pad < 3)
		popup_pad = 3;
	if (row_radius < 3)
		row_radius = 3;
	if (row_pad_x < 6)
		row_pad_x = 6;
	if (row_h < 22)
		row_h = 22;
	if (row_gap < 2)
		row_gap = 2;
	if (label_size < 11)
		label_size = 11;

	out->card_row_count = 0;
	memset(&out->volume_mute_rect, 0, sizeof(out->volume_mute_rect));
	memset(out->card_rows, 0, sizeof(out->card_rows));

	if (kind == EVERLIVE_OSD_POPUP_ASPECT) {
		static const char *const labels[] = {
			"Auto", "16:9", "4:3", "Stretch"
		};
		int text_w = 0;
		int min_w = min_width > 0 ? min_width : 0;

		for (i = 0; i < 4; i++) {
			int w = text_width(labels[i], g_font_semibold,
					   label_size);

			if (w > text_w)
				text_w = w;
		}
		width = text_w + row_pad_x * 2 + (border + popup_pad) * 2;
		if (width < min_w)
			width = min_w;
		height = (border + popup_pad) * 2 + row_h * 4 + row_gap * 3;
	} else if (kind == EVERLIVE_OSD_POPUP_CARDS) {
		int dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
		int gap = uscale(EVERLIVE_OSD_GAP, u);
		int bus_size = uscale(EVERLIVE_OSD_KEY_SIZE, u);
		int pill_pad_x = uscale(6.0f, u);
		int bus_gap = uscale(16.0f, u);
		int min_w = min_width > 0 ? min_width : 0;
		int floor_w = uscale(240.0f, u);
		int max_w = uscale(540.0f, u);
		int max_row_w = 0;

		if (!cards || card_count <= 0)
			return false;
		count = card_count > EVERLIVE_OSD_MAX_CARDS ?
			EVERLIVE_OSD_MAX_CARDS : card_count;
		if (dot_size < 5)
			dot_size = 5;
		if (bus_size < 10)
			bus_size = 10;
		if (floor_w > min_w)
			min_w = floor_w;
		for (i = 0; i < count; i++) {
			const char *name = cards[i].display_name[0] ?
				cards[i].display_name :
				(cards[i].short_label[0] ?
				 cards[i].short_label : cards[i].id);
			int row_w = row_pad_x + dot_size + gap +
				text_width(name, g_font_semibold, label_size) +
				row_pad_x;

			if (cards[i].bus[0] &&
			    !strstr(name, cards[i].bus)) {
				int pill_w = text_width(cards[i].bus,
							g_font_mono,
							bus_size) +
					     pill_pad_x * 2;
				row_w += bus_gap + pill_w;
			}
			if (row_w > max_row_w)
				max_row_w = row_w;
		}
		width = max_row_w + (border + popup_pad) * 2;
		if (width < min_w)
			width = min_w;
		if (max_w > min_w && width > max_w)
			width = max_w;
		height = (border + popup_pad) * 2 + row_h * count +
			 (count > 1 ? row_gap * (count - 1) : 0);
	} else {
		int min_w = min_width > 0 ? min_width : 0;

		width = uscale(EVERLIVE_OSD_VOLUME_W, u);
		if (width < min_w)
			width = min_w;
		height = uscale(EVERLIVE_OSD_VOLUME_H, u);
	}
	if (width < 1 || height < 1)
		return false;

	surf_w = width + surf_pad * 2;
	surf_h = height + surf_pad * 2;
	surface = SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;
	SDL_FillRect(surface, NULL, 0);
	draw_rounded_box(surface, surf_pad, surf_pad, width, height,
			 popup_radius, EVERLIVE_OSD_CARD_BG,
			 EVERLIVE_OSD_CARD_ALPHA, (float)border,
			 EVERLIVE_OSD_GROUP_BORDER, 255);

	out->kind = kind;
	out->width = surf_w;
	out->height = surf_h;
	if (kind == EVERLIVE_OSD_POPUP_ASPECT) {
		static const char *const labels[] = {
			"Auto", "16:9", "4:3", "Stretch"
		};

		for (i = 0; i < 4; i++) {
			SDL_Rect row = {
				surf_pad + border + popup_pad,
				surf_pad + border + popup_pad +
					i * (row_h + row_gap),
				width - (border + popup_pad) * 2,
				row_h
			};
			bool selected = (i == selected_input);
			bool hovered = (i == hover_input);

			if (hovered) {
				draw_rounded_box(surface, row.x, row.y,
						 row.w, row.h, row_radius,
						 EVERLIVE_OSD_BLUE, 120,
						 0.0f, 0, 0);
			} else if (selected) {
				draw_rounded_box(surface, row.x, row.y,
						 row.w, row.h, row_radius,
						 EVERLIVE_OSD_BLUE, 77,
						 0.0f, 0, 0);
			}
			draw_text(surface, labels[i], g_font_semibold,
				  label_size, row.x + row_pad_x,
				  row.y + (row_h - text_height(g_font_semibold,
							       label_size)) / 2,
				  (selected || hovered) ?
					  EVERLIVE_OSD_ON_ACCENT :
					  EVERLIVE_OSD_TITLE, 255, NULL);
			out->aspect_rows[i] = row;
		}
	} else if (kind == EVERLIVE_OSD_POPUP_CARDS) {
		int dot_size = uscale(EVERLIVE_OSD_DOT_SIZE, u);
		int gap = uscale(EVERLIVE_OSD_GAP, u);
		int bus_size = uscale(EVERLIVE_OSD_KEY_SIZE, u);
		int pill_pad_x = uscale(6.0f, u);
		int pill_h = uscale(20.0f, u);
		int pill_radius = uscale(4.0f, u);
		int bus_gap = uscale(16.0f, u);

		if (dot_size < 5)
			dot_size = 5;
		if (bus_size < 10)
			bus_size = 10;
		out->card_row_count = count;
		for (i = 0; i < count; i++) {
			SDL_Rect row = {
				surf_pad + border + popup_pad,
				surf_pad + border + popup_pad +
					i * (row_h + row_gap),
				width - (border + popup_pad) * 2,
				row_h
			};
			bool selected = (i == selected_input);
			bool hovered = (i == hover_input);
			const char *name = cards[i].display_name[0] ?
				cards[i].display_name :
				(cards[i].short_label[0] ?
				 cards[i].short_label : cards[i].id);
			int name_x = row.x + row_pad_x + dot_size + gap;
			int pill_w = 0;
			int name_max_w;
			char name_buf[128];

			if (hovered) {
				draw_rounded_box(surface, row.x, row.y,
						 row.w, row.h, row_radius,
						 EVERLIVE_OSD_BLUE, 120,
						 0.0f, 0, 0);
			} else if (selected) {
				draw_rounded_box(surface, row.x, row.y,
						 row.w, row.h, row_radius,
						 EVERLIVE_OSD_BLUE, 77,
						 0.0f, 0, 0);
			}
			fill_circle_aa(surface,
				       (float)(row.x + row_pad_x) +
				       (float)dot_size * 0.5f,
				       (float)row.y + (float)row_h * 0.5f,
				       (float)dot_size * 0.5f,
				       selected ? EVERLIVE_OSD_LIVE :
						  EVERLIVE_OSD_LIVE_OFF,
				       255);
			if (cards[i].bus[0] && !strstr(name, cards[i].bus)) {
				int bus_w = text_width(cards[i].bus,
						       g_font_mono, bus_size);
				int bus_h = text_height(g_font_mono, bus_size);
				int pill_x;
				int pill_y;

				pill_w = bus_w + pill_pad_x * 2;
				pill_x = row.x + row.w - row_pad_x - pill_w;
				pill_y = row.y + (row_h - pill_h) / 2;
				draw_rounded_box(surface, pill_x, pill_y,
						 pill_w, pill_h, pill_radius,
						 EVERLIVE_OSD_SEGMENT_BG, 255,
						 (float)border,
						 EVERLIVE_OSD_CARD_BORDER,
						 255);
				draw_text(surface, cards[i].bus, g_font_mono,
					  bus_size,
					  pill_x + pill_pad_x,
					  pill_y + (pill_h - bus_h) / 2,
					  EVERLIVE_OSD_TEXT_MUTED,
					  255, NULL);
			}
			name_max_w = row.x + row.w - row_pad_x - name_x -
				     (pill_w > 0 ? pill_w + bus_gap : 0);
			if (name_max_w < 40)
				name_max_w = 40;
			elide_text(name, g_font_semibold, label_size,
				   name_max_w, name_buf, sizeof(name_buf));
			draw_text(surface, name_buf, g_font_semibold,
				  label_size, name_x,
				  row.y + (row_h - text_height(g_font_semibold,
							       label_size)) / 2,
				  (selected || hovered) ?
					  EVERLIVE_OSD_ON_ACCENT :
					  EVERLIVE_OSD_TITLE,
				  255, NULL);
			out->card_rows[i] = row;
		}
	} else {
		int pad_x = uscale(10.0f, u);
		int mute_btn = uscale(28.0f, u);
		int btn_radius = uscale(EVERLIVE_OSD_RADIUS_CONTROL, u);
		int icon_size = uscale(EVERLIVE_OSD_ICON_SIZE, u);
		int gap = uscale(EVERLIVE_OSD_GAP, u);
		int label_size_v = uscale(EVERLIVE_OSD_LABEL_SIZE, u);
		int label_w;
		int track_h = uscale(EVERLIVE_OSD_TRACK_H, u);
		int knob = uscale(EVERLIVE_OSD_KNOB_SIZE, u);
		int mute_x = surf_pad + pad_x;
		int mute_y = surf_pad + (height - mute_btn) / 2;
		int track_x = mute_x + mute_btn + gap;
		int track_w;
		int track_y = surf_pad + (height - track_h) / 2;
		int fill_w;
		int pct = volume_pct < 0 ? 0 :
			  (volume_pct > EVERLIVE_OSD_VOLUME_MAX ?
			   EVERLIVE_OSD_VOLUME_MAX : volume_pct);
		bool is_muted = muted || pct <= 0;
		char pct_text[16];
		int pct_w;
		int knob_r = knob / 2;
		int usable_w;
		int knob_cx;

		if (label_size_v < 11)
			label_size_v = 11;
		label_w = text_width("Muted", g_font_mono, label_size_v);
		if (text_width("100%", g_font_mono, label_size_v) > label_w)
			label_w = text_width("100%", g_font_mono, label_size_v);
		track_w = width - pad_x * 2 - mute_btn - gap * 2 - label_w;
		if (track_w < 1)
			track_w = 1;
		usable_w = track_w - knob_r * 2;
		if (usable_w < 1)
			usable_w = 1;
		knob_cx = track_x + knob_r +
			  (is_muted ? 0 :
			   (usable_w * pct + EVERLIVE_OSD_VOLUME_MAX / 2) /
			   EVERLIVE_OSD_VOLUME_MAX);
		fill_w = is_muted ? 0 : (knob_cx - track_x);
		draw_icon_button(surface, mute_x, mute_y,
				 mute_btn, btn_radius,
				 is_muted ? EVERLIVE_OSD_ICON_MUTE :
					    EVERLIVE_OSD_ICON_VOLUME,
				 icon_size,
				 EVERLIVE_OSD_DANGER_BG,
				 EVERLIVE_OSD_DANGER_BORDER,
				 is_muted ? EVERLIVE_OSD_DANGER :
					    EVERLIVE_OSD_TEXT_MUTED,
				 is_muted, hover_input == 0);
		out->volume_mute_rect.x = mute_x;
		out->volume_mute_rect.y = mute_y;
		out->volume_mute_rect.w = mute_btn;
		out->volume_mute_rect.h = mute_btn;

		draw_rounded_box(surface, track_x, track_y, track_w, track_h,
				 track_h / 2, EVERLIVE_OSD_TRACK, 255,
				 0.0f, 0, 0);
		if (fill_w > 0) {
			draw_rounded_box(surface, track_x, track_y, fill_w,
					 track_h, track_h / 2,
					 EVERLIVE_OSD_BLUE, 255, 0.0f, 0, 0);
		}
		fill_circle_aa(surface, (float)knob_cx,
			       (float)track_y + (float)track_h * 0.5f,
			       (float)knob_r, EVERLIVE_OSD_KNOB, 255);
		if (is_muted)
			snprintf(pct_text, sizeof(pct_text), "Muted");
		else
			snprintf(pct_text, sizeof(pct_text), "%d%%", pct);
		pct_w = text_width(pct_text, g_font_mono, label_size_v);
		draw_text(surface, pct_text, g_font_mono, label_size_v,
			  surf_pad + width - pad_x - pct_w,
			  surf_pad + (height - text_height(g_font_mono,
							   label_size_v)) / 2,
			  is_muted ? EVERLIVE_OSD_DANGER : EVERLIVE_OSD_TITLE,
			  255, NULL);
		out->volume_track.x = track_x + knob_r;
		out->volume_track.y = track_y;
		out->volume_track.w = usable_w;
		out->volume_track.h = track_h;
	}

	texture = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!texture)
		return false;
	SDL_SetTextureBlendMode(texture, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(texture, SDL_ScaleModeLinear);
	if (out->texture)
		SDL_DestroyTexture(out->texture);
	out->texture = texture;
	return true;
}

bool everlive_osd_build_text(SDL_Renderer *renderer, const char *text,
			     int viewport_h, SDL_Texture **texture,
			     int *width, int *height, int *scale_out)
{
	char copy[1024];
	char *lines[24];
	int line_count = 0;
	int max_w = 0;
	int line_h;
	int gap;
	int pad;
	int font_size;
	float s;
	SDL_Surface *surface;
	SDL_Texture *built;
	char *p;
	int y;

	if (!renderer || !texture || !g_available || !text)
		return false;
	s = clamp_scale((float)viewport_h / 1080.0f);
	font_size = iscale(16.0f * s);
	if (font_size < 11)
		font_size = 11;
	line_h = text_height(g_font_regular, font_size);
	gap = iscale(5.0f * s);
	pad = iscale(10.0f * s);

	snprintf(copy, sizeof(copy), "%s", text);
	lines[line_count++] = copy;
	for (p = copy; *p && line_count < (int)SDL_arraysize(lines); p++) {
		if (*p == '\n') {
			*p = '\0';
			lines[line_count++] = p + 1;
		}
	}
	for (int i = 0; i < line_count; i++) {
		int w = text_width(lines[i], g_font_regular, font_size);
		if (w > max_w)
			max_w = w;
	}
	if (max_w <= 0)
		return false;
	int surf_pad = 1;
	int w = max_w + pad * 2;
	int h = pad * 2 + line_count * line_h +
		(line_count - 1) * gap;
	int surf_w = w + surf_pad * 2;
	int surf_h = h + surf_pad * 2;

	surface = SDL_CreateRGBSurfaceWithFormat(0, surf_w, surf_h, 32,
						 SDL_PIXELFORMAT_ARGB8888);
	if (!surface)
		return false;
	SDL_FillRect(surface, NULL, 0);
	draw_rounded_box(surface, surf_pad, surf_pad, w, h, iscale(8.0f * s),
			 EVERLIVE_OSD_TOOLTIP_BG, 235,
			 1.0f, EVERLIVE_OSD_GROUP_BORDER, 255);
	y = surf_pad + pad;
	for (int i = 0; i < line_count; i++) {
		draw_text(surface, lines[i], g_font_regular, font_size,
			  surf_pad + pad, y, EVERLIVE_OSD_TITLE, 255, NULL);
		y += line_h + gap;
	}
	built = SDL_CreateTextureFromSurface(renderer, surface);
	SDL_FreeSurface(surface);
	if (!built)
		return false;
	SDL_SetTextureBlendMode(built, SDL_BLENDMODE_BLEND);
	SDL_SetTextureScaleMode(built, SDL_ScaleModeLinear);
	if (*texture)
		SDL_DestroyTexture(*texture);
	*texture = built;
	if (width)
		*width = surf_w;
	if (height)
		*height = surf_h;
	if (scale_out)
		*scale_out = (int)(s * 2.0f + 0.5f);
	return true;
}
