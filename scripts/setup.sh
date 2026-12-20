#!/usr/bin/env bash
# Idempotent one-command setup script for linuxime on a fresh x86_64 Linux machine.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "${REPO_DIR}"

mkdir -p data/external/mozc models bin/llama

echo "[1/5] Checking llama.cpp b13555 (ubuntu-x64)..."
if [ ! -x bin/llama/llama-server ]; then
    curl -sL --fail "https://github.com/ggml-org/llama.cpp/releases/download/b13555/llama-b13555-bin-ubuntu-x64.tar.gz" -o /tmp/llama-setup.tar.gz
    tar -xzf /tmp/llama-setup.tar.gz -C bin/llama --strip-components=1
    rm -f /tmp/llama-setup.tar.gz
fi

echo "[2/5] Checking zenz-v3.2-small & xsmall GGUF models..."
if [ ! -f models/zenz-v3.2-small-patched.gguf ]; then
    curl -sL --fail "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf" -o /tmp/zenz-small.gguf
    python3 scripts/patch_zenz_gguf.py /tmp/zenz-small.gguf models/zenz-v3.2-small-patched.gguf default
    rm -f /tmp/zenz-small.gguf
fi
if [ ! -f models/zenz-v3.2-xsmall-patched.gguf ]; then
    curl -sL --fail "https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf/resolve/main/ggml-model-Q5_K_M.gguf" -o /tmp/zenz-xsmall.gguf
    python3 scripts/patch_zenz_gguf.py /tmp/zenz-xsmall.gguf models/zenz-v3.2-xsmall-patched.gguf default
    rm -f /tmp/zenz-xsmall.gguf
fi

echo "[3/5] Checking Mozc OSS dictionary & connection matrix..."
for i in 00 01 02 03 04 05 06 07 08 09; do
    if [ ! -f "data/external/mozc/dictionary${i}.txt" ]; then
        curl -sL --fail "https://raw.githubusercontent.com/google/mozc/master/src/data/dictionary_oss/dictionary${i}.txt" -o "data/external/mozc/dictionary${i}.txt"
    fi
done
if [ ! -f data/external/mozc/id.def ]; then
    curl -sL --fail "https://raw.githubusercontent.com/google/mozc/master/src/data/dictionary_oss/id.def" -o data/external/mozc/id.def
fi
if [ ! -f data/external/mozc/connection_single_column.txt ]; then
    curl -sL --fail "https://raw.githubusercontent.com/google/mozc/master/src/data/dictionary_oss/connection_single_column.txt" -o data/external/mozc/connection_single_column.txt
fi

echo "[4/5] Checking AJIMEE-Bench v1..."
if [ ! -f data/external/ajimee_v1.json ]; then
    curl -sL --fail "https://raw.githubusercontent.com/azooKey/AJIMEE-Bench/main/JWTD_v2/v1/evaluation_items.json" -o data/external/ajimee_v1.json
fi

echo "[5/5] Building release binaries..."
cargo build --release --workspace
chmod +x ibus/*.sh ibus/linuxime_ibus.py gui/linuxime_settings.py scripts/*.py scripts/*.sh

echo "Setup complete! Start with: ./ibus/run.sh"
echo "Open Settings GUI with:     python3 gui/linuxime_settings.py"
