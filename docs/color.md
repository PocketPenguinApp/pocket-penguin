# Color: wide gamut, 10-bit and HDR

How Pocket Penguin gets colors from the guest to the phone's screen. Nothing here is tied to a
device: every capability is read from Android at run time.

## The path

1. **The compositor tells clients what to render** through `wp_color_management_v1`
   (`src/android/backend/wayland/color_management.rs`; the color math is in `src/core/color.rs`,
   free of Wayland types and unit-tested). On a wide-color screen the preferred description is
   Display P3 with gamma 2.2 at SDR luminances; otherwise sRGB. Wide color is detected from
   Android's EGL: it offers the Display P3 colorspaces only when SurfaceFlinger reports a
   wide-color display. External displays count as sRGB.
2. **Nested KWin (6.3+) renders in that description** and tags its frames with it. It tags the
   sub-surface it draws into, not its toplevel, so the renderer searches the surface tree
   (`tree_description`).
3. **The window's buffers carry the matching Android dataspace**
   (`ANativeWindow_setBuffersDataSpace`, looked up at run time in `libnativewindow.so`). Untagged
   content (clients without the protocol, gamescope, X apps) stays untagged and is shown as sRGB,
   as before.
4. **10-bit throughout:** the window uses a 10-bit EGL config, and the compositor offers 10-bit
   dmabuf and shm formats, which KWin picks over 8-bit. Its 10-bit buffers are textured in place
   (smithay patch, `import_dmabuf_shared`, Adreno format 0x18).

## Checking it

Logs (app uid; `logcat --uid=<uid>`):

- `Display: wide (Display P3) color, 10-bit window`
- `color: preferring Some(DisplayP3) …`
- `Window dataspace: 0x90a0000` (DCI-P3 | gamma 2.2 | full range) once KWin has tagged a frame
- `linux-dmabuf: first DrmFourcc(AB30) buffer (…)` and `dmabufs: zero-copy import of DrmFourcc(AB30) buffers`
- `Display HDR: types …, peak …, HDR/SDR ratio now …, highest …, headroom …`

`adb shell dumpsys SurfaceFlinger`: the app's buffer layer should show `composition type=DEVICE`
and `dataspace=0x90a0000` (composed by the display hardware, no GPU cost).

By eye: https://webkit.org/blog-files/color-gamut/, the red image, "Display P3" button: a faint
WebKit logo appears only when P3 survives end to end ("Out of sRGB areas" shows where to look).

Off switch: `adb shell run-as io.github.pocketpenguinapp touch files/no-wide-color` before the app
starts: no color management global, no 10-bit buffer formats, untagged windows.

## Pitfalls met

- `wp_image_description_info_v1.done` is a destructor event. Sent inside the request that created
  the object, wayland-backend panics; the information is sent after the dispatch instead.
- Adreno drivers mark every 10-bit and float EGL config `EGL_SLOW_CONFIG`, so a 10-bit candidate
  that asks for `hardware_accelerated` never matches. They render fine (measured: no cost).
- Linking `ANativeWindow_setBuffersDataSpace` directly fails at load ("cannot locate symbol"); it
  lives in `libnativewindow.so`.
- Android's live HDR/SDR ratio is 1.0 whenever nothing HDR is on screen. It's the current state,
  not a capability; headroom uses `getHighestHdrSdrRatio` and the peak luminance.

## HDR

On by default when the screen reports HDR headroom (`getHighestHdrSdrRatio`, or the peak luminance
over 203 cd/m²), Android is 14 or later, and the NDK calls below exist (`hdr_wanted` in
`src/android/app/run.rs`). Off switch: `files/no-hdr` (or `files/no-wide-color`), before the app
starts; the app then runs as P3 / 10-bit above.

How it works:

1. **KWin is asked for HDR:** the preferred description keeps gamma 2.2 and Display P3, with
   reference white 203 cd/m² (ITU-R BT.2408) and a maximum of 203 × the screen's headroom
   (`Description::hdr`). KWin renders HDR clients (HDR10 video, games) up to that maximum and SDR
   content at reference white, and tags each frame with what its content reaches (mastering
   luminance: 203 for an SDR desktop, up to the maximum with HDR on screen).
2. **The app draws to buffers of its own** (`src/android/hdr_swapchain.rs`): three 16-bit float
   `AHardwareBuffer`s on an `ASurfaceControl` child layer of the window, rendered through EGL images
   and handed to SurfaceFlinger with `ASurfaceTransaction_setBuffer` and a GPU fence. The window
   itself keeps one black buffer, which Android needs for its touch area.
3. **One shader pass, no extra copy** (`hdr_pass.rs`): every texture is drawn through a shader that
   decodes it (KWin's gamma 2.2 over its luminance range; untagged content, the cursor and the
   gamepad overlay as sRGB) and encodes it for the frame (`HdrFrame`):
   - **SDR frames** (nothing above reference white): linear Display P3, extended range,
     1.0 = SDR white. Android shows it at the normal brightness.
   - **Frames with HDR content:** BT.2020 primaries, PQ (HDR10's encoding), with the HDR/SDR ratio
     the content needs (`ASurfaceTransaction_setExtendedRangeBrightness`). Android lets the screen
     go brighter than SDR white for it, up to that ratio, and back when the HDR content is gone.
4. **Only on change:** the ratio is rounded up to steps of 0.25 and sent with the frame; the layer's
   opaque flag and z-order change with it (no visible effect), because SurfaceFlinger re-evaluates
   which layers are HDR only on visibility or visible-region changes.

Why this way, after trying the simpler ones (each checked on the phone with `dumpsys`):

- `Window.setDesiredHdrHeadroom` is applied by Android's UI renderer only (ViewRootImpl's draw), which
  never draws a NativeActivity's window: silently ignored.
- A Java `SurfaceControl` with `new Surface(control)`: Android puts the buffers on an inner layer
  that the ratio set on the control doesn't reach.
- Float buffers tagged linear extended (P3 or BT.2020) with a ratio above 1 are HDR by Android 14's
  rules ("self-promotion"), but not every manufacturer's SurfaceFlinger applies them; PQ layers are
  HDR on every Android HDR device. SDR frames stay linear P3, so the desktop is untouched until HDR
  content appears.

Checking it:

- Logs: `HDR: on (headroom …)`, `Display: wide (Display P3) color, 16-bit float (HDR) window`,
  `HDR layer: 3 float buffers of WxH`, `color: content now … mastering Some((…, 609.0))` and
  `HDR headroom 3` while HDR content shows, `HDR headroom 1` after.
- `adb shell dumpsys SurfaceFlinger`: layer `Pocket Penguin HDR` with `composition type=DEVICE`;
  `dataspace=0x184a0000` (P3 linear extended) for SDR frames, `dataspace=BT2020_PQ` and
  `desiredHdrSdrRatio=3` with HDR on screen.
- `adb shell dumpsys display`: `mIsHdrLayerPresent=true` under the controller of the screen in use
  (phones with two screens list one controller per screen).
- Test content: `tools/android/hdr-bars.c`, a Wayland client showing PQ bars at 100, 203, 400, 600
  and 1000 cd/m² (build and run steps at its top). On HDR, the bars right of the 203 one are
  brighter than SDR white.

Tradeoffs (measured on the test phone, 15 swipe pairs from the same start, against P3 / 10-bit):

- **CPU:** the same (34–37 % of one core for all app processes, both modes).
- **GPU:** somewhat more busy time while drawing, 19–24 % against 13–16 %: float buffers are twice
  the size of 10-bit ones. Frame time the same (about 0.9 ms); submitting a frame 0.5 ms against
  0.35 ms. Idle with nothing changing: no cost (no frames are drawn).
- **Memory:** three float buffers the size of the screen, 8 bytes a pixel (about 60 MB at
  1080 × 2400), plus the window's own small black buffer.
- **Battery while HDR content shows:** the screen is driven brighter, up to the headroom, for as long
  as HDR content is visible; that is the point of HDR, and it ends when the content does. An SDR
  desktop asks for nothing extra.
- **HDR frames are PQ:** SDR parts of an HDR frame are shown at 203 cd/m² by the compositor's rules
  for HDR10, which can differ from the brightness-slider level the SDR frames use; a visible step
  when HDR content appears or goes is possible.

Pitfalls met on the way:

- Moving drawing to a child layer left the window's own surface without a buffer, and Android sized
  its touch area from it: touch stopped. The window gets one black buffer per size.
- The renderer is rebuilt when the app comes back from the background; the HDR shader must be
  compiled again (`HdrPass::forget`), or the old context's program draws nothing (black screen).
- An `AHardwareBuffer` rendered through an FBO is not flipped the way a window surface is: HDR
  frames use `Transform::Normal` where the window uses `Flipped180`.

Not done: the gamepad overlay is drawn with sRGB colors into the P3 window when HDR is off, so it is
slightly more saturated than intended (in HDR mode it is converted). A live listener for the screen's
HDR/SDR ratio (it changes with ambient light) would let the maximum follow it.
