#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -z "${ANDROID_NDK_HOME:-}" || -z "${JAVA_HOME:-}" ]] && [[ -z "${ANDROID_HOME:-}" ]]; then
    eval "$(android/sdk.sh)"
fi
bt=${BUILD_TOOLS:-${ANDROID_HOME}/build-tools/35.0.0}
platform=${ANDROID_JAR:-${ANDROID_HOME}/platforms/android-35/android.jar}
clang="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/linux-x86_64/bin/clang"
out="$PWD/android/build"
mkdir -p "$out"
work=$(mktemp -d "$out/stage.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work"/{classes,assets,lib/arm64-v8a}
cargo build --locked --release --target aarch64-linux-android -p kotoha-android
"$clang" --target=aarch64-linux-android28 -shared -fPIC -O2 -Wl,-z,max-page-size=16384 \
  -Wl,--gc-sections,--no-undefined,--exclude-libs,ALL -s android/bridge.c \
  target/aarch64-linux-android/release/libkotoha_android.a -ldl -lm -llog \
  -o "$work/lib/arm64-v8a/libkotoha.so"
android/prepare-neural.sh
llama="$out/llama"
libs="$work/lib/arm64-v8a"
cp "$llama"/{libggml.so,libggml-base.so,libllama.so,libggml-cpu-android_armv8.0_1.so} "$libs/"
"$clang" --target=aarch64-linux-android28 -shared -fPIC -O2 -Wl,-z,max-page-size=16384 \
    -Wl,--no-undefined -I"$llama/include" -I"$llama/ggml/include" android/neural.c -lm \
    -L"$libs" -lllama -lggml -lggml-base -o "$libs/libkotoha_neural.so"
cp "$llama/LICENSE" "$work/assets/llama-LICENSE.txt"
cp models/zenz-v3.2-xsmall-patched.gguf "$work/assets/zenz.gguf"
cp models/zenz-v3.2-small-patched.gguf "$work/assets/small.gguf"
javac --release 11 -encoding UTF-8 -cp "$platform" -d "$work/classes" android/src/io/github/kotoha/ime/*.java
"$bt/d8" --min-api 28 --lib "$platform" --output "$work" "$work"/classes/io/github/kotoha/ime/*.class
cargo run --locked --release -p kotoha-android --example prepare_android -- "$work/assets"
cp android/notices/*.txt "$work/assets/"
"$bt/aapt" package -f -M android/AndroidManifest.xml -S android/res -I "$platform" -A "$work/assets" -F "$work/base.apk"
(cd "$work" && zip -q base.apk classes.dex lib/arm64-v8a/*.so)
"$bt/zipalign" -f 4 "$work/base.apk" "$work/aligned.apk"
key="$out/debug.jks"
if [[ ! -f "$key" ]]; then
  (umask 077; keytool -genkeypair -keystore "$key" -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 3650 -storepass android -keypass android -dname "CN=Android Debug,O=Kotoha,C=JP")
fi
apk="$out/Kotoha-debug.apk"
"$bt/apksigner" sign --ks "$key" --ks-pass pass:android --out "$apk" "$work/aligned.apk"
"$bt/apksigner" verify --verbose "$apk"
"$bt/aapt" dump badging "$apk" | grep -E '^(package|sdkVersion|targetSdkVersion|native-code|launchable-activity):'
echo "$apk"
