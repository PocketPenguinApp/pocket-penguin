#!/bin/sh
# Builds the guest half of the vendor-driver Vulkan bridge (MaliBridge's client, an ICD that
# forwards every Vulkan call over a Unix socket to a server running on the phone's own driver) into
# guest/parts/base, which build-linux-parts.sh packs into the "base" download.
#
#   guest/build-vkbridge.sh        (needs Docker and, once, the network for the image)
#
# Why a bridge at all: the test phone's Adreno 850 (SM8975, chip_id 44051431, gpu_id
# 6870) has no device entry in any released Mesa. The bundled Turnip (26.2.3) answers
# "device (chip_id = …, gpu_id = …) is unsupported (VK_ERROR_INCOMPATIBLE_DRIVER)" and Arch's own
# vulkan-freedreno 26.3.3 detects no GPU; support exists only as unmerged Qualcomm MR 45384, so
# rebuilding build-turnip.sh from a Mesa release cannot add it (2026-12-28). The desktop therefore
# runs on llvmpipe, which cannot play video or run anything at 1272x2772. The phone's *vendor* driver
# does support the GPU — it is what Android itself renders with — and the bridge is how a process
# inside PRoot reaches it. Despite the name it is vendor-generic: the guest library is
# libvulkan_droidbridge.so with droidbridge_icd.json, the client only marshals onto a socket, and the
# server uses the Android Vulkan loader. DroidDeck restricts it to Mali by policy, because Adreno
# normally has a working Turnip; this phone is the case with no third option.
#
# Why a part and not an APK asset: it is a prebuilt Linux binary, and the APK ships none of those so
# that F-Droid can build it from source (see build-linux-parts.sh and build-overlay.sh). The Android
# half is a different build entirely — scripts/build-vkbridge-server.
#
# Unlike build-turnip.sh and build-shims.sh this needs no phone: the client is plain C against libc
# and cross-compiles, which is also how upstream's CI builds its linux-aarch64 target.
#
# STAGE 2 (nothing here enables anything): localdesktop-gpu-env.sh has to learn to point
# VK_ICD_FILENAMES at this ICD instead of $LOCALDESKTOP_TURNIP_ICD, after waiting for the app's
# server socket, and to fall back to the existing software path when the socket never appears. Note
# that the bridge becomes the session's *only* Vulkan provider, so a vendor shader compiler that
# aborts takes the session with it (SIGABRT, DroidDeck issue #4116) — the probe
# `vulkaninfo --summary` already in that script answers "is there a device" but not "does it survive
# a shader", and a bridge that dies mid-session is not the same failure as one that never started.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/.." && pwd)
PART=$HERE/parts/base

[ -f "$ROOT/external/MaliBridge/scripts/build-client-linux.sh" ] || {
    echo "build-vkbridge: external/MaliBridge is empty; run: git submodule update --init external/MaliBridge" >&2
    exit 1
}
docker build -q -t pocket-penguin-vkbridge "$ROOT/tools/vkbridge" > /dev/null
mkdir -p "$PART"
# label=disable: SELinux otherwise denies the bind mount (the same flag the audio stack and
# scripts/test-core need). --user keeps the part's files owned by whoever ran this, not root.
docker run --rm --user "$(id -u):$(id -g)" --security-opt label=disable \
    -v "$ROOT:/repo" -w /repo pocket-penguin-vkbridge \
    tools/vkbridge/build-client.sh /repo /repo/guest/parts/base
echo
echo "built into guest/parts/base:"
find "$PART/usr/local/lib/vkbridge" "$PART/usr/local/share/vkbridge" \
    "$PART/usr/local/share/licenses/malibridge" "$PART/usr/local/bin/droiddeck-vkbridge-smoke" \
    -type f | sed "s|^$PART/||" | sort
echo
echo "Pack and pin with guest/build-linux-parts.sh (needs the rest of parts/base, which only"
echo "build-turnip.sh and build-shims.sh can produce, on a phone), then scripts/publish-linux-parts."
