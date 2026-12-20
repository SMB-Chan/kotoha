#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"
DAEMON_LOG="${XDG_RUNTIME_DIR:-/tmp}/linuxime-daemon.log"
IBUS_LOG="${XDG_RUNTIME_DIR:-/tmp}/linuxime-ibus.log"

cd "${REPO_DIR}"

if [ "${1:-}" = "--restart" ]; then
    "${REPO_DIR}/ibus/stop.sh" >/dev/null 2>&1 || true
    sleep 0.3
fi

if [ ! -x "${REPO_DIR}/target/release/linuxime-daemon" ]; then
    echo "Building linuxime-daemon..."
    cargo build --release -p linuxime-daemon
fi

# Start daemon only if not already answering ping.
if ! python3 -c "import socket,sys; s=socket.socket(socket.AF_UNIX); s.settimeout(1); s.connect('${SOCK}'); s.sendall(b'{\"op\":\"ping\"}\n'); sys.exit(0 if b'pong' in s.recv(256) else 1)" 2>/dev/null; then
    echo "Starting linuxime-daemon..."
    rm -f "${SOCK}"
    nohup "${REPO_DIR}/target/release/linuxime-daemon" --socket "${SOCK}" > "${DAEMON_LOG}" 2>&1 < /dev/null &
    for i in $(seq 1 60); do
        if python3 -c "import socket,sys; s=socket.socket(socket.AF_UNIX); s.settimeout(1); s.connect('${SOCK}'); s.sendall(b'{\"op\":\"ping\"}\n'); sys.exit(0 if b'pong' in s.recv(256) else 1)" 2>/dev/null; then
            echo "linuxime-daemon is ready."
            break
        fi
        sleep 0.25
    done
fi

# Restart live IBus component bridge (no sudo and no ibus restart needed).
pkill -f "linuxime_ibus.py" 2>/dev/null || true
sleep 0.2
echo "Registering live IBus engine 'linuxime'..."
LINUXIME_SOCKET="${SOCK}" nohup python3 "${REPO_DIR}/ibus/linuxime_ibus.py" > "${IBUS_LOG}" 2>&1 < /dev/null &

for i in $(seq 1 20); do
    if python3 -c "import gi,sys; gi.require_version('IBus','1.0'); from gi.repository import IBus; IBus.init(); b=IBus.Bus(); sys.exit(0 if b.is_connected() and b.set_global_engine('linuxime') else 1)" 2>/dev/null; then
        CUR=$(python3 -c "import gi; gi.require_version('IBus','1.0'); from gi.repository import IBus; IBus.init(); b=IBus.Bus(); e=b.get_global_engine(); print(e.get_name() if e else 'unknown')" 2>/dev/null || echo "linuxime")
        echo "Switched active IBus engine to: ${CUR}"
        exit 0
    fi
    sleep 0.25
done

echo "Warning: failed to switch active IBus engine to 'linuxime'. Check logs:"
echo "  ${DAEMON_LOG}"
echo "  ${IBUS_LOG}"
exit 1
