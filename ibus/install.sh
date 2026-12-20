#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
chmod +x "${REPO_DIR}/ibus/linuxime_ibus.py" "${REPO_DIR}/ibus/run.sh" "${REPO_DIR}/ibus/stop.sh"
echo "Note: IBus only scans /usr/share/ibus/component by default."
echo "Use the zero-sudo live runner instead (no 'ibus restart' needed):"
echo "  ${REPO_DIR}/ibus/run.sh"
echo "To stop and switch back to mozc-on:"
echo "  ${REPO_DIR}/ibus/stop.sh"
