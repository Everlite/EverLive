#include "everlive_fg_rife.h"

#ifdef HAVE_NCNN

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#include <ncnn/gpu.h>
#include <ncnn/layer.h>
#include <ncnn/net.h>

#include "rife/rife_ops.h"

DEFINE_LAYER_CREATOR(Warp)

namespace {

std::mutex g_gpu_mtx;
int g_gpu_refs = 0;

static inline uint16_t float_to_f16(float f)
{
#if defined(__FLT16_MAX__)
	_Float16 h = (_Float16)f;
	uint16_t u;
	std::memcpy(&u, &h, sizeof(u));
	return u;
#else
	uint32_t x;
	std::memcpy(&x, &f, sizeof(x));
	uint32_t sign = (x >> 16) & 0x8000U;
	int32_t exp = (int32_t)((x >> 23) & 0xFFU) - 127 + 15;
	uint32_t mant = (x >> 13) & 0x3FFU;
	if (exp <= 0) {
		if (exp < -10)
			return (uint16_t)sign;
		mant = (mant | 0x400U) >> (1 - exp);
		return (uint16_t)(sign | mant);
	}
	if (exp >= 31)
		return (uint16_t)(sign | 0x7C00U);
	return (uint16_t)(sign | ((uint32_t)exp << 10) | mant);
#endif
}

static bool file_exists(const std::string& p)
{
	FILE* f = std::fopen(p.c_str(), "rb");
	if (!f)
		return false;
	std::fclose(f);
	return true;
}

static std::string find_model_dir(const char* override_dir)
{
	std::vector<std::string> candidates;
	const char* appdir = std::getenv("APPDIR");
	std::string appdir_str = (appdir && *appdir) ? std::string(appdir) : std::string();

	if (override_dir && *override_dir) {
		if (std::strcmp(override_dir, "rife-lite") == 0) {
			if (!appdir_str.empty())
				candidates.emplace_back(appdir_str + "/usr/share/everlive/models/rife-lite");
			candidates.emplace_back("/usr/local/share/everlive/models/rife-lite");
			candidates.emplace_back("/usr/share/everlive/models/rife-lite");
			candidates.emplace_back("tools/opengc573-userd/models/rife-lite");
		} else {
			candidates.emplace_back(override_dir);
		}
	}
	if (const char* env = std::getenv("EVERLIVE_FG_RIFE_MODEL_DIR")) {
		if (*env)
			candidates.emplace_back(env);
	}
	if (!appdir_str.empty()) {
		candidates.emplace_back(appdir_str + "/usr/share/everlive/models/rife-v4.25-lite");
		candidates.emplace_back(appdir_str + "/usr/share/everlive/models/rife-v4.6");
	}
	candidates.emplace_back("/usr/local/share/everlive/models/rife-v4.25-lite");
	candidates.emplace_back("/usr/share/everlive/models/rife-v4.25-lite");
	candidates.emplace_back("native/framegen/models/rife-v4.25-lite");
	candidates.emplace_back("tools/opengc573-userd/models/rife-v4.25-lite");
	candidates.emplace_back("models/rife-v4.25-lite");
	candidates.emplace_back("/usr/local/share/everlive/models/rife-v4.6");
	candidates.emplace_back("/usr/share/everlive/models/rife-v4.6");
	candidates.emplace_back("native/framegen/models/rife-v4.6");
	candidates.emplace_back("tools/opengc573-userd/models/rife-v4.6");
	candidates.emplace_back("models/rife-v4.6");

	for (const auto& dir : candidates) {
		if (file_exists(dir + "/flownet.param") && file_exists(dir + "/flownet.bin"))
			return dir;
	}
	return {};
}

} // namespace

struct fg_rife_ctx {
	ncnn::VulkanDevice* vkdev = nullptr;
	ncnn::Net net;
	ncnn::VkAllocator* blob_alloc = nullptr;
	ncnn::VkAllocator* staging_alloc = nullptr;
	uint32_t cached_w = 0;
	uint32_t cached_h = 0;
	ncnn::VkMat timestep_gpu;
	bool try_out5 = true;
};

extern "C" {

struct fg_rife_ctx *everlive_fg_rife_create(const char *model_dir)
{
	std::string dir = find_model_dir(model_dir);
	if (dir.empty()) {
		std::fprintf(stderr, "[EVERLIVE-FG-NATIVE] RIFE model (rife-v4.6) not found; using shader fallback\n");
		return nullptr;
	}

	std::string prev_disable = std::getenv("VK_LOADER_LAYERS_DISABLE") ? std::getenv("VK_LOADER_LAYERS_DISABLE") : "";
	bool had_disable = (std::getenv("VK_LOADER_LAYERS_DISABLE") != nullptr);
	std::string prev_fg = std::getenv("EVERLIVE_FG_NATIVE") ? std::getenv("EVERLIVE_FG_NATIVE") : "";
	bool had_fg = (std::getenv("EVERLIVE_FG_NATIVE") != nullptr);

	std::string disable_val = had_disable && !prev_disable.empty()
		? (prev_disable + ",VK_LAYER_EVERLIVE_fg_native")
		: std::string("VK_LAYER_EVERLIVE_fg_native");
	setenv("VK_LOADER_LAYERS_DISABLE", disable_val.c_str(), 1);
	unsetenv("EVERLIVE_FG_NATIVE");

	{
		std::lock_guard<std::mutex> lk(g_gpu_mtx);
		if (g_gpu_refs == 0)
			ncnn::create_gpu_instance();
		g_gpu_refs++;
	}

	int gpu_count = ncnn::get_gpu_count();
	int chosen_gpu = 0;
	for (int i = 0; i < gpu_count; ++i) {
		if (ncnn::get_gpu_info(i).type() == 0) {
			chosen_gpu = i;
			break;
		}
	}
	ncnn::VulkanDevice* vkdev = (gpu_count > 0) ? ncnn::get_gpu_device(chosen_gpu) : nullptr;

	if (had_disable)
		setenv("VK_LOADER_LAYERS_DISABLE", prev_disable.c_str(), 1);
	else
		unsetenv("VK_LOADER_LAYERS_DISABLE");
	if (had_fg)
		setenv("EVERLIVE_FG_NATIVE", prev_fg.c_str(), 1);

	if (!vkdev) {
		std::lock_guard<std::mutex> lk(g_gpu_mtx);
		if (--g_gpu_refs == 0)
			ncnn::destroy_gpu_instance();
		return nullptr;
	}

	auto* ctx = new fg_rife_ctx();
	ctx->vkdev = vkdev;
	ctx->net.opt.use_vulkan_compute = true;
	ctx->net.opt.use_fp16_packed = true;
	ctx->net.opt.use_fp16_storage = true;
	ctx->net.opt.use_fp16_arithmetic = true;
	ctx->net.set_vulkan_device(ctx->vkdev);
	ctx->net.register_custom_layer("rife.Warp", Warp_layer_creator);

	std::string ppath = dir + "/flownet.param";
	std::string bpath = dir + "/flownet.bin";
	if (ctx->net.load_param(ppath.c_str()) != 0 || ctx->net.load_model(bpath.c_str()) != 0) {
		std::fprintf(stderr, "[EVERLIVE-FG-NATIVE] Failed to load RIFE model from %s\n", dir.c_str());
		everlive_fg_rife_destroy(ctx);
		return nullptr;
	}

	ctx->blob_alloc = ctx->vkdev->acquire_blob_allocator();
	ctx->staging_alloc = ctx->vkdev->acquire_staging_allocator();

	std::fprintf(stderr, "[EVERLIVE-FG-NATIVE] RIFE (ncnn Vulkan) ready on %s (%s)\n",
		     ctx->vkdev->info.device_name(), dir.c_str());
	return ctx;
}

void everlive_fg_rife_destroy(struct fg_rife_ctx *ctx)
{
	if (!ctx)
		return;
	ctx->timestep_gpu.release();
	if (ctx->vkdev) {
		if (ctx->blob_alloc)
			ctx->vkdev->reclaim_blob_allocator(ctx->blob_alloc);
		if (ctx->staging_alloc)
			ctx->vkdev->reclaim_staging_allocator(ctx->staging_alloc);
	}
	ctx->net.clear();
	delete ctx;

	std::lock_guard<std::mutex> lk(g_gpu_mtx);
	if (g_gpu_refs > 0 && --g_gpu_refs == 0)
		ncnn::destroy_gpu_instance();
}

bool everlive_fg_rife_run(struct fg_rife_ctx *ctx,
			  const float *prev_rgb_f32,
			  const float *curr_rgb_f32,
			  uint32_t w, uint32_t h,
			  uint16_t *out_flow_rgba16f,
			  uint16_t *out_mask_r16f)
{
	if (!ctx || !prev_rgb_f32 || !curr_rgb_f32 || !out_flow_rgba16f || !out_mask_r16f || w == 0 || h == 0)
		return false;

	const int iw = (int)w;
	const int ih = (int)h;

	ncnn::Mat in0(iw, ih, 3, const_cast<float*>(prev_rgb_f32));
	ncnn::Mat in1(iw, ih, 3, const_cast<float*>(curr_rgb_f32));

	ncnn::Option opt = ctx->net.opt;
	opt.blob_vkallocator = ctx->blob_alloc;
	opt.workspace_vkallocator = ctx->blob_alloc;
	opt.staging_vkallocator = ctx->staging_alloc;

	if (ctx->cached_w != w || ctx->cached_h != h) {
		ncnn::Mat ts(iw, ih, 1);
		ts.fill(0.5f);
		ncnn::VkCompute up(ctx->vkdev);
		up.record_upload(ts, ctx->timestep_gpu, opt);
		up.submit_and_wait();
		ctx->cached_w = w;
		ctx->cached_h = h;
	}

	ncnn::Extractor ex = ctx->net.create_extractor();
	ex.set_blob_vkallocator(ctx->blob_alloc);
	ex.set_workspace_vkallocator(ctx->blob_alloc);
	ex.set_staging_vkallocator(ctx->staging_alloc);

	ex.input("in0", in0);
	ex.input("in1", in1);
	ex.input("in2", ctx->timestep_gpu);

	ncnn::Mat out5, flow_cpu, mask_cpu;
	if (ctx->try_out5) {
		if (ex.extract("out5", out5) == 0 && out5.c >= 5) {
			flow_cpu = out5.channel_range(0, 4);
			mask_cpu = out5.channel_range(4, 1);
		} else {
			ctx->try_out5 = false;
		}
	}
	if (!ctx->try_out5) {
		if (ex.extract("327", flow_cpu) != 0 || ex.extract("332", mask_cpu) != 0)
			return false;
	}

	const size_t npix = (size_t)w * (size_t)h;
	const float inv_w = 1.0f / (float)w;
	const float inv_h = 1.0f / (float)h;
	const float* f0x = flow_cpu.channel(0);
	const float* f0y = flow_cpu.channel(1);
	const float* f1x = flow_cpu.channel(2);
	const float* f1y = flow_cpu.channel(3);
	const float* m = mask_cpu.channel(0);

	for (size_t i = 0; i < npix; i++) {
		out_flow_rgba16f[i * 4 + 0] = float_to_f16(f0x[i] * inv_w);
		out_flow_rgba16f[i * 4 + 1] = float_to_f16(f0y[i] * inv_h);
		out_flow_rgba16f[i * 4 + 2] = float_to_f16(f1x[i] * inv_w);
		out_flow_rgba16f[i * 4 + 3] = float_to_f16(f1y[i] * inv_h);
		out_mask_r16f[i] = float_to_f16(m[i]);
	}
	return true;
}

} // extern "C"

#else

extern "C" {
struct fg_rife_ctx *everlive_fg_rife_create(const char * /*model_dir*/) { return nullptr; }
void everlive_fg_rife_destroy(struct fg_rife_ctx * /*ctx*/) {}
bool everlive_fg_rife_run(struct fg_rife_ctx * /*ctx*/,
			  const float * /*prev_rgb_f32*/,
			  const float * /*curr_rgb_f32*/,
			  uint32_t /*w*/, uint32_t /*h*/,
			  uint16_t * /*out_flow_rgba16f*/,
			  uint16_t * /*out_mask_r16f*/) { return false; }
}

#endif
