#!/usr/bin/env python3
"""Train RIFE-Lite (IFNetLite) via knowledge distillation from fine-tuned RIFE v4.6."""

from __future__ import annotations

import argparse
import time
from pathlib import Path

import torch
import torch.nn.functional as F
from torch.utils.data import DataLoader

from rife_ifnet import IFNet
from rife_lite import IFNetLite, export_rife_lite_ncnn
from train_rife import SobelLoss, TripletDataset, evaluate


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--dataset",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos/dataset"),
    )
    ap.add_argument(
        "--teacher-ckpt",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos/rife_finetuned/best.pt"),
    )
    ap.add_argument(
        "--out-dir",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos/rife_lite"),
    )
    ap.add_argument("--epochs", type=int, default=25)
    ap.add_argument("--batch-size", type=int, default=24)
    ap.add_argument("--lr", type=float, default=3e-4)
    ap.add_argument("--crop", type=int, default=256)
    ap.add_argument("--workers", type=int, default=4)
    args = ap.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    print(f"[*] Device: {device}")

    teacher = IFNet().to(device)
    teacher.load_state_dict(torch.load(args.teacher_ckpt, map_location=device, weights_only=True))
    teacher.eval()
    for p in teacher.parameters():
        p.requires_grad_(False)
    print(f"[+] Loaded teacher IFNet from {args.teacher_ckpt}")

    student = IFNetLite().to(device)
    train_ds = TripletDataset(
        args.dataset, args.dataset / "tri_train.txt", crop=args.crop, train=True
    )
    val_ds = TripletDataset(args.dataset, args.dataset / "tri_val.txt", crop=0, train=False)
    train_ld = DataLoader(
        train_ds,
        batch_size=args.batch_size,
        shuffle=True,
        num_workers=args.workers,
        pin_memory=True,
        drop_last=True,
    )
    val_ld = DataLoader(val_ds, batch_size=8, shuffle=False, num_workers=2, pin_memory=True)

    sobel = SobelLoss().to(device)
    opt = torch.optim.AdamW(student.parameters(), lr=args.lr, weight_decay=1e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=args.epochs, eta_min=1e-6)
    scaler = torch.amp.GradScaler("cuda", enabled=(device.type == "cuda"))

    args.out_dir.mkdir(parents=True, exist_ok=True)
    best_psnr = 0.0

    for epoch in range(1, args.epochs + 1):
        student.train()
        t0 = time.monotonic()
        loss_sum = 0.0
        for im1, im2, im3 in train_ld:
            im1 = im1.to(device, non_blocking=True)
            im2 = im2.to(device, non_blocking=True)
            im3 = im3.to(device, non_blocking=True)
            with torch.no_grad(), torch.amp.autocast("cuda", enabled=(device.type == "cuda")):
                t_pred, t_flow, _ = teacher(im1, im3, timestep=0.5)

            opt.zero_grad(set_to_none=True)
            with torch.amp.autocast("cuda", enabled=(device.type == "cuda")):
                s_pred, s_flow, _ = student(im1, im3, timestep=0.5)
                loss_gt = F.l1_loss(s_pred, im2) + 0.15 * sobel(s_pred, im2)
                loss_kd = 0.25 * F.l1_loss(s_pred, t_pred) + 0.02 * F.l1_loss(s_flow, t_flow)
                loss = loss_gt + loss_kd
            scaler.scale(loss).backward()
            scaler.step(opt)
            scaler.update()
            loss_sum += float(loss.item())

        sched.step()
        val_psnr = evaluate(student, val_ld, device)
        dt = time.monotonic() - t0
        avg_loss = loss_sum / max(1, len(train_ld))
        print(
            f"Epoch {epoch:02d}/{args.epochs} | loss={avg_loss:.4f} | val_psnr={val_psnr:.3f} dB | {dt:.1f}s"
        )
        if val_psnr > best_psnr:
            best_psnr = val_psnr
            torch.save(student.state_dict(), args.out_dir / "best_lite.pt")
            export_rife_lite_ncnn(student, args.out_dir)
            print(f"    [+] Exported RIFE-Lite ncnn ({best_psnr:.3f} dB)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
