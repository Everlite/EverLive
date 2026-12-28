# Frame Generation (LSFG-VK · Experimental)

EverLive supports optional **2×, 3×, and 4×** GPU frame generation on **GC573** (and **2×** UVC playback frame generation on **GC553G2**) via **LSFG-VK** (Vulkan implicit layer) with a phase-locked 30-in-60 cadence deduplicator and live multiplier cycling via the Console Hub or hotkey <kbd>G</kbd>.

*(Note: AFMF is not included on `dev`; experimental AFMF work is kept separately on branch `exp/afmf`.)*

---

## Requirements

1. Install `lsfg-vk` (either via `sudo ./install.sh --with-framegen` or your distribution package).
2. Own **Lossless Scaling** on Steam and switch it to the `lsfg-vk` beta:
   `Steam Library → Right Click "Lossless Scaling" → Properties → Betas → lsfg-vk`.
   *(EverLive requires `lsfg-vk.dll` from the `lsfg-vk` beta branch; bare Windows `Lossless.dll` is rejected because it lacks precompiled Vulkan SPIR-V shaders.)*
3. EverLive automatically discovers the Vulkan implicit layer (`/usr/share/vulkan/implicit_layer.d`, `/etc/vulkan/implicit_layer.d`, or `$XDG_DATA_HOME/vulkan/implicit_layer.d`) and `lsfg-vk.dll`.

---

## Modes (What Each Mode Does)

| Hub / CLI Mode | What It Does |
|:---|:---|
| `off` (`none` / `native` / `0`) | Runs on SDL2's **OpenGL** renderer. No Vulkan instance is created, so `lsfg-vk` is 100% bypassed for minimum latency. |
| `2x` / `3x` / `4x` (`60to120` / `60to180` / `60to240`) | Runs on SDL2's **Vulkan** renderer with `lsfg-vk` (`LSFGVK_MULTIPLIER=2\|3\|4`), FIFO VSync presentation, and `VK_LAYER_EVERLIVE_pacer` (`libeverlive-vk-pacer.so`). Each captured frame is presented once and multiplied by `2×`, `3×`, or `4×`. |
| `30to60` / `30to90` / `30to120` (or `--fg-dedup`) | Enables the **phase-locked 30-in-60 MAD cadence deduplicator** (`everlive_fg_cadence_*`). For 30 FPS games inside a 60 Hz HDMI container (`A, A, B, B`), it drops duplicate frames so `lsfg-vk` receives clean `A, B` inputs and multiplies them to `60 / 90 / 120 FPS`. Unlocks automatically if sustained 60p motion resumes, and is bypassed above 90 Hz. |
| **UVC 30 → 60** (`uvc_framegen` on GC553G2) | Enables `2×` `lsfg-vk` (`LSFGVK_MULTIPLIER=2`, `LSFGVK_PACING_MODE=vsync`, `LSFGVK_OVERRIDE_PRESENT_MODE=1`) for 60 FPS UVC capture presets. |

---

## Where Settings Live

- **`~/.config/everlive/settings.json`:** Persisted Console Hub configuration (`framegen_mode`, `fg_multiplier`, `fg_backend`, `fg_dedup`, `fg_flow_scale`, `fg_perf_mode`, `fg_low_latency`, `uvc_framegen`).
- **`~/.config/everlive/lsfg.toml`:** Reference/diagnostic profile written by `everlive_fg_write_toml()` mirroring the active `LSFGVK_*` environment setup (the engine drives `lsfg-vk` via environment variables).
- **Shader DLL discovery order (`everlive_fg_probe_system()`):**
  1. `LSFGVK_DLL_PATH` environment variable
  2. `$XDG_CONFIG_HOME/lsfg-vk/conf.toml` or `~/.config/lsfg-vk/conf.toml` (`dll = "..."`)
  3. Steam libraries (`~/.local/share/Steam`, `~/.steam/steam`, and `steamapps/libraryfolders.vdf`)

---

## Environment Variables & CLI Flags

### Environment Variables

| Variable | Purpose |
|:---|:---|
| `LSFGVK_ENV=1` | Enables the `lsfg-vk` implicit Vulkan layer for the capture process. |
| `LSFGVK_MULTIPLIER` | Frame multiplier (`2`, `3`, or `4`). |
| `LSFGVK_FLOW_SCALE` | Optical-flow resolution scale (`0.50`–`1.00`, formatted locale-independently). |
| `LSFGVK_PERFORMANCE_MODE=1` | Enables LSFG performance mode (presence-based: unset when disabled). |
| `LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1` | Preserves minimal Vulkan swapchain image count for low-latency presentation (unset when frame generation is off or when extra swapchain images are needed at higher multipliers). |
| `LSFGVK_DLL_PATH` | Path to `lsfg-vk.dll` from Steam's `lsfg-vk` beta branch. |
| `LSFGVK_OVERRIDE_PRESENT_MODE=1`, `LSFGVK_PACING_MODE=vsync` | Used by the UVC (`mpv`) `lsfg-vk` launch path for vsync pacing. |
| `DISABLE_LSFGVK`, `LSFGVK_NO_FP16` | Unset by the engine before Vulkan creation so stale environment overrides do not disable `lsfg-vk` or FP16 acceleration. |
| `VK_INSTANCE_LAYERS` | Appends `VK_LAYER_EVERLIVE_pacer` (`libeverlive-vk-pacer.so`) for Vulkan frame pacing. |

### Engine CLI Flags (`gc573_user_streamer`)

- `--framegen <off|2x|3x|4x|60to120|30to60|30to90|30to120>` — select frame-generation mode.
- `--fg-mult <2|3|4>` — set frame multiplier.
- `--fg-dedup` — enable 30-in-60 HDMI cadence deduplication.
- `--fg-flow-scale <0.5..1.0>` — set optical-flow scale (default `1.0`).
- `--fg-perf` / `--no-fg-perf` — toggle `LSFGVK_PERFORMANCE_MODE`.
- `--fg-low-latency` / `--no-fg-low-latency` — toggle `LSFGVK_PRESERVE_SWAPCHAIN_IMAGE_COUNT=1`.
- `--fg-backend lsfg` — select frame-generation backend (`lsfg`).

---

## Observed Throughput Limits (SDL2 Vulkan `SDL_Renderer` on `dev`)

- **`1080p60` / `1440p60`:** `2× / 3× / 4×` (`60 → 120/180/240 FPS`) and `30 → 60/90/120 FPS` run at full rate (verified on RX 9070 XT).
- **`1080p120`:** Reaches `~100 → 200+ FPS` (verified on RX 9070 XT).
- **`1440p120`:** Currently limited to **~48–60 base FPS (~95–120 output FPS)** on the SDL2 Vulkan `SDL_Renderer` + LSFG-VK path (RX 9070 XT). Pass-through OpenGL capture at `1440p120` without frame generation runs at full `120 FPS`.
