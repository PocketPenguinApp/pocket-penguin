#!/bin/sh
# Packs the Linux-side programs Pocket Penguin builds itself into the two downloads the app
# installs after the user agrees on the welcome screen (src/android/proot/parts.rs), and pins
# them in guest/linux-parts.lock, which the app is built with:
#   base   everyone: the GPU driver (Mesa Turnip with KGSL, /opt/turnip-kgsl), the LD_PRELOAD
#          shims and the Android keyboard bridge
#   steam  only with "Include Steam": our gamescope package and the controller library
#          (libfakeinput) for the Steam client and for x86 games under FEX
# The APK carries none of these binaries, so F-Droid can build it from source.
#
# Each part is the tree under guest/parts/<name> (gitignored), filled by the build scripts:
#   build-shims.sh, build-android-keyboard.sh, build-turnip.sh   -> parts/base
#   build-vkbridge.sh (the vendor-driver Vulkan bridge's guest ICD; needs no phone) -> parts/base
#   build-fakeinput.sh, pkgbuilds/build.sh gamescope (copy the package to
#     parts/steam/usr/local/share/localdesktop/packages)          -> parts/steam
# The archives are reproducible (fixed owner, order, times and modes; single-threaded xz), so the
# same tree always gives the same checksum. They land in dist/linux-parts/ (gitignored), named
# by checksum so a published file never changes; scripts/publish-linux-parts uploads them.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=$HERE/../dist/linux-parts
BASE_URL=${PP_PARTS_URL:-https://pocketpenguinapp.github.io/fdroid/linux-parts}
mkdir -p "$OUT"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

lock=$TMP/lock
cat > "$lock" <<'EOF'
# Linux-side parts the app downloads after consent: name, sha256, URL. Written by
# guest/build-linux-parts.sh; the app is built with this file, so each version installs exactly
# these archives. Old archives stay published for the app versions that pin them.
EOF
for part in base steam; do
    src=$HERE/parts/$part
    [ -d "$src" ] || { echo "build-linux-parts: $src is missing (see the build scripts above)" >&2; exit 1; }
    stage=$TMP/$part
    cp -a "$src" "$stage"
    # Modes come from here: directories and programs 0755, everything else 0644.
    find "$stage" -type d -exec chmod 755 {} +
    find "$stage" -type f -exec chmod 644 {} +
    find "$stage" -type f \( -name '*.so' -o -name '*.so.*' -o -path '*/libexec/*' -o -path '*/bin/*' \) -exec chmod 755 {} +
    tar -C "$stage" --format=gnu --owner=0 --group=0 --numeric-owner --sort=name --mtime=@0 -cf - . |
        xz -9 -T1 -c > "$TMP/$part.tar.xz"
    sha=$(sha256sum "$TMP/$part.tar.xz" | cut -d' ' -f1)
    file=linux-$part-$(printf %.12s "$sha").tar.xz
    mv "$TMP/$part.tar.xz" "$OUT/$file"
    printf '%s %s %s/%s\n' "$part" "$sha" "$BASE_URL" "$file" >> "$lock"
    echo "$file: $(du -h "$OUT/$file" | cut -f1), $(find "$stage" -type f | wc -l) files"
done
cp "$lock" "$HERE/linux-parts.lock"
echo "Pinned in guest/linux-parts.lock; publish with scripts/publish-linux-parts"
