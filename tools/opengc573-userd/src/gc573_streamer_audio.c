/* SPDX-License-Identifier: GPL-2.0-only */
/* gc573_streamer_audio.c — HDMI LPCM/bitstream audio capture, decode & SDL playback */

#include "gc573_streamer_internal.h"

static enum audio_channel_mode g_audio_channel_mode = AUDIO_CHANNELS_AUTO;
/*
 * Bumped whenever the layout mode changes (CLI setup, IPC).  The audio path
 * compares it against its own copy and re-opens the playback device in place,
 * without stopping the DMA ring or the video pipeline.
 */
static uint32_t g_audio_layout_seq;

enum audio_channel_mode audio_channel_mode_get(void)
{
	enum audio_channel_mode mode;

	__atomic_load(&g_audio_channel_mode, &mode, __ATOMIC_RELAXED);
	return mode;
}

void audio_channel_mode_set(enum audio_channel_mode mode)
{
	__atomic_store(&g_audio_channel_mode, &mode, __ATOMIC_RELAXED);
}

const char *audio_channel_mode_name(enum audio_channel_mode mode)
{
	switch (mode) {
	case AUDIO_CHANNELS_STEREO:
		return "stereo";
	case AUDIO_CHANNELS_5_1:
		return "5.1";
	case AUDIO_CHANNELS_7_1:
		return "7.1";
	default:
		return "auto";
	}
}

bool audio_channel_mode_parse(const char *value,
				     enum audio_channel_mode *out)
{
	if (!value || !*value)
		return false;
	if (!strcasecmp(value, "auto") || !strcasecmp(value, "source")) {
		*out = AUDIO_CHANNELS_AUTO;
		return true;
	}
	if (!strcasecmp(value, "stereo") || !strcasecmp(value, "2") ||
	    !strcasecmp(value, "2.0")) {
		*out = AUDIO_CHANNELS_STEREO;
		return true;
	}
	if (!strcasecmp(value, "5.1") || !strcasecmp(value, "6")) {
		*out = AUDIO_CHANNELS_5_1;
		return true;
	}
	if (!strcasecmp(value, "7.1") || !strcasecmp(value, "8")) {
		*out = AUDIO_CHANNELS_7_1;
		return true;
	}
	return false;
}

/* Channels the playback device should be opened with. */
unsigned int audio_output_channels(unsigned int source_channels)
{
	switch (audio_channel_mode_get()) {
	case AUDIO_CHANNELS_STEREO:
		return 2;
	case AUDIO_CHANNELS_5_1:
		return 6;
	case AUDIO_CHANNELS_7_1:
		return 8;
	case AUDIO_CHANNELS_AUTO:
	default:
		return source_channels >= 6 ? source_channels : 2;
	}
}

const char *audio_channel_layout_name(unsigned int channels)
{
	switch (channels) {
	case 6:
		return "5.1";
	case 8:
		return "7.1";
	default:
		return "Stereo";
	}
}
/* Compact 16-bit IEC words extracted from an S16/S24 HDMI carrier. */
#define AUDIO_BITSTREAM_BYTES	16384U
/*
 * Consecutive preamble-free blocks before a PCM-flagged stream is trusted
 * again.  At 20 ms per block this is ~800 ms: long enough to cover the
 * 200-300 ms of silence the PS5 emits while switching to bitstream.
 */
static void audio_close_device(struct audio_playback *playback)
{
	swr_free(&playback->drift_swr);
	free(playback->drift_buf);
	playback->drift_buf = NULL;
	playback->drift_capacity = 0;
	playback->drift_valid = false;
	playback->drift_failed = false;
	if (playback->dev) {
		SDL_PauseAudioDevice(playback->dev, 1);
		SDL_CloseAudioDevice(playback->dev);
	}
	playback->dev = 0;
	playback->rate = 0;
	playback->bits = 0;
	playback->channels = 0;
	playback->bytes_per_frame = 0;
	playback->queue_error_reported = false;
	playback->primed = false;
}

static int audio_open_device(struct audio_playback *playback,
			     unsigned int rate_hz, unsigned int sample_bits,
			     unsigned int channels)
{
	SDL_AudioSpec want;
	SDL_AudioSpec have;
	unsigned int attempts[2];
	unsigned int tries;
	unsigned int i;
	bool downmix = false;

	if (!playback->scratch || !playback->scratch_size)
		return -ENOMEM;
	if (channels < 2)
		channels = 2;
	if (playback->dev && playback->rate == (int)rate_hz &&
	    playback->bits == (int)sample_bits &&
	    playback->channels == channels)
		return 0;

	audio_close_device(playback);
	memset(&want, 0, sizeof(want));
	want.freq = (int)rate_hz;
	want.format = sample_bits == 24 ? AUDIO_S32LSB : AUDIO_S16LSB;
	want.samples = 512;
	want.callback = NULL;

	/*
	 * Ask for the requested layout first; a stereo sink, a bare ALSA device
	 * or an older SDL build may refuse it.  The second attempt is always
	 * plain stereo, which audio_convert_pcm() then feeds with the ITU-R
	 * BS.775 downmix instead of dropping everything but FL/FR.
	 */
	attempts[0] = channels;
	attempts[1] = 2;
	tries = channels > 2 ? 2U : 1U;

	for (i = 0; i < tries; i++) {
		want.channels = (Uint8)attempts[i];
		memset(&have, 0, sizeof(have));
		playback->dev = SDL_OpenAudioDevice(NULL, 0, &want, &have,
						    SDL_AUDIO_ALLOW_SAMPLES_CHANGE);
		if (playback->dev && have.freq == want.freq &&
		    have.channels == want.channels &&
		    have.format == want.format)
			break;

		if (playback->dev) {
			pr_warn("SDL audio: device returned %d Hz, %u ch, format 0x%04x; "
				"need %d Hz, %u ch, format 0x%04x",
				have.freq, have.channels, have.format,
				want.freq, want.channels, want.format);
			SDL_CloseAudioDevice(playback->dev);
			playback->dev = 0;
		} else if (attempts[i] > 2) {
			pr_info("SDL audio: %u-channel output unavailable (%s); "
				"using the ITU-R BS.775 stereo downmix",
				attempts[i], SDL_GetError());
		}
	}

	if (!playback->dev) {
		pr_warn("SDL audio: cannot open %u Hz %u-bit %u ch: %s",
			rate_hz, sample_bits, channels, SDL_GetError());
		return -EIO;
	}

	downmix = have.channels < channels;
	playback->rate = want.freq;
	playback->bits = (int)sample_bits;
	playback->channels = have.channels;
	/*
	 * Match the SDL format, not the source container: 24-bit is widened to
	 * S32LSB, so a frame is 4 bytes per channel, not 3.
	 */
	playback->bytes_per_frame =
		(sample_bits > 16 ? 4U : 2U) * have.channels;
	playback->primed = false;
	everlive_audio_tap_set_format((unsigned int)playback->rate,
				   playback->channels);
	/* Stay paused until audio_queue_pcm_bytes() has built the cushion. */
	SDL_PauseAudioDevice(playback->dev, 1);
	pr_info("SDL audio: opened %u Hz, %u ch%s, %u-bit via %s (cushion %u ms)",
		rate_hz, have.channels, downmix ? " (BS.775 downmix)" : "",
		sample_bits,
		SDL_GetCurrentAudioDriver() ? SDL_GetCurrentAudioDriver() : "unknown",
		AUDIO_CUSHION_MS);
	if (SDL_GetCurrentAudioDriver() &&
	    strcmp(SDL_GetCurrentAudioDriver(), "dummy") == 0)
		pr_warn("SDL audio: dummy driver selected; playback is silent "
			"(fix the audio backend or set SDL_AUDIODRIVER)");
	return 0;
}

/*
 * FPGA audio slot order, matching the legacy kernel driver
 * (gc555_audio_5_1_alsa_from_hdmi / gc555_audio_7_1_alsa_from_hdmi):
 *
 *   slot 0 = FL, 1 = FR, 2 = FC, 3 = LFE, 4 = SL, 5 = SR, 6 = RL, 7 = RR
 *
 * A 5.1 stream populates slots 0..5 (the surround pair is the only one), a
 * 7.1 stream populates all eight and adds the rear pair.
 */
enum audio_dma_slot {
	AUDIO_SLOT_FL = 0,
	AUDIO_SLOT_FR = 1,
	AUDIO_SLOT_FC = 2,
	AUDIO_SLOT_LFE = 3,
	AUDIO_SLOT_SL = 4,
	AUDIO_SLOT_SR = 5,
	AUDIO_SLOT_RL = 6,
	AUDIO_SLOT_RR = 7,
};

/* Output channel -> DMA slot for a discrete 7.1 (8 channel) layout. */
static const uint8_t audio_slot_71_to_dma[8] = {
	AUDIO_SLOT_FL, AUDIO_SLOT_FR, AUDIO_SLOT_FC, AUDIO_SLOT_LFE,
	AUDIO_SLOT_RL, AUDIO_SLOT_RR, AUDIO_SLOT_SL, AUDIO_SLOT_SR,
};

/*
 * ITU-R BS.775 downmix coefficients in Q15.  FL/FR stay at unity so a 2.0
 * source keeps its level, the centre and the surround pair drop by 3 dB, and
 * a second (rear) surround pair adds at -6 dB so 7.1 and 5.1 end up equally
 * loud.  LFE is discarded, as specified for a two-channel downmix.
 */
#define AUDIO_DM_UNITY_Q15	32768	/* 1.0    */
#define AUDIO_DM_MINUS3DB_Q15	23170	/* 0.7071 */
#define AUDIO_DM_MINUS6DB_Q15	16384	/* 0.5    */
#define AUDIO_DM_SHIFT		15

static inline int32_t audio_pcm_read(const uint8_t *sample,
				     unsigned int sample_bytes)
{
	if (sample_bytes <= 2)
		return (int16_t)(uint16_t)(sample[0] | (sample[1] << 8));

	/* S24_3LE, left-aligned in the S32LSB playback sample. */
	return (int32_t)(((uint32_t)sample[0] << 8) |
			 ((uint32_t)sample[1] << 16) |
			 ((uint32_t)sample[2] << 24));
}

static inline void audio_pcm_write(uint8_t *sample, unsigned int sample_bytes,
				   int32_t value)
{
	if (sample_bytes <= 2) {
		sample[0] = (uint8_t)((uint32_t)value & 0xffU);
		sample[1] = (uint8_t)(((uint32_t)value >> 8) & 0xffU);
	} else {
		sample[0] = (uint8_t)((uint32_t)value & 0xffU);
		sample[1] = (uint8_t)(((uint32_t)value >> 8) & 0xffU);
		sample[2] = (uint8_t)(((uint32_t)value >> 16) & 0xffU);
		sample[3] = (uint8_t)(((uint32_t)value >> 24) & 0xffU);
	}
}

static inline int32_t audio_pcm_saturate(int64_t value, unsigned int sample_bytes)
{
	if (sample_bytes <= 2) {
		if (value > 32767)
			return 32767;
		if (value < -32768)
			return -32768;
	} else {
		if (value > 2147483647LL)
			return 2147483647;
		if (value < -2147483648LL)
			return (int32_t)(-2147483647LL - 1);
	}
	return (int32_t)value;
}

/*
 * Convert one DMA period into the playback layout.
 *
 * @out_channels is what the SDL device accepted: 2 uses the BS.775 downmix for
 * a 5.1/7.1 source, 6 and 8 keep the discrete channels (with the rear pair
 * remapped for 7.1).  Missing source channels are silenced, which makes an
 * explicit 5.1/7.1 request work even for a stereo source.  Uses integer math
 * only and never allocates, so it is safe on the audio worker thread.
 */
static size_t audio_convert_pcm(const struct gc573_user_audio *dma,
				unsigned int out_channels,
				const void *src, size_t bytes,
				uint8_t *dst, size_t dst_size)
{
	const uint8_t *in = src;
	unsigned int in_ch = dma->channels;
	unsigned int in_frame;
	unsigned int out_sample_bytes;
	unsigned int out_frame;
	unsigned int frames;
	unsigned int max_frames;
	size_t out_bytes;

	if (!dma->dma_channels || !dma->sample_bytes || !in_ch)
		return 0;
	if (out_channels != 2 && out_channels != 6 && out_channels != 8)
		return 0;
	if (in_ch > dma->dma_channels)
		in_ch = dma->dma_channels;

	in_frame = dma->dma_channels * dma->sample_bytes;
	/* S24_3LE is widened to the 4-byte S32LSB the SDL device expects. */
	out_sample_bytes = dma->sample_bits > 16 ? 4U : 2U;
	out_frame = out_sample_bytes * out_channels;
	frames = (unsigned int)(bytes / in_frame);
	if (!frames || !out_frame)
		return 0;

	/* Never read past the caller's buffer, even for an upmix request. */
	max_frames = (unsigned int)(dst_size / out_frame);
	if (frames > max_frames)
		frames = max_frames;
	out_bytes = (size_t)frames * out_frame;
	if (!out_bytes)
		return 0;

	for (unsigned int frame = 0; frame < frames; frame++) {
		const uint8_t *in_frame_ptr = in + (size_t)frame * in_frame;
		uint8_t *out = dst + (size_t)frame * out_frame;

		if (out_channels == 2 && in_ch > 2) {
			/* ITU-R BS.775: L/R + 0.7071 FC + 0.7071 surround. */
			int64_t left = (int64_t)audio_pcm_read(
				in_frame_ptr + (size_t)AUDIO_SLOT_FL *
					dma->sample_bytes, dma->sample_bytes) *
				AUDIO_DM_UNITY_Q15;
			int64_t right = (int64_t)audio_pcm_read(
				in_frame_ptr + (size_t)AUDIO_SLOT_FR *
					dma->sample_bytes, dma->sample_bytes) *
				AUDIO_DM_UNITY_Q15;
			int64_t center = audio_pcm_read(
				in_frame_ptr + (size_t)AUDIO_SLOT_FC *
					dma->sample_bytes, dma->sample_bytes);
			int64_t side_left = audio_pcm_read(
				in_frame_ptr + (size_t)AUDIO_SLOT_SL *
					dma->sample_bytes, dma->sample_bytes);
			int64_t side_right = audio_pcm_read(
				in_frame_ptr + (size_t)AUDIO_SLOT_SR *
					dma->sample_bytes, dma->sample_bytes);

			left += center * AUDIO_DM_MINUS3DB_Q15;
			right += center * AUDIO_DM_MINUS3DB_Q15;
			left += side_left * AUDIO_DM_MINUS3DB_Q15;
			right += side_right * AUDIO_DM_MINUS3DB_Q15;

			if (in_ch >= 8) {
				left += (int64_t)audio_pcm_read(
					in_frame_ptr + (size_t)AUDIO_SLOT_RL *
						dma->sample_bytes,
					dma->sample_bytes) * AUDIO_DM_MINUS6DB_Q15;
				right += (int64_t)audio_pcm_read(
					in_frame_ptr + (size_t)AUDIO_SLOT_RR *
						dma->sample_bytes,
					dma->sample_bytes) * AUDIO_DM_MINUS6DB_Q15;
			}

			audio_pcm_write(out, out_sample_bytes,
				audio_pcm_saturate(left >> AUDIO_DM_SHIFT,
						    out_sample_bytes));
			audio_pcm_write(out + out_sample_bytes, out_sample_bytes,
				audio_pcm_saturate(right >> AUDIO_DM_SHIFT,
						    out_sample_bytes));
			continue;
		}

		/*
		 * Discrete layout (or plain stereo passthrough): map each output
		 * channel onto its source slot and silence the ones the source
		 * does not carry.  7.1 sources use the SMPTE order, where the rear
		 * pair sits in slots 6/7 and the side pair in slots 4/5.
		 */
		for (unsigned int out_ch = 0; out_ch < out_channels; out_ch++) {
			unsigned int slot = out_ch;
			uint8_t *o = out + (size_t)out_ch * out_sample_bytes;

			if (in_ch >= 8 && out_channels == 8)
				slot = audio_slot_71_to_dma[out_ch];

			if (slot >= in_ch) {
				memset(o, 0, out_sample_bytes);
				continue;
			}
			audio_pcm_write(o, out_sample_bytes,
					audio_pcm_read(in_frame_ptr +
						       (size_t)slot * dma->sample_bytes,
					       dma->sample_bytes));
		}
	}

	return out_bytes;
}

const char *audio_bitstream_name(enum audio_bitstream_kind kind)
{
	switch (kind) {
	case AUDIO_BITSTREAM_AC3:
		return "Dolby Digital AC-3 (5.1)";
	case AUDIO_BITSTREAM_DTS:
		return "DTS (5.1)";
	case AUDIO_BITSTREAM_OTHER:
		return "unknown compressed stream";
	default:
		return "non-PCM";
	}
}

const char *audio_bitstream_osd_name(enum audio_bitstream_kind kind)
{
	switch (kind) {
	case AUDIO_BITSTREAM_AC3:
		return "Dolby Digital";
	case AUDIO_BITSTREAM_DTS:
		return "DTS";
	default:
		return "Bitstream";
	}
}

bool audio_output_muted(const struct audio_stream *as)
{
	if (as->bt_playing && as->playback.dev)
		return false;
	/* Compressed carriers and the LPCM verification window stay silent. */
	return as->non_pcm || !as->lpcm_verified;
}

/*
 * Compact audio description for the OSD, shared by the SDL_Renderer and the
 * OpenGL presentation paths so both always show the same text.
 */
const char *audio_osd_text(const struct audio_stream *as, char *buf,
				  size_t len)
{
	if (as->streaming) {
		if (as->bt_playing) {
			snprintf(buf, len, "%s -> %s",
				 audio_bitstream_osd_name(as->bitstream),
				 audio_channel_layout_name(as->playback.channels ?
							   as->playback.channels : 2U));
		} else if (audio_output_muted(as)) {
			if (as->non_pcm || as->preamble_muted)
				snprintf(buf, len, "%s (Muted)",
					 audio_bitstream_osd_name(as->bitstream));
			else
				snprintf(buf, len, "Audio (Muted)");
		} else {
			snprintf(buf, len, "L-PCM %ukHz %s",
				 (as->format_rate + 500U) / 1000U,
				 audio_channel_layout_name(as->playback.channels ?
							   as->playback.channels : 2U));
		}
		return buf;
	}

	if (as->sdl_ready && as->dma_ready)
		return "No HDMI audio";
	return "Audio unavailable";
}

/*
 * IEC 61937 bursts start with Pa = 0xF872 and Pb = 0x4E1F, followed by the
 * 16-bit Pc burst-info word.  Pc[4:0] carries the data type (0x01 AC-3,
 * 0x0b DTS); a few implementations use Pc[12:8] instead.  The FPGA delivers
 * little-endian 16-bit words; accept the big-endian byte order as well so a
 * different packing cannot hide the stream.
 */
static bool audio_parse_iec61937_preamble(const uint8_t *p, uint8_t *type)
{
	uint16_t pc;
	uint8_t value;

	if (p[0] == 0x72 && p[1] == 0xf8 && p[2] == 0x1f && p[3] == 0x4e)
		pc = (uint16_t)(p[4] | (p[5] << 8));
	else if (p[0] == 0xf8 && p[1] == 0x72 && p[2] == 0x4e && p[3] == 0x1f)
		pc = (uint16_t)((p[4] << 8) | p[5]);
	else
		return false;

	value = (uint8_t)(pc & 0x1f);
	if (value != 0x01 && value != 0x0b) {
		uint8_t alt = (uint8_t)((pc >> 8) & 0x1f);

		if (alt == 0x01 || alt == 0x0b)
			value = alt;
	}
	*type = value;
	return true;
}

static bool audio_scan_bitstream(struct audio_stream *as, const uint8_t *data,
				 size_t bytes)
{
	for (size_t i = 0; i + 6 <= bytes; i++) {
		enum audio_bitstream_kind kind;
		uint8_t type = 0;

		if (!audio_parse_iec61937_preamble(data + i, &type))
			continue;

		/*
		 * Type 0x00 is a NULL/padding burst.  It is still a valid IEC 61937
		 * preamble and MUST count as bitstream, otherwise a run of padding
		 * bursts looks like clean LPCM.  Optionally name the codec from the
		 * AC-3 sync word that follows an unreliable Pc word.
		 */
		if (type == 0x00) {
			/* Payload words are LSB-first: AC-3 sync 0x0B77 reads 77 0B. */
			if (i + 10 <= bytes && data[i + 8] == 0x77 &&
			    data[i + 9] == 0x0b) {
				if (as->bitstream != AUDIO_BITSTREAM_AC3) {
					as->bitstream = AUDIO_BITSTREAM_AC3;
					as->bitstream_type = 0x01;
					printf("[AUDIO] Bitstream detected: %s (NULL burst with AC-3 sync, muted)\n",
					       audio_bitstream_name(AUDIO_BITSTREAM_AC3));
				}
			}
			return true;
		}

		switch (type) {
		case 0x01:
			kind = AUDIO_BITSTREAM_AC3;
			break;
		case 0x0b:
			kind = AUDIO_BITSTREAM_DTS;
			break;
		default:
			kind = AUDIO_BITSTREAM_OTHER;
			break;
		}

		if (kind != as->bitstream || type != as->bitstream_type) {
			as->bitstream = kind;
			as->bitstream_type = type;
			printf("[AUDIO] Bitstream detected: %s (IEC 61937 type 0x%02x, muted)\n",
			       audio_bitstream_name(kind), type);
		}
		return true;
	}

	return false;
}

/*
 * Remote audio gain.  The value is published as raw float bits so the audio
 * worker can read it without a lock; g_audio_gain_current is worker-private.
 */
#define AUDIO_GAIN_RAMP_MS	20U
#define AUDIO_GAIN_MAX		1.5f

static float g_audio_gain_current = 1.0f;
static uint8_t g_gain_scratch[65536];

static void audio_hotkey_report(SDL_Window *window)
{
	uint32_t bits = __atomic_load_n(&g_audio_gain_bits, __ATOMIC_RELAXED);
	bool muted = __atomic_load_n(&g_audio_mute_flag, __ATOMIC_RELAXED) != 0;
	int percent = (int)(float_from_bits(bits) * 100.0f + 0.5f);

	printf("[AUDIO] Volume: %d%% %s\n", percent, muted ? "(Muted)" : "");
	fflush(stdout);

	if (window) {
		char title[128];

		snprintf(title, sizeof(title),
			 "EverLive [USERSPACE VFIO] — Volume: %d%%%s", percent,
			 muted ? " (Muted)" : "");
		SDL_SetWindowTitle(window, title);
	}
}

void audio_hotkey_set_gain(float delta, SDL_Window *window)
{
	uint32_t bits = __atomic_load_n(&g_audio_gain_bits, __ATOMIC_RELAXED);
	float gain = float_from_bits(bits) + delta;

	if (gain > AUDIO_GAIN_MAX)
		gain = AUDIO_GAIN_MAX;
	if (gain < 0.0f)
		gain = 0.0f;

	__atomic_store_n(&g_audio_gain_bits, float_to_bits(gain),
			 __ATOMIC_RELAXED);
	/* Turning volume up automatically unmutes if muted */
	if (delta > 0.0f)
		__atomic_store_n(&g_audio_mute_flag, 0, __ATOMIC_RELAXED);

	audio_hotkey_report(window);
}

void audio_hotkey_toggle_mute(SDL_Window *window)
{
	int muted = __atomic_load_n(&g_audio_mute_flag, __ATOMIC_RELAXED) ? 0 : 1;

	__atomic_store_n(&g_audio_mute_flag, muted, __ATOMIC_RELAXED);
	audio_hotkey_report(window);
}

/*
 * Scale a PCM block by the remote gain with a short linear ramp, so slider
 * moves and mute toggles never click.  Returns the buffer to queue: the
 * caller's data at unity gain, otherwise the shared scratch block.
 *
 * Only the audio worker calls this, so the scratch needs no locking.
 */
static const void *audio_apply_gain(struct audio_stream *as, const void *data,
				    size_t bytes)
{
	uint32_t bits = __atomic_load_n(&g_audio_gain_bits, __ATOMIC_RELAXED);
	bool muted = __atomic_load_n(&g_audio_mute_flag, __ATOMIC_RELAXED) != 0;
	float target = muted ? 0.0f : float_from_bits(bits);
	float current = g_audio_gain_current;
	size_t sample_bytes = as->playback.bits > 16 ? 4U : 2U;
	size_t samples, ramp_samples, i;
	uint8_t *dst;
	float delta;

	if (current == target && target == 1.0f)
		return data;	/* unity: nothing to do */
	if (!bytes || bytes > sizeof(g_gain_scratch))
		return data;

	if (target > AUDIO_GAIN_MAX)
		target = AUDIO_GAIN_MAX;
	if (target < 0.0f)
		target = 0.0f;

	samples = bytes / sample_bytes;
	if (!samples)
		return data;

	ramp_samples = (size_t)as->playback.rate * AUDIO_GAIN_RAMP_MS / 1000U;
	if (!ramp_samples)
		ramp_samples = 1;

	delta = (target - current) / (float)ramp_samples;
	memcpy(g_gain_scratch, data, bytes);
	dst = g_gain_scratch;

	unsigned int channels = as->playback.channels ? as->playback.channels : 2U;

	for (i = 0; i < samples; i++) {
		if ((i % channels) == 0 && current != target) {
			current += delta;
			if ((delta > 0.0f && current > target) ||
			    (delta < 0.0f && current < target))
				current = target;
		}

		if (sample_bytes == 2) {
			int16_t v;
			float scaled;

			memcpy(&v, dst + i * 2U, sizeof(v));
			scaled = (float)v * current;
			if (scaled > 32767.0f)
				scaled = 32767.0f;
			if (scaled < -32768.0f)
				scaled = -32768.0f;
			v = (int16_t)lrintf(scaled);
			memcpy(dst + i * 2U, &v, sizeof(v));
		} else {
			int32_t v;
			float scaled;

			memcpy(&v, dst + i * 4U, sizeof(v));
			scaled = (float)v * current;
			if (scaled > 2147483520.0f)
				scaled = 2147483520.0f;
			if (scaled < -2147483648.0f)
				scaled = -2147483648.0f;
			v = (int32_t)lrintf(scaled);
			memcpy(dst + i * 4U, &v, sizeof(v));
		}
	}

	g_audio_gain_current = current;
	return dst;
}

/* Soft queue feedback: positive compensation adds output samples.  Smooth
 * the measured queue to avoid chasing individual DMA/SDL periods. */
static void audio_drift_adjust(struct audio_playback *p, uint32_t queued,
                               const void **data, size_t *bytes)
{
	AVChannelLayout layout;
	enum AVSampleFormat fmt;
	const uint8_t *in[1];
	uint8_t *out[1];
	int frames, capacity, produced, delta;
	double ms, alpha, correction;
	size_t needed;

	if (p->drift_failed || !p->bytes_per_frame || p->rate <= 0 ||
	    *bytes % p->bytes_per_frame ||
	    *bytes / p->bytes_per_frame > INT_MAX)
		return;
	frames = (int)(*bytes / p->bytes_per_frame);
	if (!frames)
		return;
	if (!p->drift_swr) {
		fmt = p->bits > 16 ? AV_SAMPLE_FMT_S32 : AV_SAMPLE_FMT_S16;
		av_channel_layout_default(&layout, p->channels);
		int ret = swr_alloc_set_opts2(&p->drift_swr, &layout, fmt,
		                             p->rate, &layout, fmt, p->rate, 0, NULL);
		av_channel_layout_uninit(&layout);
		if (ret < 0 || !p->drift_swr ||
		    av_opt_set_int(p->drift_swr, "flags", SWR_FLAG_RESAMPLE, 0) < 0 ||
		    swr_init(p->drift_swr) < 0)
			goto failed;
	}
	correction = 0.0;
	if (p->primed) {
		ms = 1000.0 * queued / ((double)p->rate * p->bytes_per_frame);
		alpha = (double)frames / (3.0 * p->rate + frames);
		if (!p->drift_valid) {
			p->drift_queue_ms = AUDIO_CUSHION_MS;
			p->drift_valid = true;
		}
		p->drift_queue_ms += alpha * (ms - p->drift_queue_ms);
		correction = (AUDIO_CUSHION_MS - p->drift_queue_ms) / 12000.0;
		if (correction > 0.005) correction = 0.005;
		if (correction < -0.005) correction = -0.005;
	} else {
		p->drift_valid = false;
	}
	delta = (int)lrint(correction * p->rate);
	if (swr_set_compensation(p->drift_swr, delta, p->rate) < 0)
		goto failed;
	capacity = swr_get_out_samples(p->drift_swr, frames);
	if (capacity <= 0 || (size_t)capacity > UINT32_MAX / p->bytes_per_frame)
		goto failed;
	needed = (size_t)capacity * p->bytes_per_frame;
	if (needed > p->drift_capacity) {
		uint8_t *buf = realloc(p->drift_buf, needed);
		if (!buf) goto failed;
		p->drift_buf = buf;
		p->drift_capacity = needed;
	}
	in[0] = *data;
	out[0] = p->drift_buf;
	produced = swr_convert(p->drift_swr, out, capacity, in, frames);
	if (produced < 0)
		goto failed;
	*data = p->drift_buf;
	*bytes = (size_t)produced * p->bytes_per_frame;
	return;

failed:
	pr_warn("SDL audio: adaptive resampler failed; using original PCM");
	swr_free(&p->drift_swr);
	p->drift_failed = true;
}

static void audio_queue_pcm_bytes(struct audio_stream *as, const void *data,
				  size_t bytes)
{
	struct audio_playback *playback = &as->playback;
	uint32_t max_queued;
	uint32_t target_queued;
	uint32_t queued;

	if (!playback->dev || !bytes)
		return;

	max_queued = (uint32_t)((uint64_t)playback->rate *
				playback->bytes_per_frame *
				AUDIO_QUEUE_LIMIT_MS / 1000U);
	target_queued = (uint32_t)((uint64_t)playback->rate *
				   playback->bytes_per_frame *
				   AUDIO_CUSHION_MS / 1000U);
	queued = SDL_GetQueuedAudioSize(playback->dev);

	/*
	 * Drift/underrun protection: if the device ran dry, pause it and rebuild
	 * the cushion instead of restarting from an empty queue (audible hitch).
	 */
	if (playback->primed && queued == 0) {
		SDL_PauseAudioDevice(playback->dev, 1);
		playback->primed = false;
		playback->drift_valid = false;
		as->underruns++;
	}

	if (queued >= max_queued) {
		as->dropped_blocks++;
		return;
	}

	data = audio_apply_gain(as, data, bytes);
	audio_drift_adjust(playback, queued, &data, &bytes);
	if (!bytes) {
		as->queued_blocks++;
		return;
	}

	/*
	 * Mirror exactly what SDL is about to play.  The tap normalises to S16
	 * and never feeds back into the playback path.
	 */
	everlive_audio_tap_write(data, bytes, (unsigned int)playback->bits);

	if (SDL_QueueAudio(playback->dev, data, (Uint32)bytes) < 0) {
		if (!playback->queue_error_reported) {
			pr_warn("SDL audio: SDL_QueueAudio failed: %s",
				SDL_GetError());
			playback->queue_error_reported = true;
		}
		return;
	}

	as->queued_blocks++;

	if (!playback->primed) {
		queued = SDL_GetQueuedAudioSize(playback->dev);
		if (target_queued && queued >= target_queued) {
			SDL_PauseAudioDevice(playback->dev, 0);
			playback->primed = true;
		}
	}
}

static enum gc573_bitstream_codec audio_bitstream_codec_for_kind(
		enum audio_bitstream_kind kind)
{
	switch (kind) {
	case AUDIO_BITSTREAM_AC3:
		return GC573_BITSTREAM_CODEC_AC3;
	case AUDIO_BITSTREAM_DTS:
		return GC573_BITSTREAM_CODEC_DTS;
	default:
		return GC573_BITSTREAM_CODEC_NONE;
	}
}

static bool audio_bitstream_prepare(struct audio_stream *as)
{
	enum gc573_bitstream_codec codec =
		audio_bitstream_codec_for_kind(as->bitstream);
	unsigned int out_channels = audio_output_channels(as->format_channels);

	if (codec == GC573_BITSTREAM_CODEC_NONE)
		return false;

	/*
	 * Open the device first: it may fall back to stereo, and the decoder has
	 * to produce exactly the layout the device accepted.  A mismatch would
	 * hand SDL 6-channel frames with a 2-channel frame size.
	 */
	if (as->playback.dev &&
	    (as->playback.rate != 48000 || as->playback.bits != 16 ||
	     as->playback.channels != out_channels))
		audio_close_device(&as->playback);
	if (!as->playback.dev &&
	    audio_open_device(&as->playback, 48000, 16, out_channels) < 0)
		return false;
	if (as->playback.dev)
		out_channels = as->playback.channels;

	if (!as->bt_ready || as->bt_codec != codec ||
	    as->bt_channels != out_channels) {
		if (as->bt_ready) {
			gc573_bitstream_decoder_close(&as->bt);
			as->bt_ready = false;
		}
		if (gc573_bitstream_decoder_init(&as->bt, codec, 48000,
						 (int)out_channels) < 0) {
			if (!as->bt_error_reported) {
				pr_warn("Bitstream: libavcodec has no usable %s decoder; output stays muted",
					codec == GC573_BITSTREAM_CODEC_AC3 ?
					"AC-3" : "DTS");
				as->bt_error_reported = true;
			}
			return false;
		}
		as->bt_ready = true;
		as->bt_codec = codec;
		as->bt_channels = out_channels;
		as->bt_error_reported = false;
		pr_info("Bitstream: %s decoder ready -> 48000 Hz %u ch S16",
			codec == GC573_BITSTREAM_CODEC_AC3 ? "AC-3" : "DTS",
			out_channels);
	}

	return true;
}

static void audio_bitstream_decode(struct audio_stream *as,
				   const void *data, size_t bytes)
{
	size_t out_bytes;

	if (!as->bt_ready || !as->playback.dev ||
	    !as->playback.scratch || !as->playback.scratch_size)
		return;

	out_bytes = as->playback.scratch_size;
	if (gc573_bitstream_decoder_feed(&as->bt, data, bytes,
					 as->playback.scratch,
					 &out_bytes) < 0)
		return;
	if (!out_bytes)
		return;

	as->bt_playing = true;
	audio_queue_pcm_bytes(as, as->playback.scratch, out_bytes);
}

static size_t audio_unpack_block(struct audio_stream *as, const void *data,
				 size_t bytes,
				 enum gc573_bitstream_word_align align)
{
	unsigned int frame_bytes;

	if (!as->bitstream_buf || !as->bitstream_buf_size)
		return 0;

	frame_bytes = as->dma.dma_channels * as->dma.sample_bytes;
	return gc573_bitstream_unpack_iec_words(
		data, bytes, frame_bytes, as->dma.sample_bytes, align,
		as->bitstream_buf, as->bitstream_buf_size);
}

static void audio_queue_block(struct audio_stream *as, const void *data,
			      size_t bytes)
{
	struct audio_playback *playback = &as->playback;
	const uint8_t *scan_data = data;
	size_t scan_bytes = bytes;
	bool unambiguous_lpcm;
	bool decode_mode;
	bool preamble;
	size_t out_bytes;

	/*
	 * HDMI carries IEC 61937 in the first two channels.  An S24_3LE carrier
	 * stores the 16-bit words MSB-aligned, so Pa and Pb are separated by a
	 * padding byte.  Compact the words into a plain 16-bit stream first;
	 * S16 carriers only need the first two channels copied.
	 */
	if (as->dma.sample_bytes >= 2 && as->dma.dma_channels >= 2 &&
	    as->bitstream_buf && as->bitstream_buf_size) {
		if (as->dma.sample_bytes == 3) {
			if (!as->word_align_known) {
				size_t n = audio_unpack_block(as, data, bytes,
						GC573_BITSTREAM_WORD_MSB);

				if (gc573_bitstream_has_preamble(as->bitstream_buf, n)) {
					as->word_align = GC573_BITSTREAM_WORD_MSB;
					as->word_align_known = true;
				} else {
					n = audio_unpack_block(as, data, bytes,
						GC573_BITSTREAM_WORD_LSB);
					if (gc573_bitstream_has_preamble(as->bitstream_buf, n)) {
						as->word_align = GC573_BITSTREAM_WORD_LSB;
						as->word_align_known = true;
					}
				}
			}
			scan_bytes = audio_unpack_block(as, data, bytes,
					as->word_align_known ? as->word_align :
					GC573_BITSTREAM_WORD_MSB);
		} else {
			scan_bytes = audio_unpack_block(as, data, bytes,
					GC573_BITSTREAM_WORD_MSB);
		}
		if (scan_bytes)
			scan_data = as->bitstream_buf;
		else
			scan_bytes = bytes;
	}

	/*
	 * Inspect every block first.  Any IEC 61937 preamble - including type
	 * 0x00 NULL/padding bursts - switches the stream into decoder mode and
	 * must never be mistaken for clean LPCM.
	 */
	preamble = audio_scan_bitstream(as, scan_data, scan_bytes);
	unambiguous_lpcm = as->format_channels >= 8 &&
			   as->format_bits == 16;

	if (preamble) {
		if (!as->preamble_muted) {
			printf("[AUDIO] IEC 61937 preamble found; routing through the compressed decoder\n");
			if (playback->dev)
				SDL_ClearQueuedAudio(playback->dev);
		}
		as->preamble_muted = true;
		as->lpcm_verified = false;
		as->clean_blocks = 0;
	} else if (!as->lpcm_verified) {
		/*
		 * No preamble in this block, so it is a candidate for LPCM.  The
		 * 8ch/16-bit carrier is unambiguous and trusted at once; ambiguous
		 * carriers (2ch, 24-bit) stay silent for a confirmation window so a
		 * streamer that starts mid-burst cannot leak compressed data.  After a
		 * detected bitstream the window is longer, because some sources send
		 * a few hundred ms of digital silence before LPCM resumes.
		 */
		unsigned int verify_blocks =
			as->preamble_muted ? AUDIO_LPCM_CONFIRM_BLOCKS :
					     AUDIO_LPCM_START_BLOCKS;

		as->clean_blocks++;
		if (unambiguous_lpcm || as->clean_blocks >= verify_blocks) {
			bool was_muted = as->preamble_muted;

			as->preamble_muted = false;
			as->lpcm_verified = true;
			as->bt_playing = false;
			if (as->bt_ready) {
				gc573_bitstream_decoder_close(&as->bt);
				as->bt_ready = false;
				as->bt_codec = GC573_BITSTREAM_CODEC_NONE;
				as->bt_channels = 0;
			}
			if (was_muted)
				printf("[AUDIO] LPCM confirmed after %u clean blocks; switching back to PCM\n",
				       as->clean_blocks);
			as->clean_blocks = 0;
		}
	}

	decode_mode = as->non_pcm || preamble ||
		      (as->preamble_muted && !unambiguous_lpcm);

	if (decode_mode) {
		/* S24: do not feed a wrong word alignment into the decoder. */
		if (as->dma.sample_bytes == 3 && !as->word_align_known)
			return;
		if (audio_bitstream_prepare(as))
			audio_bitstream_decode(as, scan_data, scan_bytes);
		return;
	}

	/* Ambiguous carriers stay silent until the LPCM window confirmed. */
	if (!as->lpcm_verified)
		return;

	if (!playback->dev)
		return;

	out_bytes = audio_convert_pcm(&as->dma, playback->channels, data, bytes,
				      playback->scratch,
				      playback->scratch_size);
	if (!out_bytes)
		return;

	if (as->dma.sample_bits == 16) {
		for (size_t i = 0; i + 1 < out_bytes; i += 2) {
			int16_t sample = (int16_t)(playback->scratch[i] |
						   playback->scratch[i + 1] << 8);
			uint32_t magnitude = sample < 0 ?
					     (uint32_t)(-(int32_t)sample) :
					     (uint32_t)sample;

			if (magnitude > as->peak)
				as->peak = magnitude;
		}
	} else {
		for (size_t i = 0; i + 3 < out_bytes; i += 4) {
			int32_t sample;
			uint32_t magnitude;

			memcpy(&sample, playback->scratch + i, sizeof(sample));
			magnitude = sample < 0 ?
				    (uint32_t)(-(int64_t)sample) :
				    (uint32_t)sample;
			if (magnitude > as->peak)
				as->peak = magnitude;
		}
	}

	audio_queue_pcm_bytes(as, playback->scratch, out_bytes);
}

static void audio_stop_capture_locked(struct audio_stream *as)
{
	/* Drop transitional samples immediately, before the DMA stop wait. */
	if (as->playback.dev)
		SDL_ClearQueuedAudio(as->playback.dev);
	if (as->dma_ready && as->dma.streaming)
		gc573_user_audio_stop(&as->dma);
	audio_close_device(&as->playback);
	as->streaming = false;
	as->non_pcm = false;
	as->lpcm_verified = false;
	as->clean_blocks = 0;
	as->bt_playing = false;
	as->word_align_known = false;
	if (as->bt_ready) {
		gc573_bitstream_decoder_close(&as->bt);
		as->bt_ready = false;
		as->bt_codec = GC573_BITSTREAM_CODEC_NONE;
		as->bt_channels = 0;
	}
	/*
	 * preamble_muted and the detected codec deliberately survive a format
	 * change.  The PS5 reports b0 bit6 = 0 even for AC-3, so a restart must
	 * never fall back to unverified PCM playback.
	 */
	as->format_rate = 0;
	as->format_channels = 0;
	as->format_bits = 0;
	as->format_lost_since = 0;
	as->format_wait_since = 0;
	as->format_wait_reported = false;
	as->dma_blocks = 0;
	as->queued_blocks = 0;
	as->dropped_blocks = 0;
	as->underruns = 0;
	as->last_dma_blocks = 0;
	as->last_queued_blocks = 0;
	as->last_dropped_blocks = 0;
	as->peak = 0;
}

void audio_stop_capture(struct audio_stream *as)
{
	if (as->lock_ready)
		pthread_mutex_lock(&as->lock);
	audio_stop_capture_locked(as);
	if (as->lock_ready)
		pthread_mutex_unlock(&as->lock);
}

/*
 * Apply a playback-layout change at run time (CLI setup or audio.channels.set).
 *
 * Only the SDL device is re-opened: the DMA ring, the FPGA audio engine and the
 * video pipeline are untouched, so the stream does not stall.  The worker
 * drains DMA under as->lock and audio_handle_format() runs on the render
 * thread, so holding the lock here guarantees the descriptor cannot be swapped
 * while audio_queue_block() is inside it.
 */
static void audio_switch_layout(struct audio_stream *as,
				const struct gc573_user_audio_format *format,
				uint64_t now)
{
	unsigned int want = audio_output_channels(format->channels);
	unsigned int rate;
	unsigned int bits;

	as->layout_seq = __atomic_load_n(&g_audio_layout_seq, __ATOMIC_ACQUIRE);
	if (!as->playback.dev || want == as->playback.channels)
		return;
	if (as->layout_retry_ms && now < as->layout_retry_ms)
		return;

	/* Compressed streams always play from the fixed 48 kHz S16 decoder. */
	rate = as->non_pcm ? 48000 : format->rate_hz;
	bits = as->non_pcm ? 16 : format->sample_bits;

	if (as->lock_ready)
		pthread_mutex_lock(&as->lock);
	audio_close_device(&as->playback);
	/* The decoder is re-armed for the new layout on its next burst. */
	as->bt_channels = 0;
	if (audio_open_device(&as->playback, rate, bits, want) < 0) {
		if (as->lock_ready)
			pthread_mutex_unlock(&as->lock);
		as->layout_retry_ms = now + AUDIO_RETRY_MS;
		pr_warn("HDMI audio: layout switch to %u ch failed; retrying",
			want);
		return;
	}
	if (as->lock_ready)
		pthread_mutex_unlock(&as->lock);

	as->layout_retry_ms = 0;
	as->peak = 0;
	pr_info("HDMI audio: live layout switch to %u ch (%s, source %u ch)",
		as->playback.channels,
		audio_channel_layout_name(as->playback.channels),
		format->channels);
}

static void audio_handle_format(struct audio_stream *as,
				const struct gc573_user_audio_format *format,
				uint64_t now)
{
	bool bitstream = format->non_pcm;
	bool decode_capable;
	bool channels_ok;
	bool rate_ok;

	if (!format->valid) {
		if (as->streaming) {
			if (!as->format_lost_since)
				as->format_lost_since = now;
			else if (now - as->format_lost_since >=
				 AUDIO_LOST_STOP_MS) {
				pr_info("HDMI audio absent for %u ms; stopping audio capture",
					AUDIO_LOST_STOP_MS);
				audio_stop_capture(as);
			}
		} else if (!as->format_wait_since) {
			as->format_wait_since = now;
		} else if (!as->format_wait_reported &&
			   now - as->format_wait_since >=
				   AUDIO_FORMAT_WAIT_MS) {
			pr_info("HDMI audio: receiver reports no playable stream after %u ms; "
				"check the source's HDMI audio output (Linear PCM, 2 ch)",
				AUDIO_FORMAT_WAIT_MS);
			as->format_wait_reported = true;
		}
		return;
	}

	as->format_wait_since = 0;
	as->format_wait_reported = false;
	as->format_lost_since = 0;
	channels_ok = format->channels == 2 || format->channels == 6 ||
		      format->channels == 8;
	rate_ok = format->rate_hz == 32000 || format->rate_hz == 44100 ||
		  format->rate_hz == 48000;
	if (!channels_ok || !rate_ok ||
	    (format->sample_bits != 16 && format->sample_bits != 24) ||
	    (!bitstream && format->transport != 0)) {
		if (!as->unsupported_reported) {
			pr_warn("HDMI audio format not playable: %u Hz, %u ch, "
				"%u-bit, transport %u%s; audio disabled",
				format->rate_hz, format->channels,
				format->sample_bits, format->transport,
				bitstream ? " (non-PCM)" : "");
			as->unsupported_reported = true;
		}
		if (as->streaming)
			audio_stop_capture(as);
		return;
	}
	as->unsupported_reported = false;

	/*
	 * A layout change from audio.channels.set re-opens only the SDL device;
	 * the DMA ring, the FPGA audio engine and the video path keep running.
	 */
	if (as->streaming &&
	    as->layout_seq !=
		    __atomic_load_n(&g_audio_layout_seq, __ATOMIC_ACQUIRE))
		audio_switch_layout(as, format, now);

	if (as->streaming && as->format_rate == format->rate_hz &&
	    as->format_channels == format->channels &&
	    as->format_bits == format->sample_bits &&
	    as->non_pcm == bitstream)
		return;

	if (as->streaming) {
		pr_info("HDMI audio format changed; restarting capture");
		audio_stop_capture(as);
	}

	if (!as->sdl_ready || !as->dma_ready || now < as->retry_after)
		return;

	/*
	 * Compressed audio is decoded to 48 kHz S16 stereo.  Only a non-PCM
	 * channel status pre-opens the device in the decoder format; ordinary
	 * LPCM keeps the source rate so nothing plays at the wrong pitch.
	 * audio_bitstream_prepare() reopens the device at 48 kHz/16-bit as soon
	 * as the first IEC 61937 preamble is detected.
	 */
	decode_capable = bitstream;
	if (audio_open_device(&as->playback,
			      decode_capable ? 48000 : format->rate_hz,
			      decode_capable ? 16 : format->sample_bits,
			      audio_output_channels(format->channels)) < 0) {
		as->retry_after = now + AUDIO_RETRY_MS;
		return;
	}

	if (gc573_user_audio_start(&as->dma, format->rate_hz,
				   format->channels,
				   format->sample_bits) < 0) {
		pr_warn("HDMI audio DMA start failed for %u Hz, %u ch, %u-bit",
			format->rate_hz, format->channels,
			format->sample_bits);
		audio_close_device(&as->playback);
		as->retry_after = now + AUDIO_RETRY_MS;
		return;
	}

	if (as->lock_ready)
		pthread_mutex_lock(&as->lock);
	as->streaming = true;
	as->non_pcm = bitstream;
	as->lpcm_verified = false;
	as->clean_blocks = 0;
	if (bitstream)
		as->preamble_muted = true;
	as->format_rate = format->rate_hz;
	as->format_channels = format->channels;
	as->format_bits = format->sample_bits;
	as->retry_after = 0;
	if (as->lock_ready)
		pthread_mutex_unlock(&as->lock);

	if (bitstream)
		printf("[AUDIO] Bitstream stream active (%u Hz, non-PCM); decoding to stereo\n",
		       format->rate_hz);
}

void audio_poll_format(struct audio_stream *as, void *bar0,
			      uint64_t now)
{
	struct gc573_user_audio_format format = { 0 };
	int ret;

	if (!as->sdl_ready)
		return;

	ret = gc573_user_it6805_audio_poll(bar0, &format);
	if (ret < 0) {
		if (now - as->last_error_ms >= 5000) {
			pr_warn("IT6805 audio poll failed: %d", ret);
			as->last_error_ms = now;
		}
		return;
	}
	audio_handle_format(as, &format, now);
}

void audio_drain_dma(struct audio_stream *as)
{
	const void *data;
	size_t bytes;

	if (!as->dma_ready || !as->streaming)
		return;

	for (unsigned int i = 0; i < 4; i++) {
		int ret = gc573_user_audio_poll(&as->dma, &data, &bytes);

		if (ret <= 0)
			break;
		as->dma_blocks++;
		audio_queue_block(as, data, bytes);
	}
}

/*
 * The FPGA has only two 20 ms audio ping-pong slots.  Draining them from the
 * render loop lets SDL_RenderPresent() (VSync/compositor) starve the ring and
 * produce audible dropouts, so a dedicated worker polls every few ms.
 */
static void *audio_worker_thread(void *arg)
{
	struct audio_stream *as = arg;
	const struct timespec delay = {
		.tv_sec = 0,
		.tv_nsec = (long)AUDIO_DMA_POLL_MS * 1000000L,
	};

	for (;;) {
		pthread_mutex_lock(&as->lock);
		if (as->worker_stop) {
			pthread_mutex_unlock(&as->lock);
			break;
		}
		audio_drain_dma(as);
		pthread_mutex_unlock(&as->lock);
		nanosleep(&delay, NULL);
	}

	return NULL;
}

int audio_worker_start(struct audio_stream *as)
{
	if (!as->lock_ready) {
		if (pthread_mutex_init(&as->lock, NULL) != 0)
			return -1;
		as->lock_ready = true;
	}

	as->worker_stop = false;
	if (pthread_create(&as->worker, NULL, audio_worker_thread, as) != 0)
		return -1;

	as->worker_started = true;
	return 0;
}

void audio_worker_stop(struct audio_stream *as)
{
	if (!as->worker_started)
		return;

	pthread_mutex_lock(&as->lock);
	as->worker_stop = true;
	pthread_mutex_unlock(&as->lock);
	pthread_join(as->worker, NULL);
	as->worker_started = false;
}

void audio_cleanup(struct audio_stream *as)
{
	audio_worker_stop(as);
	audio_stop_capture(as);
	free(as->playback.scratch);
	as->playback.scratch = NULL;
	as->playback.scratch_size = 0;
	free(as->bitstream_buf);
	as->bitstream_buf = NULL;
	as->bitstream_buf_size = 0;
	if (as->dma_ready) {
		gc573_user_audio_cleanup(&as->dma);
		as->dma_ready = false;
	}
}

void stream_reset_audio(struct audio_stream *as)
{
	/*
	 * A video handshake invalidates both the FPGA audio engine and the
	 * IT6805 audio path.  Stop the capture (and close the SDL device) so the
	 * next valid format really restarts DMA instead of being swallowed by the
	 * "format unchanged" early return in audio_handle_format().
	 */
	audio_stop_capture(as);

	as->last_it6805_poll = 0;
	as->last_dma_poll = 0;
	as->retry_after = 0;
	as->unsupported_reported = false;
	as->format_lost_since = 0;
	as->format_wait_since = 0;
	as->format_wait_reported = false;
	as->last_error_ms = 0;
}

/*
 * A signal change must survive two consecutive probes before the expensive
 * full measurement and DMA reconfiguration run.  Rate-only candidates keep
 * accumulating across cheap timing probes, which carry no rate measurement.
 */

void audio_bump_layout_seq(void)
{
	__atomic_add_fetch(&g_audio_layout_seq, 1, __ATOMIC_RELEASE);
}

void audio_log_tick(struct audio_stream *as)
{
	if (as->streaming && as->bt_playing) {
		printf("[AUDIO] Decoding %s -> %s | bursts %lu | frames %lu | errors %lu\n",
		       audio_bitstream_name(as->bitstream),
		       audio_channel_layout_name(as->playback.channels ?
						 as->playback.channels : 2U),
		       (unsigned long)as->bt.bursts,
		       (unsigned long)as->bt.frames_decoded,
		       (unsigned long)as->bt.decode_errors);
	} else if (as->streaming && audio_output_muted(as)) {
		uint64_t dma_delta = as->dma_blocks - as->last_dma_blocks;

		printf("[AUDIO] %s (muted) | DMA %lu blocks/s | SDL output disabled\n",
		       as->non_pcm || as->preamble_muted ?
		       audio_bitstream_name(as->bitstream) :
		       "LPCM verification",
		       (unsigned long)dma_delta);
		as->last_dma_blocks = as->dma_blocks;
	} else if (as->streaming && as->playback.dev) {
		uint64_t dma_delta = as->dma_blocks - as->last_dma_blocks;
		uint64_t queued_delta = as->queued_blocks - as->last_queued_blocks;
		uint64_t dropped_delta = as->dropped_blocks - as->last_dropped_blocks;

		printf("[AUDIO] %u Hz %u ch %u-bit | DMA %lu blocks/s | queued %lu/s | dropped %lu/s | underruns %lu | SDL %u B | peak %u\n",
		       as->format_rate,
		       as->format_channels,
		       as->format_bits,
		       (unsigned long)dma_delta,
		       (unsigned long)queued_delta,
		       (unsigned long)dropped_delta,
		       (unsigned long)as->underruns,
		       SDL_GetQueuedAudioSize(as->playback.dev),
		       as->peak);
		as->last_dma_blocks = as->dma_blocks;
		as->last_queued_blocks = as->queued_blocks;
		as->last_dropped_blocks = as->dropped_blocks;
		as->peak = 0;
	}
}
