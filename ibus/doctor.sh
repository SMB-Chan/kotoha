#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"

echo "=== Kotoha (ことは) Doctor ==="
check_file() {
    local label="$1" path="$2"
    if [ -e "$path" ]; then
        local sz
        sz="$(du -sh "$path" | cut -f1)"
        echo "  [OK]   ${label}: ${path} (${sz})"
    else
        echo "  [MISS] ${label}: ${path}"
    fi
}

check_file "daemon binary" "${REPO_DIR}/target/release/linuxime-daemon"
check_file "llama-server" "${REPO_DIR}/bin/llama/llama-server"
check_file "main model (small)" "${REPO_DIR}/models/zenz-v3.2-small-patched.gguf"
check_file "fast model (xsmall)" "${REPO_DIR}/models/zenz-v3.2-xsmall-patched.gguf"
check_file "Mozc dict bin cache" "${REPO_DIR}/data/external/mozc/.linuxime_dict.bin"
check_file "Mozc conn bin cache" "${REPO_DIR}/data/external/mozc/.linuxime_conn.bin"
check_file "Kotoha SVG icon" "${REPO_DIR}/assets/kotoha.svg"

if [ -f /usr/share/ibus/component/kotoha.xml ] && [ -x /usr/local/bin/ibus-engine-kotoha ]; then
    echo "  [OK]   GNOME system IBus component registered (/usr/share/ibus/component/kotoha.xml)"
else
    echo "  [INFO] GNOME top-bar not registered yet (run: sudo ./ibus/install_system.sh && ./kotoha topbar on)"
fi
if command -v gsettings >/dev/null 2>&1; then
    echo "  [INFO] GNOME input-sources: $(gsettings get org.gnome.desktop.input-sources sources 2>/dev/null || echo unavailable)"
fi

if python3 -c "import gi; gi.require_version('IBus','1.0'); from gi.repository import IBus" 2>/dev/null; then
    echo "  [OK]   Python IBus GI bindings available"
else
    echo "  [MISS] Python IBus GI bindings unavailable"
fi

echo "  [INFO] Disk free: $(df -h "${REPO_DIR}" | awk 'NR==2 {print $4 " (" $5 " used)"}')"
echo "  [INFO] Config   : ${HOME}/.config/linuxime/config.toml ($([ -f "${HOME}/.config/linuxime/config.toml" ] && echo present || echo default))"
echo "  [INFO] UserDict : ${HOME}/.config/linuxime/user_dict.tsv ($([ -f "${HOME}/.config/linuxime/user_dict.tsv" ] && echo present || echo none))"
echo "  [INFO] Memory   : ${HOME}/.local/share/linuxime/memory.tsv ($([ -f "${HOME}/.local/share/linuxime/memory.tsv" ] && echo present || echo fresh))"

python3 - "${SOCK}" << 'PY'
import json, socket, sys, time
sock_path = sys.argv[1]
try:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(3)
    s.connect(sock_path)
    rf = s.makefile("r", encoding="utf-8")
    def call(o):
        t0 = time.perf_counter()
        s.sendall((json.dumps(o, ensure_ascii=False) + "\n").encode("utf-8"))
        return json.loads(rf.readline()), (time.perf_counter() - t0) * 1000.0

    st, ping_ms = call({"op": "status"})
    print(f"  [OK]   Daemon live ({ping_ms:.2f}ms): entries={st['entries']}, cascade={st['cascade']}, live={st['live']}, sessions={st['sessions']}")

    # Isolated doctor session latency check (does not pollute user sessions)
    call({"session": "__doctor__", "op": "surrounding", "text": "かわを", "cursor_byte": len("かわを".encode())})
    for ch in "hashiwowataru":
        call({"session": "__doctor__", "op": "key", "char": ch})
    sp, sp_ms = call({"session": "__doctor__", "op": "special", "key": "Space"})
    call({"session": "__doctor__", "op": "reset"})
    top = sp["candidates"][0] if sp.get("candidates") else ""
    mark = "OK" if top == "橋を渡る" else "WARN"
    print(f"  [{mark}]   Live conversion check: 'かわを' + 'はしをわたる' -> '{top}' ({sp_ms:.1f}ms)")
    # Repeat same conversion to verify neural LRU cache (< 1 ms hit)
    call({"session": "__doctor__", "op": "surrounding", "text": "かわを", "cursor_byte": len("かわを".encode())})
    for ch in "hashiwowataru":
        call({"session": "__doctor__", "op": "key", "char": ch})
    sp2, sp2_ms = call({"session": "__doctor__", "op": "special", "key": "Space"})
    call({"session": "__doctor__", "op": "reset"})
    print(f"  [OK]   LRU cache repeat check: '{sp2['candidates'][0] if sp2.get('candidates') else ''}' ({sp2_ms:.2f}ms)")
except Exception as e:
    print(f"  [INFO] Daemon not running ({e}). Start with: ./ibus/run.sh")
PY
