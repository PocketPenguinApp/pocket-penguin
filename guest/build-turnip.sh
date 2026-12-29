#!/bin/sh
# Builds Mesa's Turnip with the KGSL backend into guest/parts/base/opt/turnip-kgsl (packed by
# build-linux-parts.sh; installed at /opt/turnip-kgsl) on the phone, inside the live session (which has the network): the release
# tarball, sha256-checked, with patches/mesa/*.patch applied in name order.
#
# libdisplay-info is built first and shipped *inside the part*, and Mesa is linked against that copy
# rather than the guest's. The driver is a prebuilt binary, so depending on a distribution's library
# makes it hostage to that distribution's soname: Arch moved .so.3 -> .so.4 and the desktop was dark
# for days (2026-12-20), and Fedora ships .so.2, which is older than the driver wants and cannot be
# faked with a symlink at all. Carrying the library makes the part answer for its own dependency on
# every distribution, which is the point of a part.
# Usage: build-turnip.sh   (takes a while: a full Turnip build on the phone)
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
PKG=${LD_PKG:-io.github.pocketpenguinapp}
VERSION=26.2.3
SHA256=1628058a8d2c0615975de5a15ab7bbb9638c50000b5bed9456ff423ea034a81f
# Upstream's own published checksum (…/releases/0.4.0/downloads/libdisplay-info-0.4.0.tar.xz.sha256sum),
# checked against the downloaded tarball on 2026-12-23. meson sets `soversion: version_minor`, so
# this builds libdisplay-info.so.4.
DI_VERSION=0.4.0
DI_SHA256=43b180baa143e2035654759d84e2b2f5ee77d5fe817c423838c7fe59c0d68459
# Bundled dependencies live apart from the driver so what is ours is obvious, and so the directory
# added to the library path contains only libraries the part owns.
DI_LIBDIR=lib/bundled
STAGE=/root/build/turnip
adb shell "run-as $PKG sh -c 'rm -rf files/arch$STAGE && mkdir -p files/arch$STAGE/patches'"
for f in "$HERE"/../patches/mesa/*.patch; do
    adb shell "run-as $PKG sh -c 'cat > files/arch$STAGE/patches/$(basename "$f")'" < "$f"
done
"$HERE/../scripts/device/ld-run" "set -e; cd $STAGE
curl -fsSL -o libdisplay-info.tar.xz https://gitlab.freedesktop.org/emersion/libdisplay-info/-/releases/$DI_VERSION/downloads/libdisplay-info-$DI_VERSION.tar.xz
echo '$DI_SHA256  libdisplay-info.tar.xz' | sha256sum -c --quiet
tar -xf libdisplay-info.tar.xz
cd libdisplay-info-$DI_VERSION
meson setup build -Dbuildtype=release -Dprefix=/opt/turnip-kgsl -Dlibdir=$DI_LIBDIR \
    -Ddefault_library=shared > ../di-meson.log 2>&1 || { tail -20 ../di-meson.log; exit 1; }
DESTDIR=$STAGE/root ninja -C build install > ../di-ninja.log 2>&1 || { tail -30 ../di-ninja.log; exit 1; }
cd $STAGE
curl -fsSL -o mesa.tar.xz https://archive.mesa3d.org/mesa-$VERSION.tar.xz
echo '$SHA256  mesa.tar.xz' | sha256sum -c --quiet
tar -xf mesa.tar.xz
cd mesa-$VERSION
for p in ../patches/*.patch; do patch -p1 --no-backup-if-mismatch < \"\$p\"; done
# PKG_CONFIG_SYSROOT_DIR rewrites the staged prefix onto the real build paths, so Mesa compiles and
# links against the bundled libdisplay-info while its .pc still describes where it will be installed.
# The rpath means the driver finds it without anything exporting a library path, which matters
# because the Vulkan loader skips an ICD whose libraries are missing with only a debug message.
PKG_CONFIG_SYSROOT_DIR=$STAGE/root \
PKG_CONFIG_PATH=$STAGE/root/opt/turnip-kgsl/$DI_LIBDIR/pkgconfig \
meson setup build -Dbuildtype=release -Dprefix=/opt/turnip-kgsl -Dlibdir=lib -Db_ndebug=true \
    -Dc_link_args=-Wl,-rpath,/opt/turnip-kgsl/$DI_LIBDIR \
    -Dcpp_link_args=-Wl,-rpath,/opt/turnip-kgsl/$DI_LIBDIR \
    -Dvulkan-drivers=freedreno -Dfreedreno-kmds=kgsl,msm -Dgallium-drivers= -Dplatforms=wayland,x11 \
    -Dopengl=false -Dglx=disabled -Degl=disabled -Dgles1=disabled -Dgles2=disabled -Dgbm=disabled \
    -Dllvm=disabled -Dvideo-codecs= -Dvulkan-layers= -Dtools= > ../meson.log 2>&1 || { tail -20 ../meson.log; exit 1; }
DESTDIR=$STAGE/root ninja -C build install > ../ninja.log 2>&1 || { tail -30 ../ninja.log; exit 1; }
# The driver must resolve every library from the part itself, with nothing on the library path:
# that is what makes it portable to a distribution whose own copy is a different soname.
LD_LIBRARY_PATH= ldd $STAGE/root/opt/turnip-kgsl/lib/libvulkan_freedreno.so 2>/dev/null \
    | grep -F libdisplay-info | grep -qv 'not found' \
    || { echo 'libdisplay-info is not resolved from inside the part'; exit 1; }
tar -C $STAGE/root --owner=0 --group=0 --numeric-owner --sort=name --mtime=@0 -cJf $STAGE/turnip-kgsl.tar.xz opt/turnip-kgsl
echo built" 7200 | tee /dev/stderr | grep -q '^built$'
rm -rf "$HERE/parts/base/opt/turnip-kgsl"; mkdir -p "$HERE/parts/base"
adb exec-out "run-as $PKG cat files/arch$STAGE/turnip-kgsl.tar.xz" | tar -xJ -C "$HERE/parts/base"
echo "built guest/parts/base/opt/turnip-kgsl"
