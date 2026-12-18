# Releasing Pocket Penguin

Pocket Penguin is a community fork of [Local Desktop](https://github.com/localdesktop/localdesktop.github.io).
It has its own identity so it can be installed next to upstream and listed in stores without
posing as it.

## Identity

| | |
|---|---|
| Name | Pocket Penguin |
| App ID | `io.github.pocketpenguinapp` (follows the GitHub organization `PocketPenguinApp`) |
| Repository | https://github.com/PocketPenguinApp/pocket-penguin |
| Licence | GPL-3.0, as upstream |

The app ID and the display names live in `manifest.yaml`. Java class names
(`io.github.localdesktop.*`) and the guest's `localdesktop-*` files keep upstream's names on
purpose: Android lets the app ID differ from the code's package, and keeping them makes upstream
merges easy. Anything that must be unique per device follows the app ID: the clipboard provider's
authority (`<app ID>.clipboard`), the data directory, and the paths the app derives from it.

**An app ID can never change once it's published**: a new ID is a new app, and users would have
to move their Linux install by hand (see below).

## Versions

Pocket Penguin has its own version in `manifest.yaml` (`version_name`, `version_code`), because
upstream's `Cargo.toml` version only moves with upstream releases. Stores only offer an update
when `version_code` goes up, so raise both for every release:

    version_code = major * 10000 + minor * 100 + patch      (0.1.0 -> 100, 1.2.3 -> 10203)

Each release also gets `fastlane/metadata/android/en-US/changelogs/<version_code>.txt`
(at most 500 characters).

## Builds

`make build-docker` builds in F-Droid's own build server image, set up as the F-Droid recipe
(`fdroid/metadata/io.github.pocketpenguinapp.yml`) sets it up: the same packages, NDK r27c, Rust
from `rust-toolchain.toml`, Gradle as named by xbuild (`gradle/wrapper/gradle-wrapper.properties`),
and build paths left out of the output. So a release APK built here is byte for byte the one F-Droid
builds from the same commit, apart from the signature: F-Droid then publishes ours (reproducible
builds), and users can move between F-Droid and our builds without reinstalling. Keep the
Dockerfile and the recipe in step. It produces two APKs:

| APK | Path under `target/x/release/android/gradle/app/build/outputs/apk/` | Use |
|---|---|---|
| Debug | `debug/app-debug.apk` | Development. Debuggable, so `run-as` and the device tools in `scripts/device/` work |
| Release | `release/app-release-unsigned.apk` | Publishing. Shrunk by R8, not debuggable |

The release build removes unused code. Every Java class and method the Rust side looks up by name
must be kept in `src/android/proguard-rules.pro` (native methods are kept by Android's default
rules). After adding such a lookup, check the release APK still has it, e.g. with
`dexdump classes.dex`.

## Signing

Both APKs are signed with the same release key, so a debug build and a release build can update
each other and a device never has to uninstall the app (which deletes its Linux install):

    scripts/sign-apk IN.apk OUT.apk

The key never enters the repository. `sign-apk` reads `release.jks` (alias `pocketpenguin`) from
`$PP_SIGNING_DIR` (default `~/.pocketpenguin-signing`) and takes the password from, in order:
`$PP_PASS_CMD` (a command that prints it, e.g. a password manager's CLI), a `password` file next to
the key (discouraged), or a prompt. It runs `apksigner` in the build's Docker image, so no local
Android SDK is needed; on SELinux hosts it mounts only a private temporary copy.

Keep the key and its password backed up somewhere off the build machine. **If the key is lost, no
update can ever be published under this app ID again.**

## Release checklist

1. Raise `version_name` and `version_code` in `manifest.yaml`; write the changelog file. In the
   F-Droid recipe (`fdroid/metadata/io.github.pocketpenguinapp.yml`) set `versionName`,
   `versionCode`, `commit: pp-v<version>`, `CurrentVersion` and `CurrentVersionCode`. If a Linux
   part changed (`guest/parts/`), run `guest/build-linux-parts.sh`, commit the new
   `guest/linux-parts.lock` and run `scripts/publish-linux-parts` before building: the app
   downloads exactly the archives the lock file names.
2. `make build-docker BUILD_ID=pp-<version>` (exactly this ID: the recipe builds with the same one,
   and it is in the APK); sign both APKs. Run `scripts/check-page-size` on the release APK: a
   library aligned to less than 16 KB makes Android show a compatibility dialog at every launch
   (0.1.0 had one: proot's loader).
3. `scripts/check-reproducible <signed release APK> --working-tree`: F-Droid's own build and check,
   run here. It must say REPRODUCIBLE; otherwise F-Droid will refuse the release.
4. Install the **release** APK on a device and check it starts (setup page, proot, session). Then
   put the debug APK back if you need the device tools (same key and version: `adb install -r`).
5. Commit, tag `pp-v<version>` (e.g. `pp-v0.1.0`), push the tag. Not `v<version>`: upstream's
   tags `v0.1.0` to `v3.x` already use those names, and a clone that fetches both repos would clash.
6. Create the GitHub release for the tag and attach the signed release APK as
   `pocket-penguin-<version>.apk`. F-Droid downloads it from there (the recipe's `Binaries:`) to
   compare with its build, so the release must exist before F-Droid builds the tag.
7. Publish the F-Droid repository: `scripts/publish-fdroid-repo` (below).

## The F-Droid repository

Pocket Penguin has its own F-Droid repository at `https://pocketpenguinapp.github.io/fdroid/repo`
(GitHub Pages of `PocketPenguinApp/fdroid`, branch `gh-pages`). Users add it to the F-Droid app with
the fingerprint, so F-Droid can check who signed it:

    https://pocketpenguinapp.github.io/fdroid/repo?fingerprint=D2CA2085B3D0F24C4C5BC386941E429A6A3C3FC6C73CF4A2B2FDCB5792852BA9

`scripts/publish-fdroid-repo` downloads every APK attached to a `pp-v*` GitHub release, adds the
store text (`fastlane/metadata/android/en-US/`) and `fdroid/metadata/io.github.pocketpenguinapp.yml`
(licence, links, anti-features), runs fdroidserver's `fdroid update` and `fdroid signindex` in
Docker (`fdroid/Dockerfile`, a current fdroidserver from PyPI; built on first use) and pushes the
result to `gh-pages`. `--no-push` builds into `target/fdroid-repo` only. Repository settings are in
`fdroid/config.yml`; it holds no secrets.

**The published index is rebuilt from the GitHub release assets alone, so a version with no release
disappears from the repository.** Tagging is not enough: 0.1.1 to 0.1.4 were tagged but never
released, and publishing 0.1.5 left the repository offering only 0.1.0 and 0.1.5. Updating still
works (a higher `versionCode` is all a client needs), but older versions are no longer downloadable
and the archive does not hold them either. Either create the GitHub release for every version worth
keeping, or pass its signed APK with `--apk` when publishing.

The index is signed with its own key, separate from the APK signing key:
`$PP_SIGNING_DIR/fdroid-repo.p12` (alias `pocketpenguin-repo`), password from `$FDROID_PASS_CMD` or
a prompt. Back it up like the release key: **if it's lost, users must remove and re-add the
repository.**

IzzyOnDroid was considered and skipped: its inclusion policy rejects apps whose code was written
with AI assistance, which applies to this fork.

F-Droid's main catalogue (the long-term goal) builds every app from source on its own servers, so every
binary the APK ships needs a build from source. Each has one in this repository: proot
(`patches/build-proot-android`), libxkbcommon (`tools/xkbcommon/build.sh`), and the audio stack
(glib, PipeWire, WirePlumber and the AAudio sink, reproducible; `tools/audio-stack/build.sh`).
`scripts/build-native-libs` runs all three without a container, as F-Droid's recipe does;
`make native-libs` runs it in one. The Java code is compiled by Gradle in every build; the prebuilt
`src/android/dex/classes.dex` serves only the on-device builder (`src/bin/build_apk.rs`), so a
recipe can delete it before building. The Linux-side programs (Turnip, the shims, gamescope, the controller library)
are no longer in the APK: they are downloads after consent (`guest/build-linux-parts.sh`). Steam support would carry the
`NonFreeAdd` and `NonFreeNet` anti-features.

## Moving an existing Linux install to another app ID

For example from upstream Local Desktop (`io.github.localdesktop`) to Pocket Penguin:

    scripts/device/ld-move-install io.github.localdesktop io.github.pocketpenguinapp

Both apps must be debuggable builds and installed; the tool stops them, copies `files/arch` and the
settings on the phone itself, and repoints the symlinks proot stored with absolute paths. The
source app is left untouched. Afterwards: start the new app, reinstall `dbus` from the guest's
pacman cache (its setuid helper can't be read across apps), and grant the new app its Android
permissions (all files access, notifications, notification access, and the keyboard service if
used). Read the comments at the top of the script for details.
