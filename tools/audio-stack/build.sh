#!/usr/bin/env bash
# Builds the Android-side audio stack from source: glib, WirePlumber and PipeWire,
# cross-compiled with the NDK and meson. Output: the libraries and programs the APK ships in
# assets/libs/arm64-v8a, plus assets/wireplumber-share.tar.
#
#   ANDROID_NDK_HOME=… tools/audio-stack/build.sh [WORK_DIR]
#
# Needs meson, ninja, pkg-config, patchelf, python3, a native C compiler and glib's tools
# (glib-compile-resources, glib-mkenums, glib-genmarshal). Sources are downloaded and checked
# against the pinned sha256 below; meson's subprojects (pcre2, libffi, Lua) come from the
# pinned wraps the projects ship. Then the AAudio sink is built with cargo (SKIP_SINK=1 to
# skip it). `make native-libs` runs it, with the other native libraries, in a container
# (tools/audio-stack/Dockerfile).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
WORK="${1:-$ROOT/target/audio-stack}"
API=30   # PipeWire uses memfd_create and friends, in bionic from API 30.
ABI=arm64-v8a
TRIPLE=aarch64-linux-android
NDK="${ANDROID_NDK_HOME:?ANDROID_NDK_HOME must point to the Android NDK}"
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64"
# The libraries are built for a fixed prefix (it never exists on the phone: the app points
# them at their files with environment variables) and installed under $STAGE, so the output
# doesn't depend on where it was built. The stage has a fixed path too: meson builds the
# folder it linked WirePlumber against into it (as a RUNPATH Android ignores).
INSTALL_PREFIX=/opt/pocket-penguin-audio
STAGE=/tmp/pocket-penguin-audio-stage
PREFIX="$STAGE$INSTALL_PREFIX"

GLIB_VERSION=2.84.4
GLIB_SHA256=8a9ea10943c36fc117e253f80c91e477b673525ae45762942858aef57631bb90
GLIB_URL=https://download.gnome.org/sources/glib/2.84/glib-$GLIB_VERSION.tar.xz
PIPEWIRE_VERSION=1.4.9
PIPEWIRE_SHA256=e606aa3f6d53ec4c56fe35034d35cadfe0bbea1a5275e4e006dd7d1abaec6b92
PIPEWIRE_URL=https://gitlab.freedesktop.org/pipewire/pipewire/-/archive/$PIPEWIRE_VERSION/pipewire-$PIPEWIRE_VERSION.tar.bz2
WIREPLUMBER_VERSION=0.5.13
WIREPLUMBER_SHA256=056033cd4fa551b947eebd697bbf78fa9e6baf8f7f12cb5395656aa619de4946
WIREPLUMBER_URL=https://gitlab.freedesktop.org/pipewire/wireplumber/-/archive/$WIREPLUMBER_VERSION/wireplumber-$WIREPLUMBER_VERSION.tar.bz2

rm -rf "$STAGE" "$WORK/build" "$WORK/src"
mkdir -p "$WORK/downloads"
export SOURCE_DATE_EPOCH=0

fetch() { # name url sha256 → unpacked into $WORK/src/name, patched
    local name=$1 url=$2 sha=$3 file="$WORK/downloads/${2##*/}"
    [ -f "$file" ] || curl -fsSL -o "$file.part" "$url" && { [ -f "$file" ] || mv "$file.part" "$file"; }
    echo "$sha  $file" | sha256sum -c --quiet
    rm -rf "$WORK/src/$name"; mkdir -p "$WORK/src/$name"
    tar -xf "$file" -C "$WORK/src/$name" --strip-components=1
    for patch in "$HERE/patches/$name"-*.patch; do
        [ -e "$patch" ] || continue
        patch -d "$WORK/src/$name" -p1 --quiet < "$patch"
    done
}

cat > "$WORK/cross.ini" <<INI
[binaries]
c = '$TOOLCHAIN/bin/$TRIPLE$API-clang'
cpp = '$TOOLCHAIN/bin/$TRIPLE$API-clang++'
ar = '$TOOLCHAIN/bin/llvm-ar'
strip = '$TOOLCHAIN/bin/llvm-strip'
pkg-config = 'pkg-config'
# glib's code generators, run on the build machine (the prefix holds Android builds).
glib-compile-resources = '$(command -v glib-compile-resources)'
glib-mkenums = '$(command -v glib-mkenums)'
glib-genmarshal = '$(command -v glib-genmarshal)'

[host_machine]
system = 'android'
cpu_family = 'aarch64'
cpu = 'aarch64'
endian = 'little'

[built-in options]
c_args = ['-ffile-prefix-map=$WORK=.']
c_link_args = ['-Wl,-z,max-page-size=16384', '-Wl,--build-id=none']
cpp_link_args = ['-Wl,-z,max-page-size=16384', '-Wl,--build-id=none']

[properties]
needs_exe_wrapper = true
INI
# For PipeWire and WirePlumber: stand-ins for glibc's libintl.h and strdupa (see include/). Not for the
# glib, whose feature checks a forced include would upset.
cat > "$WORK/compat.ini" <<INI
[built-in options]
c_args = ['-ffile-prefix-map=$WORK=.', '-I$HERE/include', '-include', 'android-compat.h']
INI
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig"
export PKG_CONFIG_SYSROOT_DIR="$STAGE"

build() { # name [meson options…]; $CROSS_EXTRA: another cross file
    local name=$1; shift
    rm -rf "$WORK/build/$name"
    meson setup "$WORK/build/$name" "$WORK/src/$name" --cross-file "$WORK/cross.ini" ${CROSS_EXTRA:+--cross-file "$CROSS_EXTRA"} \
        --prefix "$INSTALL_PREFIX" --libdir lib --buildtype release -Ddefault_library=shared \
        "$@"
    meson compile -C "$WORK/build/$name"
    meson install -C "$WORK/build/$name" --quiet --destdir "$STAGE"
}

fetch glib "$GLIB_URL" "$GLIB_SHA256"
# glib's libffi wrap follows a branch: pin it to a commit, like the other wraps.
sed -i 's/^revision=meson$/revision=83d0cfd00d7d37af4b4349511d29f1f0512621b3/' \
    "$WORK/src/glib/subprojects/libffi.wrap"
grep -q '^revision=83d0cfd' "$WORK/src/glib/subprojects/libffi.wrap"
build glib --force-fallback-for=libpcre2-8,libffi -Dpcre2:default_library=static \
    -Dlibffi:default_library=static -Dproxy-libintl:default_library=static -Dtests=false -Dintrospection=disabled -Dnls=disabled \
    -Dlibmount=disabled -Dselinux=disabled -Dxattr=false -Dman-pages=disabled \
    -Ddocumentation=false -Dglib_debug=disabled -Dsysprof=disabled

fetch pipewire "$PIPEWIRE_URL" "$PIPEWIRE_SHA256"
CROSS_EXTRA="$WORK/compat.ini" build pipewire -Dauto_features=disabled -Dspa-plugins=enabled -Dsupport=enabled \
    -Daudioconvert=enabled -Daudiomixer=enabled -Dsession-managers=[] -Dexamples=disabled \
    -Dtests=disabled -Dman=disabled -Ddocs=disabled -Ddbus=disabled -Dflatpak=disabled \
    -Dpipewire-jack=disabled -Dpipewire-v4l2=disabled -Dcontrol=disabled \
    -Daudiotestsrc=disabled -Dvideoconvert=disabled -Dvideotestsrc=disabled \
    -Dsystemd-user-service=disabled -Dlegacy-rtkit=false -Drlimits-install=false

fetch wireplumber "$WIREPLUMBER_URL" "$WIREPLUMBER_SHA256"
CROSS_EXTRA="$WORK/compat.ini" build wireplumber -Dsystem-lua=false -Dlua:default_library=static -Delogind=disabled \
    -Dsystemd=disabled -Dintrospection=disabled -Ddoc=disabled -Dtests=false

# Stage what the APK ships, under the names it loads them by (see
# src/android/backend/pipewire_standalone_aaudio.rs): flat in nativeLibraryDir, programs as
# lib*_exec.so so Android unpacks them.
OUT="${OUT:-$ROOT/assets}"
LIBS="$OUT/libs/$ABI"
mkdir -p "$LIBS"
ship() { # from [to]
    local to="$LIBS/${2:-${1##*/}}"
    "$TOOLCHAIN/bin/llvm-strip" --strip-unneeded -o "$to" "$PREFIX/$1"
    chmod 0755 "$to"
}
for lib in glib-2.0 gobject-2.0 gmodule-2.0 gio-2.0 pipewire-0.3 wireplumber-0.5; do
    ship "lib/lib$lib.so"
done
for module in access adapter client-device client-node link-factory metadata profiler \
        protocol-native protocol-pulse rt session-manager spa-device-factory spa-node-factory; do
    ship "lib/pipewire-0.3/libpipewire-module-$module.so"
done
for plugin in support audioconvert audiomixer; do
    ship "lib/spa-0.2/$plugin/libspa-$plugin.so"
done
for module in "$PREFIX"/lib/wireplumber-0.5/libwireplumber-module-*.so; do
    ship "lib/wireplumber-0.5/${module##*/}"
done
ship bin/pipewire libpipewire_exec.so
ship bin/pipewire libpipewire_pulse_exec.so
ship bin/wireplumber libwireplumber_exec.so

# WirePlumber's scripts and default configuration, unpacked at run time.
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=u+rwX,go+rX,go-w \
    --format=gnu -cf "$OUT/wireplumber-share.tar" -C "$PREFIX/share" wireplumber

# The AAudio sink (src/bin/localdesktop_pipewire_aaudio_sink.rs), linked against this PipeWire.
if [ -z "${SKIP_SINK:-}" ]; then
    CARGO_TARGET_DIR="$WORK/cargo" PIPEWIRE_PREFIX="$PREFIX" API=$API \
        OUT="$LIBS/liblocaldesktop_pipewire_aaudio_sink.so" \
        "$ROOT/scripts/build-pipewire-aaudio-sink.sh"
fi

# Every library a shipped file needs must be shipped too, or be one of Android's own.
system="libc.so libm.so libdl.so liblog.so libz.so libandroid.so libaaudio.so"
for file in "$LIBS"/*.so; do
    for needed in $(readelf -d "$file" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'); do
        case " $system " in *" $needed "*) continue ;; esac
        [ -e "$LIBS/$needed" ] || { echo "${file##*/} needs $needed, which isn't shipped" >&2; exit 1; }
    done
done
echo "Audio stack staged in $LIBS"
