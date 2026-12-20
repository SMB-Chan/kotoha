#!/usr/bin/env bash
# Switch GNOME Shell's top-bar input-sources between Kotoha (ことは) and Mozc safely (no sudo).
set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
ACTION="${1:-on}"

case "$ACTION" in
    on)
        if [ ! -f /usr/share/ibus/component/kotoha.xml ]; then
            echo "先に一度だけシステム登録を実行してください:"
            echo "  sudo ${REPO_DIR}/ibus/install_system.sh"
            exit 1
        fi
        # Ensure daemon is running cleanly before GNOME activates Kotoha.
        SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"
        if ! python3 -c "import socket,sys; s=socket.socket(socket.AF_UNIX); s.settimeout(1); s.connect('${SOCK}'); s.sendall(b'{\"op\":\"ping\"}\n'); sys.exit(0 if b'pong' in s.recv(256) else 1)" 2>/dev/null; then
            nohup "${REPO_DIR}/target/release/linuxime-daemon" --socket "${SOCK}" > "${XDG_RUNTIME_DIR:-/tmp}/linuxime-daemon.log" 2>&1 < /dev/null &
            sleep 1
        fi
        pkill -f "linuxime_ibus.py" 2>/dev/null || true
        ibus write-cache 2>/dev/null || true
        ibus restart 2>/dev/null || true
        sleep 1.5
        # Put ('ibus', 'kotoha') first while keeping mozc-jp and xkb:jp right behind as safe fallback!
        gsettings set org.gnome.desktop.input-sources sources "[('ibus', 'kotoha'), ('ibus', 'mozc-jp'), ('xkb', 'jp')]"
        gsettings set org.gnome.desktop.input-sources mru-sources "[('ibus', 'kotoha'), ('ibus', 'mozc-jp'), ('xkb', 'jp')]"
        echo "GNOME 上部バーの入力ソースを Kotoha (ことは) へ切り替えました:"
        gsettings get org.gnome.desktop.input-sources sources
        echo "※ 反映されない場合は一度ログアウト→再ログインしてください。"
        ;;
    off)
        gsettings set org.gnome.desktop.input-sources sources "[('ibus', 'mozc-jp'), ('xkb', 'jp')]"
        gsettings set org.gnome.desktop.input-sources mru-sources "[('ibus', 'mozc-jp'), ('xkb', 'jp')]"
        echo "GNOME 上部バーを Mozc へ戻しました:"
        gsettings get org.gnome.desktop.input-sources sources
        ;;
    *)
        echo "Usage: $0 <on|off>" >&2
        exit 1
        ;;
esac
