---
title: Porting to other platforms
description: What it takes to build Local Desktop for an Android ABI other than arm64-v8a, such as x86_64, and which native libraries have to be rebuilt.
---

Local Desktop only ships binaries for **arm64-v8a**. That covers almost every Android phone and tablet sold today. If you want to run it somewhere else, for example an x86_64 Android emulator or a Chromebook, you have to build it from source, and rebuild every native library it bundles.

:::warning
This is an advanced topic, and nobody has done it end to end recently. Prepare to fix cross-compilation issues, and please share what you learn by editing this page.
:::

## What is arm64-only

Local Desktop's own code is Rust and Java, so it builds for any target Rust supports. The problem is everything else in the APK, which is prebuilt for arm64:

| What | Where | How it's built |
|---|---|---|
| PRoot and its loader | `assets/libs/arm64-v8a/libproot.so`, `libproot_loader.so` | `patches/build-proot-android/` |
| libxkbcommon | `assets/libs/arm64-v8a/libxkbcommon.so` | `tools/xkbcommon/build.sh` |
| glib, PipeWire, WirePlumber and their modules | `assets/libs/arm64-v8a/` (see `PIPEWIRE_ASSETS_MANIFEST.txt`) | `tools/audio-stack/build.sh` |
| The PipeWire AAudio sink | `assets/libs/arm64-v8a/` | `scripts/build-pipewire-aaudio-sink.sh` (run by the audio script) |
| The guest's GPU driver and shims | Downloaded after consent, not in the APK | `guest/build-linux-parts.sh` |

`scripts/build-native-libs` builds everything in `assets/libs` (`make native-libs` runs it in a container).

On top of that, `build.rs` links against `./assets/libs/arm64-v8a`, and the Arch Linux root filesystem that the app downloads (`src/core/config.rs`) is the aarch64 one. Both need to change for another architecture. The GPU drivers (Turnip) only make sense on Qualcomm Adreno GPUs anyway, so you can skip them on other platforms: Local Desktop falls back to software rendering.

## Rebuild the libraries

### libproot.so and libproot_loader.so

1. Set `$ANDROID_NDK_HOME` to your Android NDK.
2. In `patches/build-proot-android/config`, change `ARCHS='aarch64'` to your target architecture.
3. In `patches/build-proot-android/make-proot-assets.sh`, change the `assets/libs/arm64-v8a` folder to your target's [ABI folder](https://developer.android.com/ndk/guides/abis) (for example `x86_64`).
4. Build:

   ```bash
   cd patches/build-proot-android/
   ./build.sh
   ```

The script copies and strips `libproot.so` and `libproot_loader.so` into the assets folder for you. On Android, executables inside an APK have to be named `lib*.so`, or the system won't extract them, which is why PRoot is called `libproot.so`.

### libxkbcommon.so

1. In `tools/xkbcommon/build.sh`, change the compiler (`aarch64-linux-android…-clang`), the `cpu_family` and the output folder to your target.
2. Build: `ANDROID_NDK_HOME=… tools/xkbcommon/build.sh`.

The XKB data paths built into the library don't matter: the app points it at the guest's files with `XKB_CONFIG_ROOT` and `XLOCALEDIR` (`src/android/utils/application_context.rs`).

### libwayland.so

Not needed. [Smithay](https://github.com/Smithay/smithay) implements the Wayland server in pure Rust, so there's no `libwayland-server.so` to cross-compile.

## Build Local Desktop

If you unzip a Local Desktop APK, you will find `lib/arm64-v8a/liblocaldesktop.so`. That's where all the Rust code goes: the crate is a `cdylib` that Android's `NativeActivity` loads, and `android_main` is its entry point.

Normally you would build the `.so` with `cargo`, write an `AndroidManifest.xml`, and zip everything into an APK. xbuild does all of that from `manifest.yaml`. Once the libraries above are in `assets/libs/<abi>/`, build with:

```bash
x build --release --format apk --platform android --arch <arch>
```

The APK is in `target/x/release/android/gradle/app/build/outputs/apk/release/app-release.apk`.
