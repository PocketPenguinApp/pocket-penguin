# Sourced by the desktop sessions (startplasmamobile-localdesktop, startxfce4-localdesktop) for GPU
# rendering: Vulkan on Turnip, Mesa's Adreno driver built with the KGSL backend in /opt/turnip-kgsl,
# and OpenGL on Zink over it. The app shows Qualcomm's GPU (/dev/kgsl-3d0) as the DRM render node
# /dev/dri/renderD0 and offers linux-dmabuf naming it, so compositors nested on the app (KWin,
# labwc) and their clients render on the GPU and hand over GPU buffers. Mesa can't name a driver
# for that node (KGSL isn't a DRM driver), hence MESA_LOADER_DRIVER_OVERRIDE=zink. The preloaded
# shims (sources in /usr/local/src) fill what KGSL lacks: kgsl-drm-shim emulates PRIME handles,
# kgsl-syncobj gives explicit sync for the buffers clients and compositors exchange.
#
# Sets LOCALDESKTOP_GPU_PRELOAD (for the session's LD_PRELOAD) and leaves everything as it was when
# the GPU isn't usable. LOCALDESKTOP_GPU=0 opts out.
#
# Managed by the Local Desktop app: it is rewritten on every app start, so local edits are lost.
LOCALDESKTOP_GPU_PRELOAD=
# What the caller asked for, captured before any probe below can change it. LOCALDESKTOP_GPU=0 has
# two meanings that must not be conflated: set on entry it is a deliberate opt-out to respect, but
# set by a probe in this script it means "the bundled driver cannot drive this GPU" — which is the
# vendor-driver bridge's cue, not a reason to skip it. Gating the bridge on the mutated variable is
# why the first session with a working bridge still came up on llvmpipe (2026-12-30): turnip refused
# the GPU, set it to 0, and the bridge branch then disqualified itself.
LOCALDESKTOP_GPU_REQUESTED=${LOCALDESKTOP_GPU:-1}
LOCALDESKTOP_TURNIP_ICD=/opt/turnip-kgsl/share/vulkan/icd.d/freedreno_icd.aarch64.json
# The vendor-driver bridge's ICD (MaliBridge, docs/third-party/malibridge). Deliberately not in
# /usr/local/share/vulkan/icd.d: the loader scans that directory by itself, which would make the
# bridge an extra Vulkan device for every process in the guest the moment the part is installed,
# including software-rendered sessions where VK_ICD_FILENAMES is unset. It must only ever be chosen
# by name, which is what the branch below does.
LOCALDESKTOP_BRIDGE_ICD=/usr/local/share/vkbridge/droidbridge_icd.json
# The app binds this before the guest starts (src/android/vkbridge.rs); the guest only connects.
LOCALDESKTOP_BRIDGE_SOCKET=/tmp/vkbridge.sock

# STAGE 2. On a GPU no Mesa release knows — this phone's Adreno
# 850, SM8975, chip_id 44051431, gpu_id 6870, which Turnip 26.2.3 refuses with
# VK_ERROR_INCOMPATIBLE_DRIVER and which exists upstream only as unmerged Qualcomm MR 45384 — the
# only driver that works is the phone's own, reached through the bridge ICD at
# /usr/local/share/vkbridge/droidbridge_icd.json (guest/build-vkbridge.sh,
# docs/third-party/malibridge/README.md). It is a drop-in replacement for the ICD above, so the
# change is to VK_ICD_FILENAMES, not to anything else here.
#
# Three things that choice has to carry, none of which Turnip needed:
#   - the app's server socket must exist before the probe runs, or vulkaninfo reports no device and
#     the session falls back for a reason that was only "too early";
#   - the bridge is then the session's ONLY Vulkan provider, so a vendor shader compiler aborting
#     (SIGABRT) takes the desktop with it mid-session — later than any probe here can see;
#   - so the software path below (WLR_RENDERER_ALLOW_SOFTWARE/pixman, and /etc/localdesktop/gpu-unusable
#     for the app) must stay reachable after a bridge session has already started and died, not only
#     when the bridge never came up.

# Turnip is a prebuilt binary in a part, so a guest update that bumps a library's soname orphans it:
# the Vulkan loader skips the ICD with nothing but a debug message, Zink then has no driver, and KWin
# dies taking the whole desktop to a black screen (2026-12-20, libdisplay-info .so.3 -> .so.4; the
# user's desktop was dark for days). Links for whatever sonames have gone missing are kept here,
# never in /usr/lib, so pacman owns none of them and a reinstall cannot trip over them. The next
# bump repairs itself at the next start; a *real* ABI break still needs the part rebuilt, which is
# why the failure is reported rather than hidden.
#
# Parts built since 2026-12-23 carry their own libdisplay-info in lib/bundled and have an rpath
# pointing at it, so that soname no longer depends on the distribution at all. The directory is
# still named here for parts built before that, and for any dependency bundled later.
LOCALDESKTOP_GPU_COMPAT=/opt/turnip-kgsl/lib/compat
LOCALDESKTOP_GPU_BUNDLED=/opt/turnip-kgsl/lib/bundled
LOCALDESKTOP_GPU_LIBS="$LOCALDESKTOP_GPU_BUNDLED:$LOCALDESKTOP_GPU_COMPAT"
if [ -r "$LOCALDESKTOP_TURNIP_ICD" ] && command -v ldd >/dev/null 2>&1; then
    for missing in $(LD_LIBRARY_PATH="$LOCALDESKTOP_GPU_LIBS" ldd /opt/turnip-kgsl/lib/libvulkan_freedreno.so 2>/dev/null \
        | sed -n 's/^[[:space:]]*\([^[:space:]]*\.so[.0-9]*\) => not found$/\1/p'); do
        # Same library, newer soname: lib<name>.so.N for the lib<name>.so.M the part was built on.
        # Both library directories are searched: Arch keeps everything in /usr/lib, Fedora's 64-bit
        # libraries are in /usr/lib64, and looking in only one of them finds nothing on the other.
        stem=${missing%%.so.*}
        for candidate in /usr/lib/"$stem".so.* /usr/lib64/"$stem".so.*; do
            case $candidate in *'*'*) continue;; esac
            [ -e "$candidate" ] || continue
            mkdir -p "$LOCALDESKTOP_GPU_COMPAT" 2>/dev/null || break
            ln -sf "$candidate" "$LOCALDESKTOP_GPU_COMPAT/$missing" 2>/dev/null \
                && echo "localdesktop-gpu: $missing is gone; pointing it at ${candidate##*/} so the GPU driver still loads" >&2
            break
        done
    done
    export LD_LIBRARY_PATH="$LOCALDESKTOP_GPU_LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    if ldd /opt/turnip-kgsl/lib/libvulkan_freedreno.so 2>/dev/null | grep -q 'not found'; then
        echo "localdesktop-gpu: the GPU driver cannot load its libraries; falling back to software rendering" >&2
        LOCALDESKTOP_GPU=0
    fi
fi

# The KGSL-as-DRM shims, which are needed whether or not Turnip works.
#
# Two different things used to be conflated here. Turnip needs these shims, so they were only
# preloaded when the GPU was usable — but the shims are also what makes /dev/dri/renderD0 behave like
# a render node at all, including the dumb buffers that Mesa's software driver allocates
# (kgsl-drm-shim backs those with a memfd). Without them a phone with no usable GPU driver has no
# allocator, and every compositor that allocates through DRM rather than wl_shm — KWin 6.8 and
# mutter — has nothing to render into, which is a black screen with every process alive
# (2026-12-28). So the shims are decided by "is there a render node", and Turnip separately by
# "does the driver accept this GPU".
LOCALDESKTOP_DRM_PRELOAD=
if [ -c /dev/dri/renderD0 ] && [ -r /usr/local/lib/kgsl-drm-shim.so ]; then
    for shim in kgsl-drm-shim kgsl-syncobj; do
        [ -r "/usr/local/lib/$shim.so" ] && LOCALDESKTOP_DRM_PRELOAD="$LOCALDESKTOP_DRM_PRELOAD /usr/local/lib/$shim.so"
    done
fi
export LOCALDESKTOP_DRM_PRELOAD

if [ "${LOCALDESKTOP_GPU:-1}" != 0 ] && [ -c /dev/dri/renderD0 ] && [ -r "$LOCALDESKTOP_TURNIP_ICD" ] \
    && [ -r /usr/local/lib/kgsl-drm-shim.so ]; then
    export VK_ICD_FILENAMES="$LOCALDESKTOP_TURNIP_ICD" MESA_LOADER_DRIVER_OVERRIDE=zink
    LOCALDESKTOP_GPU_PRELOAD="$LOCALDESKTOP_GPU_PRELOAD$LOCALDESKTOP_DRM_PRELOAD"

    # Libraries resolving is not the same as the driver accepting this GPU. Turnip is a prebuilt
    # part, so a phone newer than the part's Mesa is refused at device creation — "device (chip_id =
    # …, gpu_id = …) is unsupported (VK_ERROR_INCOMPATIBLE_DRIVER)" — long after everything above
    # looked healthy. The session then starts on the accelerated path, KWin or labwc fails to make a
    # renderer, and the desktop is dead with a GPU that was never going to work (2026-12-28, an
    # Adreno generation Mesa 26.2 does not know). So ask the driver, with the session's own preloads,
    # and believe the answer. `timeout` keeps a hung probe from holding up the session.
    if command -v vulkaninfo >/dev/null 2>&1; then
        if ! LD_PRELOAD="$LOCALDESKTOP_GPU_PRELOAD" timeout 20 vulkaninfo --summary 2>/dev/null \
            | grep -q 'deviceName'; then
            echo "localdesktop-gpu: the GPU driver does not support this GPU; falling back to software rendering" >&2
            LOCALDESKTOP_GPU=0
            LOCALDESKTOP_GPU_PRELOAD=
            unset VK_ICD_FILENAMES MESA_LOADER_DRIVER_OVERRIDE
            # Tell the app, which decides whether to offer a render node at all before this session's
            # successor starts. A node Mesa cannot drive sends it down the DRM path (kms_swrast, dumb
            # buffers) and ends in a crash inside the vendor GL driver; with no node Mesa renders in
            # software through wl_shm, which works. See proot::process::kgsl_render_node.
            mkdir -p /etc/localdesktop 2>/dev/null
            : > /etc/localdesktop/gpu-unusable 2>/dev/null
        else
            # The driver answered, so a later start must not keep withholding the node.
            rm -f /etc/localdesktop/gpu-unusable 2>/dev/null
        fi
    fi
fi

# No open driver for this GPU, so try the phone's own through the bridge. Only ever chosen by name,
# and only when all three of the seam's conditions hold:
#
#   - the app bound its socket before the guest started, so a "no device" answer below means the
#     driver refused rather than that the probe was simply too early;
#   - the ICD is installed, which it is only once the base part carrying it is in place;
#   - the last session that selected the bridge actually drew. With the bridge chosen it is the
#     session's only Vulkan provider, so a vendor shader compiler that aborts takes the desktop down
#     mid-session, long after any probe here could see it. The app writes the marker before the
#     session starts and removes it once frames reach the screen, so a marker still here means the
#     previous bridge session never drew: skip it this time and come back on llvmpipe rather than
#     looping on a driver that cannot finish a frame.
#
# The probe is the same discipline as Turnip's above — ask the driver and believe the answer —
# with XDG_RUNTIME_DIR defaulted, because vulkaninfo fails before it ever reaches a driver without
# one. The DRM preloads come along because KWin nested still allocates through the render node; the
# bridge replaces the driver, not the buffer path (Stage 2 item 3 reuses ahb_allocator for that).
if [ -z "${VK_ICD_FILENAMES:-}" ] && [ "$LOCALDESKTOP_GPU_REQUESTED" != 0 ] \
    && [ -r "$LOCALDESKTOP_BRIDGE_ICD" ] && [ -S "$LOCALDESKTOP_BRIDGE_SOCKET" ]; then
    if [ -e /etc/localdesktop/vkbridge-starting ]; then
        # Consume it, so this costs the bridge one start and not every start after it. Written below
        # when the bridge is selected, removed by the app once frames have been presented; finding it
        # here means the session that selected it never drew. Same shape as the frame-completion
        # shim's marker in startplasmamobile-localdesktop, which is where this belongs: the guest
        # arms it as it enables the thing, so the marker cannot be mistaken for one written for the
        # session now starting. Writing it from the app instead made every session refuse the bridge
        # on a marker meant for itself (2026-12-30).
        rm -f /etc/localdesktop/vkbridge-starting
        echo "localdesktop-gpu: the last start with the GPU bridge never drew a frame: running without it" >&2
    else
        export VK_ICD_FILENAMES="$LOCALDESKTOP_BRIDGE_ICD" MESA_LOADER_DRIVER_OVERRIDE=zink
        LOCALDESKTOP_GPU_PRELOAD="$LOCALDESKTOP_GPU_PRELOAD$LOCALDESKTOP_DRM_PRELOAD"
        if command -v vulkaninfo >/dev/null 2>&1; then
            if LD_PRELOAD="$LOCALDESKTOP_GPU_PRELOAD" XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp}" \
                timeout 20 vulkaninfo --summary 2>/dev/null | grep -q 'deviceName'; then
                echo "localdesktop-gpu: no open driver for this GPU: using the phone's own through the bridge" >&2
                # A usable GPU exists again, so undo the verdict turnip's refusal left behind: the
                # marker tells the app not to offer a render node next start, and KWin allocates
                # through exactly that node.
                LOCALDESKTOP_GPU=1
                rm -f /etc/localdesktop/gpu-unusable 2>/dev/null
                # Arm the guard now that the bridge is actually selected, for the app to clear once
                # frames reach the screen.
                mkdir -p /etc/localdesktop 2>/dev/null
                : > /etc/localdesktop/vkbridge-starting
            else
                echo "localdesktop-gpu: the GPU bridge reported no device; falling back to software rendering" >&2
                LOCALDESKTOP_GPU_PRELOAD=
                unset VK_ICD_FILENAMES MESA_LOADER_DRIVER_OVERRIDE
            fi
        fi
    fi
fi

if [ -n "$LOCALDESKTOP_GPU_PRELOAD" ]; then
    # Chromium's pool for software-decoded video (MappableSharedImageVideoFramePool) sometimes
    # hands the compositor frames whose chroma is still zero, which show as green flashes, mostly
    # while an Android overlay (shade, toast, notification) is up; without the pool, frames go
    # straight to the compositor and none are green (2026-10-27). Brave's launcher passes
    # BRAVE_FLAGS on (its flags.conf holds --no-sandbox as one argument); /usr/local/bin/chromium
    # adds the same flag. Unset BRAVE_FLAGS to reproduce the bug.
    export BRAVE_FLAGS=--disable-gpu-memory-buffer-video-frames
fi

# No usable GPU: wlroots refuses to start on a software renderer unless this says so outright
# ("Software rendering detected, please use the WLR_RENDERER_ALLOW_SOFTWARE environment variable"),
# and it takes labwc down with it — the Xfce session's compositor, and Plasma Mobile's fallback.
# KWin has no equivalent because it has no software path at all: nested in another compositor it
# allocates through a DRM device, so with no driver it fails with "DRM_IOCTL_MODE_CREATE_DUMB
# failed" and quits, and its QPainter backend is unsupported on that backend (2026-12-28 — the
# earlier claim here that "KWin already composites with QPainter" was wrong). Plasma Mobile therefore
# hands over to Xfce when this branch is taken; see startplasmamobile-localdesktop.
# Only reached when the GPU is unusable, so an accelerated session is never nudged onto llvmpipe.
if [ -z "$LOCALDESKTOP_GPU_PRELOAD" ]; then
    export WLR_RENDERER_ALLOW_SOFTWARE=1
    # And it must not allocate through the DRM node either. /dev/dri/renderD0 is the app's view of
    # Qualcomm's KGSL device, which only behaves like a DRM device while the shims are preloaded —
    # and they are not, here. Left to itself wlroots picks the GLES2 renderer, tries to lease that
    # node and dies ("drmModeCreateLease failed: Inappropriate ioctl for device; unable to create
    # allocator"). Pixman renders on the CPU into wl_shm buffers, which the app's compositor takes.
    export WLR_RENDERER=pixman
fi
