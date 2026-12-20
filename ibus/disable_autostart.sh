#!/usr/bin/env bash
set -euo pipefail

rm -f "${HOME}/.config/autostart/linuxime-ibus.desktop" \
      "${HOME}/.local/share/applications/linuxime-settings.desktop" \
      "${HOME}/.config/systemd/user/linuxime-daemon.service"
systemctl --user disable --now linuxime-daemon.service 2>/dev/null || true
echo "Removed autostart, app launcher, and systemd user unit."
