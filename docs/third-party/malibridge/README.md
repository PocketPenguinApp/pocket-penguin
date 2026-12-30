# MaliBridge: the vendor-driver Vulkan bridge

**MaliBridge by ASEbrahim** — <https://github.com/ASEbrahim/MaliBridge>. Vendored unmodified as the
submodule `external/MaliBridge`, pinned to:

| | |
|---|---|
| Tag | `v0.5.9` |
| Commit | `721b07554100d719b79a8929b1ee2237172e7998` (2026-12-26) |
| Licence | GPL-3.0-or-later with section 7 additional terms (`external/MaliBridge/NOTICE`) |

**Status: the desktop composites on the phone's own GPU.** 2026-12-30: Qualcomm's driver enumerated
through the socket as `Adreno (TM) 850` (Vulkan 1.4.351, driver `0x8037b011`), upstream's smoke test
**13 of 13**, **0.5 µs per synchronous call**, and after the fix below KWin presented a complete
Plasma Mobile desktop — verified by screenshot and by the start marker clearing itself, which only
happens on real presented frames. The APK still ships the server only when built with
`VKBRIDGE_IN_APK=1`.

| | llvmpipe | through the bridge |
|---|---|---|
| Swiping the drawer | 3.1–3.5 fps | **17 fps** (240 frames in 14 s) |
| CPU | `kwin_wayland` 99.9%, all eight llvmpipe threads saturated | top consumers ~3%, KWin not in the top five |
| Bridge stalls | — | 0.9 s blocked in 13.6 s, against **9.3 s in 10 s** before the fix |

| Stage 2 item | State |
|---|---|
| 1. Chosen at the `VK_ICD_FILENAMES` seam, socket-gated, software path kept reachable | **done, verified on the phone** |
| 2. A session that selected the bridge and never drew falls back next start | **done, fired for real on the black screen** |
| 3. Buffer sharing | **done differently than planned — see below. No `ahb_allocator` work was needed.** |
| 4. F-Droid `submodules: true` + build step, in the same change as the `VKBRIDGE_IN_APK` flip | not started (release gate) |
| 5. GPL-3 §7(b) attribution in the About screen | done (`SettingsActivity.java`) |

### What actually blocked KWin, and the one line that fixed it

Zink needs `VK_EXT_image_drm_format_modifier` to hand out an fd for an image it did not make
exportable — every window pixmap Xwayland passes on. **No Android vendor driver implements it**: it
describes DRM tilings and these drivers have no DRM. The bridge can answer the queries itself with
the LINEAR modifier only, but that mode is gated behind its *export* emulation:

```c
if (!can_export && can_import)  emu |= VKB_EMU_DMABUF_EXPORT;
if (!drmmod && (emu & VKB_EMU_DMABUF_EXPORT) && !(emu & VKB_EMU_DMABUF_AHB) && !env_off("VKBRIDGE_EMU_DRMMOD"))
    emu |= VKB_EMU_DRM_MOD_LINEAR;
```

This Adreno exports dma-bufs natively, so `VKB_EMU_DMABUF_EXPORT` never armed, the modifier
emulation could not arm either, and the session ran with `zink: could not create swapchain`,
presenting nothing. `VKBRIDGE_FAKE_MISSING=dmabufexport` forces `can_export = 0`, which arms both;
`src/android/vkbridge.rs` now passes it when starting the server, so no file on the device is needed.

Note what this means for the plan: **item 3 needed no buffer work at all.** The driver imports
dma-bufs itself and the export emulation supplies the rest from the dma-heap; the app's
`ahb_allocator` was never involved. The 1–3 hours budgeted for it bought a one-line environment
variable, found by reading upstream's own comment, which describes this failure down to the Mesa
warning.

**Do not read a CPU drop while the bridge is selected as a win on its own.** Before the fix the phone
sat at 666% idle because nothing was presenting; that was the black screen, not acceleration. Pair
every CPU figure with a frame count.

## Why

The test phone has a Snapdragon SM8975 with an Adreno 850 (`chip_id` 44051431,
`gpu_id` 6870). No released Mesa has a device entry for that GPU: the bundled Turnip 26.2.3 refuses
it with `device (chip_id = …, gpu_id = …) is unsupported (VK_ERROR_INCOMPATIBLE_DRIVER)` and Arch's
own `vulkan-freedreno` 26.3.3 detects no GPU at all. Support exists only as unmerged Qualcomm
MR 45384, so rebuilding `guest/build-turnip.sh` from a Mesa release cannot add it — the two-hour
device build would produce the same refusal. The desktop therefore runs on llvmpipe, which cannot
play video or run a game at 1272x2772.

The driver that *does* support this GPU is already on the phone: the vendor's own, the one Android
renders with. MaliBridge is how a process inside PRoot reaches it. The guest gets a Vulkan ICD that
marshals every call onto a Unix socket; a server in the Android app replays them on the Android
Vulkan loader.

Despite the name it is not Mali-specific: the guest library is `libvulkan_droidbridge.so` with
`droidbridge_icd.json`, the client only forwards over a socket, and the server uses whatever driver
the Android loader gives it. DroidDeck restricts it to Mali by **policy** (Adreno normally has a
working Turnip, so the bridge would be a slower path). This phone has no working Turnip, which is
the case the bridge was written for.

## The two halves

| Half | Built by | Lands in |
|---|---|---|
| Guest ICD (glibc, aarch64) | `guest/build-vkbridge.sh` (Docker, `tools/vkbridge/`) | `guest/parts/base/usr/local/{lib/vkbridge,share/vkbridge,bin}` |
| Android server (bionic, arm64-v8a) | `scripts/build-vkbridge-server` (NDK r27c) | `target/vkbridge/arm64-v8a/` |

Both call upstream's own build scripts (`scripts/build-client-linux.sh`,
`scripts/build-server-android.sh`) on unmodified sources.

The guest side is a prebuilt Linux binary, so it goes in the **base part** the app downloads after
consent, not in the APK — the APK ships no prebuilt Linux binaries so that F-Droid can build it from
source (`guest/build-linux-parts.sh`). Packing and pinning the part needs the rest of
`guest/parts/base`, which only `build-turnip.sh` and `build-shims.sh` can produce, on a phone.

`tools/vkbridge/build-client.sh` re-runs the checks upstream applies to the asset DroidDeck bundles
(`external/MaliBridge/scripts/check-droiddeck-asset.sh`): aarch64, nothing linked beyond libc,
exactly the three `vk_icd*` entry points exported and no other `vk*` symbol, and no glibc symbol
newer than 2.38. A part that needs one of the guest's own libraries is a part one soname bump can
orphan, and the Vulkan loader skips an ICD it cannot load with nothing but a debug message — that is
how the desktop went dark for days on 2026-12-20.

### Where the ICD manifest is not

`droidbridge_icd.json` is installed to `/usr/local/share/vkbridge/`, **not**
`/usr/local/share/vulkan/icd.d/`. The loader scans the latter by itself, so a manifest there would
turn the bridge into an extra Vulkan device for every process in the guest as soon as the part is
installed — including software-rendered sessions, where `VK_ICD_FILENAMES` is unset and the loader's
own search decides. The bridge must only ever be chosen by name.

## Stage 2

1. `guest/managed/usr/local/lib/localdesktop-gpu-env.sh` points `VK_ICD_FILENAMES` at
   `$LOCALDESKTOP_TURNIP_ICD`; the bridge ICD is a drop-in replacement at that seam. It must also
   wait for the app's server socket before probing, and keep the existing software path (
   `WLR_RENDERER_ALLOW_SOFTWARE=1`, `WLR_RENDERER=pixman`) reachable when the socket never appears.
2. **A dead bridge is not the same failure as a bridge that never started.** With the bridge
   selected it is the session's *only* Vulkan provider, so a vendor shader compiler that aborts
   takes the whole session down (SIGABRT; DroidDeck issue #4116). The existing
   `vulkaninfo --summary` probe answers "is there a device", not "does it survive a shader", and it
   cannot see a crash that happens an hour in. Whatever Stage 2 adds has to notice a session that
   died with the bridge up and come back on llvmpipe rather than looping.
3. Buffer sharing reuses `src/android/ahb_allocator.rs` (gralloc/`AHardwareBuffer`, dma-buf
   descriptors over `/tmp/localdesktop-buffers` with SCM_RIGHTS) rather than adding a second
   allocator. Upstream's `server_dmabuf_ahb.c` is the matching end.
4. The server only ships in the APK once `fdroid/metadata/io.github.pocketpenguinapp.yml` gains
   `submodules: true` and a `scripts/build-vkbridge-server` build step, in the same change that
   flips `VKBRIDGE_IN_APK` — otherwise F-Droid's build of the same commit differs from our signed
   release by two libraries and the reproducible-build check fails.
5. **Licence obligation before any release that ships it:** GPL-3 section 7(b) as applied by
   `external/MaliBridge/NOTICE` requires the notice "MaliBridge by ASEbrahim" with a link to the
   project in the documentation *and* in any screen that shows credits or licences. The About screen
   needs that line.
