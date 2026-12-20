#!/usr/bin/env bash
# Register Kotoha (ことは) system-wide in IBus so GNOME Shell's top bar and
# Settings -> Keyboard -> Input Sources (Super+Space) show "Kotoha (ことは)" natively!
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "GNOME 上部バーに 'Kotoha (ことは)' を正式登録するには /usr/share/ibus/component への書き込みが必要です。"
    echo "次を実行してください:"
    echo "  sudo $0"
    exit 1
fi

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
WRAPPER="/usr/local/bin/ibus-engine-kotoha"
TARGET_XML="/usr/share/ibus/component/kotoha.xml"
ICON_DIR="/usr/share/icons/hicolor/scalable/apps"
TARGET_ICON="${ICON_DIR}/kotoha.svg"
DESKTOP_FILE="/usr/share/applications/kotoha-settings.desktop"

# Install an ASCII-path wrapper so ibus-daemon never hits locale/UTF-8 path parsing issues.
cat > "${WRAPPER}" << EOF
#!/usr/bin/env bash
exec python3 "${REPO_DIR}/ibus/linuxime_ibus.py" "\$@"
EOF
chmod 755 "${WRAPPER}"

mkdir -p "${ICON_DIR}"
cp "${REPO_DIR}/assets/kotoha.svg" "${TARGET_ICON}"
chmod 644 "${TARGET_ICON}"

cat > "${DESKTOP_FILE}" << EOF
[Desktop Entry]
Type=Application
Name=Kotoha (ことは) 設定
GenericName=Japanese IME Settings
Comment=Kotoha ニューラル日本語IMEの設定・ユーザー辞書・学習履歴・診断
Exec=${WRAPPER} --settings
Icon=kotoha
Terminal=false
Categories=Settings;System;Utility;
Keywords=IME;Japanese;Kotoha;Mozc;Zenz;日本語;
EOF
chmod 644 "${DESKTOP_FILE}"

cp "${REPO_DIR}/ibus/kotoha.xml" "${TARGET_XML}"
chmod 644 "${TARGET_XML}"
rm -f /usr/share/ibus/component/linuxime.xml

ibus write-cache --system 2>/dev/null || true
gtk-update-icon-cache -q /usr/share/icons/hicolor 2>/dev/null || true

echo "Installed:"
echo "  - ${WRAPPER}"
echo "  - ${TARGET_XML}"
echo "  - ${TARGET_ICON}"
echo "  - ${DESKTOP_FILE}"
echo ""
echo "次に通常ユーザーで以下を実行すると、上部バーが 'Kotoha (ことは)' (言) に切り替わります:"
echo "  ./kotoha topbar on"
