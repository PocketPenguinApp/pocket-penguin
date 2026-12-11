<!--
  This is the SPINE of the generated architecture PDF (see src/bin/build_docs.rs).
  The prose is curated; the code is not. Each snippet directive (the HTML-comment
  lines beginning with "snippet", expanded by build_docs) is replaced at build
  time with the named function pulled fresh from source, so the walkthrough can
  never drift out of sync with the code it describes.

  The order is deliberate: the program is flattened along its call stack rather
  than scanned file-by-file. We start at the one entry point the OS calls,
  android_main, follow the fork into the two backends, then cross over to the two
  ways the APK that contains all of this gets built.
-->

# `android_main` — the one entry point

Local Desktop is an Android [`NativeActivity`](https://developer.android.com/ndk/reference/group/native-activity): there is no Java `main`, no `onCreate` we write. The NDK glue calls a single exported symbol, `android_main`, on a dedicated thread, and everything in this document hangs off that call.

`android_main` does four things in order: wire up logging (to logcat only: the app reports nothing anywhere), capture the Android handles we need later, build the winit event loop, and hand control to it. The last two lines are the whole program in miniature — **Phase 1: Setup** decides *what* we are (installer or desktop), **Phase 2: Run** drives it forever.

<!--snippet file=src/android/main.rs fn=android_main-->

`PolarBearApp::build` is where the fork is decided. It calls `setup`, which returns a *backend* — and the backend it returns is the entire branch this run will take.

<!--snippet file=src/android/app/build.rs fn=build-->

The two backends are the two halves of this chapter. There is no third option: a run is either still *installing the Linux environment* (WebView) or *running the desktop* (Wayland).

<!--snippet file=src/android/app/build.rs enum=PolarBearBackend-->

`setup` is the dispatcher. It first rejects unsupported devices outright, then runs the install pipeline. The crucial design choice is that `setup` **never blocks**: each stage reports whether its work was already done on a previous launch. If every stage was already done, the device is ready and we return the `Wayland` backend immediately. If any stage still has work to do, that work is spawned onto a background thread and we return the `WebView` backend so the main thread is free to render install progress.

<!--snippet file=src/android/proot/setup.rs fn=setup-->

Once a backend exists, Phase 2 takes over. winit calls `resumed` every time the activity becomes visible, and this is the runtime fork that mirrors the setup fork: the WebView backend shows an HTML progress page; the Wayland backend brings up the GPU renderer and launches the desktop.

<!--snippet file=src/android/app/run.rs fn=resumed-->

## The WebView path — first-run installer

This path runs once in a device's life: the first time the app opens, before the Linux environment exists. Almost all of the *work* lives here — downloading a root filesystem, unpacking it, running `pacman`, and writing dozens of config files — but none of it is the product. It exists only to get the device to the point where the Wayland path can take over.

The user sees a local HTML page (`setup-progress.html`) in an Android WebView. The `resumed` arm above points that WebView at the page and passes it a port; the page opens a WebSocket back to the app to receive live progress.

`setup` builds an ordered list of stages and walks it. Each stage is idempotent and returns `None` if its work was already done, or a `JoinHandle` if it spawned work. The orchestration loop runs the first unfinished stage, then chains the rest on a background thread, pushing a percentage to the progress channel as it goes — which is why the main thread stayed free to draw the page.

The stages, in order:

1. `setup_arch_fs` — download and extract the Arch Linux ARM64 root filesystem.
2. `simulate_linux_sysdata_stage` — fabricate the `/proc` and `/sys` files proot can't provide.
3. `install_dependencies` — `pacman -S` the desktop, retrying through a flaky network.
4. `setup_machine_id` — seed the *guest's* `/etc/machine-id` and `/var/lib/dbus/machine-id` for D-Bus clients inside proot.
5. `setup_pipewire_package_lock` — hold the guest PipeWire packages, since audio is served by the Android-side PipeWire (see below).
6. `setup_firefox_config` — pre-seed Firefox prefs so it runs unsandboxed under proot.
7. `setup_fake_bwrap` — replace Bubblewrap with a shim (Android has no user namespaces).
8. `setup_chromium_no_sandbox` — make Chromium/Electron apps launchable without a terminal.
9. `setup_onboard_signal_fix` — wrap the on-screen keyboard around a proot `fstat` quirk.
10. `setup_xfce_wayland` — write the Xfce/labwc session config and HiDPI scaling.
11. `fix_xkb_symlink` — repoint an absolute xkb symlink to a relative one (it's resolved from NDK, not the chroot root).
12. `setup_guest_overlay` — at every start: install the guest files shipped in the APK (scripts and configuration only), write `/etc/resolv.conf`, and download the Linux parts this version pins if the installed ones differ (`parts.rs`): `base` (GPU driver, shims, keyboard bridge) always, `steam` (gamescope, controller library) with "Include Steam". Each archive is checked against its sha256 before it is unpacked; a failure is logged and retried at the next start.

Before any of this, the support check runs Android's `/system/bin/true` under proot: if proot can't start a program on this device, the app shows the unsupported page instead.

The first stage is the heaviest and the most illustrative — note that it is one big retry loop: a corrupt download deletes the archive and starts over rather than failing the install.

<!--snippet file=src/android/proot/setup.rs fn=setup_arch_fs-->

Installing the desktop is the other stage worth reading. `pacman` over a phone's network is unreliable, so `install_dependencies` clears any stale lock and retries up to ten times, streaming each line of pacman output to the progress page, and only gives up — loudly — after the last attempt.

<!--snippet file=src/android/proot/setup.rs fn=install_dependencies-->

Behind the progress page is `WebviewBackend::build`. It binds an ephemeral localhost port, then spins up two threads: one forwards `SetupMessage`s from the install pipeline to the connected browser, the other accepts the browser's WebSocket connection. The port it picked is the one handed to the WebView URL up in `resumed`.

<!--snippet file=src/android/backend/webview.rs fn=build-->

When the pipeline reaches 100%, it asks the user to restart. On the next launch every stage reports "already done", `setup` returns the `Wayland` backend, and the device never visits this path again.

## The Wayland path — the product

This is what Local Desktop *is*: a Wayland compositor running inside the Android NDK, with an Xfce desktop running as its client inside proot, rendered back into the native activity. The `Wayland` arm of `resumed` is its entry point. On every resume it (re)creates the GPU renderer, configures the output to match the Android window, marks the runtime active, draws one frame, and launches the desktop session.

The backend struct is the compositor's live state — the smithay `Compositor`, the winit GPU renderer (dropped on suspend, rebuilt on resume), the input clock, and the touch-gesture bookkeeping that turns finger gestures into pointer events.

<!--snippet file=src/android/backend/wayland/mod.rs struct=WaylandBackend-->

`bind` constructs the winit + smithay GLES renderer against the activity's surface. It returns a `Result` because GPU init can fail (notably on resume races), and `resumed` degrades gracefully when it does.

<!--snippet file=src/android/backend/wayland/winit_backend.rs fn=bind-->

`configure_output` reconciles the compositor with the physical Android window every time the surface changes: it creates or updates the smithay `Output` (mode and transform, with the parent output scale fixed at 1 because rendering uses physical pixels), writes the host geometry and guest UI scale to a file the in-chroot `wlr-randr` script watches, and hands the window size and density scale to `State::set_host_geometry`, which resizes every toplevel to fill the screen. Resize events (rotation, fold/unfold, moving to another display) take the same route from `handle`.

<!--snippet file=src/android/app/run.rs fn=configure_output-->

### Frame loop

A watcher thread wakes the event loop for client requests, and Android's `AChoreographer` vsync clock paces redraws to at most one per display refresh; the loop sleeps when nothing changes. Frame callbacks go out right after a commit when a refresh has passed since the last release, otherwise at the next vsync, so labwc drawing on the CPU keeps its own pace and KWin on the GPU runs at the display's rate. Design and the test that chose it: [frame-loop.md](frame-loop.md).

### Scaling — two kinds of client

The guest scale comes from the density of whichever display the activity is on (`ndk::scale_factor`, `densityDpi / 160`; 2.625 on a 420 dpi phone). Clients use it in one of two ways:

- **Pixel clients** (labwc, Xfce) are configured in window pixels and draw at 1:1. They scale their own UI from the rounded scale in `/tmp/localdesktop-output`.
- **Scale-aware clients** opt in by asking for `wp_fractional_scale_v1` on their surface. The compositor sends them the exact density scale as their preferred scale, configures them in logical units (window size ÷ scale), renders their surface tree scaled up by the same factor, and divides pointer positions and scroll distances by it. Nested KWin (the Plasma Mobile session) is the client this exists for: KWin 6.7's nested backend takes its output scale **only** from this protocol, and ignores `--scale` after the first frame, along with kscreen and `kwinoutputconfig.json`.

`surface_scale` is the single switch: it returns the preferred scale only for surfaces that opted in, so the pixel path is untouched.

<!--snippet file=src/android/backend/wayland/compositor.rs fn=set_host_geometry-->

On a change of window size or density, the preferred scale is sent *before* the configure, because KWin only applies a pending scale when the next configure arrives. Integer scales round-trip exactly. With fractional ones, the logical size is rounded, so the scaled surface can fall up to one pixel short of the window edge.

### Planned — multiple displays

Today one Android activity window is one compositor output, and every toplevel fills it. External displays work in the sense that moving the activity to one (DeX, or a USB-C monitor) is just another resize and density change. A Linux desktop *spanning* the phone and a monitor needs more:

1. **Android side:** one native window per display, the activity's own plus a `Presentation` (or a second activity) on each `DisplayManager` display, each with its own size and density, tracked through `DisplayManager.DisplayListener`.
2. **Compositor:** one host-display record per window (size, density scale, smithay `Output`), with each toplevel assigned to one record. `set_host_geometry` then becomes per display, rendering draws each window's own toplevels, and pointer targeting picks the toplevel on the touched window instead of `get_surface`'s first toplevel. The per-surface scale above already allows different scales per display.
3. **KWin:** the nested backend creates `--output-count` outputs at start, and adds or removes outputs at runtime through `createVirtualOutput` / `removeVirtualOutput`, each one a new or destroyed `xdg_toplevel` on our compositor. A display hot-plugged on Android has to reach that path, for example through a guest helper that requests a virtual output (`zkde_screencast_unstable_v1.stream_virtual_output`, as `krfb-virtualmonitor` does). The compositor then binds the new toplevel to the new display record. KWin's own output layout (kscreen) arranges the monitors.

With the compositor live, `launch` starts the desktop. It guards against double-launch with an atomic flag, clears stale X11 lock files, then runs `startxfce4 --wayland` as the configured user *inside proot* on a background thread. From here, Xfce is a normal Wayland client of our compositor.

<!--snippet file=src/android/proot/launch.rs fn=launch-->

The other half of the product is input. Android delivers events to winit; `window_event` is the per-frame entry. It funnels every raw event through `centralize` (which normalises winit/touch events into our own `CentralizedEvent`, including two-finger-scroll detection) and then `handle` (which feeds them into the smithay compositor and requests redraws). Physical-keyboard events injected by the accessibility service take a parallel route through `user_event` → `centralize_injected_keyboard`.

<!--snippet file=src/android/app/run.rs fn=window_event-->

Audio does not come from the guest. `pipewire_standalone_aaudio` runs PipeWire and WirePlumber as *Android-side* processes, outside proot, from libraries in the APK's `nativeLibraryDir` (built from source with `make audio-stack`). It talks to the device through AAudio and publishes its sockets (including PipeWire-Pulse at `/tmp/pulse/native`) into the guest's `/tmp`, so guest clients find them through the `PIPEWIRE_RUNTIME_DIR` and `PULSE_SERVER` exported by the launch command. Every daemon's environment is assembled in one place:

<!--snippet file=src/android/backend/pipewire_standalone_aaudio.rs fn=apply_wireplumber_env-->

**Known issue — WirePlumber's D-Bus support (fix belongs in `apply_wireplumber_env`).** The bundled WirePlumber (built from source by `tools/audio-stack/build.sh`, for the unused prefix `/opt/pocket-penguin-audio`) runs outside the guest, so the guest machine-id that `setup_machine_id` seeds never applies to it. With no `DBUS_SESSION_BUS_ADDRESS` in its environment, it tries to autolaunch a bus, finds no machine-id, fails, and skips the optional `support.dbus` component and everything that depends on it (`support.portal-permissionstore`, `script.client.access-portal`, and device reservation). Playback is unaffected, but the logs fill with warnings, and portal-mediated access will not work. The stage list above is **not** the place to fix this. The fix belongs on the Android side, in this module:

- **Preferred:** have `prepare_wireplumber_share` write a `wireplumber.conf.d/` drop-in that disables `support.dbus` in the `main` profile. Nothing on the Android side needs a bus.
- **Alternative:** once the guest session starts a session bus at a known path (for example under the guest `/tmp`), export `DBUS_SESSION_BUS_ADDRESS=unix:path=<ARCH_FS_ROOT>/tmp/…` from `apply_wireplumber_env`. `resumed` spawns WirePlumber right after `launch()`, so the two race and there is no guarantee the guest bus exists yet. This option needs explicit ordering or a WirePlumber restart, and is only worth it if portal integration is wanted.

### Consent: what the app may download

Pocket Penguin downloads nothing before the user answers the consent screen (`ConsentActivity`, in the settings process). While `choices_answered` is unset in the settings, `setup` returns the setup page without running any stage, and every resume brings the screen up (`utils::consent`). "Download and set up" (or "Continue" on an install from before the screen existed) stores the choices and restarts the desktop's process; "Not now" and Back close the app, which asks again next time. The two buttons are the same size, and every optional choice starts off.

| Choice | Default | Where it's enforced |
|---|---|---|
| Linux itself (base system, desktop packages) | asked | `proot::setup` runs no stage before the answer |
| Linux updates: off, manual, automatic | off | `localdesktop-update daemon` reads `updates=` |
| Steam and x86 games (Steam client, FEX, Steam's runtimes) | off | `localdesktop-allowed steam` in `localdesktop-steam`, `localdesktop-steam-install` and `localdesktop-fex-update` |
| Android notifications on the desktop | off | `NotificationBridgeService` disabled until turned on |

The screen also asks for **Appearance**: follow Android (the default), light or dark. `Appearance` (Java) keeps the setting in `files/appearance` (read fresh by both processes; SharedPreferences are cached per process) and writes what it comes to, `light` or `dark`, to `/etc/localdesktop/appearance` in the guest: at session start, whenever Android's configuration changes (its dark theme), and when the setting changes. `localdesktop-appearance watch plasma|xfce`, started by each session, applies that file at once and reads it again every 30 minutes (a change while the desktop runs shows at the next check or the next start): Plasma's color scheme, Plasma theme and icon theme, or Xfce's GTK and icon themes, plus the GTK `color-scheme` and `gtk-theme` GSettings either way.

The settings show the same choices (`ConsentChoices`). The desktop reads them at start (`utils::settings` → `core::config::Choices`) and writes `/etc/localdesktop/choices` in the guest before each session (`proot::launch`); a missing file allows nothing. "Restore defaults" in the settings doesn't touch them. This follows F-Droid's inclusion policy: no executable downloads without explicit, opt-in consent that is as easy to decline as to accept.

### Two-way notification bridge

A notification raised on the Linux desktop shows up in Android's shade, an Android notification shows up on the desktop, and dismissing one on either side dismisses it on both. Freedesktop notifications live on the guest's D-Bus session bus inside proot, and Android's live in the app process outside it. They meet at a Unix socket in the guest's `/tmp`, which is a plain directory both sides can reach.

- **Guest agent:** `/usr/local/bin/localdesktop-notify-bridge` starts inside each session's bus (Plasma's session script, Xfce's session init) and owns the socket, `/tmp/localdesktop-notify.sock`. Its header documents the messages, which are JSON, one per line. It watches `Notify` calls and their replies as a D-Bus *monitor*, so the desktop's own notification server keeps working, and it listens for `NotificationClosed` and `ActionInvoked`.
- **Android side:** all in Java, with no native code. `NotificationBridge` connects to the socket, retrying while there's no session, and posts Linux notifications on a "Linux desktop" channel. `NotificationBridgeService`, a `NotificationListenerService`, sends Android's notifications to the desktop. It ships disabled (`enabled: false` in manifest.yaml), so the app isn't even listed under Android's notification access until the user turns "Show Android notifications on the desktop" on, on the consent screen or in the settings (`ConsentChoices`); that enables the service and opens Android's page to grant access. Without it, only Linux to Android works.

Which event does what:

| Event | Result |
|---|---|
| Dismissed, or closed by its program, on Linux (`NotificationClosed` 2 or 3) | Its Android copy is cancelled |
| A Linux popup times out (`NotificationClosed` 1) | Its Android copy stays: it may still be in the desktop's history |
| A Linux copy dismissed on Android (its delete intent, via `SessionService`) | `CloseNotification` on Linux |
| An Android copy dismissed on Linux (`NotificationClosed` 2) | `cancelNotification` on Android |
| An Android notification removed on Android | `CloseNotification` on Linux |
| An Android copy clicked on Linux | Its content intent is sent |
| A Linux copy tapped on Android | The app opens |

Loops are avoided at both ends: the service skips this app's own notifications, and the agent marks what it posts with an `x-localdesktop-origin` hint and ignores those when it sees them. The service also skips what the user can't dismiss (media, running services), group summaries and notifications marked secret.

When the session ends, its copies on Android are cancelled, and the agent closes Android's copies if the app goes away. Only contents cross the socket, never commands, and each side treats the other's messages as untrusted. `guest/tools/notify-bridge-test.py` tests the agent on any PC.

Known limits: icons don't cross yet, so every copy on Android uses the app's own icon, and only the default action crosses. A Linux notification that leaves the desktop's history without a `NotificationClosed` keeps its copy on Android.

### Guest sleep in the background

When the desktop has been out of view for the delay in the settings ("Sleep after (minutes)", 2 by default, 0 for never), with nothing keeping it busy, the app pauses the whole guest. Out of view means the app's window is hidden and no external display shows the desktop. Every program stops where it is, nothing closes, and everything carries on the moment the desktop is back in view. The wake-up happens in `resumed`, before anything is drawn, and takes a few milliseconds. The rules are in `src/core/sleep.rs` and the pausing is in `src/android/app/guest_sleep.rs`.

What keeps the guest awake, with the delay counted from when the last of these ended:

- **Sound.** The AAudio sink notes audible samples (above about −80 dBFS, so a paused player's silent stream doesn't count) and touches `files/audio-active` about once a second while they arrive. Sound in the last 30 seconds counts as playing.
- **Network transfers.** The app's own traffic (`TrafficStats` for its uid, which includes the guest's) above 32 KiB/s is a download or upload in progress.
- **Package updates.** pacman's lock, `/var/lib/pacman/db.lck`, exists.

How the guest is paused: proot traces every guest process, so a `SIGSTOP` sent to one is undone at once, because proot resumes it. Stopping proot alone isn't enough either. Its seccomp filter lets most system calls through, so a busy program keeps running. So proot is stopped first, and then every guest thread gets a `SIGURG` (`tgkill`, per thread, since a process-directed signal reaches one thread only). A traced thread that receives a signal waits for its tracer, and with proot stopped it waits until the guest wakes. Waking is `SIGCONT` to proot, which then delivers the `SIGURG`s. They're ignored by default, and unlike `SIGSTOP` they don't make a shell report a stopped job. Measured on the test phone: the guest at rest uses about 20% of a core awake, and asleep both the guest and the app's own processes use none.

Limits: while asleep, network connections can time out (an SSH session, Steam reconnects on wake), and Linux notifications arrive only once it wakes. A program with its own `SIGURG` handler sees one stray signal on wake.

### Guest updates

The guest is Arch Linux ARM, which has no security-only channel and doesn't support partial upgrades, so every update is a full `pacman -Syu`. First setup runs one, and after that `/usr/local/bin/localdesktop-update` keeps the guest current:

- `daemon` starts with each session (Plasma's session script, Xfce's session init) and follows the user's choice under "Linux updates" (consent screen or settings, handed over as `updates=` in `/etc/localdesktop/choices`). **Off** (the default): it exits at once and nothing is checked. **Manual**: ten minutes in, and then about once a day, it runs `check`; when updates are waiting it posts a desktop notification, which the bridge also shows on Android, and tapping it on the desktop runs `apply`. **Automatic**: the same checks, and it runs `apply` itself when updates are waiting. Either way it skips the check while Game Mode runs.
- `check` syncs a scratch copy of the package databases (`/var/lib/localdesktop-update/db`, next to the live local database), so a check never leaves the system half-updated. It records how many updates are waiting and which security-relevant packages are among them.
- `apply` (also the "Update Linux" launcher entry) runs the full update with a progress bar, and refuses while Game Mode runs. Our gamescope stays held. The app's PipeWire hold is lifted for the run, as first setup does, and any hold of the user's own is kept. The mirror list for the run puts the user's servers first, then every other Arch Linux ARM mirror ranked by how fast it answers. pacman moves to the next server for a file that fails, so one stalled mirror (the `mirror.archlinuxarm.org` redirector, often) doesn't fail the update. A run that still fails while downloading is retried up to three times, and pacman's cache keeps what already arrived. Output goes to `/var/log/localdesktop-update.log`. After every pacman transaction, the hook `localdesktop-cache-trim.hook` deletes cached packages that aren't the installed version, so the cache doesn't grow by gigabytes (partial downloads stay for a retry).

At each app start, before anything runs in the guest, setup empties the guest's `/tmp` (also its `/dev/shm`) as a Linux restart would, since here it lives on disk; it is skipped if a proot of an earlier start still runs. It also removes any empty entry in pacman's installed-package database, which makes every transaction fail with "duplicated database entry". Once, it deletes the `.proot-meta-file.*` files older PRoot builds left next to files, which caused those entries (stamp `/etc/localdesktop/proot-meta-removed`).

The state (last check, what's waiting, last update and its result) is JSON in `/var/lib/localdesktop-update/state.json`, which the app's settings screen shows under "Linux updates". `guest/tools/update-test.py` tests the config rewrite, mirror fallbacks, parsing and progress on any PC.

That is the whole runtime loop: resume → bind renderer → configure output → launch desktop → translate input → render, suspend tears the renderer down, and the next resume rebuilds it. Everything below this line is about producing the `.apk` that ships all of the above.

# `xbuild` — the cross-compiling build path

The shipped APK is built with [`xbuild`](https://github.com/rust-mobile/xbuild), vendored and patched under `patches/xbuild/` (the patches add Android-*host* support — building on-device in Termux — plus AGP/KGP compatibility). This is the path the desktop pipeline and `scripts/build-termux.sh` use; the canonical invocation is one line:

<!--snippet file=src/bin/build_apk.rs lines=1-1-->

(For reference, that single command is `x build --release --platform android --arch arm64 --format apk`.)

The CLI is a `clap` subcommand enum. `Build` flattens straight into `BuildEnv::new` followed by `command::build`; `Run`, `Test`, and `Lldb` are the same build step plus a device action, which is why they all share `BuildArgs`.

<!--snippet file=patches/xbuild/xbuild/src/main.rs fn=run-->

`command::build` is the engine. It runs as three tasks: fetch any precompiled artifacts, build the Rust crate for each target arch (note `--lib` — for Android we build the `cdylib`, not a binary), then package the result into the requested format. For our platform that final step constructs an `Apk` from the freshly built `lib*.so`. The head of the function shows the shape:

<!--snippet file=patches/xbuild/xbuild/src/command/build.rs fn=build-->

The packaging `xbuild` does here is the same job the next chapter does standalone — which is the point of having both.

# `build_apk` — the no-cross-compile build path

On an arm64 device there is nothing to cross-compile, so the project ships its own APK builder and makes it the default binary (`default-run = "build_apk"` in `Cargo.toml`). A bare `cargo run` on-device builds, packages, and signs the APK with no `xbuild`, no Gradle, and no Android Studio — it is a self-contained reimplementation of the packaging half of the previous chapter.

The whole thing is `apk::build`. It parses `manifest.yaml`, synthesises a complete `AndroidManifest` (filling in sane defaults for SDK levels, the launcher activity, the `android.app.lib_name` meta-data that points Android at our `cdylib`, and the `MAIN`/`LAUNCHER` intent filter), runs `cargo build --lib` to produce the `.so`, then assembles the APK: resources and icon, declared assets, the native library for the host arch, and the prebuilt `classes.dex` — finishing with a signing pass.

<!--snippet file=src/bin/build_apk.rs fn=build-->

The packaging primitives it leans on are small and worth knowing by name:

- `Apk::add_res` compiles `resources.arsc`, scales the icon to every density, and serialises the binary `AndroidManifest.xml`.
- `Apk::add_lib` drops the `cdylib` into `lib/<abi>/`.
- `Apk::finish` closes the zip and hands it to the RSA/SHA-256 `Signer`.

`add_res` is the most involved — it is where the human-readable `manifest.yaml` becomes the binary resource table Android actually reads:

<!--snippet file=src/bin/build_apk.rs fn=add_res-->

Both build paths converge on the same artifact — a signed APK whose `cdylib` exports the `android_main` we started this document with. The call stack closes on itself.
