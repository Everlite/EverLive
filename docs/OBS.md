# OBS Studio, Virtual Cameras & Webcam Picture-in-Picture

For native OBS Studio, Discord, and browsers, EverLive's canonical setup uses **module-free `LD_PRELOAD` virtual cameras** for PCIe cards (no `v4l2loopback` or DKMS required) and **native `uvcvideo`** for USB cards.

---

## Canonical OBS Setup by Card

| Card | Video Source in OBS | Preload Library / Driver | Audio Source in OBS |
|:---|:---|:---|:---|
| **GC573** (`gc573`) | `/dev/video63` | `/usr/local/lib/libgc573-v4l2.so` | `Monitor of EverLive Capture Audio` (`everlive-capture-audio`) |
| **GC570D** (`gc570d`) | `/dev/video60` (HDMI 1)<br>`/dev/video61` (HDMI 2) | `/usr/local/lib/libgc570d-v4l2.so` | `gc570d_hdmi1_audio` / `gc570d_hdmi2_audio`<br>*(or `Monitor of EverLive Capture Audio` via `--audio-tap`)* |
| **HWS UHD** (`hwsuhd`) | `/dev/video64` | `/usr/local/lib/libhwsuhd-v4l2.so` | `Monitor of EverLive Capture Audio` (`everlive-capture-audio`) |
| **GC553G2** (`gc553g2`) | Native `/dev/video*` | Kernel `uvcvideo` (no `LD_PRELOAD`) | USB Audio Capture (PipeWire / ALSA) |

### PCIe Cards (GC573, GC570D, HWS UHD)

1. **Create the launcher (recommended):** Run `sudo ./install.sh --with-preload` or use the **Integrations** tab in the Console Hub to create a reversible `OBS Studio (EverLive Camera)` menu launcher (also available for native Discord, Chrome, Chromium, Brave, Firefox, and Zoom).
   Or launch OBS from a terminal:
   ```bash
   # GC573
   LD_PRELOAD=/usr/local/lib/libgc573-v4l2.so obs
   # GC570D
   LD_PRELOAD=/usr/local/lib/libgc570d-v4l2.so obs
   # HWS UHD
   LD_PRELOAD=/usr/local/lib/libhwsuhd-v4l2.so obs
   ```
2. **Start EverLive:** Launch the Console Hub (or enable **Background Service** in the Hub so the frame store stays active when the Hub window is closed).
3. **Add video in OBS:** Add **Video Capture Device (V4L2)** and select your card's node from the table above (leave resolution at **Device Default**).
4. **Add audio in OBS:** Add **Audio Input Capture (PipeWire)** and select **`Monitor of EverLive Capture Audio`** (or `gc570d_hdmi1_audio` / `gc570d_hdmi2_audio` for per-input GC570D audio).

> **Multi-card (`play.sh --all`):** When multiple cards run simultaneously (`EVERLIVE_CARD_ISOLATE=1`), each card uses its per-BDF SHM store and PipeWire sink (`everlive-<slug>-<bdf>-audio` or `gc570d-<bdf>-hdmi{1,2}-audio`). See [`docs/CARDS.md`](CARDS.md).
>
> **Launch order:** If OBS was opened before EverLive, toggle the V4L2 source visibility (eye icon) or open its **Properties** once EverLive starts. When no HDMI signal is present, EverLive outputs a 30 FPS standby card so OBS does not freeze.

### USB Cards (GC553G2)

GC553G2 streams directly through the Linux `uvcvideo` driver:
1. Add **Video Capture Device (V4L2)** in OBS and select the `Live Gamer ULTRA 2.1` `/dev/video*` node.
2. Add **Audio Input Capture (PipeWire)** and select the GC553G2 USB audio device.

---

## Alternative Capture Paths

### 1. System-Wide `v4l2loopback` (For Flatpak / Snap Apps)

Flatpak and Snap sandboxes cannot load host `LD_PRELOAD` libraries. If your OBS or Discord is sandboxed:
1. Enable **Legacy V4L2 Loopback** (and optionally **Virtual Audio Track**) in the Console Hub, or pass `--loopback --audio-tap` to `play.sh`.
2. In OBS, add **Video Capture Device (V4L2)** → `EverLive Capture (/dev/video10)` (on GC570D, `/dev/video11` is HDMI 2).

### 2. Studio / Headless Mode

If you play on a TV/monitor connected to the card's HDMI OUT passthrough, click **Start Studio / Headless (OBS)** in the Hub (or run `./play.sh --loopback --headless`) to stream to OBS and PipeWire audio without opening a desktop video window.

### 3. Direct Wayland Window Capture (PipeWire)

Capture the interactive EverLive window directly in OBS via **Window Capture (PipeWire)** without enabling any virtual camera.

---

## Webcam Picture-in-Picture (`everlive_camd`)

Enable the **Picture-in-Picture** button in the Hub header (or **Capture → Picture-in-Picture**) to overlay a webcam in the Hub preview and in **Record** takes (`ffmpeg -filter_complex overlay`). `everlive_camd` opens the physical webcam once (YUYV, NV12, or MJPEG) and publishes it to `/dev/shm/everlive_cam_v4l2_shm` so the Hub, recorder, and `LD_PRELOAD` OBS/Discord clients (`/dev/video65` via `libeverlive-cam-v4l2.so`) can share it simultaneously.

Because all preload DSOs are linked with `-Wl,-Bsymbolic`, you can stack a capture card and the webcam bridge in one process:

```bash
LD_PRELOAD=/usr/local/lib/libgc573-v4l2.so:/usr/local/lib/libeverlive-cam-v4l2.so obs
```

Standalone CLI:

```bash
everlive_camd --list
everlive_camd --device /dev/video0 --size 1280x720 --fps 60
```

Log file: `~/.config/everlive/webcam.log`. Standalone `everlive_camd` and `libeverlive-cam-v4l2.so` are installed system-wide by `sudo make install` (or run directly from `tools/everlive-cam/`).
