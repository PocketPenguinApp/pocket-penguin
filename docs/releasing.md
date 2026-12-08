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

`make build-docker` produces two APKs:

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

1. Raise `version_name` and `version_code` in `manifest.yaml`; write the changelog file.
2. `make build-docker BUILD_ID=pp-<version>`; sign both APKs.
3. Install the **release** APK on a device and check it starts (setup page, proot, session). Then
   put the debug APK back if you need the device tools (same key and version: `adb install -r`).
4. Commit, tag `pp-v<version>` (e.g. `pp-v0.1.0`), push the tag. Not `v<version>`: upstream's
   tags `v0.1.0` to `v3.x` already use those names, and a clone that fetches both repos would clash.
5. Create the GitHub release for the tag and attach the signed release APK as
   `pocket-penguin-<version>.apk`. This is where IzzyOnDroid takes the APK from.
6. IzzyOnDroid (the F-Droid-compatible repository users add to the F-Droid app) picks up new GitHub
   releases once the app is listed there; its store text comes from
   `fastlane/metadata/android/en-US/` (title, short and full description, changelogs, icon and
   `images/phoneScreenshots/`). F-Droid's main catalogue is the goal after that.

F-Droid's main catalogue builds every app from source on its own servers, so it needs build
recipes for each prebuilt binary the APK ships (proot, the PipeWire libraries and AAudio sink,
`classes.dex`, Turnip, gamescope, the FEX libraries). Steam support would carry the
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
