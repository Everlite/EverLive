#ifndef EVERLIVE_FG_RIFE_H
#define EVERLIVE_FG_RIFE_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct fg_rife_ctx;

struct fg_rife_ctx *everlive_fg_rife_create(const char *model_dir);
void everlive_fg_rife_destroy(struct fg_rife_ctx *ctx);
bool everlive_fg_rife_run(struct fg_rife_ctx *ctx,
			  const float *prev_rgb_f32,
			  const float *curr_rgb_f32,
			  uint32_t w, uint32_t h,
			  uint16_t *out_flow_rgba16f,
			  uint16_t *out_mask_r16f);

#ifdef __cplusplus
}
#endif

#endif
