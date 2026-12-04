/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_compat.h — Shared userspace compatibility definitions for EverLive VFIO engines
 *
 * Implements Linux kernel-style MMIO accessors, timing primitives, logging,
 * bit/math helpers, and fixed-width data types for running hardware control
 * code in userspace via vfio-pci.
 */

#ifndef EVERLIVE_COMPAT_H
#define EVERLIVE_COMPAT_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <pthread.h>
#include <errno.h>
#include <endian.h>
#include <time.h>
#include <sys/mman.h>
#include <sys/ioctl.h>
#include <sys/types.h>
#include <fcntl.h>
#include <linux/vfio.h>
#include <sys/eventfd.h>
#include <poll.h>

#ifndef BIT
#define BIT(nr)			(1UL << (nr))
#endif

#ifndef GENMASK
#define GENMASK(h, l) \
	(((~0UL) - (1UL << (l)) + 1) & (~0UL >> (sizeof(unsigned long) * 8 - 1 - (h))))
#endif

#ifndef ARRAY_SIZE
#define ARRAY_SIZE(arr)		(sizeof(arr) / sizeof((arr)[0]))
#endif

#ifndef min
#define min(x, y) ({ \
	typeof(x) _min1 = (x); \
	typeof(y) _min2 = (y); \
	(void)(&_min1 == &_min2); \
	_min1 < _min2 ? _min1 : _min2; })
#endif

#ifndef max
#define max(x, y) ({ \
	typeof(x) _max1 = (x); \
	typeof(y) _max2 = (y); \
	(void)(&_max1 == &_max2); \
	_max1 > _max2 ? _max1 : _max2; })
#endif

#ifndef clamp
#define clamp(val, lo, hi) ({ \
	typeof(val) _clamp_val = (val); \
	typeof(lo) _clamp_lo = (lo); \
	typeof(hi) _clamp_hi = (hi); \
	(void)(&_clamp_val == &_clamp_lo); \
	(void)(&_clamp_val == &_clamp_hi); \
	_clamp_val < _clamp_lo ? _clamp_lo : \
		(_clamp_val > _clamp_hi ? _clamp_hi : _clamp_val); })
#endif

/* Kernel type aliases */
typedef uint8_t			u8;
typedef uint16_t		u16;
typedef uint32_t		u32;
typedef unsigned long long	u64;
typedef int8_t			s8;
typedef int16_t			s16;
typedef int32_t			s32;
typedef long long		s64;
typedef uint64_t		dma_addr_t;
typedef uint64_t		resource_size_t;

/* Sleep / Delay wrappers */
static inline void usleep_range(unsigned long min_us, unsigned long max_us)
{
	struct timespec req;

	(void)max_us;
	req.tv_sec = (time_t)(min_us / 1000000UL);
	req.tv_nsec = (long)((min_us % 1000000UL) * 1000UL);
	nanosleep(&req, NULL);
}

static inline void msleep(unsigned int msecs)
{
	usleep_range((unsigned long)msecs * 1000UL,
		     (unsigned long)msecs * 1000UL);
}

static inline void udelay(unsigned long usecs)
{
	usleep_range(usecs, usecs);
}

/* Logging macros */
#ifndef EVERLIVE_COMPAT_LOG_PREFIX
#define EVERLIVE_COMPAT_LOG_PREFIX "EVERLIVE"
#endif

#define pr_info(fmt, ...) \
	printf("[" EVERLIVE_COMPAT_LOG_PREFIX "] " fmt "\n", ##__VA_ARGS__)
#define pr_warn(fmt, ...) \
	printf("[" EVERLIVE_COMPAT_LOG_PREFIX "][WARN] " fmt "\n", ##__VA_ARGS__)
#define pr_err(fmt, ...) \
	fprintf(stderr, "[" EVERLIVE_COMPAT_LOG_PREFIX "][ERROR] " fmt "\n", ##__VA_ARGS__)
#define pr_debug(fmt, ...)	do { } while (0)

#ifndef EVERLIVE_COMPAT_NO_DEV_LOG
#ifndef dev_info
#define dev_info(dev, fmt, ...)	pr_info(fmt, ##__VA_ARGS__)
#endif
#ifndef dev_warn
#define dev_warn(dev, fmt, ...)	pr_warn(fmt, ##__VA_ARGS__)
#endif
#ifndef dev_err
#define dev_err(dev, fmt, ...)	pr_err(fmt, ##__VA_ARGS__)
#endif
#ifndef dev_dbg
#define dev_dbg(dev, fmt, ...)	pr_debug(fmt, ##__VA_ARGS__)
#endif
#endif /* EVERLIVE_COMPAT_NO_DEV_LOG */

/* Little-endian MMIO read/write accessors */
static inline u32 readl(const volatile void *addr)
{
	u32 val = *(const volatile u32 *)addr;

	__atomic_thread_fence(__ATOMIC_ACQUIRE);
	return le32toh(val);
}

static inline void writel(u32 val, volatile void *addr)
{
	__atomic_thread_fence(__ATOMIC_RELEASE);
	*(volatile u32 *)addr = htole32(val);
}

static inline u8 readb(const volatile void *addr)
{
	u8 val = *(const volatile u8 *)addr;

	__atomic_thread_fence(__ATOMIC_ACQUIRE);
	return val;
}

static inline void writeb(u8 val, volatile void *addr)
{
	__atomic_thread_fence(__ATOMIC_RELEASE);
	*(volatile u8 *)addr = val;
}

static inline u16 readw(const volatile void *addr)
{
	u16 val = *(const volatile u16 *)addr;

	__atomic_thread_fence(__ATOMIC_ACQUIRE);
	return le16toh(val);
}

static inline void writew(u16 val, volatile void *addr)
{
	__atomic_thread_fence(__ATOMIC_RELEASE);
	*(volatile u16 *)addr = htole16(val);
}

#ifndef EVERLIVE_COMPAT_NO_MUTEX
/* Mutex wrapper */
typedef pthread_mutex_t mutex_t;
#define mutex_init(m)		pthread_mutex_init((m), NULL)
#define mutex_destroy(m)	pthread_mutex_destroy((m))
#define mutex_lock(m)		pthread_mutex_lock((m))
#define mutex_unlock(m)		pthread_mutex_unlock((m))
#endif /* EVERLIVE_COMPAT_NO_MUTEX */

#endif /* EVERLIVE_COMPAT_H */
