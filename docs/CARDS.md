# Supported Capture Cards

<!-- Generated from data/cards/*.json by tools/cards/gen.py — do not edit. -->

| Slug | Name | Bus | Hardware IDs | Inputs | V4L2 Nodes | Preload Nodes | Socket | SHM | Audio | Capabilities |
|---|---|---|---|---:|---|---|---|---|---|---|
| `gc570d` | AVerMedia Live Gamer DUO (GC570D) | `pci` | `0x1461:0x0054` (sub `0x5700`) | 2 | `/dev/video10`, `/dev/video11` | `/dev/video60`, `/dev/video61` | `everlive-gc570d.sock`<br>`everlive-gc570d-{bdf}.sock` | `/gc570d_v4l2_shm`<br>`/gc570d-{bdf}_v4l2_shm` | `gc570d_hdmi1_audio` / `gc570d-{bdf}-hdmi1-audio`<br>`gc570d_hdmi2_audio` / `gc570d-{bdf}-hdmi2-audio` | `video`, `audio`, `passthrough`, `edid`, `1080p60`, `dual_input`, `rgb_led`, `hardware_splitter` |
| `gc573` | AVerMedia Live Gamer 4K (GC573) | `pci` | `0x1461:0x0054` (sub `0x5730`)<br>`0x1461:0x0055` | 1 | `/dev/video10` | `/dev/video63` | `everlive.sock`<br>`everlive-gc573-{bdf}.sock` | `/gc573_v4l2_shm`<br>`/gc573-{bdf}_v4l2_shm` | `everlive-capture-audio`<br>`everlive-gc573-{bdf}-audio` | `video`, `audio`, `passthrough`, `edid`, `4k60`, `1440p120`, `1080p240`, `1080p60`, `hdr`, `rgb_led`, `bitstream_audio`, `framegen` |
| `hwsuhd` | HWS UHD 4K60 Capture | `pci` | `0x8888:0x8581` (sub `0x0007`)<br>`0x8888:0x85a1` (sub `0x0007`)<br>`0x8888:0x8591` (sub `0x0007`)<br>`0x1f33:0x8581` (sub `0x0007`) | 1 | `/dev/video10` | `/dev/video64` | `everlive-hwsuhd.sock`<br>`everlive-hwsuhd-{bdf}.sock` | `/hwsuhd_v4l2_shm`<br>`/hwsuhd-{bdf}_v4l2_shm` | `everlive-capture-audio`<br>`everlive-hwsuhd-{bdf}-audio` | `video`, `audio`, `passthrough`, `4k60`, `1080p60` |
| `gc553g2` | AVerMedia Live Gamer ULTRA 2.1 (GC553G2) | `usb` | `0x07ca:0x2553` (USB) | 1 | — | — | `everlive-gc553g2.sock`<br>`everlive-gc553g2-{bdf}.sock` | — | — | `video`, `audio`, `passthrough`, `edid`, `4k60`, `4k120`, `1440p120`, `1080p240`, `1080p60`, `hdr`, `rgb_led` |
