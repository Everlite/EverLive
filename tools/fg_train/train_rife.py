#!/usr/bin/env python3
"""Fine-tune RIFE v4.6 on extracted 120fps gaming triplets and export flownet.bin."""

from __future__ import annotations

import argparse
import math
import random
import time
from pathlib import Path

import numpy as np
from PIL import Image
import torch
import torch.nn as nn
import torch.nn.functional as F
from torch.utils.data import DataLoader, Dataset

from rife_ifnet import IFNet, load_ncnn_weights, save_ncnn_weights


class TripletDataset(Dataset):
    def __init__(self, root: Path, list_file: Path, crop: int = 256, train: bool = True):
        self.root = root
        self.items = [
            ln.strip() for ln in list_file.read_text(encoding="utf-8").splitlines() if ln.strip()
        ]
        self.crop = crop
        self.train = train

    def __len__(self) -> int:
        return len(self.items)

    def _load(self, path: Path) -> np.ndarray:
        return np.asarray(Image.open(path).convert("RGB"), dtype=np.uint8)

    def __getitem__(self, idx: int) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor]:
        tdir = self.root / "triplets" / self.items[idx]
        im1 = self._load(tdir / "im1.png")
        im2 = self._load(tdir / "im2.png")
        im3 = self._load(tdir / "im3.png")

        h, w, _ = im1.shape
        if self.train and self.crop > 0 and h >= self.crop and w >= self.crop:
            y = random.randint(0, h - self.crop)  # nosec B311
            x = random.randint(0, w - self.crop)  # nosec B311
            im1 = im1[y : y + self.crop, x : x + self.crop]
            im2 = im2[y : y + self.crop, x : x + self.crop]
            im3 = im3[y : y + self.crop, x : x + self.crop]
            if random.random() < 0.5:  # nosec B311
                im1 = np.ascontiguousarray(im1[:, ::-1])
                im2 = np.ascontiguousarray(im2[:, ::-1])
                im3 = np.ascontiguousarray(im3[:, ::-1])
            if random.random() < 0.5:  # nosec B311
                im1, im3 = im3, im1
        else:
            # Align to multiple of 32 for validation
            nh = (h // 32) * 32
            nw = (w // 32) * 32
            im1 = im1[:nh, :nw]
            im2 = im2[:nh, :nw]
            im3 = im3[:nh, :nw]

        def to_t(arr: np.ndarray) -> torch.Tensor:
            return torch.from_numpy(arr.transpose(2, 0, 1)).float() / 255.0

        return to_t(im1), to_t(im2), to_t(im3)


class SobelLoss(nn.Module):
    """Edge-aware L1 loss for crisp gaming HUD/geometry."""

    def __init__(self):
        super().__init__()
        kx = torch.tensor([[-1, 0, 1], [-2, 0, 2], [-1, 0, 1]], dtype=torch.float32)
        ky = kx.t()
        k = torch.stack([kx, ky], dim=0).unsqueeze(1)
        self.register_buffer("k", k)

    def forward(self, pred: torch.Tensor, target: torch.Tensor) -> torch.Tensor:
        b, c, h, w = pred.shape
        gp = F.conv2d(pred.reshape(b * c, 1, h, w), self.k, padding=1)
        gt = F.conv2d(target.reshape(b * c, 1, h, w), self.k, padding=1)
        return F.l1_loss(gp, gt)


@torch.no_grad()
def evaluate(model: IFNet, loader: DataLoader, device: torch.device) -> float:
    model.eval()
    psnrs: list[float] = []
    for im1, im2, im3 in loader:
        im1, im2, im3 = im1.to(device), im2.to(device), im3.to(device)
        pred, _, _ = model(im1, im3, timestep=0.5)
        mse = F.mse_loss(pred.clamp(0.0, 1.0), im2, reduction="none").mean(dim=(1, 2, 3))
        for m in mse.tolist():
            psnrs.append(-10.0 * math.log10(max(m, 1e-10)))
    return float(sum(psnrs) / max(1, len(psnrs)))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--dataset",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos/dataset"),
    )
    ap.add_argument(
        "--base-dir",
        type=Path,
        default=Path("/usr/local/share/everlive/models/rife-v4.6"),
    )
    ap.add_argument(
        "--out-dir",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos/rife_finetuned"),
    )
    ap.add_argument("--epochs", type=int, default=20)
    ap.add_argument("--batch-size", type=int, default=16)
    ap.add_argument("--lr", type=float, default=1e-4)
    ap.add_argument("--crop", type=int, default=256)
    ap.add_argument("--workers", type=int, default=4)
    args = ap.parse_args()

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    print(f"[*] Device: {device}")
    if device.type == "cuda":
        print(f"[*] GPU: {torch.cuda.get_device_name(0)}")

    model = IFNet().to(device)
    param_path = args.base_dir / "flownet.param"
    bin_path = args.base_dir / "flownet.bin"
    load_ncnn_weights(model, param_path, bin_path)
    print(f"[+] Loaded RIFE v4.6 base weights from {bin_path}")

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
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=1e-4)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=args.epochs, eta_min=1e-6)
    scaler = torch.amp.GradScaler("cuda", enabled=(device.type == "cuda"))

    args.out_dir.mkdir(parents=True, exist_ok=True)
    (args.out_dir / "flownet.param").write_text(
        param_path.read_text(encoding="utf-8"), encoding="utf-8"
    )

    best_psnr = evaluate(model, val_ld, device)
    print(
        f"[*] Baseline RIFE v4.6 Val PSNR: {best_psnr:.3f} dB ({len(train_ds)} train, {len(val_ds)} val)"
    )

    for epoch in range(1, args.epochs + 1):
        model.train()
        t0 = time.monotonic()
        loss_sum = 0.0
        for im1, im2, im3 in train_ld:
            im1 = im1.to(device, non_blocking=True)
            im2 = im2.to(device, non_blocking=True)
            im3 = im3.to(device, non_blocking=True)
            opt.zero_grad(set_to_none=True)
            with torch.amp.autocast("cuda", enabled=(device.type == "cuda")):
                pred, _, _ = model(im1, im3, timestep=0.5)
                loss = F.l1_loss(pred, im2) + 0.1 * sobel(pred, im2)
            scaler.scale(loss).backward()
            scaler.step(opt)
            scaler.update()
            loss_sum += float(loss.item())
        sched.step()
        val_psnr = evaluate(model, val_ld, device)
        dt = time.monotonic() - t0
        avg_loss = loss_sum / max(1, len(train_ld))
        print(
            f"Epoch {epoch:02d}/{args.epochs} | loss={avg_loss:.4f} | val_psnr={val_psnr:.3f} dB | {dt:.1f}s"
        )
        if val_psnr > best_psnr:
            best_psnr = val_psnr
            torch.save(model.state_dict(), args.out_dir / "best.pt")
            save_ncnn_weights(model, args.out_dir / "flownet.bin")
            print(f"    [+] Saved new best flownet.bin ({best_psnr:.3f} dB)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
