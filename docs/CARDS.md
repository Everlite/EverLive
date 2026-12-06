# Supported Capture Cards

<!-- GENERATED FILE — DO NOT EDIT BY HAND. Run: python3 tools/cards/gen.py -->

| Slug | Name | Bus | Hardware IDs | V4L2 Nodes | Socket | Capabilities |
| --- | --- | --- | --- | --- | --- | --- |
| `gc570d` | AVerMedia Live Gamer DUO (GC570D) | PCI | `0x1461:0x0054` (subsys `0x5700`) | `/dev/video10`, `/dev/video11` | `gc570d.sock` | Video-Capture, Audio-Capture, Passthrough, EDID-Passthrough, 1080p60, Dual-Input, RGB-LED, Hardware-Splitter |
| `gc573` | AVerMedia Live Gamer 4K (GC573) | PCI | `0x1461:0x0054` (subsys `0x5730`), `0x1461:0x0055` (subsys `0x0000`) | `/dev/video10` | `everlive.sock` | Video-Capture, Audio-Capture, Passthrough, EDID-Passthrough, 4K60, 1440p120, 1080p240, 1080p60, HDR10, RGB-LED, Bitstream-Audio (AC3/DTS), Lossless Scaling (lsfg-vk) |
| `hwsuhd` | HWS UHD 4K60 Capture (VS2583) | PCI | `0x8888:0x8581` (subsys `0x0007`), `0x8888:0x85a1` (subsys `0x0007`), `0x8888:0x8591` (subsys `0x0007`), `0x1f33:0x8581` (subsys `0x0007`) | `/dev/video10` | `hwsuhd.sock` | Video-Capture, Audio-Capture, Passthrough, 4K60, 1080p60 |
| `gc553g2` | AVerMedia Live Gamer ULTRA 2.1 (GC553G2) | USB | `0x07ca:0x2553` | UVC (`mpv`) | `gc553g2.sock` | Video-Capture, Audio-Capture, Passthrough, EDID-Passthrough, 4K60, 4K120, 1440p120, 1080p240, 1080p60, HDR10, RGB-LED |
