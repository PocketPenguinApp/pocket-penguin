#!/bin/sh
# Packs the guest files the app installs into the Arch rootfs (see setup_guest_overlay in
# src/android/proot/setup.rs) as an APK asset:
#   assets/guest-overlay.tar  managed/ (rewritten on every app start) and seed/ (written only
#                             if missing, so user edits stick)
# Only scripts, configuration and sources: the programs we build for Linux are downloads after
# consent (guest/build-linux-parts.sh), so the APK carries no prebuilt Linux binaries.
# BUILD_ID names the build (default dev-<commit>); it lands in /etc/localdesktop/build-id so
# tests on the device can record which APK they ran on.
# It is a build output (gitignored); `make build-docker` runs this first.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ASSETS=$HERE/../assets
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
rm -f "$ASSETS/turnip-kgsl.tar.xz"

cp -a "$HERE/managed" "$HERE/seed" "$TMP/"
BUILD_ID=${BUILD_ID:-dev-$(git -C "$HERE" rev-parse --short HEAD 2>/dev/null || echo unknown)}
mkdir -p "$TMP/managed/etc/localdesktop"
echo "$BUILD_ID" > "$TMP/managed/etc/localdesktop/build-id"
# Modes come from here, not from the checkout: programs and shims 0755, everything else 0644.
find "$TMP/managed" "$TMP/seed" -type d -exec chmod 755 {} +
find "$TMP/managed" "$TMP/seed" -type f -exec chmod 644 {} +
find "$TMP/managed/usr/local/bin" "$TMP/managed/usr/local/lib" "$TMP/managed/usr/local/libexec" -type f -exec chmod 755 {} +
chmod 755 "$TMP/seed/root/.config/labwc-plasma/autostart"
# Reproducible: fixed owner, order and timestamps, so an unchanged guest/ gives the same asset.
tar -C "$TMP" --owner=0 --group=0 --numeric-owner --sort=name --mtime=@0 \
    -cf "$ASSETS/guest-overlay.tar" managed seed
echo "guest-overlay.tar ($BUILD_ID): $(tar -tf "$ASSETS/guest-overlay.tar" | grep -vc '/$') files"
