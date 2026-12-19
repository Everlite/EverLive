# EverLive Release Verification Checklist

This checklist documents the exact end-to-end process for cutting an EverLive
release (`vX.Y.Z`). Follow the steps in order—in particular, the Arch
`PKGBUILD` / `SHA256SUMS` update **must** happen after pushing the `vX.Y.Z`
tag so the checksum matches GitHub's generated source tarball.

---

## 1. Version Bump & Changelog

`VERSION` at the repository root is the single source of truth for the release
version (`X.Y.Z`). The C Makefiles (`-DEVERLIVE_VERSION`), `everlive_viewer.py`,
`play.sh`, `install.sh`, and `uninstall.sh` all read `VERSION` automatically.

Update these tracked files for a new release:

- [ ] `VERSION` (`X.Y.Z`)
- [ ] `README.md` (version badge `version-vX.Y.Z-blue.svg`)
- [ ] `packaging/arch/everlive/PKGBUILD` (`pkgver=X.Y.Z`)
- [ ] `tools/opengc573-userd/README.md` (example `status.get` JSON response)
- [ ] `docs/ADDING_A_NEW_CARD.md` (example `status.get` JSON response)
- [ ] `CHANGELOG.md`: move `## [Unreleased]` entries into `## [X.Y.Z] - YYYY-MM-DD`, add any missing PR summaries since the previous tag, credit community hardware verification contributors under `### Hardware Verification`, publish updated `make bench` performance budget numbers when they change, and keep an empty `## [Unreleased]` section at the top.

Verify everything matches before committing:

```bash
make release-check
```

`tools/release.sh` automates the clean-tree check, build/test gates,
`make release-check`, source tarball + `SHA256SUMS` generation, audit/QA
register summary, signed tag creation, and optional GitHub release draft:

```bash
./tools/release.sh --dry-run
```

---

## 2. Automated Build, Test & Static Analysis Gates

Run locally (and confirm green on GitHub Actions CI for `dev`):

- [ ] **Tree hygiene:** `python3 tools/check_tree_hygiene.py`
- [ ] **Full build (core, GC573, GC570D, cam, HWS UHD):**
  ```bash
  ./build.sh && make hwsuhd
  ```
- [ ] **C unit tests:** `make -C tests clean test`
- [ ] **Python unit tests:** `python3 -m unittest discover -s tools/everlive/tests -v`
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

---

## 3. Install Staging & Hardware Verification

- [ ] **Staged install/uninstall:**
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

## 4. Merge, Tag, Checksums & GitHub Release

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
3. **Create and push the annotated tag on `main`:**
   ```bash
   git tag -a vX.Y.Z -m "EverLive vX.Y.Z"
   git push origin vX.Y.Z
   ```
   > **Important:** Do not move or re-push `vX.Y.Z` after this point—GitHub generates `vX.Y.Z.tar.gz` from this tag commit.
4. **Update Arch `PKGBUILD` and `SHA256SUMS`:**
   ```bash
   git checkout dev
   ./packaging/arch/everlive/update-checksums.sh
   python3 -m unittest tools/everlive/tests/test_installer_supply_chain.py
   ```
   Commit `packaging/arch/everlive/PKGBUILD` and `packaging/arch/everlive/SHA256SUMS` on `dev`, push `dev`, merge into `main`, and push `main` (so CI's `test_release_pkgbuild_has_real_checksum_matching_sha256sums` passes on both branches).
5. **Publish the GitHub Release:**
   ```bash
   gh release create vX.Y.Z -R Everlite/EverLive \
     --title "EverLive vX.Y.Z — <Short Summary>" \
     --notes-file <notes-file>
   ```
   Verify that `.github/workflows/discord-release.yml` succeeds and the release appears on GitHub Releases.
