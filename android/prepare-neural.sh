#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p android/build/llama
cd android/build/llama
if [[ ! -f arm.tar.gz ]]; then
    curl -fLSs https://github.com/ggml-org/llama.cpp/releases/download/b13555/llama-b13555-bin-android-arm64.tar.gz -o arm.tar.gz
fi
if [[ ! -f src.tar.gz ]]; then
    curl -fLSs https://codeload.github.com/ggml-org/llama.cpp/tar.gz/refs/tags/b13555 -o src.tar.gz
fi
sha256sum -c <<'SUM'
77d8bd4221ffd2b88de74f2643760852030050194d7f7aa668922285244eb8bd  arm.tar.gz
7219978ba07f7520162324f89bda6c1a6c16fac6ffcfedaf544cee026a356616  src.tar.gz
d4e28fe59dc2019f167efbcb0e0aafdc6781610f8a3e503f86a6c681f0b4421f  ../../../models/zenz-v3.2-xsmall-patched.gguf
ff93b3f88ae0dc2a988f70af1d73386ee53d3e9e9ded56d1f0bbc5b90a19f9e7  ../../../models/zenz-v3.2-small-patched.gguf
SUM
tar xzf arm.tar.gz --strip-components=1 llama-b13555/{libllama.so,libggml.so,libggml-base.so,libggml-cpu-android_armv8.0_1.so,LICENSE}
tar xzf src.tar.gz --strip-components=1 llama.cpp-b13555/include llama.cpp-b13555/ggml/include
