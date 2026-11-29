// SPDX-License-Identifier: GPL-2.0-only
/*
 * fuzz_edid.c — libFuzzer harness for the GC573 and GC570D EDID parsers.
 *
 * gc573_user_edid_validate() gates --raw-edid, so every length, header,
 * checksum, DTD offset and CTA data-block length is fuzzed directly.  When a
 * full 256-byte image is available the GC570D CTA data-block merger is also
 * driven with the second 128-byte block as its source.
 *
 * The hardware entry points pulled in by the production sources are stubbed
 * here; none of them are reachable from the parsers under test.
 */

#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "gc573_user_edid.h"

/* ------------------------------------------------------------------ */
/* GC573 hardware stubs (mirror tests/test_gc573_edid.c)              */
/* ------------------------------------------------------------------ */

int gc573_user_set_gpio(void *bar0, unsigned int pin, bool high,
			unsigned int delay_ms)
{
	(void)bar0;
	(void)pin;
	(void)high;
	(void)delay_ms;
	return 0;
}

int gc573_user_get_gpio(void *bar0, unsigned int pin, bool *high)
{
	(void)bar0;
	(void)pin;
	if (high)
		*high = false;
	return 0;
}

int gc573_user_i2c_read(void *bar0, unsigned int bus, u16 addr, u32 subaddr,
			unsigned int subaddr_len, u8 *data,
			unsigned int data_len)
{
	(void)bar0;
	(void)bus;
	(void)addr;
	(void)subaddr;
	(void)subaddr_len;
	(void)data;
	(void)data_len;
	return -1;
}

int gc573_user_i2c_write(void *bar0, unsigned int bus, u16 addr, u32 subaddr,
			 unsigned int subaddr_len, const u8 *data,
			 unsigned int data_len)
{
	(void)bar0;
	(void)bus;
	(void)addr;
	(void)subaddr;
	(void)subaddr_len;
	(void)data;
	(void)data_len;
	return -1;
}

int gc573_user_it6805_set_bank(void *bar0, u8 bank)
{
	(void)bar0;
	(void)bank;
	return -1;
}

/* ------------------------------------------------------------------ */
/* GC570D kernel stubs (mirror tests/test_edid.c)                     */
/* ------------------------------------------------------------------ */

bool auto_hdmi1 = false;
bool copy_edid = false;

int gc570d_i2c_read8(void *gc, const void *bus, uint8_t addr, uint8_t reg,
		     uint8_t *val, void *a, void *b)
{
	(void)gc;
	(void)bus;
	(void)addr;
	(void)reg;
	(void)val;
	(void)a;
	(void)b;
	return 0;
}

int gc570d_i2c_read_buf(void *gc, const void *bus, uint8_t addr, uint8_t reg,
			uint8_t *buf, size_t len)
{
	(void)gc;
	(void)bus;
	(void)addr;
	(void)reg;
	(void)buf;
	(void)len;
	return 0;
}

int gc570d_i2c_write8(void *gc, const void *bus, uint8_t addr, uint8_t reg,
		      uint8_t val)
{
	(void)gc;
	(void)bus;
	(void)addr;
	(void)reg;
	(void)val;
	return 0;
}

void *gc570d_kthread_create(void *fn, void *data, const char *fmt, ...)
{
	(void)fn;
	(void)data;
	(void)fmt;
	return NULL;
}

void gc570d_log_msg(const char *lvl, const char *fmt, ...)
{
	(void)lvl;
	(void)fmt;
}

uint8_t gc570d_probe_buses[3];
uint8_t gc570d_receiver_buses[2];
uint8_t gc570d_splitter_bus;

bool gc570d_subsystem_busy(void *gc)
{
	(void)gc;
	return false;
}

bool kthread_should_stop(void)
{
	return false;
}

int kthread_stop(void *t)
{
	(void)t;
	return 0;
}

void wake_up_interruptible(void *q)
{
	(void)q;
}

int wake_up_process(void *p)
{
	(void)p;
	return 0;
}

void gc570d_set_reset_bit(void *gc, uint32_t bit, bool assert_high)
{
	(void)gc;
	(void)bit;
	(void)assert_high;
}

/* Declared without pulling in the kernel-style gc570d.h. */
void gc570d_splitter_merge_cta_data_blocks(uint8_t *dst_cta,
					   const uint8_t *src_cta);

/* ------------------------------------------------------------------ */

static void exercise_validate(const uint8_t *data, size_t size)
{
	static const size_t lengths[] = {
		0, 1, 127, 128, 129, 255, 256, 257, 383, 384, 512,
	};
	uint8_t copy[512];

	/* Direct call with the real input, including non-block lengths. */
	(void)gc573_user_edid_validate(data, size);
	(void)gc573_user_edid_validate(NULL, size);
	(void)gc573_user_edid_validate(data, 0);

	/* A zero-padded fixed buffer covers the aligned block-count paths even
	 * when libFuzzer hands us a very short input. */
	memset(copy, 0, sizeof(copy));
	if (size > sizeof(copy))
		size = sizeof(copy);
	memcpy(copy, data, size);

	for (size_t i = 0; i < sizeof(lengths) / sizeof(lengths[0]); i++)
		(void)gc573_user_edid_validate(copy, lengths[i]);
	(void)gc573_user_edid_validate(copy, size);
}

static void exercise_splitter_merge(const uint8_t *data, size_t size,
				    bool with_dtd)
{
	uint8_t dst[128];
	const uint8_t *src = data + 128;

	memset(dst, 0, sizeof(dst));
	dst[0] = 0x02;	/* CTA-861 extension tag */
	dst[1] = 0x03;	/* revision 3 */
	dst[2] = with_dtd ? 64 : 4;

	if (with_dtd) {
		/* Keep one detailed timing descriptor after the data blocks. */
		dst[64] = 0x01;
		dst[65] = 0x01;
		dst[66] = 0x01;
	}

	gc570d_splitter_merge_cta_data_blocks(dst, src);
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
	if (!data)
		return 0;

	exercise_validate(data, size);

	/*
	 * The merger copies up to 127 bytes out of a source block, so only run
	 * it when a complete second block is present; otherwise ASan would flag
	 * a harness-side over-read rather than a production bug.
	 */
	if (size >= 256) {
		exercise_splitter_merge(data, size, false);
		exercise_splitter_merge(data, size, true);
	}

	return 0;
}
