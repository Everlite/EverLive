# Third-Party Notices

The experimental native frame generation pipeline in `tools/opengc573-userd/` incorporates or links against the following third-party open-source components:

## 1. RIFE (`models/rife-v4.25-lite/`, `models/rife-v4.6/`, `models/rife-lite/`, `src/rife/`)
- **Upstream:** [hzwer/Practical-RIFE](https://github.com/hzwer/Practical-RIFE) / [nihui/rife-ncnn-vulkan](https://github.com/nihui/rife-ncnn-vulkan)
- **License:** MIT License
- **Files:** `rife-v4.25-lite/flownet.{param,bin}` (gaming fine-tuned), `tools/opengc573-userd/models/rife-v4.6/flownet.{param,bin}`, `rife-lite/flownet.{param,bin}` (distilled), and the custom `rife.Warp` ncnn layer (`src/rife/`).

## 2. ncnn
- **Upstream:** [Tencent/ncnn](https://github.com/Tencent/ncnn)
- **License:** BSD-3-Clause License
- **Usage:** Dynamically linked (`-lncnn`) when `ncnn/net.h` is present on the host for FP16 Vulkan optical-flow inference. When absent, `libeverlive-fg-native.so` falls back to the built-in GPL-2.0 GLSL luma-pyramid optical flow shaders.
