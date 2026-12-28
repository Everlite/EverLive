/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_framegen.h — Shared Vulkan frame generation + PS5 phase-locked dedup
 *
 * Frame generation is delegated either to EverLive's built-in Vulkan compute
 * layer (libeverlive-fg-native.so / VK_LAYER_EVERLIVE_fg_native) or to the
 * external lsfg-vk implicit Vulkan layer, which the SDL2 "vulkan" renderer
 * or mpv gpu-next feeds directly.  This module is the shared glue:
 *
 *   everlive_fg_probe_system()   locate lsfg-vk layer + lsfg-vk.dll
 *   everlive_fg_apply_env()      export EVERLIVE_FG_NATIVE_* or LSFGVK_* env
 *   everlive_fg_write_toml()     write ~/.config/everlive/lsfg.toml
 *   everlive_fg_cadence_*        PS5 30-in-60 phase-locked 2:1 deduplicator
 *   everlive_framegen_*          capture-side ring + present-side take/release
 *
 * The module has no SDL, GL or Vulkan dependency of its own: the capture side
 * is pure CPU and the presentation side is driven by each engine.
 */

#ifndef EVERLIVE_FRAMEGEN_H
#define EVERLIVE_FRAMEGEN_H

#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* Frame generation modes.  The values are shared with the IPC wire format. */
enum everlive_fg_mode {
	EVERLIVE_FG_OFF = 0,
	EVERLIVE_FG_60_TO_120 = 1,
	EVERLIVE_FG_30_TO_60 = 2,
};

/* Cadence classification result of one captured YUYV frame. */
enum everlive_fg_frame_class {
	EVERLIVE_FG_DUPLICATE = 0, /* HDMI repeat inside the 60 Hz container */
	EVERLIVE_FG_UNIQUE = 1,    /* genuine new game frame */
	EVERLIVE_FG_SCENE_CUT = 2, /* reserved; the parity lock needs no cut */
};

/*
 * Deduplicator tuning.  mad values are Mean Absolute Luma Differences in 8-bit
 * code values over the 4x2 box-filtered 64x36 grid (0 .. 255).
 */
#define EVERLIVE_FG_GRID_W 64
#define EVERLIVE_FG_GRID_H 36
#define EVERLIVE_FG_GRID_MARGIN_PCT 12 /* skip letterbox/ticker bars */

/* A source faster than this is treated as a duplicated 60 Hz container. */
#define EVERLIVE_FG_DEDUP_MIN_HZ_X100 4500U
/* High-refresh signals (above 90 Hz) are native high frame rate and should not auto-dedup to 30p. */
#define EVERLIVE_FG_DEDUP_MAX_HZ_X100 9000U
/* Parity EMA smoothing and the lock separation. */
#define EVERLIVE_FG_MAD_EMA_ALPHA 0.20f
#define EVERLIVE_FG_LOCK_RATIO 1.60f
#define EVERLIVE_FG_LOCK_BIAS 0.15f
/* Instantaneous phase-slip recovery (A, A, A, B, B). */
#define EVERLIVE_FG_SLIP_MAD_FACTOR 2.0f
#define EVERLIVE_FG_SLIP_MAD_MIN 2.0f

struct everlive_fg_cadence {
	uint32_t width;
	uint32_t height;
	uint8_t *prev_raw; /* 4x2-filtered grid of raw HDMI frame k-1 */
	uint8_t *scratch;  /* grid of the frame being classified */
	bool have_prev;

	uint32_t raw_frames;
	uint32_t unique_frames;
	uint32_t duplicates;
	uint32_t parity_flips;

	/* EMA of the transition MAD by raw-frame parity. */
	float even_mad_ema;
	float odd_mad_ema;
	/* Parity on which genuine new frames arrive (0 or 1). */
	int active_parity;
	bool locked;
	bool auto_locked;
	uint32_t consecutive_60p;

	float last_mad;
	float prev_raw_mad;

	uint64_t last_unique_us;
	uint64_t dt_unique_us;
	double smoothed_dt_us;
};

struct everlive_fg_config {
	int mode;            /* enum everlive_fg_mode */
	int multiplier;      /* 2, 3, or 4 (0 defaults to 2) */
	bool native_backend; /* true = EverLive Native Vulkan Compute; false = lsfg-vk */
	float flow_scale;    /* 0.50 .. 1.00 */
	bool perf_mode;      /* performance mode */
	/*
	 * Keep lsfg-vk from enlarging the Vulkan swapchain.  EverLive only
	 * uploads a 2D capture texture plus OSD, so the default 1-2 extra
	 * buffered frames are pure input latency.  Maps to
	 * LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1.
	 */
	bool low_latency;
};

/* Result of the framegen layer/DLL probe. */
struct everlive_fg_probe {
	bool layer_found;
	bool dll_found;
	char layer_dir[PATH_MAX];
	char dll_path[PATH_MAX];
};

struct everlive_fg_stats {
	int mode;
	int multiplier;
	bool layer_found;
	bool dll_found;
	char dll_path[PATH_MAX];
	bool vulkan_active;  /* renderer really is the Vulkan/FG path */
	bool native_backend; /* true = built-in GPL-2.0 engine */
	bool deduplicator_active;
	float flow_scale;
	bool perf_mode;
	bool low_latency;

	double present_fps; /* real SDL_RenderPresent calls per second */
	double output_fps;  /* present_fps * multiplier when FG is usable */
	double raw_fps;     /* captured HDMI frames per second */
	double unique_fps;  /* deduplicated game frames per second */

	uint32_t unique_frames;
	uint32_t duplicates;
	uint32_t parity_flips;
	uint32_t input_dropped;
	unsigned int queued;
};

/* ------------------------------------------------------------------ */
/* Installation probe & environment                                    */
/* ------------------------------------------------------------------ */

void everlive_fg_probe_system(struct everlive_fg_probe *out);
bool everlive_fg_apply_env(const struct everlive_fg_config *cfg,
			   struct everlive_fg_probe *out);
void everlive_fg_write_toml(const struct everlive_fg_config *cfg,
			    const struct everlive_fg_probe *probe);

/** Locale-independent "0.85" formatting used for the env and TOML. */
void everlive_fg_format_scale(float flow_scale, char *buf, size_t len);

/** "off" | "60to120" | "30to60" */
const char *everlive_fg_mode_name(int mode);
/** Parses the mode plus the "2x"/"3x"/"4x" aliases; returns -1 when unknown. */
int everlive_fg_mode_parse(const char *name);
/**
 * Parses a mode/multiplier spec ("off", "2x", "3x", "4x", "60to120", "30to60",
 * "30to90", "30to120").  Returns true on success.
 */
bool everlive_fg_parse_spec(const char *name, int *mode_out, int *mult_out);
/** Clamps a multiplier to [2, 4] (treating <=1 as 2). */
int everlive_fg_clamp_multiplier(int multiplier);

double everlive_fg_target_output_hz(const struct everlive_fg_config *cfg,
				    double source_hz);
bool everlive_fg_prepare_pacer(const struct everlive_fg_config *cfg,
			       double source_hz);
void everlive_fg_update_pacer_hz(double target_hz);
void everlive_fg_update_native_config(const struct everlive_fg_config *cfg);
void everlive_fg_update_native_ext(int upscale_mode, float sharpness,
				   int hud_preset, int bypass, int freeze);
void everlive_fg_update_native_source_hz(double source_hz);

/* ------------------------------------------------------------------ */
/* Phase-locked 2:1 HDMI parity deduplicator                           */
/* ------------------------------------------------------------------ */

void everlive_fg_cadence_init(struct everlive_fg_cadence *cad, uint32_t width,
			      uint32_t height);
void everlive_fg_cadence_reset(struct everlive_fg_cadence *cad);
void everlive_fg_cadence_free(struct everlive_fg_cadence *cad);
int everlive_fg_cadence_classify(struct everlive_fg_cadence *cad,
				 const uint8_t *yuyv, uint64_t now_us);
double everlive_fg_cadence_unique_fps(const struct everlive_fg_cadence *cad);

/* ------------------------------------------------------------------ */
/* Capture ring & presentation hand-off                                */
/* ------------------------------------------------------------------ */

typedef void (*everlive_fg_frame_filter)(uint8_t *yuyv, uint32_t width,
					 uint32_t height, void *opaque);

struct everlive_framegen;

struct everlive_framegen *
everlive_framegen_create(const struct everlive_fg_config *cfg);
void everlive_framegen_destroy(struct everlive_framegen *fg);

void everlive_framegen_set_config(struct everlive_framegen *fg,
				  const struct everlive_fg_config *cfg);
void everlive_framegen_get_config(const struct everlive_framegen *fg,
				  struct everlive_fg_config *cfg);
void everlive_framegen_set_frame_filter(struct everlive_framegen *fg,
					everlive_fg_frame_filter fn,
					void *opaque);
int everlive_framegen_resize(struct everlive_framegen *fg, uint32_t width,
			     uint32_t height);
void everlive_framegen_set_source_hz(struct everlive_framegen *fg,
				     unsigned int hz_x100);
void everlive_framegen_set_probe(struct everlive_framegen *fg,
				 const struct everlive_fg_probe *probe);
void everlive_framegen_set_vulkan_active(struct everlive_framegen *fg,
					 bool active);
void everlive_framegen_input(struct everlive_framegen *fg, const uint8_t *yuyv,
			     uint64_t frame_us);
bool everlive_framegen_take(struct everlive_framegen *fg,
			    const uint8_t **pixels);
void everlive_framegen_release(struct everlive_framegen *fg);
bool everlive_framegen_has_unread(struct everlive_framegen *fg);
bool everlive_framegen_wait(struct everlive_framegen *fg,
			    unsigned int timeout_us);
void everlive_framegen_get_stats(struct everlive_framegen *fg,
				 struct everlive_fg_stats *out);

#endif /* EVERLIVE_FRAMEGEN_H */
