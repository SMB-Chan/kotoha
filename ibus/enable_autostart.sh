#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
AUTOSTART_DIR="${HOME}/.config/autostart"
APPS_DIR="${HOME}/.local/share/applications"
ICON_DIR="${HOME}/.local/share/icons/hicolor/scalable/apps"
SYSTEMD_DIR="${HOME}/.config/systemd/user"

mkdir -p "${AUTOSTART_DIR}" "${APPS_DIR}" "${ICON_DIR}" "${SYSTEMD_DIR}"
chmod +x "${REPO_DIR}/gui/linuxime_settings.py" "${REPO_DIR}/ibus/run.sh" "${REPO_DIR}/ibus/stop.sh"
cp "${REPO_DIR}/assets/kotoha.svg" "${ICON_DIR}/kotoha.svg"

# 1. Desktop app launcher (appears in GNOME Activities / App Grid as "Kotoha 設定")
cat > "${APPS_DIR}/linuxime-settings.desktop" << EOF
[Desktop Entry]
Type=Application
Name=Kotoha (ことは) 設定
Comment=Kotoha Neural Japanese IME (Mozc + Zenz v3.2) Settings & User Dictionary
Exec=python3 "${REPO_DIR}/gui/linuxime_settings.py"
Icon=kotoha
Terminal=false
Categories=Settings;System;Utility;
Keywords=Kotoha;ことは;IME;Japanese;日本語;辞書;linuxime;
EOF

# 2. Desktop autostart (starts daemon + live IBus bridge on GNOME login, no sudo needed)
cat > "${AUTOSTART_DIR}/linuxime-ibus.desktop" << EOF
[Desktop Entry]
Type=Application
Name=linuxime Neural Japanese IME
Comment=Start linuxime-daemon and live IBus bridge on login
Exec="${REPO_DIR}/ibus/run.sh"
Terminal=false
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Delay=2
EOF

# 3. Optional systemd --user unit synced to current repo path
cat > "${SYSTEMD_DIR}/linuxime-daemon.service" << EOF
[Unit]
Description=linuxime Neural Japanese IME Daemon (Mozc + Zenz v3.2 Cascade)
After=graphical-session.target

[Service]
Type=simple
WorkingDirectory=${REPO_DIR}
ExecStart=${REPO_DIR}/target/release/linuxime-daemon
Restart=on-failure
RestartSec=2

[Install]
WantedBy=default.target
EOF

echo "Installed (no sudo needed):"
echo "  - App Launcher : ${APPS_DIR}/linuxime-settings.desktop"
echo "  - Login Start  : ${AUTOSTART_DIR}/linuxime-ibus.desktop"
echo "  - Systemd Unit : ${SYSTEMD_DIR}/linuxime-daemon.service"
echo "Launch GUI now with: python3 ${REPO_DIR}/gui/linuxime_settings.py"
