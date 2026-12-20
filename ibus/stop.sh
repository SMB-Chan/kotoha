#!/usr/bin/env bash
set -euo pipefail

SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"
echo "Switching back to mozc-on..."
python3 -c "import gi; gi.require_version('IBus','1.0'); from gi.repository import IBus; IBus.init(); b=IBus.Bus(); b.set_global_engine('mozc-on') or b.set_global_engine('mozc-jp')" 2>/dev/null || true
pkill -f "linuxime_ibus.py" 2>/dev/null || true
python3 -c "
import socket
try:
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(2)
    s.connect('${SOCK}')
    s.sendall(b'{\"op\":\"shutdown\"}\n')
    s.recv(256)
    s.close()
except Exception:
    pass
" 2>/dev/null || true
echo "Stopped linuxime. Active engine: $(ibus engine 2>/dev/null || echo unknown)"
