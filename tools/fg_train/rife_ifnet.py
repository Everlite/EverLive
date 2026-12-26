#!/usr/bin/env python3
"""PyTorch implementation of RIFE v4.6 IFNet with direct ncnn flownet.param/bin I/O."""

from __future__ import annotations

import struct
from pathlib import Path

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F


def warp(ten_input: torch.Tensor, ten_flow: torch.Tensor) -> torch.Tensor:
    """Bilinear backward warp matching rife.Warp (normalized grid, border replicate)."""
    b, _, h, w = ten_input.shape
    device = ten_input.device
    dtype = ten_input.dtype

    hor = (
        torch.linspace(-1.0, 1.0, w, device=device, dtype=dtype)
        .view(1, 1, 1, w)
        .expand(b, -1, h, -1)
    )
    ver = (
        torch.linspace(-1.0, 1.0, h, device=device, dtype=dtype)
        .view(1, 1, h, 1)
        .expand(b, -1, -1, w)
    )
    grid = torch.cat([hor, ver], dim=1)

    flow_norm = torch.cat(
        [
            ten_flow[:, 0:1] / ((w - 1.0) / 2.0),
            ten_flow[:, 1:2] / ((h - 1.0) / 2.0),
        ],
        dim=1,
    )
    g = (grid + flow_norm).permute(0, 2, 3, 1)
    return F.grid_sample(ten_input, g, mode="bilinear", padding_mode="border", align_corners=True)


class ConvLeaky(nn.Module):
    def __init__(self, in_c: int, out_c: int, k: int = 3, s: int = 2, p: int = 1):
        super().__init__()
        self.conv = nn.Conv2d(in_c, out_c, k, stride=s, padding=p, bias=True)
        self.act = nn.LeakyReLU(0.2, inplace=True)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.act(self.conv(x))


class ResConv(nn.Module):
    def __init__(self, c: int):
        super().__init__()
        self.conv = nn.Conv2d(c, c, 3, stride=1, padding=1, bias=True)
        self.act = nn.LeakyReLU(0.2, inplace=True)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.act(self.conv(x) + x)


class IFBlock(nn.Module):
    def __init__(self, in_planes: int, c: int):
        super().__init__()
        self.conv0 = nn.Sequential(
            ConvLeaky(in_planes, c // 2, 3, 2, 1),
            ConvLeaky(c // 2, c, 3, 2, 1),
        )
        self.convblock = nn.Sequential(*[ResConv(c) for _ in range(8)])
        self.lastconv = nn.Sequential(
            nn.ConvTranspose2d(c, 4 * 6, 4, stride=2, padding=1, bias=True),
            nn.PixelShuffle(2),
        )

    def forward(
        self, x: torch.Tensor, flow: torch.Tensor | None = None, scale: float = 1.0
    ) -> tuple[torch.Tensor, torch.Tensor]:
        if scale != 1.0:
            x = F.interpolate(x, scale_factor=1.0 / scale, mode="bilinear", align_corners=False)
        if flow is not None:
            flow = F.interpolate(
                flow, scale_factor=1.0 / scale, mode="bilinear", align_corners=False
            ) * (1.0 / scale)
            x = torch.cat((x, flow), dim=1)
        feat = self.conv0(x)
        feat = self.convblock(feat)
        tmp = self.lastconv(feat)
        if scale != 1.0:
            tmp = F.interpolate(tmp, scale_factor=scale, mode="bilinear", align_corners=False)
        flow_out = tmp[:, :4] * scale
        mask_out = tmp[:, 4:5]
        return flow_out, mask_out


class IFNet(nn.Module):
    """RIFE v4.6 IFNet matching /usr/local/share/everlive/models/rife-v4.6/flownet.param."""

    def __init__(self):
        super().__init__()
        self.block0 = IFBlock(7, c=192)
        self.block1 = IFBlock(8 + 4, c=128)
        self.block2 = IFBlock(8 + 4, c=96)
        self.block3 = IFBlock(8 + 4, c=64)

    def forward(
        self,
        img0: torch.Tensor,
        img1: torch.Tensor,
        timestep: float = 0.5,
        scale_list: tuple[float, float, float, float] = (8.0, 4.0, 2.0, 1.0),
    ) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor]:
        b, _, h, w = img0.shape
        ts = img0.new_full((b, 1, h, w), timestep)
        x = torch.cat((img0, img1, ts), dim=1)

        flow, mask = self.block0(x, None, scale=scale_list[0])
        warped0 = warp(img0, flow[:, :2])
        warped1 = warp(img1, flow[:, 2:4])

        for blk, sc in (
            (self.block1, scale_list[1]),
            (self.block2, scale_list[2]),
            (self.block3, scale_list[3]),
        ):
            fd, md = blk(torch.cat((warped0, warped1, ts, mask), dim=1), flow, scale=sc)
            flow = flow + fd
            mask = mask + md
            warped0 = warp(img0, flow[:, :2])
            warped1 = warp(img1, flow[:, 2:4])

        m = torch.sigmoid(mask)
        merged = warped0 * m + warped1 * (1.0 - m)
        return merged, flow, m


def _iter_conv_modules(model: IFNet):
    """Yield (nn.Module, is_deconv) in exact flownet.param/bin order."""
    for blk in (model.block0, model.block1, model.block2, model.block3):
        yield blk.conv0[0].conv, False
        yield blk.conv0[1].conv, False
        for rc in blk.convblock:
            yield rc.conv, False
        yield blk.lastconv[0], True


def load_ncnn_weights(model: IFNet, param_path: Path, bin_path: Path) -> None:
    """Load weights from ncnn flownet.param + flownet.bin into IFNet."""
    lines = param_path.read_text(encoding="utf-8").splitlines()[2:]
    conv_layers = [
        ln.split()
        for ln in lines
        if ln.strip() and ln.split()[0] in ("Convolution", "Deconvolution")
    ]
    mods = list(_iter_conv_modules(model))
    if len(conv_layers) != len(mods):
        raise ValueError(f"Layer count mismatch: param={len(conv_layers)} vs model={len(mods)}")

    raw = bin_path.read_bytes()
    off = 0
    for toks, (mod, is_deconv) in zip(conv_layers, mods, strict=True):
        # ncnn weight tag: 0 = float32, 19950407 (0x01306b47) = float16 weights
        (tag,) = struct.unpack_from("<i", raw, off)
        if tag not in (0, 19950407):
            raise ValueError(f"Unsupported ncnn weight tag {tag} in {toks[1]}")
        off += 4
        w_shape = mod.weight.shape
        n_w = mod.weight.numel()
        if tag == 19950407:
            w_arr = np.frombuffer(raw, dtype=np.float16, count=n_w, offset=off).astype(np.float32)
            off += n_w * 2
        else:
            w_arr = np.frombuffer(raw, dtype=np.float32, count=n_w, offset=off).copy()
            off += n_w * 4
        if is_deconv:
            w_t = torch.from_numpy(
                w_arr.reshape(w_shape[1], w_shape[0], w_shape[2], w_shape[3])
            ).permute(1, 0, 2, 3)
        else:
            w_t = torch.from_numpy(w_arr.reshape(w_shape))
        with torch.no_grad():
            mod.weight.copy_(w_t)
            if mod.bias is not None:
                n_b = mod.bias.numel()
                b_arr = np.frombuffer(raw, dtype=np.float32, count=n_b, offset=off).copy()
                off += n_b * 4
                mod.bias.copy_(torch.from_numpy(b_arr))
    if off != len(raw):
        raise ValueError(f"Unconsumed bytes in {bin_path}: {len(raw) - off}")


def save_ncnn_weights(model: IFNet, out_bin: Path, fp16: bool = True) -> None:
    """Export IFNet weights back to ncnn flownet.bin format."""
    chunks: list[bytes] = []
    for mod, is_deconv in _iter_conv_modules(model):
        chunks.append(struct.pack("<i", 19950407 if fp16 else 0))
        w = mod.weight.detach().cpu().float()
        if is_deconv:
            w = w.permute(1, 0, 2, 3).contiguous()
        chunks.append(w.numpy().astype("<f2" if fp16 else "<f4").tobytes())
        if mod.bias is not None:
            b = mod.bias.detach().cpu().float().contiguous()
            chunks.append(b.numpy().astype("<f4").tobytes())
    out_bin.write_bytes(b"".join(chunks))
