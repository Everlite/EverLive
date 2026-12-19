// SPDX-License-Identifier: GPL-2.0-only
/*
 * everlive_framestore.c — Lock-free shared-memory frame store for EverLive
 *
 * Layout (all fields little-endian/native, same ABI on publisher/consumer):
 *
 *   header
 *   port 0 slot 0 payload
 *   port 0 slot 1 payload
 *   ...
 *   port 1 slot 0 payload
 *   ...
 *
 * The payload offset is 64-byte aligned.  The header layout is private to
 * this translation unit; callers use the opaque handle and frame view.
 */

#include "everlive_framestore.h"
#include "everlive_card.h"

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define FRAMESTORE_NAME_MAX	64U
#define FRAMESTORE_ALIGN	64U
#define FRAMESTORE_READ_RETRIES	16U

#ifndef AT_EMPTY_PATH
#define AT_EMPTY_PATH 0x1000
#endif

/*
 * The frame store is linked into the LD_PRELOAD shim, where mmap(), munmap(),
 * close() and fstat() are interposed and may take the shim's own lock.  Use
 * raw syscalls for the store's private metadata operations so creating,
 * attaching or destroying a store from inside an ioctl handler can never
 * recurse into that lock.
 */
static void *fs_mmap(void *addr, size_t length, int prot, int flags,
		     int fd, off_t offset)
{
#if defined(SYS_mmap)
	return (void *)syscall(SYS_mmap, addr, length, prot, flags, fd, offset);
#elif defined(SYS_mmap2)
	return (void *)syscall(SYS_mmap2, addr, length, prot, flags, fd,
			       (unsigned long)(offset / 4096));
#else
#error "everlive_framestore requires SYS_mmap or SYS_mmap2"
#endif
}

static int fs_munmap(void *addr, size_t length)
{
	return (int)syscall(SYS_munmap, addr, length);
}

static int fs_close(int fd)
{
	return (int)syscall(SYS_close, fd);
}

/*
 * Raw fstat is required for the same reason as fs_mmap()/fs_close(): the
 * LD_PRELOAD shim interposes fstat() and takes its own global lock, so calling
 * it from a framestore helper invoked under that lock deadlocks.
 *
 * ABI caveat: the kernel's struct stat layout is not always identical to the
 * 32-bit glibc struct stat (st_ino/st_size fields change width).  EverLive is
 * built for 64-bit Linux where the layouts match; a 32-bit port must use the
 * fstat64/fstatat64 syscalls instead.
 */
static int fs_fstat(int fd, struct stat *st)
{
#if defined(SYS_fstat)
	return (int)syscall(SYS_fstat, fd, st);
#elif defined(SYS_newfstatat)
	return (int)syscall(SYS_newfstatat, fd, "", st, AT_EMPTY_PATH);
#else
	errno = ENOSYS;
	return -1;
#endif
}

struct everlive_framestore_port {
	uint64_t seq;
	uint64_t timestamp_ns;
	uint32_t width;
	uint32_t height;
	uint32_t no_signal;
	uint32_t streaming;
	uint32_t frame_bytes;
	uint32_t write_idx;
	uint32_t ready_idx;
	uint32_t read_idx;
	uint32_t reserved;
};

struct everlive_framestore_header {
	uint32_t magic;
	uint32_t version;
	uint32_t port_count;
	uint32_t slot_count;
	uint32_t frame_stride;
	uint32_t creator_uid;
	char pci_bdf[32];
	uint32_t publisher_pid;
	uint32_t reserved1;
	uint64_t heartbeat_ns;
	struct everlive_framestore_port ports[EVERLIVE_FRAMESTORE_MAX_PORTS];
};

struct everlive_framestore {
	void *map;
	size_t map_size;
	size_t payload_offset;
	int fd;
	bool owner;
	char name[FRAMESTORE_NAME_MAX];
};

static size_t align_up(size_t value, size_t alignment)
{
	return (value + alignment - 1U) & ~(alignment - 1U);
}

static uint64_t monotonic_now_ns(void)
{
	struct timespec ts;

	if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0)
		return 0;

	return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static void sleep_us(unsigned int usec)
{
	struct timespec ts = {
		.tv_sec = (time_t)(usec / 1000000U),
		.tv_nsec = (long)(usec % 1000000U) * 1000L,
	};

	nanosleep(&ts, NULL);
}

static bool calc_layout(size_t *payload_offset, size_t *region_size,
			uint32_t port_count, uint32_t slot_count,
			uint32_t frame_stride)
{
	size_t offset;
	size_t frames;
	size_t payload;

	if (!payload_offset || !region_size || port_count == 0 ||
	    port_count > EVERLIVE_FRAMESTORE_MAX_PORTS || slot_count < 2 ||
	    slot_count > EVERLIVE_FRAMESTORE_MAX_SLOTS || frame_stride == 0)
		return false;

	if ((size_t)port_count > SIZE_MAX / (size_t)slot_count)
		return false;
	frames = (size_t)port_count * (size_t)slot_count;
	if (frames > SIZE_MAX / (size_t)frame_stride)
		return false;
	payload = frames * (size_t)frame_stride;

	offset = align_up(sizeof(struct everlive_framestore_header),
			  FRAMESTORE_ALIGN);
	if (offset > SIZE_MAX - payload)
		return false;

	*payload_offset = offset;
	*region_size = offset + payload;
	return true;
}

static bool validate_header(const struct everlive_framestore_header *hdr,
			    size_t object_size, size_t *payload_offset,
			    size_t *region_size)
{
	size_t offset;
	size_t region;

	if (!hdr || !payload_offset || !region_size)
		return false;
	if (hdr->magic != EVERLIVE_FRAMESTORE_MAGIC)
		return false;
	if (hdr->version != EVERLIVE_FRAMESTORE_VERSION) {
		fprintf(stderr,
			"[everlive-framestore] stale shared memory; restart the engine\n");
		errno = EPROTO;
		return false;
	}
	if (hdr->creator_uid != (uint32_t)geteuid()) {
		errno = EPERM;
		return false;
	}
	if (hdr->port_count == 0 ||
	    hdr->port_count > EVERLIVE_FRAMESTORE_MAX_PORTS ||
	    hdr->slot_count < 2 ||
	    hdr->slot_count > EVERLIVE_FRAMESTORE_MAX_SLOTS)
		return false;
	if (hdr->frame_stride == 0 ||
	    (hdr->frame_stride % FRAMESTORE_ALIGN) != 0)
		return false;

	if (!calc_layout(&offset, &region, hdr->port_count, hdr->slot_count,
			 hdr->frame_stride))
		return false;
	if (object_size < region)
		return false;

	*payload_offset = offset;
	*region_size = region;
	return true;
}

static uint8_t *port_base(struct everlive_framestore *fs,
			  struct everlive_framestore_header *hdr,
			  unsigned int port, uint32_t slot)
{
	return (uint8_t *)fs->map + fs->payload_offset +
	       ((size_t)port * hdr->slot_count + slot) * hdr->frame_stride;
}

/*
 * The payload is a seqlock: the producer deliberately writes it while readers
 * may still be copying the previous publication, and readers discard a frame
 * when the sequence changes.  That is a benign, intentional data race, but
 * TSan cannot model it and would report the payload copy.  Keep only that
 * single shared write out of TSan; correctness is covered by the
 * alternating-geometry stress test.  All metadata still uses atomic builtins.
 *
 * The diagnostic copy is byte-at-a-time because TSan's memcpy interceptor
 * records accesses even inside a no_sanitize function.  Production builds keep
 * the fast memcpy path.
 */
#if defined(__SANITIZE_THREAD__)
#define EVERLIVE_FRAMESTORE_TSAN 1
#elif defined(__has_feature)
#if __has_feature(thread_sanitizer)
#define EVERLIVE_FRAMESTORE_TSAN 1
#endif
#endif

#ifdef EVERLIVE_FRAMESTORE_TSAN
__attribute__((no_sanitize("thread")))
static void copy_payload(void *dst, const void *src, size_t bytes)
{
	volatile uint8_t *d = dst;
	const volatile uint8_t *s = src;

	for (size_t i = 0; i < bytes; i++)
		d[i] = s[i];
}
#else
static void copy_payload(void *dst, const void *src, size_t bytes)
{
	memcpy(dst, src, bytes);
}
#endif

static bool frame_is_consistent(uint32_t width, uint32_t height,
				uint32_t frame_bytes, uint32_t frame_stride)
{
	uint64_t expected;

	if (width == 0 || height == 0 || frame_bytes == 0)
		return false;
	if (frame_bytes > frame_stride)
		return false;

	/* YUY2 has two bytes per pixel; reject geometry that cannot fit. */
	if ((uint64_t)width * (uint64_t)height > (uint64_t)UINT32_MAX / 2ULL)
		return false;
	expected = (uint64_t)width * (uint64_t)height * 2ULL;
	return expected == frame_bytes;
}

struct everlive_framestore *
everlive_framestore_create(const struct everlive_framestore_config *cfg)
{
	struct everlive_framestore *fs;
	struct everlive_framestore_header *hdr;
	struct stat st;
	size_t payload_offset;
	size_t region_size;
	uint32_t frame_stride;
	int fd = -1;
	void *map = MAP_FAILED;

	if (!cfg || !cfg->name || cfg->name[0] != '/' ||
	    strlen(cfg->name) >= FRAMESTORE_NAME_MAX)
		return NULL;

	if (cfg->frame_stride == 0 ||
	    cfg->frame_stride > UINT32_MAX - (FRAMESTORE_ALIGN - 1U))
		return NULL;
	frame_stride = (uint32_t)align_up(cfg->frame_stride, FRAMESTORE_ALIGN);

	if (!calc_layout(&payload_offset, &region_size, cfg->port_count,
			 cfg->slot_count, frame_stride))
		return NULL;

	fd = shm_open(cfg->name, O_CREAT | O_RDWR, 0600);
	if (fd < 0)
		return NULL;

	/*
	 * A different user may pre-create an object in /dev/shm.  Refuse it
	 * before changing its mode; only a regular object owned by this engine
	 * may be reused.
	 */
	if (fs_fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) ||
	    st.st_uid != geteuid())
		goto fail;

	if (fchmod(fd, 0600) != 0)
		goto fail;

	if (fs_fstat(fd, &st) != 0 || (st.st_mode & 07777) != 0600)
		goto fail;

	if (ftruncate(fd, (off_t)region_size) != 0)
		goto fail;

	map = fs_mmap(NULL, region_size, PROT_READ | PROT_WRITE, MAP_SHARED,
		      fd, 0);
	if (map == MAP_FAILED)
		goto fail;

	if (fs_fstat(fd, &st) != 0 || st.st_size < (off_t)region_size) {
		fs_munmap(map, region_size);
		map = MAP_FAILED;
		goto fail;
	}

	fs = calloc(1, sizeof(*fs));
	if (!fs) {
		fs_munmap(map, region_size);
		map = MAP_FAILED;
		goto fail;
	}

	memset(map, 0, region_size);

	hdr = map;
	hdr->magic = EVERLIVE_FRAMESTORE_MAGIC;
	hdr->version = EVERLIVE_FRAMESTORE_VERSION;
	hdr->port_count = (uint32_t)cfg->port_count;
	hdr->slot_count = (uint32_t)cfg->slot_count;
	hdr->frame_stride = frame_stride;
	hdr->creator_uid = (uint32_t)geteuid();
	hdr->publisher_pid = (uint32_t)getpid();
	/* A heartbeat of zero means "no frame published yet". */
	hdr->heartbeat_ns = 0;
	if (cfg->pci_bdf)
		snprintf(hdr->pci_bdf, sizeof(hdr->pci_bdf), "%s",
			 cfg->pci_bdf);

	for (uint32_t p = 0; p < hdr->port_count; p++) {
		hdr->ports[p].no_signal = 1;
		hdr->ports[p].write_idx = 0;
		hdr->ports[p].ready_idx = 0;
		hdr->ports[p].read_idx = 0;
	}

	fs->map = map;
	fs->map_size = region_size;
	fs->payload_offset = payload_offset;
	fs->fd = fd;
	fs->owner = true;
	snprintf(fs->name, sizeof(fs->name), "%s", cfg->name);
	return fs;

fail:
	if (map != MAP_FAILED)
		fs_munmap(map, region_size);
	if (fd >= 0)
		fs_close(fd);
	return NULL;
}

struct everlive_framestore *everlive_framestore_attach(const char *name)
{
	struct everlive_framestore *fs;
	struct everlive_framestore_header *hdr;
	struct stat st;
	size_t payload_offset;
	size_t region_size;
	size_t header_map_size;
	void *header_map;
	void *map;
	int fd;

	if (!name || name[0] != '/' || strlen(name) >= FRAMESTORE_NAME_MAX)
		return NULL;

	fd = shm_open(name, O_RDONLY, 0);
	if (fd < 0)
		return NULL;

	if (fs_fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) ||
	    st.st_uid != geteuid() || (st.st_mode & 07777) != 0600 ||
	    st.st_size < (off_t)sizeof(*hdr)) {
		fs_close(fd);
		return NULL;
	}

	header_map_size = sizeof(*hdr);
	header_map = fs_mmap(NULL, header_map_size, PROT_READ, MAP_SHARED, fd, 0);
	if (header_map == MAP_FAILED) {
		fs_close(fd);
		return NULL;
	}

	hdr = header_map;
	if (!validate_header(hdr, (size_t)st.st_size, &payload_offset,
			     &region_size)) {
		fs_munmap(header_map, header_map_size);
		fs_close(fd);
		return NULL;
	}

	fs_munmap(header_map, header_map_size);

	map = fs_mmap(NULL, region_size, PROT_READ, MAP_SHARED, fd, 0);
	if (map == MAP_FAILED) {
		fs_close(fd);
		return NULL;
	}

	fs = calloc(1, sizeof(*fs));
	if (!fs) {
		fs_munmap(map, region_size);
		fs_close(fd);
		return NULL;
	}

	fs->map = map;
	fs->map_size = region_size;
	fs->payload_offset = payload_offset;
	fs->fd = -1;
	fs->owner = false;
	snprintf(fs->name, sizeof(fs->name), "%s", name);

	fs_close(fd);
	return fs;
}

void everlive_framestore_destroy(struct everlive_framestore *fs)
{
	struct stat created = { 0 };
	struct stat current = { 0 };
	bool ours = false;
	int probe;

	if (!fs)
		return;

	if (fs->owner && fs->fd >= 0) {
		probe = shm_open(fs->name, O_RDONLY, 0);
		if (probe >= 0) {
			if (fs_fstat(fs->fd, &created) == 0 &&
			    fs_fstat(probe, &current) == 0 &&
			    created.st_dev == current.st_dev &&
			    created.st_ino == current.st_ino)
				ours = true;
			fs_close(probe);
		}
	}

	if (fs->map && fs->map_size)
		fs_munmap(fs->map, fs->map_size);
	if (fs->fd >= 0)
		fs_close(fs->fd);
	if (fs->owner && ours)
		shm_unlink(fs->name);

	free(fs);
}

const char *everlive_framestore_bdf(const struct everlive_framestore *fs)
{
	const struct everlive_framestore_header *hdr;

	if (!fs || !fs->map)
		return NULL;
	hdr = fs->map;
	return hdr->pci_bdf;
}

unsigned int everlive_framestore_port_count(const struct everlive_framestore *fs)
{
	const struct everlive_framestore_header *hdr;

	if (!fs || !fs->map)
		return 0;
	hdr = fs->map;
	return hdr->port_count;
}

unsigned int everlive_framestore_slot_count(const struct everlive_framestore *fs)
{
	const struct everlive_framestore_header *hdr;

	if (!fs || !fs->map)
		return 0;
	hdr = fs->map;
	return hdr->slot_count;
}

unsigned int everlive_framestore_frame_stride(const struct everlive_framestore *fs)
{
	const struct everlive_framestore_header *hdr;

	if (!fs || !fs->map)
		return 0;
	hdr = fs->map;
	return hdr->frame_stride;
}

bool everlive_framestore_publish(struct everlive_framestore *fs,
				 unsigned int port,
				 const void *frame, size_t bytes,
				 uint32_t width, uint32_t height,
				 bool no_signal, bool streaming)
{
	struct everlive_framestore_header *hdr;
	struct everlive_framestore_port *sp;
	uint32_t slot;
	uint64_t seq;
	uint64_t odd_seq;
	uint64_t now;
	uint8_t *dst;

	if (!fs || !fs->map || !frame || bytes == 0)
		return false;
	if (!fs->owner)
		return false;

	hdr = fs->map;
	if (hdr->creator_uid != (uint32_t)geteuid())
		return false;
	if (port >= hdr->port_count || bytes > hdr->frame_stride)
		return false;
	if (!frame_is_consistent(width, height, (uint32_t)bytes,
				 hdr->frame_stride))
		return false;

	sp = &hdr->ports[port];
	slot = __atomic_load_n(&sp->write_idx, __ATOMIC_RELAXED);
	if (slot >= hdr->slot_count)
		slot = 0;
	seq = __atomic_load_n(&sp->seq, __ATOMIC_RELAXED);

	/*
	 * Seqlock: publish an odd sequence before touching the payload and an
	 * even sequence only once the whole frame is visible.  A reader that
	 * observes the same even sequence before and after its copy has a
	 * consistent snapshot.
	 */
	odd_seq = (seq & 1ULL) ? seq : seq + 1ULL;
	__atomic_store_n(&sp->seq, odd_seq, __ATOMIC_RELEASE);

	dst = port_base(fs, hdr, port, slot);
	copy_payload(dst, frame, bytes);

	now = monotonic_now_ns();
	__atomic_store_n(&sp->width, width, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->height, height, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->frame_bytes, (uint32_t)bytes, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->no_signal, no_signal ? 1U : 0U,
			 __ATOMIC_RELAXED);
	__atomic_store_n(&sp->streaming, streaming ? 1U : 0U,
			 __ATOMIC_RELAXED);
	__atomic_store_n(&sp->timestamp_ns, now, __ATOMIC_RELAXED);
	__atomic_store_n(&hdr->heartbeat_ns, now, __ATOMIC_RELEASE);

	__atomic_thread_fence(__ATOMIC_RELEASE);
	__atomic_store_n(&sp->ready_idx, slot, __ATOMIC_RELEASE);
	__atomic_store_n(&sp->seq, odd_seq + 1ULL, __ATOMIC_RELEASE);
	__atomic_store_n(&sp->write_idx,
			 (slot + 1U) % hdr->slot_count, __ATOMIC_RELAXED);
	return true;
}

bool everlive_framestore_read_begin(struct everlive_framestore *fs,
				    unsigned int port,
				    struct everlive_framestore_frame *out)
{
	struct everlive_framestore_header *hdr;
	struct everlive_framestore_port *sp;
	uint32_t slot;
	unsigned int tries;

	if (!fs || !fs->map || !out)
		return false;

	hdr = fs->map;
	if (port >= hdr->port_count)
		return false;

	memset(out, 0, sizeof(*out));
	sp = &hdr->ports[port];

	for (tries = 0; tries < FRAMESTORE_READ_RETRIES; tries++) {
		uint64_t seq1;
		uint64_t seq2;
		uint32_t width;
		uint32_t height;
		uint32_t frame_bytes;
		uint32_t no_signal;
		uint32_t streaming;
		uint64_t timestamp_ns;

		seq1 = __atomic_load_n(&sp->seq, __ATOMIC_ACQUIRE);
		if (seq1 == 0)
			return false;
		if ((seq1 & 1ULL) != 0) {
			/* A publish is in progress; back off and retry. */
			sleep_us(50U);
			continue;
		}

		slot = __atomic_load_n(&sp->ready_idx, __ATOMIC_ACQUIRE);
		width = __atomic_load_n(&sp->width, __ATOMIC_ACQUIRE);
		height = __atomic_load_n(&sp->height, __ATOMIC_ACQUIRE);
		frame_bytes = __atomic_load_n(&sp->frame_bytes,
					      __ATOMIC_ACQUIRE);
		no_signal = __atomic_load_n(&sp->no_signal, __ATOMIC_ACQUIRE);
		streaming = __atomic_load_n(&sp->streaming, __ATOMIC_ACQUIRE);
		timestamp_ns = __atomic_load_n(&sp->timestamp_ns,
					       __ATOMIC_ACQUIRE);

		__atomic_thread_fence(__ATOMIC_ACQUIRE);
		seq2 = __atomic_load_n(&sp->seq, __ATOMIC_ACQUIRE);

		if (seq2 != seq1) {
			sleep_us(50U);
			continue;
		}
		if (slot >= hdr->slot_count ||
		    !frame_is_consistent(width, height, frame_bytes,
					 hdr->frame_stride)) {
			sleep_us(50U);
			continue;
		}

		out->data = port_base(fs, hdr, port, slot);
		out->bytes = frame_bytes;
		out->width = width;
		out->height = height;
		out->no_signal = no_signal;
		out->streaming = streaming;
		out->seq = seq1;
		out->timestamp_ns = timestamp_ns;
		out->slot = slot;
		return true;
	}

	return false;
}

bool everlive_framestore_read_validate(struct everlive_framestore *fs,
				       unsigned int port,
				       const struct everlive_framestore_frame *frame)
{
	struct everlive_framestore_header *hdr;

	if (!fs || !fs->map || !frame || port >= EVERLIVE_FRAMESTORE_MAX_PORTS)
		return false;

	hdr = fs->map;
	if (port >= hdr->port_count || frame->seq == 0)
		return false;
	if ((frame->seq & 1ULL) != 0)
		return false;

	__atomic_thread_fence(__ATOMIC_ACQUIRE);
	return __atomic_load_n(&hdr->ports[port].seq,
			       __ATOMIC_ACQUIRE) == frame->seq;
}

bool everlive_framestore_read_snapshot(struct everlive_framestore *fs,
				       unsigned int port,
				       void *dst, size_t dst_size,
				       struct everlive_framestore_frame *out)
{
	struct everlive_framestore_frame frame;
	unsigned int tries;

	if (!fs || !fs->map || !dst || dst_size == 0 || !out)
		return false;

	memset(out, 0, sizeof(*out));

	for (tries = 0; tries < 8U; tries++) {
		if (!everlive_framestore_read_begin(fs, port, &frame)) {
			struct everlive_framestore_header *hdr = fs->map;

			/*
			 * read_begin() already retries odd-sequence contention.
			 * A zero sequence means no frame has ever been published;
			 * anything else was transient contention, so try again.
			 */
			if (port >= hdr->port_count ||
			    __atomic_load_n(&hdr->ports[port].seq,
					    __ATOMIC_ACQUIRE) == 0)
				break;
			sleep_us(100U);
			continue;
		}

		if (frame.bytes > dst_size) {
			memset(dst, 0, dst_size);
			return false;
		}

		memcpy(dst, frame.data, frame.bytes);
		if (everlive_framestore_read_validate(fs, port, &frame)) {
			*out = frame;
			out->data = dst;
			return true;
		}
		sleep_us(100U);
	}

	memset(dst, 0, dst_size);
	memset(out, 0, sizeof(*out));
	return false;
}

bool everlive_framestore_alive(const struct everlive_framestore *fs,
			       uint64_t max_age_ns)
{
	const struct everlive_framestore_header *hdr;
	uint64_t heartbeat;
	uint64_t now;
	uint64_t age;

	if (!fs || !fs->map)
		return false;

	hdr = fs->map;
	heartbeat = __atomic_load_n(&hdr->heartbeat_ns, __ATOMIC_ACQUIRE);
	if (heartbeat == 0)
		return false;

	now = monotonic_now_ns();
	if (now == 0)
		return false;

	age = now >= heartbeat ? now - heartbeat : 0;
	return age <= max_age_ns;
}

void everlive_framestore_reset(struct everlive_framestore *fs,
			       unsigned int port)
{
	struct everlive_framestore_header *hdr;
	struct everlive_framestore_port *sp;

	if (!fs || !fs->map || !fs->owner)
		return;

	hdr = fs->map;
	if (hdr->creator_uid != (uint32_t)geteuid() ||
	    port >= hdr->port_count)
		return;

	sp = &hdr->ports[port];
	__atomic_store_n(&sp->seq, 0ULL, __ATOMIC_RELEASE);
	__atomic_store_n(&sp->timestamp_ns, 0ULL, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->width, 0U, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->height, 0U, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->frame_bytes, 0U, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->no_signal, 1U, __ATOMIC_RELEASE);
	__atomic_store_n(&sp->streaming, 0U, __ATOMIC_RELEASE);
	__atomic_store_n(&sp->write_idx, 0U, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->ready_idx, 0U, __ATOMIC_RELAXED);
	__atomic_store_n(&sp->read_idx, 0U, __ATOMIC_RELAXED);
}

void everlive_framestore_set_geometry(struct everlive_framestore *fs,
				      unsigned int port,
				      uint32_t width, uint32_t height)
{
	struct everlive_framestore_header *hdr;

	if (!fs || !fs->map || !fs->owner)
		return;

	hdr = fs->map;
	if (hdr->creator_uid != (uint32_t)geteuid() ||
	    port >= hdr->port_count)
		return;

	__atomic_store_n(&hdr->ports[port].width, width, __ATOMIC_RELAXED);
	__atomic_store_n(&hdr->ports[port].height, height, __ATOMIC_RELAXED);
}

void everlive_framestore_mark_no_signal(struct everlive_framestore *fs,
					unsigned int port)
{
	struct everlive_framestore_header *hdr;

	if (!fs || !fs->map || !fs->owner)
		return;

	hdr = fs->map;
	if (hdr->creator_uid != (uint32_t)geteuid() ||
	    port >= hdr->port_count)
		return;

	__atomic_store_n(&hdr->ports[port].no_signal, 1U, __ATOMIC_RELEASE);
	__atomic_store_n(&hdr->ports[port].streaming, 0U, __ATOMIC_RELEASE);
}

static int validate_shm_candidate(const char *cand, char *buf, size_t size)
{
	size_t len;

	if (!cand || !*cand || !buf || size == 0)
		return -EINVAL;

	len = strlen(cand);
	if (cand[0] != '/' || len < 2 || strchr(cand + 1, '/') != NULL)
		return -EINVAL;
	if (len >= FRAMESTORE_NAME_MAX || len >= size)
		return -ENAMETOOLONG;

	memcpy(buf, cand, len + 1);
	return 0;
}

int everlive_framestore_resolve_name(const char *model_slug,
				     const char *pci_bdf,
				     const char *override_name,
				     char *buf, size_t size)
{
	char env_key[64];
	const char *env_val;
	const char *iso;

	if (!model_slug || !*model_slug || !buf || size == 0)
		return -EINVAL;

	if (override_name && *override_name)
		return validate_shm_candidate(override_name, buf, size);

	if (strlen(model_slug) + 14U < sizeof(env_key)) {
		size_t out = 13;

		memcpy(env_key, "EVERLIVE_SHM_", 13);
		for (const char *p = model_slug; *p; p++) {
			unsigned char ch = (unsigned char)*p;

			if (ch == '-')
				env_key[out++] = '_';
			else if (ch >= 'a' && ch <= 'z')
				env_key[out++] = (char)(ch - 'a' + 'A');
			else
				env_key[out++] = (char)ch;
		}
		env_key[out] = '\0';
		env_val = getenv(env_key);
		if (env_val && *env_val)
			return validate_shm_candidate(env_val, buf, size);
	}

	if (everlive_card_resources_for(model_slug) != NULL) {
		env_val = getenv("EVERLIVE_SHM");
		if (env_val && *env_val)
			return validate_shm_candidate(env_val, buf, size);
	}

	iso = getenv("EVERLIVE_CARD_ISOLATE");
	if (iso && strcmp(iso, "1") == 0 && pci_bdf && *pci_bdf)
		return everlive_card_shm_name(model_slug, pci_bdf, buf, size);

	return everlive_card_shm_name(model_slug, NULL, buf, size);
}
