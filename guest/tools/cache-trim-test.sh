#!/bin/sh
# Tests guest/managed/usr/local/libexec/localdesktop-cache-trim on any PC: sh guest/tools/cache-trim-test.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
trim=$here/../managed/usr/local/libexec/localdesktop-cache-trim
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/db/local/xz-5.8.5-1" "$work/db/local/pango-1:1.59.0-1" "$work/db/local/lib32-foo-2.0-3" "$work/cache"
for f in xz-5.8.4-1-aarch64 xz-5.8.5-1-aarch64 pango-1:1.58.2-1-aarch64 pango-1:1.59.0-1-aarch64 \
         lib32-foo-2.0-3-any gone-1.0-1-aarch64; do
    touch "$work/cache/$f.pkg.tar.zst" "$work/cache/$f.pkg.tar.zst.sig"
done
touch "$work/cache/firefox-150.0-1-aarch64.pkg.tar.zst.part" "$work/cache/orphan-1-1-any.pkg.tar.xz.sig"
PACMAN_DB=$work/db PACMAN_CACHE=$work/cache sh "$trim"
left=$(cd "$work/cache" && ls | sort | tr '\n' ' ')
want="firefox-150.0-1-aarch64.pkg.tar.zst.part lib32-foo-2.0-3-any.pkg.tar.zst lib32-foo-2.0-3-any.pkg.tar.zst.sig pango-1:1.59.0-1-aarch64.pkg.tar.zst pango-1:1.59.0-1-aarch64.pkg.tar.zst.sig xz-5.8.5-1-aarch64.pkg.tar.zst xz-5.8.5-1-aarch64.pkg.tar.zst.sig "
if [ "$left" = "$want" ]; then echo PASS; else echo "FAIL: left $left"; exit 1; fi
