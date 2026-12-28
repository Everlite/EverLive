// SPDX-License-Identifier: GPL-2.0-only
/*
 * test_v4l2_preload.c — preload-side tests for the shared V4L2 interposer.
 *
 * This executable deliberately does not link everlive_v4l2_state.c or
 * everlive_v4l2_preload.c.  The test runner executes it with the real DSOs in
 * LD_PRELOAD, once per mode.
 */

#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#include "everlive_framestore.h"

#define TEST_GC573_NODE "/dev/video63"
#define TEST_GC570D_NODE "/dev/video60"
#define TEST_GC570D_NODE2 "/dev/video61"
#define TEST_HWSUHD_NODE "/dev/video64"
#define TEST_GC573_BASE 0x50000000U
#define TEST_GC570D_BASE 0x40000000U
#define TEST_HWSUHD_BASE 0x60000000U

#define TEST_GC573_SHM "/gc573_v4l2_shm"
#define TEST_GC570D_SHM "/gc570d_v4l2_shm"
#define TEST_HWSUHD_SHM "/hwsuhd_v4l2_shm"
#define TEST_GC573_BDF "0000:0a:00.0"
#define TEST_GC570D_BDF "0000:0b:00.0"
#define TEST_HWSUHD_BDF "0000:0c:00.0"
#define TEST_FRAME_W 640U
#define TEST_FRAME_H 360U
#define TEST_FRAME_BYTES (TEST_FRAME_W * TEST_FRAME_H * 2U)

typedef int (*v4l2_open_fn)(const char *, int, ...);
typedef int (*v4l2_close_fn)(int);
typedef int (*v4l2_dup_fn)(int);
typedef int (*v4l2_ioctl_fn)(int, unsigned long, ...);
typedef void *(*v4l2_mmap_fn)(void *, size_t, int, int, int, int64_t);
typedef int (*v4l2_munmap_fn)(void *, size_t);

static v4l2_open_fn g_v4l2_open;
static v4l2_close_fn g_v4l2_close;
static v4l2_dup_fn g_v4l2_dup;
static v4l2_ioctl_fn g_v4l2_ioctl;
static v4l2_mmap_fn g_v4l2_mmap;
static v4l2_munmap_fn g_v4l2_munmap;

static _Atomic bool g_thread_failed;

#define CHECK(cond) do { \
	if (!(cond)) { \
		fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
		return 1; \
	} \
} while (0)

#define THREAD_CHECK(cond) do { \
	if (!(cond)) { \
		fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
		atomic_store(&g_thread_failed, true); \
		return NULL; \
	} \
} while (0)

static int resolve_v4l2(void)
{
	g_v4l2_open = (v4l2_open_fn)dlsym(RTLD_DEFAULT, "v4l2_open");
	g_v4l2_close = (v4l2_close_fn)dlsym(RTLD_DEFAULT, "v4l2_close");
	g_v4l2_dup = (v4l2_dup_fn)dlsym(RTLD_DEFAULT, "v4l2_dup");
	g_v4l2_ioctl = (v4l2_ioctl_fn)dlsym(RTLD_DEFAULT, "v4l2_ioctl");
	g_v4l2_mmap = (v4l2_mmap_fn)dlsym(RTLD_DEFAULT, "v4l2_mmap");
	g_v4l2_munmap =
		(v4l2_munmap_fn)dlsym(RTLD_DEFAULT, "v4l2_munmap");
	CHECK(g_v4l2_open && g_v4l2_close && g_v4l2_dup && g_v4l2_ioctl &&
	      g_v4l2_mmap && g_v4l2_munmap);
	return 0;
}

static int count_open_fds(void)
{
	DIR *dir = opendir("/proc/self/fd");
	struct dirent *ent;
	int count = 0;

	CHECK(dir != NULL);
	while ((ent = readdir(dir)) != NULL) {
		if (strcmp(ent->d_name, ".") != 0 &&
		    strcmp(ent->d_name, "..") != 0)
			count++;
	}
	CHECK(closedir(dir) == 0);
	return count;
}

static int set_format(int fd, uint32_t width, uint32_t height)
{
	struct v4l2_format fmt;

	memset(&fmt, 0, sizeof(fmt));
	fmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	fmt.fmt.pix.width = width;
	fmt.fmt.pix.height = height;
	fmt.fmt.pix.pixelformat = V4L2_PIX_FMT_YUYV;
	CHECK(g_v4l2_ioctl(fd, VIDIOC_S_FMT, &fmt) == 0);
	return 0;
}

static int request_buffers(int fd, uint32_t count)
{
	struct v4l2_requestbuffers rb;

	memset(&rb, 0, sizeof(rb));
	rb.count = count;
	rb.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	rb.memory = V4L2_MEMORY_MMAP;
	CHECK(g_v4l2_ioctl(fd, VIDIOC_REQBUFS, &rb) == 0);
	CHECK(rb.count == count);
	return 0;
}

/* -------------------------------------------------------------------------
 * Concurrent lazy initialization
 * ------------------------------------------------------------------------- */

struct init_worker {
	pthread_barrier_t *barrier;
};

static void *init_thread(void *arg)
{
	struct init_worker *worker = arg;

	pthread_barrier_wait(worker->barrier);
	for (int i = 0; i < 16; i++) {
		int fd = open("/dev/null", O_RDONLY);

		THREAD_CHECK(fd >= 0);
		THREAD_CHECK(close(fd) == 0);

		fd = g_v4l2_open("/dev/null", O_RDONLY);
		THREAD_CHECK(fd >= 0);
		THREAD_CHECK(g_v4l2_close(fd) == 0);
	}
	return NULL;
}

static int run_init(void)
{
	enum { THREADS = 8 };
	pthread_t threads[THREADS];
	struct init_worker worker;
	pthread_barrier_t barrier;

	atomic_store(&g_thread_failed, false);
	CHECK(pthread_barrier_init(&barrier, NULL, THREADS) == 0);
	worker.barrier = &barrier;
	for (int i = 0; i < THREADS; i++)
		CHECK(pthread_create(&threads[i], NULL, init_thread,
				     &worker) == 0);
	for (int i = 0; i < THREADS; i++)
		CHECK(pthread_join(threads[i], NULL) == 0);
	CHECK(!atomic_load(&g_thread_failed));
	CHECK(pthread_barrier_destroy(&barrier) == 0);
	return 0;
}

/* -------------------------------------------------------------------------
 * Thread-local synthetic dirent storage (GC570D has video60 and video61)
 * ------------------------------------------------------------------------- */

struct dirent_worker {
	pthread_barrier_t *after_open;
	pthread_barrier_t *after_first;
	pthread_barrier_t *after_second;
	bool second_port;
	struct dirent *saved;
};

static struct dirent *find_name(DIR *dir, const char *name)
{
	for (int i = 0; i < 100000; i++) {
		struct dirent *ent = readdir(dir);

		if (!ent)
			return NULL;
		if (strcmp(ent->d_name, name) == 0)
			return ent;
	}
	return NULL;
}

static void *dirent_thread(void *arg)
{
	struct dirent_worker *worker = arg;
	DIR *dir = opendir("/dev");
	struct dirent *ent;

	THREAD_CHECK(dir != NULL);
	pthread_barrier_wait(worker->after_open);
	ent = find_name(dir, "video60");
	THREAD_CHECK(ent != NULL);
	if (!worker->second_port)
		worker->saved = ent;
	pthread_barrier_wait(worker->after_first);
	if (worker->second_port) {
		ent = find_name(dir, "video61");
		THREAD_CHECK(ent != NULL);
		worker->saved = ent;
	}
	pthread_barrier_wait(worker->after_second);
	THREAD_CHECK(closedir(dir) == 0);
	return NULL;
}

static int run_dirent(void)
{
	pthread_t threads[2];
	struct dirent_worker workers[2];
	pthread_barrier_t after_open;
	pthread_barrier_t after_first;
	pthread_barrier_t after_second;

	atomic_store(&g_thread_failed, false);
	CHECK(pthread_barrier_init(&after_open, NULL, 2) == 0);
	CHECK(pthread_barrier_init(&after_first, NULL, 2) == 0);
	CHECK(pthread_barrier_init(&after_second, NULL, 2) == 0);
	for (int i = 0; i < 2; i++) {
		workers[i].after_open = &after_open;
		workers[i].after_first = &after_first;
		workers[i].after_second = &after_second;
		workers[i].second_port = i != 0;
		workers[i].saved = NULL;
		CHECK(pthread_create(&threads[i], NULL, dirent_thread,
				     &workers[i]) == 0);
	}
	for (int i = 0; i < 2; i++)
		CHECK(pthread_join(threads[i], NULL) == 0);
	CHECK(!atomic_load(&g_thread_failed));
	CHECK(workers[0].saved != NULL);
	CHECK(workers[1].saved != NULL);
	CHECK(workers[0].saved != workers[1].saved);
	CHECK(strcmp(workers[0].saved->d_name, "video60") == 0);
	CHECK(strcmp(workers[1].saved->d_name, "video61") == 0);
	CHECK(pthread_barrier_destroy(&after_open) == 0);
	CHECK(pthread_barrier_destroy(&after_first) == 0);
	CHECK(pthread_barrier_destroy(&after_second) == 0);
	return 0;
}

/* -------------------------------------------------------------------------
 * GC573 + GC570D / HWSUHD + GC570D co-load with isolated mmap_base ranges
 * ------------------------------------------------------------------------- */

static int query_cookie(int fd, uint32_t index, uint32_t *cookie,
			uint32_t *length)
{
	struct v4l2_buffer buf;

	memset(&buf, 0, sizeof(buf));
	buf.index = index;
	buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	buf.memory = V4L2_MEMORY_MMAP;
	CHECK(g_v4l2_ioctl(fd, VIDIOC_QUERYBUF, &buf) == 0);
	*cookie = buf.m.offset;
	*length = buf.length;
	return 0;
}

static int check_driver(int fd, const char *driver)
{
	struct v4l2_capability cap;

	memset(&cap, 0, sizeof(cap));
	CHECK(g_v4l2_ioctl(fd, VIDIOC_QUERYCAP, &cap) == 0);
	CHECK(strcmp((char *)cap.driver, driver) == 0);
	return 0;
}

static int run_coload(const char *peer)
{
	const bool use_hwsuhd = peer != NULL && strcmp(peer, "hwsuhd") == 0;
	const char *peer_node = use_hwsuhd ? TEST_HWSUHD_NODE : TEST_GC573_NODE;
	const char *peer_driver = use_hwsuhd ? "hwsuhd-user" : "gc573-user";
	const uint32_t peer_base =
		use_hwsuhd ? TEST_HWSUHD_BASE : TEST_GC573_BASE;
	const uint8_t pattern_a = 0xa5;
	const uint8_t pattern_b = 0x5a;
	uint32_t cookie_a;
	uint32_t cookie_b;
	uint32_t len_a;
	uint32_t len_b;
	uint8_t *map_a;
	uint8_t *map_b;
	int fd_a;
	int fd_b;
	int fd_b2;

	fd_a = g_v4l2_open(peer_node, O_RDWR);
	fd_b = g_v4l2_open(TEST_GC570D_NODE, O_RDWR);
	fd_b2 = g_v4l2_open(TEST_GC570D_NODE2, O_RDWR);
	CHECK(fd_a >= 0 && fd_b >= 0 && fd_b2 >= 0);
	CHECK(fd_a != fd_b && fd_a != fd_b2 && fd_b != fd_b2);
	CHECK(check_driver(fd_a, peer_driver) == 0);
	CHECK(check_driver(fd_b, "gc570d-user") == 0);
	CHECK(check_driver(fd_b2, "gc570d-user") == 0);
	CHECK(set_format(fd_a, 640, 360) == 0);
	CHECK(set_format(fd_b, 640, 360) == 0);
	CHECK(set_format(fd_b2, 640, 360) == 0);
	CHECK(request_buffers(fd_a, 3) == 0);
	CHECK(request_buffers(fd_b, 3) == 0);
	CHECK(request_buffers(fd_b2, 2) == 0);

	CHECK(query_cookie(fd_a, 0, &cookie_a, &len_a) == 0);
	CHECK(cookie_a == peer_base);
	CHECK(query_cookie(fd_b, 0, &cookie_b, &len_b) == 0);
	CHECK(cookie_b == TEST_GC570D_BASE);

	if (!use_hwsuhd) {
		/* GC573 and GC570D use disjoint mmap_base ranges even across buffers. */
		CHECK(query_cookie(fd_a, 1, &cookie_a, &len_a) == 0);
		CHECK(query_cookie(fd_b, 2, &cookie_b, &len_b) == 0);
		CHECK(cookie_a == peer_base + 0x02000000U);
		CHECK(cookie_b == TEST_GC570D_BASE + 2U * 0x00800000U);
		CHECK(cookie_a != cookie_b);
	} else {
		CHECK(query_cookie(fd_a, 1, &cookie_a, &len_a) == 0);
		CHECK(query_cookie(fd_b, 1, &cookie_b, &len_b) == 0);
		CHECK(cookie_a == peer_base + 0x02000000U);
		CHECK(cookie_b == TEST_GC570D_BASE + 0x00800000U);
		CHECK(cookie_a != cookie_b);
	}

	errno = 0;
	CHECK(g_v4l2_mmap(NULL, len_a, PROT_READ | PROT_WRITE, MAP_SHARED,
			  fd_a, (int64_t)peer_base + 1) == MAP_FAILED);
	CHECK(errno == EINVAL);

	map_a = g_v4l2_mmap(NULL, len_a, PROT_READ | PROT_WRITE, MAP_SHARED,
			    fd_a, cookie_a);
	CHECK(map_a != MAP_FAILED);
	map_b = g_v4l2_mmap(NULL, len_b, PROT_READ | PROT_WRITE, MAP_SHARED,
			    fd_b, cookie_b);
	CHECK(map_b != MAP_FAILED);
	CHECK(map_a != map_b);

	memset(map_a, pattern_a, 4096);
	memset(map_b, pattern_b, 4096);
	for (size_t i = 0; i < 4096; i++) {
		CHECK(map_a[i] == pattern_a);
		CHECK(map_b[i] == pattern_b);
	}

	CHECK(g_v4l2_close(fd_a) == 0);
	for (size_t i = 0; i < 4096; i++)
		CHECK(map_b[i] == pattern_b);
	CHECK(query_cookie(fd_b, 0, &cookie_b, &len_b) == 0);
	CHECK(cookie_b == TEST_GC570D_BASE);
	CHECK(g_v4l2_munmap(map_b, len_b) == 0);
	CHECK(g_v4l2_close(fd_b2) == 0);
	CHECK(g_v4l2_close(fd_b) == 0);
	return 0;
}

/* -------------------------------------------------------------------------
 * v4l2_dup table exhaustion must not leak the pre-created descriptor
 * ------------------------------------------------------------------------- */

static int run_dup(void)
{
	enum { HANDLE_LIMIT = 64 };
	int fds[HANDLE_LIMIT];
	int baseline;
	int fd;
	int dupfd;

	baseline = count_open_fds();
	fd = g_v4l2_open(TEST_GC573_NODE, O_RDWR);
	CHECK(fd >= 0);
	dupfd = g_v4l2_dup(fd);
	CHECK(dupfd >= 0);
	CHECK(g_v4l2_close(dupfd) == 0);
	CHECK(g_v4l2_close(fd) == 0);
	CHECK(count_open_fds() == baseline);

	for (int i = 0; i < HANDLE_LIMIT; i++) {
		fds[i] = g_v4l2_open(TEST_GC573_NODE, O_RDWR);
		CHECK(fds[i] >= 0);
	}
	CHECK(count_open_fds() == baseline + HANDLE_LIMIT);

	errno = 0;
	CHECK(g_v4l2_dup(fds[0]) == -1);
	CHECK(errno == EMFILE);
	CHECK(count_open_fds() == baseline + HANDLE_LIMIT);

	for (int i = 0; i < HANDLE_LIMIT; i++)
		CHECK(g_v4l2_close(fds[i]) == 0);
	CHECK(count_open_fds() == baseline);
	return 0;
}

/* -------------------------------------------------------------------------
 * Live frame-store + QUERYCAP regression (deadlock on interposed fstat)
 * ------------------------------------------------------------------------- */

static struct everlive_framestore *g_fs_gc573;
static struct everlive_framestore *g_fs_gc570d;
static struct everlive_framestore *g_fs_hwsuhd;
static const char *g_shm_gc573 = TEST_GC573_SHM;
static const char *g_shm_gc570d = TEST_GC570D_SHM;
static const char *g_shm_hwsuhd = TEST_HWSUHD_SHM;
static volatile sig_atomic_t g_created_gc573;
static volatile sig_atomic_t g_created_gc570d;
static volatile sig_atomic_t g_created_hwsuhd;

static const char *resolve_test_shm(const char *env_key, const char *fallback)
{
	const char *val = getenv(env_key);

	if (val && val[0] == '/' && strlen(val) >= 2 && strchr(val + 1, '/') == NULL)
		return val;
	return fallback;
}

static void framestore_cleanup(void)
{
	if (g_fs_gc573) {
		everlive_framestore_destroy(g_fs_gc573);
		g_fs_gc573 = NULL;
	}
	if (g_fs_gc570d) {
		everlive_framestore_destroy(g_fs_gc570d);
		g_fs_gc570d = NULL;
	}
	if (g_fs_hwsuhd) {
		everlive_framestore_destroy(g_fs_hwsuhd);
		g_fs_hwsuhd = NULL;
	}
	if (g_created_gc573) {
		shm_unlink(g_shm_gc573);
		g_created_gc573 = 0;
	}
	if (g_created_gc570d) {
		shm_unlink(g_shm_gc570d);
		g_created_gc570d = 0;
	}
	if (g_created_hwsuhd) {
		shm_unlink(g_shm_hwsuhd);
		g_created_hwsuhd = 0;
	}
}

/*
 * Clean /dev/shm even when the regression deadlocks: shm_unlink() is
 * async-signal-safe and does not take the shim mutex.
 */
static void framestore_alarm(int sig)
{
	static const char msg[] =
		"FAIL: v4l2 framestore test timed out (possible deadlock)\n";

	(void)sig;
	if (g_created_gc573)
		shm_unlink(g_shm_gc573); // NOLINT(bugprone-signal-handler, cert-msc54-cpp, cert-sig30-c) -- P2-3 / #103: timeout path, best-effort.
	if (g_created_gc570d)
		shm_unlink(g_shm_gc570d); // NOLINT(bugprone-signal-handler, cert-msc54-cpp, cert-sig30-c) -- P2-3 / #103: timeout path, best-effort.
	if (g_created_hwsuhd)
		shm_unlink(g_shm_hwsuhd); // NOLINT(bugprone-signal-handler, cert-msc54-cpp, cert-sig30-c) -- P2-3 / #103: timeout path, best-effort.
	if (write(STDERR_FILENO, msg, sizeof(msg) - 1) < 0) {
		/* Best-effort timeout diagnostic before _exit(124). */
	}
	_exit(124);
}

static int create_test_store(const char *name, const char *bdf,
			     struct everlive_framestore **out)
{
	struct everlive_framestore_config cfg;

	memset(&cfg, 0, sizeof(cfg));
	cfg.name = name;
	cfg.pci_bdf = bdf;
	cfg.port_count = 2;
	cfg.slot_count = 3;
	cfg.frame_stride = 1920U * 1080U * 2U;

	*out = everlive_framestore_create(&cfg);
	CHECK(*out != NULL);
	return 0;
}

static int64_t monotonic_ns(void)
{
	struct timespec ts;

	CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
	return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
}

static int check_querycap_bdf(int fd, const char *expected)
{
	struct v4l2_capability cap;

	memset(&cap, 0, sizeof(cap));
	CHECK(g_v4l2_ioctl(fd, VIDIOC_QUERYCAP, &cap) == 0);
	CHECK(strcmp((char *)cap.bus_info, expected) == 0);
	return 0;
}

static int set_pacing(int fd)
{
	struct v4l2_streamparm parm;

	memset(&parm, 0, sizeof(parm));
	parm.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	parm.parm.capture.timeperframe.numerator = 1;
	parm.parm.capture.timeperframe.denominator = 1;
	CHECK(g_v4l2_ioctl(fd, VIDIOC_S_PARM, &parm) == 0);
	return 0;
}

static int queue_buffer(int fd, uint32_t index)
{
	struct v4l2_buffer buf;

	memset(&buf, 0, sizeof(buf));
	buf.index = index;
	buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	buf.memory = V4L2_MEMORY_MMAP;
	CHECK(g_v4l2_ioctl(fd, VIDIOC_QBUF, &buf) == 0);
	return 0;
}

static int run_live_node(const char *node, const char *expected_bdf)
{
	struct v4l2_buffer buf;
	uint8_t *frame;
	int64_t started;
	int64_t elapsed;
	int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	int fd;

	/* O_NONBLOCK must reach everlive_v4l2_open_virtual() for DQBUF. */
	fd = g_v4l2_open(node, O_RDWR | O_NONBLOCK);
	CHECK(fd >= 0);

	/* The old shim deadlocked here while the frame store was attached. */
	CHECK(check_querycap_bdf(fd, expected_bdf) == 0);
	CHECK(set_format(fd, TEST_FRAME_W, TEST_FRAME_H) == 0);
	/* 1 s interval keeps the second non-blocking DQBUF deterministic. */
	CHECK(set_pacing(fd) == 0);
	CHECK(request_buffers(fd, 2) == 0);
	CHECK(queue_buffer(fd, 0) == 0);
	CHECK(g_v4l2_ioctl(fd, VIDIOC_STREAMON, &type) == 0);

	/* Let the timerfd arm so the first dequeue observes a ready frame. */
	usleep(30000);

	memset(&buf, 0, sizeof(buf));
	buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	buf.memory = V4L2_MEMORY_MMAP;
	CHECK(g_v4l2_ioctl(fd, VIDIOC_DQBUF, &buf) == 0);
	CHECK(buf.index == 0);

	CHECK(queue_buffer(fd, 0) == 0);

	/* No frame tick is pending; a non-blocking DQBUF must not sleep. */
	errno = 0;
	started = monotonic_ns();
	CHECK(g_v4l2_ioctl(fd, VIDIOC_DQBUF, &buf) == -1);
	elapsed = monotonic_ns() - started;
	CHECK(errno == EAGAIN);
	CHECK(elapsed < 100000000LL);

	/* Plain read() is interposed and must return one complete frame. */
	frame = malloc(TEST_FRAME_BYTES);
	CHECK(frame != NULL);
	memset(frame, 0xaa, TEST_FRAME_BYTES);
	{
		ssize_t nread = read(fd, frame, TEST_FRAME_BYTES);
		free(frame);
		CHECK(nread == (ssize_t)TEST_FRAME_BYTES);
	}

	CHECK(g_v4l2_ioctl(fd, VIDIOC_STREAMOFF, &type) == 0);
	CHECK(g_v4l2_close(fd) == 0);
	return 0;
}

static int run_concurrent_live_pair(const char *node_a, const char *bdf_a,
				    const char *node_b, const char *bdf_b)
{
	struct v4l2_buffer buf;
	int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	int fd_a;
	int fd_b;

	fd_a = g_v4l2_open(node_a, O_RDWR | O_NONBLOCK);
	fd_b = g_v4l2_open(node_b, O_RDWR | O_NONBLOCK);
	CHECK(fd_a >= 0 && fd_b >= 0 && fd_a != fd_b);

	CHECK(check_querycap_bdf(fd_a, bdf_a) == 0);
	CHECK(check_querycap_bdf(fd_b, bdf_b) == 0);
	CHECK(set_format(fd_a, TEST_FRAME_W, TEST_FRAME_H) == 0);
	CHECK(set_format(fd_b, TEST_FRAME_W, TEST_FRAME_H) == 0);
	CHECK(set_pacing(fd_a) == 0);
	CHECK(set_pacing(fd_b) == 0);
	CHECK(request_buffers(fd_a, 2) == 0);
	CHECK(request_buffers(fd_b, 2) == 0);
	CHECK(queue_buffer(fd_a, 0) == 0);
	CHECK(queue_buffer(fd_b, 0) == 0);
	CHECK(g_v4l2_ioctl(fd_a, VIDIOC_STREAMON, &type) == 0);
	CHECK(g_v4l2_ioctl(fd_b, VIDIOC_STREAMON, &type) == 0);

	usleep(30000);

	memset(&buf, 0, sizeof(buf));
	buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	buf.memory = V4L2_MEMORY_MMAP;
	CHECK(g_v4l2_ioctl(fd_a, VIDIOC_DQBUF, &buf) == 0);

	memset(&buf, 0, sizeof(buf));
	buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	buf.memory = V4L2_MEMORY_MMAP;
	CHECK(g_v4l2_ioctl(fd_b, VIDIOC_DQBUF, &buf) == 0);

	CHECK(g_v4l2_ioctl(fd_a, VIDIOC_STREAMOFF, &type) == 0);
	CHECK(g_v4l2_ioctl(fd_b, VIDIOC_STREAMOFF, &type) == 0);
	CHECK(g_v4l2_close(fd_a) == 0);
	CHECK(g_v4l2_close(fd_b) == 0);
	return 0;
}

static int run_framestore(const char *target)
{
	bool want_gc573;
	bool want_gc570d;
	bool want_hwsuhd;

	CHECK(target != NULL);
	want_gc573 = strstr(target, "gc573") != NULL;
	want_gc570d = strstr(target, "gc570d") != NULL;
	want_hwsuhd = strstr(target, "hwsuhd") != NULL;
	CHECK(want_gc573 || want_gc570d || want_hwsuhd);

	g_shm_gc573 = resolve_test_shm("EVERLIVE_SHM_GC573", TEST_GC573_SHM);
	g_shm_gc570d = resolve_test_shm("EVERLIVE_SHM_GC570D", TEST_GC570D_SHM);
	g_shm_hwsuhd = resolve_test_shm("EVERLIVE_SHM_HWSUHD", TEST_HWSUHD_SHM);

	/* Register cleanup before anything can fail so /dev/shm stays clean. */
	CHECK(atexit(framestore_cleanup) == 0);
	CHECK(signal(SIGALRM, framestore_alarm) != SIG_ERR);
	alarm(5);

	if (want_gc573) {
		g_created_gc573 = 1;
		CHECK(create_test_store(g_shm_gc573, TEST_GC573_BDF,
					&g_fs_gc573) == 0);
	}
	if (want_gc570d) {
		g_created_gc570d = 1;
		CHECK(create_test_store(g_shm_gc570d, TEST_GC570D_BDF,
					&g_fs_gc570d) == 0);
	}
	if (want_hwsuhd) {
		g_created_hwsuhd = 1;
		CHECK(create_test_store(g_shm_hwsuhd, TEST_HWSUHD_BDF,
					&g_fs_hwsuhd) == 0);
	}

	if (want_gc573) {
		CHECK(run_live_node(TEST_GC573_NODE,
				    "PCI:" TEST_GC573_BDF) == 0);
	}
	if (want_gc570d) {
		CHECK(run_live_node(TEST_GC570D_NODE,
				    "PCI:" TEST_GC570D_BDF "-hdmi1") == 0);
		CHECK(run_live_node(TEST_GC570D_NODE2,
				    "PCI:" TEST_GC570D_BDF "-hdmi2") == 0);
	}
	if (want_hwsuhd) {
		CHECK(run_live_node(TEST_HWSUHD_NODE,
				    "PCI:" TEST_HWSUHD_BDF) == 0);
	}
	if (want_gc570d && want_gc573) {
		CHECK(run_concurrent_live_pair(
			      TEST_GC570D_NODE, "PCI:" TEST_GC570D_BDF "-hdmi1",
			      TEST_GC573_NODE, "PCI:" TEST_GC573_BDF) == 0);
	}
	if (want_gc570d && want_hwsuhd) {
		CHECK(run_concurrent_live_pair(
			      TEST_GC570D_NODE, "PCI:" TEST_GC570D_BDF "-hdmi1",
			      TEST_HWSUHD_NODE, "PCI:" TEST_HWSUHD_BDF) == 0);
	}

	alarm(0);
	return 0;
}

int main(int argc, char **argv)
{
	const char *mode = argc > 1 ? argv[1] : "";

	if (resolve_v4l2() != 0)
		return EXIT_FAILURE;
	if (strcmp(mode, "init") == 0)
		return run_init() == 0 ? EXIT_SUCCESS : EXIT_FAILURE;
	if (strcmp(mode, "dirent") == 0)
		return run_dirent() == 0 ? EXIT_SUCCESS : EXIT_FAILURE;
	if (strcmp(mode, "coload") == 0)
		return run_coload(argc > 2 ? argv[2] : "gc573") == 0 ?
		       EXIT_SUCCESS : EXIT_FAILURE;
	if (strcmp(mode, "dup") == 0)
		return run_dup() == 0 ? EXIT_SUCCESS : EXIT_FAILURE;
	if (strcmp(mode, "framestore") == 0)
		return run_framestore(argc > 2 ? argv[2] : "gc573") == 0 ?
		       EXIT_SUCCESS : EXIT_FAILURE;

	fprintf(stderr,
		"usage: %s init|dirent|coload|dup|framestore [gc573|gc570d|hwsuhd|gc573:gc570d|gc570d:hwsuhd]\n",
		argv[0]);
	return EXIT_FAILURE;
}
