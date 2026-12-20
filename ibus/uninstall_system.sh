#!/usr/bin/env bash
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "Run with: sudo $0"
    exit 1
fi

rm -f /usr/share/ibus/component/kotoha.xml \
      /usr/share/ibus/component/linuxime.xml \
      /usr/local/bin/ibus-engine-kotoha \
      /usr/share/icons/hicolor/scalable/apps/kotoha.svg \
      /usr/share/applications/kotoha-settings.desktop
ibus write-cache --system 2>/dev/null || true
gtk-update-icon-cache -q /usr/share/icons/hicolor 2>/dev/null || true
echo "Removed system-wide Kotoha IBus component, icon, and desktop entry."
