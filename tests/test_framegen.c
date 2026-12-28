/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * test_framegen.c — Phase-Locked 2:1 HDMI parity deduplicator tests
 *
 * The PS5 does not send a 30 Hz signal for a 30 FPS game: it sends 59.94/60 Hz
 * with every game frame repeated (A, A, B, B), so EverLive's 30to60 mode must
 * emit exactly one frame per game frame or lsfg-vk's 2x would still look like
 * 30 FPS.  These tests exercise the parity lock, the noise floor, the
 * instantaneous phase-slip recovery and the frozen-scene heartbeat.
 *
 * No display, no Vulkan, no hardware: pure CPU cadence classifier.
 */

#include "everlive_framegen.h"

#include <dlfcn.h>
#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define TEST_W		320
#define TEST_H		180
#define TEST_FRAME_US	16667U
#define TEST_START_US	1000000U

static int failures;

static void check(int condition, const char *what, const char *detail)
{
	if (condition) {
		printf("  [ok]   %s\n", what);
		return;
	}
	printf("  [FAIL] %s%s%s\n", what, detail && *detail ? " — " : "",
	       detail ? detail : "");
	failures++;
}

static int luma_at(int x, int y, int bar_x, int bias)
{
	int base = 32 + (y * 80) / TEST_H + bias;

	if (x >= bar_x && x < bar_x + 28)
		return 225;
	if (y > TEST_H - 30 && x > 20 && x < 120)
		return 190;	/* static HUD block */
	if (base < 0)
		base = 0;
	if (base > 255)
		base = 255;
	return base;
}

static void fill_yuyv(uint8_t *buf, int bar_x, int bias)
{
	for (int y = 0; y < TEST_H; y++) {
		uint8_t *row = buf + (size_t)y * TEST_W * 2U;

		for (int x = 0; x < TEST_W; x += 2) {
			row[x * 2 + 0] = (uint8_t)luma_at(x, y, bar_x, bias);
			row[x * 2 + 1] = 128;
			row[x * 2 + 2] = (uint8_t)luma_at(x + 1, y, bar_x, bias);
			row[x * 2 + 3] = 128;
		}
	}
}

/* Deterministic dither/grain, emulating the console capture chain. */
static uint32_t g_lcg = 0x12345678u;

static int noise_sample(int amp)
{
	g_lcg = g_lcg * 1664525u + 1013904223u;
	return (int)((g_lcg >> 16) % (uint32_t)(2 * amp + 1)) - amp;
}

static uint8_t clamp_u8(int v)
{
	if (v < 0)
		return 0;
	if (v > 255)
		return 255;
	return (uint8_t)v;
}

struct wait_probe {
	struct everlive_framegen *fg;
	uint8_t *frame;
	int sent;
};

static void *wait_producer(void *arg)
{
	struct wait_probe *p = arg;
	struct timespec delay = { .tv_sec = 0, .tv_nsec = 5000000L };

	nanosleep(&delay, NULL);
	fill_yuyv(p->frame, 100, 0);
	everlive_framegen_input(p->fg, p->frame, 0);
	p->sent = 1;
	return NULL;
}

static void fill_yuyv_noisy(uint8_t *buf, int bar_x, int amp)
{
	for (int y = 0; y < TEST_H; y++) {
		uint8_t *row = buf + (size_t)y * TEST_W * 2U;

		for (int x = 0; x < TEST_W; x += 2) {
			row[x * 2 + 0] = clamp_u8(luma_at(x, y, bar_x, 0) +
						  noise_sample(amp));
			row[x * 2 + 1] = 128;
			row[x * 2 + 2] = clamp_u8(luma_at(x + 1, y, bar_x, 0) +
						  noise_sample(amp));
			row[x * 2 + 3] = 128;
		}
	}
}

int main(void)
{
	struct everlive_fg_cadence cad;
	uint8_t *frame;
	uint64_t t = TEST_START_US;

	frame = malloc((size_t)TEST_W * TEST_H * 2U);
	if (!frame) {
		fprintf(stderr, "out of memory\n");
		return 1;
	}

	printf("EverLive — phase-locked 2:1 deduplicator self-test\n\n");

	/* ---------------------------------------------------------------- */
	printf("1) Clean 30-in-60 HDMI container (A, A, B, B, ...)\n");
	{
		int accepted = 0;
		int rejected = 0;
		double fps;

		everlive_fg_cadence_init(&cad, TEST_W, TEST_H);
		for (int i = 0; i < 30; i++) {
			for (int rep = 0; rep < 2; rep++) {
				int cls;

				fill_yuyv(frame, 20 + i * 9, 0);
				cls = everlive_fg_cadence_classify(&cad, frame, t);
				if (cls == EVERLIVE_FG_UNIQUE)
					accepted++;
				else
					rejected++;
				t += TEST_FRAME_US;
			}
		}
		fps = everlive_fg_cadence_unique_fps(&cad);
		printf("  raw %u, accepted %d, rejected %d, unique FPS %.2f\n",
		       cad.raw_frames, accepted, rejected, fps);
		{
			char d[160];

			snprintf(d, sizeof(d),
				 "raw=%u unique=%u dup=%u flips=%u ema even=%.2f odd=%.2f",
				 cad.raw_frames, cad.unique_frames, cad.duplicates,
				 cad.parity_flips, (double)cad.even_mad_ema,
				 (double)cad.odd_mad_ema);
			check(cad.raw_frames == 60, "60 raw HDMI frames counted", d);
			check(accepted == 30 && rejected == 30,
			      "exact 30/60 accepted (steady 2:1 cadence)", d);
			check(fps > 28.5 && fps < 31.5,
			      "unique cadence reported as ~30.0 FPS", d);
		}
		everlive_fg_cadence_free(&cad);
	}

	/* ---------------------------------------------------------------- */
	printf("\n2) Noisy/dithered 30-in-60 (grain on every HDMI repeat)\n");
	{
		int accepted = 0;
		int rejected = 0;
		double fps;

		everlive_fg_cadence_init(&cad, TEST_W, TEST_H);
		g_lcg = 0x12345678u;
		for (int i = 0; i < 30; i++) {
			for (int rep = 0; rep < 2; rep++) {
				int cls;

				fill_yuyv_noisy(frame, 20 + (i * 9) % 260, 2);
				cls = everlive_fg_cadence_classify(&cad, frame, t);
				if (cls == EVERLIVE_FG_UNIQUE)
					accepted++;
				else
					rejected++;
				t += TEST_FRAME_US;
			}
		}
		fps = everlive_fg_cadence_unique_fps(&cad);
		printf("  raw %u, accepted %d, rejected %d, unique FPS %.2f, "
		       "even_ema %.2f, odd_ema %.2f\n",
		       cad.raw_frames, accepted, rejected, fps,
		       (double)cad.even_mad_ema, (double)cad.odd_mad_ema);
		check(cad.raw_frames == 60, "60 noisy raw frames counted", NULL);
		check(accepted == 30 && rejected == 30,
		      "dither/grain does not break the 2:1 lock", NULL);
		check(cad.parity_flips <= 2, "parity stays locked under noise",
		      NULL);
		everlive_fg_cadence_free(&cad);
	}

	/* ---------------------------------------------------------------- */
	printf("\n3) Phase slip A, A, A, B, B, C, C\n");
	{
		static const int bars[] = { 20, 20, 20, 150, 150, 240, 240 };
		int accepted[7] = { 0 };
		int count = 0;

		everlive_fg_cadence_init(&cad, TEST_W, TEST_H);
		for (int i = 0; i < 7; i++) {
			int cls;

			fill_yuyv(frame, bars[i], 0);
			cls = everlive_fg_cadence_classify(&cad, frame, t);
			accepted[i] = (cls == EVERLIVE_FG_UNIQUE);
			if (accepted[i])
				count++;
			t += TEST_FRAME_US;
		}

		printf("  accepted: %d%d%d%d%d%d%d (count %d), parity=%d, flips=%u\n",
		       accepted[0], accepted[1], accepted[2], accepted[3],
		       accepted[4], accepted[5], accepted[6], count,
		       cad.active_parity, cad.parity_flips);

		check(accepted[3], "first B frame is not lost on the slip", NULL);
		check(!accepted[4], "second B frame is recognised as the repeat",
		      NULL);
		check(accepted[5], "first C frame is presented", NULL);
		check(!accepted[6], "second C frame is recognised as the repeat",
		      NULL);
		check(cad.active_parity == 1,
		      "parity re-locked onto the new phase", NULL);
		check(cad.parity_flips >= 1, "parity flip was recorded", NULL);
		check(count >= 3 && count <= 4,
		      "at most one redundant frame during the slip", NULL);

		/* Continue with a normal A, A, B, B stream: 2:1 must resume. */
		{
			int steady = 0;
			int steady_raw = 0;

			for (int i = 0; i < 20; i++) {
				for (int rep = 0; rep < 2; rep++) {
					fill_yuyv(frame, 20 + (i * 7) % 260, 0);
					if (everlive_fg_cadence_classify(
						    &cad, frame, t) ==
					    EVERLIVE_FG_UNIQUE)
						steady++;
					steady_raw++;
					t += TEST_FRAME_US;
				}
			}
			printf("  after slip: %d unique / %d raw\n", steady,
			       steady_raw);
			check(steady == 20, "2:1 cadence resumes after the slip",
			      NULL);
		}
		everlive_fg_cadence_free(&cad);
	}

	/* ---------------------------------------------------------------- */
	printf("\n4) Frozen scene (no motion at all)\n");
	{
		int accepted = 0;
		int rejected = 0;
		double fps;

		everlive_fg_cadence_init(&cad, TEST_W, TEST_H);
		fill_yuyv(frame, 40, 0);
		for (int i = 0; i < 60; i++) {
			if (everlive_fg_cadence_classify(&cad, frame, t) ==
			    EVERLIVE_FG_UNIQUE)
				accepted++;
			else
				rejected++;
			t += TEST_FRAME_US;
		}
		fps = everlive_fg_cadence_unique_fps(&cad);
		printf("  accepted %d, rejected %d, unique FPS %.2f\n",
		       accepted, rejected, fps);
		check(accepted == 30 && rejected == 30,
		      "frozen 30-in-60 keeps a steady 2:1 heartbeat", NULL);
		check(fps > 28.5 && fps < 31.5,
		      "frozen heartbeat stays at ~30.0 FPS", NULL);
		check(cad.parity_flips <= 1,
		      "frozen scene never flips the parity", NULL);
		everlive_fg_cadence_free(&cad);
	}

	/* ---------------------------------------------------------------- */
	printf("\n5) Ring accept/present contract\n");
	{
		struct everlive_fg_config cfg = {
			.mode = EVERLIVE_FG_60_TO_120,
			.flow_scale = 1.0f,
			.perf_mode = false,
		};
		struct everlive_framegen *fg = everlive_framegen_create(&cfg);

		if (!fg) {
			check(0, "framegen ring allocation", NULL);
		} else {
			struct everlive_fg_stats st;
			const uint8_t *out = NULL;
			int takes = 0;

			everlive_framegen_resize(fg, TEST_W, TEST_H);
			everlive_framegen_set_source_hz(fg, 5994);
			for (int i = 0; i < 3; i++) {
				fill_yuyv(frame, 20 + i * 40, 0);
				everlive_framegen_input(fg, frame, t);
				t += TEST_FRAME_US;
			}
			everlive_framegen_get_stats(fg, &st);
			check(st.queued == 3,
			      "60to120 queues every captured frame", NULL);

			while (everlive_framegen_take(fg, &out) && takes < 10) {
				takes++;
				everlive_framegen_release(fg);
			}
			check(takes == 1,
			      "take() coalesces to exactly one present", NULL);

			/* Fast HDMI source in 30to60: A, A, B -> two accepted. */
			cfg.mode = EVERLIVE_FG_30_TO_60;
			everlive_framegen_set_config(fg, &cfg);
			for (int i = 0; i < 3; i++) {
				fill_yuyv(frame, 20 + i * 40, 0);
				/* Frame 1 repeats frame 0. */
				if (i == 1)
					fill_yuyv(frame, 20, 0);
				everlive_framegen_input(fg, frame, t);
				t += TEST_FRAME_US;
			}
			everlive_framegen_get_stats(fg, &st);
			check(st.queued == 2,
			      "30to60 drops the repeated HDMI frame", NULL);
			everlive_framegen_destroy(fg);
		}
	}

	/* ---------------------------------------------------------------- */
	printf("\n6) Low-latency swapchain (env + profile)\n");
	{
		struct everlive_fg_probe probe;
		struct everlive_fg_config cfg = {
			.mode = EVERLIVE_FG_60_TO_120,
			.flow_scale = 1.0f,
			.perf_mode = false,
			.low_latency = true,
		};
		char tmpl[] = "/tmp/everlive-fgtest.XXXXXX";
		char home_saved[512] = "";
		const char *home_env = getenv("HOME");
		char *home;

		if (home_env)
			snprintf(home_saved, sizeof(home_saved), "%s", home_env);

		(void)everlive_fg_apply_env(&cfg, &probe);
		{
			const char *v = getenv("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT");

			check(v && strcmp(v, "1") == 0,
			      "low_latency exports LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1",
			      NULL);
		}

		cfg.low_latency = false;
		(void)everlive_fg_apply_env(&cfg, &probe);
		check(getenv("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT") == NULL,
		      "low_latency=false unsets the variable", NULL);

		cfg.mode = EVERLIVE_FG_OFF;
		cfg.low_latency = true;
		(void)everlive_fg_apply_env(&cfg, &probe);
		check(getenv("LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT") == NULL,
		      "EVERLIVE_FG_OFF leaves the variable unset", NULL);

		home = mkdtemp(tmpl);
		if (!home) {
			check(0, "mkdtemp for profile test", NULL);
		} else {
			char path[768];
			char buf[4096];
			FILE *f;
			size_t n;

			setenv("HOME", home, 1);
			snprintf(path, sizeof(path),
				 "%s/.config/everlive/lsfg.toml", home);

			cfg.mode = EVERLIVE_FG_60_TO_120;
			cfg.low_latency = true;
			everlive_fg_write_toml(&cfg, &probe);
			f = fopen(path, "r");
			n = f ? fread(buf, 1, sizeof(buf) - 1, f) : 0;
			if (f)
				fclose(f);
			buf[n] = '\0';
			check(n > 0 && strstr(buf,
				"preserve_swapchain_image_count = true") != NULL,
			      "lsfg.toml emits preserve_swapchain_image_count = true",
			      NULL);

			cfg.low_latency = false;
			everlive_fg_write_toml(&cfg, &probe);
			f = fopen(path, "r");
			n = f ? fread(buf, 1, sizeof(buf) - 1, f) : 0;
			if (f)
				fclose(f);
			buf[n] = '\0';
			check(n > 0 && strstr(buf,
				"preserve_swapchain_image_count = false") != NULL,
			      "lsfg.toml mirrors low_latency=false", NULL);

			if (home_saved[0])
				setenv("HOME", home_saved, 1);
			else
				unsetenv("HOME");
		}
	}

	/* ---------------------------------------------------------------- */
	printf("\n7) Event-driven wait() wakeup\n");
	{
		struct everlive_fg_config cfg = {
			.mode = EVERLIVE_FG_60_TO_120,
			.flow_scale = 1.0f,
			.perf_mode = false,
			.low_latency = true,
		};
		struct everlive_framegen *fg = everlive_framegen_create(&cfg);

		if (!fg) {
			check(0, "framegen ring for wait test", NULL);
		} else {
			struct timespec a, b;
			long elapsed_ms;
			bool ready;

			everlive_framegen_resize(fg, TEST_W, TEST_H);
			everlive_framegen_set_source_hz(fg, 5994);

			clock_gettime(CLOCK_MONOTONIC, &a);
			ready = everlive_framegen_wait(fg, 20000);
			clock_gettime(CLOCK_MONOTONIC, &b);
			elapsed_ms = (b.tv_sec - a.tv_sec) * 1000L +
				     (b.tv_nsec - a.tv_nsec) / 1000000L;
			check(!ready, "wait() returns false when idle", NULL);
			check(elapsed_ms >= 15 && elapsed_ms < 500,
			      "idle wait honours the ~20 ms timeout", NULL);

			{
				struct wait_probe wp = {
					.fg = fg,
					.frame = frame,
					.sent = 0,
				};
				pthread_t producer;
				const uint8_t *out = NULL;

				if (pthread_create(&producer, NULL, wait_producer,
						   &wp) != 0) {
					check(0, "producer thread", NULL);
				} else {
					clock_gettime(CLOCK_MONOTONIC, &a);
					ready = everlive_framegen_wait(fg, 500000);
					clock_gettime(CLOCK_MONOTONIC, &b);
					pthread_join(producer, NULL);
					elapsed_ms = (b.tv_sec - a.tv_sec) * 1000L +
						     (b.tv_nsec - a.tv_nsec) /
							     1000000L;
					check(ready && wp.sent,
					      "wait() wakes on a producer frame", NULL);
					check(elapsed_ms < 200,
					      "wakeup is prompt (< 200 ms)", NULL);
					check(everlive_framegen_take(fg, &out) && out,
					      "frame is takeable after wait()", NULL);
					everlive_framegen_release(fg);
				}
			}
			everlive_framegen_destroy(fg);
		}
	}

	/* ---------------------------------------------------------------- */
	printf("\n8) Vulkan present pacer target Hz & layer ABI\n");
	{
		struct everlive_fg_config cfg = {
			.mode = EVERLIVE_FG_OFF,
			.multiplier = 2,
			.native_backend = false,
			.flow_scale = 1.0f,
			.low_latency = true,
		};

		check(everlive_fg_target_output_hz(&cfg, 59.94) == 0.0,
		      "OFF mode targets 0.0 Hz", NULL);

		cfg.mode = EVERLIVE_FG_30_TO_60;
		cfg.multiplier = 2;
		check(fabs(everlive_fg_target_output_hz(&cfg, 59.94) - 59.94) < 0.05,
		      "30to60 2x at 59.94 Hz targets ~59.94 Hz", NULL);
		cfg.multiplier = 3;
		check(fabs(everlive_fg_target_output_hz(&cfg, 59.94) - 89.91) < 0.05,
		      "30to60 3x at 59.94 Hz targets ~89.91 Hz", NULL);
		cfg.multiplier = 4;
		check(fabs(everlive_fg_target_output_hz(&cfg, 59.94) - 119.88) < 0.05,
		      "30to60 4x at 59.94 Hz targets ~119.88 Hz", NULL);

		cfg.mode = EVERLIVE_FG_60_TO_120;
		cfg.multiplier = 2;
		check(fabs(everlive_fg_target_output_hz(&cfg, 60.0) - 120.0) < 0.05,
		      "60to120 2x at 60.0 Hz targets 120.0 Hz", NULL);
		cfg.multiplier = 4;
		check(fabs(everlive_fg_target_output_hz(&cfg, 60.0) - 240.0) < 0.05,
		      "60to120 4x at 60.0 Hz targets 240.0 Hz", NULL);

		static const char *const pacer_paths[] = {
			"../tools/opengc573-userd/libeverlive-vk-pacer.so",
			"./libeverlive-vk-pacer.so",
			"tools/opengc573-userd/libeverlive-vk-pacer.so",
		};
		void *lib = NULL;
		const char *last_err = NULL;

		for (size_t i = 0; i < sizeof(pacer_paths) / sizeof(pacer_paths[0]); i++) {
			lib = dlopen(pacer_paths[i], RTLD_NOW | RTLD_LOCAL);
			if (lib)
				break;
			last_err = dlerror();
		}
		check(lib != NULL, "dlopen libeverlive-vk-pacer.so", last_err);
		if (lib) {
			struct test_vk_negotiate {
				uint32_t sType;
				void *pNext;
				uint32_t version;
				void *gipa;
				void *gdpa;
				void *gpdpa;
			};
			typedef int32_t (*pfn_neg)(struct test_vk_negotiate *);
			typedef void (*pfn_set_hz)(double);
			typedef uint64_t (*pfn_get_period)(void);

			pfn_neg neg = (pfn_neg)dlsym(lib, "vkNegotiateLoaderLayerInterfaceVersion");
			pfn_set_hz set_hz = (pfn_set_hz)dlsym(lib, "everlive_vk_pacer_set_hz");
			pfn_get_period get_period = (pfn_get_period)dlsym(lib, "everlive_vk_pacer_get_period_ns");

			struct test_vk_negotiate iface = {
				.sType = 1,
				.pNext = NULL,
				.version = 2,
			};
			check(neg && neg(&iface) == 0 && iface.version == 2 &&
			      iface.gipa != NULL && iface.gdpa != NULL,
			      "vkNegotiateLoaderLayerInterfaceVersion returns v2 proc addrs",
			      NULL);

			check(set_hz && get_period,
			      "pacer exports set_hz and get_period_ns", NULL);
			if (set_hz && get_period) {
				uint64_t p;

				set_hz(120.0);
				p = get_period();
				check(p >= 7900000ULL && p <= 8300000ULL,
				      "120 Hz sets pacing period within [7.9, 8.3] ms",
				      NULL);

				set_hz(0.0);
				check(get_period() == 0ULL,
				      "0 Hz disables pacing period", NULL);

				set_hz(240.0);
				check(get_period() == 0ULL,
				      "240 Hz disables pacing period (FIFO handles native)",
				      NULL);
			}
			dlclose(lib);
		}
	}

	/* ---------------------------------------------------------------- */
	printf("\n9) Auto-detect 30-in-60 inside 60to120 and unlock on 60p\n");
	{
		struct everlive_fg_config cfg = {
			.mode = EVERLIVE_FG_60_TO_120,
			.multiplier = 4,
			.native_backend = false,
			.flow_scale = 1.0f,
			.perf_mode = false,
			.low_latency = true,
		};
		struct everlive_framegen *fg = everlive_framegen_create(&cfg);

		if (!fg) {
			check(0, "framegen ring for auto-dedup test", NULL);
		} else {
			struct everlive_fg_stats st;
			const uint8_t *out = NULL;
			int taken_30in60 = 0;
			int taken_60p = 0;

			everlive_framegen_resize(fg, TEST_W, TEST_H);
			everlive_framegen_set_source_hz(fg, 5994);
			check(!everlive_framegen_has_unread(fg),
			      "has_unread() is false on empty ring", NULL);

			for (int i = 0; i < 20; i++) {
				for (int rep = 0; rep < 2; rep++) {
					fill_yuyv(frame, 20 + (i * 9) % 240, 0);
					everlive_framegen_input(fg, frame, t);
					if (i == 0 && rep == 0)
						check(everlive_framegen_has_unread(fg),
						      "has_unread() becomes true after input",
						      NULL);
					if (everlive_framegen_take(fg, &out) && out) {
						taken_30in60++;
						everlive_framegen_release(fg);
					}
					t += TEST_FRAME_US;
				}
			}
			everlive_framegen_get_stats(fg, &st);
			printf("  30-in-60 phase: taken %d/40, dedup=%d, dup=%u, unique_fps=%.2f\n",
			       taken_30in60, st.deduplicator_active, st.duplicates,
			       st.unique_fps);
			check(st.deduplicator_active,
			      "60to120 auto-engages dedup on A,A,B,B cadence", NULL);
			check(st.duplicates >= 12 && taken_30in60 < 30,
			      "60to120 drops duplicate HDMI frames once locked", NULL);
			check(st.unique_fps > 28.5 && st.unique_fps < 31.5,
			      "auto-dedup measures ~30.0 unique FPS", NULL);

			/* 30-in-60 with water/noise on repeat: must stay locked */
			for (int i = 0; i < 15; i++) {
				for (int rep = 0; rep < 2; rep++) {
					/* rep == 1 has slight ripple (diff ~2-3 luma) */
					fill_yuyv(frame, 20 + (i * 9) % 240 + (rep ? 2 : 0), 0);
					everlive_framegen_input(fg, frame, t);
					if (everlive_framegen_take(fg, &out) && out)
						everlive_framegen_release(fg);
					t += TEST_FRAME_US;
				}
			}
			everlive_framegen_get_stats(fg, &st);
			check(st.deduplicator_active,
			      "30-in-60 stays locked under water/noise ripple on duplicate", NULL);

			/* Switch to genuine 60p motion: unlock within <= 12 frames. */
			for (int i = 0; i < 12; i++) {
				fill_yuyv(frame, 20 + (i * 11) % 240, 0);
				everlive_framegen_input(fg, frame, t);
				if (everlive_framegen_take(fg, &out) && out)
					everlive_framegen_release(fg);
				t += TEST_FRAME_US;
			}
			for (int i = 0; i < 10; i++) {
				fill_yuyv(frame, 30 + (i * 11) % 240, 0);
				everlive_framegen_input(fg, frame, t);
				if (everlive_framegen_take(fg, &out) && out) {
					taken_60p++;
					everlive_framegen_release(fg);
				}
				t += TEST_FRAME_US;
			}
			everlive_framegen_get_stats(fg, &st);
			printf("  60p unlock phase: taken %d/10, dedup=%d\n",
			       taken_60p, st.deduplicator_active);
			check(!st.deduplicator_active,
			      "60to120 unlocks dedup on sustained 60p motion", NULL);
			check(taken_60p == 10,
			      "60p stream passes all 10/10 frames after unlock", NULL);

			everlive_framegen_destroy(fg);
		}
	}

	/* 10. everlive_fg_apply_env() native vs lsfg */
	{
		char tmpdir[] = "/tmp/everlive-fg-env-XXXXXX";
		char *made = mkdtemp(tmpdir);

		printf("\n10) everlive_fg_apply_env() native vs lsfg\n");
		if (made) {
			const char *orig_xdg = getenv("XDG_CONFIG_HOME");
			char saved_xdg[512] = "";
			struct everlive_fg_config ncfg = {
				.mode = EVERLIVE_FG_60_TO_120,
				.multiplier = 3,
				.native_backend = true,
				.flow_scale = 0.75f,
				.perf_mode = true,
				.low_latency = true,
			};
			struct everlive_fg_probe probe;

			if (orig_xdg)
				snprintf(saved_xdg, sizeof(saved_xdg), "%s", orig_xdg);
			setenv("XDG_CONFIG_HOME", made, 1);

			/* Ensure lsfg mode sets DISABLE_EVERLIVE_FG_NATIVE=1 */
			ncfg.native_backend = false;
			(void)everlive_fg_apply_env(&ncfg, &probe);
			check(getenv("EVERLIVE_FG_NATIVE") == NULL,
			      "lsfg backend unsets EVERLIVE_FG_NATIVE", NULL);
			check(getenv("DISABLE_EVERLIVE_FG_NATIVE") != NULL &&
			      strcmp(getenv("DISABLE_EVERLIVE_FG_NATIVE"), "1") == 0,
			      "lsfg backend sets DISABLE_EVERLIVE_FG_NATIVE=1", NULL);
			check(getenv("LSFGVK_MULTIPLIER") != NULL &&
			      strcmp(getenv("LSFGVK_MULTIPLIER"), "3") == 0,
			      "lsfg backend exports LSFGVK_MULTIPLIER=3", NULL);

			/* If libeverlive-fg-native.so is built in-tree, native backend populates env */
			ncfg.native_backend = true;
			if (everlive_fg_apply_env(&ncfg, &probe)) {
				check(probe.layer_found && probe.dll_found,
				      "native backend finds libeverlive-fg-native.so", NULL);
				check(getenv("EVERLIVE_FG_NATIVE") != NULL &&
				      strcmp(getenv("EVERLIVE_FG_NATIVE"), "1") == 0,
				      "native backend sets EVERLIVE_FG_NATIVE=1", NULL);
				check(getenv("DISABLE_LSFGVK") != NULL &&
				      strcmp(getenv("DISABLE_LSFGVK"), "1") == 0,
				      "native backend sets DISABLE_LSFGVK=1", NULL);
				check(getenv("EVERLIVE_FG_NATIVE_MULT") != NULL &&
				      strcmp(getenv("EVERLIVE_FG_NATIVE_MULT"), "3") == 0,
				      "native backend sets EVERLIVE_FG_NATIVE_MULT=3", NULL);
				check(getenv("VK_INSTANCE_LAYERS") != NULL &&
				      strstr(getenv("VK_INSTANCE_LAYERS"),
					     "VK_LAYER_EVERLIVE_fg_native") != NULL,
				      "native backend appends VK_LAYER_EVERLIVE_fg_native", NULL);
			} else {
				printf("  [skip] libeverlive-fg-native.so not beside test binary\n");
			}

			if (saved_xdg[0])
				setenv("XDG_CONFIG_HOME", saved_xdg, 1);
			else
				unsetenv("XDG_CONFIG_HOME");
		}
	}

	printf("\n%s\n", failures ? "FAILED" : "All deduplicator checks passed.");
	free(frame);
	return failures ? 1 : 0;
}
