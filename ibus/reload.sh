#!/usr/bin/env bash
set -euo pipefail

SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"
python3 - "${SOCK}" << 'PY'
import json, socket, sys
sock_path = sys.argv[1]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(3)
s.connect(sock_path)
s.sendall(b'{"op":"reload"}\n')
print(s.recv(4096).decode("utf-8").strip())
PY
