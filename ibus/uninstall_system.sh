#!/usr/bin/env bash
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "Run with: sudo $0"
    exit 1
fi

rm -f /usr/share/ibus/component/linuxime.xml
echo "Removed /usr/share/ibus/component/linuxime.xml."
