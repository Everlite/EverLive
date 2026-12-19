# EverLive Release Verification Checklist

This checklist documents the end-to-end process for cutting an EverLive
release (`vX.Y.Z`). Follow the steps in order—in particular, the Arch
`PKGBUILD` / `SHA256SUMS` update **must** happen after pushing the `vX.Y.Z`
tag so the checksum matches GitHub's generated source tarball.

---

## 1. Pre-Release Register & Deprecation Review

Before bumping `VERSION`, review the project registers and governance docs:

- [ ] **Issue & hardening register:** Confirm no open release-blocker or `plan/hardening` P0 issues remain unaddressed for this milestone.
- [ ] **Threat model & security checklist:** Confirm [`docs/THREAT_MODEL.md`](THREAT_MODEL.md) and [`docs/SECURITY_CHECKLIST.md`](SECURITY_CHECKLIST.md) reflect any new trust boundaries, helpers, or IPC/SHM changes landed since the last tag.
- [ ] **ADRs:** Confirm any architectural or ABI changes have an accepted record in [`docs/adr/`](adr/README.md).
- [ ] **Deprecation register:** Review [`docs/DEPRECATION.md`](DEPRECATION.md). Verify new deprecations emit warnings and are listed in `Active Deprecations`; for minor/major releases (`X.Y.0`), check whether any item has completed its one-minor-release warning window and is ready for removal.
- [ ] **QA matrix:** Review [`docs/QA-MATRIX.md`](QA-MATRIX.md) to identify T1/T2 hardware checks needed for cards affected by this release.

---

## 2. Version Bump & Changelog

`VERSION` at the repository root is the single source of truth for the release
version (`X.Y.Z`). The C Makefiles (`-DEVERLIVE_VERSION`), `everlive_viewer.py`,
`play.sh`, `install.sh`, and `uninstall.sh` all read `VERSION` automatically.

Update these tracked files for a new release:

- [ ] `VERSION` (`X.Y.Z`)
- [ ] `README.md` (version badge `version-vX.Y.Z-blue.svg`)
- [ ] `packaging/arch/everlive/PKGBUILD` (`pkgver=X.Y.Z`)
- [ ] `tools/opengc573-userd/README.md` (example `status.get` JSON response)
- [ ] `docs/ADDING_A_NEW_CARD.md` (example `status.get` JSON response)
- [ ] `CHANGELOG.md`: move `## [Unreleased]` entries into `## [X.Y.Z] - YYYY-MM-DD` (including `### Deprecated` / `### Removed` / `### Security` as applicable), add any missing PR summaries since the previous tag, credit community hardware verification contributors under `### Hardware Verification`, publish updated `make bench` performance budget numbers when they change, and keep an empty `## [Unreleased]` section at the top.
- [ ] `docs/audit/2026-11.md`: update finding statuses and release versions for any hardening tasks shipped in `vX.Y.Z`.

Verify everything matches before committing:

```bash
make release-check
```

`tools/release.sh` automates the clean-tree check, build/test gates,
`make release-check`, `make abi-check`, source tarball + `SHA256SUMS`
generation, audit/QA register summary, GPG-signed tag creation, and optional
GitHub release draft:

```bash
./tools/release.sh --dry-run
```

---

## 3. Automated Build, Test, ABI & Static Analysis Gates

Run locally (and confirm green on GitHub Actions CI for `dev`):

- [ ] **Tree hygiene:** `python3 tools/check_tree_hygiene.py`
- [ ] **Documentation & drift check:** `make docs-check`
- [ ] **Full build (core, GC573, GC570D, cam, HWS UHD):**
  ```bash
  ./build.sh && make hwsuhd
  ```
- [ ] **Unit & integration suite (`make check`):**
  ```bash
  make check
  ```
  (Runs C unit tests via `make -C tests test` and Python tests via `python3 -m unittest discover -s tools/everlive/tests`.)
- [ ] **ABI & ELF hardening:** `make abi-check`
- [ ] **Performance budgets (P6-7):** `make bench` (`python3 tools/qa/perf_bench.py --offscreen --check --markdown`)
- [ ] **Fuzz corpus replay:** `make -C tests fuzz-regressions`
- [ ] **Sanitizers (ASan/UBSan + TSan):**
  ```bash
  make asan && make tsan
  ```
- [ ] **Static analysis & linters** (or verify the CI `lint` and `actionlint` jobs are green):
  ```bash
  make lint
  ```
- [ ] **Out-of-tree tarball build & clean uninstall:** `make distcheck`

---

## 4. Container & Staged Install Verification

- [ ] **Local staged install/uninstall:**
  ```bash
  rm -rf /tmp/everlive-stage
  make install DESTDIR=/tmp/everlive-stage PREFIX=/usr
  make uninstall DESTDIR=/tmp/everlive-stage PREFIX=/usr
  rm -rf /tmp/everlive-stage
  ```
- [ ] **Host diagnostics (`everlive-ctl doctor`):**
  ```bash
  ./tools/libeverlive-core/everlive-ctl doctor
  ```
  Confirm `0 error(s)` on a configured test machine.
- [ ] **Hardware smoke check (available cards):**
  - Launch `./play.sh` (or `sudo make install && everlive`), verify video lock, audio playback/tap, passthrough, and optional recording/framegen.
  - If suspend/resume or service changes landed in this release, verify `systemctl --user status everlive.service` / resume recovery.
- [ ] **Multi-distro container install (`distro-matrix` CI job):**
  Confirm the `distro-matrix` workflow in `.github/workflows/ci.yml` is green across all three containers (`archlinux:base-devel`, `ubuntu:24.04`, `fedora:latest`), verifying:
  - `DESTDIR` staged `./install.sh --non-interactive --no-deps --no-loopback --prefix=/usr` matches `make install`
  - `everlive-ctl doctor --json` reports zero unexpected failures
  - `./install.sh --dry-run` and live container `./install.sh` + `./uninstall.sh` leave zero leftover files.
- [ ] **Community hardware verification bundle:**
  ```bash
  python3 tools/qa/run.py --card auto --record --audio --json qa-report.json
  ```
  Follow [`docs/T2-VERIFICATION.md`](T2-VERIFICATION.md). Expected: the terminal
  summary ends with `overall_status: pass`, `qa-output/logs/doctor.json`
  contains `"errors": 0`, and `ffprobe` reports a video stream (plus audio when
  `--audio` was used) with a non-zero duration. Attach `qa-output/qa-report.json`
  and the `qa-output/logs/` bundle to the GitHub Release assets (or the release
  QA issue), then update the matching rows in [`docs/QA-MATRIX.md`](QA-MATRIX.md)
  and credit contributors in [`CHANGELOG.md`](../CHANGELOG.md). Use
  `--card gc553g2` for the USB card and `--inputs 1,2` for GC570D dual-input;
  add `--suspend` / `--unplug` only when those destructive paths were explicitly
  exercised.

---

## 5. Hardware Verification — T1 & T2 Reports

Collect both maintainer (**T1**) and community/contributor (**T2**) reports for affected cards before tagging:

- [ ] **T1 — Maintainer Hardware Report:**
  - Run host diagnostics: `./tools/libeverlive-core/everlive-ctl doctor` (`0 error(s)`).
  - Run live Console Hub / `./play.sh` smoke check: verify video lock, audio playback/tap, passthrough, optional recording/framegen, and `systemctl --user status everlive.service` / suspend recovery if service or sleep hooks changed.
  - Capture the T1 QA harness bundle on primary maintainer hardware:
    ```bash
    python3 tools/qa/run.py --card gc573 --record --audio --json qa-report-t1.json
    ```
- [ ] **T2 — Community / Contributor Hardware Reports:**
  - Collect harness runs for additional supported cards exercised in this release (`--card gc570d --inputs 1,2`, `--card hwsuhd`, `--card gc553g2`, adding `--suspend` / `--unplug` when those destructive paths were tested):
    ```bash
    python3 tools/qa/run.py --card auto --record --audio --json qa-report-t2.json
    ```
  - For both T1 and T2 reports, confirm the terminal summary ends with `overall_status: pass`, `qa-output/logs/doctor.json` reports `"errors": 0`, and `ffprobe` sees a video stream (plus audio when `--audio` was used) with non-zero duration.

---

## 6. Merge, Tarball + Checksums, Signed Tag & GitHub Release

Execute in this exact order:

1. **Commit & push version bump on `dev`:**
   ```bash
   git commit -m "chore(release): prepare vX.Y.Z"
   git push origin dev
   ```
2. **Merge `dev` into `main` and push:**
   ```bash
   git checkout main
   git pull origin main
   git merge dev -m "Release vX.Y.Z"
   git push origin main
   ```
3. **Generate source tarball, checksums, and GPG-signed tag on `main`:**
   Run `./tools/release.sh` (which runs final checks, builds `dist/everlive-X.Y.Z.tar.gz` and `dist/SHA256SUMS`, and runs `git tag -s vX.Y.Z -m "EverLive vX.Y.Z"`):
   ```bash
   ./tools/release.sh
   (cd dist && sha256sum -c SHA256SUMS)
   git tag -v vX.Y.Z
   git push origin vX.Y.Z
   ```
   > **Important:** Do not move or re-push `vX.Y.Z` after this point—GitHub generates `vX.Y.Z.tar.gz` from this tag commit. Use `--unsigned` only in emergency environments where GPG signing is unavailable.
4. **Publish the GitHub Release:**
   Attach `dist/everlive-X.Y.Z.tar.gz`, `dist/SHA256SUMS`, and the T1/T2 QA report bundles (`qa-report-*.json`, `qa-output/logs/`):
   ```bash
   gh release create vX.Y.Z -R Everlite/EverLive \
     --title "EverLive vX.Y.Z — <Short Summary>" \
     --notes-file <notes-file> \
     dist/everlive-X.Y.Z.tar.gz dist/SHA256SUMS
   ```
   Verify that `.github/workflows/discord-release.yml` succeeds and the release appears on GitHub Releases.

---

## 7. Post-Release Register & Packaging Update

1. **Update Arch `PKGBUILD` and `SHA256SUMS`:**
   ```bash
   git checkout dev
   ./packaging/arch/everlive/update-checksums.sh
   python3 -m unittest tools/everlive/tests/test_installer_supply_chain.py
   ```
   Commit `packaging/arch/everlive/PKGBUILD` and `packaging/arch/everlive/SHA256SUMS` on `dev`, push `dev`, merge into `main`, and push `main` (so CI's `test_release_pkgbuild_has_real_checksum_matching_sha256sums` passes on both branches).
2. **Post-release register updates:**
   - Update [`docs/QA-MATRIX.md`](QA-MATRIX.md) with the release T1/T2 verification dates, results, and contributor handles.
   - Update the issue & hardening registers: close resolved issues, link release notes to any remaining `plan/hardening` items, and update [`docs/THREAT_MODEL.md`](THREAT_MODEL.md) if threat scope changed.
   - Update [`docs/DEPRECATION.md`](DEPRECATION.md) (remove retired entries and record any newly shipped deprecations) and [`SECURITY.md`](../SECURITY.md) (supported versions table on new minor releases).
