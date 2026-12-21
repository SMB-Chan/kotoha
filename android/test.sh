#!/usr/bin/env bash
# Linux host test: exercise the JNI boundary against the actual packaged dictionary.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -z "${ANDROID_NDK_HOME:-}" || -z "${JAVA_HOME:-}" ]] && [[ -z "${ANDROID_HOME:-}" ]]; then
    eval "$(android/sdk.sh)"
fi
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
unzip -q android/build/Kotoha-debug.apk 'assets/*.bin' 'assets/*.gguf' -d "$stage"
cargo build --locked --release -p kotoha-android
gcc -shared -fPIC -O2 -I"$JAVA_HOME/include" -I"$JAVA_HOME/include/linux" \
    android/bridge.c target/release/libkotoha_android.a -lm -ldl -lpthread -o "$stage/libkotoha.so"
llama=android/build/llama
gcc -shared -fPIC -O2 -I"$JAVA_HOME/include" -I"$JAVA_HOME/include/linux" \
    -I"$llama/include" -I"$llama/ggml/include" android/neural.c -Lbin/llama \
    -lllama -lggml -lggml-base -lm -o "$stage/libkotoha_neural.so"
export LD_LIBRARY_PATH="$PWD/bin/llama"
javac -encoding UTF-8 -d "$stage" android/src/io/github/kotoha/ime/{Kana,Native,Neural}.java android/test/*.java
backend="bin/llama/libggml-cpu-x64.so"
if grep -qw avx2 /proc/cpuinfo && grep -qw fma /proc/cpuinfo && grep -qw bmi2 /proc/cpuinfo && grep -qw f16c /proc/cpuinfo; then
    backend="bin/llama/libggml-cpu-haswell.so"
fi
for phase in learn reload cleared; do
    java -Dbackend="$backend" -ea -Djava.library.path="$stage" -cp "$stage" io.github.kotoha.ime.Smoke "$stage/assets" "$phase"
done
if [[ -n "${1:-}" ]]; then
    python3 android/test/cases.py "$1" | java -Dbackend="$backend" -Dmisses="${MISSES:-false}" -Djava.library.path="$stage" -cp "$stage" io.github.kotoha.ime.Compare "$stage/assets"
fi
