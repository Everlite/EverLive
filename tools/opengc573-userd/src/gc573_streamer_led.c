/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_led.c — LED worker/daemon, cross-user handoff, and standby screen */

#include "gc573_streamer_internal.h"

#include <spawn.h>
#include <sys/wait.h>

extern char **environ;

#define RAINBOW_SATURATION	150U
#define RAINBOW_VALUE_MIN	150U
#define RAINBOW_VALUE_MAX	205U

void led_mode_set(enum stream_led_mode mode)
{
	__atomic_store_n(&g_led_mode_raw, (int)mode, __ATOMIC_RELAXED);
}

void led_publish_rgb(void)
{
	__atomic_store_n(&g_led_packed,
			 ((uint32_t)g_led_r << 16) |
			 ((uint32_t)g_led_g << 8) |
			 (uint32_t)g_led_b, __ATOMIC_RELAXED);
}

volatile sig_atomic_t g_handoff_takeback;
/* Held for the whole capture session: EOF on the peer's end frees it. */
int g_handoff_lease_fd = -1;

void handoff_request_cb(void *user)
{
	(void)user;
	__atomic_store_n(&g_running, 0, __ATOMIC_RELAXED);
}

static void handoff_sig_handler(int sig)
{
	(void)sig;
	g_running = 0;
}

static void handoff_takeback_handler(int sig)
{
	(void)sig;
	g_handoff_takeback = 1;
}

static void mark_extra_fds_close_on_exec(int keep_a, int keep_b, int keep_c);

/*
 * Wait without the card until @fd reports that @holder is done (or the user
 * asks for the card back with SIGUSR1), then start over.  Never returns.
 */
void handoff_pause(char **argv, const char *card_id, int fd,
			  const struct everlive_handoff_peer *holder)
{
	bool takeback = false;
	int grace_ms = HANDOFF_RESUME_GRACE_MS;

	g_handoff_takeback = 0;
	__atomic_store_n(&g_running, 1, __ATOMIC_RELAXED);
	signal(SIGINT, handoff_sig_handler);
	signal(SIGTERM, handoff_sig_handler);
	signal(SIGUSR1, handoff_takeback_handler);

	(void)everlive_handoff_state_write(card_id, holder);
	printf("[HANDOFF] Paused: the capture card is in use by user '%s'.\n",
	       holder->name);
	printf("[HANDOFF] Capture resumes automatically when they finish; "
	       "send SIGUSR1 to take the card back now.\n");
	fflush(stdout);

	while (g_running && !g_handoff_takeback) {
		if (everlive_handoff_wait(fd, 500))
			break;
	}
	if (g_running && g_handoff_takeback)
		takeback = true;

	/*
	 * The other engine often restarts right away (a Gaming <-> Studio
	 * switch does).  Give it a moment to come back before reclaiming.
	 */
	while (g_running && !takeback && grace_ms > 0) {
		usleep(100000);
		grace_ms -= 100;
		if (g_handoff_takeback)
			takeback = true;
	}

	everlive_handoff_state_clear();
	if (fd >= 0)
		close(fd);
	if (!g_running) {
		printf("[HANDOFF] Stopped while paused.\n");
		exit(0);
	}

	if (takeback) {
		unsetenv(HANDOFF_RESUME_ENV);
		printf("[HANDOFF] Taking the capture card back...\n");
	} else {
		setenv(HANDOFF_RESUME_ENV, "1", 1);
		printf("[HANDOFF] Capture card is free again; resuming...\n");
	}
	fflush(stdout);
	fflush(stderr);

	signal(SIGUSR1, SIG_DFL);
	mark_extra_fds_close_on_exec(-1, -1, -1);
	execv("/proc/self/exe", argv);
	fprintf(stderr, "[HANDOFF] Restart failed: %s\n", strerror(errno));
	exit(1);
}

/*
 * Ask whoever holds @card_id to release it.
 *
 * Returns 0 when the card was handed over, -ENOENT when nobody is listening
 * and another negative errno when the holder keeps it.  In resume mode a
 * refusal parks this process in handoff_pause() instead of returning.
 */
int handoff_claim(char **argv, const char *card_id, bool resume)
{
	struct everlive_handoff_peer holder;
	int fd = everlive_handoff_connect(card_id, &holder);
	int ret;

	if (fd < 0)
		return fd;
	if (holder.uid == (unsigned int)getuid() &&
	    !getenv("EVERLIVE_HANDOFF_SAME_USER")) {
		/*
		 * Same user: keep the old "second instance fails" behaviour.
		 * EVERLIVE_HANDOFF_SAME_USER=1 lifts this for testing the
		 * handoff with a single account.
		 */
		close(fd);
		return -EEXIST;
	}

	printf("[HANDOFF] Capture card is in use by user '%s'; %s\n",
	       holder.name, resume ? "checking whether it is free..."
				   : "asking them to release it...");
	fflush(stdout);

	ret = everlive_handoff_request(fd, resume, HANDOFF_RELEASE_TIMEOUT_MS);
	switch (ret) {
	case EVERLIVE_HANDOFF_RELEASED:
		g_handoff_lease_fd = fd;
		printf("[HANDOFF] '%s' released the capture card.\n",
		       holder.name);
		return 0;
	case EVERLIVE_HANDOFF_GONE:
		close(fd);
		printf("[HANDOFF] '%s' released the capture card.\n",
		       holder.name);
		return 0;
	case -EBUSY:
		handoff_pause(argv, card_id, fd, &holder);
		return -EBUSY;	/* not reached */
	case -EACCES:
		fprintf(stderr, "[HANDOFF] '%s' refused: this user has no "
			"access to the card's VFIO group.\n", holder.name);
		break;
	case -ETIMEDOUT:
		fprintf(stderr, "[HANDOFF] '%s' did not release the card "
			"in time.\n", holder.name);
		break;
	default:
		break;
	}
	close(fd);
	return ret;
}

bool parse_led_color(const char *spec, uint8_t *r, uint8_t *g, uint8_t *b)
{
	static const struct {
		const char *name;
		uint8_t r, g, b;
	} names[] = {
		{ "off",     0x00, 0x00, 0x00 },
		{ "blue",    0x00, 0x00, 0xff },
		{ "green",   0x00, 0xff, 0x00 },
		{ "red",     0xff, 0x00, 0x00 },
		{ "cyan",    0x00, 0xcc, 0xff },
		{ "magenta", 0xff, 0x00, 0xff },
		{ "yellow",  0xff, 0xff, 0x00 },
		{ "white",   0xff, 0xff, 0xff },
	};
	const char *hex;
	unsigned long value;
	char *end;

	if (!spec || !*spec)
		return false;

	if (strcasecmp(spec, "wave") == 0 || strcasecmp(spec, "softdream") == 0) {
		led_mode_set(STREAM_LED_WAVE);
		*r = 0xa8; *g = 0x55; *b = 0xf7;
		return true;
	}
	if (strcasecmp(spec, "rainbow") == 0 || strcasecmp(spec, "cycle") == 0) {
		led_mode_set(STREAM_LED_RAINBOW);
		*r = 0x00; *g = 0xcc; *b = 0xff;
		return true;
	}
	led_mode_set(STREAM_LED_STATIC);

	for (size_t i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
		if (strcasecmp(spec, names[i].name) == 0) {
			*r = names[i].r;
			*g = names[i].g;
			*b = names[i].b;
			return true;
		}
	}

	if (spec[0] == '#') {
		hex = spec + 1;
	} else if (spec[0] == '0' && (spec[1] == 'x' || spec[1] == 'X')) {
		hex = spec + 2;
	} else if (strlen(spec) == 6) {
		hex = spec;   /* bare RRGGBB is accepted too */
	} else {
		return false;
	}

	if (strlen(hex) != 6 || !isxdigit((unsigned char)hex[0]))
		return false;
	value = strtoul(hex, &end, 16);
	if (*end != '\0')
		return false;

	*r = (uint8_t)((value >> 16) & 0xff);
	*g = (uint8_t)((value >> 8) & 0xff);
	*b = (uint8_t)(value & 0xff);
	return true;
}


static void run_cmd_quiet(char *const argv[])
{
	posix_spawn_file_actions_t actions;
	pid_t pid;
	int status;

	if (posix_spawn_file_actions_init(&actions) != 0)
		return;
	if (posix_spawn_file_actions_addopen(&actions, STDOUT_FILENO,
					     "/dev/null", O_WRONLY, 0) != 0 ||
	    posix_spawn_file_actions_addopen(&actions, STDERR_FILENO,
					     "/dev/null", O_WRONLY, 0) != 0) {
		posix_spawn_file_actions_destroy(&actions);
		return;
	}
	if (posix_spawnp(&pid, argv[0], &actions, NULL, argv, environ) == 0) {
		while (waitpid(pid, &status, 0) < 0 && errno == EINTR)
			;
	}
	posix_spawn_file_actions_destroy(&actions);
}

void stop_led_daemon(void)
{
	char *systemctl_argv[] = {
		"systemctl", "--user", "stop", "everlive-userd", NULL
	};
	char *pkill_argv[] = {
		"pkill", "-x", "everlive_userd", NULL
	};

	/* Best-effort stop; daemon may not be running under systemd or directly. */
	run_cmd_quiet(systemctl_argv);
	run_cmd_quiet(pkill_argv);
}

/*
 * The daemon only needs the inherited VFIO descriptors.  Mark every other
 * inherited descriptor close-on-exec so the long-lived child does not keep
 * SDL, DRM or renderer descriptors alive after the streamer exits.
 */
static void mark_extra_fds_close_on_exec(int keep_a, int keep_b, int keep_c)
{
	DIR *dir = opendir("/proc/self/fd");
	int dir_fd;
	struct dirent *entry;

	if (!dir)
		return;
	dir_fd = dirfd(dir);
	while ((entry = readdir(dir))) {
		char *end;
		long fd = strtol(entry->d_name, &end, 10);
		int flags;

		if (*end != '\0' || fd <= 2 || fd > INT_MAX)
			continue;
		if (fd == dir_fd || fd == keep_a || fd == keep_b ||
		    fd == keep_c)
			continue;
		flags = fcntl((int)fd, F_GETFD);
		if (flags >= 0)
			fcntl((int)fd, F_SETFD, flags | FD_CLOEXEC);
	}
	closedir(dir);
}

bool start_led_daemon(struct gc573_vfio_ctx *ctx, bool handoff)
{
	char exe[PATH_MAX];
	char container_fd[16], group_fd[16], device_fd[16];
	char bar_offset[32], bar_size[32];
	char led_r[4], led_g[4], led_b[4];
	ssize_t len;
	char *slash;
	pid_t pid;

	len = readlink("/proc/self/exe", exe, sizeof(exe) - 1);
	if (len < 0)
		return false;
	exe[len] = '\0';
	slash = strrchr(exe, '/');
	if (!slash)
		return false;
	if ((size_t)(slash - exe) + 1 + sizeof("everlive_userd") > sizeof(exe))
		return false;
	memcpy(slash + 1, "everlive_userd", sizeof("everlive_userd"));
	if (access(exe, X_OK) != 0)
		return false;

	/*
	 * handoff=false is the early exit path: the parent keeps its BAR,
	 * IRQ and DMA mappings for another few milliseconds while the daemon
	 * starts refreshing the LED.  handoff=true is the late/diagnostic
	 * path: drop those resources before exec so the child can own them.
	 */
	if (handoff)
		gc573_vfio_prepare_inherit(ctx);
	else
		gc573_vfio_keep_fds(ctx);

	snprintf(container_fd, sizeof(container_fd), "%d", ctx->container_fd);
	snprintf(group_fd, sizeof(group_fd), "%d", ctx->group_fd);
	snprintf(device_fd, sizeof(device_fd), "%d", ctx->device_fd);
	snprintf(bar_offset, sizeof(bar_offset), "%llu",
		 (unsigned long long)ctx->bar0_offset);
	snprintf(bar_size, sizeof(bar_size), "%zu", ctx->bar0_size);
	snprintf(led_r, sizeof(led_r), "%u", g_led_r);
	snprintf(led_g, sizeof(led_g), "%u", g_led_g);
	snprintf(led_b, sizeof(led_b), "%u", g_led_b);

	pid = fork();
	if (pid < 0)
		return false;
	if (pid == 0) {
		setsid();
		mark_extra_fds_close_on_exec(ctx->container_fd, ctx->group_fd,
					     ctx->device_fd);
		if (g_led_mode == STREAM_LED_WAVE) {
			execl(exe, "everlive_userd", "--inherit",
			      container_fd, group_fd, device_fd,
			      bar_offset, bar_size, "--wave", (char *)NULL);
		} else if (g_led_mode == STREAM_LED_RAINBOW) {
			execl(exe, "everlive_userd", "--inherit",
			      container_fd, group_fd, device_fd,
			      bar_offset, bar_size, "--rainbow", (char *)NULL);
		} else {
			execl(exe, "everlive_userd", "--inherit",
			      container_fd, group_fd, device_fd,
			      bar_offset, bar_size, "--color",
			      led_r, led_g, led_b, (char *)NULL);
		}
		_exit(127);
	}

	if (handoff) {
		close(ctx->container_fd);
		close(ctx->group_fd);
		close(ctx->device_fd);
		ctx->container_fd = -1;
		ctx->group_fd = -1;
		ctx->device_fd = -1;
	}
	return true;
}


static void hsv_to_rgb(uint32_t hue, uint8_t sat, uint8_t val,
		       uint8_t *r, uint8_t *g, uint8_t *b)
{
	uint32_t region = (hue >> 8) % 6U;
	uint32_t rem = hue & 0xffU;
	uint8_t p = (uint8_t)((val * (255U - sat)) / 255U);
	uint8_t q = (uint8_t)((val * (255U - (sat * rem) / 255U)) / 255U);
	uint8_t t = (uint8_t)((val *
			      (255U - (sat * (255U - rem)) / 255U)) / 255U);

	switch (region) {
	case 0: *r = val; *g = t;   *b = p;   break;
	case 1: *r = q;   *g = val; *b = p;   break;
	case 2: *r = p;   *g = val; *b = t;   break;
	case 3: *r = p;   *g = q;   *b = val; break;
	case 4: *r = t;   *g = p;   *b = val; break;
	default:*r = val; *g = p;   *b = q;   break;
	}
}

static void rainbow_tick(uint64_t elapsed_ms, uint32_t cycle_ms,
			 uint8_t *r, uint8_t *g, uint8_t *b)
{
	uint32_t pos = cycle_ms ? (uint32_t)(elapsed_ms % cycle_ms) : 0U;
	uint32_t hue = (uint32_t)(((uint64_t)pos * 1536U) / cycle_ms);
	uint32_t half = cycle_ms / 2U;
	uint32_t level, breath, val;

	if (!half)
		half = 1U;

	level = (uint32_t)(((uint64_t)(pos % half) * 255U) / half);
	breath = (level <= 127U) ? level * 2U : (255U - level) * 2U;
	val = RAINBOW_VALUE_MIN +
	      ((RAINBOW_VALUE_MAX - RAINBOW_VALUE_MIN) * breath) / 255U;

	hsv_to_rgb(hue, RAINBOW_SATURATION, (uint8_t)val, r, g, b);
}

static void wave_tick(uint64_t elapsed_ms, uint32_t cycle_ms, uint32_t colors[5])
{
	for (int i = 0; i < 5; i++) {
		uint64_t zone_elapsed = elapsed_ms + ((uint64_t)i * cycle_ms) / 5U;
		uint8_t r, g, b;
		rainbow_tick(zone_elapsed, cycle_ms, &r, &g, &b);
		colors[i] = ((uint32_t)r << 16) | ((uint32_t)g << 8) | (uint32_t)b;
	}
}

static pthread_t g_led_thread;
static bool g_led_thread_running;
static int g_led_stop;

static void *led_worker(void *arg)
{
	struct gc573_vfio_ctx *ctx = arg;
	uint64_t start_ms = now_ms();
	uint32_t last_static = 0xFFFFFFFFu;
	int last_mode = -1;

	while (!__atomic_load_n(&g_led_stop, __ATOMIC_ACQUIRE) &&
	       __atomic_load_n(&g_running, __ATOMIC_RELAXED)) {
		int mode = __atomic_load_n(&g_led_mode_raw, __ATOMIC_RELAXED);

		if (mode == STREAM_LED_WAVE) {
			uint32_t zone_colors[5];

			wave_tick(now_ms() - start_ms, 3000, zone_colors);
			gc573_user_set_led_zones(ctx->bar0, zone_colors);
		} else if (mode == STREAM_LED_RAINBOW) {
			uint8_t r, g, b;

			rainbow_tick(now_ms() - start_ms, 8000, &r, &g, &b);
			gc573_user_led_refresh(ctx->bar0, r, g, b);
		} else {
			uint32_t rgb = __atomic_load_n(&g_led_packed,
						       __ATOMIC_RELAXED);

			/* Only touch the controller when the colour actually changed. */
			if (mode != last_mode || rgb != last_static) {
				gc573_user_led_refresh(ctx->bar0,
						       (uint8_t)(rgb >> 16),
						       (uint8_t)(rgb >> 8),
						       (uint8_t)rgb);
				last_static = rgb;
			}
		}
		last_mode = mode;
		usleep(50000);
	}
	return NULL;
}

void apply_led_initial(void *bar0)
{
	if (g_led_mode == STREAM_LED_WAVE) {
		uint32_t default_zones[5] = {
			0x00ff0000, 0x00ffff00, 0x0000ff00, 0x0000ffff, 0x008000ff,
		};

		gc573_user_set_led_zones(bar0, default_zones);
		printf("[LED] Multi-zone rainbow wave active\n");
	} else if (g_led_mode == STREAM_LED_RAINBOW) {
		gc573_user_set_led_rgb(bar0, g_led_r, g_led_g, g_led_b);
		printf("[LED] Rainbow spectrum active\n");
	} else {
		gc573_user_set_led_rgb(bar0, g_led_r, g_led_g, g_led_b);
		printf("[LED] Active colour #%02x%02x%02x\n",
		       g_led_r, g_led_g, g_led_b);
	}
}

bool start_led_worker(struct gc573_vfio_ctx *ctx)
{
	if (g_led_thread_running)
		return true;

	__atomic_store_n(&g_led_stop, 0, __ATOMIC_RELEASE);
	if (pthread_create(&g_led_thread, NULL, led_worker, ctx) == 0) {
		g_led_thread_running = true;
		return true;
	}
	return false;
}

void stop_led_worker(void)
{
	if (!g_led_thread_running)
		return;

	__atomic_store_n(&g_led_stop, 1, __ATOMIC_RELEASE);
	pthread_join(g_led_thread, NULL);
	g_led_thread_running = false;
}


struct standby_state *g_standby;
struct everlive_v4l2out *g_standby_sink;

/*
 * Startup grace: give a connected console a moment to lock its HDMI signal
 * before the standby card claims the loopback node at the 1080p default.
 * Writing first would self-lock /dev/video10 at 1920x1080 and force a rescale
 * even after the native 1440p/4K signal arrives.  Once a signal has ever been
 * streamed (or the input geometry is already known) standby feeds immediately.
 */
#define SINK_STARTUP_GRACE_MS	600U
uint64_t g_loop_start_ms;
bool g_ever_streamed;

/*
 * Render the standby card at the geometry the loopback node currently
 * accepts, so the no-signal feed never has to be rescaled either.  Before the
 * first negotiation (and without a sink) it defaults to 1080p.
 */
void standby_geometry(const struct everlive_v4l2out *sink, unsigned int *width,
			     unsigned int *height)
{
	if (sink && sink->path[0] && sink->configured && sink->width &&
	    sink->height) {
		*width = sink->width;
		*height = sink->height;
		return;
	}
	if (sink && sink->path[0] && sink->target_width && sink->target_height) {
		*width = sink->target_width;
		*height = sink->target_height;
		return;
	}

	*width = EVERLIVE_NO_SIGNAL_DEFAULT_WIDTH;
	*height = EVERLIVE_NO_SIGNAL_DEFAULT_HEIGHT;
}

/*
 * Push the standby card to the window and the loopback node.
 *
 * The generated YUYV frame is immutable and cached per geometry, so a tick
 * only costs one texture upload plus one write().  @force bypasses the 30 fps
 * throttle for an immediate redraw on a state transition.
 */
static void standby_present(SDL_Window *window, SDL_Renderer *renderer,
			    struct everlive_v4l2out *sink, const char *title,
			    bool force)
{
	unsigned int width = 0;
	unsigned int height = 0;
	const void *frame;
	size_t bytes = 0;
	SDL_Rect dst;
	int win_w = 0;
	int win_h = 0;
	uint64_t now;

	if (!g_standby)
		return;

	now = now_ms();
	if (!force && now < g_standby->next_push_ms)
		return;
	g_standby->next_push_ms = now + STANDBY_INTERVAL_MS;

	if (title && window)
		SDL_SetWindowTitle(window, title);

	standby_geometry(sink, &width, &height);
	if (everlive_no_signal_ensure(&g_standby->frame, width, height) < 0)
		return;

	frame = everlive_no_signal_frame(&g_standby->frame, &bytes);
	if (!frame || !bytes)
		return;

	gc573_camera_publish(frame, bytes, width, height, true);

	/*
	 * Feed the loopback sink even in headless sessions, so OBS shows the
	 * standby card instead of a frozen last frame.  The target geometry is
	 * recorded once; a reader still holding the old mode is handled by the
	 * sink's own 250 ms retry path.
	 *
	 * At cold start the sink is left alone for a short grace window while a
	 * live console may still be locking: the first write creates writer
	 * buffers at the fallback geometry and would pin the node there.
	 */
	if (sink && sink->path[0]) {
		bool ready = g_ever_streamed ||
			     (sink->target_width && sink->target_height) ||
			     (g_loop_start_ms &&
			      now - g_loop_start_ms >= SINK_STARTUP_GRACE_MS);

		if (ready) {
			/* Seed the target once; v4l2_sink_write() owns retry/upgrade. */
			if (!sink->target_width || !sink->target_height)
				(void)v4l2_sink_configure_guarded(sink, width,
								  height, NULL);
			v4l2_sink_write_guarded(sink, frame, bytes, width, height);
		}
	}

	if (!window)
		return;

	if (!renderer)
		return;

	if (ensure_texture(renderer, &g_standby->texture, width, height) < 0)
		return;
	if (SDL_UpdateTexture(g_standby->texture, NULL, frame,
			      (int)width * 2) < 0) {
		static bool reported;

		if (!reported) {
			pr_warn("Standby texture upload failed: %s", SDL_GetError());
			reported = true;
		}
		return;
	}

	SDL_GetWindowSize(window, &win_w, &win_h);
	if (win_w <= 0 || win_h <= 0)
		return;

	fit_destination(&dst, win_w, win_h, 16.0f / 9.0f);
	SDL_SetRenderDrawColor(renderer, 0, 0, 0, 255);
	SDL_RenderClear(renderer);
	SDL_RenderCopy(renderer, g_standby->texture, NULL, &dst);
	SDL_RenderPresent(renderer);
	g_standby->pushes++;
}

/* Immediate standby redraw with a status title (signal-loss paths). */
void render_standby(SDL_Window *window, SDL_Renderer *renderer,
			   const char *message)
{
	standby_present(window, renderer, g_standby_sink, message, true);
}

/*
 * Periodic standby tick for the idle loop: redraws at ~30 fps and keeps the
 * loopback feed alive without blocking event handling.
 */
void standby_tick(SDL_Window *window, SDL_Renderer *renderer)
{
	standby_present(window, renderer, g_standby_sink, NULL, false);
}

