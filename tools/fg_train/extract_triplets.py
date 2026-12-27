#!/usr/bin/env python3
"""Extract clean, deduplicated 120fps frame triplets (t-1, t, t+1) for RIFE fine-tuning."""

from __future__ import annotations

import argparse
import json
import random
import subprocess  # nosec B404
import sys
from pathlib import Path

import numpy as np
from PIL import Image


def probe_video(path: Path) -> tuple[float, int, int]:
    """Return (duration_sec, width, height) using ffprobe."""
    cmd = [
        "ffprobe",
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height:format=duration",
        "-of",
        "json",
        str(path),
    ]
    out = subprocess.check_output(cmd, text=True)  # nosec B603
    data = json.loads(out)
    dur = float(data["format"]["duration"])
    st = data["streams"][0]
    return dur, int(st["width"]), int(st["height"])


def iter_window_frames(path: Path, start_s: float, window_s: float, out_w: int, out_h: int):
    """Yield RGB24 numpy frames from a seeked ffmpeg window."""
    cmd = [
        "ffmpeg",
        "-v",
        "error",
        "-ss",
        f"{start_s:.2f}",
        "-t",
        f"{window_s:.2f}",
        "-i",
        str(path),
        "-vf",
        f"scale={out_w}:{out_h}:flags=lanczos",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-",
    ]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE)  # nosec B603
    frame_bytes = out_w * out_h * 3
    if proc.stdout is None:
        raise RuntimeError("ffmpeg stdout pipe is None")
    try:
        while True:
            buf = proc.stdout.read(frame_bytes)
            if len(buf) < frame_bytes:
                break
            yield np.frombuffer(buf, dtype=np.uint8).reshape((out_h, out_w, 3))
    finally:
        proc.stdout.close()
        proc.wait()


def mean_abs_diff(a: np.ndarray, b: np.ndarray) -> float:
    """Fast mean absolute pixel difference on strided subsample."""
    return float(np.mean(np.abs(a[::4, ::4, :].astype(np.int16) - b[::4, ::4, :].astype(np.int16))))


def save_png(arr: np.ndarray, path: Path) -> None:
    Image.fromarray(arr).save(path, format="PNG", compress_level=1)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--input-dir",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos"),
    )
    ap.add_argument(
        "--out-dir",
        type=Path,
        default=Path("/home/everlite/Videos/FG_native_Trainingsvideos/dataset"),
    )
    ap.add_argument("--max-triplets", type=int, default=16000)
    ap.add_argument("--windows-per-video", type=int, default=24)
    ap.add_argument("--window-sec", type=float, default=4.0)
    ap.add_argument("--width", type=int, default=512)
    ap.add_argument("--height", type=int, default=288)
    ap.add_argument("--min-diff", type=float, default=1.2)
    ap.add_argument("--max-diff", type=float, default=42.0)
    ap.add_argument("--seed", type=int, default=42)
    args = ap.parse_args()

    videos = sorted(
        p
        for p in args.input_dir.iterdir()
        if p.is_file() and p.suffix.lower() in {".mp4", ".mkv", ".mov"}
    )
    if not videos:
        print(f"No videos found in {args.input_dir}", file=sys.stderr)
        return 1

    triplets_dir = args.out_dir / "triplets"
    triplets_dir.mkdir(parents=True, exist_ok=True)
    rng = random.Random(args.seed)  # nosec B311

    per_video_cap = max(1, args.max_triplets // len(videos))
    skipped_dup = 0
    skipped_cut = 0
    train_rel: list[str] = []
    val_rel: list[str] = []
    idx = 0

    for vid in videos:
        dur, vw, vh = probe_video(vid)
        trim = 6.0 if dur >= 30.0 else 0.5
        usable = max(0.0, dur - 2.0 * trim)
        win_sec = min(args.window_sec, max(1.5, usable))
        if usable < 1.5:
            continue
        n_win = (
            args.windows_per_video
            if dur >= 30.0
            else min(args.windows_per_video, max(2, int(usable / win_sec)))
        )
        step = max(0.0, (usable - win_sec) / max(1, n_win - 1)) if n_win > 1 else 0.0
        vid_kept = 0
        print(f"[*] {vid.name} ({vw}x{vh}, {dur:.1f}s) -> target {per_video_cap} triplets")
        val_window = max(0, n_win - 1) if n_win >= 2 else -1
        for w_i in range(n_win):
            if vid_kept >= per_video_cap or (len(train_rel) + len(val_rel)) >= args.max_triplets:
                break
            start_s = trim + w_i * step
            frames = list(iter_window_frames(vid, start_s, win_sec, args.width, args.height))
            is_val = w_i == val_window
            # Step by 2 frames to avoid overlapping identical pairs while keeping diversity
            for i in range(0, len(frames) - 2, 2):
                if (
                    vid_kept >= per_video_cap
                    or (len(train_rel) + len(val_rel)) >= args.max_triplets
                ):
                    break
                f0, f1, f2 = frames[i], frames[i + 1], frames[i + 2]
                d01 = mean_abs_diff(f0, f1)
                d12 = mean_abs_diff(f1, f2)
                if d01 < args.min_diff or d12 < args.min_diff:
                    skipped_dup += 1
                    continue
                d02 = mean_abs_diff(f0, f2)
                if d02 > args.max_diff:
                    skipped_cut += 1
                    continue
                idx += 1
                rel = f"{idx:06d}"
                tdir = triplets_dir / rel
                tdir.mkdir(parents=True, exist_ok=True)
                save_png(f0, tdir / "im1.png")
                save_png(f1, tdir / "im2.png")
                save_png(f2, tdir / "im3.png")
                (val_rel if is_val else train_rel).append(rel)
                vid_kept += 1
        print(f"    kept {vid_kept} triplets from {vid.name}")

    rng.shuffle(train_rel)
    rng.shuffle(val_rel)
    if not val_rel and len(train_rel) > 1:
        val_n = max(1, int(len(train_rel) * 0.05))
        val_list = train_rel[:val_n]
        train_list = train_rel[val_n:]
    else:
        train_list = train_rel
        val_list = val_rel
    (args.out_dir / "tri_train.txt").write_text("\n".join(train_list) + "\n", encoding="utf-8")
    (args.out_dir / "tri_val.txt").write_text("\n".join(val_list) + "\n", encoding="utf-8")
    print(
        f"[+] Done: {len(train_list)} train + {len(val_list)} val triplets "
        f"(skipped {skipped_dup} duplicates, {skipped_cut} scene cuts) -> {args.out_dir}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
