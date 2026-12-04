# Supported Capture Cards

<!-- Generated from data/cards/*.json by tools/cards/gen.py — do not edit. -->

| Slug | Name | Bus | Hardware IDs | Inputs | V4L2 Nodes | Preload Nodes | Socket | Capabilities |
|---|---|---|---|---:|---|---|---|---|
| `gc570d` | AVerMedia Live Gamer DUO (GC570D) | `pci` | `0x1461:0x0054` (sub `0x5700`) | 2 | `/dev/video10`, `/dev/video11` | `/dev/video60`, `/dev/video61` | `everlive-gc570d.sock` | `video`, `audio`, `passthrough`, `edid`, `1080p60`, `dual_input`, `rgb_led`, `hardware_splitter` |
| `gc573` | AVerMedia Live Gamer 4K (GC573) | `pci` | `0x1461:0x0054` (sub `0x5730`)<br>`0x1461:0x0055` | 1 | `/dev/video10` | `/dev/video63` | `everlive.sock` | `video`, `audio`, `passthrough`, `edid`, `4k60`, `1440p120`, `1080p240`, `1080p60`, `hdr`, `rgb_led`, `bitstream_audio`, `framegen` |
| `hwsuhd` | HWS UHD 4K60 Capture | `pci` | `0x8888:0x8581` (sub `0x0007`)<br>`0x8888:0x85a1` (sub `0x0007`)<br>`0x8888:0x8591` (sub `0x0007`)<br>`0x1f33:0x8581` (sub `0x0007`) | 1 | `/dev/video10` | `/dev/video64` | `everlive-hwsuhd.sock` | `video`, `audio`, `passthrough`, `4k60`, `1080p60` |
| `gc553g2` | AVerMedia Live Gamer ULTRA 2.1 (GC553G2) | `usb` | `0x07ca:0x2553` (USB) | 1 | — | — | `everlive-gc553g2.sock` | `video`, `audio`, `passthrough`, `edid`, `4k60`, `4k120`, `1440p120`, `1080p240`, `1080p60`, `hdr`, `rgb_led` |
