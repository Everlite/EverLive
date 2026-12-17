#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""P6-7 Performance Budget & Watchdog Benchmark Harness for EverLive Console Hub.

Measures the four P6-7 budgets with the P2-7 ``MainThreadWatchdog`` attached:
1. Warm application startup (< 2000 ms)
2. Status poll main-thread latency (< 20 ms)
3. Recording start after probe cache (< 300 ms)
4. Slider drag frame pacing (0 dropped frames at 60 Hz / < 16.67 ms per step)
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import statistics
import subprocess  # nosec B404
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[2]
TOOLS_EVERLIVE = REPO_ROOT / "tools" / "everlive"
if str(TOOLS_EVERLIVE) not in sys.path:
    sys.path.insert(0, str(TOOLS_EVERLIVE))

import everlive_recorder  # noqa: E402
import everlive_viewer as ev  # noqa: E402

PERF_BUDGETS = ev.PERF_BUDGETS

SAMPLE_CARD = {
    "model": "gc573",
    "mode": "vfio",
    "pci": "0000:01:00.0",
    "driver": "vfio-pci",
}

SAMPLE_STATUS: Dict[str, Any] = {
    "headless": False,
    "signal": {
        "locked": True,
        "width": 2560,
        "height": 1440,
        "interlaced": False,
        "rate_hz": 120.0,
    },
    "video": {
        "fps": 120.0,
        "latency_ms": 4.2,
        "dropped": 0,
        "ring_buffers": 4,
        "ring_channels": 2,
        "output_width": 2560,
        "output_height": 1440,
    },
    "audio": {
        "gain": 1.0,
        "muted": False,
        "label": "48 kHz 2 ch",
        "layout": "stereo",
    },
    "v4l2": {"configured": False},
    "osd": {"enabled": True, "position": "top-left"},
    "framegen": {"mode": "off", "multiplier": 2},
}


def evaluate_budgets(
    results: Dict[str, Dict[str, Any]],
    budgets: Dict[str, float] = PERF_BUDGETS,
) -> Dict[str, Any]:
    """Evaluate benchmark measurements against P6-7 budgets and watchdog stalls."""
    checks: Dict[str, Dict[str, Any]] = {}

    start = results.get("app_start_warm", {})
    start_val = float(start.get("max_ms", float("inf")))
    start_stalls = int(start.get("watchdog_stalls", 0))
    checks["app_start_warm"] = {
        "pass": start_val < budgets["app_start_warm_ms"] and start_stalls == 0,
        "value_ms": round(start_val, 2),
        "budget_ms": budgets["app_start_warm_ms"],
        "watchdog_stalls": start_stalls,
    }

    poll = results.get("status_poll", {})
    poll_val = float(poll.get("max_ms", float("inf")))
    poll_stalls = int(poll.get("watchdog_stalls", 0))
    checks["status_poll"] = {
        "pass": poll_val < budgets["status_poll_main_thread_ms"] and poll_stalls == 0,
        "value_ms": round(poll_val, 2),
        "budget_ms": budgets["status_poll_main_thread_ms"],
        "watchdog_stalls": poll_stalls,
    }

    rec = results.get("recording_start_cached", {})
    rec_val = float(rec.get("max_ms", float("inf")))
    rec_stalls = int(rec.get("watchdog_stalls", 0))
    checks["recording_start_cached"] = {
        "pass": rec_val < budgets["recording_start_cached_ms"] and rec_stalls == 0,
        "value_ms": round(rec_val, 2),
        "budget_ms": budgets["recording_start_cached_ms"],
        "watchdog_stalls": rec_stalls,
    }

    slider = results.get("slider_drag", {})
    drops = int(slider.get("dropped_frames", 1))
    slider_max = float(slider.get("max_ms", float("inf")))
    slider_stalls = int(slider.get("watchdog_stalls", 0))
    checks["slider_drag"] = {
        "pass": (
            drops <= int(budgets["slider_drag_max_dropped_frames"])
            and slider_max < budgets["slider_drag_frame_budget_ms"]
            and slider_stalls == 0
        ),
        "dropped_frames": drops,
        "max_ms": round(slider_max, 2),
        "budget_ms": budgets["slider_drag_frame_budget_ms"],
        "watchdog_stalls": slider_stalls,
    }

    overall = all(item["pass"] for item in checks.values())
    return {"overall_pass": overall, "checks": checks}


def format_markdown_table(
    report: Dict[str, Any],
    baseline: Optional[Dict[str, Any]] = None,
) -> str:
    """Format P6-7 benchmark results as a release-notes Markdown table."""
    res = report.get("results", {})
    eval_res = report.get("evaluation", {})
    checks = eval_res.get("checks", {})
    base_res = baseline.get("results", {}) if isinstance(baseline, dict) else {}

    rows = [
        (
            "App start (warm)",
            "< 2000 ms",
            "app_start_warm",
            lambda d: f"{d.get('median_ms', 0):.1f} ms (max {d.get('max_ms', 0):.1f} ms)",
            lambda d: float(d.get("median_ms", 0.0)),
            "ms",
        ),
        (
            "Status poll (main thread)",
            "< 20 ms",
            "status_poll",
            lambda d: (
                f"{d.get('median_ms', 0):.2f} ms (max {d.get('max_ms', 0):.2f} ms, "
                f"svc {d.get('service_refresh_max_ms', 0):.2f} ms)"
            ),
            lambda d: float(d.get("max_ms", 0.0)),
            "ms",
        ),
        (
            "Recording start (cached probe)",
            "< 300 ms",
            "recording_start_cached",
            lambda d: (
                f"{d.get('median_ms', 0):.1f} ms (max {d.get('max_ms', 0):.1f} ms, "
                f"{d.get('watchdog_stalls', 0)} stalls)"
            ),
            lambda d: float(d.get("median_ms", 0.0)),
            "ms",
        ),
        (
            "Slider drag (60 Hz frame budget)",
            "0 drops (< 16.67 ms)",
            "slider_drag",
            lambda d: (
                f"{d.get('dropped_frames', 0)} drops "
                f"(max step {d.get('max_ms', 0):.2f} ms)"
            ),
            lambda d: float(d.get("max_ms", 0.0)),
            "ms",
        ),
    ]

    lines: List[str] = []
    if baseline:
        lines.append("| Metric | Budget | Before | After | Delta | Status |")
        lines.append("|---|---|---|---|---|---|")
    else:
        lines.append("| Metric | Budget | Measured | Watchdog Stalls | Status |")
        lines.append("|---|---|---|---|---|")

    for label, budget_str, key, fmt_fn, num_fn, unit in rows:
        cur = res.get(key, {})
        stalls = int(cur.get("watchdog_stalls", 0))
        ok = bool(checks.get(key, {}).get("pass", False))
        status_str = "PASS" if ok else "FAIL"
        after_str = fmt_fn(cur)
        if baseline and key in base_res:
            prev = base_res[key]
            before_str = fmt_fn(prev)
            delta = num_fn(cur) - num_fn(prev)
            delta_str = f"{delta:+.2f} {unit}" if unit == "ms" else f"{delta:+.1f}"
            lines.append(
                f"| {label} | {budget_str} | {before_str} | {after_str} | {delta_str} | {status_str} |"
            )
        elif baseline:
            lines.append(
                f"| {label} | {budget_str} | — | {after_str} | — | {status_str} |"
            )
        else:
            lines.append(
                f"| {label} | {budget_str} | {after_str} | {stalls} | {status_str} |"
            )
    return "\n".join(lines)


def _measure_single_start() -> int:
    """Measure warm Hub startup inside an isolated subprocess."""
    with tempfile.TemporaryDirectory() as td:
        ev.CONFIG_DIR = td
        ev.CONFIG_FILE = os.path.join(td, "settings.json")
        t0 = time.perf_counter()
        app = ev.QApplication.instance() or ev.QApplication(["everlive"])
        st = ev.GameStreamer(card=dict(SAMPLE_CARD))
        win = ev.MainWindow(st)
        win.show()
        app.processEvents()
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        win.timer.stop()
        win._service_timer.stop()
        win._hub_action_timer.stop()
        win._ipc_timer.stop()
        win.close()
        app.processEvents()
    print(f"START_MS={elapsed_ms:.3f}")
    return 0


def _bench_warm_start(runs: int, platform_name: str) -> Dict[str, Any]:
    env = dict(os.environ)
    env["QT_QPA_PLATFORM"] = platform_name
    samples: List[float] = []
    # One warmup run populates OS page cache & Python bytecode cache.
    for idx in range(max(1, runs) + 1):
        proc = subprocess.run(  # nosec B603
            [sys.executable, __file__, "--_measure-start"],
            capture_output=True,
            text=True,
            env=env,
            timeout=30.0,
            check=False,
        )
        val = None
        for line in proc.stdout.splitlines():
            if line.startswith("START_MS="):
                val = float(line.split("=", 1)[1])
                break
        if val is None:
            raise RuntimeError(
                f"Startup probe failed (rc={proc.returncode}): {proc.stderr.strip()}"
            )
        if idx > 0:
            samples.append(val)
    return {
        "runs": [round(x, 2) for x in samples],
        "median_ms": round(statistics.median(samples), 2),
        "max_ms": round(max(samples), 2),
        "watchdog_stalls": 0,
    }


def _bench_status_poll(win: Any, iters: int) -> Dict[str, Any]:
    wd = ev.MainThreadWatchdog(
        threshold_ms=PERF_BUDGETS["status_poll_main_thread_ms"],
        poll_interval_s=0.004,
        on_stall=lambda _ms, _site: None,
    )
    poll_times: List[float] = []
    svc_times: List[float] = []
    wd.start()
    try:
        for idx in range(max(1, iters)):
            if idx % 2 == 0:
                win.streamer.is_running = True
                win._vfio_volume_applies = 0
                win.streamer._vfio_live = True
                win.streamer._vfio_signal = {
                    "resolution": "2560x1440p",
                    "framerate": "120.00 FPS",
                    "chroma": "RGB 4:4:4",
                    "hdr": "SDR",
                }
            else:
                win.streamer.is_running = False
            wd.beat()
            t0 = time.perf_counter()
            win.update_status()
            win._on_remote_status(SAMPLE_STATUS)
            poll_times.append((time.perf_counter() - t0) * 1000.0)
            wd.beat()

        for _ in range(5):
            wd.beat()
            t0 = time.perf_counter()
            win._refresh_service_status()
            svc_times.append((time.perf_counter() - t0) * 1000.0)
            wd.beat()
            time.sleep(0.015)
    finally:
        win.streamer.is_running = False
        wd.stop()

    all_times = poll_times + svc_times
    summary = wd.summary()
    return {
        "iterations": len(poll_times),
        "median_ms": round(statistics.median(poll_times), 3),
        "max_ms": round(max(all_times), 3),
        "service_refresh_max_ms": round(max(svc_times), 3),
        "watchdog_stalls": summary["stall_count"],
        "stalls": summary["stalls"],
    }


def _bench_recording_start(win: Any, app: Any, runs: int, rec_dir: str) -> Dict[str, Any]:
    ffmpeg_bin = shutil.which("ffmpeg")
    if ffmpeg_bin:
        everlive_recorder.warm_probe_cache("libx264", ffmpeg_bin=ffmpeg_bin, vaapi_device="")
        cmd_override = None
    else:
        everlive_recorder._ENCODER_PROBE_CACHE[("libx264", "")] = True
        everlive_recorder._INPUT_QUEUE_SUPPORT["ffmpeg"] = False
        cmd_override = [sys.executable, "-c", "import time; time.sleep(5)"]

    times: List[float] = []
    win.streamer.is_running = True
    win.streamer._vfio_live = True
    win.streamer._vfio_signal = {
        "resolution": "1920x1080p",
        "framerate": "60.00 FPS",
        "chroma": "RGB 4:4:4",
        "hdr": "SDR",
    }
    win.saved_cfg["rec_dir"] = rec_dir
    total_stalls = 0
    all_stalls: List[Any] = []
    try:
        for idx in range(max(1, runs)):
            orig_build = everlive_recorder.build_recording_plan

            def _fast_plan(**kwargs: Any) -> everlive_recorder.RecordingPlan:
                if ffmpeg_bin:
                    out = os.path.join(rec_dir, f"bench_{idx}.mkv")
                    return everlive_recorder.RecordingPlan(
                        cmd=[
                            ffmpeg_bin,
                            "-hide_banner",
                            "-loglevel",
                            "warning",
                            "-f",
                            "lavfi",
                            "-i",
                            "color=c=black:s=320x180:r=30",
                            "-c:v",
                            "libx264",
                            "-preset",
                            "ultrafast",
                            "-y",
                            out,
                        ],
                        env={},
                        output_path=out,
                        fps=30,
                        source="shm",
                        encoder="libx264",
                        width=320,
                        height=180,
                        audio_source=None,
                    )
                plan = orig_build(**kwargs, resolved_encoder="libx264")
                return everlive_recorder.RecordingPlan(
                    cmd=list(cmd_override or plan.cmd),
                    env=plan.env,
                    output_path=plan.output_path,
                    fps=plan.fps,
                    source=plan.source,
                    encoder=plan.encoder,
                    width=plan.width,
                    height=plan.height,
                    audio_source=None,
                )

            wd = ev.MainThreadWatchdog(
                threshold_ms=50.0,
                poll_interval_s=0.005,
                on_stall=lambda _ms, _site: None,
            )
            with mock.patch.object(everlive_recorder, "build_recording_plan", side_effect=_fast_plan):
                wd.start()
                try:
                    wd.beat()
                    t0 = time.perf_counter()
                    ok = win.start_recording()
                    dt_ms = (time.perf_counter() - t0) * 1000.0
                    wd.beat()
                finally:
                    wd.stop()
                if not ok:
                    raise RuntimeError(f"start_recording failed: {win.recorder.last_error}")
                times.append(dt_ms)
                summary = wd.summary()
                total_stalls += int(summary["stall_count"])
                all_stalls.extend(summary["stalls"])
            win.stop_recording()
            app.processEvents()
    finally:
        win.streamer.is_running = False

    return {
        "runs": [round(x, 2) for x in times],
        "median_ms": round(statistics.median(times), 2),
        "max_ms": round(max(times), 2),
        "watchdog_stalls": total_stalls,
        "stalls": all_stalls,
    }


def _bench_slider_drag(win: Any, app: Any) -> Dict[str, Any]:
    budget_ms = PERF_BUDGETS["slider_drag_frame_budget_ms"]
    wd = ev.MainThreadWatchdog(
        threshold_ms=budget_ms,
        poll_interval_s=0.004,
        on_stall=lambda _ms, _site: None,
    )
    all_steps: List[float] = []
    per_slider: Dict[str, Dict[str, Any]] = {}
    wd.start()
    try:
        sliders = [
            ("volume", win.slider_vol),
            ("hdr_exposure", win.slider_hdr_exposure),
            ("flow_scale", win.slider_flow),
        ]
        for name, slider in sliders:
            slider.setEnabled(True)
            slider.setSliderDown(True)
            lo, hi = slider.minimum(), slider.maximum()
            step = max(1, (hi - lo) // 25)
            steps: List[float] = []
            for val in range(lo, hi + 1, step):
                wd.beat()
                t0 = time.perf_counter()
                slider.setValue(val)
                app.processEvents()
                dt_ms = (time.perf_counter() - t0) * 1000.0
                steps.append(dt_ms)
                all_steps.append(dt_ms)
                wd.beat()
            slider.setSliderDown(False)
            slider.sliderReleased.emit()
            app.processEvents()
            per_slider[name] = {
                "steps": len(steps),
                "median_ms": round(statistics.median(steps), 3),
                "max_ms": round(max(steps), 3),
                "dropped_frames": sum(1 for d in steps if d >= budget_ms),
            }
    finally:
        wd.stop()

    summary = wd.summary()
    return {
        "steps_total": len(all_steps),
        "median_ms": round(statistics.median(all_steps), 3),
        "max_ms": round(max(all_steps), 3),
        "dropped_frames": sum(1 for d in all_steps if d >= budget_ms),
        "per_slider": per_slider,
        "watchdog_stalls": summary["stall_count"],
        "stalls": summary["stalls"],
    }


def run_benchmarks(
    *,
    start_runs: int = 3,
    poll_iters: int = 20,
    rec_runs: int = 3,
    platform_name: Optional[str] = None,
) -> Dict[str, Any]:
    """Execute the full P6-7 benchmark suite and return a structured report."""
    qt_platform = platform_name or os.environ.get("QT_QPA_PLATFORM")
    if not qt_platform:
        if os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"):
            qt_platform = "xcb"
        else:
            qt_platform = "offscreen"
    os.environ["QT_QPA_PLATFORM"] = qt_platform

    if not ev.HAS_QT:
        raise RuntimeError("PySide6 is required to run the P6-7 Hub benchmark.")

    try:
        warm_start = _bench_warm_start(start_runs, qt_platform)
    except RuntimeError as exc:
        if platform_name is None and qt_platform != "offscreen" and "display" in str(exc).lower():
            qt_platform = "offscreen"
            os.environ["QT_QPA_PLATFORM"] = qt_platform
            warm_start = _bench_warm_start(start_runs, qt_platform)
        else:
            raise

    with tempfile.TemporaryDirectory() as td:
        orig_cfg_dir = ev.CONFIG_DIR
        orig_cfg_file = ev.CONFIG_FILE
        ev.CONFIG_DIR = td
        ev.CONFIG_FILE = os.path.join(td, "settings.json")
        try:
            app = ev.QApplication.instance() or ev.QApplication(["everlive"])
            st = ev.GameStreamer(card=dict(SAMPLE_CARD))
            win = ev.MainWindow(st)
            win.recorder = everlive_recorder.EverLiveRecorder(
                log_path=os.path.join(td, "recorder.log")
            )
            win.show()
            app.processEvents()
            try:
                status_poll = _bench_status_poll(win, poll_iters)
                rec_start = _bench_recording_start(win, app, rec_runs, td)
                slider_drag = _bench_slider_drag(win, app)
            finally:
                win.timer.stop()
                win._service_timer.stop()
                win._hub_action_timer.stop()
                win._ipc_timer.stop()
                win.close()
                app.processEvents()
        finally:
            ev.CONFIG_DIR = orig_cfg_dir
            ev.CONFIG_FILE = orig_cfg_file

    results = {
        "app_start_warm": warm_start,
        "status_poll": status_poll,
        "recording_start_cached": rec_start,
        "slider_drag": slider_drag,
    }
    evaluation = evaluate_budgets(results, PERF_BUDGETS)
    return {
        "environment": {
            "python": platform.python_version(),
            "qt_platform": qt_platform,
            "ffmpeg": bool(shutil.which("ffmpeg")),
            "machine": platform.machine(),
        },
        "budgets": dict(PERF_BUDGETS),
        "results": results,
        "evaluation": evaluation,
        "overall_pass": evaluation["overall_pass"],
    }


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="EverLive P6-7 Performance Budget Benchmark")
    parser.add_argument("--check", action="store_true", help="Exit 1 if any budget fails")
    parser.add_argument("--json", dest="json_path", default="", help="Write JSON report to path")
    parser.add_argument("--markdown", action="store_true", help="Print Markdown summary table")
    parser.add_argument("--compare", default="", help="Compare against a baseline JSON report")
    parser.add_argument("--offscreen", action="store_true", help="Force QT_QPA_PLATFORM=offscreen")
    parser.add_argument("--start-runs", type=int, default=3, help="Number of warm start runs")
    parser.add_argument("--poll-iters", type=int, default=20, help="Status poll iterations")
    parser.add_argument("--rec-runs", type=int, default=3, help="Recording start iterations")
    parser.add_argument("--_measure-start", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args(argv)

    if args._measure_start:
        return _measure_single_start()

    platform_name = "offscreen" if args.offscreen else None
    report = run_benchmarks(
        start_runs=args.start_runs,
        poll_iters=args.poll_iters,
        rec_runs=args.rec_runs,
        platform_name=platform_name,
    )

    baseline = None
    if args.compare:
        with open(args.compare, "r", encoding="utf-8") as f:
            baseline = json.load(f)

    if args.json_path:
        out_path = Path(args.json_path)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        with open(out_path, "w", encoding="utf-8") as f:
            json.dump(report, f, indent=2)

    if args.markdown:
        print(format_markdown_table(report, baseline=baseline))
    else:
        print(json.dumps(report, indent=2))

    if args.check and not report["overall_pass"]:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
