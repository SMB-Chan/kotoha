#!/usr/bin/env bash
set -euo pipefail

TARGET_XML="${HOME}/.local/share/ibus/component/linuxime.xml"
rm -f "${TARGET_XML}"
echo "Removed ${TARGET_XML}. Run 'ibus write-cache && ibus restart' to reload."
