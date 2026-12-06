/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * everlive_card_registry.h — GENERATED FILE, DO NOT EDIT BY HAND.
 * Regenerate with: python3 tools/cards/gen.py
 */

#ifndef EVERLIVE_CARD_REGISTRY_H
#define EVERLIVE_CARD_REGISTRY_H

struct everlive_usb_desc {
	uint16_t vendor_id;
	uint16_t product_id;
	const char *model_slug;
	const char *name;
	uint32_t capabilities;
	int num_input_ports;
};

#define EVERLIVE_GENERATED_PCI_REGISTRY_ENTRIES(DEFAULT_OPS_PTR) \
	{ \
		.vendor_id = 0x1461, \
		.device_id = 0x0054, \
		.subsystem_id = 0x5700, \
		.model_slug = "gc570d", \
		.name = "AVerMedia Live Gamer DUO (GC570D)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_EDID_PASSTHROUGH | EVERLIVE_CAP_1080P60 | EVERLIVE_CAP_DUAL_INPUT | EVERLIVE_CAP_RGB_LED | EVERLIVE_CAP_HARDWARE_SPLITTER, \
		.num_input_ports = 2, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x1461, \
		.device_id = 0x0054, \
		.subsystem_id = 0x5730, \
		.model_slug = "gc573", \
		.name = "AVerMedia Live Gamer 4K (GC573)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_EDID_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1440P120 | EVERLIVE_CAP_1080P240 | EVERLIVE_CAP_1080P60 | EVERLIVE_CAP_HDR10 | EVERLIVE_CAP_RGB_LED | EVERLIVE_CAP_BITSTREAM_AUDIO | EVERLIVE_CAP_FRAMEGEN, \
		.num_input_ports = 1, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = true, \
	}, \
	{ \
		.vendor_id = 0x1461, \
		.device_id = 0x0055, \
		.subsystem_id = 0x0000, \
		.model_slug = "gc573", \
		.name = "AVerMedia Live Gamer 4K / BOLT (GC573)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_EDID_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1440P120 | EVERLIVE_CAP_1080P240 | EVERLIVE_CAP_1080P60 | EVERLIVE_CAP_HDR10 | EVERLIVE_CAP_RGB_LED | EVERLIVE_CAP_BITSTREAM_AUDIO | EVERLIVE_CAP_FRAMEGEN, \
		.num_input_ports = 1, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x8888, \
		.device_id = 0x8581, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture (VS2583)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x8888, \
		.device_id = 0x85a1, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture (VS2583)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x8888, \
		.device_id = 0x8591, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture (VS2583)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x1f33, \
		.device_id = 0x8581, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture (VC12-4K)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = (DEFAULT_OPS_PTR), \
		.fallback_match = false, \
	}, \
	/* end generated PCI entries */

#define EVERLIVE_GENERATED_USB_REGISTRY_ENTRIES \
	{ \
		.vendor_id = 0x07ca, \
		.product_id = 0x2553, \
		.model_slug = "gc553g2", \
		.name = "AVerMedia Live Gamer ULTRA 2.1 (GC553G2)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_EDID_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_4K120 | EVERLIVE_CAP_1440P120 | EVERLIVE_CAP_1080P240 | EVERLIVE_CAP_1080P60 | EVERLIVE_CAP_HDR10 | EVERLIVE_CAP_RGB_LED, \
		.num_input_ports = 1, \
	}, \
	/* end generated USB entries */

#endif /* EVERLIVE_CARD_REGISTRY_H */
