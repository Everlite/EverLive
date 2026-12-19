# ADR-0002: Declarative Card Manifest Schema & Codegen

- **Status:** Accepted
- **Date:** 2026-12-09

## Context

Prior to v2.1.0, supported capture card metadata—PCI/USB IDs, control socket names, engine binary names, V4L2/preload nodes, UI controls, and capability flags—was duplicated across C headers, Python modules, shell helpers, and Markdown documentation. Adding or updating a card risked drift between the C core, Console Hub, installer helpers, and docs.

## Decision

Define each supported capture card in a single declarative JSON manifest under `data/cards/<slug>.json` (`gc573.json`, `gc570d.json`, `hwsuhd.json`, `gc553g2.json`) and generate downstream artifacts with `tools/cards/gen.py`:

- **Generated Artifacts:**
  - `tools/libeverlive-core/everlive_card_registry.h` (C card registry & capability flags)
  - `tools/everlive/card_profile_data.py` (Python Console Hub manifest data)
  - `packaging/libexec/everlive-card-env` (shell metadata helper)
  - `docs/CARDS.md` (supported hardware table)
- **Required Manifest Keys:** `slug`, `name`, `display_name`, `short_label`, `bus` (`"pci"` or `"usb"`), `socket`, `engine_dir`, `engine_bin`, `input_count`, `v4l2_nodes`, `preload_nodes`, `preload_library`, `ui.controls`, `capabilities`, and `pci_matches` or `usb_matches`.
- **Invariants:**
  - `slug` and `socket` must be unique across all manifests.
  - PCI entries include `vendor`, `device`, `subsystem`, `fallback_match`, and `name` so cards sharing a PCI vendor/device ID (such as GC573 `1461:0054` subsys `0x5730` vs. GC570D `1461:0054` subsys `0x5700`) are disambiguated by subsystem ID.
  - `tools/cards/gen.py --check` is enforced by `tools/everlive/tests/test_cards_manifest.py` so hand-editing generated files without updating manifests fails tests.

## Consequences

- Adding a new card or capability starts by editing `data/cards/<slug>.json` (and `CAP_TO_C_FLAG` / `CARD_ORDER` in `tools/cards/gen.py` when introducing new capabilities or cards) and running `python3 tools/cards/gen.py`.
- Additive optional keys in the schema are backwards-compatible; renaming or removing required keys requires updating `tools/cards/gen.py` and `test_cards_manifest.py` in the same PR.
