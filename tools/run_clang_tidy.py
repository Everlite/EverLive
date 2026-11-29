#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Run clang-tidy over every translation unit in a compile_commands.json.

The repository keeps third-party code (jsmn) out of the analysis.  The script
runs one clang-tidy process per file in parallel, prints only failing output,
and exits non-zero when a diagnostic is reported.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import subprocess
import sys
from pathlib import Path


def load_files(compdb: Path, only_prefix: str | None = None) -> list[str]:
    entries = json.loads(compdb.read_text(encoding="utf-8"))
    files = {
        entry["file"]
        for entry in entries
        if "third_party" not in entry["file"] and Path(entry["file"]).suffix == ".c"
    }
    if only_prefix:
        prefix = str(Path(only_prefix).resolve())
        files = {name for name in files if name == prefix or name.startswith(prefix + os.sep)}
    return sorted(files)


def run_one(clang_tidy: str, compdb_dir: Path, source: str) -> tuple[str, str, int]:
    proc = subprocess.run(
        [clang_tidy, "-p", str(compdb_dir), source],
        capture_output=True,
        text=True,
        check=False,
    )
    output = (proc.stdout + proc.stderr).strip()
    failed = proc.returncode != 0 or ": error:" in output
    return source, output, 1 if failed else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compdb", default="compile_commands.json")
    parser.add_argument("--clang-tidy", default=os.environ.get("CLANG_TIDY", "clang-tidy"))
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1)
    parser.add_argument(
        "--only-prefix",
        default=None,
        help="analyse only files under this path (for example tests)",
    )
    args = parser.parse_args()

    compdb = Path(args.compdb).resolve()
    if not compdb.is_file():
        print(f"error: compile database not found: {compdb}", file=sys.stderr)
        return 1

    files = load_files(compdb, args.only_prefix)
    failures: list[tuple[str, str]] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = [pool.submit(run_one, args.clang_tidy, compdb.parent, source) for source in files]
        for future in concurrent.futures.as_completed(futures):
            source, output, failed = future.result()
            if failed:
                failures.append((source, output))

    for source, output in sorted(failures):
        print(f"=== {source}")
        print(output)

    if failures:
        print(f"clang-tidy reported issues in {len(failures)}/{len(files)} files", file=sys.stderr)
        return 1

    print(f"clang-tidy: {len(files)} files clean")
    return 0


if __name__ == "__main__":
    sys.exit(main())
