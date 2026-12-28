/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_framegen.c — Frame generation (lsfg-vk) config, Vulkan window & pacer */

#include "gc573_streamer_internal.h"

const char *framegen_mode_name(int mode)
{
	return everlive_fg_mode_name(mode);
}

bool framegen_path_wanted(void)
{
	return g_fg_config.mode != EVERLIVE_FG_OFF;
}

/* Driver the current mode asks for; a Vulkan failure pins us to OpenGL. */
enum present_driver framegen_desired_driver(void)
{
	if (!g_fg_fallback && framegen_path_wanted())
		return PRESENT_DRIVER_VULKAN;
	return PRESENT_DRIVER_OPENGL;
}

static unsigned int g_fg_source_hz_x100;

void framegen_sync_pacer(void)
{
	struct everlive_fg_config cfg;
	struct everlive_fg_stats st;
	double source_hz;
	double target_hz;

	pthread_mutex_lock(&g_framegen_lock);
	cfg = g_fg_config;
	if (g_framegen)
		everlive_framegen_get_stats(g_framegen, &st);
	else
		memset(&st, 0, sizeof(st));
	pthread_mutex_unlock(&g_framegen_lock);

	source_hz = (double)g_fg_source_hz_x100 / 100.0;
	if (st.deduplicator_active && cfg.mode != EVERLIVE_FG_30_TO_60 &&
	    (source_hz <= 0.0 || source_hz > 45.0))
		source_hz = (source_hz >= 20.0 ? source_hz : 60.0) * 0.5;
	target_hz = everlive_fg_target_output_hz(&cfg, source_hz);
	everlive_fg_update_pacer_hz(target_hz);
}

void framegen_apply_config(void)
{
	struct everlive_fg_config cfg;

	pthread_mutex_lock(&g_framegen_lock);
	cfg = g_fg_config;
	if (g_framegen)
		everlive_framegen_set_config(g_framegen, &g_fg_config);
	pthread_mutex_unlock(&g_framegen_lock);
	everlive_fg_update_native_config(&cfg);
	framegen_sync_pacer();
}

/* Runs on the capture thread for every accepted frame copied into the ring. */
void framegen_frame_filter(uint8_t *yuyv, uint32_t width,
				  uint32_t height, void *opaque)
{
	(void)opaque;
	if (gc573_hdr_active())
		gc573_hdr_tonemap_yuyv(yuyv, width, height);
}

void framegen_describe(char *out, size_t len)
{
	struct everlive_fg_stats st;
	bool ready;

	out[0] = '\0';

	pthread_mutex_lock(&g_framegen_lock);
	if (!g_framegen) {
		pthread_mutex_unlock(&g_framegen_lock);
		return;
	}
	everlive_framegen_get_stats(g_framegen, &st);
	pthread_mutex_unlock(&g_framegen_lock);

	if (st.mode == EVERLIVE_FG_OFF)
		return;

	int mult = st.multiplier > 1 ? st.multiplier : 2;
	const char *tag = st.native_backend ? "Native FG" : "LSFG";
	ready = st.layer_found && st.dll_found && st.vulkan_active;
	if (!ready) {
		const char *why = !st.layer_found ? "LAYER" :
				  (!st.dll_found ? "DLL" : "VULKAN");

		snprintf(out, len, "%s %dx [MISSING %s]", tag, mult, why);
		return;
	}

	if (st.deduplicator_active)
		snprintf(out, len, "%s %dx (30p): %.1f -> %.1f FPS | Flow %d%%",
			 tag, mult,
			 st.unique_fps > 0.5 ? st.unique_fps : st.present_fps,
			 st.output_fps,
			 (int)(st.flow_scale * 100.0f + 0.5f));
	else
		snprintf(out, len, "%s %dx: %.1f -> %.1f FPS",
			 tag, mult, st.present_fps, st.output_fps);
}

void framegen_teardown(void)
{
	pthread_mutex_lock(&g_framegen_lock);
	if (g_framegen) {
		everlive_framegen_destroy(g_framegen);
		g_framegen = NULL;
	}
	pthread_mutex_unlock(&g_framegen_lock);
	g_present_driver = PRESENT_DRIVER_OPENGL;
}

/*
 * Point the process at lsfg-vk before SDL creates the Vulkan instance.  The
 * probe is re-run on every open so installing the layer or Lossless Scaling
 * while the Hub is running is picked up by the next presentation rebuild.
 */
bool framegen_prepare_vulkan(void)
{
	struct everlive_fg_probe probe;
	struct everlive_fg_config cfg;
	bool ready;

	pthread_mutex_lock(&g_framegen_lock);
	cfg = g_fg_config;
	pthread_mutex_unlock(&g_framegen_lock);

	ready = everlive_fg_apply_env(&cfg, &probe);
	everlive_fg_write_toml(&cfg, &probe);
	/*
	 * Pacer Layer: disabled for both LSFG and AFMF when input is high refresh (> 90 Hz).
	 * LSFG-VK and AFMF have their own internal presentation pacing. A downstream pacer layer
	 * intercepts both real and companion frames and sleeps in the render thread, cutting 120 FPS in half.
	 */
	everlive_fg_update_pacer_hz(0.0);

	pthread_mutex_lock(&g_framegen_lock);
	if (g_framegen) {
		everlive_framegen_set_probe(g_framegen, &probe);
		everlive_framegen_set_config(g_framegen, &cfg);
	}
	pthread_mutex_unlock(&g_framegen_lock);

	if (!ready) {
		pr_warn("lsfg-vk incomplete: layer %s, lsfg-vk.dll %s "
			"(select 'lsfg-vk' beta in Steam -> Lossless Scaling -> Properties -> Betas)",
			probe.layer_found ? "found" : "missing",
			probe.dll_found ? probe.dll_path : "missing");
		pr_warn("Frame generation will present without 2x until this is fixed");
	}
	return ready;
}

/*
 * Native child-window embedding (Veyra videoHost pattern).
 *
 * When g_parent_winid is non-zero, the SDL2 presentation window is created
 * borderless and reparented directly into the Qt host widget's native X11
 * window.  The GPU presents straight to the child surface without passing
 * through Qt compositing (0.0 ms added latency).
 */

int framegen_create_window(SDL_Window **window, Uint32 flags)
{
	int x = g_parent_winid ? 0 : SDL_WINDOWPOS_CENTERED;
	int y = g_parent_winid ? 0 : SDL_WINDOWPOS_CENTERED;
	int w = DEFAULT_WINDOW_WIDTH;
	int h = DEFAULT_WINDOW_HEIGHT;

	if (g_parent_winid) {
		flags &= ~SDL_WINDOW_SHOWN;
		flags |= SDL_WINDOW_HIDDEN | SDL_WINDOW_BORDERLESS;
		if (g_embed_last_w > 1 && g_embed_last_h > 1) {
			w = g_embed_last_w;
			h = g_embed_last_h;
		}
	} else if (g_has_saved_win) {
		x = g_saved_win_x;
		y = g_saved_win_y;
		if (g_saved_win_w > 1 && g_saved_win_h > 1) {
			w = g_saved_win_w;
			h = g_saved_win_h;
		}
	}

	*window = SDL_CreateWindow(EVERLIVE_WINDOW_TITLE, x, y, w, h, flags);
	if (!*window) {
		pr_err("SDL_CreateWindow failed: %s", SDL_GetError());
		return -EIO;
	}
	if (g_parent_winid) {
		if (!embed_window_attach(*window)) {
			SDL_DestroyWindow(*window);
			*window = NULL;
			return -EIO;
		}
	} else {
		set_window_icon(*window);
		if (g_fullscreen)
			SDL_SetWindowFullscreen(*window, SDL_WINDOW_FULLSCREEN_DESKTOP);
		else if (g_has_saved_win && g_saved_win_max)
			SDL_MaximizeWindow(*window);
	}
	return 0;
}


void framegen_set_source_hz(uint32_t hz_x100)
{
	unsigned int prev = g_fg_source_hz_x100;
	g_fg_source_hz_x100 = hz_x100;
	everlive_fg_update_native_source_hz((double)hz_x100 / 100.0);
	pthread_mutex_lock(&g_framegen_lock);
	if (g_framegen)
		everlive_framegen_set_source_hz(g_framegen, hz_x100);
	if (g_fg_config.native_backend && g_fg_config.mode != EVERLIVE_FG_OFF &&
	    ((prev > 9000) != (hz_x100 > 9000)))
		g_present_rebuild = true;
	pthread_mutex_unlock(&g_framegen_lock);
}

void framegen_maybe_rebuild_presentation(SDL_Window **window,
					 SDL_Renderer **renderer,
					 SDL_Texture **texture,
					 struct standby_state *standby,
					 uint32_t output_width,
					 uint32_t output_height)
{
	enum present_driver want = framegen_desired_driver();
	bool rebuild = g_present_rebuild || (want != g_present_driver);

	if (rebuild && !g_headless && *window) {
		if (!g_parent_winid) {
			SDL_GetWindowPosition(*window, &g_saved_win_x, &g_saved_win_y);
			SDL_GetWindowSize(*window, &g_saved_win_w, &g_saved_win_h);
			g_saved_win_max = (SDL_GetWindowFlags(*window) & SDL_WINDOW_MAXIMIZED) != 0;
			g_has_saved_win = true;
		}
		if (standby->texture) {
			SDL_DestroyTexture(standby->texture);
			standby->texture = NULL;
		}
		osd_destroy();
		presentation_destroy(window, renderer, texture);
		if (presentation_open(window, renderer, texture,
				      output_width, output_height) < 0) {
			pr_warn("Presentation rebuild failed; continuing headless");
			g_headless = true;
		} else {
			bool is_native = false;
			pthread_mutex_lock(&g_framegen_lock);
			is_native = g_fg_config.native_backend;
			pthread_mutex_unlock(&g_framegen_lock);
			printf("[FRAMEGEN] Presentation: %s\n",
			       g_present_driver == PRESENT_DRIVER_VULKAN ?
			       (is_native ? "Vulkan (Native FG)" : "Vulkan (lsfg-vk)") :
			       "OpenGL");
		}
		fflush(stdout);
	}
	g_present_rebuild = false;
}

void framegen_cycle_mode(void)
{
	static enum everlive_fg_mode last_active_mode = EVERLIVE_FG_60_TO_120;
	enum everlive_fg_mode cur_mode;
	uint32_t cur_mult;
	uint32_t next_mult;

	pthread_mutex_lock(&g_framegen_lock);
	cur_mode = g_fg_config.mode;
	cur_mult = g_fg_config.multiplier;
	if (cur_mode != EVERLIVE_FG_OFF)
		last_active_mode = cur_mode;

	if (cur_mode == EVERLIVE_FG_OFF) {
		g_fg_config.mode = last_active_mode;
		g_fg_config.multiplier = 2;
		next_mult = 2;
	} else if (cur_mult < 2) {
		g_fg_config.multiplier = 2;
		next_mult = 2;
	} else if (cur_mult < 4) {
		g_fg_config.multiplier = cur_mult + 1;
		next_mult = g_fg_config.multiplier;
	} else {
		g_fg_config.mode = EVERLIVE_FG_OFF;
		g_fg_config.multiplier = 2;
		next_mult = 0;
	}
	cur_mode = g_fg_config.mode;
	cur_mult = g_fg_config.multiplier;
	pthread_mutex_unlock(&g_framegen_lock);
	g_fg_fallback = false;
	g_present_rebuild = true;
	framegen_apply_config();
	printf("[FRAMEGEN] Mode: %s (%ux)\n",
	       framegen_mode_name(cur_mode),
	       cur_mode == EVERLIVE_FG_OFF ? 1u : cur_mult);
	if (g_parent_winid != 0)
		printf("[HUB] FG_MULT %u\n", next_mult);
	fflush(stdout);
}
