#!/bin/sh
# Builds and checks the guest half of the vendor-driver Vulkan bridge. Runs inside the container
# from tools/vkbridge/Dockerfile; guest/build-vkbridge.sh is what you call.
#
#   tools/vkbridge/build-client.sh <repo-root> <dest-root>
#
# Upstream's own build script does the compiling (external/MaliBridge/scripts/build-client-linux.sh,
# unmodified, pinned submodule), so the ICD we ship is built the way MaliBridge's CI builds its
# linux-aarch64 target. It writes, under <dest-root>:
#   usr/local/lib/vkbridge/libvulkan_droidbridge.so   the ICD the guest's Vulkan loader loads
#   usr/local/share/vkbridge/droidbridge_icd.json     its manifest, naming the absolute guest path
#   usr/local/bin/droiddeck-vkbridge-smoke            upstream's self-test
# and we add usr/local/share/licenses/malibridge/ (GPL-3.0-or-later with section 7 attribution
# terms: the NOTICE has to travel with the binary).
#
# The ICD json deliberately does NOT go to /usr/local/share/vulkan/icd.d. That directory is one the
# Vulkan loader scans by itself, so a file there would make the bridge an extra Vulkan device for
# every process in the guest the moment the part is installed — including sessions on llvmpipe,
# where VK_ICD_FILENAMES is unset and the loader's own search decides. The bridge may only ever be
# chosen explicitly, by name, which is what share/vkbridge/ enforces.
set -eu
root=$1
dest=$2
src=$root/external/MaliBridge

# The glob order of client/*.c decides the order the sources are compiled in and therefore the bytes
# of the library (tools/vkbridge/Dockerfile pins the locale for that reason, and upstream builds its
# releases with the same one). A run that lost the locale would quietly produce a differently
# ordered ICD — not wrong, but no longer the binary anything was tested against.
[ "${LC_ALL:-}" = en_US.UTF-8 ] || {
    echo "build-client: LC_ALL is '${LC_ALL:-}', expected en_US.UTF-8 (call guest/build-vkbridge.sh)" >&2
    exit 1
}
[ -f "$src/scripts/build-client-linux.sh" ] || {
    echo "build-client: $src is empty; run: git submodule update --init external/MaliBridge" >&2
    exit 1
}

icd=usr/local/lib/vkbridge/libvulkan_droidbridge.so
smoke=usr/local/bin/droiddeck-vkbridge-smoke
json=usr/local/share/vkbridge/droidbridge_icd.json
rm -rf "$dest/usr/local/lib/vkbridge" "$dest/usr/local/share/vkbridge" \
    "$dest/$smoke" "$dest/usr/local/share/licenses/malibridge"
mkdir -p "$dest"
"$src/scripts/build-client-linux.sh" "$dest" aarch64-linux-gnu-gcc

lic=$dest/usr/local/share/licenses/malibridge
mkdir -p "$lic"
cp "$src/LICENSE" "$src/NOTICE" "$lic/"
[ -e "$src/CREDITS.md" ] && cp "$src/CREDITS.md" "$lic/THIRD-PARTY"

# The same checks MaliBridge applies to the file DroidDeck bundles
# (external/MaliBridge/scripts/check-droiddeck-asset.sh): a part is a prebuilt binary entering a
# distribution we do not control, so "it compiled" is not the bar — it has to need nothing but libc,
# and the loader has to find exactly the three entry points it looks up, or it skips the ICD with a
# debug message and the session silently has no Vulkan at all (the same way a soname bump orphaned
# Turnip on 2026-12-20).
cd "$dest"
fail() { echo "build-client: FAIL: $*" >&2; exit 1; }
for f in $icd $smoke; do
    readelf -h "$f" | grep -q 'Machine:.*AArch64' || fail "$f is not aarch64"
    needed=$(readelf -d "$f" | sed -n 's/.*Shared library: \[\(.*\)\]/\1/p' | sort | tr '\n' ' ')
    echo "$f needs: $needed"
    # Upstream's asset check asserts the exact string "ld-linux-aarch64.so.1 libc.so.6" because its
    # CI builds on Ubuntu 24.04, whose gcc records the loader as a dependency too. Debian bookworm's
    # does not, so the list here is one name shorter — the property being checked is "nothing beyond
    # libc and the loader", not a literal, and a guest's own libraries must not appear at all.
    for lib in $needed; do
        case $lib in
            libc.so.6 | ld-linux-aarch64.so.1) ;;
            *) fail "$f needs $lib, which is the guest's and not ours to depend on" ;;
        esac
    done
    echo "$needed" | grep -q libc.so.6 || fail "$f does not link libc at all"
done
exports=$(readelf --dyn-syms -W $icd | awk '$7!="UND" && $8 ~ /^vk_icd/ {print $8}' | sort)
echo "$icd exports: $(echo "$exports" | tr '\n' ' ')"
[ "$(echo "$exports" | wc -l)" = 3 ] || fail "the ICD exports $(echo "$exports" | wc -l) vk_icd* symbols, expected 3"
# Anything else exported would be a Vulkan entry point the loader could bind directly, bypassing the
# dispatch the client builds — upstream hides everything but these three on purpose.
extra=$(readelf --dyn-syms -W $icd | awk '$7!="UND" && $8 ~ /^vk/ && $8 !~ /^vk_icd/ {print $8}')
[ -z "$extra" ] || fail "the ICD also exports: $extra"
maxglibc=$(readelf --dyn-syms -W $icd | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
[ "$(printf '%s\n2.38\n' "$maxglibc" | sort -V | tail -1)" = 2.38 ] \
    || fail "the ICD needs GLIBC_$maxglibc, above the 2.38 floor every guest must clear"
echo "$icd: $(stat -c %s $icd) bytes, newest glibc symbol GLIBC_$maxglibc"
echo "$smoke: $(stat -c %s $smoke) bytes"
echo "$json:"
cat $json
