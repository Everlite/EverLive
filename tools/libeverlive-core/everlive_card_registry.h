/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * Generated from data/cards/ manifests by tools/cards/gen.py — do not edit.
 */

#ifndef EVERLIVE_CARD_REGISTRY_H
#define EVERLIVE_CARD_REGISTRY_H

#define EVERLIVE_CARD_REGISTRY_ENTRIES \
	{ \
		.vendor_id = 0x1461, \
		.device_id = 0x0054, \
		.subsystem_id = 0x5700, \
		.model_slug = "gc570d", \
		.name = "AVerMedia Live Gamer DUO (GC570D)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_EDID_PASSTHROUGH | EVERLIVE_CAP_1080P60 | EVERLIVE_CAP_DUAL_INPUT | EVERLIVE_CAP_RGB_LED | EVERLIVE_CAP_HARDWARE_SPLITTER | EVERLIVE_CAP_FRAMEGEN, \
		.num_input_ports = 2, \
		.ops = &kEverliveDefaultOps, \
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
		.ops = &kEverliveDefaultOps, \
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
		.ops = &kEverliveDefaultOps, \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x8888, \
		.device_id = 0x8581, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = &kEverliveDefaultOps, \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x8888, \
		.device_id = 0x85a1, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = &kEverliveDefaultOps, \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x8888, \
		.device_id = 0x8591, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = &kEverliveDefaultOps, \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x1f33, \
		.device_id = 0x8581, \
		.subsystem_id = 0x0007, \
		.model_slug = "hwsuhd", \
		.name = "HWS UHD 4K60 Capture", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_1080P60, \
		.num_input_ports = 1, \
		.ops = &kEverliveDefaultOps, \
		.fallback_match = false, \
	}, \
	{ \
		.vendor_id = 0x07ca, \
		.device_id = 0x2553, \
		.subsystem_id = 0, \
		.model_slug = "gc553g2", \
		.name = "AVerMedia Live Gamer ULTRA 2.1 (GC553G2)", \
		.capabilities = EVERLIVE_CAP_VIDEO_CAPTURE | EVERLIVE_CAP_AUDIO_CAPTURE | EVERLIVE_CAP_PASSTHROUGH | EVERLIVE_CAP_EDID_PASSTHROUGH | EVERLIVE_CAP_4K60 | EVERLIVE_CAP_4K120 | EVERLIVE_CAP_1440P120 | EVERLIVE_CAP_1080P240 | EVERLIVE_CAP_1080P60 | EVERLIVE_CAP_HDR10 | EVERLIVE_CAP_RGB_LED, \
		.num_input_ports = 1, \
		.ops = &kEverliveDefaultOps, \
		.fallback_match = false, \
	},

#define EVERLIVE_CARD_RESOURCE_ENTRIES \
	{ \
		.model_slug = "gc570d", \
		.socket_name = "everlive-gc570d.sock", \
		.socket_template = "everlive-gc570d-{bdf}.sock", \
		.shm_name = "/gc570d_v4l2_shm", \
		.shm_template = "/gc570d-{bdf}_v4l2_shm", \
		.audio_tap = "everlive-capture-audio", \
		.audio_tap_template = "everlive-gc570d-{bdf}-audio", \
		.audio_node_count = 2, \
		.audio_nodes = { "gc570d_hdmi1_audio", "gc570d_hdmi2_audio" }, \
		.audio_node_templates = { "gc570d-{bdf}-hdmi1-audio", "gc570d-{bdf}-hdmi2-audio" }, \
	}, \
	{ \
		.model_slug = "gc573", \
		.socket_name = "everlive.sock", \
		.socket_template = "everlive-gc573-{bdf}.sock", \
		.shm_name = "/gc573_v4l2_shm", \
		.shm_template = "/gc573-{bdf}_v4l2_shm", \
		.audio_tap = "everlive-capture-audio", \
		.audio_tap_template = "everlive-gc573-{bdf}-audio", \
		.audio_node_count = 0, \
		.audio_nodes = { NULL, NULL }, \
		.audio_node_templates = { NULL, NULL }, \
	}, \
	{ \
		.model_slug = "hwsuhd", \
		.socket_name = "everlive-hwsuhd.sock", \
		.socket_template = "everlive-hwsuhd-{bdf}.sock", \
		.shm_name = "/hwsuhd_v4l2_shm", \
		.shm_template = "/hwsuhd-{bdf}_v4l2_shm", \
		.audio_tap = "everlive-capture-audio", \
		.audio_tap_template = "everlive-hwsuhd-{bdf}-audio", \
		.audio_node_count = 0, \
		.audio_nodes = { NULL, NULL }, \
		.audio_node_templates = { NULL, NULL }, \
	}, \
	{ \
		.model_slug = "gc553g2", \
		.socket_name = "everlive-gc553g2.sock", \
		.socket_template = "everlive-gc553g2-{bdf}.sock", \
		.shm_name = "", \
		.shm_template = "", \
		.audio_tap = "", \
		.audio_tap_template = "", \
		.audio_node_count = 0, \
		.audio_nodes = { NULL, NULL }, \
		.audio_node_templates = { NULL, NULL }, \
	},

#endif /* EVERLIVE_CARD_REGISTRY_H */
