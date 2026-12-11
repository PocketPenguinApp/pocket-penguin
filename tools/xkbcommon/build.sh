#!/usr/bin/env bash
# Builds libxkbcommon for the app (assets/libs/arm64-v8a/libxkbcommon.so) from a pinned
# release, cross-compiled with the NDK and meson. The compositor reads the guest's keymaps
# through it; the app sets XKB_CONFIG_ROOT and XLOCALEDIR, so the paths built in are unused.
#
#   ANDROID_NDK_HOME=… tools/xkbcommon/build.sh [WORK_DIR]
#
# Needs meson, ninja and bison.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
WORK="${1:-$ROOT/target/xkbcommon}"
OUT="${OUT:-$ROOT/assets/libs/arm64-v8a}"
API=26
NDK="${ANDROID_NDK_HOME:?ANDROID_NDK_HOME must point to the Android NDK}"
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64"

VERSION=1.9.2
SHA256=8d68a8b45796f34f7cace357b9f89b8c92b158557274fef5889b03648b55fe59
URL=https://github.com/xkbcommon/libxkbcommon/archive/refs/tags/xkbcommon-$VERSION.tar.gz

mkdir -p "$WORK/downloads" "$OUT"
archive="$WORK/downloads/xkbcommon-$VERSION.tar.gz"
[ -f "$archive" ] || curl -sSfL -o "$archive" "$URL"
echo "$SHA256  $archive" | sha256sum -c --quiet
rm -rf "$WORK/src" "$WORK/build"
mkdir -p "$WORK/src"
tar -xzf "$archive" -C "$WORK/src" --strip-components=1

export SOURCE_DATE_EPOCH=0
cat > "$WORK/cross.ini" <<INI
[binaries]
c = '$TOOLCHAIN/bin/aarch64-linux-android$API-clang'
ar = '$TOOLCHAIN/bin/llvm-ar'
strip = '$TOOLCHAIN/bin/llvm-strip'

[built-in options]
c_args = ['-ffile-prefix-map=$WORK=.']
c_link_args = ['-Wl,-z,max-page-size=16384', '-Wl,--build-id=none']

[host_machine]
system = 'android'
cpu_family = 'aarch64'
cpu = 'aarch64'
endian = 'little'

[properties]
needs_exe_wrapper = true
INI

meson setup "$WORK/build" "$WORK/src" --cross-file "$WORK/cross.ini" \
    --buildtype release -Ddefault_library=shared \
    -Denable-tools=false -Denable-x11=false -Denable-wayland=false -Denable-docs=false \
    -Denable-xkbregistry=false -Denable-bash-completion=false \
    -Dxkb-config-root=/usr/share/X11/xkb -Dx-locale-root=/usr/share/X11/locale
meson compile -C "$WORK/build" xkbcommon
# meson names it libxkbcommon.so.0.x on other systems; on Android it is unversioned.
lib=$(find "$WORK/build" -maxdepth 1 -name 'libxkbcommon.so*' -type f | head -1)
install -m755 "$lib" "$OUT/libxkbcommon.so"
"$TOOLCHAIN/bin/llvm-strip" --strip-unneeded "$OUT/libxkbcommon.so"
"$TOOLCHAIN/bin/llvm-readelf" -d "$OUT/libxkbcommon.so" | grep -E 'NEEDED|SONAME'
