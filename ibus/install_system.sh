#!/usr/bin/env bash
# Optional system-wide IBus registration (requires sudo) so "linuxime (Neural)"
# appears natively in GNOME Settings -> Keyboard -> Input Sources (Super+Space).
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "This optional script writes /usr/share/ibus/component/linuxime.xml."
    echo "Run with: sudo $0"
    echo "(For zero-sudo live usage, run './linuxime start' instead.)"
    exit 1
fi

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="/usr/share/ibus/component/linuxime.xml"
sed "s|__EXEC_PATH__|${REPO_DIR}/ibus/linuxime_ibus.py|g" \
    "${REPO_DIR}/ibus/linuxime.xml" > "${TARGET}"
chmod 644 "${TARGET}"
echo "Installed ${TARGET}."
echo "Next (as normal user): ibus write-cache --system || ibus write-cache; log out & back in, then add 'linuxime (Neural)' in GNOME Settings."
