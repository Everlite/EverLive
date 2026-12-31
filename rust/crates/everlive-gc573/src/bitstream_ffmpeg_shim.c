/* SPDX-License-Identifier: GPL-2.0-only */
/*
 * Version-portable FFmpeg C shim for everlive-gc573.
 *
 * Isolates all version-dependent FFmpeg struct layouts (AVFrame, AVPacket,
 * AVChannelLayout), codec IDs, and swresample channel-layout APIs behind an
 * opaque pointer ABI so everlive-gc573 builds and runs cleanly across
 * FFmpeg 4.4 (libavutil 56 / libswresample 3) through FFmpeg 6/7/8/9.
 */

#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/channel_layout.h>
#include <libavutil/frame.h>
#include <libavutil/mathematics.h>
#include <libavutil/opt.h>
#include <libavutil/version.h>
#include <libswresample/swresample.h>

#define EVERLIVE_FF_CODEC_AC3    1
#define EVERLIVE_FF_CODEC_EAC3   2
#define EVERLIVE_FF_CODEC_DTS    3
#define EVERLIVE_FF_CODEC_TRUEHD 4
#define EVERLIVE_FF_CODEC_MLP    5

#define EVERLIVE_SWR_FLAG_RESAMPLE 1LL

#if LIBAVUTIL_VERSION_MAJOR >= 57 && LIBSWRESAMPLE_VERSION_MAJOR >= 4
#define EVERLIVE_FF_NEW_CH_LAYOUT 1
#else
#define EVERLIVE_FF_NEW_CH_LAYOUT 0
#endif

typedef struct everlive_ff_bitstream {
    AVCodecContext *codec_ctx;
    AVFrame *frame;
    AVPacket *pkt;
    SwrContext *swr_ctx;

    int out_rate_hz;
    int out_channels;
    int in_rate_hz;
    int in_format;
#if EVERLIVE_FF_NEW_CH_LAYOUT
    AVChannelLayout in_layout;
#else
    int64_t in_ch_layout;
#endif
} everlive_ff_bitstream_t;

typedef struct everlive_ff_drift_swr {
    SwrContext *swr;
} everlive_ff_drift_swr_t;

static enum AVCodecID map_codec_tag(int codec_tag)
{
    switch (codec_tag) {
    case EVERLIVE_FF_CODEC_AC3:
        return AV_CODEC_ID_AC3;
    case EVERLIVE_FF_CODEC_EAC3:
        return AV_CODEC_ID_EAC3;
    case EVERLIVE_FF_CODEC_DTS:
        return AV_CODEC_ID_DTS;
    case EVERLIVE_FF_CODEC_TRUEHD:
        return AV_CODEC_ID_TRUEHD;
    case EVERLIVE_FF_CODEC_MLP:
        return AV_CODEC_ID_MLP;
    default:
        return AV_CODEC_ID_NONE;
    }
}

void everlive_ff_bitstream_close(everlive_ff_bitstream_t *dec)
{
    if (!dec) {
        return;
    }
    swr_free(&dec->swr_ctx);
    av_frame_free(&dec->frame);
    av_packet_free(&dec->pkt);
    avcodec_free_context(&dec->codec_ctx);
#if EVERLIVE_FF_NEW_CH_LAYOUT
    av_channel_layout_uninit(&dec->in_layout);
#else
    dec->in_ch_layout = 0;
#endif
    free(dec);
}

int everlive_ff_bitstream_open(int codec_tag, int out_rate_hz, int out_channels,
                               everlive_ff_bitstream_t **out_dec)
{
    enum AVCodecID codec_id;
    const AVCodec *codec;
    everlive_ff_bitstream_t *dec;

    if (!out_dec || out_rate_hz <= 0 || out_channels <= 0) {
        return -EINVAL;
    }
    *out_dec = NULL;

    codec_id = map_codec_tag(codec_tag);
    if (codec_id == AV_CODEC_ID_NONE) {
        return -EINVAL;
    }

    codec = avcodec_find_decoder(codec_id);
    if (!codec) {
        return -ENOSYS;
    }

    dec = (everlive_ff_bitstream_t *)calloc(1, sizeof(*dec));
    if (!dec) {
        return -ENOMEM;
    }
    dec->out_rate_hz = out_rate_hz;
    dec->out_channels = out_channels;

    dec->codec_ctx = avcodec_alloc_context3(codec);
    if (!dec->codec_ctx) {
        everlive_ff_bitstream_close(dec);
        return -ENOMEM;
    }

    if (avcodec_open2(dec->codec_ctx, codec, NULL) < 0) {
        everlive_ff_bitstream_close(dec);
        return -EIO;
    }

    dec->frame = av_frame_alloc();
    dec->pkt = av_packet_alloc();
    if (!dec->frame || !dec->pkt) {
        everlive_ff_bitstream_close(dec);
        return -ENOMEM;
    }

    *out_dec = dec;
    return 0;
}

static int ensure_swr(everlive_ff_bitstream_t *dec, const AVFrame *frame)
{
#if EVERLIVE_FF_NEW_CH_LAYOUT
    AVChannelLayout frame_layout = frame->ch_layout;
    AVChannelLayout out_layout;
    int owned_layout = 0;
    int ret;

    if (frame_layout.nb_channels <= 0) {
        memset(&frame_layout, 0, sizeof(frame_layout));
        av_channel_layout_default(&frame_layout, 2);
        owned_layout = 1;
    }

    if (dec->swr_ctx &&
        dec->in_rate_hz == frame->sample_rate &&
        dec->in_format == frame->format &&
        dec->in_layout.nb_channels > 0 &&
        av_channel_layout_compare(&dec->in_layout, &frame_layout) == 0) {
        if (owned_layout) {
            av_channel_layout_uninit(&frame_layout);
        }
        return 0;
    }

    swr_free(&dec->swr_ctx);
    av_channel_layout_uninit(&dec->in_layout);

    memset(&out_layout, 0, sizeof(out_layout));
    av_channel_layout_default(&out_layout, dec->out_channels);

    ret = swr_alloc_set_opts2(&dec->swr_ctx,
                              &out_layout,
                              AV_SAMPLE_FMT_S16,
                              dec->out_rate_hz,
                              &frame_layout,
                              (enum AVSampleFormat)frame->format,
                              frame->sample_rate,
                              0,
                              NULL);
    av_channel_layout_uninit(&out_layout);
    if (owned_layout) {
        av_channel_layout_uninit(&frame_layout);
    }
    if (ret < 0) {
        return ret;
    }

    ret = swr_init(dec->swr_ctx);
    if (ret < 0) {
        swr_free(&dec->swr_ctx);
        return ret;
    }

    ret = av_channel_layout_copy(&dec->in_layout, &frame->ch_layout);
    if (ret < 0) {
        return ret;
    }

    dec->in_rate_hz = frame->sample_rate;
    dec->in_format = frame->format;
    return 0;
#else
    int64_t frame_layout = (int64_t)frame->channel_layout;
    int64_t out_layout;
    int ret;

    if (frame_layout == 0) {
        int ch = frame->channels > 0 ? frame->channels : 2;
        frame_layout = av_get_default_channel_layout(ch);
    }

    if (dec->swr_ctx &&
        dec->in_rate_hz == frame->sample_rate &&
        dec->in_format == frame->format &&
        dec->in_ch_layout == frame_layout) {
        return 0;
    }

    swr_free(&dec->swr_ctx);
    dec->in_ch_layout = 0;

    out_layout = av_get_default_channel_layout(dec->out_channels);
    dec->swr_ctx = swr_alloc_set_opts(NULL,
                                      out_layout,
                                      AV_SAMPLE_FMT_S16,
                                      dec->out_rate_hz,
                                      frame_layout,
                                      (enum AVSampleFormat)frame->format,
                                      frame->sample_rate,
                                      0,
                                      NULL);
    if (!dec->swr_ctx) {
        return -ENOMEM;
    }

    ret = swr_init(dec->swr_ctx);
    if (ret < 0) {
        swr_free(&dec->swr_ctx);
        return ret;
    }

    dec->in_ch_layout = frame_layout;
    dec->in_rate_hz = frame->sample_rate;
    dec->in_format = frame->format;
    return 0;
#endif
}

static int convert_frame(everlive_ff_bitstream_t *dec, const AVFrame *frame,
                         uint8_t *out_s16le, size_t out_cap_bytes,
                         size_t *written, uint64_t *frames_decoded)
{
    int ret;
    int64_t delay;
    int out_samples;
    size_t available;
    size_t bytes_per_sample;
    size_t needed;
    uint8_t *dst;
    int got;

    if (frame->nb_samples <= 0 || frame->sample_rate <= 0) {
        return 0;
    }

    ret = ensure_swr(dec, frame);
    if (ret < 0) {
        return ret;
    }

    delay = swr_get_delay(dec->swr_ctx, frame->sample_rate);
    out_samples = (int)av_rescale_rnd(delay + frame->nb_samples,
                                      dec->out_rate_hz,
                                      frame->sample_rate,
                                      AV_ROUND_UP);
    if (out_samples <= 0) {
        return 0;
    }

    available = out_cap_bytes > *written ? (out_cap_bytes - *written) : 0;
    bytes_per_sample = (size_t)dec->out_channels * 2U;
    needed = (size_t)out_samples * bytes_per_sample;
    if (needed > available) {
        out_samples = (int)(available / bytes_per_sample);
        if (out_samples <= 0) {
            return -ENOSPC;
        }
    }

    dst = out_s16le + *written;
    got = swr_convert(dec->swr_ctx,
                      &dst,
                      out_samples,
                      (const uint8_t *const *)frame->extended_data,
                      frame->nb_samples);
    if (got < 0) {
        return got;
    }

    *written += (size_t)got * bytes_per_sample;
    if (frames_decoded) {
        (*frames_decoded)++;
    }
    return 0;
}

static int drain_frames(everlive_ff_bitstream_t *dec, uint8_t *out_s16le,
                        size_t out_cap_bytes, size_t *written,
                        uint64_t *frames_decoded)
{
    for (;;) {
        int ret = avcodec_receive_frame(dec->codec_ctx, dec->frame);
        int cvt_ret;

        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) {
            return 0;
        }
        if (ret < 0) {
            return ret;
        }

        cvt_ret = convert_frame(dec, dec->frame, out_s16le, out_cap_bytes,
                                written, frames_decoded);
        av_frame_unref(dec->frame);
        if (cvt_ret < 0) {
            return cvt_ret;
        }
    }
}

int everlive_ff_bitstream_decode_packet(everlive_ff_bitstream_t *dec,
                                        const uint8_t *data, size_t len,
                                        uint8_t *out_s16le, size_t out_cap_bytes,
                                        size_t *out_written_bytes,
                                        uint64_t *out_frames_decoded)
{
    int ret;
    size_t written = 0;

    if (out_written_bytes) {
        *out_written_bytes = 0;
    }
    if (!dec || !dec->codec_ctx || !dec->frame || !dec->pkt ||
        (!data && len > 0) || !out_s16le || len > (size_t)INT32_MAX) {
        return -EINVAL;
    }

    av_packet_unref(dec->pkt);
    ret = av_new_packet(dec->pkt, (int)len);
    if (ret < 0) {
        return ret;
    }
    if (len > 0) {
        memcpy(dec->pkt->data, data, len);
    }

    ret = avcodec_send_packet(dec->codec_ctx, dec->pkt);
    if (ret == AVERROR(EAGAIN)) {
        int drain_ret = drain_frames(dec, out_s16le, out_cap_bytes, &written,
                                     out_frames_decoded);
        if (drain_ret < 0) {
            av_packet_unref(dec->pkt);
            if (out_written_bytes) {
                *out_written_bytes = written;
            }
            return drain_ret;
        }
        ret = avcodec_send_packet(dec->codec_ctx, dec->pkt);
    }
    av_packet_unref(dec->pkt);

    if (ret < 0 && ret != AVERROR_EOF) {
        if (out_written_bytes) {
            *out_written_bytes = written;
        }
        return ret;
    }

    ret = drain_frames(dec, out_s16le, out_cap_bytes, &written, out_frames_decoded);
    if (out_written_bytes) {
        *out_written_bytes = written;
    }
    return ret;
}

void everlive_ff_bitstream_flush(everlive_ff_bitstream_t *dec)
{
    if (dec && dec->codec_ctx) {
        avcodec_flush_buffers(dec->codec_ctx);
    }
}

everlive_ff_drift_swr_t *everlive_ff_drift_swr_create(int channels, int sample_rate,
                                                      int is_s32)
{
    everlive_ff_drift_swr_t *ctx;
    enum AVSampleFormat fmt;
#if EVERLIVE_FF_NEW_CH_LAYOUT
    AVChannelLayout layout;
    int ret;
#else
    int64_t layout;
#endif

    if (channels <= 0 || sample_rate <= 0) {
        return NULL;
    }

    ctx = (everlive_ff_drift_swr_t *)calloc(1, sizeof(*ctx));
    if (!ctx) {
        return NULL;
    }

    fmt = is_s32 ? AV_SAMPLE_FMT_S32 : AV_SAMPLE_FMT_S16;

#if EVERLIVE_FF_NEW_CH_LAYOUT
    memset(&layout, 0, sizeof(layout));
    av_channel_layout_default(&layout, channels);
    ret = swr_alloc_set_opts2(&ctx->swr,
                              &layout, fmt, sample_rate,
                              &layout, fmt, sample_rate,
                              0, NULL);
    av_channel_layout_uninit(&layout);
    if (ret < 0 || !ctx->swr) {
        swr_free(&ctx->swr);
        free(ctx);
        return NULL;
    }
#else
    layout = av_get_default_channel_layout(channels);
    ctx->swr = swr_alloc_set_opts(NULL,
                                  layout, fmt, sample_rate,
                                  layout, fmt, sample_rate,
                                  0, NULL);
    if (!ctx->swr) {
        free(ctx);
        return NULL;
    }
#endif

    if (av_opt_set_int(ctx->swr, "flags", EVERLIVE_SWR_FLAG_RESAMPLE, 0) < 0 ||
        swr_init(ctx->swr) < 0) {
        swr_free(&ctx->swr);
        free(ctx);
        return NULL;
    }

    return ctx;
}

int everlive_ff_drift_swr_set_compensation(everlive_ff_drift_swr_t *ctx,
                                           int sample_delta,
                                           int compensation_distance)
{
    if (!ctx || !ctx->swr) {
        return -EINVAL;
    }
    return swr_set_compensation(ctx->swr, sample_delta, compensation_distance);
}

int everlive_ff_drift_swr_get_out_samples(everlive_ff_drift_swr_t *ctx,
                                          int in_samples)
{
    if (!ctx || !ctx->swr) {
        return -EINVAL;
    }
    return swr_get_out_samples(ctx->swr, in_samples);
}

int everlive_ff_drift_swr_convert(everlive_ff_drift_swr_t *ctx,
                                  uint8_t *out_ptr, int out_cap_samples,
                                  const uint8_t *in_ptr, int in_samples)
{
    uint8_t *out_arr[1];
    const uint8_t *in_arr[1];

    if (!ctx || !ctx->swr || !out_ptr || !in_ptr) {
        return -EINVAL;
    }
    out_arr[0] = out_ptr;
    in_arr[0] = in_ptr;
    return swr_convert(ctx->swr, out_arr, out_cap_samples, in_arr, in_samples);
}

void everlive_ff_drift_swr_free(everlive_ff_drift_swr_t **ctx)
{
    if (!ctx || !*ctx) {
        return;
    }
    swr_free(&(*ctx)->swr);
    free(*ctx);
    *ctx = NULL;
}
