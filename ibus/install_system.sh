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

# Install an ASCII-path wrapper so ibus-daemon never hits locale/UTF-8 path parsing issues.
cat > "${WRAPPER}" << EOF
#!/usr/bin/env bash
exec python3 "${REPO_DIR}/ibus/linuxime_ibus.py" "\$@"
EOF
chmod 755 "${WRAPPER}"

cp "${REPO_DIR}/ibus/kotoha.xml" "${TARGET_XML}"
chmod 644 "${TARGET_XML}"
rm -f /usr/share/ibus/component/linuxime.xml

ibus write-cache --system 2>/dev/null || true

echo "Installed:"
echo "  - ${WRAPPER}"
echo "  - ${TARGET_XML}"
echo ""
echo "次に通常ユーザーで以下を実行すると、上部バーが 'Kotoha (ことは)' (言) に切り替わります:"
echo "  ./kotoha topbar on"
