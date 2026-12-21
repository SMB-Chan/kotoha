#!/usr/bin/env bash
# Print shell exports for the Android toolchain (JDK, Build Tools, platform, NDK).
# The toolchain is kept as a compressed archive on disk and unpacked into a
# fast scratch directory (tmpfs by default) whenever that copy is missing.
#   eval "$(android/sdk.sh)"
set -euo pipefail
archive=${KOTOHA_SDK_ARCHIVE:-${XDG_DATA_HOME:-$HOME/.local/share}/kotoha/android-sdk.tar.zst}
dir=${KOTOHA_SDK_DIR:-/tmp/kt-sdk}
if [[ ! -x "$dir/android-ndk-r28c/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ]]; then
    [[ -f "$archive" ]] || { echo "Android SDK archive not found: $archive" >&2; exit 1; }
    if [[ -f "$archive.sha256" ]]; then
        (cd "$(dirname "$archive")" && sha256sum --quiet -c "$(basename "$archive").sha256") >&2
    fi
    echo "Unpacking Android SDK into $dir ..." >&2
    mkdir -p "$dir"
    zstd -dc "$archive" | tar -xf - -C "$dir"
    # The JDK's configuration links were made for /tmp/kt-sdk.
    find "$dir/usr" -type l -lname '/tmp/kt-sdk/*' | while read -r link; do
        ln -sfn "$dir/$(readlink "$link" | sed 's#^/tmp/kt-sdk/##')" "$link"
    done
fi
cat <<EOF
export JAVA_HOME="$dir/usr/lib/jvm/java-21-openjdk-amd64"
export PATH="$dir/usr/lib/jvm/java-21-openjdk-amd64/bin:\$PATH"
export ANDROID_NDK_HOME="$dir/android-ndk-r28c"
export BUILD_TOOLS="$dir/android-15"
export ANDROID_JAR="$dir/android-35/android.jar"
EOF
