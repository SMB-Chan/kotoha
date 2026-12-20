#!/usr/bin/env bash
set -euo pipefail

SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"
python3 - "${SOCK}" << 'PY'
import json, socket, sys
sock_path = sys.argv[1]
try:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(2)
    s.connect(sock_path)
    s.sendall(b'{"op":"status"}\n')
    resp = json.loads(s.recv(4096).decode("utf-8"))
    print("linuxime-daemon: RUNNING")
    print(f"  socket         : {sock_path}")
    print(f"  dict entries   : {resp.get('entries')}")
    print(f"  learned words  : {resp.get('learned_readings')} (corrections={resp.get('corrections')})")
    print(f"  mode           : {'Direct (A)' if resp.get('direct') else 'Hiragana (あ)'}")
    print(f"  live conversion: {'ON' if resp.get('live') else 'OFF'} (cascade={resp.get('cascade')})")
except Exception as e:
    print(f"linuxime-daemon: STOPPED ({e})")

try:
    import gi
    gi.require_version("IBus", "1.0")
    from gi.repository import IBus
    IBus.init()
    b = IBus.Bus()
    eng = b.get_global_engine()
    print(f"  IBus engine    : {eng.get_name() if eng else 'None'}")
except Exception as e:
    print(f"  IBus engine    : unknown ({e})")
PY
