#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 2 ]; then
    echo "Usage: $0 <hiragana_reading> <surface>"
    echo "Example: $0 ぜんだい Zenzai"
    exit 1
fi

READING="$1"
SURFACE="$2"
SOCK="${XDG_RUNTIME_DIR:-/tmp}/linuxime.sock"

python3 - "${SOCK}" "${READING}" "${SURFACE}" << 'PY'
import json, socket, sys
sock_path, reading, surface = sys.argv[1], sys.argv[2], sys.argv[3]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(3)
s.connect(sock_path)
s.sendall((json.dumps({"op": "add_word", "reading": reading, "surface": surface}, ensure_ascii=False) + "\n").encode("utf-8"))
print(s.recv(4096).decode("utf-8").strip())
PY
