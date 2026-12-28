/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_ipc.c — Control socket stats publisher, HDR, and command dispatch */

#include "gc573_streamer_internal.h"

void publish_ipc_stats(bool have_signal, bool streaming,
			      const struct gc573_user_video_signal *sig,
			      uint32_t in_w, uint32_t in_h,
			      uint32_t out_w, uint32_t out_h,
			      double fps, uint64_t frames,
			      const struct gc573_user_video *video,
			      const struct audio_stream *audio,
			      const struct everlive_v4l2out *sink)
{
	struct gc573_stats st;
	struct everlive_fg_stats fgst;

	memset(&st, 0, sizeof(st));
	st.timestamp_ms = now_ms();
	st.headless = g_headless;
	st.signal_locked = have_signal;
	st.streaming = streaming && have_signal;
	st.width = in_w;
	st.height = in_h;
	st.interlaced = sig->interlaced;
	st.rate_x100 = sig->frame_rate_x100;
	st.pixel_clock_khz = sig->pixel_clock_khz;
	st.output_width = out_w;
	st.output_height = out_h;
	st.fps = fps;
	st.frames = frames;
	st.preview_dropped = __atomic_load_n(&g_preview.dropped,
					     __ATOMIC_RELAXED);
	st.frame_age_us = g_preview.taken_age_us;
	st.ring_buffers = video->num_buffers;
	st.ring_channels = video->num_channels;
	snprintf(st.audio_layout, sizeof(st.audio_layout), "%s",
		 audio_channel_mode_name(audio_channel_mode_get()));
	st.audio_out_channels = audio->playback.channels;

	if (audio->streaming) {
		if (audio->bt_playing) {
			snprintf(st.audio_state, sizeof(st.audio_state),
				 "bitstream");
			snprintf(st.audio_label, sizeof(st.audio_label),
				 "%.24s -> %s",
				 audio_bitstream_osd_name(audio->bitstream),
				 audio_channel_layout_name(audio->playback.channels ?
							   audio->playback.channels : 2U));
		} else if (audio_output_muted(audio)) {
			snprintf(st.audio_state, sizeof(st.audio_state), "muted");
			snprintf(st.audio_label, sizeof(st.audio_label),
				 "%.24s (Muted)",
				 (audio->non_pcm || !audio->lpcm_verified) ?
				 audio_bitstream_osd_name(audio->bitstream) :
				 "Audio");
		} else {
			snprintf(st.audio_state, sizeof(st.audio_state), "lpcm");
			snprintf(st.audio_label, sizeof(st.audio_label),
				 "L-PCM %ukHz %s",
				 (audio->format_rate + 500U) / 1000U,
				 audio_channel_layout_name(audio->playback.channels ?
							   audio->playback.channels : 2U));
		}
		st.audio_rate = audio->format_rate;
		st.audio_channels = audio->format_channels;
		st.audio_bits = audio->format_bits;
	} else {
		snprintf(st.audio_state, sizeof(st.audio_state), "none");
		snprintf(st.audio_label, sizeof(st.audio_label),
			 "No HDMI audio");
	}

	st.audio_gain = float_from_bits(
		__atomic_load_n(&g_audio_gain_bits, __ATOMIC_RELAXED));
	st.audio_muted = __atomic_load_n(&g_audio_mute_flag,
					 __ATOMIC_RELAXED) != 0;

	if (sink) {
		/* The pump thread updates these counters; take a coherent snapshot. */
		pthread_mutex_lock(&g_v4l2_lock);
		if (sink->path[0]) {
			snprintf(st.v4l2_path, sizeof(st.v4l2_path), "%.63s",
				 sink->path);
			st.v4l2_configured = sink->configured;
			st.v4l2_width = sink->width;
			st.v4l2_height = sink->height;
			st.v4l2_frames = sink->frames;
			st.v4l2_dropped = sink->dropped;
		}
		pthread_mutex_unlock(&g_v4l2_lock);
	}

	st.osd_enabled = g_osd_enabled;
	snprintf(st.osd_position, sizeof(st.osd_position), "%.15s",
		 osd_pos_name(g_osd_pos));
	snprintf(st.aspect, sizeof(st.aspect), "%.11s", aspect_name(g_aspect));
	snprintf(st.scale, sizeof(st.scale), "%s", scale_name(g_scale_mode));
	st.vsync = g_vsync;
	st.fullscreen = g_fullscreen;
	st.led_r = g_led_r;
	st.led_g = g_led_g;
	st.led_b = g_led_b;

	/* lsfg-vk frame generation telemetry. */
	memset(&fgst, 0, sizeof(fgst));
	pthread_mutex_lock(&g_framegen_lock);
	if (g_framegen)
		everlive_framegen_get_stats(g_framegen, &fgst);
	snprintf(st.framegen_mode, sizeof(st.framegen_mode), "%s",
		 everlive_fg_mode_name(g_fg_config.mode));
	st.framegen_multiplier = fgst.multiplier > 1
		? fgst.multiplier
		: everlive_fg_clamp_multiplier(g_fg_config.multiplier);
	st.framegen_flow_scale = g_fg_config.flow_scale;
	st.framegen_perf_mode = g_fg_config.perf_mode;
	st.framegen_low_latency = g_fg_config.low_latency;
	pthread_mutex_unlock(&g_framegen_lock);
	st.framegen_present_fps = fgst.present_fps;
	st.framegen_output_fps = fgst.output_fps;
	st.framegen_unique_fps = fgst.unique_fps;
	st.framegen_raw_fps = fgst.raw_fps;
	st.framegen_layer_found = fgst.layer_found;
	st.framegen_dll_found = fgst.dll_found;
	st.framegen_vulkan_active = fgst.vulkan_active;
	st.framegen_native_backend = fgst.native_backend;
	st.framegen_dedup_active = fgst.deduplicator_active;
	if (fgst.deduplicator_active && fgst.unique_fps > 0.5) {
		st.framegen_present_fps = fgst.unique_fps;
		if (fgst.layer_found && (fgst.dll_found || fgst.native_backend) && fgst.vulkan_active)
			st.framegen_output_fps = fgst.unique_fps *
						 (double)st.framegen_multiplier;
	}
	{
		static bool prev_dedup_active;

		if (prev_dedup_active != st.framegen_dedup_active) {
			prev_dedup_active = st.framegen_dedup_active;
			framegen_sync_pacer();
		}
	}
	snprintf(st.framegen_dll_path, sizeof(st.framegen_dll_path), "%.159s",
		 fgst.dll_path);

	gc573_ipc_publish_stats(&st);
}

/*
 * Apply one queued control command.  Runs on the render thread: every value it
 * touches is either render-thread-only or a relaxed atomic polled by the LED
 * and audio workers.
 */
/*
 * Map the DRM InfoFrame to a tonemapping mode.  Cheap when nothing changed:
 * gc573_hdr_set_mode() only rebuilds the 256-entry table on a real change.
 */
void hdr_apply(const struct gc573_user_video_signal *sig,
		      bool have_signal)
{
	enum gc573_hdr_type type = GC573_HDR_SDR;

	if (g_hdr_enabled && have_signal && sig && sig->hdr_present) {
		if (sig->eotf == 2)
			type = GC573_HDR_PQ;
		else if (sig->eotf == 3)
			type = GC573_HDR_HLG;
	}

	gc573_hdr_set_mode(type, g_hdr_enabled ? powf(2.0f, g_hdr_exposure_ev) : 1.0f);

	if (type != g_hdr_announced) {
		g_hdr_announced = type;
		if (type == GC573_HDR_SDR) {
			printf("[HDR] SDR%s\n",
			       (have_signal && sig && sig->hdr_present &&
				!g_hdr_enabled) ?
			       " (HDR signal, tonemap bypassed)" : "");
		} else {
			printf("[HDR] %s (MaxCLL %u, MaxFALL %u)\n",
			       gc573_hdr_label(), sig->max_cll, sig->max_fall);
		}
		fflush(stdout);
	}
}

void apply_ipc_command(const struct gc573_ipc_cmd *cmd,
			      void *bar0,
			      SDL_Window *window,
			      struct everlive_v4l2out *sink,
			      uint32_t out_w, uint32_t out_h,
			      const struct gc573_user_video_signal *sig,
			      bool have_signal)
{
	switch (cmd->kind) {
	case GC573_IPC_CMD_LED_SET:
		g_led_r = (uint8_t)cmd->a;
		g_led_g = (uint8_t)cmd->b;
		g_led_b = (uint8_t)cmd->c;
		led_publish_rgb();
		led_mode_set(STREAM_LED_STATIC);
		printf("[IPC] LED colour #%02x%02x%02x\n",
		       g_led_r, g_led_g, g_led_b);
		break;
	case GC573_IPC_CMD_LED_MODE:
		switch (cmd->a) {
		case GC573_IPC_LED_WAVE:
			led_mode_set(STREAM_LED_WAVE);
			break;
		case GC573_IPC_LED_RAINBOW:
			led_mode_set(STREAM_LED_RAINBOW);
			break;
		case GC573_IPC_LED_OFF:
			g_led_r = 0;
			g_led_g = 0;
			g_led_b = 0;
			led_publish_rgb();
			led_mode_set(STREAM_LED_STATIC);
			break;
		default:
			led_mode_set(STREAM_LED_STATIC);
			break;
		}
		printf("[IPC] LED mode: %d\n", cmd->a);
		break;
	case GC573_IPC_CMD_AUDIO_GAIN:
		__atomic_store_n(&g_audio_gain_bits, float_to_bits(cmd->f),
				 __ATOMIC_RELAXED);
		if (cmd->f > 0.0f)
			__atomic_store_n(&g_audio_mute_flag, 0, __ATOMIC_RELAXED);
		g_stats_dirty = true;
		osd_card_invalidate();
		printf("[IPC] Audio gain: %d%%\n",
		       (int)(cmd->f * 100.0f + 0.5f));
		break;
	case GC573_IPC_CMD_AUDIO_MUTE:
		__atomic_store_n(&g_audio_mute_flag, cmd->a ? 1 : 0,
				 __ATOMIC_RELAXED);
		g_stats_dirty = true;
		osd_card_invalidate();
		printf("[IPC] Audio mute: %s\n", cmd->a ? "on" : "off");
		break;
	case GC573_IPC_CMD_AUDIO_CHANNELS: {
		enum audio_channel_mode mode;

		if (!audio_channel_mode_parse(cmd->mode, &mode)) {
			printf("[IPC] Audio layout: unknown mode '%s'\n",
			       cmd->mode);
			break;
		}
		audio_channel_mode_set(mode);
		/* The format poll re-opens the device; DMA and video are untouched. */
		audio_bump_layout_seq();
		printf("[IPC] Audio layout: %s\n",
		       audio_channel_mode_name(audio_channel_mode_get()));
		break;
	}
	case GC573_IPC_CMD_OSD_ENABLE:
		g_osd_enabled = cmd->a != 0;
		g_stats_hover_action = EVERLIVE_OSD_ACTION_NONE;
		g_stats_dirty = true;
		osd_card_invalidate();
		if (window)
			quicknav_sync_cursor();
		printf("[IPC] OSD overlay: %s\n",
		       g_osd_enabled ? "on" : "off");
		break;
	case GC573_IPC_CMD_OSD_POSITION:
		if (cmd->a >= 0 && cmd->a < (int32_t)OSD_POS_COUNT)
			g_osd_pos = (enum osd_position)cmd->a;
		osd_position_changed();
		printf("[IPC] OSD position: %s\n", osd_pos_name(g_osd_pos));
		break;
	case GC573_IPC_CMD_OSD_CARDS: {
		char spec[1024];
		int active = -1;

		gc573_ipc_copy_osd_cards(spec, sizeof(spec), &active);
		osd_set_cards(spec, active);
		printf("[IPC] OSD cards updated (active=%d)\n", active);
		break;
	}
	case GC573_IPC_CMD_RECORD_STATE:
		__atomic_store_n(&g_recording_flag, cmd->a ? 1 : 0,
				 __ATOMIC_RELAXED);
		osd_card_invalidate();
		printf("[IPC] Recording: %s\n", cmd->a ? "on" : "off");
		break;
	case GC573_IPC_CMD_OSD_MODE:
		if (cmd->a >= 0 && cmd->a <= OSD_MODE_CARD) {
			g_osd_mode = (enum osd_mode)cmd->a;
			osd_card_invalidate();
		}
		printf("[IPC] OSD mode: %d\n", cmd->a);
		break;
	case GC573_IPC_CMD_QUICKNAV_TOGGLE:
		if (quicknav_is_active()) {
			quicknav_hide();
			toast_trigger("Quick Nav: Off");
		} else {
			quicknav_force();
			toast_trigger("Quick Nav: On");
		}
		break;
	case GC573_IPC_CMD_ASPECT:
		if (cmd->a >= 0 && cmd->a < (int32_t)ASPECT_COUNT)
			g_aspect = (enum stream_aspect)cmd->a;
		printf("[IPC] Aspect: %s\n", aspect_name(g_aspect));
		break;
	case GC573_IPC_CMD_MODE:
		if (cmd->path[0]) {
			unsigned long new_pwid = strtoul(cmd->path, NULL, 0);

			if (new_pwid != g_parent_winid) {
				g_parent_winid = new_pwid;
				g_embed_last_w = 0;
				g_embed_last_h = 0;
				if (!g_headless && cmd->a == GC573_IPC_MODE_GAMING)
					g_present_rebuild = true;
			}
		}
		/* Applied by the render loop at the top of the next iteration. */
		__atomic_store_n(&g_mode_request, cmd->a, __ATOMIC_RELEASE);
		printf("[IPC] Mode request: %s (parent=0x%lx)\n",
		       cmd->a == GC573_IPC_MODE_GAMING ? "gaming" : "headless",
		       g_parent_winid);
		break;
	case GC573_IPC_CMD_HDR:
		g_hdr_enabled = cmd->a != 0;
		if (cmd->f >= -2.0f && cmd->f <= 2.0f)
			g_hdr_exposure_ev = cmd->f;
		hdr_apply(sig, have_signal);
		printf("[IPC] HDR: %s, exposure %+.1f EV\n",
		       g_hdr_enabled ? "auto" : "bypass",
		       (double)g_hdr_exposure_ev);
		break;
	case GC573_IPC_CMD_HDR_EV:
		if (cmd->f >= -2.0f && cmd->f <= 2.0f)
			g_hdr_exposure_ev = cmd->f;
		hdr_apply(sig, have_signal);
		printf("[IPC] HDR exposure: %+.1f EV\n",
		       (double)g_hdr_exposure_ev);
		break;
	case GC573_IPC_CMD_TOAST:
		toast_trigger(cmd->path);
		printf("[IPC] Toast: '%s'\n", cmd->path);
		break;
	case GC573_IPC_CMD_EDID:
		if (bar0) {
			int ret = gc573_user_program_edid_by_name(bar0, cmd->path, NULL);
			if (ret == 0) {
				(void)gc573_user_it6664_enable_source(bar0);
				printf("[IPC] EDID profile set: %s\n", cmd->path);
			} else {
				pr_warn("IPC EDID profile set '%s' failed: %d", cmd->path, ret);
			}
		}
		break;
	case GC573_IPC_CMD_HOTPLUG:
		if (bar0) {
			(void)gc573_user_it6664_pulse_hpd(bar0);
			printf("[IPC] HDMI HPD pulsed (source resync)\n");
		}
		break;
	case GC573_IPC_CMD_SCALE:
		g_scale_mode = cmd->a ? SCALE_INTEGER : SCALE_FIT;
		/* The texture is updated by render_frame() via g_scale_applied. */
		printf("[IPC] Scaling: %s\n", scale_name(g_scale_mode));
		break;
	case GC573_IPC_CMD_FRAMEGEN: {
		int mode = g_fg_config.mode;
		int mult = everlive_fg_clamp_multiplier(g_fg_config.multiplier);
		float flow = g_fg_config.flow_scale;
		bool perf = g_fg_config.perf_mode;
		bool low_latency = g_fg_config.low_latency;
		bool settings_changed = false;

		if (cmd->a >= 0 && cmd->a <= EVERLIVE_FG_30_TO_60)
			mode = cmd->a;
		if (cmd->d >= 2 && cmd->d <= 4 && cmd->d != mult) {
			mult = cmd->d;
			settings_changed = true;
		}
		if (cmd->mode[0]) {
			/* Only LSFG backend is supported on dev; ignore legacy native requests. */
		}
		if (cmd->f >= 0.5f && cmd->f <= 1.0f && cmd->f != flow) {
			flow = cmd->f;
			settings_changed = true;
		}
		if (cmd->b >= 0 && (cmd->b != 0) != perf) {
			perf = cmd->b != 0;
			settings_changed = true;
		}
		if (cmd->c >= 0 && (cmd->c != 0) != low_latency) {
			low_latency = cmd->c != 0;
			settings_changed = true;
		}

		bool native_backend = g_fg_config.native_backend;

		if (cmd->mode[0]) {
			bool next_native = (strcmp(cmd->mode, "native") == 0);
			if (next_native != native_backend) {
				native_backend = next_native;
				settings_changed = true;
			}
		}
		if (mode != g_fg_config.mode) {
			/* A mode change retries Vulkan or switches to OpenGL. */
			g_fg_fallback = false;
			g_present_rebuild = true;
		}
		/* Swapchain/layer settings only take effect on a fresh Vulkan instance. */
		if (settings_changed && mode != EVERLIVE_FG_OFF)
			g_present_rebuild = true;

		pthread_mutex_lock(&g_framegen_lock);
		g_fg_config.mode = mode;
		g_fg_config.multiplier = mult;
		g_fg_config.native_backend = native_backend;
		g_fg_config.flow_scale = flow;
		g_fg_config.perf_mode = perf;
		g_fg_config.low_latency = low_latency;
		pthread_mutex_unlock(&g_framegen_lock);

		framegen_apply_config();
		printf("[IPC] Frame generation: %s %dx (%s, flow %d%%, perf %s, low-latency %s)\n",
		       framegen_mode_name(mode), mult,
		       native_backend ? "native" : "lsfg",
		       (int)(flow * 100.0f + 0.5f),
		       perf ? "on" : "off",
		       low_latency ? "on" : "off");
		break;
	}
	case GC573_IPC_CMD_V4L2: {
		const char *path = cmd->path[0] ? cmd->path :
				   DEFAULT_V4L2_DEVICE;

		if (cmd->a) {
			if (sink->fd >= 0 && strcmp(sink->path, path) == 0) {
				printf("[V4L2] Live attach ignored: %s already active\n",
				       path);
				break;
			}
			v4l2_pump_stop();
			/* open() memsets the sink, so drop an old fd first. */
			if (sink->fd >= 0 || sink->path[0])
				v4l2_sink_close_guarded(sink);
			if (v4l2_sink_open_guarded(sink, path) < 0) {
				pr_warn("V4L2 live attach failed: %s", path);
				break;
			}
			printf("[V4L2] Live attach to %s\n", path);
			/*
			 * Negotiate immediately when a signal is already locked, so
			 * the very next frame reaches OBS instead of the first
			 * frame after the writer's own retry interval.
			 */
			if (have_signal && out_w && out_h)
				(void)v4l2_sink_configure_guarded(sink, out_w, out_h, sig);
		} else {
			if (sink->fd < 0 && !sink->path[0]) {
				printf("[V4L2] Live detach ignored: no sink attached\n");
				break;
			}
			v4l2_pump_stop();
			v4l2_sink_close_guarded(sink);
			printf("[V4L2] Live detach\n");
		}
		break;
	}
	default:
		break;
	}
	fflush(stdout);
}
