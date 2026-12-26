#!/usr/bin/env python3
"""Lightweight 3-block RIFE-Lite (IFNetLite) with direct ncnn param/bin export for 120->240 FPS."""

from __future__ import annotations

import struct
from pathlib import Path

import torch
import torch.nn as nn
import torch.nn.functional as F

from rife_ifnet import ConvLeaky, ResConv, warp


class IFBlockLite(nn.Module):
    def __init__(self, in_planes: int, c: int, n_res: int = 4):
        super().__init__()
        self.conv0 = nn.Sequential(
            ConvLeaky(in_planes, c // 2, 3, 2, 1),
            ConvLeaky(c // 2, c, 3, 2, 1),
        )
        self.convblock = nn.Sequential(*[ResConv(c) for _ in range(n_res)])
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
        return tmp[:, :4] * scale, tmp[:, 4:5]


class IFNetLite(nn.Module):
    """Fast 3-block IFNet (96/64/48 channels, 4 ResConvs per block) for <2.5 ms ncnn inference."""

    def __init__(self):
        super().__init__()
        self.block0 = IFBlockLite(7, c=96, n_res=4)
        self.block1 = IFBlockLite(12, c=64, n_res=4)
        self.block2 = IFBlockLite(12, c=48, n_res=4)

    def forward(
        self,
        img0: torch.Tensor,
        img1: torch.Tensor,
        timestep: float = 0.5,
        scale_list: tuple[float, float, float] = (4.0, 2.0, 1.0),
    ) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor]:
        b, _, h, w = img0.shape
        ts = img0.new_full((b, 1, h, w), timestep)
        x = torch.cat((img0, img1, ts), dim=1)

        flow, mask = self.block0(x, None, scale=scale_list[0])
        warped0 = warp(img0, flow[:, :2])
        warped1 = warp(img1, flow[:, 2:4])

        for blk, sc in ((self.block1, scale_list[1]), (self.block2, scale_list[2])):
            fd, md = blk(torch.cat((warped0, warped1, ts, mask), dim=1), flow, scale=sc)
            flow = flow + fd
            mask = mask + md
            warped0 = warp(img0, flow[:, :2])
            warped1 = warp(img1, flow[:, 2:4])

        m = torch.sigmoid(mask)
        merged = warped0 * m + warped1 * (1.0 - m)
        return merged, flow, m


def export_rife_lite_ncnn(model: IFNetLite, out_dir: Path, fp16: bool = True) -> None:
    """Emit ncnn flownet.param + flownet.bin compatible with everlive_fg_rife.cpp (blobs 327, 332)."""
    out_dir.mkdir(parents=True, exist_ok=True)
    lines: list[str] = []
    bin_chunks: list[bytes] = []
    bid = 0

    def new_blob() -> str:
        nonlocal bid
        bid += 1
        return f"b{bid}"

    def add_conv(
        name: str,
        in_b: str,
        out_b: str,
        mod: nn.Conv2d,
        stride: int,
        leaky: bool,
    ) -> None:
        oc = mod.out_channels
        ks = mod.kernel_size[0]
        nw = mod.weight.numel()
        if leaky:
            lines.append(
                f"Convolution {name} 1 1 {in_b} {out_b} "
                f"0={oc} 1={ks} 3={stride} 4=1 5=1 6={nw} 9=2 -23310=1,2.000000e-01"
            )
        else:
            lines.append(
                f"Convolution {name} 1 1 {in_b} {out_b} 0={oc} 1={ks} 3={stride} 4=1 5=1 6={nw}"
            )
        bin_chunks.append(struct.pack("<i", 19950407 if fp16 else 0))
        w = mod.weight.detach().cpu().float().contiguous()
        bin_chunks.append(w.numpy().astype("<f2" if fp16 else "<f4").tobytes())
        b = mod.bias.detach().cpu().float().contiguous()
        bin_chunks.append(b.numpy().astype("<f4").tobytes())

    def add_deconv(name: str, in_b: str, out_b: str, mod: nn.ConvTranspose2d) -> None:
        oc = mod.out_channels
        ks = mod.kernel_size[0]
        nw = mod.weight.numel()
        lines.append(f"Deconvolution {name} 1 1 {in_b} {out_b} 0={oc} 1={ks} 3=2 4=1 5=1 6={nw}")
        bin_chunks.append(struct.pack("<i", 19950407 if fp16 else 0))
        w = mod.weight.detach().cpu().float().permute(1, 0, 2, 3).contiguous()
        bin_chunks.append(w.numpy().astype("<f2" if fp16 else "<f4").tobytes())
        b = mod.bias.detach().cpu().float().contiguous()
        bin_chunks.append(b.numpy().astype("<f4").tobytes())

    # Inputs split for 3 blocks (no final warp in ncnn since everlive_fg_native warps in full-res)
    lines.append("Input in0 0 1 in0")
    i0_s = [new_blob() for _ in range(3)]
    lines.append(f"Split split_in0 1 3 in0 {' '.join(i0_s)}")

    lines.append("Input in1 0 1 in1")
    i1_s = [new_blob() for _ in range(3)]
    lines.append(f"Split split_in1 1 3 in1 {' '.join(i1_s)}")

    lines.append("Input in2 0 1 in2")
    i2_s = [new_blob() for _ in range(3)]
    lines.append(f"Split split_in2 1 3 in2 {' '.join(i2_s)}")

    # --- Block 0 (scale=4.0) ---
    cat0 = new_blob()
    lines.append(f"Concat cat_0 3 1 {i0_s[0]} {i1_s[0]} {i2_s[0]} {cat0}")
    down0 = new_blob()
    lines.append(f"Interp up_0 1 1 {cat0} {down0} 0=2 1=2.500000e-01 2=2.500000e-01")

    x = new_blob()
    add_conv("b0_c0", down0, x, model.block0.conv0[0].conv, stride=2, leaky=True)
    x2 = new_blob()
    add_conv("b0_c1", x, x2, model.block0.conv0[1].conv, stride=2, leaky=True)
    cur = x2
    for idx, rc in enumerate(model.block0.convblock):
        s_a, s_b = new_blob(), new_blob()
        lines.append(f"Split b0_sp_{idx} 1 2 {cur} {s_a} {s_b}")
        c_out = new_blob()
        add_conv(f"b0_rc_{idx}", s_b, c_out, rc.conv, stride=1, leaky=False)
        a_out = new_blob()
        lines.append(f"BinaryOp b0_add_{idx} 2 1 {c_out} {s_a} {a_out}")
        r_out = new_blob()
        lines.append(f"ReLU b0_lrelu_{idx} 1 1 {a_out} {r_out} 0=2.000000e-01")
        cur = r_out
    dc0 = new_blob()
    add_deconv("b0_deconv", cur, dc0, model.block0.lastconv[0])
    ps0 = new_blob()
    lines.append(f"PixelShuffle b0_ps 1 1 {dc0} {ps0} 0=2")
    up_f0 = new_blob()
    lines.append(f"Interp up_f0 1 1 {ps0} {up_f0} 0=2 1=4.000000e+00 2=4.000000e+00")
    uf0_a, uf0_b = new_blob(), new_blob()
    lines.append(f"Split sp_f0 1 2 {up_f0} {uf0_a} {uf0_b}")

    sl_f0 = new_blob()
    lines.append(f"Crop sl_f0 1 1 {uf0_b} {sl_f0} -23309=1,0 -23310=1,4 -23311=1,0")
    flow0 = new_blob()
    lines.append(f"BinaryOp mul_f0 1 1 {sl_f0} {flow0} 0=2 1=1 2=4.000000e+00")
    f0_s = [new_blob() for _ in range(4)]
    lines.append(f"Split sp_flow0 1 4 {flow0} {' '.join(f0_s)}")

    # Downsample flow0 by 0.5 and div by 2 for block1 (scale=2.0)
    df0 = new_blob()
    lines.append(f"Interp down_f0 1 1 {f0_s[1]} {df0} 0=2 1=5.000000e-01 2=5.000000e-01")
    df0_d = new_blob()
    lines.append(f"BinaryOp div_f0 1 1 {df0} {df0_d} 0=3 1=1 2=2.000000e+00")

    f0_10 = new_blob()
    lines.append(f"Crop sl_f0_10 1 1 {f0_s[3]} {f0_10} -23309=1,2 -23310=1,4 -23311=1,0")
    w1_0 = new_blob()
    lines.append(f"rife.Warp warp_1 2 1 {i1_s[1]} {f0_10} {w1_0}")
    f0_01 = new_blob()
    lines.append(f"Crop sl_f0_01 1 1 {f0_s[2]} {f0_01} -23309=1,0 -23310=1,2 -23311=1,0")
    w0_0 = new_blob()
    lines.append(f"rife.Warp warp_0 2 1 {i0_s[1]} {f0_01} {w0_0}")
    mask0 = new_blob()
    lines.append(f"Crop sl_m0 1 1 {uf0_a} {mask0} -23309=1,4 -23310=1,5 -23311=1,0")
    m0_a, m0_b = new_blob(), new_blob()
    lines.append(f"Split sp_m0 1 2 {mask0} {m0_a} {m0_b}")

    # --- Block 1 (scale=2.0) ---
    cat1_a = new_blob()
    lines.append(f"Concat cat1_a 4 1 {w0_0} {w1_0} {i2_s[1]} {m0_a} {cat1_a}")
    down1 = new_blob()
    lines.append(f"Interp down_1 1 1 {cat1_a} {down1} 0=2 1=5.000000e-01 2=5.000000e-01")
    cat1_b = new_blob()
    lines.append(f"Concat cat1_b 2 1 {down1} {df0_d} {cat1_b}")

    y1 = new_blob()
    add_conv("b1_c0", cat1_b, y1, model.block1.conv0[0].conv, stride=2, leaky=True)
    y2 = new_blob()
    add_conv("b1_c1", y1, y2, model.block1.conv0[1].conv, stride=2, leaky=True)
    cur = y2
    for idx, rc in enumerate(model.block1.convblock):
        s_a, s_b = new_blob(), new_blob()
        lines.append(f"Split b1_sp_{idx} 1 2 {cur} {s_a} {s_b}")
        c_out = new_blob()
        add_conv(f"b1_rc_{idx}", s_b, c_out, rc.conv, stride=1, leaky=False)
        a_out = new_blob()
        lines.append(f"BinaryOp b1_add_{idx} 2 1 {c_out} {s_a} {a_out}")
        r_out = new_blob()
        lines.append(f"ReLU b1_lrelu_{idx} 1 1 {a_out} {r_out} 0=2.000000e-01")
        cur = r_out
    dc1 = new_blob()
    add_deconv("b1_deconv", cur, dc1, model.block1.lastconv[0])
    ps1 = new_blob()
    lines.append(f"PixelShuffle b1_ps 1 1 {dc1} {ps1} 0=2")
    up_f1 = new_blob()
    lines.append(f"Interp up_f1 1 1 {ps1} {up_f1} 0=2 1=2.000000e+00 2=2.000000e+00")
    uf1_a, uf1_b = new_blob(), new_blob()
    lines.append(f"Split sp_f1 1 2 {up_f1} {uf1_a} {uf1_b}")

    sl_f1 = new_blob()
    lines.append(f"Crop sl_f1 1 1 {uf1_b} {sl_f1} -23309=1,0 -23310=1,4 -23311=1,0")
    flow1 = new_blob()
    lines.append(
        f"Eltwise wsum_1 2 1 {f0_s[0]} {sl_f1} {flow1} 0=1 -23301=2,1.000000e+00,2.000000e+00"
    )
    f1_s = [new_blob() for _ in range(4)]
    lines.append(f"Split sp_flow1 1 4 {flow1} {' '.join(f1_s)}")
    sl_m1 = new_blob()
    lines.append(f"Crop sl_m1 1 1 {uf1_a} {sl_m1} -23309=1,4 -23310=1,5 -23311=1,0")
    mask1 = new_blob()
    lines.append(f"BinaryOp add_m1 2 1 {m0_b} {sl_m1} {mask1}")
    m1_a, m1_b = new_blob(), new_blob()
    lines.append(f"Split sp_m1 1 2 {mask1} {m1_a} {m1_b}")

    f1_10 = new_blob()
    lines.append(f"Crop sl_f1_10 1 1 {f1_s[3]} {f1_10} -23309=1,2 -23310=1,4 -23311=1,0")
    w1_1 = new_blob()
    lines.append(f"rife.Warp warp_3 2 1 {i1_s[2]} {f1_10} {w1_1}")
    f1_01 = new_blob()
    lines.append(f"Crop sl_f1_01 1 1 {f1_s[2]} {f1_01} -23309=1,0 -23310=1,2 -23311=1,0")
    w0_1 = new_blob()
    lines.append(f"rife.Warp warp_2 2 1 {i0_s[2]} {f1_01} {w0_1}")

    # --- Block 2 (scale=1.0) ---
    cat2 = new_blob()
    lines.append(f"Concat cat2 5 1 {w0_1} {w1_1} {i2_s[2]} {m1_a} {f1_s[1]} {cat2}")
    z1 = new_blob()
    add_conv("b2_c0", cat2, z1, model.block2.conv0[0].conv, stride=2, leaky=True)
    z2 = new_blob()
    add_conv("b2_c1", z1, z2, model.block2.conv0[1].conv, stride=2, leaky=True)
    cur = z2
    for idx, rc in enumerate(model.block2.convblock):
        s_a, s_b = new_blob(), new_blob()
        lines.append(f"Split b2_sp_{idx} 1 2 {cur} {s_a} {s_b}")
        c_out = new_blob()
        add_conv(f"b2_rc_{idx}", s_b, c_out, rc.conv, stride=1, leaky=False)
        a_out = new_blob()
        lines.append(f"BinaryOp b2_add_{idx} 2 1 {c_out} {s_a} {a_out}")
        r_out = new_blob()
        lines.append(f"ReLU b2_lrelu_{idx} 1 1 {a_out} {r_out} 0=2.000000e-01")
        cur = r_out
    dc2 = new_blob()
    add_deconv("b2_deconv", cur, dc2, model.block2.lastconv[0])
    ps2 = new_blob()
    lines.append(f"PixelShuffle b2_ps 1 1 {dc2} {ps2} 0=2")
    p2_a, p2_b = new_blob(), new_blob()
    lines.append(f"Split sp_p2 1 2 {ps2} {p2_a} {p2_b}")

    sl_f2 = new_blob()
    lines.append(f"Crop sl_f2 1 1 {p2_b} {sl_f2} -23309=1,0 -23310=1,4 -23311=1,0")
    lines.append(f"BinaryOp add_f2 2 1 {f1_s[0]} {sl_f2} 327")
    sl_m2 = new_blob()
    lines.append(f"Crop sl_m2 1 1 {p2_a} {sl_m2} -23309=1,4 -23310=1,5 -23311=1,0")
    m2_sum = new_blob()
    lines.append(f"BinaryOp add_m2 2 1 {m1_b} {sl_m2} {m2_sum}")
    sig_m = new_blob()
    lines.append(f"Sigmoid sig_m2 1 1 {m2_sum} {sig_m}")
    lines.append(f"Concat out_fm 2 1 327 {sig_m} out5")

    # Count unique blobs
    blobs: set[str] = set()
    for ln in lines:
        toks = ln.split()
        in_c = int(toks[2])
        out_c = int(toks[3])
        for b in toks[4 : 4 + in_c + out_c]:
            blobs.add(b)

    header = f"7767517\n{len(lines)} {len(blobs)}\n"
    (out_dir / "flownet.param").write_text(header + "\n".join(lines) + "\n", encoding="utf-8")
    (out_dir / "flownet.bin").write_bytes(b"".join(bin_chunks))
