#!/usr/bin/env bash
# ==============================================================================
# tools/release.sh - Automated EverLive release verification & packaging helper
# ==============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

DRY_RUN=0
UNSIGNED=0
CREATE_DRAFT=0
OUT_DIR=""

usage() {
    cat <<'EOF'
Usage: tools/release.sh [OPTIONS]

Runs clean-tree verification, build & tests, single-source version checks,
tarball/checksum generation, signed tag creation, optional GitHub release
draft creation, and prints an audit/QA summary.

Options:
  --dry-run       Print tag/release steps without creating tags or drafts
  --unsigned      Use annotated tag (-a) instead of GPG-signed tag (-s)
  --draft         Create a GitHub Release draft via gh (requires --tag/push)
  --out-dir DIR   Write tarball and SHA256SUMS to DIR (default: dist/)
  -h, --help      Show this help message
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run) DRY_RUN=1 ;;
        --unsigned) UNSIGNED=1 ;;
        --draft) CREATE_DRAFT=1 ;;
        --out-dir)
            shift
            [ $# -gt 0 ] || { echo "error: --out-dir requires an argument" >&2; exit 2; }
            OUT_DIR="$1"
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option '$1'" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

cd "${ROOT_DIR}"

VERSION_FILE="${ROOT_DIR}/VERSION"
if [ ! -f "${VERSION_FILE}" ]; then
    echo "error: missing ${VERSION_FILE}" >&2
    exit 1
fi
VERSION="$(tr -d '[:space:]' < "${VERSION_FILE}")"
OUT_DIR="${OUT_DIR:-${ROOT_DIR}/dist}"

echo "[1/6] Checking clean git working tree..."
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    echo "error: working tree has uncommitted changes; commit or stash first." >&2
    exit 1
fi

echo "[2/6] Running hygiene, build, tests, and release-check (v${VERSION})..."
python3 tools/check_tree_hygiene.py
make -j"$(nproc)"
make hwsuhd
make -C tests clean test
python3 -m unittest discover -s tools/everlive/tests
make release-check
make abi-check

echo "[3/6] Building source tarball and SHA256SUMS in ${OUT_DIR}..."
mkdir -p "${OUT_DIR}"
TARBALL="${OUT_DIR}/everlive-${VERSION}.tar.gz"
SUMS_FILE="${OUT_DIR}/SHA256SUMS"
git archive --format=tar.gz --prefix="everlive-${VERSION}/" HEAD -o "${TARBALL}"
(
    cd "${OUT_DIR}"
    sha256sum "everlive-${VERSION}.tar.gz" > "${SUMS_FILE}"
)
cat "${SUMS_FILE}"

echo "[4/6] Audit & QA register status summary:"
for doc in \
    docs/THREAT_MODEL.md \
    docs/audit/2026-11.md \
    docs/QA-MATRIX.md \
    docs/RELEASE.md \
    docs/SECURITY_CHECKLIST.md \
    docs/DEPRECATION.md \
    docs/adr/README.md \
    .github/CODEOWNERS; do
    if [ -f "${doc}" ]; then
        printf '  [OK] %s\n' "${doc}"
    else
        printf '  [MISSING] %s\n' "${doc}"
    fi
done
if [ -f docs/audit/2026-11.md ]; then
    audit_open_count="$(grep -cE '\| (Open|In Progress) \|$' docs/audit/2026-11.md || true)"
    printf '  Audit 2026-11 Open/In Progress entries: %s\n' "${audit_open_count}"
fi
if [ -f docs/QA-MATRIX.md ]; then
    pass_count="$(grep -c '| Pass |' docs/QA-MATRIX.md || true)"
    fail_count="$(grep -c '| Fail |' docs/QA-MATRIX.md || true)"
    untested_count="$(grep -c '| Untested |' docs/QA-MATRIX.md || true)"
    printf '  QA-MATRIX entries: %s Pass, %s Fail, %s Untested\n' \
        "${pass_count}" "${fail_count}" "${untested_count}"
fi

TAG="v${VERSION}"
echo "[5/6] Tagging ${TAG}..."
if git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null; then
    echo "  Tag ${TAG} already exists locally."
elif [ "${DRY_RUN}" -eq 1 ]; then
    if [ "${UNSIGNED}" -eq 1 ]; then
        echo "  [dry-run] git tag -a ${TAG} -m \"EverLive ${TAG}\""
    else
        echo "  [dry-run] git tag -s ${TAG} -m \"EverLive ${TAG}\""
    fi
else
    if [ "${UNSIGNED}" -eq 1 ]; then
        git tag -a "${TAG}" -m "EverLive ${TAG}"
    else
        git tag -s "${TAG}" -m "EverLive ${TAG}"
    fi
fi

echo "[6/6] GitHub release draft..."
if [ "${DRY_RUN}" -eq 1 ] || [ "${CREATE_DRAFT}" -eq 0 ]; then
    echo "  [info] Run with --draft (after pushing ${TAG}) or execute:"
    echo "         gh release create ${TAG} --draft --title \"EverLive ${TAG}\" --notes-file <notes.md> \"${TARBALL}\" \"${SUMS_FILE}\""
else
    gh release create "${TAG}" --draft \
        --title "EverLive ${TAG}" \
        --generate-notes \
        "${TARBALL}" "${SUMS_FILE}"
fi

echo "[+] Release preparation for ${TAG} complete."
