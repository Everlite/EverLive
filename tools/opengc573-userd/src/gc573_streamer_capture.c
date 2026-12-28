/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_capture.c — Memlock, RX EQ, signal watch, DMA capture ring, trace & S3 resume */

#include "gc573_streamer_internal.h"

const char *colorspace_name(uint8_t colorspace)
{
	switch (colorspace) {
	case GC573_USER_COLORSPACE_RGB:
		return "RGB";
	case GC573_USER_COLORSPACE_YCBCR422:
		return "YCbCr 4:2:2";
	case GC573_USER_COLORSPACE_YCBCR444:
		return "YCbCr 4:4:4";
	case GC573_USER_COLORSPACE_YCBCR420:
		return "YCbCr 4:2:0";
	default:
		return "unknown";
	}
}

static enum gc573_user_input_class
signal_input_class(const struct gc573_user_video_signal *sig)
{
	if (sig->width >= 1920 && sig->height >= 2160)
		return GC573_USER_INPUT_UHD;
	if (sig->height <= 576)
		return GC573_USER_INPUT_SD;
	if (sig->width > 720 || sig->height > 576)
		return GC573_USER_INPUT_HD;
	return GC573_USER_INPUT_SD;
}

static enum gc573_user_sampling
signal_sampling(const struct gc573_user_video_signal *sig)
{
	switch (sig->colorspace) {
	case GC573_USER_COLORSPACE_RGB:
		return GC573_USER_SAMPLING_RGB;
	case GC573_USER_COLORSPACE_YCBCR422:
		return GC573_USER_SAMPLING_YUV422;
	case GC573_USER_COLORSPACE_YCBCR444:
		return GC573_USER_SAMPLING_YUV444;
	case GC573_USER_COLORSPACE_YCBCR420:
	default:
		return GC573_USER_SAMPLING_YUV420;
	}
}

static enum gc573_user_colorimetry
signal_colorimetry(const struct gc573_user_video_signal *sig)
{
	/* SD, including 240p super-resolution, is always BT.601. */
	if (signal_input_class(sig) == GC573_USER_INPUT_SD)
		return GC573_USER_COLORIMETRY_BT601;
	if (sig->colorimetry == 3 &&
	    sig->extended_colorimetry >= 5 && sig->extended_colorimetry <= 6)
		return GC573_USER_COLORIMETRY_BT2020;
	return GC573_USER_COLORIMETRY_BT709;
}

static enum gc573_user_encoding
signal_encoding(const struct gc573_user_video_signal *sig)
{
	if (sig->colorspace != GC573_USER_COLORSPACE_RGB)
		return GC573_USER_ENCODING_YUV;
	return sig->rgb_quantization == 1 ? GC573_USER_ENCODING_RGB_LIMITED :
					   GC573_USER_ENCODING_RGB_FULL;
}

void raise_memlock_limit(void)
{
	struct rlimit rl;
	struct rlimit want;

	if (getrlimit(RLIMIT_MEMLOCK, &rl) < 0)
		return;

	if (rl.rlim_cur == RLIM_INFINITY && rl.rlim_max == RLIM_INFINITY) {
		pr_info("RLIMIT_MEMLOCK: unlimited");
		return;
	}

	/*
	 * Prefer a fully unlimited limit.  This succeeds when the process has
	 * CAP_SYS_RESOURCE (for example when launched via a privileged unit or
	 * when the hard limit was already unlimited).  Otherwise raise the soft
	 * limit to the existing hard limit, which never needs privileges.
	 */
	want.rlim_cur = RLIM_INFINITY;
	want.rlim_max = RLIM_INFINITY;
	if (setrlimit(RLIMIT_MEMLOCK, &want) == 0) {
		rl = want;
	} else if (rl.rlim_cur != rl.rlim_max) {
		want = rl;
		want.rlim_cur = rl.rlim_max;
		if (setrlimit(RLIMIT_MEMLOCK, &want) == 0) {
			rl = want;
		} else {
			pr_warn("Cannot raise RLIMIT_MEMLOCK to the hard limit: %s",
				strerror(errno));
		}
	}

	if (rl.rlim_cur == RLIM_INFINITY)
		pr_info("RLIMIT_MEMLOCK: unlimited");
	else
		pr_info("RLIMIT_MEMLOCK: %llu KB (hard limit %llu KB)",
			(unsigned long long)rl.rlim_cur / 1024U,
			(unsigned long long)rl.rlim_max / 1024U);
}

/*
 * VFIO type1 skips RLIMIT_MEMLOCK accounting entirely when the mapping task
 * has CAP_IPC_LOCK (dma->lock_cap), so a file capability set by install.sh
 * must lift our own budget check as well.  Query the effective set with the
 * raw capget syscall to avoid a libcap dependency.
 */
static bool has_cap_ipc_lock(void)
{
	struct __user_cap_header_struct hdr = {
		.version = _LINUX_CAPABILITY_VERSION_3,
		.pid = 0,
	};
	struct __user_cap_data_struct data[_LINUX_CAPABILITY_U32S_3] = { 0 };

	if (syscall(SYS_capget, &hdr, data) < 0)
		return false;

	return (data[CAP_TO_INDEX(CAP_IPC_LOCK)].effective &
		CAP_TO_MASK(CAP_IPC_LOCK)) != 0;
}

static size_t memlock_budget_bytes(void)
{
	struct rlimit rl;

	if (has_cap_ipc_lock())
		return SIZE_MAX;
	if (getrlimit(RLIMIT_MEMLOCK, &rl) < 0)
		return 0;
	if (rl.rlim_cur == RLIM_INFINITY)
		return SIZE_MAX;
	if (rl.rlim_cur <= MEMLOCK_RESERVE_BYTES)
		return 0;
	return (size_t)rl.rlim_cur - MEMLOCK_RESERVE_BYTES;
}

/*
 * Native capture only.  The userspace engine does not wire the FPGA
 * downscaler into the DMA geometry, so an output smaller than the input
 * leaves the VIP bridge producing input-height lines into a short buffer and
 * stalls the DMA.  Always request the native frame size and fail loudly when
 * RLIMIT_MEMLOCK cannot hold it.
 */
int compute_output_and_buffers(
				const struct gc573_user_video_signal *sig,
				unsigned int *out_width,
				unsigned int *out_height,
				unsigned int *num_buffers)
{
	static uint32_t reported_width;
	static uint32_t reported_height;
	static size_t reported_need;
	size_t budget = memlock_budget_bytes();
	unsigned int width = sig->width;
	unsigned int height = sig->height;
	size_t frame_map;
	size_t buffer_cost;
	unsigned int target;
	unsigned int buffers;

	if (!width || !height || (width & 1U))
		return -EINVAL;

	frame_map = ((size_t)width * height * 2U + 4095U) & ~(size_t)4095U;
	buffer_cost = frame_map + GC573_USER_VIDEO_DESC_TABLE_SIZE;

	/*
	 * Pick a ring depth that keeps at least two FPGA channels armed while one
	 * buffer is copied in software.  Small frames get a deeper ring because
	 * the memory cost is negligible and the extra slack absorbs render-side
	 * jitter from the Wayland compositor.
	 */
	if (frame_map <= 2U * 1024U * 1024U)
		target = VIDEO_RING_720P;
	else if (frame_map <= 4U * 1024U * 1024U)
		target = VIDEO_RING_1080P;
	else if (frame_map <= 8U * 1024U * 1024U)
		target = VIDEO_RING_1440P;
	else
		target = VIDEO_RING_4K;

	if (target > GC573_USER_VIDEO_MAX_BUFFERS)
		target = GC573_USER_VIDEO_MAX_BUFFERS;
	/* Never go below three buffers while the budget allows two free channels. */
	if (target < VIDEO_RING_MIN)
		target = VIDEO_RING_MIN;

	if (budget != SIZE_MAX && buffer_cost > budget) {
		if (width != reported_width || height != reported_height ||
		    buffer_cost != reported_need) {
			pr_err("Cannot map native %ux%u YUYV frame (%zu KB) plus descriptor page: "
			       "RLIMIT_MEMLOCK budget is %zu KB; raise it with "
			       "'ulimit -l unlimited', LimitMEMLOCK=64M or CAP_IPC_LOCK",
			       width, height, frame_map / 1024U,
			       budget / 1024U);
			reported_width = width;
			reported_height = height;
			reported_need = buffer_cost;
		}
		return -ENOMEM;
	}

	reported_width = 0;
	reported_height = 0;
	reported_need = 0;

	if (budget == SIZE_MAX || buffer_cost == 0) {
		buffers = target;
	} else {
		buffers = (unsigned int)(budget / buffer_cost);
		if (!buffers)
			buffers = 1U;
		if (buffers > target)
			buffers = target;
	}

	if (buffers < target) {
		pr_info("RLIMIT_MEMLOCK allows %u of %u DMA buffers for %ux%u (%zu KB each)",
			buffers, target, width, height, buffer_cost / 1024U);
	}

	*out_width = width;
	*out_height = height;
	*num_buffers = buffers;
	return 0;
}

/* Wait up to @timeout_ms for the IT6805 to report SCDT. */
static bool wait_capture_scdt(void *bar0, unsigned int timeout_ms)
{
	for (unsigned int waited = 0; waited < timeout_ms; waited += 20) {
		struct gc573_user_video_signal st = { 0 };

		if (gc573_user_it6805_poll_status(bar0, &st) == 0 &&
		    st.scdt_locked)
			return true;
		SDL_Delay(20);
	}
	return false;
}

/*
 * Link EQ settings that were clean last time, per receiver, kept in memory
 * for re-locks and in $XDG_STATE_HOME/everlive/link-eq across restarts.
 * The tuner verifies them by measurement, so a stale file only costs one
 * 100 ms check before the normal auto-EQ runs.
 */
static struct gc573_rx_eq_state g_eq_saved[GC573_RX_PORT_COUNT];
static bool g_eq_saved_loaded;
static const char *const eq_state_key[GC573_RX_PORT_COUNT] = {
	[GC573_RX_INPUT] = "input",
	[GC573_RX_CAPTURE] = "capture",
};

static bool eq_state_path(char *buf, size_t len, bool create_dir)
{
	const char *base = getenv("XDG_STATE_HOME");
	const char *home = getenv("HOME");
	char dir[PATH_MAX];
	int n;

	if (base && *base)
		n = snprintf(dir, sizeof(dir), "%s/everlive", base);
	else if (home && *home)
		n = snprintf(dir, sizeof(dir), "%s/.local/state/everlive", home);
	else
		return false;
	if (n < 0 || (size_t)n >= sizeof(dir))
		return false;
	if (create_dir) {
		/* Create each missing component (~/.local/state may not exist). */
		for (char *c = dir + 1; *c; c++) {
			if (*c != '/')
				continue;
			*c = '\0';
			mkdir(dir, 0700);
			*c = '/';
		}
		mkdir(dir, 0700);
	}
	n = snprintf(buf, len, "%s/link-eq", dir);
	return n > 0 && (size_t)n < len;
}

void eq_state_load(void)
{
	char path[PATH_MAX], line[256];
	FILE *f;

	g_eq_saved_loaded = true;
	if (!eq_state_path(path, sizeof(path), false))
		return;
	f = fopen(path, "r");
	if (!f)
		return;
	while (fgets(line, sizeof(line), f)) {
		struct gc573_rx_eq_state st = { .valid = true };
		unsigned int rs[3], t[9], dfe;
		char key[16];

		if (sscanf(line, "%15s dfe=%u rs=%x,%x,%x taps=%x,%x,%x,%x,%x,%x,%x,%x,%x",
			   key, &dfe, &rs[0], &rs[1], &rs[2], &t[0], &t[1], &t[2],
			   &t[3], &t[4], &t[5], &t[6], &t[7], &t[8]) != 14)
			continue;
		st.dfe = dfe != 0;
		for (int ch = 0; ch < 3; ch++) {
			st.rs[ch] = (u8)(rs[ch] & 0x7f);
			for (int k = 0; k < 3; k++)
				st.taps[ch][k] = (u8)t[ch * 3 + k];
		}
		for (int port = 0; port < GC573_RX_PORT_COUNT; port++)
			if (strcmp(key, eq_state_key[port]) == 0)
				g_eq_saved[port] = st;
	}
	fclose(f);
}

void eq_state_save(void)
{
	char path[PATH_MAX], tmp[PATH_MAX + 8];
	FILE *f;

	if (!eq_state_path(path, sizeof(path), true))
		return;
	snprintf(tmp, sizeof(tmp), "%s.tmp", path);
	f = fopen(tmp, "w");
	if (!f)
		return;
	fprintf(f, "# EverLive GC573 link EQ that was error-free last time (safe to delete)\n");
	for (int port = 0; port < GC573_RX_PORT_COUNT; port++) {
		const struct gc573_rx_eq_state *st = &g_eq_saved[port];

		if (!st->valid)
			continue;
		fprintf(f, "%s dfe=%d rs=%02x,%02x,%02x taps=%02x,%02x,%02x,%02x,%02x,%02x,%02x,%02x,%02x\n",
			eq_state_key[port], st->dfe ? 1 : 0,
			st->rs[0], st->rs[1], st->rs[2],
			st->taps[0][0], st->taps[0][1], st->taps[0][2],
			st->taps[1][0], st->taps[1][1], st->taps[1][2],
			st->taps[2][0], st->taps[2][1], st->taps[2][2]);
	}
	if (fclose(f) == 0)
		rename(tmp, path);
	else
		unlink(tmp);
}

/*
 * Equalise an HDMI 2.0 link before the timing is measured: first the card's
 * input (IT6664), whose errors are re-encoded and invisible downstream, then
 * the internal hop into the IT6805.  Afterwards give the receiver a moment
 * to re-assert SCDT if the EQ retraining dropped it.
 */
void tune_link_eq(void *bar0)
{
	bool touched = false;
	bool save = false;

	if (!gc573_rx_link_is_hdmi2(bar0))
		return;
	if (!g_eq_saved_loaded)
		eq_state_load();

	for (int port = 0; port < GC573_RX_PORT_COUNT; port++) {
		struct gc573_rx_eq_result eq;
		const char *name = gc573_rx_port_name(port);
		int ret = gc573_rx_eq_tune(bar0, port, &g_eq_saved[port], &eq);
		char before[16], after[16], saved_info[24];

		if (ret < 0) {
			pr_warn("HDMI 2.0 link EQ (%s) failed: %d", name, ret);
			touched = true;
			continue;
		}
		if (!eq.ran) {
			if (eq.ced_valid)
				printf("[HDMI] Link EQ %s: error-free; keeping current EQ\n",
				       name);
			else if (!getenv("EVERLIVE_NO_AUTO_EQ"))
				printf("[HDMI] Link EQ %s: skipped\n", name);
			continue;
		}
		touched = true;
		if (eq.state.valid && !eq.used_saved) {
			g_eq_saved[port] = eq.state;
			save = true;
		}
		if (!eq.saved_tried)
			snprintf(saved_info, sizeof(saved_info), "none");
		else
			snprintf(saved_info, sizeof(saved_info), "%u errors",
				 eq.saved_errors);
		if (eq.before_valid)
			snprintf(before, sizeof(before), "%u", eq.errors_before);
		else
			snprintf(before, sizeof(before), "n/a");
		if (eq.ced_valid)
			snprintf(after, sizeof(after), "%u", eq.errors_after);
		else
			snprintf(after, sizeof(after), "n/a");
		printf("[HDMI] Link EQ %s: TMDS errors %s -> %s per 100 ms (B/G/R %u/%u/%u) | RS B/G/R 0x%02x/0x%02x/0x%02x | saved EQ %s | auto-EQ %s | DFE %s | sweep %s | skew %s | %u ms\n",
		       name, before, after,
		       eq.ch_errors_after[0], eq.ch_errors_after[1],
		       eq.ch_errors_after[2],
		       eq.rs[0], eq.rs[1], eq.rs[2],
		       saved_info,
		       eq.used_saved ? "skipped" :
		       eq.auto_eq_done ? "done" : "failed",
		       eq.dfe_applied ? "on" : "off",
		       !eq.swept ? "no" : eq.kept_auto ? "lost to auto-EQ" : "yes",
		       !eq.swept ? "auto" : eq.skew_trained ? "trained" : "forced 0",
		       eq.elapsed_ms);
	}
	if (save)
		eq_state_save();
	if (!touched)
		return;

	if (wait_capture_scdt(bar0, 500))
		return;
	/*
	 * Retuning the input can leave the IT6664's TX1 (the internal link to
	 * the IT6805) on a stale clock without the RX ever reporting a sync
	 * loss, so nothing re-arms it.  Do what an RX re-lock would do.
	 */
	pr_warn("SCDT did not re-lock within 500 ms after link EQ; re-arming the IT6664 outputs");
	if (gc573_user_it6664_relink_outputs(bar0) < 0) {
		pr_warn("IT6664 output re-arm failed");
		return;
	}
	if (wait_capture_scdt(bar0, 1000))
		pr_info("Capture link re-locked after re-arming the IT6664 outputs");
	else
		pr_warn("SCDT still not locked after re-arming the IT6664 outputs");
}

bool signal_usable(const struct gc573_user_video_signal *sig)
{
	return sig->scdt_locked && sig->avi_valid && sig->width && sig->height &&
	       sig->pixel_clock_khz && sig->frame_rate_hz;
}

bool signal_rate_changed(uint32_t hz_a, uint32_t x100_a,
				uint32_t hz_b, uint32_t x100_b)
{
	uint32_t hz_diff;
	uint32_t x100_diff;

	if (!hz_a || !hz_b)
		return hz_a != hz_b;

	hz_diff = hz_a > hz_b ? hz_a - hz_b : hz_b - hz_a;
	/* Mirror the kernel's 2 Hz frame-rate hysteresis. */
	if (hz_diff >= 2)
		return true;

	/*
	 * A short pixel-clock sample can under-read 1440p120 by several Hz
	 * while normalizing to the same nominal rate.  Only treat a large
	 * x100 difference inside the same nominal bucket as a real change.
	 */
	if (!x100_a || !x100_b)
		return false;
	x100_diff = x100_a > x100_b ? x100_a - x100_b : x100_b - x100_a;
	return x100_diff > 1000;
}

bool signal_parameters_equal(const struct gc573_user_video_signal *a,
				    const struct gc573_user_video_signal *b,
				    bool compare_rate)
{
	if (a->width != b->width || a->height != b->height ||
	    a->interlaced != b->interlaced ||
	    a->colorspace != b->colorspace)
		return false;

	return !compare_rate ||
	       !signal_rate_changed(a->frame_rate_hz, a->frame_rate_x100,
				    b->frame_rate_hz, b->frame_rate_x100);
}

float display_aspect_for_signal(
			const struct gc573_user_video_signal *sig)
{
	/*
	 * 3840x1080 is RetroTINK-4K Pro anamorphic 16:9 4K120 BFI mode.
	 * Automatically stretch 2x vertically to fill 16:9 without requiring manual overrides.
	 */
	if (sig->width == 3840 && sig->height == 1080)
		return 16.0f / 9.0f;

	/* 240p/288p super-resolution and 480i/576i are presented as 4:3. */
	switch (sig->height) {
	case 240:
	case 288:
	case 480:
	case 576:
		return 4.0f / 3.0f;
	default:
		return (float)sig->width / (float)sig->height;
	}
}


int configure_and_start(struct gc573_vfio_ctx *ctx,
			       struct gc573_user_video *video,
			       bool *video_ready,
			       struct gc573_user_video_signal *sig,
			       unsigned int out_width,
			       unsigned int out_height,
			       unsigned int num_buffers)
{
	struct gc573_user_fpga_config cfg = { 0 };
	int ret;

	/*
	 * Program the IT6805 output path first: TTL/LVDS mode, DDR/dual-pixel
	 * selection, colour space and the final tristate release.
	 */
	ret = gc573_user_it6805_apply_signal_output(ctx->bar0, sig);
	if (ret < 0) {
		pr_err("IT6805 output path enable failed: %d", ret);
		return ret;
	}

	cfg.input_width = sig->width;
	cfg.input_height = sig->height;
	cfg.output_width = out_width;
	cfg.output_height = out_height;
	cfg.input_frame_rate_hz = sig->frame_rate_hz;
	cfg.input_frame_rate_x100 = sig->frame_rate_x100;
	cfg.output_frame_rate_hz = sig->frame_rate_hz;
	cfg.input_class = signal_input_class(sig);
	cfg.input_encoding = signal_encoding(sig);
	cfg.input_sampling = signal_sampling(sig);
	cfg.input_colorimetry = signal_colorimetry(sig);
	cfg.interlaced = sig->interlaced;
	cfg.dual_pixel = sig->dual_pixel;
	cfg.ddr = sig->ddr;

	/* Ensure FPGA DDR sampler is armed */
	gc573_user_bridge_wait_for_ddr(ctx->bar0);

	ret = gc573_user_fpga_reset_dma(ctx->bar0);
	if (ret < 0) {
		pr_err("FPGA DMA reset failed: %d", ret);
		return ret;
	}

	ret = gc573_user_fpga_configure(ctx->bar0, &cfg);
	if (ret < 0) {
		pr_err("FPGA VIP configuration failed: %d", ret);
		return ret;
	}

	if (*video_ready &&
	    (video->width != out_width || video->height != out_height)) {
		gc573_user_video_stop_timeout(video, VIDEO_STOP_HOT_MS);
		gc573_user_video_cleanup(video);
		*video_ready = false;
	}

	if (!*video_ready) {
		ret = gc573_user_video_init(video, ctx, ctx->bar0,
					    out_width, out_height,
					    num_buffers);
		if (ret < 0 && num_buffers > 1U &&
		    (ret == -ENOMEM || ret == -EPERM || ret == -EAGAIN)) {
			/*
			 * VFIO pins every mapped frame against RLIMIT_MEMLOCK.
			 * Keep the image alive with one buffer instead of failing
			 * capture completely.
			 */
			pr_warn("VFIO memlock limit reached with %u DMA buffers; retrying with 1 buffer",
				num_buffers);
			ret = gc573_user_video_init(video, ctx, ctx->bar0,
						    out_width, out_height, 1);
		}
		if (ret < 0) {
			pr_err("Video DMA initialization failed: %d", ret);
			return ret;
		}
		*video_ready = true;
	}

	ret = gc573_user_video_start(video);
	if (ret < 0) {
		pr_err("Video DMA start failed: %d", ret);
		return ret;
	}

	/*
	 * The DMA reset can return the LED block to the bitstream default.
	 * Re-arm the selected colour; profile, divider and opcode sequence are
	 * unchanged.
	 */
	if (g_led_mode == STREAM_LED_WAVE) {
		uint32_t default_zones[5] = {
			0x00ff0000, 0x00ffff00, 0x0000ff00, 0x0000ffff, 0x008000ff,
		};
		gc573_user_set_led_zones(ctx->bar0, default_zones);
	} else {
		gc573_user_led_refresh(ctx->bar0, g_led_r, g_led_g, g_led_b);
	}

	if (!gc573_user_fpga_mode_known(sig->width, sig->height,
					sig->frame_rate_hz,
					sig->frame_rate_x100))
		pr_info("Mode %ux%u%s @ %u.%02u Hz is not in the verified kernel table; attempting anyway",
			sig->width, sig->height, sig->interlaced ? "i" : "p",
			sig->frame_rate_x100 / 100, sig->frame_rate_x100 % 100);

	printf("[VIDEO] Capturing %ux%u%s @ %u.%02u Hz (VIP period %.2f Hz, %s, pclk %u kHz) -> %ux%u YUYV%s\n",
	       sig->width, sig->height, sig->interlaced ? "i" : "p",
	       sig->frame_rate_x100 / 100, sig->frame_rate_x100 % 100,
	       (double)sig->frame_rate_x100 / 100.0,
	       colorspace_name(sig->colorspace), sig->pixel_clock_khz,
	       out_width, out_height,
	       (out_width != sig->width || out_height != sig->height) ?
		" (scaled)" : "");
	printf("[VIDEO] IT6805 output: DDR=%u dual-pixel=%u DVI=%u\n",
	       sig->ddr, sig->dual_pixel, sig->is_dvi);
	if (sig->interlaced) {
		u32 field_height = sig->height / 2U;

		printf("[VIDEO] Interlaced field %ux%u, clip_height=0x%08x\n",
		       sig->width, field_height,
		       (field_height << 16) | field_height);
	}

	u32 vstat = readl((u8 *)ctx->bar0 + 0x1004);
	u32 vwidth = readl((u8 *)ctx->bar0 + 0x1008);
	u32 vheight = readl((u8 *)ctx->bar0 + 0x100c);
	u32 vddr = readl((u8 *)ctx->bar0 + 0x107c);
	u32 gpio = readl((u8 *)ctx->bar0 + 0x40);
	printf("[VIDEO] FPGA Bridge: status=0x%08x size=%ux%u DDR=0x%08x GPIO=0x%08x (Splitter SCDT Pin3=%u)\n",
	       vstat, vwidth & 0xffff, vheight & 0xffff, vddr, gpio, !!(gpio & BIT(3)));
	printf("[VIDEO] VIP regs period=0x%08x rate=0x%08x\n",
	       readl((u8 *)ctx->bar0 + 0x103c),
	       readl((u8 *)ctx->bar0 + 0x1080));

	return 0;
}

struct frame_preview g_preview;

static void *preview_thread(void *arg)
{
	struct frame_preview *preview = arg;

	while (!preview->stop) {
		int index = gc573_user_video_poll(preview->video, 2);
		int slot = -1;

		if (index == -2) {
			__atomic_store_n(&preview->stalled, true,
					 __ATOMIC_RELAXED);
			break;
		}
		if (index < 0)
			continue;

		/*
		 * Diagnostic frame dumps must never run on the hot path: stdout can
		 * block for milliseconds when it is a pipe or a busy terminal, which
		 * starves the DMA ring and produces a visible hitch every 300 frames
		 * (exactly the ~5 s period reported on 60 Hz sources).
		 */
		if (g_trace_mode) {
			uint64_t frame_no = __atomic_load_n(&preview->video->frames,
							    __ATOMIC_RELAXED);

			if (frame_no == 1 || frame_no == 60 ||
			    frame_no % 300 == 0) {
				const uint8_t *p =
					(const uint8_t *)preview->video->buffers[index].vaddr;

				printf("[FRAME #%lu] Buf %d (vaddr=%p): %02x %02x %02x %02x %02x %02x %02x %02x | %02x %02x %02x %02x %02x %02x %02x %02x\n",
				       (unsigned long)frame_no, index,
				       (void *)p,
				       p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7],
				       p[8], p[9], p[10], p[11], p[12], p[13], p[14],
				       p[15]);
			}
		}

		/*
		 * Frame generation: feed the capture ring on EVERY DMA
		 * frame while a frame generation mode is selected.  The ring runs the
		 * deduplicator internally, so a real 30/60 FPS transition frame can
		 * never be skipped just because the renderer was busy.
		 */
		pthread_mutex_lock(&g_framegen_lock);
		if (g_framegen &&
		    __atomic_load_n(&g_fg_feed, __ATOMIC_RELAXED)) {
			uint64_t fg_ts = gc573_user_video_frame_time_us(
				preview->video, index);

			everlive_framegen_input(
				g_framegen,
				(const uint8_t *)preview->video->buffers[index].vaddr,
				fg_ts);
		}
		pthread_mutex_unlock(&g_framegen_lock);

		/*
		 * The Vulkan path renders from the framegen ring and the async V4L2
		 * pump drains the preview ring on its own.  With neither consumer the
		 * per-frame copy would only be wasted bandwidth, so skip it.  When the
		 * sink is idle a low-rate keepalive copy keeps OBS instant-open safe.
		 */
		{
			bool need = __atomic_load_n(&g_preview_needed,
						    __ATOMIC_RELAXED) != 0;

			if (!need &&
			    __atomic_load_n(&g_preview_keepalive,
					    __ATOMIC_RELAXED)) {
				static uint64_t last_keepalive_us;
				uint64_t n = now_us();

				if (!last_keepalive_us ||
				    n - last_keepalive_us >=
					    (uint64_t)V4L2_SINK_KEEPALIVE_MS * 1000ULL) {
					last_keepalive_us = n;
					need = true;
				}
			}

			if (!need) {
				gc573_user_video_release(preview->video,
							 index);
				continue;
			}
		}

		pthread_mutex_lock(&preview->lock);
		for (unsigned int i = 0; i < preview->count; i++) {
			if (!preview->busy[i] && (int)i != preview->latest) {
				slot = (int)i;
				break;
			}
		}
		pthread_mutex_unlock(&preview->lock);

		if (slot < 0) {
			__atomic_fetch_add(&preview->dropped, 1, __ATOMIC_RELAXED);
			gc573_user_video_release(preview->video, index);
			continue;
		}

		uint64_t frame_us =
			gc573_user_video_frame_time_us(preview->video, index);

		/* Not published and not busy: this slot belongs to this thread. */
		memcpy(preview->buffers[slot],
		       preview->video->buffers[index].vaddr, preview->bytes);

		/*
		 * Tonemap once, in place, before the window and the async V4L2 pump
		 * read the slot.  The virtual-camera feed then sees exactly the same
		 * picture as the display and OBS.
		 */
		if (gc573_hdr_active())
			gc573_hdr_tonemap_yuyv(preview->buffers[slot],
					       preview->width, preview->height);

		gc573_camera_publish(preview->buffers[slot], preview->bytes,
				     preview->width, preview->height, false);

		pthread_mutex_lock(&preview->lock);
		preview->ts_us[slot] = frame_us;
		preview->latest = slot;
		preview->seq++;
		pthread_mutex_unlock(&preview->lock);

		gc573_user_video_release(preview->video, index);
	}
	return NULL;
}

static void preview_free_buffers(void)
{
	for (unsigned int i = 0; i < PREVIEW_MAX_BUFFERS; i++) {
		free(g_preview.buffers[i]);
		g_preview.buffers[i] = NULL;
		g_preview.busy[i] = false;
		g_preview.ts_us[i] = 0;
	}
	g_preview.count = 0;
	g_preview.latest = -1;
}

void preview_stop(void)
{
	/*
	 * The asynchronous V4L2 pump consumes preview slots; it must be joined
	 * before the ring buffers are freed.
	 */
	v4l2_pump_stop();
	if (g_preview.started) {
		g_preview.stop = true;
		pthread_join(g_preview.thread, NULL);
		g_preview.started = false;
	}
	preview_free_buffers();
	gc573_camera_mark_no_signal();
}

/*
 * Ring depth between the DMA thread and the renderer.  One slot is held by
 * the renderer while it uploads a texture, one can be pending for the next
 * present, and at least one stays free for the copy thread.  More DMA
 * channels therefore need one more slot, capped to keep 4K allocations sane.
 */
static unsigned int preview_depth(unsigned int channels, size_t bytes)
{
	unsigned int depth = channels + 1U;

	if (depth < PREVIEW_MIN_BUFFERS)
		depth = PREVIEW_MIN_BUFFERS;
	/* Large frames are copied in ~1 ms; three slots are already plenty. */
	if (bytes > 8U * 1024U * 1024U && depth > PREVIEW_MIN_BUFFERS)
		depth = PREVIEW_MIN_BUFFERS;
	if (depth > PREVIEW_MAX_BUFFERS)
		depth = PREVIEW_MAX_BUFFERS;
	return depth;
}

int preview_start(struct gc573_user_video *video, size_t bytes,
			 unsigned int channels)
{
	unsigned int depth = preview_depth(channels, bytes);

	preview_stop();
	for (unsigned int i = 0; i < depth; i++) {
		g_preview.buffers[i] = malloc(bytes);
		if (!g_preview.buffers[i]) {
			preview_free_buffers();
			return -ENOMEM;
		}
		g_preview.busy[i] = false;
		g_preview.ts_us[i] = 0;
	}
	if (!g_preview.lock_ready) {
		pthread_mutex_init(&g_preview.lock, NULL);
		g_preview.lock_ready = true;
	}
	g_preview.count = depth;
	g_preview.video = video;
	g_preview.bytes = bytes;
	g_preview.width = video->width;
	g_preview.height = video->height;
	g_preview.seq = 0;
	g_preview.consumed = 0;
	g_preview.dropped = 0;
	g_preview.latest = -1;
	g_preview.taken_age_us = 0;
	g_preview.stop = false;
	g_preview.stalled = false;
	int err = pthread_create(&g_preview.thread, NULL, preview_thread,
				 &g_preview);
	if (err != 0) {
		preview_free_buffers();
		return -err;
	}
	g_preview.started = true;
	return 0;
}

/*
 * Returns a handle (>0) for the newest frame and points @pixels at its
 * buffer.  The caller must call preview_release() once SDL_UpdateTexture()
 * has copied the data.  Returns 0 when no new frame is available.
 */
int preview_take(void **pixels)
{
	int slot;

	if (!g_preview.started)
		return 0;

	pthread_mutex_lock(&g_preview.lock);
	if (g_preview.latest < 0 || g_preview.seq == g_preview.consumed) {
		pthread_mutex_unlock(&g_preview.lock);
		return 0;
	}
	slot = g_preview.latest;
	g_preview.latest = -1;
	g_preview.busy[slot] = true;
	g_preview.consumed = g_preview.seq;
	{
		uint64_t now = now_us();

		g_preview.taken_age_us = (now > g_preview.ts_us[slot]) ?
			now - g_preview.ts_us[slot] : 0;
	}
	pthread_mutex_unlock(&g_preview.lock);

	*pixels = g_preview.buffers[slot];
	return slot + 1;
}

void preview_release(int handle)
{
	int slot = handle - 1;

	if (slot < 0 || slot >= (int)PREVIEW_MAX_BUFFERS)
		return;

	pthread_mutex_lock(&g_preview.lock);
	g_preview.busy[slot] = false;
	pthread_mutex_unlock(&g_preview.lock);
}


static void watch_capture(struct signal_watch *watch,
			  const struct gc573_user_video_signal *probe,
			  bool timing_diff)
{
	watch->active = true;
	watch->width = probe->width;
	watch->height = probe->height;
	watch->interlaced = probe->interlaced;
	watch->colorspace = probe->colorspace;
	watch->frame_rate_hz = probe->frame_rate_hz;
	watch->frame_rate_x100 = probe->frame_rate_x100;
	watch->rate_valid = probe->frame_rate_hz != 0;
	watch->timing_diff = timing_diff;
	watch->hits = 1;
}

bool watch_update(struct signal_watch *watch,
			 const struct gc573_user_video_signal *current,
			 const struct gc573_user_video_signal *probe)
{
	bool probe_rate_valid = probe->frame_rate_hz != 0;
	bool timing_current = probe->width == current->width &&
			      probe->height == current->height &&
			      probe->interlaced == current->interlaced &&
			      probe->colorspace == current->colorspace;
	bool rate_current = !probe_rate_valid || !current->frame_rate_hz ||
			    !signal_rate_changed(
				    probe->frame_rate_hz,
				    probe->frame_rate_x100,
				    current->frame_rate_hz,
				    current->frame_rate_x100);
	bool timing_candidate;
	bool rate_candidate;

	if (!watch->active) {
		if (timing_current && rate_current)
			return false;
		watch_capture(watch, probe, !timing_current);
		return false;
	}

	timing_candidate = watch->width == probe->width &&
			   watch->height == probe->height &&
			   watch->interlaced == probe->interlaced &&
			   watch->colorspace == probe->colorspace;
	rate_candidate = !probe_rate_valid || !watch->rate_valid ||
			 !signal_rate_changed(probe->frame_rate_hz,
					      probe->frame_rate_x100,
					      watch->frame_rate_hz,
					      watch->frame_rate_x100);

	if (timing_candidate && rate_candidate) {
		/*
		 * A cheap timing probe cannot confirm a rate-only change.
		 * Require two pixel-clock probes for that case, but let a timing
		 * probe confirm a candidate that already differs in geometry or
		 * colorspace.
		 */
		if (!probe_rate_valid && !watch->timing_diff)
			return false;
		if (probe_rate_valid) {
			watch->frame_rate_hz = probe->frame_rate_hz;
			watch->frame_rate_x100 = probe->frame_rate_x100;
			watch->rate_valid = true;
		}
		watch->hits++;
		return watch->hits >= SIGNAL_CHANGE_HITS;
	}

	if (timing_current && rate_current) {
		memset(watch, 0, sizeof(*watch));
		return false;
	}

	watch_capture(watch, probe, !timing_current);
	return false;
}

static void trace_dump(struct gc573_vfio_ctx *ctx, const char *tag)
{
	u8 *b;

	if (!ctx || !ctx->bar0) {
		printf("[TRACE] %-28s BAR not mapped\n", tag);
		fflush(stdout);
		return;
	}

	b = (u8 *)ctx->bar0;
	printf("[TRACE] %-28s "
	       "rst=%08x irq=%08x/%08x ctl=%08x ch=%08x "
	       "leddiv=%08x leden=%08x scr=%08x,%08x,%08x,%08x "
	       "vip=%08x ddr=%08x vrst=%08x\n",
	       tag,
	       readl(b + 0x0000c), readl(b + 0x00010), readl(b + 0x0001c),
	       readl(b + 0x00304), readl(b + 0x00300),
	       readl(b + 0x00800), readl(b + 0x00804),
	       readl(b + 0x02008), readl(b + 0x0200c),
	       readl(b + 0x02010), readl(b + 0x02014),
	       readl(b + 0x01000), readl(b + 0x0107c),
	       readl(b + 0x50000));
	fflush(stdout);
}

static void trace_draw_digit(SDL_Renderer *renderer, int digit,
			     int x, int y, int w, int h)
{
	/* Seven-segment masks for 0..9. */
	static const unsigned int masks[10] = {
		0x3f, 0x06, 0x5b, 0x4f, 0x66,
		0x6d, 0x7d, 0x07, 0x7f, 0x6f
	};
	unsigned int mask = (digit >= 0 && digit <= 9) ? masks[digit] : 0;
	int t = w / 6;
	SDL_Rect seg;

	SDL_SetRenderDrawColor(renderer, 240, 240, 240, 255);
#define SEG(bit, rx, ry, rw, rh) do { \
		if (mask & (1U << (bit))) { \
			seg.x = (rx); seg.y = (ry); \
			seg.w = (rw); seg.h = (rh); \
			SDL_RenderFillRect(renderer, &seg); \
		} \
	} while (0)

	SEG(0, x + t, y, w - 2 * t, t);                 /* top */
	SEG(1, x + w - t, y + t, t, h / 2 - t);         /* upper right */
	SEG(2, x + w - t, y + h / 2, t, h / 2 - t);     /* lower right */
	SEG(3, x + t, y + h - t, w - 2 * t, t);         /* bottom */
	SEG(4, x, y + h / 2, t, h / 2 - t);             /* lower left */
	SEG(5, x, y + t, t, h / 2 - t);                 /* upper left */
	SEG(6, x + t, y + h / 2 - t / 2, w - 2 * t, t); /* middle */
#undef SEG
}

static void trace_show_phase(SDL_Window *window, SDL_Renderer *renderer,
			     int phase, const char *title)
{
	int out_w = 0, out_h = 0;
	int digit_w, digit_h;

	if (window)
		SDL_SetWindowTitle(window, title);
	printf("[TRACE] %s\n", title);
	fflush(stdout);

	if (!renderer || !window)
		return;
	SDL_GetRendererOutputSize(renderer, &out_w, &out_h);
	SDL_SetRenderDrawColor(renderer, 8, 10, 18, 255);
	SDL_RenderClear(renderer);

	digit_h = out_h * 2 / 3;
	digit_w = digit_h / 2;
	if (digit_w > out_w / 2) {
		digit_w = out_w / 2;
		digit_h = digit_w * 2;
	}
	trace_draw_digit(renderer, phase,
			 (out_w - digit_w) / 2, (out_h - digit_h) / 2,
			 digit_w, digit_h);

	/* Progress pips along the bottom. */
	for (int i = 0; i <= 8; i++) {
		SDL_Rect pip = {
			.x = out_w / 2 - 9 * 22 + i * 44,
			.y = out_h - 42,
			.w = 28,
			.h = 14,
		};

		if (i <= phase)
			SDL_SetRenderDrawColor(renderer, 0, 220, 240, 255);
		else
			SDL_SetRenderDrawColor(renderer, 60, 65, 80, 255);
		SDL_RenderFillRect(renderer, &pip);
	}
	SDL_RenderPresent(renderer);
}

static void trace_wait(unsigned int sec)
{
	for (unsigned int i = 0; i < sec * 10; i++) {
		SDL_PumpEvents();
		SDL_Delay(100);
	}
}

void run_teardown_trace(struct gc573_vfio_ctx *ctx,
			       struct gc573_user_video *video,
			       bool video_ready,
			       SDL_Window *window,
			       SDL_Renderer *renderer,
			       SDL_Texture *texture)
{
	printf("\n[TRACE] Starting teardown phase trace. The window stays open "
	       "and shows a large phase number. Watch the LED and note the "
	       "number when it turns red.\n");
	fflush(stdout);

	/* Keep the title bar and the phase number visible. */
	if (window) {
		SDL_SetWindowFullscreen(window, 0);
		SDL_RaiseWindow(window);
	}

	trace_dump(ctx, "phase 0: streaming");
	trace_show_phase(window, renderer, 0,
			 "TRACE 0/8 — streaming; LED should show the selected colour");
	trace_wait(6);

	preview_stop();
	if (video_ready)
		gc573_user_video_stop(video);
	trace_dump(ctx, "phase 1: DMA stopped");
	trace_show_phase(window, renderer, 1,
			 "TRACE 1/8 — DMA stopped; LED probably red");
	trace_wait(6);

	/*
	 * Candidate fix: keep the VIP pixel source running after the DMA
	 * engine has been shut down, then reload the LED profile while the
	 * video pipeline is alive again.
	 */
	if (ctx->bar0)
		gc573_user_fpga_set_output_enabled(ctx->bar0, true);
	trace_dump(ctx, "phase 2: VIP re-enabled");
	trace_show_phase(window, renderer, 2,
			 "TRACE 2/8 — VIP re-enabled; still red?");
	trace_wait(6);

	trace_show_phase(window, renderer, 3,
			 "TRACE 3/8 — re-arming LED 20x/s; colour back?");
	if (ctx->bar0) {
		for (int i = 0; i < 160; i++) {
			gc573_user_led_refresh(ctx->bar0, g_led_r, g_led_g, g_led_b);
			SDL_PumpEvents();
			SDL_Delay(50);
		}
	}
	trace_dump(ctx, "phase 3: LED re-armed for 8s");

	if (video_ready)
		gc573_user_video_unmap(video);
	trace_dump(ctx, "phase 4: DMA unmapped");
	trace_show_phase(window, renderer, 4,
			 "TRACE 4/8 — DMA unmapped; watch LED");
	trace_wait(6);

	gc573_vfio_release_irq(ctx);
	trace_dump(ctx, "phase 5: IRQ released");
	trace_show_phase(window, renderer, 5,
			 "TRACE 5/8 — IRQ released; watch LED");
	trace_wait(6);

	trace_dump(ctx, "phase 6: before BAR unmap");
	gc573_vfio_unmap_bar(ctx);
	trace_show_phase(window, renderer, 6,
			 "TRACE 6/8 — BAR unmapped; watch LED");
	trace_wait(6);

	start_led_daemon(ctx, true);
	trace_show_phase(window, renderer, 7,
			 "TRACE 7/8 — VFIO handed to daemon; watch LED");
	trace_wait(6);

	if (texture)
		SDL_DestroyTexture(texture);
	osd_destroy();
	help_destroy();
	if (renderer)
		SDL_DestroyRenderer(renderer);
	if (window)
		SDL_DestroyWindow(window);
	SDL_Quit();

	printf("[TRACE] phase 8: SDL quit; waiting 4 s for final LED state\n");
	fflush(stdout);
	sleep(4);
	printf("[TRACE] done\n");
	fflush(stdout);
}


void resume_quiesce(struct resume_ctx *rc)
{
	rc->worker_was_running = rc->audio->worker_started;

	v4l2_pump_stop();
	preview_stop();
	stop_led_worker();
	audio_stop_capture(rc->audio);
	audio_worker_stop(rc->audio);
	gc573_user_video_stop_timeout(rc->video, VIDEO_STOP_HOT_MS);
	gc573_camera_mark_no_signal();

	if (rc->audio->dma_ready) {
		gc573_user_audio_cleanup(&rc->audio->dma);
		rc->audio->dma_ready = false;
	}
	gc573_user_video_cleanup(rc->video);
	if (rc->video_ready)
		*rc->video_ready = false;
	gc573_vfio_cleanup(rc->vfio);
}

/*
 * Re-run the startup hardware bring-up.  Video/audio DMA mappings and worker
 * threads were already torn down by resume_quiesce().  On failure the VFIO
 * context is cleaned up so the caller can retry with a fresh container.
 */
int resume_reinit(struct resume_ctx *rc)
{
	int ret;

	ret = gc573_vfio_init(rc->vfio, rc->pci_addr);
	if (ret < 0) {
		gc573_vfio_cleanup(rc->vfio);
		return ret;
	}

	ret = gc573_user_hw_init(rc->vfio->bar0);
	if (ret < 0)
		goto fail_vfio;

	apply_led_initial(rc->vfio->bar0);
	if (!start_led_worker(rc->vfio))
		pr_warn("LED worker restart failed after resume");

	ret = gc573_user_it6664_init(rc->vfio->bar0);
	if (ret < 0)
		goto fail_led;

	if (gc573_user_edid_select(rc->edid_spec, NULL) < 0) {
		pr_warn("EDID profile '%s' unusable after resume; using default",
			rc->edid_spec ? rc->edid_spec : "(default)");
		gc573_user_edid_select(GC573_EDID_PROFILE_DEFAULT, NULL);
	}
	g_bitstream_enabled = gc573_user_edid_advertises_bitstream();

	ret = gc573_user_it6805_init(rc->vfio->bar0);
	if (ret < 0)
		goto fail_led;

	ret = gc573_user_program_edid_by_name(rc->vfio->bar0,
					      gc573_user_edid_active_name(), NULL);
	if (ret < 0)
		goto fail_led;

	ret = gc573_user_it6664_enable_source(rc->vfio->bar0);
	if (ret < 0)
		goto fail_led;

	if (gc573_vfio_setup_msi(rc->vfio) < 0)
		pr_warn("Interrupt setup failed after resume; falling back to IRQ polling");

	if (gc573_user_audio_init(&rc->audio->dma, rc->vfio,
				  rc->vfio->bar0) == 0) {
		rc->audio->dma_ready = true;
		if (rc->worker_was_running &&
		    audio_worker_start(rc->audio) < 0)
			pr_warn("Audio worker restart failed after resume");
	} else {
		pr_warn("Audio DMA remap failed after resume; continuing video-only");
		rc->audio->dma_ready = false;
	}

	stream_reset_audio(rc->audio);
	return 0;

fail_led:
	stop_led_worker();
fail_vfio:
	gc573_vfio_cleanup(rc->vfio);
	return ret < 0 ? ret : -EIO;
}


void capture_log_ced_tick(void *bar0, uint64_t now)
{
	static unsigned int ced_quiet_ticks;
	struct gc573_rx_ced ced[GC573_RX_PORT_COUNT];
	bool have[GC573_RX_PORT_COUNT] = { false };
	bool any = false, errors = false;

	for (int port = 0; port < GC573_RX_PORT_COUNT; port++) {
		struct gc573_rx_ced *c = &ced[port];

		if (gc573_rx_ced_poll(bar0, port, now, c) != 0 ||
		    !(c->valid[0] || c->valid[1] || c->valid[2]))
			continue;
		have[port] = any = true;
		if (c->count[0] || c->count[1] || c->count[2])
			errors = true;
	}
	if (any && (errors || ++ced_quiet_ticks >= 10)) {
		ced_quiet_ticks = 0;
		printf("[HDMI] TMDS errors B/G/R");
		for (int port = 0; port < GC573_RX_PORT_COUNT; port++) {
			const struct gc573_rx_ced *c = &ced[port];

			if (!have[port]) {
				printf(" | %s n/a", gc573_rx_port_name(port));
				continue;
			}
			printf(" | %s %u/%u/%u in %u ms",
			       gc573_rx_port_name(port),
			       c->valid[0] ? (unsigned int)c->count[0] : 0U,
			       c->valid[1] ? (unsigned int)c->count[1] : 0U,
			       c->valid[2] ? (unsigned int)c->count[2] : 0U,
			       c->window_ms);
		}
		printf("%s\n", errors ? "" : " (clean)");
	}
}
