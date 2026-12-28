/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * gc573_user_streamer.c — Native Userspace VFIO Video Streamer & Display for GC573
 *
 * Thin CLI, signal, and event-loop wiring over modular subsystems:
 *   gc573_streamer_capture.c, gc573_streamer_output.c, gc573_streamer_audio.c,
 *   gc573_streamer_osd.c, gc573_streamer_sdl.c, gc573_streamer_ipc.c,
 *   gc573_streamer_framegen.c, gc573_streamer_led.c.
 */

#include "gc573_streamer_internal.h"

volatile sig_atomic_t g_running = 1;
bool g_trace_mode;
bool g_trace_requested;
bool g_headless;
int g_mode_request;

struct everlive_framegen *g_framegen;
enum present_driver g_present_driver = PRESENT_DRIVER_OPENGL;
bool g_fg_fallback;
bool g_present_rebuild;
pthread_mutex_t g_framegen_lock = PTHREAD_MUTEX_INITIALIZER;
struct everlive_fg_config g_fg_config = {
	.mode = EVERLIVE_FG_OFF,
	.multiplier = 2,
	.flow_scale = 1.0f,
	.perf_mode = false,
	.low_latency = true,
};

int g_preview_needed = 1;
int g_preview_keepalive;
int g_v4l2_sink_idle;
int g_fg_feed;

uint8_t g_led_r = 0x00;
uint8_t g_led_g = 0xcc;
uint8_t g_led_b = 0xff;
int g_led_mode_raw = STREAM_LED_STATIC;
uint32_t g_led_packed = 0x0000ccffu;

bool g_bitstream_enabled;
enum stream_scale g_scale_mode = SCALE_FIT;
enum stream_scale g_scale_applied = SCALE_COUNT;
bool g_fullscreen;
bool g_vsync;
bool g_osd_enabled = true;
enum stream_aspect g_aspect = ASPECT_AUTO;
bool g_hdr_enabled = true;
float g_hdr_exposure_ev;
enum gc573_hdr_type g_hdr_announced = GC573_HDR_SDR;
enum osd_position g_osd_pos = OSD_POS_TOP;
enum osd_mode g_osd_mode = OSD_MODE_CARD;
int g_recording_flag;
enum everlive_osd_action g_hover_action = EVERLIVE_OSD_ACTION_NONE;

uint32_t g_audio_gain_bits = 0x3F800000u;	/* 1.0f */
int g_audio_mute_flag;
unsigned long g_parent_winid;
int g_embed_last_w;
int g_embed_last_h;

void sig_handler(int sig)
{
	(void)sig;
	g_running = 0;
}

static void print_usage(const char *prog)
{
	printf("Usage: %s [PCI_ADDRESS] [OPTIONS]\n", prog);
	printf("  --led COLOR       off|blue|green|red|cyan|magenta|yellow|white|#RRGGBB\n");
	printf("                    LED colour while streaming (default: cyan #00ccff).\n");
	printf("  --edid VALUE      default|1440p120|1080p240|/path/to/custom.edid\n");
	printf("                    Every built-in profile advertises L-PCM, AC-3 and\n");
	printf("                    DTS 5.1; 'bitstream' is a legacy alias for default.\n");
	printf("                    EDID advertised to the source (default: default).\n");
	printf("  --raw-edid        Load custom EDID files bit-exact without injecting\n");
	printf("                    AC-3/DTS descriptors (alias: --no-unify-edid).\n");
	printf("  -f, --fullscreen  Start the SDL2 window in fullscreen (F toggles).\n");
	printf("  --vsync           Pace presentation to the display refresh rate.\n");
	printf("  --no-vsync        Present as soon as a frame is ready (default).\n");
	printf("  --aspect MODE     auto|16:9|4:3|stretch (default: auto, 'a' cycles).\n");
	printf("  --scale MODE      fit|integer (default: fit, 'l' cycles).\n");
	printf("  --integer-scale   Alias for --scale integer.\n");
	printf("  --osd             Show the on-screen stats overlay (default).\n");
	printf("  --no-osd          Hide the overlay (same as --streamer-mode).\n");
	printf("  --osd-pos POS     top|bottom (default: top, 'p' toggles).\n");
	printf("  -s, --streamer-mode  Clean feed: no OSD, cursor hidden.\n");
	printf("  --v4l2 DEVICE     Write native YUYV frames to a v4l2loopback output.\n");
	printf("                    Example: --v4l2 /dev/video10\n");
	printf("  --loopback [DEV]  Shorthand for --v4l2 (default: %s).\n",
	       DEFAULT_V4L2_DEVICE);
	printf("  --headless        No SDL window/video output; capture, V4L2 and audio only.\n");
	printf("  --sdl             Open the EverLive SDL2 window (default).\n");
	printf("  --ipc-socket PATH Control socket for the Control Hub remote mode\n");
	printf("                    (default: $XDG_RUNTIME_DIR/everlive.sock).\n");
	printf("  --no-ipc          Do not open the control socket.\n");
	printf("  --shm-name NAME   Override virtual-camera POSIX SHM name (e.g. /gc573-85-00-0_v4l2_shm).\n");
	printf("  --audio-tap [NAME] Mirror the mixed audio into a PipeWire sink\n");
	printf("                    (default: %s).\n",
	       EVERLIVE_AUDIO_TAP_DEFAULT);
	printf("                    Add 'Monitor of EverLive Capture Audio' in OBS.\n");
	printf("  --audio-channels MODE  Playback layout: auto|stereo|5.1|7.1\n");
	printf("                    (default: auto = follow the HDMI source; 5.1/7.1\n");
	printf("                    falls back to an ITU-R BS.775 stereo downmix).\n");
	printf("  --no-hdr          Disable HDR10/HLG -> SDR tonemapping (bypass).\n");
	printf("  --hdr-exposure EV Exposure bias for the tonemapper, -2.0 .. +2.0.\n");
	printf("  --framegen MODE   off|2x|3x|4x|60to120|30to60|30to90|30to120 (native lsfg-vk).\n");
	printf("  --fg-mult N       Frame generation multiplier: 2, 3, or 4 (default: 2).\n");
	printf("  --fg-dedup        Enable 30-in-60 HDMI cadence deduplication (PS5/Console).\n");
	printf("  --fg-flow-scale F Optical flow quality, 0.5 .. 1.0 (default 1.0).\n");
	printf("  --fg-perf         LSFG performance mode (lower latency, less quality).\n");
	printf("  --no-fg-perf      Full LSFG quality (default).\n");
	printf("  --fg-low-latency  Preserve the minimal Vulkan swapchain image count\n");
	printf("                    (LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1, default).\n");
	printf("  --no-fg-low-latency  Let lsfg-vk add its default buffering.\n");
	printf("  --fg-backend MODE Frame generation backend: lsfg (accepted for parity).\n");
	printf("  -V, --version     Print version information and exit.\n");
	printf("  -h, --help        Show this help message and exit.\n");
	printf("  Hotkeys: g cycles frame generation Off -> 2x -> 3x -> 4x -> Off.\n");
	printf("  EVERLIVE_LED      fallback used when --led is not given.\n");
}

static bool parse_unit_float(const char *text, float *out)
{
	char *end = NULL;
	double value;

	if (!text || !*text)
		return false;

	value = strtod(text, &end);
	if (!end || end == text || *end != '\0')
		return false;
	if (value < 0.0)
		value = 0.0;
	if (value > 1.0)
		value = 1.0;
	*out = (float)value;
	return true;
}


int main(int argc, char *argv[])
{
	const char *pci_addr = NULL;
	const char *led_spec = NULL;
	const char *edid_spec = NULL;
	const char *aspect_spec = NULL;
	const char *osd_pos_spec = NULL;
	const char *v4l2_device = NULL;
	const char *ipc_socket_override = NULL;
	const char *shm_override = NULL;
	const char *audio_tap_node = NULL;
	bool audio_tap_use_default = false;
	bool ipc_disabled = false;
	struct gc573_vfio_ctx ctx;
	struct gc573_user_video video;
	struct everlive_v4l2out v4l2_sink = { .fd = -1 };
	struct audio_stream audio;
	struct standby_state standby;
	bool video_ready = false;
	bool streaming = false;
	SDL_Window *window = NULL;
	SDL_Renderer *renderer = NULL;
	SDL_Texture *texture = NULL;
	struct gc573_ipc_cmd ipc_cmd;
	uint64_t last_status_poll = 0;
	uint64_t last_service = 0;
	uint64_t last_stats = 0;
	uint64_t last_stats_us = 0;
	uint64_t last_frames = 0;
	double displayed_fps = 0.0;
	uint32_t input_width = 0;
	uint32_t input_height = 0;
	uint32_t input_rate_x100 = 0;
	uint32_t output_width = 0;
	uint32_t output_height = 0;
	float video_aspect = 16.0f / 9.0f;
	struct gc573_user_video_signal current_sig;
	struct signal_watch watch;
	bool have_signal = false;
	unsigned int signal_lost_hits = 0;
	bool rate_probe_after_scdt = false;
	char card_id[64] = "";
	struct everlive_handoff handoff = { 0 };
	int card_group = -1;
	bool handoff_resume = getenv(HANDOFF_RESUME_ENV) != NULL;
	int ret;

	/* Internal marker only: never leak it into child processes. */
	unsetenv(HANDOFF_RESUME_ENV);
	signal(SIGINT, sig_handler);
	signal(SIGTERM, sig_handler);
	/*
	 * A control client or pipe reader may disappear at any time.  Ignore
	 * SIGPIPE process-wide so those write()/send() callers observe EPIPE
	 * and can drop the peer instead of terminating the streamer.
	 */
	signal(SIGPIPE, SIG_IGN);
	g_trace_mode = getenv("GC573_TEARDOWN_TRACE") != NULL;

	for (int i = 1; i < argc; i++) {
		if (strcmp(argv[i], "--led") == 0 && i + 1 < argc) {
			led_spec = argv[++i];
		} else if (strncmp(argv[i], "--led=", 6) == 0) {
			led_spec = argv[i] + 6;
		} else if (strcmp(argv[i], "--wave") == 0) {
			led_spec = "wave";
		} else if (strcmp(argv[i], "--rainbow") == 0) {
			led_spec = "rainbow";
		} else if (strcmp(argv[i], "--edid") == 0 && i + 1 < argc) {
			edid_spec = argv[++i];
		} else if (strncmp(argv[i], "--edid=", 7) == 0) {
			edid_spec = argv[i] + 7;
		} else if (strcmp(argv[i], "--raw-edid") == 0 ||
			   strcmp(argv[i], "--no-unify-edid") == 0) {
			gc573_user_edid_set_raw_custom(true);
		} else if (strcmp(argv[i], "--v4l2") == 0) {
			if (i + 1 >= argc || argv[i + 1][0] == '-') {
				fprintf(stderr, "[V4L2] --v4l2 requires a device path (e.g. %s)\n",
					DEFAULT_V4L2_DEVICE);
				return 1;
			}
			v4l2_device = argv[++i];
		} else if (strncmp(argv[i], "--v4l2=", 7) == 0) {
			v4l2_device = argv[i] + 7;
		} else if (strcmp(argv[i], "--loopback") == 0) {
			if (i + 1 < argc &&
			    strncmp(argv[i + 1], "/dev/", 5) == 0)
				v4l2_device = argv[++i];
			else
				v4l2_device = DEFAULT_V4L2_DEVICE;
		} else if (strncmp(argv[i], "--loopback=", 11) == 0) {
			v4l2_device = argv[i] + 11;
		} else if (strcmp(argv[i], "--headless") == 0) {
			g_headless = true;
		} else if (strcmp(argv[i], "--sdl") == 0) {
			g_headless = false;
		} else if (strcmp(argv[i], "--ipc-socket") == 0 && i + 1 < argc) {
			ipc_socket_override = argv[++i];
		} else if (strncmp(argv[i], "--ipc-socket=", 13) == 0) {
			ipc_socket_override = argv[i] + 13;
		} else if (strcmp(argv[i], "--no-ipc") == 0) {
			ipc_disabled = true;
		} else if (strcmp(argv[i], "--shm-name") == 0 && i + 1 < argc) {
			shm_override = argv[++i];
		} else if (strncmp(argv[i], "--shm-name=", 11) == 0) {
			shm_override = argv[i] + 11;
		} else if (strcmp(argv[i], "--no-hdr") == 0) {
			g_hdr_enabled = false;
		} else if (strcmp(argv[i], "--hdr-exposure") == 0 && i + 1 < argc) {
			g_hdr_exposure_ev = (float)atof(argv[++i]);
		} else if (strncmp(argv[i], "--hdr-exposure=", 15) == 0) {
			g_hdr_exposure_ev = (float)atof(argv[i] + 15);
		} else if (strcmp(argv[i], "--framegen") == 0 && i + 1 < argc) {
			int mode = EVERLIVE_FG_OFF;
			int mult = 2;

			if (!everlive_fg_parse_spec(argv[++i], &mode, &mult))
				fprintf(stderr, "[FRAMEGEN] Unknown mode '%s'; using off\n",
					argv[i]);
			else {
				g_fg_config.mode = mode;
				if (mode != EVERLIVE_FG_OFF)
					g_fg_config.multiplier = mult;
			}
		} else if (strncmp(argv[i], "--framegen=", 11) == 0) {
			int mode = EVERLIVE_FG_OFF;
			int mult = 2;

			if (!everlive_fg_parse_spec(argv[i] + 11, &mode, &mult))
				fprintf(stderr, "[FRAMEGEN] Unknown mode '%s'; using off\n",
					argv[i] + 11);
			else {
				g_fg_config.mode = mode;
				if (mode != EVERLIVE_FG_OFF)
					g_fg_config.multiplier = mult;
			}
		} else if (strcmp(argv[i], "--fg-mult") == 0 && i + 1 < argc) {
			g_fg_config.multiplier = everlive_fg_clamp_multiplier(atoi(argv[++i]));
		} else if (strncmp(argv[i], "--fg-mult=", 10) == 0) {
			g_fg_config.multiplier = everlive_fg_clamp_multiplier(atoi(argv[i] + 10));
		} else if (strcmp(argv[i], "--fg-backend") == 0 && i + 1 < argc) {
			const char *be = argv[++i];
			g_fg_config.native_backend = (strcasecmp(be, "native") == 0);
		} else if (strncmp(argv[i], "--fg-backend=", 13) == 0) {
			const char *be = argv[i] + 13;
			g_fg_config.native_backend = (strcasecmp(be, "native") == 0);
		} else if (strcmp(argv[i], "--fg-dedup") == 0) {
			if (g_fg_config.mode == EVERLIVE_FG_60_TO_120)
				g_fg_config.mode = EVERLIVE_FG_30_TO_60;
		} else if (strcmp(argv[i], "--fg-flow-scale") == 0 &&
			   i + 1 < argc) {
			float scale = 1.0f;

			if (parse_unit_float(argv[++i], &scale))
				g_fg_config.flow_scale =
					scale < 0.5f ? 0.5f : scale;
			else
				fprintf(stderr, "[FRAMEGEN] Invalid flow scale '%s'; using 100%%\n",
					argv[i]);
		} else if (strncmp(argv[i], "--fg-flow-scale=", 16) == 0) {
			float scale = 1.0f;

			if (parse_unit_float(argv[i] + 16, &scale))
				g_fg_config.flow_scale =
					scale < 0.5f ? 0.5f : scale;
			else
				fprintf(stderr, "[FRAMEGEN] Invalid flow scale '%s'; using 100%%\n",
					argv[i] + 16);
		} else if (strcmp(argv[i], "--fg-perf") == 0) {
			g_fg_config.perf_mode = true;
		} else if (strcmp(argv[i], "--no-fg-perf") == 0) {
			g_fg_config.perf_mode = false;
		} else if (strcmp(argv[i], "--fg-low-latency") == 0) {
			g_fg_config.low_latency = true;
		} else if (strcmp(argv[i], "--no-fg-low-latency") == 0) {
			g_fg_config.low_latency = false;
		} else if (strcmp(argv[i], "--audio-tap") == 0) {
			if (i + 1 < argc && argv[i + 1][0] != '-' &&
			    strncmp(argv[i + 1], "0000:", 5) != 0) {
				audio_tap_node = argv[++i];
				audio_tap_use_default = false;
			} else {
				audio_tap_node = EVERLIVE_AUDIO_TAP_DEFAULT;
				audio_tap_use_default = true;
			}
		} else if (strncmp(argv[i], "--audio-tap=", 12) == 0) {
			audio_tap_node = argv[i] + 12;
			audio_tap_use_default = false;
		} else if (strcmp(argv[i], "--audio-channels") == 0 &&
			   i + 1 < argc) {
			enum audio_channel_mode mode;

			if (audio_channel_mode_parse(argv[++i], &mode))
				audio_channel_mode_set(mode);
			else
				fprintf(stderr,
					"[AUDIO] Unknown channel mode '%s'; using auto\n",
					argv[i]);
		} else if (strncmp(argv[i], "--audio-channels=", 17) == 0) {
			enum audio_channel_mode mode;

			if (audio_channel_mode_parse(argv[i] + 17, &mode))
				audio_channel_mode_set(mode);
			else
				fprintf(stderr,
					"[AUDIO] Unknown channel mode '%s'; using auto\n",
					argv[i] + 17);
		} else if (strcmp(argv[i], "-f") == 0 ||
			   strcmp(argv[i], "--fullscreen") == 0) {
			g_fullscreen = true;
		} else if (strcmp(argv[i], "--vsync") == 0) {
			g_vsync = true;
		} else if (strcmp(argv[i], "--no-vsync") == 0) {
			g_vsync = false;
		} else if (strcmp(argv[i], "--osd") == 0) {
			g_osd_enabled = true;
		} else if (strcmp(argv[i], "--osd-pos") == 0 && i + 1 < argc) {
			osd_pos_spec = argv[++i];
		} else if (strncmp(argv[i], "--osd-pos=", 10) == 0) {
			osd_pos_spec = argv[i] + 10;
		} else if (strcmp(argv[i], "--no-osd") == 0 ||
			   strcmp(argv[i], "-s") == 0 ||
			   strcmp(argv[i], "--streamer-mode") == 0 ||
			   strcmp(argv[i], "--clean") == 0) {
			g_osd_enabled = false;
		} else if (strcmp(argv[i], "--aspect") == 0 && i + 1 < argc) {
			aspect_spec = argv[++i];
		} else if (strncmp(argv[i], "--aspect=", 9) == 0) {
			aspect_spec = argv[i] + 9;
		} else if (strcmp(argv[i], "--integer-scale") == 0) {
			g_scale_mode = SCALE_INTEGER;
		} else if ((strcmp(argv[i], "-v") == 0 ||
			    strcmp(argv[i], "--volume") == 0) && i + 1 < argc) {
			float vol = strtof(argv[++i], NULL);

			if (vol < 0.0f)
				vol = 0.0f;
			if (vol > AUDIO_GAIN_MAX)
				vol = AUDIO_GAIN_MAX;
			__atomic_store_n(&g_audio_gain_bits, float_to_bits(vol),
					 __ATOMIC_RELAXED);
		} else if (strncmp(argv[i], "--volume=", 9) == 0) {
			float vol = strtof(argv[i] + 9, NULL);

			if (vol < 0.0f)
				vol = 0.0f;
			if (vol > AUDIO_GAIN_MAX)
				vol = AUDIO_GAIN_MAX;
			__atomic_store_n(&g_audio_gain_bits, float_to_bits(vol),
					 __ATOMIC_RELAXED);
		} else if (strcmp(argv[i], "--scale") == 0 && i + 1 < argc) {
			const char *scale_spec = argv[++i];

			if (!parse_scale(scale_spec, &g_scale_mode))
				fprintf(stderr,
					"[SCALE] Unknown mode '%s'; using fit\n",
					scale_spec);
		} else if (strncmp(argv[i], "--scale=", 8) == 0) {
			const char *scale_spec = argv[i] + 8;

			if (!parse_scale(scale_spec, &g_scale_mode))
				fprintf(stderr,
					"[SCALE] Unknown mode '%s'; using fit\n",
					scale_spec);
		} else if (strcmp(argv[i], "--parent-winid") == 0 &&
			   i + 1 < argc) {
			g_parent_winid = strtoul(argv[++i], NULL, 0);
		} else if (strncmp(argv[i], "--parent-winid=", 15) == 0) {
			g_parent_winid = strtoul(argv[i] + 15, NULL, 0);
		} else if (strcmp(argv[i], "-V") == 0 ||
			   strcmp(argv[i], "--version") == 0) {
			everlive_print_version("gc573_user_streamer", "gc573",
					       EVERLIVE_VERSION);
			return 0;
		} else if (strcmp(argv[i], "-h") == 0 ||
			   strcmp(argv[i], "--help") == 0) {
			print_usage(argv[0]);
			return 0;
		} else if (argv[i][0] != '-') {
			pci_addr = argv[i];
		} else {
			fprintf(stderr, "[CLI] Unknown option '%s' ignored\n",
				argv[i]);
		}
	}

	if (g_headless && g_trace_mode) {
		fprintf(stderr, "[ERROR] --headless cannot be combined with GC573_TEARDOWN_TRACE\n");
		return 1;
	}
	if (g_headless)
		g_vsync = false;
	if (g_headless && framegen_path_wanted())
		pr_info("Frame generation stays idle until the gaming window is opened");

	/* --led wins; EVERLIVE_LED is the GUI-friendly fallback. */
	if (!led_spec || !*led_spec)
		led_spec = getenv("EVERLIVE_LED");
	if (led_spec && *led_spec &&
	    !parse_led_color(led_spec, &g_led_r, &g_led_g, &g_led_b)) {
		fprintf(stderr, "[LED] Unknown colour '%s'; using default cyan #00ccff\n",
			led_spec);
		g_led_r = 0x00;
		g_led_g = 0xcc;
		g_led_b = 0xff;
	}
	led_publish_rgb();
	gc573_hdr_init();
	if (!edid_spec || !*edid_spec)
		edid_spec = GC573_EDID_PROFILE_DEFAULT;

	if (aspect_spec && !parse_aspect(aspect_spec, &g_aspect)) {
		fprintf(stderr, "[OSD] Unknown aspect '%s'; using auto\n",
			aspect_spec);
		g_aspect = ASPECT_AUTO;
	}

	if (osd_pos_spec && !parse_osd_pos(osd_pos_spec, &g_osd_pos)) {
		fprintf(stderr, "[OSD] Unknown position '%s'; using top\n",
			osd_pos_spec);
		g_osd_pos = OSD_POS_TOP;
	}

	everlive_log_init();
	printf("==================================================================\n");
	printf("  EverLive — Userspace VFIO Streamer (v" EVERLIVE_VERSION ")\n");
	printf("==================================================================\n");
	printf("[LOG] Started %s; line prefixes are seconds since start.\n\n",
	       everlive_log_start_time());
	if (g_trace_mode)
		printf("[TRACE] Teardown trace enabled: press T while streaming to start the phase test.\n");

	memset(&video, 0, sizeof(video));
	memset(&audio, 0, sizeof(audio));
	memset(&standby, 0, sizeof(standby));
	pthread_mutex_init(&standby.frame.lock, NULL);
	g_standby = &standby;
	g_standby_sink = &v4l2_sink;
	memset(&current_sig, 0, sizeof(current_sig));
	memset(&watch, 0, sizeof(watch));

	/*
	 * Let VFIO pin as much as the process is permitted to.  Native 4K needs
	 * a 15.8 MiB frame, so the launcher also raises the limit before exec;
	 * if the hard limit is still too small, capture fails cleanly instead
	 * of configuring a mismatched scaled pipeline.
	 */
	raise_memlock_limit();

	/* 0. Yield VFIO if background hardware/LED daemon is holding the device */
	stop_led_daemon();
	usleep(150000);

	/*
	 * 0b. If another user's engine or LED keeper holds the card, ask it to
	 *     release it.  A keeper that was only just spawned may not be
	 *     listening yet, so a busy card is retried for a few seconds.
	 */
	if (gc573_vfio_resolve(pci_addr, card_id, sizeof(card_id),
			       &card_group) < 0)
		card_id[0] = '\0';
	if (card_id[0])
		(void)handoff_claim(argv, card_id, handoff_resume);

	/* 1. Initialize VFIO interface. */
	ret = gc573_vfio_init(&ctx, pci_addr);
	if (ret == -EBUSY && card_id[0]) {
		pr_info("Capture card is busy; waiting for its owner to answer");
		for (int tries = 0; tries < 20; tries++) {
			usleep(250000);
			ret = handoff_claim(argv, card_id, handoff_resume);
			if (ret != -ENOENT && ret != -EAGAIN)
				break;
		}
		ret = gc573_vfio_init(&ctx, pci_addr);
	}
	if (ret < 0) {
		fprintf(stderr, "[ERROR] Failed to initialize VFIO: %d\n", ret);
		fprintf(stderr, "Ensure device is bound to vfio-pci:\n");
		fprintf(stderr, "  sudo ./tools/opengc573-userd/vfio_pci_bind.sh --bind\n");
		return 1;
	}

	/* 1b. From here on another user may ask for the card. */
	if (card_id[0]) {
		char node[64];

		snprintf(node, sizeof(node), "/dev/vfio/%d", ctx.iommu_group);
		if (everlive_handoff_init(&handoff, card_id) < 0 ||
		    everlive_handoff_serve(&handoff, node,
					   EVERLIVE_HANDOFF_ROLE_ENGINE,
					   handoff_request_cb, NULL) < 0) {
			everlive_handoff_destroy(&handoff);
			pr_warn("Handoff listener unavailable; other users cannot take over the card");
		}
	}

	/* 2. Initialize FPGA bridge, rails, HDMI link, and assert HPD. */
	ret = gc573_user_hw_init(ctx.bar0);
	if (ret < 0) {
		fprintf(stderr, "[ERROR] FPGA/bridge init failed: %d\n", ret);
		everlive_handoff_destroy(&handoff);
		gc573_vfio_cleanup(&ctx);
		return 1;
	}

	/*
	 * 2b. Immediately apply selected LED mode and start worker thread so
	 *     the card never sits in unprogrammed red-blinking state during the
	 *     ~3 seconds of HDMI receiver init and EDID handshake.
	 */
	apply_led_initial(ctx.bar0);

	/*
	 * Always run the LED worker: the control socket can switch between static,
	 * wave and rainbow at runtime, and a static colour change must reach the
	 * controller without restarting the streamer.
	 */
	if (!start_led_worker(&ctx))
		pr_warn("LED worker thread failed to start");

	/*
	 * 3. Bring up the IT6664 splitter first.  The source only sees the
	 *    splitter's upstream EDID/HPD, so this must happen before the
	 *    IT6805 can lock to TX1.
	 */
	ret = gc573_user_it6664_init(ctx.bar0);
	if (ret < 0) {
		fprintf(stderr, "[ERROR] IT6664 init failed: %d\n", ret);
		stop_led_worker();
		everlive_handoff_destroy(&handoff);
		gc573_vfio_cleanup(&ctx);
		return 1;
	}

	/*
	 * 3b. Select the EDID profile before the IT6805 init step programs the
	 *     DDC RAM and releases its HPD.  An unusable profile falls back to
	 *     the verified default instead of aborting the stream.
	 */
	if (gc573_user_edid_select(edid_spec, NULL) < 0) {
		fprintf(stderr, "[EDID] Unknown or unusable profile '%s'; using default\n",
			edid_spec);
		gc573_user_edid_select(GC573_EDID_PROFILE_DEFAULT, NULL);
	}
	printf("[EDID] Profile: %s\n", gc573_user_edid_active_name());
	/*
	 * Every built-in profile advertises AC-3 and DTS next to multi-channel
	 * L-PCM, so compressed bursts may arrive with any profile.  Detection is
	 * content-driven: preambles go through the decoder, clean blocks play as
	 * LPCM.  A custom EDID is scanned for compressed SADs.
	 */
	g_bitstream_enabled = gc573_user_edid_advertises_bitstream();
	if (g_bitstream_enabled)
		printf("[AUDIO] EDID advertises AC-3/DTS; bitstream auto-detection enabled.\n");

	/* 4. Initialize the IT6805 HDMI 2.0 receiver. */
	ret = gc573_user_it6805_init(ctx.bar0);
	if (ret < 0) {
		fprintf(stderr, "[ERROR] IT6805 init failed: %d\n", ret);
		stop_led_worker();
		everlive_handoff_destroy(&handoff);
		gc573_vfio_cleanup(&ctx);
		return 1;
	}

	/*
	 * 4b. Program the selected profile explicitly before the source-facing
	 *     HDMI handshake is released.  No-op when the init step above already
	 *     latched the same table.
	 */
	ret = gc573_user_program_edid_by_name(ctx.bar0,
					      gc573_user_edid_active_name(), NULL);
	if (ret < 0) {
		fprintf(stderr, "[ERROR] EDID programming failed: %d\n", ret);
		stop_led_worker();
		everlive_handoff_destroy(&handoff);
		gc573_vfio_cleanup(&ctx);
		return 1;
	}

	/* 5. Power TX1, publish the upstream EDID and release source HPD. */
	ret = gc573_user_it6664_enable_source(ctx.bar0);
	if (ret < 0) {
		fprintf(stderr, "[ERROR] IT6664 source enable failed: %d\n", ret);
		stop_led_worker();
		everlive_handoff_destroy(&handoff);
		gc573_vfio_cleanup(&ctx);
		return 1;
	}

	/* 6. Setup MSI Interrupt via EventFD (video DMA completion). */
	ret = gc573_vfio_setup_msi(&ctx);
	if (ret < 0)
		pr_warn("Interrupt setup failed; falling back to IRQ polling");

	/*
	 * Set the application identity before SDL initializes its video and
	 * audio backends; PipeWire/PulseAudio also read their properties when
	 * the first stream is created.
	 */
	apply_app_identity();

	if (!g_parent_winid) {
		const char *pwid_env = getenv("EVERLIVE_PARENT_WINID");

		if (pwid_env && *pwid_env)
			g_parent_winid = strtoul(pwid_env, NULL, 0);
	}
	if (g_parent_winid) {
		SDL_SetHint(SDL_HINT_VIDEODRIVER, "x11");
		(void)setenv("SDL_VIDEODRIVER", "x11", 1);
	}

	/* 8. Initialize SDL2 (video only when a window is requested). */
	if (SDL_Init(g_headless ? SDL_INIT_TIMER :
		     (SDL_INIT_VIDEO | SDL_INIT_TIMER)) < 0) {
		fprintf(stderr, "[ERROR] SDL_Init failed: %s\n", SDL_GetError());
		everlive_handoff_destroy(&handoff);
		gc573_vfio_cleanup(&ctx);
		return 1;
	}

	/*
	 * Audio is optional.  A missing or broken audio backend must never
	 * prevent the verified video path from running.
	 */
	if (SDL_InitSubSystem(SDL_INIT_AUDIO) == 0) {
		audio.sdl_ready = true;
	} else {
		printf("[AUDIO] SDL audio unavailable (%s); continuing video-only\n",
		       SDL_GetError());
	}

	/*
	 * Build the capture ring once for the whole session.  It is pure CPU and
	 * inactive in mode OFF; keeping it alive means a live hotkey switch can
	 * start feeding frames immediately without touching the DMA path.
	 */
	g_framegen = everlive_framegen_create(&g_fg_config);
	if (!g_framegen) {
		pr_warn("Frame generation ring allocation failed; continuing without it");
	} else {
		struct everlive_fg_probe probe;

		everlive_framegen_set_frame_filter(g_framegen, framegen_frame_filter,
						NULL);
		/* Publish readiness immediately, even before the window opens. */
		everlive_fg_probe_system(&probe);
		everlive_framegen_set_probe(g_framegen, &probe);
	}

	if (!g_headless) {
		if (presentation_open(&window, &renderer, &texture, 0, 0) < 0) {
			fprintf(stderr, "[ERROR] Presentation setup failed\n");
			SDL_Quit();
			everlive_handoff_destroy(&handoff);
			gc573_vfio_cleanup(&ctx);
			return 1;
		}
	}

	texture = NULL;

	/*
	 * Open the optional v4l2loopback sink.  Frames are written from the
	 * preview ring, so the sink works with or without an SDL window.
	 */
	if (v4l2_device) {
		if (v4l2_sink_open_guarded(&v4l2_sink, v4l2_device) < 0) {
			fprintf(stderr, "[ERROR] V4L2 loopback sink unavailable (%s).\n",
				v4l2_device);
			fprintf(stderr, "        Create it with: sudo modprobe v4l2loopback video_nr=10 card_label=\"EverLive Capture\" exclusive_caps=0\n");
			if (renderer) {
				SDL_DestroyRenderer(renderer);
				renderer = NULL;
			}
			if (window) {
				SDL_DestroyWindow(window);
				window = NULL;
			}
			SDL_Quit();
			everlive_handoff_destroy(&handoff);
			gc573_vfio_cleanup(&ctx);
			return 1;
		}
	}

	/* Map the two HDMI audio ping-pong buffers (96 KB total). */
	if (audio.sdl_ready) {
		audio.playback.scratch = malloc(AUDIO_SCRATCH_BYTES);
		if (audio.playback.scratch) {
			audio.playback.scratch_size = AUDIO_SCRATCH_BYTES;
		} else {
			pr_warn("Audio scratch allocation failed; continuing video-only");
			audio.sdl_ready = false;
		}
	}
	if (audio.sdl_ready) {
		audio.bitstream_buf = malloc(AUDIO_BITSTREAM_BYTES);
		if (audio.bitstream_buf)
			audio.bitstream_buf_size = AUDIO_BITSTREAM_BYTES;
		else
			pr_warn("Bitstream scratch allocation failed; compressed audio stays muted");
	}
	if (gc573_user_audio_init(&audio.dma, &ctx, ctx.bar0) == 0) {
		audio.dma_ready = true;
		if (audio_worker_start(&audio) < 0)
			pr_warn("Audio worker thread failed; using render-loop DMA polling");
		else
			pr_info("Audio worker: draining DMA every %u ms",
				AUDIO_DMA_POLL_MS);
		pr_info("Audio: playback layout %s (--audio-channels)",
			audio_channel_mode_name(audio_channel_mode_get()));
	} else {
		pr_warn("Audio DMA mapping failed; continuing video-only");
	}

	if (g_headless) {
		printf("[*] Userspace streamer active (headless). Send SIGINT/SIGTERM to exit.\n");
	} else {
		printf("[*] Userspace streamer active. Press 'q' or ESC to exit, F1 for the hotkey list,\n");
		printf("    'f' fullscreen, 'a' aspect, '1'/'l' scaling, 'p' OSD top/bottom, Tab/'o' OSD,\n");
		printf("    '↑'/'↓'/'+'/'-' volume, 'm' mute, 'g' frame generation.\n");
		printf("[OSD] Start: fullscreen=%s vsync=%s aspect=%s scale=%s overlay=%s pos=%s framegen=%s flow=%d%% perf=%s\n",
		       g_fullscreen ? "on" : "off",
		       g_vsync ? "on" : "off", aspect_name(g_aspect),
		       scale_name(g_scale_mode),
		       g_osd_enabled ? "on" : "off", osd_pos_name(g_osd_pos),
		       framegen_mode_name(g_fg_config.mode),
		       (int)(g_fg_config.flow_scale * 100.0f + 0.5f),
		       g_fg_config.perf_mode ? "on" : "off");
		quicknav_sync_cursor();
	}
	if (v4l2_sink.fd >= 0)
		printf("[V4L2] Loopback output active on %s\n", v4l2_sink.path);
	render_standby(window, renderer,
		       "EverLive — Waiting for HDMI signal...");

	/*
	 * Open the control socket last: every earlier failure path returns
	 * before this point, so the socket never outlives a half-initialized
	 * engine.  A failure here is non-fatal — the stream simply cannot be
	 * remote controlled.
	 */
	if (!ipc_disabled) {
		char isolated_sock[EVERLIVE_IPC_PATH_MAX];
		const char *ipc_target = ipc_socket_override;
		const char *iso = getenv("EVERLIVE_CARD_ISOLATE");

		if (!ipc_target && !getenv("EVERLIVE_SOCKET") &&
		    !getenv("EVERLIVE_CONTROL_SOCKET") &&
		    iso && strcmp(iso, "1") == 0 &&
		    everlive_ipc_resolve_card_socket_path("gc573", ctx.pci_addr,
							  isolated_sock,
							  sizeof(isolated_sock)) == 0)
			ipc_target = isolated_sock;

		int ipc_ret = gc573_ipc_start(EVERLIVE_VERSION, ipc_target);

		if (ipc_ret < 0) {
			if (everlive_ipc_is_security_error(ipc_ret)) {
				char msg[512];

				everlive_ipc_describe_error(ipc_ret, NULL, msg,
							    sizeof(msg));
				pr_warn("%s", msg);
				everlive_handoff_destroy(&handoff);
				return 1;
			}
			pr_warn("IPC control socket unavailable (%s); continuing without remote control",
				strerror(-ipc_ret));
		}
	}

	if (audio_tap_node) {
		char isolated_tap[96];
		const char *tap_target = audio_tap_node;
		const char *iso = getenv("EVERLIVE_CARD_ISOLATE");

		if (audio_tap_use_default && iso && strcmp(iso, "1") == 0 &&
		    everlive_card_audio_tap_name("gc573", ctx.pci_addr,
						 isolated_tap,
						 sizeof(isolated_tap)) == 0)
			tap_target = isolated_tap;

		int tap_ret = everlive_audio_tap_start(tap_target);

		if (tap_ret < 0)
			pr_warn("Audio tap unavailable (%s); continuing without it",
				strerror(-tap_ret));
	}

	if (gc573_camera_start(ctx.pci_addr, shm_override) == 0)
		pr_info("Virtual camera frame store: /dev/shm%s",
			gc573_camera_shm_name());
	else
		pr_warn("Virtual camera frame store unavailable; continuing without it");

	last_stats = now_ms();
	last_stats_us = now_us();
	last_status_poll = 0;
	last_service = 0;
	g_loop_start_ms = now_ms();

	struct resume_ctx resume_ctl = {
		.vfio = &ctx,
		.video = &video,
		.audio = &audio,
		.pci_addr = pci_addr,
		.edid_spec = edid_spec,
		.video_ready = &video_ready,
	};
	struct timespec resume_mono_prev;
	struct timespec resume_boot_prev;
	uint64_t last_resume_check_ms;
	bool resume_pending = false;
	bool resume_quiesced = false;
	uint64_t resume_retry_at_ms = 0;
	unsigned int resume_attempts = 0;

	clock_gettime(CLOCK_MONOTONIC, &resume_mono_prev);
	clock_gettime(CLOCK_BOOTTIME, &resume_boot_prev);
	last_resume_check_ms = now_ms();

	while (g_running) {
		SDL_Event event;
		uint64_t now;

		if (window && g_parent_winid && !g_headless) {
			embed_window_sync_size(window);
			embed_poll_pointer(window);
		}

		while (SDL_PollEvent(&event)) {
			if (g_parent_winid != 0 &&
			    (event.type == SDL_MOUSEBUTTONDOWN ||
			     event.type == SDL_MOUSEBUTTONUP ||
			     event.type == SDL_MOUSEMOTION))
				continue;
			if (osd_handle_mouse(window, &event))
				continue;
			if (event.type == SDL_WINDOWEVENT) {
				if (event.window.event == SDL_WINDOWEVENT_LEAVE)
					osd_set_hover(EVERLIVE_OSD_ACTION_NONE);
				if (event.window.event == SDL_WINDOWEVENT_FOCUS_GAINED && g_parent_winid != 0) {
#if defined(SDL_VIDEO_DRIVER_X11)
					embed_revert_focus(window);
#endif
				}
			} else if (event.type == SDL_MOUSEBUTTONDOWN && g_parent_winid != 0) {
#if defined(SDL_VIDEO_DRIVER_X11)
				embed_revert_focus(window);
				if (event.button.clicks == 2 && event.button.button == SDL_BUTTON_LEFT) {
					printf("[HUB] TOGGLE_FULLSCREEN\n");
					fflush(stdout);
					embed_forward_key(window, NULL, XK_f);
				}
#endif
			} else if (event.type == SDL_QUIT) {
				if (g_trace_mode && streaming)
					g_trace_requested = true;
				g_running = 0;
			} else if (event.type == SDL_KEYDOWN && !g_headless) {
				if (g_popup_open &&
				    event.key.keysym.sym == SDLK_ESCAPE) {
					osd_close_popup();
					continue;
				}
				if (event.key.keysym.sym == SDLK_ESCAPE) {
					/* First Esc only dismisses the help card. */
					if (g_help_overlay) {
						g_help_overlay = false;
						printf("[OSD] Help overlay: off\n");
						fflush(stdout);
					} else if (g_parent_winid != 0) {
						/* Embedded in Qt host: Esc exits Cinema Fullscreen instead of killing stream. */
						printf("[HUB] EXIT_FULLSCREEN\n");
						fflush(stdout);
#if defined(SDL_VIDEO_DRIVER_X11)
						embed_forward_key(window, &event, XK_Escape);
#endif
					} else {
						if (g_trace_mode && streaming)
							g_trace_requested = true;
						g_running = 0;
					}
				} else if (event.key.keysym.sym == SDLK_q) {
					if (g_parent_winid != 0) {
						/* Embedded in Qt host: 'q' exits Cinema Fullscreen instead of killing background engine. */
						printf("[HUB] EXIT_FULLSCREEN\n");
						fflush(stdout);
#if defined(SDL_VIDEO_DRIVER_X11)
						embed_forward_key(window, &event, XK_Escape);
#endif
					} else {
						if (g_trace_mode && streaming)
							g_trace_requested = true;
						g_running = 0;
					}
				} else if (event.key.keysym.sym == SDLK_t &&
					   g_trace_mode && streaming) {
					g_trace_requested = true;
					g_running = 0;
				} else if (event.key.keysym.sym == SDLK_f ||
					   event.key.keysym.sym == SDLK_F11) {
					if (g_parent_winid != 0) {
						/* Embedded in Qt host: let Qt toggle Cinema Fullscreen. */
						printf("[HUB] TOGGLE_FULLSCREEN\n");
						fflush(stdout);
#if defined(SDL_VIDEO_DRIVER_X11)
						embed_forward_key(window, &event, XK_f);
#endif
					} else {
						uint32_t flags = SDL_GetWindowFlags(window);
						bool enable =
							!(flags & SDL_WINDOW_FULLSCREEN_DESKTOP);

						SDL_SetWindowFullscreen(window, enable ?
							SDL_WINDOW_FULLSCREEN_DESKTOP : 0);
						printf("[OSD] Fullscreen: %s\n",
						       enable ? "on" : "off");
						fflush(stdout);
					}
				} else if (g_parent_winid != 0) {
#if defined(SDL_VIDEO_DRIVER_X11)
					/* Forward any other hotkeys (M, Tab, G, Ctrl+R, etc.) to Qt parent window */
					embed_forward_key(window, &event, NoSymbol);
#endif
				} else if (event.key.keysym.sym == SDLK_a) {
					char title[128];

					g_aspect = (enum stream_aspect)
						((g_aspect + 1) % ASPECT_COUNT);
					printf("[OSD] Aspect: %s\n", aspect_name(g_aspect));
					fflush(stdout);
					snprintf(title, sizeof(title),
						 "EverLive — Aspect: %s",
						 aspect_name(g_aspect));
					SDL_SetWindowTitle(window, title);
				} else if (event.key.keysym.sym == SDLK_p) {
					g_osd_pos = (enum osd_position)
						((g_osd_pos + 1) % OSD_POS_COUNT);
					osd_position_changed();
					printf("[OSD] Position: %s\n",
					       osd_pos_name(g_osd_pos));
					fflush(stdout);
				} else if (event.key.keysym.sym == SDLK_h) {
					g_hdr_enabled = !g_hdr_enabled;
					hdr_apply(&current_sig, have_signal);
					printf("[HDR] Tonemapping: %s\n",
					       g_hdr_enabled ? "auto" : "bypass");
					fflush(stdout);
				} else if (event.key.keysym.sym == SDLK_g) {
					framegen_cycle_mode();
				} else if (event.key.keysym.sym == SDLK_l ||
					   event.key.keysym.sym == SDLK_1) {
					char title[128];

					g_scale_mode = (enum stream_scale)
						((g_scale_mode + 1) % SCALE_COUNT);
					printf("[SCALE] Scaling: %s\n",
					       scale_name(g_scale_mode));
					fflush(stdout);
					snprintf(title, sizeof(title),
						 "EverLive — Scaling: %s",
						 scale_name(g_scale_mode));
					SDL_SetWindowTitle(window, title);
				} else if (event.key.keysym.sym == SDLK_TAB ||
					   event.key.keysym.sym == SDLK_i) {
					g_osd_enabled = !g_osd_enabled;
					g_stats_hover_action =
						EVERLIVE_OSD_ACTION_NONE;
					g_stats_dirty = true;
					osd_card_invalidate();
					printf("[OSD] Performance HUD: %s\n",
					       g_osd_enabled ? "on" : "off");
					fflush(stdout);
					toast_trigger(g_osd_enabled ?
						      "Performance HUD: On" : "Performance HUD: Off");
				} else if (event.key.keysym.sym == SDLK_z &&
					   (event.key.keysym.mod & KMOD_ALT)) {
					if (quicknav_is_active()) {
						quicknav_hide();
						toast_trigger("Quick Nav: Off");
					} else {
						quicknav_force();
						toast_trigger("Quick Nav: On");
					}
				} else if (event.key.keysym.sym == SDLK_s ||
					   event.key.keysym.sym == SDLK_F10) {
					g_osd_enabled = !g_osd_enabled;
					SDL_ShowCursor(g_osd_enabled ?
						       SDL_ENABLE : SDL_DISABLE);
					printf("[OSD] Streamer mode: %s (cursor %s)\n",
					       g_osd_enabled ? "off" : "on",
					       g_osd_enabled ? "visible" : "hidden");
					fflush(stdout);
				} else if (event.key.keysym.sym == SDLK_F1 ||
					   event.key.keysym.sym == SDLK_QUESTION) {
					g_help_overlay = !g_help_overlay;
					printf("[OSD] Help overlay: %s\n",
					       g_help_overlay ? "on" : "off");
					fflush(stdout);
				} else if (event.key.keysym.sym == SDLK_v &&
					   !event.key.repeat) {
					everlive_fg_update_native_ext(-1, -1.0f, -1, 1, -1);
					toast_trigger("A/B Bypass: Original");
				} else if (event.key.keysym.sym == SDLK_b &&
					   !event.key.repeat) {
					static int s_fg_freeze;

					s_fg_freeze = !s_fg_freeze;
					everlive_fg_update_native_ext(-1, -1.0f, -1, -1, s_fg_freeze);
					toast_trigger(s_fg_freeze ? "Frame Frozen" : "Frame Live");
				} else if (event.key.keysym.sym == SDLK_m) {
					audio_hotkey_toggle_mute(window);
				} else if (event.key.keysym.sym == SDLK_UP ||
					   event.key.keysym.sym == SDLK_PLUS ||
					   event.key.keysym.sym == SDLK_KP_PLUS) {
					audio_hotkey_set_gain(0.05f, window);
				} else if (event.key.keysym.sym == SDLK_DOWN ||
					   event.key.keysym.sym == SDLK_MINUS ||
					   event.key.keysym.sym == SDLK_KP_MINUS) {
					audio_hotkey_set_gain(-0.05f, window);
				}
			} else if (event.type == SDL_KEYUP) {
				if (event.key.keysym.sym == SDLK_v)
					everlive_fg_update_native_ext(-1, -1.0f, -1, 0, -1);
				if (g_parent_winid != 0) {
#if defined(SDL_VIDEO_DRIVER_X11)
					embed_forward_key(window, &event, NoSymbol);
#endif
				}
			}
		}
		quicknav_tick();
		quicknav_sync_cursor();
		if (!g_running)
			break;

		now = now_ms();

		if (!resume_pending &&
		    now - last_resume_check_ms >= 250) {
			struct timespec mono_now;
			struct timespec boot_now;
			uint64_t mono_delta;
			uint64_t boot_delta;

			clock_gettime(CLOCK_MONOTONIC, &mono_now);
			clock_gettime(CLOCK_BOOTTIME, &boot_now);
			mono_delta = timespec_delta_ns(&resume_mono_prev,
						       &mono_now);
			boot_delta = timespec_delta_ns(&resume_boot_prev,
						       &boot_now);
			resume_mono_prev = mono_now;
			resume_boot_prev = boot_now;
			last_resume_check_ms = now;

			/*
			 * CLOCK_MONOTONIC stops during suspend while CLOCK_BOOTTIME
			 * keeps counting.  A boot delta more than ~2 s larger than
			 * the monotonic delta means the system slept.
			 */
			if (boot_delta > mono_delta + 2000000000ULL) {
				pr_info("System resume detected (slept ~%llu ms); reinitialising capture",
					(unsigned long long)((boot_delta - mono_delta) /
							     1000000ULL));
				resume_pending = true;
				resume_quiesced = false;
				resume_retry_at_ms = 0;
				resume_attempts = 0;
			}
		}

		if (resume_pending) {
			if (!resume_quiesced) {
				pr_info("Quiescing capture for resume recovery");
				resume_quiesce(&resume_ctl);
				streaming = false;
				have_signal = false;
				video_ready = false;
				signal_lost_hits = 0;
				rate_probe_after_scdt = false;
				memset(&current_sig, 0, sizeof(current_sig));
				memset(&watch, 0, sizeof(watch));
				output_width = 0;
				output_height = 0;
				if (texture) {
					SDL_DestroyTexture(texture);
					texture = NULL;
				}
				gc573_camera_reset();
				render_standby(window, renderer,
					       "EverLive — Recovering after system resume...");
				resume_quiesced = true;
				resume_retry_at_ms = now;
			}

			if (now >= resume_retry_at_ms) {
				int resume_ret;

				resume_attempts++;
				pr_info("Resume hardware reinit attempt %u",
					resume_attempts);
				resume_ret = resume_reinit(&resume_ctl);
				if (resume_ret == 0) {
					pr_info("Resume hardware reinitialised");
					resume_pending = false;
					resume_quiesced = false;
					resume_retry_at_ms = 0;
					resume_attempts = 0;
					streaming = false;
					have_signal = false;
					video_ready = false;
					clock_gettime(CLOCK_MONOTONIC,
						      &resume_mono_prev);
					clock_gettime(CLOCK_BOOTTIME,
						      &resume_boot_prev);
					last_resume_check_ms = now_ms();
					last_stats = now_ms();
					last_stats_us = now_us();
					last_status_poll = 0;
					last_service = 0;
				} else {
					pr_warn("Resume hardware reinit failed (%d); retrying in 5 s",
						resume_ret);
					resume_retry_at_ms = now_ms() + 5000U;
				}
			}

			if (resume_pending) {
				standby_tick(window, renderer);
				SDL_Delay(5);
				continue;
			}
		}

		/*
		 * Apply remote mutations on the render thread.  SDL, the OSD state and
		 * the DMA ring therefore keep a single writer; the control thread only
		 * ever appends to the lock-free command ring.
		 */
		while (gc573_ipc_poll_cmd(&ipc_cmd))
			apply_ipc_command(&ipc_cmd, ctx.bar0, window, &v4l2_sink,
					  output_width, output_height,
					  &current_sig, have_signal);

		/* mode.set is applied here: window/renderer/texture belong to this
		 * thread, and the DMA ring must not be disturbed. */
		{
			int request = __atomic_exchange_n(&g_mode_request, 0,
							  __ATOMIC_ACQ_REL);

			if (request) {
				switch_output_mode(
					request == GC573_IPC_MODE_GAMING,
					&window, &renderer, &texture, &standby);
				publish_ipc_stats(have_signal, streaming,
						  &current_sig,
						  input_width, input_height,
						  output_width, output_height,
						  displayed_fps, last_frames,
						  &video, &audio, &v4l2_sink);
			}
		}

		framegen_maybe_rebuild_presentation(&window, &renderer, &texture,
						   &standby, output_width, output_height);

		now = now_ms();

		/*
		 * Cheap signal probe: reads status, the latched timing registers and
		 * the AVI InfoFrame.  The pixel-clock sample is only taken when a
		 * candidate change is already pending or SCDT just re-locked.  A
		 * periodic rate probe would block the render loop for ~24 ms and was
		 * visible as a single hitch every 10 seconds on 59.72/59.93 Hz inputs.
		 */
		if (now - last_status_poll >=
		    (streaming ? STATUS_POLL_STREAM_MS : STATUS_POLL_WAIT_MS)) {
			last_status_poll = now;

			/* Keep the splitter RX-lock and AVMute release serviced. */
			if (!streaming || now - last_service >= STATUS_SERVICE_MS) {
				last_service = now;
				gc573_user_it6664_poll(ctx.bar0, NULL);
				if (streaming)
					gc573_user_it6805_unmute(ctx.bar0);
			}

			if (streaming) {
				struct gc573_user_video_signal probe = { 0 };
				enum gc573_user_signal_probe kind =
					GC573_USER_SIGNAL_PROBE_TIMING;

				if (watch.active || rate_probe_after_scdt) {
					kind = GC573_USER_SIGNAL_PROBE_RATE;
				}

				/*
				 * The rate probe blocks for ~24 ms and only runs for a pending
				 * change or a fresh SCDT lock.  Pull any completed audio period
				 * into the SDL queue first so playback has the full cushion
				 * while the measurement runs.
				 */
				if (kind == GC573_USER_SIGNAL_PROBE_RATE) {
					if (!audio.worker_started) {
						audio_drain_dma(&audio);
						audio.last_dma_poll = now;
					}
				}

				ret = gc573_user_it6805_poll_signal_ex(ctx.bar0,
								 &probe, kind);
				if (kind == GC573_USER_SIGNAL_PROBE_RATE)
					rate_probe_after_scdt = false;
				if (ret < 0) {
					pr_warn("IT6805 signal probe failed: %d", ret);
				} else if (!probe.scdt_locked) {
					/*
					 * Sources briefly drop SCDT while changing modes.
					 * Keep the current DMA running for one more probe so a
					 * hot switch does not turn into a full stop/restart.
					 */
					signal_lost_hits++;
					rate_probe_after_scdt = true;
					if (signal_lost_hits >= SIGNAL_CHANGE_HITS) {
						printf("[VIDEO] HDMI signal lost; stopping capture.\n");
						gc573_rx_ced_reset();
						audio_stop_capture(&audio);
						ret = gc573_user_it6805_audio_disable(ctx.bar0);
						if (ret < 0)
							pr_warn("IT6805 audio disable failed: %d",
								ret);
						preview_stop();
						gc573_user_video_stop_timeout(&video,
									      VIDEO_STOP_HOT_MS);
						streaming = false;
						have_signal = false;
						signal_lost_hits = 0;
						memset(&current_sig, 0,
						       sizeof(current_sig));
						memset(&watch, 0, sizeof(watch));
						output_width = 0;
						output_height = 0;
						if (texture) {
							SDL_DestroyTexture(texture);
							texture = NULL;
						}
						render_standby(window, renderer,
							       "EverLive — Signal lost, waiting...");
					}
				} else if (!probe.width || !probe.height) {
					/* Timing register snapshot not ready; retry next poll. */
				} else {
					signal_lost_hits = 0;
					if (!probe.avi_valid)
						probe.colorspace = current_sig.colorspace;

					if (watch_update(&watch, &current_sig, &probe)) {
						uint64_t reconfigure_start = now_ms();
						struct gc573_user_video_signal fresh = { 0 };

						memset(&watch, 0, sizeof(watch));

						/*
						 * Silence audio before the full 175 ms measurement.
						 * The preview thread keeps draining video DMA.
						 */
						audio_stop_capture(&audio);
						tune_link_eq(ctx.bar0);
						ret = gc573_user_it6805_poll_signal(ctx.bar0,
									    &fresh);
						if (ret < 0 || !signal_usable(&fresh)) {
							printf("[VIDEO] Signal vanished during re-measurement; waiting.\n");
							preview_stop();
							gc573_user_video_stop_timeout(&video,
										      VIDEO_STOP_HOT_MS);
							streaming = false;
							have_signal = false;
							memset(&current_sig, 0,
							       sizeof(current_sig));
							output_width = 0;
							output_height = 0;
							if (texture) {
								SDL_DestroyTexture(texture);
								texture = NULL;
							}
							render_standby(window, renderer,
								       "EverLive — Signal lost, waiting...");
						} else if (have_signal &&
							   signal_parameters_equal(&fresh,
									   &current_sig,
									   true)) {
							pr_info("Signal probe was transient; continuing current mode");
							stream_reset_audio(&audio);
						} else {
							unsigned int new_out_w = 0;
							unsigned int new_out_h = 0;
							unsigned int new_buffers = 0;

							printf("[VIDEO] Signal change: %ux%u%s @ %u.%02u Hz, %s -> %ux%u%s @ %u.%02u Hz, %s\n",
							       current_sig.width,
							       current_sig.height,
							       current_sig.interlaced ? "i" : "p",
							       current_sig.frame_rate_x100 / 100,
							       current_sig.frame_rate_x100 % 100,
							       colorspace_name(current_sig.colorspace),
							       fresh.width, fresh.height,
							       fresh.interlaced ? "i" : "p",
							       fresh.frame_rate_x100 / 100,
							       fresh.frame_rate_x100 % 100,
							       colorspace_name(fresh.colorspace));

							preview_stop();
							gc573_user_video_stop_timeout(&video,
										      VIDEO_STOP_HOT_MS);
							ret = compute_output_and_buffers(&fresh,
										 &new_out_w,
										 &new_out_h,
										 &new_buffers);

							if (ret == 0)
								ret = configure_and_start(&ctx, &video,
											  &video_ready,
											  &fresh,
											  new_out_w,
											  new_out_h,
											  new_buffers);
							if (ret == 0 && !g_headless)
								ret = ensure_texture(renderer,
										     &texture,
										     new_out_w,
										     new_out_h);
							if (ret == 0 && v4l2_sink.path[0])
								(void)v4l2_sink_configure_guarded(&v4l2_sink,
											  new_out_w,
											  new_out_h,
											  &fresh);
							if (ret == 0)
								ret = preview_start(
									&video,
									(size_t)new_out_w *
									new_out_h * 2U,
									video.num_channels);

							if (ret < 0) {
								if (ret != -ENOMEM)
									pr_err("Hot switch failed: %d", ret);
								gc573_user_video_stop_timeout(
									&video,
									VIDEO_STOP_HOT_MS);
								streaming = false;
								have_signal = false;
								memset(&current_sig, 0,
								       sizeof(current_sig));
								output_width = 0;
								output_height = 0;
								if (texture) {
									SDL_DestroyTexture(texture);
									texture = NULL;
								}
								render_standby(window, renderer,
									       ret == -ENOMEM ?
									       "EverLive — Native mode exceeds RLIMIT_MEMLOCK" :
									       "EverLive — Hot switch failed, waiting...");
							} else {
								streaming = true;
								have_signal = true;
								g_ever_streamed = true;
								rate_probe_after_scdt = false;
								current_sig = fresh;
								output_width = new_out_w;
								output_height = new_out_h;
								video_aspect = display_aspect_for_signal(
									&fresh);
								input_width = fresh.width;
								input_height = fresh.height;
								input_rate_x100 =
									fresh.frame_rate_x100;
								framegen_set_source_hz(input_rate_x100);
								framegen_sync_pacer();
								last_frames = __atomic_load_n(&video.frames,
											      __ATOMIC_RELAXED);
								last_stats = now_ms();
								last_stats_us = now_us();
								stream_reset_audio(&audio);
								printf("[VIDEO] Hot switch completed in %llu ms\n",
								       (unsigned long long)(now_ms() -
										reconfigure_start));
							}
						}
					}
				}
			} else {
				struct gc573_user_video_signal light = { 0 };

				ret = gc573_user_it6805_poll_status(ctx.bar0, &light);
				if (ret < 0) {
					pr_warn("IT6805 status poll failed: %d", ret);
				} else if (light.scdt_locked) {
					struct gc573_user_video_signal sig = { 0 };

					printf("[VIDEO] SCDT locked; measuring input timing...\n");
					tune_link_eq(ctx.bar0);
					ret = gc573_user_it6805_poll_signal(ctx.bar0,
									    &sig);
					if (ret == 0 && signal_usable(&sig)) {
						unsigned int new_out_w = 0;
						unsigned int new_out_h = 0;
						unsigned int new_buffers = 0;

						ret = compute_output_and_buffers(&sig,
									 &new_out_w,
									 &new_out_h,
									 &new_buffers);
						if (ret == 0)
							ret = configure_and_start(&ctx, &video,
										  &video_ready,
										  &sig,
										  new_out_w,
										  new_out_h,
										  new_buffers);
						if (ret == 0 && !g_headless)
							ret = ensure_texture(renderer,
									     &texture,
									     new_out_w,
									     new_out_h);
						if (ret == 0 && v4l2_sink.path[0])
							(void)v4l2_sink_configure_guarded(&v4l2_sink,
										  new_out_w,
										  new_out_h,
										  &sig);
						if (ret == 0)
							ret = preview_start(
								&video,
								(size_t)new_out_w *
								new_out_h * 2U,
								video.num_channels);

						if (ret < 0) {
							if (ret != -ENOMEM)
								pr_err("Capture start failed: %d", ret);
							gc573_user_video_stop_timeout(
								&video,
								VIDEO_STOP_HOT_MS);
							render_standby(window, renderer,
								       ret == -ENOMEM ?
								       "EverLive — Native mode exceeds RLIMIT_MEMLOCK" :
								       "EverLive — Waiting for HDMI signal...");
						} else {
							streaming = true;
							have_signal = true;
							g_ever_streamed = true;
							signal_lost_hits = 0;
							rate_probe_after_scdt = false;
							current_sig = sig;
							output_width = new_out_w;
							output_height = new_out_h;
							video_aspect =
								display_aspect_for_signal(&sig);
							input_width = sig.width;
							input_height = sig.height;
							input_rate_x100 =
								sig.frame_rate_x100;
							framegen_set_source_hz(input_rate_x100);
							framegen_sync_pacer();
							last_frames = __atomic_load_n(&video.frames,
									      __ATOMIC_RELAXED);
							last_stats = now_ms();
							last_stats_us = now_us();
							stream_reset_audio(&audio);
						}
					} else if (ret == 0) {
						pr_warn("SCDT set but timing not ready (5V=%u %ux%u %u kHz %u Hz)",
							sig.five_volt_present,
							sig.width, sig.height,
							sig.pixel_clock_khz,
							sig.frame_rate_hz);
					}
				}
			}
		}

		if (streaming && __atomic_load_n(&g_preview.stalled, __ATOMIC_RELAXED)) {
			u8 *b = (u8 *)ctx.bar0;

			pr_err("Video DMA stalled; stopping capture. Diagnostic dump:\n"
			       "  FPGA VIP Status: 0x%08x | Res: %u x %u | VIP Ctrl: 0x%08x | DDR: 0x%08x\n"
			       "  DMA Control: 0x%08x | Channel: 0x%08x | IRQ Stat: 0x%08x | IRQ En: 0x%08x",
			       readl(b + 0x01004), readl(b + 0x01008) & 0xffff,
			       readl(b + 0x0100c) & 0xffff,
			       readl(b + 0x01000), readl(b + 0x0107c),
			       readl(b + 0x00304), readl(b + 0x00300),
			       readl(b + 0x00010), readl(b + 0x0001c));
			preview_stop();
			gc573_user_video_stop_timeout(&video, VIDEO_STOP_HOT_MS);
			streaming = false;
			have_signal = false;
			signal_lost_hits = 0;
			memset(&current_sig, 0, sizeof(current_sig));
			memset(&watch, 0, sizeof(watch));
			output_width = 0;
			output_height = 0;
			audio_stop_capture(&audio);
			gc573_user_it6805_audio_disable(ctx.bar0);
			if (texture) {
				SDL_DestroyTexture(texture);
				texture = NULL;
			}
			render_standby(window, renderer,
				       "EverLive — DMA stall, reconnecting...");
		}

		if (streaming) {
			bool have_frame = false;
			/*
			 * The lsfg-vk path is live when a Vulkan SDL_Renderer owns the
			 * window and a frame generation mode is selected.  The capture ring
			 * is then the only frame source for the window.
			 */
			int fg_cfg_mode;
			pthread_mutex_lock(&g_framegen_lock);
			fg_cfg_mode = g_fg_config.mode;
			pthread_mutex_unlock(&g_framegen_lock);

			bool fg_live = !g_headless && renderer && g_framegen &&
				       fg_cfg_mode != EVERLIVE_FG_OFF &&
				       g_present_driver == PRESENT_DRIVER_VULKAN;
			bool want_pump;

			/* The capture thread only feeds the ring while this path is live. */
			__atomic_store_n(&g_fg_feed, fg_live ? 1 : 0, __ATOMIC_RELAXED);

			/* Follow a capture geometry change; cheap no-op when unchanged. */
			if (fg_live)
				(void)everlive_framegen_resize(g_framegen, output_width,
							    output_height);

			/*
			 * A mode switch (or a failed allocation during a hot switch)
			 * leaves texture == NULL.  Rebuild it from the current geometry.
			 */
			if (!g_headless && renderer && !texture && output_width &&
			    output_height)
				(void)ensure_texture(renderer, &texture,
						     output_width, output_height);

			/*
			 * The loopback sink runs off the render thread whenever it is not the
			 * window's own frame source: the Vulkan path (where a 1440p -> 1080p
			 * sws_scale on the swapchain thread would break 120 Hz pacing) and
			 * Studio/headless mode (where it would stall the IPC/IT6664 service
			 * loop).  Plain OpenGL gaming keeps the cheap synchronous write.
			 */
			want_pump = (fg_live || g_headless) &&
				    v4l2_sink.path[0] != '\0';
			if (want_pump) {
				if (!v4l2_pump_running())
					(void)v4l2_pump_start(
						&v4l2_sink, output_width,
						output_height,
						(size_t)output_width *
							output_height * 2U);
			} else if (v4l2_pump_running()) {
				v4l2_pump_stop();
			}

			v4l2_update_preview_throttle(&v4l2_sink, fg_live, want_pump);
			sdl_present_active_frame(window, renderer, texture, &audio,
						 &v4l2_sink, &current_sig,
						 input_width, input_height,
						 input_rate_x100, output_width,
						 output_height, displayed_fps,
						 video_aspect, fg_live, &have_frame);
		} else {
			/*
			 * No live DMA: run the generated standby card at ~30 fps on
			 * screen and on the loopback node.  The tick throttles itself,
			 * so the short sleep only keeps events and status polling
			 * responsive.  The pump must be gone before standby writes
			 * to the sink from this thread.
			 */
			__atomic_store_n(&g_fg_feed, 0, __ATOMIC_RELAXED);
			__atomic_store_n(&g_preview_keepalive, 0, __ATOMIC_RELAXED);
			v4l2_pump_stop();
			standby_tick(window, renderer);
			SDL_Delay(5);
		}

		if (streaming) {
			now = now_ms();
			if (audio.sdl_ready && audio.dma_ready &&
			    now - audio.last_it6805_poll >=
				    AUDIO_IT6805_POLL_MS) {
				audio.last_it6805_poll = now;
				audio_poll_format(&audio, ctx.bar0, now);
			}
			if (!audio.worker_started &&
			    now - audio.last_dma_poll >= AUDIO_DMA_POLL_MS) {
				audio.last_dma_poll = now;
				audio_drain_dma(&audio);
			}
		}

		/* Update title stats once per second. */
		now = now_ms();
		if (now - last_stats >= 1000) {
			uint64_t frames = __atomic_load_n(&video.frames,
							  __ATOMIC_RELAXED);
			uint64_t stats_us = now_us();
			double fps = 0.0;
			char title[256];

			/*
			 * Divide by the exact monotonic interval, not by the rounded
			 * millisecond tick.  The counter is incremented once per real
			 * DMA completion, so a 59.93 Hz source now reports 59.9x
			 * instead of the old ~61 fps inflated by phantom retirements.
			 */
			if (stats_us > last_stats_us)
				fps = (double)(frames - last_frames) * 1000000.0 /
				      (double)(stats_us - last_stats_us);

			displayed_fps = fps;

			/*
			 * Refresh the DRM InfoFrame once per second: an HDR toggle at an
			 * unchanged resolution does not trigger a timing probe.
			 */
			if (streaming && have_signal) {
				if (gc573_user_it6805_poll_hdr(ctx.bar0,
							       &current_sig) == 0)
					hdr_apply(&current_sig, true);
			} else {
				hdr_apply(&current_sig, false);
			}
			publish_ipc_stats(have_signal, streaming, &current_sig,
					  input_width, input_height,
					  output_width, output_height,
					  fps, frames, &video, &audio, &v4l2_sink);

			if (streaming) {
				char fg_title[128] = "";
				char fg_line[128] = "";

				framegen_describe(fg_line, sizeof(fg_line));
				if (fg_line[0])
					snprintf(fg_title, sizeof(fg_title),
						 " | %s", fg_line);

				snprintf(title, sizeof(title),
					 "EverLive — %ux%u%s @ %u.%02u Hz -> %ux%u YUYV @ %.2f FPS | ring %u/%uch | AR %s%s%s%s",
					 input_width, input_height,
					 current_sig.interlaced ? "i" : "p",
					 input_rate_x100 / 100,
					 input_rate_x100 % 100,
					 output_width, output_height, fps,
					 video.num_buffers, video.num_channels,
					 aspect_name(g_aspect),
					 (window &&
					  (SDL_GetWindowFlags(window) &
					   SDL_WINDOW_FULLSCREEN_DESKTOP)) ? " | FS" : "",
					 g_vsync ? " | VSync" : "", fg_title);
				if (fg_line[0])
					printf("[FRAMEGEN] %s\n", fg_line);
				printf("[STREAM] %ux%u%s @ %u.%02u Hz -> %ux%u | FPS: %.2f | Frames: %lu | ring %u/%uch | preview drops: %lu | age %.1f ms\n",
				       input_width, input_height,
				       current_sig.interlaced ? "i" : "p",
				       input_rate_x100 / 100, input_rate_x100 % 100,
				       output_width, output_height,
				       fps, (unsigned long)frames,
				       video.num_buffers, video.num_channels,
				       (unsigned long)__atomic_load_n(&g_preview.dropped,
							      __ATOMIC_RELAXED),
				       (double)g_preview.taken_age_us / 1000.0);
				capture_log_ced_tick(ctx.bar0, now);
				v4l2_log_sink_tick(&v4l2_sink);
				audio_log_tick(&audio);
			} else {
				snprintf(title, sizeof(title),
					 "EverLive — Waiting for HDMI signal...");
			}
			if (g_trace_mode)
				strncat(title, " | T=teardown trace",
					sizeof(title) - strlen(title) - 1);
			if (window)
				SDL_SetWindowTitle(window, title);
			last_frames = frames;
			last_stats = now;
			last_stats_us = stats_us;
		}
	}

	/* Drop the control socket before the long teardown so the Control Hub
	 * notices within one poll interval that the session ended. */
	gc573_ipc_stop();
	everlive_audio_tap_stop();

	if (g_trace_requested && ctx.bar0) {
		v4l2_pump_stop();
		audio_cleanup(&audio);
		gc573_user_it6805_audio_disable(ctx.bar0);
		/*
		 * Join the capture thread and the V4L2 pump before closing the sink:
		 * the pump must never write into a fd that is being torn down.
		 */
		preview_stop();
		gc573_camera_stop();
		v4l2_sink_close_guarded(&v4l2_sink);
		if (standby.texture) {
			SDL_DestroyTexture(standby.texture);
			standby.texture = NULL;
		}
		everlive_no_signal_destroy(&standby.frame);
		framegen_teardown();
		everlive_handoff_destroy(&handoff);
		run_teardown_trace(&ctx, &video, video_ready, window, renderer,
				   texture);
		return 0;
	}

	printf("\n[*] Stopping Userspace Streamer...\n");

	/*
	 * Another user asked for the card: release it completely instead of
	 * passing it to our own LED daemon.  Otherwise stop listening now so
	 * the daemon can take over the handoff socket.
	 */
	struct everlive_handoff_peer handoff_peer;
	bool yielding = everlive_handoff_pending(&handoff, &handoff_peer);

	if (yielding)
		printf("[HANDOFF] Handing the capture card to user '%s'.\n",
		       handoff_peer.name);
	else
		everlive_handoff_stop(&handoff);

	/*
	 * Start the daemon before stopping the video DMA.  It re-arms the
	 * selected colour at 20 Hz, so the LED never has to fall back
	 * to the red blink while we tear the stream down.
	 *
	 * A quit during resume recovery may leave ctx.bar0 unmapped.  In that
	 * case skip the BAR0-dependent teardown and daemon handoff.
	 */
	bool hardware_live = ctx.bar0 != NULL;
	bool daemon_started = false;

	if (hardware_live && !yielding)
		daemon_started = start_led_daemon(&ctx, false);

	audio_cleanup(&audio);
	if (hardware_live)
		gc573_user_it6805_audio_disable(ctx.bar0);
	preview_stop();
	gc573_camera_stop();
	/* The capture thread is joined; the framegen ring is now safe to free. */
	framegen_teardown();
	v4l2_sink_close_guarded(&v4l2_sink);
	if (video_ready)
		gc573_user_video_cleanup(&video);
	if (standby.texture)
		SDL_DestroyTexture(standby.texture);
	everlive_no_signal_destroy(&standby.frame);
	osd_destroy();
	help_destroy();
	/* preview_stop() has joined the capture thread, so the teardown is safe. */
	presentation_destroy(&window, &renderer, &texture);
	SDL_Quit();

	stop_led_worker();

	/*
	 * If the early handoff failed, fall back to the old late handoff.
	 * Otherwise the daemon already owns the inherited VFIO descriptors;
	 * closing ours is safe because it holds the last references.
	 */
	if (hardware_live && !daemon_started && !yielding)
		start_led_daemon(&ctx, true);
	gc573_vfio_cleanup(&ctx);

	if (yielding) {
		int lease_fd = everlive_handoff_release(&handoff);

		everlive_handoff_destroy(&handoff);
		/* Never returns: resumes by re-executing, or exits. */
		handoff_pause(argv, card_id, lease_fd, &handoff_peer);
	}

	everlive_handoff_destroy(&handoff);

	if (g_handoff_lease_fd >= 0) {
		close(g_handoff_lease_fd);
		g_handoff_lease_fd = -1;
	}

	printf("[✓] EverLive Userspace Streamer closed cleanly.\n");
	return 0;
}
