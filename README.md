# Pocket Penguin

[![F-Droid repository](https://img.shields.io/badge/F--Droid-Pocket_Penguin_repository-1976D2?style=for-the-badge&logo=f-droid&logoColor=white)](https://pocketpenguinapp.github.io/fdroid/)

**Install with F-Droid:** add this repository in the [F-Droid](https://f-droid.org/) app, then
install Pocket Penguin from it (details under [Install](#install)):

```
https://pocketpenguinapp.github.io/fdroid/repo?fingerprint=D2CA2085B3D0F24C4C5BC386941E429A6A3C3FC6C73CF4A2B2FDCB5792852BA9
```

Pocket Penguin runs a full Linux desktop on your Android phone, with no root needed: a rootless
mobile Linux desktop container with Plasma Mobile on the GPU, sound, clipboard sharing, and Steam
games through FEX.

> **Credit:** Pocket Penguin is a community fork of [Local Desktop](https://github.com/localdesktop/localdesktop.github.io),
> and all credit for the original app goes to the Local Desktop developers. This fork adds Plasma
> Mobile on the GPU (Turnip on KGSL, Zink, zero-copy buffers), a hybrid frame loop, guest sleep,
> and Steam with FEX in a Game Mode session. It isn't endorsed by or affiliated with the Local
> Desktop project. Current goals and open work: [ROADMAP.md](ROADMAP.md). Frame loop design and
> test results: [docs/frame-loop.md](docs/frame-loop.md).
>
> The rest of this README, and the manuals and file names that say "Local Desktop", come from
> upstream and still apply.

## Install

Pocket Penguin is distributed through its own **F-Droid** repository. In the
[F-Droid](https://f-droid.org/) app, add this repository (open the link on the phone, or copy it
into Settings → Repositories), then install Pocket Penguin from it; F-Droid keeps it updated:

    https://pocketpenguinapp.github.io/fdroid/repo?fingerprint=D2CA2085B3D0F24C4C5BC386941E429A6A3C3FC6C73CF4A2B2FDCB5792852BA9

The fingerprint lets F-Droid check the repository really is this project's. Only 64-bit ARM
devices are supported. F-Droid's main catalogue is the long-term goal, once its servers can build
every bundled component from source. You can also build the APK yourself (see
[Getting Started](#getting-started)).

> **⚠️ One Android setting, on Android 12 and later.** Android closes the background programs of
> apps that run more than 32 of them, and the Linux desktop needs about 40: without this setting
> Android closes the desktop a few minutes in, or as soon as you switch to another app — the app
> stays alive, the desktop inside it does not. Android has no per-app exemption, so the limit goes
> off for the whole phone, in one of these ways:
>
> - **With Shizuku, one tap in the app** (optional, never required). With
>   [Shizuku](https://apt.izzysoft.de/fdroid/index/apk/moe.shizuku.privileged.api) installed from
>   F-Droid's IzzyOnDroid repository and running, Pocket Penguin's consent screen and its settings
>   page turn the limit off themselves, and check it again every time the desktop starts.
> - **Android 14 and later, by hand:** turn on Developer options (Settings → About phone → tap
>   Build number seven times), then turn on **"Disable child process restrictions"**.
> - **Android 12, 12L and 13, from a computer:**
>   `adb shell settings put global settings_enable_monitor_phantom_procs false` — on Android 12.0,
>   which has no such flag, `adb shell device_config put activity_manager max_phantom_processes 2147483647`.
>
> Android has been seen to turn it back on by itself after a restart, so if the desktop closes on
> its own, check this first. [docs/phantom-processes.md](docs/phantom-processes.md) records what
> Android is doing and what the app does about it.

Pocket Penguin is a separate app from upstream Local Desktop and can be installed next to it. To
bring an existing Local Desktop Linux install across, see
[docs/releasing.md](docs/releasing.md#moving-an-existing-linux-install-to-another-app-id).

**Note**: It is expected that you already have a usable desktop experience, i.e., a large enough display (tablet or DEX), a physical keyboard, and optionally a mouse/trackpad. **Local Desktop aims to bridge the gap between the two platforms, not trying to "simulate" the desktop experience by introducing inconvenient interactions**.

## How it works

1. An Arch Linux ARM64 filesystem is set up inside the app's internal storage.
2. Proot mounts the filesystem and provides a chroot-like environment.
3. A minimal built-in Wayland compositor runs in Android NDK.
4. An Xfce Wayland session launches inside the chroot and renders back to the Android native activity.

![POC](./gh-pages/static/img/proof-of-concept.png)
_Proof of Concept: A Pixel Tablet running the XFCE desktop environment inside a Proot-based ARM64 Linux. No configuration is required; just install and go._

## Getting Started

### On a computer, from the command line (recommended)

The simplest way: one command builds everything inside Docker, so the only things you need are
**git**, **make**, **Docker** and **adb** (to install). Tested on x86-64 Linux; macOS and Windows
(WSL) should work the same way but haven't been tried.

```bash
git clone https://github.com/PocketPenguinApp/pocket-penguin.git
cd pocket-penguin
make build-docker
```

The first build downloads the Android SDK, Gradle and Rust into the image and takes a while; later
builds reuse them and take about two minutes. It produces two APKs under
`target/x/release/android/gradle/app/build/outputs/apk/`:

| APK | What it's for |
|---|---|
| `debug/app-debug.apk` | Ready to install. Signed with a debug key made on your first build and kept in `.signing/` (not in git), so later builds install over it without losing the app's Linux install. Debuggable, so the tools in `scripts/device/` work. |
| `release/app-release-unsigned.apk` | Smaller and not debuggable, but must be signed before Android installs it (below). |

Install with USB debugging on, keeping the phone unlocked to accept the prompt:

```bash
adb install -r target/x/release/android/gradle/app/build/outputs/apk/debug/app-debug.apk
```

To sign the release APK, make a key once (`keytool` comes with any Java JDK) and keep it, and its
password, safe: an installed app only accepts updates signed with the same key.

```bash
mkdir -p ~/.pocketpenguin-signing
keytool -genkeypair -keystore ~/.pocketpenguin-signing/release.jks -storetype PKCS12 \
  -alias pocketpenguin -keyalg RSA -keysize 4096 -validity 36500 -dname "CN=Pocket Penguin"
scripts/sign-apk target/x/release/android/gradle/app/build/outputs/apk/release/app-release-unsigned.apk \
  pocket-penguin.apk
```

`sign-apk` asks for the password, or takes it from `$PP_PASS_CMD`, a command that prints it (for
example a password manager's CLI). Versions, signing and the release steps are in
[docs/releasing.md](docs/releasing.md).

### On a computer, without Docker

Building natively is faster for repeated builds and needed to debug with Visual Studio Code or compile for other targets (like x64 Android).
Along with Rust, please make sure you have these components installed:

```
brew install llvm lld gradle@8
```

Then install our local version of xbuild:

```bash
cargo install --path patches/xbuild/xbuild --force
x build --release --platform android --arch arm64 --format apk
```

Alternatively, trigger the default build task by pressing `Ctrl+Shift+B`.

You can find the output APK in:

```bash
target/x/release/android/gradle/app/build/outputs/apk/debug/app-debug.apk
```

### On the phone, in Termux

You can also build the APK directly on your Android device. This is simple because no cross-compilation is needed. However, we only ship prebuilt libs for arm64, so this option only works on ARM64.

For Termux, there are two supported approaches:

1. **Simple build (no `xbuild`)**

   Install Rust:

   ```
   pkg i rust
   ```

   Then run:

   ```bash
   cargo run
   ```

   This uses the built-in Rust APK builder and writes `localdesktop.apk` in the project root.

2. **`xbuild`-based build**

   This matches the desktop cross-build pipeline more closely and is better for repeated APK builds:

   ```bash
   bash scripts/build-termux.sh
   ```

   This script installs the required Termux packages, bootstraps the patched `xbuild` toolchain, downloads the Android SDK build-tools, and writes the APK to `target/x/release/android/localdesktop.apk`.

For the simple `cargo run` flow, you can install the APK with `termux-open localdesktop.apk`, but in some cases you may need to `mv localdesktop.apk ~/storage/downloads` and install it from there. Make sure you have run `termux-setup-storage` before moving it outside Termux.

## How to develop

### Termux

We recommend the following setup, but feel free to use your own favorite tools for development:

```
pkg install helix helix-grammars rust-analyzer
```

A wonderful thing about developing directly on Android is that an agent like [Codex on Termux](https://github.com/DioNanos/codex-termux) can **test the code for you** by running unit tests, reading the output, understanding what went wrong, and trying again. In my experience, this is not possible when cross-developing on other operating systems, so you have to run the tests yourself.

![Developing on Android](./gh-pages/static/img/dev-from-android.webp)


### Linux/Mac/Windows

Recommended setup:

- **IDE**: Visual Studio Code

- **Extensions**:

  - [Rust Analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
  - Local Desktop Dev, the project's own extension in [`vscode-extension/`](./vscode-extension)
  - [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb) 1.11.4 or newer

- **Instructions**:

  1. Open Visual Studio Code.
  2. Press <kbd>F5</kbd> (the `Local Desktop: Debug on Android` configuration). This will:
     - Build the Rust code into an APK.
     - Install the APK on the selected device (USB or Wi‑Fi), and launch the app with LLDB attached.
     - Mirror the app's stdout/stderr into the Debug Console.

![It is easy to debug](./gh-pages/static/img/debugable.webp)

> **Tip**: You can debug the app on either a physical device or a virtual device.

For more instructions on how to work on this project, please visit the [Developer Manual](https://localdesktop.github.io/docs/developer/understanding-the-architecture).

## Guest files shipped in the APK

`guest/` holds files the app installs into the Arch rootfs at every start (`setup_guest_overlay` in `src/android/proot/setup.rs`):

- `guest/managed/`: rewritten whenever they differ from the APK's copy, so app updates reach them: the Plasma Mobile session scripts, the sources of the `LD_PRELOAD` shims (`usr/local/src`) and `localdesktop-install-plasma-mobile`, which installs the KDE package set and switches the session to Plasma Mobile.
- `guest/seed/`: written only when missing, so user edits stick: KDE look, Plasma Mobile and labwc settings, Brave's flags.
- Linux parts, downloaded after consent rather than shipped (so the APK carries no prebuilt Linux binaries): `base` has Mesa Turnip built with the KGSL backend (the Adreno Vulkan driver behind Zink, `/opt/turnip-kgsl`), the shims and the keyboard bridge; `steam` (only with "Include Steam") has our gamescope package and the controller library. The build scripts fill `guest/parts/` (gitignored); `guest/build-linux-parts.sh` packs it reproducibly and pins each archive's sha256 in `guest/linux-parts.lock`, which the app is built with; `scripts/publish-linux-parts` uploads new archives. The app installs a part when the pinned one differs from the installed one (`src/android/proot/parts.rs`).
- `guest/tools/`: test programs that are not shipped (see `scripts/device/README.md`).

`guest/build-overlay.sh` packs these into `assets/` and runs as part of `make build` and `make build-docker`. `BUILD_ID=<name>` labels a build; the label lands in `/etc/localdesktop/build-id`. After editing a shim's source, `guest/build-shims.sh` rebuilds the `.so` files with the guest's own compiler over adb, then `guest/build-linux-parts.sh` repacks them. To try edited guest files on a device without a rebuild, create `/etc/localdesktop/dev-keep-managed` so the app leaves the managed files alone, and delete it afterwards.

`kgsl-syncobj.so` emulates DRM sync objects on the KGSL GPU so KWin and Chromium-based apps use explicit sync (`wp_linux_drm_syncobj`) for the GPU buffers they exchange; `/etc/localdesktop/explicit-sync` turns it off or changes which programs are told a new enough kernel version.

`guest/managed/etc/{brave,chromium}/policies/managed/` sets the Chromium policy that hides the "unsupported command-line flag: --no-sandbox" bar: Chromium-based browsers need `--no-sandbox` under proot (no user namespaces or setuid sandbox helper), so the bar would show on every start. Chromium reads every file in those folders as a policy, so keep only JSON there.

The app also writes `/etc/resolv.conf` at every start from Android's active network (create `/etc/localdesktop/keep-resolv-conf` to manage it yourself).

## Credits

- The app icon is Tux by Larry Ewing (lewing@isc.tamu.edu), created with The GIMP.
- The proot performance patches (`patches/build-proot-android/patches/`), the KGSL render node setup in `src/android/proot/process.rs` and the guest's KGSL DRM shim follow [DroidDeck](https://github.com/Droid-Deck/DroidDeck) (GPL-3.0), much of whose proot work was ported from WinNative.
