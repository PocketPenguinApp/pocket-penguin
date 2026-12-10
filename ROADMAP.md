# Roadmap: Local Desktop on Android

Where this fork is going, from the working notes in [docs/dev-notes.md](docs/dev-notes.md)
(dated session log; its last "CONSOLIDATED STATE" section is the current state). Design docs:
[architecture](docs/architecture.md), [frame loop](docs/frame-loop.md), [Game Mode](docs/game-mode.md),
[Steam Deck controller](docs/steam-deck-controller.md).

## Goals
- Plasma Mobile on the phone, GPU-drawn (Turnip on KGSL, Zink), touch, keyboard, rotation, folding and display changes.
- Brave Origin Nightly and Firefox on the GPU.
- Steam: Valve's ARM64 client, x86 games through FEX, Windows games through Proton ARM64.
- Later: a desktop spanning the phone and external displays.

## Current state
`main` is the app: one build (package `io.github.localdesktop`, "Local Desktop"), up to date with
upstream plus this fork's work. New work goes on a short-lived branch and merges back into `main`.

What works: Plasma Mobile with KWin GPU compositing and zero-copy dmabuf import, at ~100 fps; Brave
and Firefox on the GPU; Steam in Game Mode (gamescope nested in KWin, Steam Deck UI), with a
progress notification while Steam starts or updates; Bastion and Golf With Your Friends (x86, FEX); the emulated Steam Deck
controller in Steam's UI; Brave as the default browser (Firefox if Brave isn't installed); Chinese,
Japanese and Korean text, with the right glyphs per language (Noto CJK). The Android keyboard types into the desktop: a text field taking focus opens it, with the
desktop fitting above it, and it goes away when the field loses focus (Plasma's own keyboard instead when the
"Android keyboard" setting is off). The guest's DNS follows Android's
network as it changes. Notifications mirrored between the desktop and Android,
dismissals included ([architecture](docs/architecture.md)).

## Queue (set 2026-12-08)
One list of everything open, in order; the sections below hold the details.

1. **Finish the cleanup** after the upstream merge. Done 2026-12-08: the phone runs `main`
   (dev-bbd79c6); Firefox's content-process segfault is fixed by #369 (a page renders, no
   shared-memory errors). Game Mode clicks (3.4) moved to item 8 (seen once; #299 may have
   fixed it).
2. **Privacy pass** (4.7), then push `main` to the fork. Done 2026-12-08: author name `mcjennings`
   with the no-reply address; two personal lines scrubbed from history; pushed.
3. **Release as Pocket Penguin: its own F-Droid repository, then F-Droid's main catalogue** (4.8). In progress:
   identity, signing, 0.1.0 builds and store text done; the test phone runs Pocket Penguin with
   its moved Linux install. **0.1.0 published 2026-12-08** on GitHub Releases (tag `pp-v0.1.0`);
   the old app is removed from the test phone. **Own F-Droid repository live** at
   https://pocketpenguinapp.github.io/fdroid/repo (IzzyOnDroid skipped: its policy rejects
   AI-assisted code). **0.1.2 published 2026-12-10** (privacy release). Left: F-Droid's main catalogue, plan
   decided 2026-12-10: (a) remove committed build leftovers; (b) move the Linux-side binaries
   (Turnip, shims, gamescope and the shipped Arch packages, glibc loader, overlay) out of the APK
   into a consent-covered download built from source in this repo, with pinned checksums;
   (c) build proot/talloc and the Android PipeWire stack from source; (d) F-Droid recipe
   (rustup + NDK + patched xbuild, no Docker), tested with fdroidserver locally; (e) reproducible
   builds so F-Droid ships the APK with our signature (users can move between our repository
   and F-Droid without losing their Linux install); (f) merge request to fdroiddata (needs the
   owner's GitLab account). Anti-feature: NonFreeAdd (Steam). How-to: [docs/releasing.md](docs/releasing.md).
4. **Wide-gamut, 10-bit and HDR displays** (4.6).
5. **Desktop terminal and SSH shortcuts** (4.2).
6. **Android keyboard text beyond ASCII** (2.0).
7. **Shade jank under the frame loop** (2.1).
8. **Steam and games** (3): x86 games default to our FEX tool and the Golf With Your Friends
   crash (3.3), Proton ARM64 and Windows games (3.5), controllers (Sony as DualShock 4/DualSense,
   rumble, gyro as mouse, on-screen gamepad) (3.1), the smaller items (3.6); watch for the
   Game Mode clicks bug (3.4).
9. **App lifecycle follow-ups** (1): retest audio output switching, measure battery drain,
   survive an activity destroy, the phantom process killer and wake lock.
10. **Update follow-ups** (4.3): the update notification on Android, gamescope 3.17 rebase,
    reporting `.pacnew` files.
11. **Sleep and clipboard follow-ups** (4.4, 4.1): sleep after an external display is unplugged
    while hidden; an Android copy while the desktop is in front; files on the clipboard.
12. **Multiple displays** (2.2).
13. **Light and dark follow Android** (4.9).

## Details by area (the order above wins)

### 1. App process lifecycle
**Keep running in the background.** When the app is minimized and the phone is used for something
else, the session keeps running and nothing closes or crashes. A browser playing a YouTube video
keeps playing (audio continues); a game keeps running or pauses on its own, and is intact on
return.

Done:
- A foreground service with a notification ("Close desktop") keeps the app and its guest processes
  alive; swiping the app from recents ends the session.
- Audio keeps running while hidden, and the AAudio sink reopens its stream when the output changes.
  A sink whose first open fails keeps running and retries, and when any part of the sound stack
  exits, the app restarts all of it (1 s, doubling to 30 s; reset after a minute up).
- Clients keep drawing while the window is hidden, at about 10 fps. An es2gears client went from 93
  to 8.4 fps, and the app from 103% to 19% of a core (`ld-hiddenrate`), then back to 118 fps on return.
- A session that dies is noticed, hidden or visible, even if guest programs survive it: leftovers are
  killed, and the app restarts it if visible and it had been up for a while, otherwise on next open,
  with a notification saying so.
- Checked on the phone: 5 minutes hidden with the screen off (`ld-backgroundtest`), real video in
  Brave with the phone locked, a real activity destroy ("Don't keep activities"), the "Close desktop"
  button.

Open:
- **Switching audio output** (earbud to earbud to speaker) hasn't been retested since the fix.
- **Battery drain** hasn't been measured directly; CPU and GPU load are the evidence so far. Asleep
  (section 4), the guest and the app use no CPU.
- **Surviving an activity destroy.** The process exits with the activity, which ends the session;
  keeping it needs the compositor off `android_main`.
- **Android can still kill guest processes:** the phantom process killer needs "Disable child
  process restrictions" on the phone. There is no wake lock, so the CPU may sleep with the screen off
  unless audio holds it.

### 2. Compositor
0. **Android keyboard text beyond ASCII:** keys still arrive as key presses, so accented letters, CJK and
   emoji don't type. Committing text through the input method would carry any Unicode, and the field's
   content type could pick the Android keyboard's layout (password, number).
1. **Shade jank under the frame loop:** about 1 point higher than with the best loop on each
   desktop ([docs/frame-loop.md](docs/frame-loop.md)).
2. **Multiple displays** (KWin virtual outputs per Android display), a later feature designed in
   `docs/architecture.md`.

### 3. Steam and games
1. **Controller input:**
   - **Physical controllers.** Done: a controller paired with Android (e.g. a Switch Pro
     Controller) becomes the Steam Deck controller Steam reads, merged into the pad ring, and works
     in Steam's UI (tested with a real Switch Pro Controller). Nintendo controllers' buttons follow
     their labels (A confirms, B goes back).
   - **Games see Steam Input's virtual pad.** Done for Bastion (x86, FEX): the x86 libfakeinput is
     preloaded into games, and games whose SDL finds pads only through libudev get a stand-in for
     udev's netlink socket and sysfs/udev entries for each virtual pad
     ([Steam Deck controller](docs/steam-deck-controller.md)). Follow-up: merge the ARM
     `udev-netlink-shim` (KWin) with libfakeinput's `udevmon.c`, which do the same socket trick.
   - **Each controller as itself.** Done for Nintendo controllers: each physical controller gets
     a slot of its own (its own ring and emulated device, so its own player in Steam and games); a
     Nintendo one is a Switch Pro Controller (Nintendo's Bluetooth HID protocol), so Steam's Switch
     glyphs, layouts and community configs apply. The emulated Steam Deck controller is there only
     while in use (on-screen gamepad shown, or a controller without a slot of its own). Tested with
     a real Switch Pro Controller in Steam and Bastion, and with `ld-padtest`. Next: Sony controllers
     as DualShock 4/DualSense on their own slots, others as Xbox pads; then rumble, which doesn't
     reach Android yet.
   - **Gyro.** Built: a controller's motion sensors, read through Android's controller sensor API
     while Steam wants motion, become the emulated Deck's gyro and accelerometer (`ld-gyrotest`
     passes with a virtual DualShock 4). Needs a controller whose kernel driver exposes its IMU
     (DualShock 4, DualSense; Switch controllers on Linux 5.16+); the 5.15 test phone exposes none
     for the Switch Pro Controller. Steam sees it (its gyro calibration screen follows the virtual
     controller); still to try: gyro as mouse in a game's layout.
   - **On-screen gamepad** (off by default). It stops drawing while still taking touches, its STEAM
     button doesn't open Steam's menu or the Quick Access Menu, and touching it flashes the screen.
2. **Games at any resolution and aspect ratio.** Done: Steam's own screen and its "Native" game
   resolution follow the real screen (gamescope patch 0123), so games default to the full screen
   on any phone, posture or external display. Games that only draw at 16:9 (Bastion) keep a
   per-game 1920x1080, where touch is exact ([Game Mode](docs/game-mode.md)). A game at the
   native size follows rotation and folding (patch 0124; confirmed with Golf With Your Friends in
   every posture, Bastion unchanged). Not yet
   tried on an external display.
3. **x86 Linux games default to our FEX tool** (`localdesktop-steam-compat`), keeping the user's
   pick. Golf With Your Friends runs full screen with touch and sound; it sometimes crashes in Unity
   (SIGSEGV at 0x29c), not yet symbolized.
4. **Clicks stopped in one Game Mode instance.** The cursor moved but no button events arrived.
   Seen once. Guess: stale pointer focus after a game changed resolution. Trace recipe in the notes.
5. **Proton ARM64 and Windows games.** DroidDeck's recipes cover this: VKD3D/DXVK defaults, SysV
   IPC shim, tracer hiding, the pressure-vessel probe shim.
6. Smaller items:
   - "Switch to Desktop" is untested.
   - Steam's menu can't be reached by touch.
   - Plasma Mobile may not show .desktop Actions (Restart Steam).
   - A real Steam update hasn't been seen through the progress notification yet (only replays).

### 4. Everyday use (added 2026-11-20)
1. **Shared clipboard.** Done, with upstream's bridge (#360, `src/android/clipboard.rs`,
   `ClipboardProvider`), which we start in the Plasma session too: text and images (png, jpeg,
   webp) both ways. Images from Android reach Linux as PNG, the type Linux apps paste. Linux to
   Android at once; Android to Linux when the app comes to the front (Android lets an app read
   the clipboard only then). Password-manager copies stay in Linux. Open: a copy made in Android
   while the desktop is already in front waits until the app is next brought to the front; files.
2. **A desktop terminal that's good to use on the phone,** in place of Termux: pick a terminal,
   make sure the Android keyboard, touch scrolling, text selection and copy/paste work in it, and
   pin it to the Plasma Mobile launcher.
   - **SSH shortcuts** to the user's own machines (home server, work PC and so on), one tap each.
     The host list and keys stay only on the phone, outside git: nothing personal in the repo. If
     there's a launcher at all, the repo gets only the generic part, which reads the host list
     from the guest's home folder.
3. **Keeping the guest up to date, security updates included.** Done: `localdesktop-update`
   ([architecture](docs/architecture.md#guest-updates)). The session checks about once a day and
   notifies when updates are waiting. "Update Linux" on the desktop runs the full update, with a
   progress bar, mirror fallbacks and retries. Settings shows the last update and the last check.
   The first run on the phone (2026-11-20) brought 276 packages current, openssl 4 included. At start, the app no
   longer downgrades the stock libraries it ships for gamescope. Open:
   - Tapping the update notification on Android only opens the app. Running the update from
     there needs clicks on mirrored notifications to reach the desktop.
   - Our own gamescope falls behind Arch (3.16.29 vs 3.17.0 now): rebase the patches when Arch
     updates it.
   - `.pacnew` files (pacman.conf, passwd) are left for the user. Nothing reports them yet.
4. **Sleep the guest while the app is in the background.** Done
   ([architecture](docs/architecture.md#guest-sleep-in-the-background)). After 2 minutes out of
   view (a setting; 0 = never), every guest program pauses where it is and carries on when the app
   returns: nothing closes. Sound playing, a download or a package update keeps the guest awake,
   and the delay counts from when they stop. Checked on the phone: asleep uses 0 CPU (guest and
   app), waking takes a few ms, and the sound and download rules hold. Open: a desktop on an
   external display that is unplugged while the app is hidden never sleeps (no "hidden" event).
5. **Upstream changes.** Merged 2026-12-08: pacman -Syu, normal users and AUR builds (#357,
   proot rebuilt with our patches), the clipboard above (#360), pointer button recovery (#299),
   the Firefox tab crash fix (#369) and the new manual layout. The PipeWire package hold is gone.
   Kept ours where both fixed the same thing (setup page on the main thread, GPU drivers).
6. **Wide-gamut, 10-bit and HDR displays** (added 2026-12-08): make the most of phones whose
   screens have 10-bit color, a DCI-P3 gamut, color profiles and HDR, from the Android surface
   format and color space through the compositor to KWin's color management, and HDR video and
   games where the guest can produce them. Every capability is read from the device at run
   time; HDR must scale to the brightest screens (no fixed nits).
   - Done (working on the test phone, not yet committed): the compositor speaks
     wp_color_management_v1, so nested KWin renders in Display P3 on wide-color screens and tags
     its frames; the window's buffers carry that dataspace; 10-bit window (Adreno labels 10-bit
     configs "slow") and 10-bit guest buffers on the zero-copy path. Off switch:
     `files/no-wide-color`. Unit-tested color math in `src/core/color.rs`.
   - Done 2026-12-09: verified on the phone (SurfaceFlinger composes the P3 layer in hardware,
     10-bit costs nothing measurable, WebKit P3 test passed by eye). HDR output: on screens that
     report HDR headroom (Android 14+), KWin renders HDR clients up to 203 × the headroom; the app
     draws to float buffers on a layer of its own, SDR frames as linear P3, frames with HDR
     content as BT.2020 PQ with the HDR/SDR ratio they need, so the screen brightens only while
     HDR is shown. Passed by eye with `tools/android/hdr-bars.c`. Off switch: `files/no-hdr`.
     Design, checks and tradeoffs: `docs/color.md`.
   - Later: a live HDR/SDR ratio listener; P3 colors for the gamepad overlay outside HDR mode.
7. **Privacy pass before publishing** (added 2026-12-08): check the repo, its full history, the
   APK and its assets for credentials, personal details and device or network identifiers.
8. **Release as Pocket Penguin** (added 2026-12-08). The fork has its own identity, so it can be
   installed next to upstream and listed in stores without posing as it.
   - Done: name **Pocket Penguin**, app ID `io.github.pocketpenguinapp`, its own
     clipboard provider address, credit to upstream in the README and the settings page (About).
     Java class names and the guest's `localdesktop-*` files keep upstream's names, so merges stay
     easy. Builds are signed with the fork's release key through `scripts/sign-apk`; the key is
     kept outside the repo.
   - Done 2026-12-08: repo moved to github.com/PocketPenguinApp/pocket-penguin (upstream's workflows
     off: Actions disabled). Own version in manifest.yaml (0.1.0, code 100 = major*10000 +
     minor*100 + patch; raise for every release). The Docker build exports a debug APK (for
     development; the device tools need it) and an unsigned release APK (for publishing); both
     are signed with `scripts/sign-apk`. Release build checked: every Java class and method the
     Rust side calls by name survives shrinking. Store text in `fastlane/metadata/android/en-US/`
     (credits upstream and this fork).
   - Done on the test phone: the release APK installs and starts; the Linux install moved from
     `io.github.localdesktop` (558,371 entries on both sides, 4,348 symlinks repointed, none
     left or broken). The steps are now one tool, `scripts/device/ld-move-install`; only its
     relink logic has been tested on its own so far, not a full run; dbus reinstalled; settings copied.
     Notification access granted; the owner checked it by hand; the old app was removed.
   - Done: 0.1.0 on GitHub Releases (tag `pp-v0.1.0`) and in our own F-Droid repository
     (`scripts/publish-fdroid-repo`, index signed with its own key). Store screenshots are the
     owner's, with image metadata removed (phone screenshots name the device's firmware build).
   - Next: F-Droid's main catalogue (from-source build recipes). Possibly a release workflow on
     GitHub Actions later; it would need both keys as repo secrets.
   - Brave Origin Nightly updated to 1.103.7 on the test phone (AUR package built on the PC, as
     before). The "--no-sandbox" warning bar is hidden by a Chromium policy shipped in the guest
     files (README, "Guest files shipped in the APK").
   - Channels, in order: signed GitHub Releases → our own F-Droid repository
     (`scripts/publish-fdroid-repo`; store text from fastlane, crediting upstream and this fork) → F-Droid's
     main catalogue, once its own servers can build every bundled binary from source (proot,
     PipeWire libraries, the AAudio sink, classes.dex, Turnip, gamescope, FEX libraries). Steam
     support would carry the NonFreeAdd/NonFreeNet anti-features.

9. **Light and dark follow Android** (added 2026-12-10; built 2026-12-10, in testing). Today the desktop ignores Android's
   dark theme: the Xfce session is always dark (`localdesktop-kde-look` sets Breeze-Dark and
   `prefer-dark`), and Plasma Mobile keeps its own setting. Add a setting, chosen at start up
   (consent screen and settings): **Follow Android** (default), **Light**, **Dark**. Follow
   Android reads the system's night mode at start and on change (the activity's `uiMode`), and
   switches Plasma's color scheme and look (Breeze / Breeze Dark), the GTK theme, and the
   `color-scheme` preference GTK 4 and portal-aware apps read, while the desktop runs.

## Backlog (parked: not in the queue, 2026-12-08)
- **HDR mode: picture keeps its upright width after rotating to landscape (seen once, 0.1.1).**
  Rotated from upright to landscape, the desktop kept the upright width and the rest of the
  screen stayed black; it lasted, unlike a one-frame glitch. Didn't reproduce the next morning
  (several rotations, buffers re-made at the new size within ~30 ms each time). Likely cause:
  the HDR layer (`hdr_swapchain.rs`) is never told where to sit or how to stretch, so a buffer
  from the old size shows unscaled at the top left over the window's black buffer until a frame
  at the new size is presented; something kept that frame from coming (no redraw, a skipped
  frame, or a stale window size). Seen alongside: very short (about one frame) glitches.
  Fix when it can be reproduced: always stretch the layer over the window, and pre-rotate the
  buffers to the screen's native orientation (in landscape today SurfaceFlinger composes the
  layer on the GPU with ROT_90, CLIENT composition: costs battery, may explain the glitches);
  add a rotation stress test checked through logs and dumpsys. While it's open: if it happens,
  save `adb logcat -d` right away (the log rolls over within hours) and note the screen,
  orientation and whether the desktop or Game Mode was in front.
- **Green or grayscale video frames in Chromium/Brave.** Worked around with
  `--disable-gpu-memory-buffer-video-frames`; the root cause is open. The notes give two tests:
  memory pressure, and a Chromium trace.
- **Zero-copy options 2 and 3** (Turnip inside the app; host-allocated AHardwareBuffers). These
  make it more robust if an Adreno driver update breaks today's metadata trick.
- From the Droid Deck review: preload shims (`robust`, `usr2`, `writewatch` for Wine, `kgslid`,
  `net`/`netif`, `pulseguard`) and the AAudio sinks if audio problems show up.
- Small items:
  - The guest overlay never deletes files dropped from the APK.
  - Drop zink-kopper-shim and `LIBGL_ALWAYS_SOFTWARE` once the QPainter path is gone.

## Working rules
- Fix the shared layer instead of adding per-app flags; prove each fix with a test (`~/bin/ld-*`
  tools, frame detectors, replays).
- After any change under `guest/managed`, build and install an APK before the app restarts: on
  every start the app rewrites those files from the installed APK.
