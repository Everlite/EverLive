/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_osd.c — QuickNav, OSD card/stats/popup, help overlay, and toasts */

#include "gc573_streamer_internal.h"

static struct everlive_osd_card g_card;
static struct everlive_osd_stats g_stats;
static struct everlive_osd_popup g_popup;
static enum everlive_osd_popup_kind g_popup_kind;
bool g_popup_open;
static bool g_popup_dragging;
static bool g_volume_dragging;
static bool g_popup_dirty;
static float g_popup_scale;
static int g_popup_selected;
static int g_popup_hover = -1;
static int g_popup_volume = 100;
static struct everlive_osd_card_entry g_osd_cards[EVERLIVE_OSD_MAX_CARDS];
static int g_osd_card_count;
static int g_osd_card_active = -1;
static bool g_osd_font_init_attempted;
static SDL_Rect g_card_dest;
static SDL_Rect g_stats_dest;
static SDL_Rect g_popup_dest;
enum everlive_osd_action g_stats_hover_action =
	EVERLIVE_OSD_ACTION_NONE;
bool g_stats_dirty;
static bool g_quicknav_forced;

/* Quick Navigation bar state: auto-wakes on mouse motion/click when enabled, auto-hides after 3s */
static uint64_t g_quicknav_wake_ms;
static bool g_quicknav_enabled = true;

void quicknav_wake(void)
{
	if (!g_quicknav_enabled)
		return;
	g_quicknav_wake_ms = now_ms();
}

void quicknav_force(void)
{
	g_quicknav_enabled = true;
	g_quicknav_forced = true;
	quicknav_wake();
}

void quicknav_hide(void)
{
	g_quicknav_enabled = false;
	g_quicknav_forced = false;
	g_quicknav_wake_ms = 0;
	g_popup_open = false;
	g_popup_dragging = false;
	g_volume_dragging = false;
	g_popup_kind = EVERLIVE_OSD_POPUP_NONE;
	g_popup_hover = -1;
	g_hover_action = EVERLIVE_OSD_ACTION_NONE;
	g_stats_hover_action = EVERLIVE_OSD_ACTION_NONE;
	g_stats_dirty = true;
}

bool quicknav_is_active(void)
{
	if (!g_quicknav_enabled)
		return false;
	if (g_popup_open || g_popup_dragging || g_volume_dragging ||
	    g_hover_action != EVERLIVE_OSD_ACTION_NONE)
		return true;
	return (now_ms() - g_quicknav_wake_ms < 3000ULL);
}

void quicknav_tick(void)
{
	if (g_quicknav_forced && !quicknav_is_active())
		g_quicknav_forced = false;
}

void quicknav_sync_cursor(void)
{
	static int last_cursor_state = -1;
	int show;

	if (g_parent_winid != 0)
		return;
	show = (quicknav_is_active() ||
		g_stats_hover_action != EVERLIVE_OSD_ACTION_NONE) ?
		SDL_ENABLE : SDL_DISABLE;
	if (show != last_cursor_state) {
		SDL_ShowCursor(show);
		last_cursor_state = show;
	}
}

/* Centred F1 help card; separate texture so the stats OSD stays intact. */
static struct osd_overlay g_help;
bool g_help_overlay;

static struct osd_overlay g_toast;
static uint64_t g_toast_until_ms;
static char g_toast_text[64];
static enum everlive_osd_tone g_toast_tone = EVERLIVE_OSD_TONE_NEUTRAL;
static int g_toast_scale;

/* Filled by the render loop for the OSD latency readout. */
static double g_osd_dma_ms;

void toast_destroy(void)
{
	if (g_toast.texture) {
		SDL_DestroyTexture(g_toast.texture);
		g_toast.texture = NULL;
	}
	g_toast.width = 0;
	g_toast.height = 0;
	g_toast.scale = 0;
	g_toast.text[0] = '\0';
	g_toast_until_ms = 0;
	g_toast_text[0] = '\0';
	g_toast_tone = EVERLIVE_OSD_TONE_NEUTRAL;
	g_toast_scale = 0;
}

void osd_destroy(void)
{
	everlive_osd_destroy_stats(&g_stats);
	everlive_osd_destroy_card(&g_card);
	everlive_osd_destroy_popup(&g_popup);
	g_popup_open = false;
	g_popup_kind = EVERLIVE_OSD_POPUP_NONE;
	g_popup_hover = -1;
	g_stats_hover_action = EVERLIVE_OSD_ACTION_NONE;
	g_stats_dirty = true;
	toast_destroy();
}

void help_destroy(void)
{
	if (g_help.texture) {
		SDL_DestroyTexture(g_help.texture);
		g_help.texture = NULL;
	}
	g_help.width = 0;
	g_help.height = 0;
	g_help.scale = 0;
	g_help.text[0] = '\0';
	/* The card belongs to the renderer that just went away. */
	g_help_overlay = false;
}

static bool osd_window_is_fullscreen(SDL_Window *window)
{
	Uint32 flags;

	if (!window)
		return false;
	flags = SDL_GetWindowFlags(window);
	return (flags & (SDL_WINDOW_FULLSCREEN |
			 SDL_WINDOW_FULLSCREEN_DESKTOP)) != 0;
}

static bool osd_card_active(SDL_Window *window)
{
	if (g_quicknav_forced)
		return true;
	if (g_osd_mode == OSD_MODE_CARD)
		return true;
	if (g_osd_mode == OSD_MODE_COMPACT)
		return false;
	return osd_window_is_fullscreen(window);
}

static void osd_output_label(char *out, size_t n, int w, int h,
			     bool interlaced, uint32_t rate_x100)
{
	double rate = (double)rate_x100 / 100.0;
	char scan = interlaced ? 'i' : 'p';

	switch (h) {
	case 2160:
		snprintf(out, n, "2160%c%.0f", scan, rate);
		break;
	case 1440:
		snprintf(out, n, "1440%c%.0f", scan, rate);
		break;
	case 1080:
		snprintf(out, n, "1080%c%.0f", scan, rate);
		break;
	case 720:
		snprintf(out, n, "720%c%.0f", scan, rate);
		break;
	default:
		snprintf(out, n, "%ux%u%c%.0f", (unsigned)w, (unsigned)h,
			 scan, rate);
		break;
	}
}

void osd_card_invalidate(void)
{
	g_card.cache_key[0] = '\0';
}

void osd_set_cards(const char *spec, int active)
{
	int count = everlive_osd_parse_cards(spec, g_osd_cards,
					     EVERLIVE_OSD_MAX_CARDS);

	g_osd_card_count = count;
	if (active >= 0 && active < count)
		g_osd_card_active = active;
	else
		g_osd_card_active = count > 0 ? 0 : -1;
	if (g_popup_open && g_popup_kind == EVERLIVE_OSD_POPUP_CARDS)
		g_popup_dirty = true;
	osd_card_invalidate();
}

void osd_position_changed(void)
{
	g_stats_dirty = true;
	g_popup_dirty = true;
	osd_card_invalidate();
}

static void osd_card_update(SDL_Renderer *renderer, SDL_Window *window,
			    uint32_t in_w, uint32_t in_h, bool interlaced,
			    uint32_t rate_x100, const char *chroma_text,
			    unsigned audio_ch, uint32_t audio_rate)
{
	char title[128];
	char details[220];
	char input_label[32];
	int win_w = 0;
	int win_h = 0;
	float scale;
	float gain;
	struct everlive_osd_snapshot snap;

	if (!renderer || !window)
		return;

	if (!everlive_osd_available()) {
		if (!g_osd_font_init_attempted) {
			g_osd_font_init_attempted = true;
			everlive_osd_init();
		}
		if (!everlive_osd_available())
			return;
	}

	SDL_GetWindowSize(window, &win_w, &win_h);
	if (win_w <= 0 || win_h <= 0)
		return;

	if (g_card.texture && g_card.cache_key[0] != '\0' &&
	    win_w == g_card.viewport_w && win_h == g_card.viewport_h)
		return;

	scale = (float)win_h / 1080.0f;
	if (in_w && in_h)
		osd_output_label(input_label, sizeof(input_label), in_w, in_h,
				 interlaced, rate_x100);
	else
		snprintf(input_label, sizeof(input_label), "No signal");
	snprintf(title, sizeof(title), "GC573");
	if (audio_ch == 0)
		audio_ch = 2;
	if (audio_rate == 0)
		audio_rate = 48000;
	snprintf(details, sizeof(details), "%s • %s • %u ch %u Hz",
		 input_label,
		 chroma_text && *chroma_text ? chroma_text : "YUV",
		 audio_ch, audio_rate);

	gain = float_from_bits(__atomic_load_n(&g_audio_gain_bits,
					      __ATOMIC_RELAXED));
	memset(&snap, 0, sizeof(snap));
	snap.title = title;
	snap.details = details;
	snap.cards = g_osd_card_count > 0 ? g_osd_cards : NULL;
	snap.card_count = g_osd_card_count;
	snap.active_card_index = g_osd_card_active;
	snap.signal_live = in_w > 0 && in_h > 0;
	snap.show_input = false;
	snap.input_index = -1;
	snap.aspect_index = g_aspect;
	snap.scale_integer = g_scale_mode == SCALE_INTEGER;
	snap.pip = false;
	snap.muted = __atomic_load_n(&g_audio_mute_flag, __ATOMIC_RELAXED) != 0;
	snap.fullscreen = osd_window_is_fullscreen(window);
	snap.recording = __atomic_load_n(&g_recording_flag, __ATOMIC_RELAXED) != 0;
	snap.stats_active = g_osd_enabled;
	snap.interactive = !g_headless;
	snap.hover_action = g_hover_action;
	snap.volume_pct = (int)(gain * 100.0f + 0.5f);

	if (!everlive_osd_build_card(renderer, &snap, scale, win_w, win_h,
				     &g_card))
		return;
}

static void osd_build(SDL_Renderer *renderer, int scale, const char *text,
		      struct osd_overlay *out)
{
	if (!renderer || !out)
		return;
	if (!everlive_osd_available()) {
		if (!g_osd_font_init_attempted) {
			g_osd_font_init_attempted = true;
			everlive_osd_init();
		}
		if (!everlive_osd_available())
			return;
	}
	if (!everlive_osd_build_text(renderer, text, 1080, &out->texture,
				     &out->width, &out->height, NULL))
		return;
	out->scale = scale;
	snprintf(out->text, sizeof(out->text), "%s", text);
}

static int osd_scale_for_height(int win_h)
{
	if (win_h >= 1800)
		return 3;
	if (win_h >= 1000)
		return 2;
	return 1;
}

/*
 * Latency read-out for the stats OSD.  The measurement jitters by a few tenths
 * of a millisecond every frame; feeding it straight into the text would
 * rebuild the whole text texture on nearly every present.  Quantise to 0.5 ms
 * and keep a 1 ms dead band, so the value only moves when it really moved.
 */
void osd_note_dma_age(uint64_t age_us)
{
	double ms = (double)age_us / 1000.0;
	double quantised = floor(ms * 2.0 + 0.5) / 2.0;

	if (quantised < 0.0)
		quantised = 0.0;
	if (g_osd_dma_ms <= 0.0 || fabs(quantised - g_osd_dma_ms) >= 1.0)
		g_osd_dma_ms = quantised;
}

static void stats_append(char *buf, size_t size, const char *text)
{
	size_t len;

	if (!text || !*text || size == 0)
		return;
	len = strlen(buf);
	if (len >= size - 1)
		return;
	snprintf(buf + len, size - len, "%s%s", len ? " · " : "", text);
}

void osd_update(SDL_Renderer *renderer, SDL_Window *window,
		uint32_t in_w, uint32_t in_h,
		uint32_t out_w, uint32_t out_h,
		bool interlaced,
		uint32_t rate_x100, double fps, const char *audio_text,
		unsigned audio_ch, uint32_t audio_rate,
		const char *hdr_text, const char *chroma_text)
{
	char header[64];
	char row1[384];
	char row2[384];
	char fields[320] = "";
	char fg[128];
	char tag[48];
	int max_width;
	int win_w = 0;
	int win_h = 0;
	float scale;
	bool signal_live = in_w > 0 && in_h > 0;
	bool muted = __atomic_load_n(&g_audio_mute_flag, __ATOMIC_RELAXED) != 0;
	float gain = float_from_bits(__atomic_load_n(&g_audio_gain_bits,
						     __ATOMIC_RELAXED));
	int vol = (int)(gain * 100.0f + 0.5f);
	static uint64_t last_hud_ms;
	uint64_t now_ms_val;

	(void)audio_text;
	if (!window)
		return;

	if (osd_card_active(window) && quicknav_is_active()) {
		osd_card_update(renderer, window, in_w, in_h, interlaced,
				rate_x100, chroma_text, audio_ch, audio_rate);
	}

	if (!g_osd_enabled) {
		if (g_stats.texture)
			everlive_osd_destroy_stats(&g_stats);
		g_stats_hover_action = EVERLIVE_OSD_ACTION_NONE;
		g_stats_dirty = false;
		return;
	}

	now_ms_val = now_ms();
	if (!g_stats_dirty && g_stats.texture &&
	    now_ms_val - last_hud_ms < 500)
		return;
	last_hud_ms = now_ms_val;
	g_stats_dirty = false;

	SDL_GetWindowSize(window, &win_w, &win_h);
	scale = (float)win_h / 1080.0f;

	everlive_osd_format_stats_header(header, sizeof(header), "GC573", -1);
	everlive_osd_format_stats_row1(row1, sizeof(row1), signal_live,
				       in_w, in_h, out_w, out_h, fps, NULL);

	if (signal_live)
		stats_append(fields, sizeof(fields), hdr_text);
	if (g_osd_dma_ms > 0.0) {
		snprintf(tag, sizeof(tag), "DMA %.1fms", g_osd_dma_ms);
		stats_append(fields, sizeof(fields), tag);
	}
	if (g_vsync)
		stats_append(fields, sizeof(fields), "VSync");
	framegen_describe(fg, sizeof(fg));
	if (fg[0])
		stats_append(fields, sizeof(fields), fg);

	everlive_osd_format_stats_row2(row2, sizeof(row2), signal_live,
				       "YUYV", aspect_name(g_aspect),
				       g_scale_mode == SCALE_INTEGER,
				       audio_ch, muted, vol,
				       fields[0] ? fields : NULL);

	max_width = everlive_osd_stats_max_width(win_w, g_card.width,
						 scale);
	everlive_osd_build_stats(renderer, header, signal_live, row1, row2,
				 max_width, g_stats_hover_action, scale,
				 win_w, win_h, &g_stats);
}

static void osd_scale_rect(SDL_Rect *dst, const SDL_Rect *src,
			   SDL_Renderer *renderer, int win_w, int win_h)
{
	int out_w = 0;
	int out_h = 0;

	if (src->w <= 0 || src->h <= 0 || win_w <= 0 || win_h <= 0 ||
	    !renderer || SDL_GetRendererOutputSize(renderer, &out_w, &out_h) < 0 ||
	    out_w <= 0 || out_h <= 0) {
		*dst = *src;
		return;
	}
	dst->x = lroundf((float)src->x * (float)out_w / (float)win_w);
	dst->y = lroundf((float)src->y * (float)out_h / (float)win_h);
	dst->w = lroundf((float)src->w * (float)out_w / (float)win_w);
	dst->h = lroundf((float)src->h * (float)out_h / (float)win_h);
}

static const struct everlive_osd_hitbox *osd_card_hit(
	enum everlive_osd_action action)
{
	for (int i = 0; i < g_card.hit_count; i++) {
		if (g_card.hits[i].action == action)
			return &g_card.hits[i];
	}
	return NULL;
}

static int osd_effective_cards(const struct everlive_osd_card_entry **out,
			       int *active_out)
{
	static const struct everlive_osd_card_entry fallback = {
		.id = "gc573",
		.short_label = "GC573",
		.display_name = "GC573 \xC2\xB7 Live Gamer 4K",
	};

	if (g_osd_card_count > 0) {
		if (out)
			*out = g_osd_cards;
		if (active_out)
			*active_out = g_osd_card_active;
		return g_osd_card_count;
	}
	if (out)
		*out = &fallback;
	if (active_out)
		*active_out = 0;
	return 1;
}

static void osd_popup_build(SDL_Renderer *renderer, float scale)
{
	if (!g_popup_open)
		return;
	{
		enum everlive_osd_action anchor_action =
			g_popup_kind == EVERLIVE_OSD_POPUP_ASPECT
				? EVERLIVE_OSD_ACTION_ASPECT
				: (g_popup_kind == EVERLIVE_OSD_POPUP_CARDS
					? EVERLIVE_OSD_ACTION_CARD
					: EVERLIVE_OSD_ACTION_NONE);
		const struct everlive_osd_hitbox *anchor =
			anchor_action != EVERLIVE_OSD_ACTION_NONE
				? osd_card_hit(anchor_action)
				: NULL;
		int min_width = anchor ? anchor->rect.w : 0;
		bool muted = __atomic_load_n(&g_audio_mute_flag,
					     __ATOMIC_RELAXED) != 0;
		const struct everlive_osd_card_entry *cards = NULL;
		int card_count = 0;

		if (g_popup_kind == EVERLIVE_OSD_POPUP_CARDS)
			card_count = osd_effective_cards(&cards, NULL);

		everlive_osd_build_popup(renderer, g_popup_kind,
					 g_popup_selected, g_popup_hover,
					 g_popup_volume, muted,
					 cards, card_count, min_width,
					 g_osd_pos == OSD_POS_BOTTOM, scale,
					 &g_popup);
	}
	g_popup_scale = scale;
	g_popup_dirty = false;
}

static void osd_render_popup(SDL_Renderer *renderer, int win_w, int win_h,
			     float scale)
{
	const struct everlive_osd_hitbox *anchor;
	enum everlive_osd_action action =
		g_popup_kind == EVERLIVE_OSD_POPUP_ASPECT
			? EVERLIVE_OSD_ACTION_ASPECT
			: (g_popup_kind == EVERLIVE_OSD_POPUP_CARDS
				? EVERLIVE_OSD_ACTION_CARD
				: EVERLIVE_OSD_ACTION_VOLUME);

	if (!g_popup_open)
		return;
	if (!g_popup.texture || g_popup_dirty ||
	    fabsf(g_popup_scale - scale) > 0.001f)
		osd_popup_build(renderer, scale);
	if (!g_popup.texture)
		return;
	anchor = osd_card_hit(action);
	if (!anchor)
		return;
	everlive_osd_place_popup(&g_popup_dest, &g_popup, &g_card_dest,
				 &anchor->rect, g_osd_pos == OSD_POS_BOTTOM,
				 scale, win_w, win_h);
	{
		SDL_Rect draw;

		osd_scale_rect(&draw, &g_popup_dest, renderer, win_w, win_h);
		SDL_RenderCopy(renderer, g_popup.texture, NULL, &draw);
	}
}

static void osd_render_tooltip(SDL_Renderer *renderer, int win_w, int win_h,
			       float scale);

void osd_render(SDL_Renderer *renderer, SDL_Window *window)
{
	int win_w = 0;
	int win_h = 0;
	bool card_visible;
	float scale;
	SDL_Rect dst;
	SDL_Rect draw;

	if (!window)
		return;

	SDL_GetWindowSize(window, &win_w, &win_h);
	scale = (float)win_h / 1080.0f;
	card_visible = osd_card_active(window) && quicknav_is_active() &&
		g_card.texture;
	if (card_visible) {
		everlive_osd_place_card(&dst, &g_card,
					g_osd_pos == OSD_POS_BOTTOM,
					scale, win_w, win_h);
		g_card_dest = dst;
		osd_scale_rect(&draw, &dst, renderer, win_w, win_h);
		SDL_RenderCopy(renderer, g_card.texture, NULL, &draw);
	}
	if (g_osd_enabled && g_stats.texture) {
		everlive_osd_place_stats(&g_stats_dest, &g_stats,
					 g_osd_pos == OSD_POS_BOTTOM,
					 &g_card_dest, card_visible, scale,
					 win_w, win_h);
		everlive_osd_render_stats(renderer, &g_stats, &g_stats_dest,
					  win_w, win_h);
	}
	if (card_visible)
		osd_render_tooltip(renderer, win_w, win_h, scale);
	if (card_visible)
		osd_render_popup(renderer, win_w, win_h, scale);
}

static int osd_volume_percent(void)
{
	float gain = float_from_bits(__atomic_load_n(&g_audio_gain_bits,
						     __ATOMIC_RELAXED));
	int pct = (int)(gain * 100.0f + 0.5f);

	return pct < 0 ? 0 :
	       (pct > EVERLIVE_OSD_VOLUME_MAX ? EVERLIVE_OSD_VOLUME_MAX : pct);
}

static void osd_apply_volume(int pct)
{
	if (pct < 0)
		pct = 0;
	if (pct > EVERLIVE_OSD_VOLUME_MAX)
		pct = EVERLIVE_OSD_VOLUME_MAX;
	__atomic_store_n(&g_audio_gain_bits,
			 float_to_bits((float)pct / 100.0f),
			 __ATOMIC_RELAXED);
	if (pct > 0)
		__atomic_store_n(&g_audio_mute_flag, 0, __ATOMIC_RELAXED);
	g_popup_volume = pct;
	g_popup_dirty = true;
	osd_card_invalidate();
}

static void osd_apply_mute(bool muted)
{
	__atomic_store_n(&g_audio_mute_flag, muted ? 1 : 0, __ATOMIC_RELAXED);
	osd_card_invalidate();
}

static void osd_toggle_fullscreen(SDL_Window *window)
{
	uint32_t flags;
	bool enable;

	if (g_parent_winid != 0) {
		printf("[HUB] TOGGLE_FULLSCREEN\n");
		fflush(stdout);
		return;
	}
	flags = SDL_GetWindowFlags(window);
	enable = !(flags & SDL_WINDOW_FULLSCREEN_DESKTOP);
	SDL_SetWindowFullscreen(window, enable ?
				SDL_WINDOW_FULLSCREEN_DESKTOP : 0);
	osd_card_invalidate();
}

static void osd_cycle_scale(SDL_Window *window)
{
	char title[128];
	char message[64];
	const char *label;

	g_scale_mode = (enum stream_scale)
		((g_scale_mode + 1) % SCALE_COUNT);
	label = g_scale_mode == SCALE_INTEGER ? "Integer" : "Bilinear";
	snprintf(title, sizeof(title), "EverLive — Scaling: %s", label);
	snprintf(message, sizeof(message), "Scale: %s", label);
	SDL_SetWindowTitle(window, title);
	toast_trigger(message);
	osd_card_invalidate();
}

static void osd_open_popup(enum everlive_osd_popup_kind kind)
{
	g_popup_hover = -1;
	g_popup_kind = kind;
	g_popup_open = true;
	g_popup_dirty = true;
	if (kind == EVERLIVE_OSD_POPUP_VOLUME)
		g_popup_volume = osd_volume_percent();
	if (kind == EVERLIVE_OSD_POPUP_ASPECT)
		g_popup_selected = g_aspect;
	everlive_osd_destroy_popup(&g_popup);
	osd_card_invalidate();
}

void osd_close_popup(void)
{
	g_popup_open = false;
	g_popup_dragging = false;
	g_volume_dragging = false;
	g_popup_kind = EVERLIVE_OSD_POPUP_NONE;
	g_popup_hover = -1;
	everlive_osd_destroy_popup(&g_popup);
}

static enum everlive_osd_action osd_hit_card_raw(int x, int y)
{
	SDL_Point point = { x - g_card_dest.x, y - g_card_dest.y };

	if (!g_card.texture || g_card_dest.w <= 0)
		return EVERLIVE_OSD_ACTION_NONE;
	for (int i = 0; i < g_card.hit_count; i++) {
		if (SDL_PointInRect(&point, &g_card.hits[i].rect))
			return g_card.hits[i].action;
	}
	return EVERLIVE_OSD_ACTION_NONE;
}

static enum everlive_osd_action osd_hit_card(int x, int y)
{
	enum everlive_osd_action hit = osd_hit_card_raw(x, y);

	if (getenv("EVERLIVE_OSD_DEBUG"))
		fprintf(stderr,
			"[OSD] click %d,%d local=%d,%d dest=%d,%d %dx%d gen=%u hit=%d\n",
			x, y, x - g_card_dest.x, y - g_card_dest.y,
			g_card_dest.x, g_card_dest.y, g_card_dest.w,
			g_card_dest.h, g_card.generation, hit);
	return hit;
}

static enum everlive_osd_action osd_hit_stats_raw(int x, int y)
{
	const struct everlive_osd_hitbox *hit;

	if (!g_stats.texture || g_stats_dest.w <= 0)
		return EVERLIVE_OSD_ACTION_NONE;
	hit = everlive_osd_stats_hit(&g_stats, x - g_stats_dest.x,
				     y - g_stats_dest.y);
	return hit ? hit->action : EVERLIVE_OSD_ACTION_NONE;
}

static void osd_set_stats_hover(enum everlive_osd_action action)
{
	if (g_stats_hover_action == action)
		return;
	g_stats_hover_action = action;
	g_stats_dirty = true;
	if (getenv("EVERLIVE_OSD_DEBUG"))
		fprintf(stderr, "[OSD] stats hover=%d\n", action);
}

void osd_set_hover(enum everlive_osd_action action)
{
	enum everlive_osd_action old = g_hover_action;
	bool visual_old;
	bool visual_new;

	if (old == action)
		return;
	g_hover_action = action;
	visual_old = old != EVERLIVE_OSD_ACTION_NONE &&
		     old != EVERLIVE_OSD_ACTION_INFO;
	visual_new = action != EVERLIVE_OSD_ACTION_NONE &&
		     action != EVERLIVE_OSD_ACTION_INFO;
	if (visual_old || visual_new)
		osd_card_invalidate();
	if (getenv("EVERLIVE_OSD_DEBUG"))
		fprintf(stderr, "[OSD] hover=%d\n", action);
}

void osd_update_hover(SDL_Window *window, int x, int y)
{
	int win_w = 0;
	int win_h = 0;
	bool card_visible;
	enum everlive_osd_action card_hit;
	enum everlive_osd_action stats_hit;
	float scale;

	if (!window || g_headless || g_popup_open) {
		osd_set_hover(EVERLIVE_OSD_ACTION_NONE);
		osd_set_stats_hover(EVERLIVE_OSD_ACTION_NONE);
		return;
	}
	SDL_GetWindowSize(window, &win_w, &win_h);
	if (win_w <= 0 || win_h <= 0 || x < 0 || y < 0 ||
	    x >= win_w || y >= win_h) {
		osd_set_hover(EVERLIVE_OSD_ACTION_NONE);
		osd_set_stats_hover(EVERLIVE_OSD_ACTION_NONE);
		return;
	}
	scale = (float)win_h / 1080.0f;
	card_visible = osd_card_active(window) && quicknav_is_active() &&
		g_card.texture;
	if (card_visible)
		everlive_osd_place_card(&g_card_dest, &g_card,
					g_osd_pos == OSD_POS_BOTTOM,
					scale, win_w, win_h);
	if (g_osd_enabled && g_stats.texture)
		everlive_osd_place_stats(&g_stats_dest, &g_stats,
					 g_osd_pos == OSD_POS_BOTTOM,
					 &g_card_dest, card_visible, scale,
					 win_w, win_h);
	stats_hit = g_osd_enabled && g_stats.texture ?
		osd_hit_stats_raw(x, y) : EVERLIVE_OSD_ACTION_NONE;
	card_hit = card_visible ? osd_hit_card_raw(x, y) :
		EVERLIVE_OSD_ACTION_NONE;
	if (stats_hit != EVERLIVE_OSD_ACTION_NONE) {
		osd_set_stats_hover(stats_hit);
		osd_set_hover(EVERLIVE_OSD_ACTION_NONE);
	} else {
		osd_set_stats_hover(EVERLIVE_OSD_ACTION_NONE);
		osd_set_hover(card_hit);
	}
}

static void osd_render_tooltip(SDL_Renderer *renderer, int win_w, int win_h,
			       float scale)
{
	const struct everlive_osd_hitbox *anchor;
	SDL_Rect screen;

	if (g_popup_open || g_volume_dragging ||
	    g_hover_action == EVERLIVE_OSD_ACTION_NONE)
		return;
	anchor = osd_card_hit(g_hover_action);
	if (!anchor)
		return;
	screen.x = g_card_dest.x + anchor->rect.x;
	screen.y = g_card_dest.y + anchor->rect.y;
	screen.w = anchor->rect.w;
	screen.h = anchor->rect.h;
	if (g_hover_action == EVERLIVE_OSD_ACTION_INFO) {
		if (everlive_osd_build_details(renderer, &g_card, scale))
			everlive_osd_render_details(renderer, &g_card, &screen,
						    win_w, win_h);
		return;
	}
	if (everlive_osd_build_tooltip(renderer, &g_card, g_hover_action,
				       scale))
		everlive_osd_render_tooltip(renderer, &g_card, &screen,
					    win_w, win_h);
}

static void osd_inline_volume_event(int x, bool press)
{
	SDL_Rect track = g_card.volume_track;
	int rel;
	int pct;

	if (track.w <= 0)
		return;
	rel = x - (g_card_dest.x + track.x);
	if (rel < 0)
		rel = 0;
	if (rel > track.w)
		rel = track.w;
	pct = (rel * EVERLIVE_OSD_VOLUME_MAX + track.w / 2) / track.w;
	if (press)
		g_volume_dragging = true;
	if (g_volume_dragging)
		osd_apply_volume(pct);
}

static bool osd_volume_track_event(int x, bool press)
{
	SDL_Rect track = g_popup.volume_track;
	int rel;
	int pct;

	if (!g_popup_open || g_popup.kind != EVERLIVE_OSD_POPUP_VOLUME)
		return false;
	rel = x - (g_popup_dest.x + track.x);
	if (rel < 0)
		rel = 0;
	if (rel > track.w)
		rel = track.w;
	pct = track.w > 0 ?
		(rel * EVERLIVE_OSD_VOLUME_MAX + track.w / 2) / track.w : 0;
	if (press)
		g_popup_dragging = true;
	if (g_popup_dragging)
		osd_apply_volume(pct);
	return true;
}

void osd_update_popup_hover(int x, int y)
{
	SDL_Point point = { x, y };
	SDL_Point local;
	int hover = -1;
	int i;

	if (!g_popup_open) {
		if (g_popup_hover != -1)
			g_popup_hover = -1;
		return;
	}
	if (g_popup_dest.w > 0 && SDL_PointInRect(&point, &g_popup_dest)) {
		local.x = x - g_popup_dest.x;
		local.y = y - g_popup_dest.y;
		if (g_popup.kind == EVERLIVE_OSD_POPUP_ASPECT) {
			for (i = 0; i < 4; i++) {
				if (SDL_PointInRect(&local,
						    &g_popup.aspect_rows[i])) {
					hover = i;
					break;
				}
			}
		} else if (g_popup.kind == EVERLIVE_OSD_POPUP_CARDS) {
			for (i = 0; i < g_popup.card_row_count; i++) {
				if (SDL_PointInRect(&local,
						    &g_popup.card_rows[i])) {
					hover = i;
					break;
				}
			}
		} else if (g_popup.kind == EVERLIVE_OSD_POPUP_VOLUME) {
			if (SDL_PointInRect(&local, &g_popup.volume_mute_rect))
				hover = 0;
		}
	}
	if (hover != g_popup_hover) {
		g_popup_hover = hover;
		g_popup_dirty = true;
	}
}

bool osd_handle_mouse(SDL_Window *window, const SDL_Event *event)
{
	enum everlive_osd_action action;
	enum everlive_osd_action stats_action;
	bool card_mode;
	bool card_visible;
	SDL_Point point;
	int x;
	int y;

	if (!window || g_headless)
		return false;
	card_mode = osd_card_active(window);
	card_visible = card_mode && quicknav_is_active() && g_card.texture;
	if (!card_mode && !(g_osd_enabled && g_stats.texture))
		return false;

	if (card_mode && event->type == SDL_MOUSEMOTION) {
		if (event->motion.xrel != 0 || event->motion.yrel != 0)
			quicknav_wake();
	} else if (card_mode && event->type == SDL_MOUSEBUTTONDOWN) {
		quicknav_wake();
	}

	{
		int win_w = 0;
		int win_h = 0;

		SDL_GetWindowSize(window, &win_w, &win_h);
		if (card_visible && win_w > 0 && win_h > 0) {
			everlive_osd_place_card(&g_card_dest, &g_card,
						g_osd_pos == OSD_POS_BOTTOM,
						(float)win_h / 1080.0f,
						win_w, win_h);
		}
	}
	if (event->type == SDL_MOUSEMOTION)
		osd_update_hover(window, event->motion.x, event->motion.y);
	else if (event->type == SDL_MOUSEBUTTONDOWN ||
		 event->type == SDL_MOUSEBUTTONUP)
		osd_update_hover(window, event->button.x, event->button.y);
	if (g_popup_open) {
		if (event->type == SDL_MOUSEMOTION)
			osd_update_popup_hover(event->motion.x, event->motion.y);
		else if (event->type == SDL_MOUSEBUTTONDOWN ||
			 event->type == SDL_MOUSEBUTTONUP)
			osd_update_popup_hover(event->button.x, event->button.y);
	}

	if (event->type == SDL_MOUSEBUTTONUP && event->button.button == SDL_BUTTON_LEFT) {
		bool was_dragging = g_popup_dragging || g_volume_dragging;

		g_popup_dragging = false;
		g_volume_dragging = false;
		return was_dragging;
	}
	if (event->type == SDL_MOUSEMOTION) {
		if (g_volume_dragging) {
			osd_inline_volume_event(event->motion.x, false);
			return true;
		}
		if (g_popup_dragging)
			return osd_volume_track_event(event->motion.x, false);
		return false;
	}
	if (event->type == SDL_MOUSEBUTTONDOWN &&
	    event->button.button == SDL_BUTTON_RIGHT) {
		action = card_visible ?
			osd_hit_card_raw(event->button.x, event->button.y) :
			EVERLIVE_OSD_ACTION_NONE;
		if (action == EVERLIVE_OSD_ACTION_VOLUME) {
			bool next = __atomic_load_n(&g_audio_mute_flag,
						    __ATOMIC_RELAXED) == 0;
			osd_apply_mute(next);
			toast_trigger(next ? "Mute: On" : "Mute: Off");
			g_popup_dirty = true;
			return true;
		}
		return false;
	}
	if (event->type != SDL_MOUSEBUTTONDOWN ||
	    event->button.button != SDL_BUTTON_LEFT)
		return false;
	x = event->button.x;
	y = event->button.y;

	if (g_popup_open) {
		/* Window-space first; popup internals use local space. */
		point.x = x;
		point.y = y;
		if (g_popup_dest.w > 0 && SDL_PointInRect(&point, &g_popup_dest)) {
			SDL_Point local = { x - g_popup_dest.x,
					    y - g_popup_dest.y };

			if (g_popup.kind == EVERLIVE_OSD_POPUP_VOLUME) {
				if (SDL_PointInRect(&local,
						    &g_popup.volume_mute_rect)) {
					bool next = __atomic_load_n(
						&g_audio_mute_flag,
						__ATOMIC_RELAXED) == 0;
					osd_apply_mute(next);
					toast_trigger(next ? "Mute: On" :
							     "Mute: Off");
					g_popup_dirty = true;
				} else {
					osd_volume_track_event(x, true);
				}
			} else if (g_popup.kind == EVERLIVE_OSD_POPUP_CARDS) {
				int i;

				for (i = 0; i < g_popup.card_row_count &&
					    i < g_osd_card_count; i++) {
					if (SDL_PointInRect(&local,
							    &g_popup.card_rows[i])) {
						if (i != g_osd_card_active &&
						    g_osd_cards[i].id[0]) {
							char msg[96];

							printf("[HUB] SWITCH_CARD %s\n",
							       g_osd_cards[i].id);
							fflush(stdout);
							snprintf(msg, sizeof(msg),
								 "Switching to %s...",
								 g_osd_cards[i].short_label[0] ?
								 g_osd_cards[i].short_label :
								 g_osd_cards[i].id);
							toast_trigger(msg);
						}
						break;
					}
				}
				osd_close_popup();
			} else if (g_popup.kind == EVERLIVE_OSD_POPUP_ASPECT) {
				static const char *const names[] = {
					"Auto", "16:9", "4:3", "Stretch"
				};
				SDL_Point local = { x - g_popup_dest.x,
						    y - g_popup_dest.y };
				int i;

				for (i = 0; i < 4; i++) {
					if (SDL_PointInRect(&local,
							    &g_popup.aspect_rows[i])) {
						char msg[64];

						g_aspect = (enum stream_aspect)i;
						snprintf(msg, sizeof(msg),
							 "Aspect: %s", names[i]);
						toast_trigger(msg);
						osd_card_invalidate();
						break;
					}
				}
				osd_close_popup();
			}
			return true;
		}
		osd_close_popup();
	}

	stats_action = (g_osd_enabled && g_stats.texture) ?
		osd_hit_stats_raw(x, y) : EVERLIVE_OSD_ACTION_NONE;
	if (stats_action != EVERLIVE_OSD_ACTION_NONE) {
		if (stats_action == EVERLIVE_OSD_ACTION_STATS_CLOSE) {
			g_osd_enabled = false;
			everlive_osd_destroy_stats(&g_stats);
			g_stats_hover_action = EVERLIVE_OSD_ACTION_NONE;
			g_stats_dirty = true;
			osd_card_invalidate();
			toast_trigger("Performance HUD: Off");
		}
		return true;
	}
	action = card_visible ? osd_hit_card(x, y) : EVERLIVE_OSD_ACTION_NONE;
	if (event->button.clicks >= 2 &&
	    action == EVERLIVE_OSD_ACTION_NONE) {
		osd_toggle_fullscreen(window);
		toast_trigger("Fullscreen toggled");
		return true;
	}
	switch (action) {
	case EVERLIVE_OSD_ACTION_CARD:
		if (g_popup_open &&
		    g_popup.kind == EVERLIVE_OSD_POPUP_CARDS) {
			osd_close_popup();
		} else {
			int active_card = 0;

			(void)osd_effective_cards(NULL, &active_card);
			g_popup_selected = active_card;
			osd_open_popup(EVERLIVE_OSD_POPUP_CARDS);
		}
		break;
	case EVERLIVE_OSD_ACTION_ASPECT:
		osd_open_popup(EVERLIVE_OSD_POPUP_ASPECT);
		break;
	case EVERLIVE_OSD_ACTION_SCALE:
		osd_cycle_scale(window);
		break;
	case EVERLIVE_OSD_ACTION_VOLUME:
		osd_inline_volume_event(x, true);
		break;
	case EVERLIVE_OSD_ACTION_MUTE: {
		bool next = __atomic_load_n(&g_audio_mute_flag,
					    __ATOMIC_RELAXED) == 0;

		osd_apply_mute(next);
		toast_trigger(next ? "Mute: On" : "Mute: Off");
		break;
	}
	case EVERLIVE_OSD_ACTION_FULLSCREEN:
		osd_toggle_fullscreen(window);
		toast_trigger("Fullscreen toggled");
		break;
	case EVERLIVE_OSD_ACTION_RECORD:
		printf("[HUB] TOGGLE_RECORD\n");
		fflush(stdout);
		break;
	case EVERLIVE_OSD_ACTION_STATS:
		g_osd_enabled = !g_osd_enabled;
		g_stats_hover_action = EVERLIVE_OSD_ACTION_NONE;
		g_stats_dirty = true;
		toast_trigger(g_osd_enabled ? "Performance HUD: On" : "Performance HUD: Off");
		osd_card_invalidate();
		break;
	case EVERLIVE_OSD_ACTION_HIDE:
		quicknav_hide();
		toast_trigger("Quick Nav: hidden");
		printf("[OSD] Quick Nav: off\n");
		fflush(stdout);
		break;
	default:
		break;
	}
	return action != EVERLIVE_OSD_ACTION_NONE;
}


/* F1 help card.  Built lazily, re-rasterised only on scale or text change. */
static const char g_help_text[] =
	"EVERLIVE HOTKEYS\n"
	"F11 / F    Fullscreen\n"
	"1 / L      Scaling (Fit / Integer)\n"
	"G          Frame Generation (Off / 60->120 / 30->60)\n"
	"A          Aspect Ratio (Auto/16:9/4:3/Stretch)\n"
	"H          HDR Filmic Tonemap Toggle\n"
	"Up / Down  Volume Up / Down (5%) [or + / -]\n"
	"M          Audio Mute Toggle\n"
	"P          OSD Position (TR/BR/BL/TL)\n"
	"Tab / I    OSD Performance Overlay Toggle\n"
	"O          Quick Navigation Bar Toggle\n"
	"F1 / ?     Close Help Overlay\n"
	"Esc / Q    Quit Streamer";

void help_render(SDL_Renderer *renderer, SDL_Window *window)
{
	int win_w = 0;
	int win_h = 0;
	int scale;
	SDL_Rect dst;

	if (!g_help_overlay)
		return;

	SDL_GetWindowSize(window, &win_w, &win_h);
	if (win_w <= 0 || win_h <= 0)
		return;

	scale = osd_scale_for_height(win_h);
	if (scale != g_help.scale || strcmp(g_help.text, g_help_text) != 0)
		osd_build(renderer, scale, g_help_text, &g_help);
	if (!g_help.texture)
		return;

	dst.w = g_help.width;
	dst.h = g_help.height;
	dst.x = (win_w - dst.w) / 2;
	dst.y = (win_h - dst.h) / 2;
	if (dst.x < 0)
		dst.x = 0;
	if (dst.y < 0)
		dst.y = 0;

	SDL_RenderCopy(renderer, g_help.texture, NULL, &dst);
}

static void toast_trigger_tone(const char *msg, enum everlive_osd_tone tone)
{
	struct timespec ts;

	if (!msg || !*msg)
		return;
	snprintf(g_toast_text, sizeof(g_toast_text), "%s", msg);
	g_toast_tone = tone;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	g_toast_until_ms = (uint64_t)ts.tv_sec * 1000U +
			   (uint64_t)(ts.tv_nsec / 1000000L) + 2500U;
}

void toast_trigger(const char *msg)
{
	toast_trigger_tone(msg, EVERLIVE_OSD_TONE_NEUTRAL);
}

void toast_render(SDL_Renderer *renderer, SDL_Window *window)
{
	struct timespec ts;

	if (g_popup_open)
		return;
	uint64_t now;
	int win_w = 0;
	int win_h = 0;
	int scale;
	int scale_key;
	SDL_Rect dst;

	if (!g_toast_text[0])
		return;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	now = (uint64_t)ts.tv_sec * 1000U + (uint64_t)(ts.tv_nsec / 1000000L);
	if (now >= g_toast_until_ms)
		return;

	SDL_GetWindowSize(window, &win_w, &win_h);
	if (win_w <= 0 || win_h <= 0)
		return;

	scale = osd_scale_for_height(win_h);
	scale_key = (int)((float)win_h / 1080.0f * 1000.0f + 0.5f);
	if (g_toast.texture &&
	    g_toast_scale == scale_key &&
	    strcmp(g_toast.text, g_toast_text) == 0)
		goto have_toast;
	if (!everlive_osd_build_toast(renderer, g_toast_text, g_toast_tone,
				      win_h, &g_toast.texture,
				      &g_toast.width, &g_toast.height,
				      &g_toast_scale))
		return;
	g_toast.scale = scale;
	snprintf(g_toast.text, sizeof(g_toast.text), "%s", g_toast_text);
have_toast:
	if (!g_toast.texture)
		return;

	dst.w = g_toast.width;
	dst.h = g_toast.height;
	dst.x = (win_w - dst.w) / 2;
	{
		int gap = (int)(EVERLIVE_OSD_NOTIFY_GAP *
				EVERLIVE_OSD_HUB_SCALE *
				(float)win_h / 1080.0f + 0.5f);
		int edge = (int)(EVERLIVE_OSD_BAR_PAD_X *
				 EVERLIVE_OSD_HUB_SCALE *
				 (float)win_h / 1080.0f + 0.5f);

		if (gap < 6)
			gap = 6;
		if (edge < 8)
			edge = 8;
		if (g_osd_enabled && g_stats.texture &&
		    g_stats_dest.h > 0) {
			if (g_osd_pos == OSD_POS_BOTTOM)
				dst.y = g_stats_dest.y - dst.h - gap;
			else
				dst.y = g_stats_dest.y + g_stats_dest.h + gap;
		} else if (osd_card_active(window) &&
			   quicknav_is_active() && g_card_dest.h > 0) {
			if (g_osd_pos == OSD_POS_BOTTOM)
				dst.y = g_card_dest.y - dst.h - gap;
			else
				dst.y = g_card_dest.y + g_card_dest.h + gap;
		} else {
			dst.y = g_osd_pos == OSD_POS_BOTTOM ?
				win_h - dst.h - edge : edge;
		}
	}
	if (dst.x < 8)
		dst.x = 8;
	if (dst.y < 8)
		dst.y = 8;
	if (dst.y + dst.h > win_h - 8)
		dst.y = win_h - dst.h - 8;

	SDL_RenderCopy(renderer, g_toast.texture, NULL, &dst);
}

