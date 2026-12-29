# Platforms: choosing the distribution and the desktop

**Status: design, nothing implemented.** This document is the architecture for letting the user
pick which Linux distribution and which desktop Pocket Penguin installs, instead of always
Arch Linux ARM with Xfce or Plasma Mobile, and for letting the app take the name and icon of the
pair they chose. It names every place in the tree that assumes Arch today, the model that
replaces those assumptions, and an order of work where each step is testable on a phone before
the next one starts.

It deliberately separates three things the request mixes together: **what the rootfs is** (the
distribution), **what the session is** (the desktop), and **what the pair is called** (the
identity). Only the first two change behaviour; the third is presentation.

## 1. What is actually choosable

The app needs an **aarch64 root filesystem archive** it can unpack into its own data directory and
run under PRoot. That is a much narrower requirement than "a distribution exists". The archive the
app uses now is a `proot-distro` release asset
(`core::config::ARCH_FS_ARCHIVE`), and that same release carries sibling archives for several
other distributions:

```
adelie  alpine  archlinux  artix  chimera  debian-trixie  deepin  fedora
manjaro  opensuse  pardus  rocky  ubuntu-plucky  void          (all -aarch64-pd-v4.29.0.tar.xz)
```

So of the six distributions in the request:

| Asked for | Verdict | Why |
|---|---|---|
| **Arch** | Have it | Current default. |
| **Ubuntu** | Straightforward | `ubuntu-plucky-aarch64` rootfs exists; apt; full arm64 archive. |
| **Fedora** | Straightforward | `fedora-aarch64` rootfs exists; dnf; full aarch64 repos. |
| **Alpine** | Possible, but expensive | Rootfs exists, but Alpine is **musl**. Every Linux-side binary we build (Turnip, the LD_PRELOAD shims, the keyboard bridge, libfakeinput, gamescope) is glibc today and has to be built a second time. Treat as its own phase. |
| **Mint** | Not as itself | Linux Mint publishes **no ARM64 image** — the main edition has been 64-bit x86 only since Mint 20, and the ARM64 LMDE builds are unofficial third-party ports. What we can offer is Ubuntu (or Debian) **with Cinnamon and the Mint themes**, which is Mint-flavoured, not Mint. |
| **Pop!\_OS** | Only an approximation | System76 does publish ARM64 **ISO images** (24.04 and 26.04 LTS), but an ISO is not a rootfs we can unpack, and whether `apt.pop-os.org` carries arm64 builds of the COSMIC packages has to be checked before promising it. Fallback is the same shape as Mint: Ubuntu + COSMIC from Ubuntu's own archive. |

And of the five "desktop environments" in the request, two are not desktops:

| Asked for | What it really is | How it fits |
|---|---|---|
| **KDE** | Plasma Desktop | A session. Realistic: KWin already nests on our compositor for Plasma Mobile. |
| **KDE Mobile** | Plasma Mobile | A session. Already shipped. |
| **GNOME** | GNOME Shell | A session, and the hardest one — see §2. |
| **Nura** (ex-postmarketOS) | A *distribution* (Alpine-based), not a desktop | Belongs on the distribution axis; its desktop is Plasma Mobile or Phosh. There is no generic Nura rootfs archive: it ships device images. Practically this is "Alpine + the pmaports repository + a mobile session". |
| **SteamOS** | A *distribution* (Arch-based), whose "desktop" is the gamescope session | We already run that session: Game Mode is gamescope nested in KWin with Steam's Big Picture UI ([game-mode.md](game-mode.md)). So "Arch + SteamOS" is a session choice we have, not a new rootfs — and it must not be *called* SteamOS (§7). |

**Consequence for the model:** the axes are *distribution* and *session*, and some of the things
in the request are a choice on one axis that implies a choice on the other. The registry below
encodes that rather than fighting it.

## 2. Session feasibility, which drives the order of work

Sessions differ in how they reach a screen, and that is what decides whether they can work at all
under PRoot on our compositor. Three tiers:

- **Tier A — a nested Wayland compositor, a plain client of ours.** KWin (Plasma Desktop, Plasma
  Mobile), gamescope. Proven: this is what we run today, GPU-composited, at ~100 fps.
- **Tier B — an X11 or wlroots-hosted desktop inside labwc.** Xfce (today), MATE, LXQt, and
  Cinnamon, whose Wayland support is still young, so it arrives as rootful Xwayland under labwc.
  Mechanically the same as Xfce's path, so it is mostly a package set and a session script.
- **Tier C — needs a seat and a login session.** GNOME and COSMIC. `gnome-session` and the
  `gnome-settings-daemon` components talk to **systemd-logind**, and there is no PID 1 inside
  PRoot. Distributions that use **elogind** (Alpine, and therefore Nura) are the realistic home for
  GNOME, or we validate `dbus-run-session gnome-shell --nested --wayland` with the session-manager
  pieces stubbed out. **This needs a throwaway spike before it is promised to anyone** (the
  `spike` workflow), and the answer may be "GNOME only on Alpine".

So the cheap, high-value sessions are Plasma Desktop (Tier A, we already have KWin) and Cinnamon
(Tier B, Xfce's path). GNOME is a research item, not a checklist item, and COSMIC follows whatever
GNOME teaches us about seats.

## 3. The model

Three tables and one resolved value, all in `src/core/` so they are unit-testable on a PC (as
`core::color`, `core::sleep` and `core::linux_parts` already are):

```rust
// src/core/platform.rs  (new)

/// What the rootfs is: where it comes from, and how packages are managed in it.
pub struct Base {
    pub id: &'static str,            // "arch", "ubuntu", "fedora", "alpine"  (also the directory name)
    pub name: &'static str,          // "Arch Linux ARM"
    pub rootfs_url: &'static str,    // one archive, pinned
    pub rootfs_sha256: &'static str, // the Arch archive is unchecked today; new ones are checked
    pub libc: Libc,                  // Glibc | Musl   -> which Linux parts apply
    pub packages: PackageKind,       // Pacman | Apt | Dnf | Apk
    pub capabilities: Capabilities,  // steam: bool, aur-style extras, ...
}

/// What the desktop is.
pub struct Session {
    pub id: &'static str,            // "xfce", "plasma", "plasma-mobile", "cinnamon", "game", "gnome"
    pub name: &'static str,          // "Plasma Mobile"
    pub hosting: Hosting,            // Nested | LabwcHosted | Gamescope
    pub native_touch: bool,          // the default for `input.native_touch`
    pub appearance: &'static str,    // the argument for `localdesktop-appearance` (plasma|xfce|gnome)
}

/// The package set and commands for one (base, session) pair.
pub struct PackageSet {
    pub base: &'static str,
    pub session: &'static str,
    pub install: &'static [&'static str], // package names, in that distro's naming
    pub check: &'static [&'static str],   // what must be present for "already installed"
    pub launch: &'static str,             // the session entry point in the guest
}

/// What the user sees once both axes are chosen.
pub struct Identity {
    pub label: &'static str,         // "Kubuntu", "Fedora KDE", "Steam Deck-style session"
    pub icon: IconId,                // which launcher alias / notification icon
    pub attribution: &'static str,   // the line the About screen must show, see §7
}

pub struct Platform {                // resolved, what the rest of the app consumes
    pub base: &'static Base,
    pub session: &'static Session,
    pub packages: &'static PackageSet,
    pub identity: Identity,
}

pub fn resolve(base_id: &str, session_id: &str) -> Option<Platform>;
pub fn bases() -> &'static [Base];
pub fn sessions_for(base_id: &str) -> Vec<&'static Session>;   // not every pair exists
```

`resolve` is the one entry point. Unknown or unsupported pairs fall back to the installed
platform, never to a guess, and the pair list is what the consent screen renders: the UI never
hard-codes a distribution name.

### The pairing table (the "familiar name" the request asks for)

Identity is a lookup with a default, not a rule engine:

| Base | Session | Shown as | Note |
|---|---|---|---|
| Ubuntu | Plasma Desktop | **Kubuntu** | Ubuntu's own flavour name. |
| Ubuntu | Plasma Mobile | Kubuntu (mobile) | No official flavour; "mobile" is ours. |
| Ubuntu | Xfce | **Xubuntu** | |
| Ubuntu | Cinnamon | Ubuntu Cinnamon | The *official* flavour name. **Not** "Mint". |
| Ubuntu | GNOME | **Ubuntu** | GNOME is Ubuntu's own desktop. |
| Debian | any | Debian + \<session\> | Debian doesn't rename per desktop. |
| Fedora | GNOME | **Fedora Workstation** | |
| Fedora | Plasma Desktop | **Fedora KDE** | An official edition since F41. |
| Arch | Xfce / Plasma / Plasma Mobile | **Arch Linux ARM** | Arch doesn't rename per desktop. |
| Arch | gamescope + Steam | Game Mode (Steam Deck-style) | **Never "SteamOS"**, §7. |
| Alpine | Plasma Mobile / Phosh | Alpine (mobile) | "Nura" only if we actually add its repository. |
| anything | anything unlisted | "\<Distribution\> + \<Session\>" | The default; no invented names. |

The table lives next to the registry with the sources for each name in comments, because a wrong
"familiar name" is worse than no name.

### Where the choice is stored

| Thing | Where | Why there |
|---|---|---|
| Chosen base + session | `files/platform` (one `base session` line), **not** SharedPreferences | Same reason as `files/appearance`: SharedPreferences are cached per process, and the settings process must be able to tell the desktop process what changed. `Appearance.java` is the pattern to copy. |
| Which root belongs to which platform | `files/roots/<base>/etc/localdesktop/platform` inside each rootfs | Survives the app's own settings being cleared, and lets a rootfs be identified after a move. |
| Everything derived (commands, packages) | Nothing stored | Derived from the registry at every start, so an app update can fix a package list. The user's `/etc/localdesktop/localdesktop.toml` still overrides, exactly as now. |

## 4. What assumes Arch today

Every one of these is a change. Grouped by how hard it is.

**Paths and naming (mechanical, large diff, no behaviour change):**

| Place | Assumption |
|---|---|
| `core::config::init_arch_fs_root` / `arch_fs_root()` | Root is `<files>/arch`, single, global `OnceLock`. ~190 call sites across 14 files. |
| `ArchProcess` (`android/proot/process.rs`) | Type name, and `proot -r <arch_fs_root>`. |
| `ClipboardProvider.java:23`, `ConsentActivity.java:40`, `SettingsActivity.java:198`, `Appearance.java:74` | Java joins `"arch/..."` onto `getFilesDir()` by hand. |
| `guest/build-turnip.sh`, `guest/pkgbuilds/build.sh` | `run-as $PKG ... files/arch$STAGE`. |

Rename to `guest_root()` / `GuestProcess`, resolved per install from `files/platform`. **The
on-disk path for an existing Arch install must stay `files/arch`**: PRoot bakes absolute host
paths into the filesystem (`link2symlink`), which is why `scripts/device/ld-move-install` exists
and why §6 keeps that path forever for installs that already have it.

**Package-manager-shaped logic (needs a per-base backend):**

| Place | Assumption |
|---|---|
| `config::default_check` / `default_install` / `default_launch` | `pacman -Q …`, `pacman -Syu … xfce4 …`, `startxfce4-localdesktop`. |
| `setup::install_dependencies` | pacman retry loop, `rm -f /var/lib/pacman/db.lck`. |
| `setup::release_pipewire_package_lock` | rewrites `IgnorePkg` in `/etc/pacman.conf`. |
| `setup::setup_account_files` | installs a **libalpm hook**. |
| `setup::tidy_guest_files` / `repair_pacman_db`, `core::guest_tidy` | repairs `var/lib/pacman/local`. |
| `app/guest_sleep.rs` | "updating" = `var/lib/pacman/db.lck` exists. |
| `guest/managed/.../localdesktop-update` | pacman throughout: scratch DB sync, `-Syu`, IgnorePkg holds, mirror ranking. |
| `guest/managed/.../localdesktop-packages` | `pacman -U`, `.PKGINFO`, `vercmp`, IgnorePkg. |
| `guest/managed/.../localdesktop-cache-trim.hook`, `localdesktop-lsof.hook` | libalpm hooks. |
| `guest/managed/.../localdesktop-install-plasma-mobile` | `pacman -Syu` a KDE package list, then rewrites `localdesktop.toml`. |

**Session-shaped logic (needs a per-session backend):**

`setup::setup_xfce_wayland` (xfconf XML, `startxfce4-localdesktop`, autostart entries),
`startplasmamobile-localdesktop`, `localdesktop-kde-look`, `localdesktop-appearance apply
plasma|xfce`, `localdesktop-fonts`, `setup_firefox_config` / `setup_chromium_no_sandbox` /
`setup_fake_bwrap` / `setup_onboard_signal_fix` (distro-specific library paths), `fix_xkb_symlink`.

**Binaries built for Arch glibc (the real cost):**

`guest/linux-parts.lock` pins exactly two archives, `base` and `steam`, and
`core::linux_parts::wanted` selects them by the consent choices alone. `base` is Turnip in
`/opt/turnip-kgsl` plus the shims and the keyboard bridge; `steam` includes **a pacman package**
(`guest/pkgbuilds/gamescope`) installed by `localdesktop-packages`. So:

- `/opt/turnip-kgsl` is a self-contained Mesa tree and is *likely* portable to any glibc
  distribution — **to be verified**, not assumed.
- The shims are small C files compiled in the guest; building them per libc is cheap.
- gamescope as a `.pkg.tar.zst` is Arch-only. Steam on a non-Arch base needs either a `.deb`/`.rpm`
  or a self-contained build — which is why `Base::capabilities.steam` exists and why "Include
  Steam" is greyed out with a reason on bases that can't do it yet.

## 5. Changes, module by module

### 5.1 Rust

| Module | Change |
|---|---|
| `src/core/platform.rs` | **New.** The registry, `resolve`, the identity table. Pure data + pure functions, unit-tested on a PC. |
| `src/core/packages.rs` | **New.** `PackageKind` → the commands for install / query / full upgrade / lock-file path / cache trim. One place that knows `pacman` from `apt` from `dnf` from `apk`. |
| `src/core/config.rs` | `arch_fs_root()` → `guest_root()`; `CommandConfig` defaults come from the registry instead of the three `default_*()` functions; `Choices` gains `base` and `session`; `LocalConfig` gains `platform: Platform`. |
| `src/core/linux_parts.rs` | Part names become scoped: `base-glibc`, `base-musl`, `steam-arch`. `wanted()` takes the platform as well as the choices. Lock-file format gains the scope field; the parser already rejects malformed lines, keep that. |
| `src/android/proot/setup.rs` | The biggest change. The stage list (1659 lines, 13 stages) becomes a list of `Stage { name, applies_to: fn(&Platform) -> bool, run }`, so pacman-only stages simply don't run on apt bases. Arch-specific bodies move to `proot/distro/arch.rs`, with `distro/apt.rs`, `distro/dnf.rs`, `distro/apk.rs` beside them. |
| `src/android/proot/process.rs` | `ArchProcess` → `GuestProcess`, root from the platform. |
| `src/android/proot/parts.rs` | Select parts by platform scope; unchanged otherwise. |
| `src/android/proot/launch.rs` | `write_choices` also writes the platform to `/etc/localdesktop/platform` for the guest scripts. |
| `src/android/app/guest_sleep.rs` | "package manager busy" via `core::packages`, not the pacman lock path. |
| `src/android/utils/settings.rs` | Read `base`/`session`; keep them out of "Restore defaults", like the consent answers. |
| `src/android/identity.rs` | **New.** Swaps the enabled launcher alias and the notification icon (§7). |

### 5.2 Guest side

One new script carries the whole abstraction:

```
localdesktop-pkg  install <pkg…> | installed <pkg…> | upgrade | busy | trim-cache | hold <pkg…>
```

with a backend per package manager, chosen from `/etc/localdesktop/platform`. Then
`localdesktop-update` keeps its daemon, its state file, its notifications and its Game Mode guard,
and loses every direct pacman call; `localdesktop-packages` becomes "install the local packages
this platform shipped" or a no-op; the libalpm hooks become per-backend equivalents (apt has
`DPkg::Post-Invoke`, dnf has plugins) and simply don't exist where there is no equivalent.

Session scripts get a directory instead of two special cases:
`guest/managed/usr/local/libexec/sessions/{xfce,plasma,plasma-mobile,cinnamon,game}`, each
exporting the same contract (environment, GPU env via the existing
`localdesktop-gpu-env.sh`, the notify bridge, `localdesktop-appearance watch <session>`, the
update daemon). `localdesktop-install-plasma-mobile` disappears into the generic installer.

### 5.3 Build and manifest

- `manifest.yaml` gains `activity-alias` entries (one per identity) — which xbuild's manifest model
  doesn't support, so `patches/xbuild` and the `AndroidManifest` structs in `src/bin/build_apk.rs`
  both need the element.
- `build_apk.rs::add_res` scales **one** icon into `@mipmap/icon`. It needs N named icons
  (`@mipmap/icon_kubuntu`, …) across the five densities. `Scaler` already does the scaling; the
  change is the resource table and the manifest references.
- Both build paths (xbuild and the on-device `build_apk`) must produce identical results, and the
  F-Droid recipe must keep building reproducibly — new icon assets are fine, new *downloads* are
  not.

## 6. Several installs, one active: disk, switching, and migration

**Decided (2026-12-23): several rootfs installs may coexist, and the user chooses which one starts.**
This reverses the 2026-12-22 decision below, on the user's instruction: being able to keep an Arch
install and a Fedora install side by side is worth the storage, not least for troubleshooting a new
base without betting a working desktop on it. Deleting is still offered, but it is now one of two
answers rather than the price of switching.

> Superseded (2026-12-22): *one rootfs install at a time. Each is 2–8 GB on a phone, so holding two
> is a lot of storage for a convenience, and every extra root is another thing to keep repaired
> across guest updates.* The storage cost is real and is now the user's call to make, stated in the
> dialog with the phone's actual free space (`StatFs`, which can be measured honestly — unlike a
> rootfs's size, which `du` misreports through PRoot's link2symlink store). The repair concern is
> answered by the per-root overlay digest: an idle install is brought back up to date by the ordinary
> setup stages when it is next started.

- **One root per base, at that base's own directory.** Arch's is the bare `arch`; a base added later
  gets `roots/<id>`. Each base keeps its own directory name so a half-removed install can never be
  mistaken for a different one, and a registry test asserts no two bases share a directory.
- **`files/platform` names the active one**, not the set of installed ones. What is installed is read
  from the filesystem — a base is installed when its root's `usr` directory exists — because a marker
  can name a root that a failed switch removed, and a preference can be stale
  (`proot::switch::installed_bases`, mirrored in `BootChoiceActivity`).
- **Each install keeps its own session.** The desktop chosen inside Fedora is in Fedora's own
  `localdesktop.toml`, so a trip through Arch and back does not reset it
  (`proot::switch::session_in_root`). For the same reason `platform::for_start` reads **the active
  root's** config, not Arch's: reading the wrong one would hand Fedora the desktop someone chose in
  Arch.
- **The boot menu** (`BootChoiceActivity`) appears only when two or more installs exist, and the
  comparison to avoid is GRUB: a bootloader list assumes a keyboard and a countdown, both wrong on a
  folded phone in one hand. Full-width rows of at least 72dp, name first and detail under it, the
  last-used install marked, no timeout, and a "start this one from now on" tick that silences it
  (`boot_choice_skip`). It writes an ordinary `keep` request and restarts the desktop process, so the
  screen holds no privilege of its own and can delete nothing.
- **Starting is gated, not raced.** When the menu has a question, setup returns the same waiting page
  the consent screen uses; otherwise the app would download and launch one install while the user was
  choosing another. `platform_chosen_now` stops the menu reappearing on the restart that applies the
  answer — without it the menu raises itself for ever.
- **Switching to another distribution offers both operations in one dialog**, with "Keep both" as the
  plain positive button and the deletion in the neutral slot behind **a second dialog** that names
  only what is destroyed. One tap is not enough for something with no undo.
- **Deleting**, when that is the answer chosen, is **built (2026-12-23) and untested on a phone**, in
  three parts, because the destructive step must survive being killed half way:
    1. `core::switch::decide` turns a request plus what is installed into `Nothing`,
       `ChangeSession`, `Activate`, `AddBase` or `ReplaceBase`, and refuses anything it does not
       recognise — an unknown id, a pair with no package set, a request made when nothing is
       installed. **Only the literal word `replace` deletes**; a missing, truncated or garbled mode
       word keeps the install. Fourteen tests in `scripts/test-core` cover those refusals, because
       they are what stands between a corrupt file and a deleted rootfs.
    2. `android::proot::switch::take_request` consumes the request at startup and **renames** the old
       root to `.deleting-<leaf>-<nonce>`. That is atomic and instant: from the moment it returns,
       nothing believes the old install exists, even if the process dies immediately after. A delete
       in place could leave a half-emptied tree that still looks installed. A failed rename destroys
       nothing and the existing install keeps running.
    3. The setup stage `previous install` (step 0) does the `remove_dir_all`, before the new rootfs
       is fetched — so the work has a name on the progress page instead of a silent hang, and the
       storage is free when the download needs it. It runs on every start, which is what finishes a
       delete that was interrupted; only names `switch::doomed_name` produced are ever removed.
- **The request is a file** (`files/switch-request`), written by rename from the settings process and
  read by the desktop process. Not a preference: those are cached per process, and deleting a
  multi-gigabyte rootfs on a stale read is the failure that rule exists to prevent.
- **Changing only the session** keeps the rootfs: the session is the guest's `launch` command plus
  that session's package set, so it never implies a reinstall. Implemented as
  `switch::rewrite_launch`, which edits the active `launch` line in the guest's `localdesktop.toml`
  and leaves the commented alternative alone — that file outranks every other record of the session,
  so a marker disagreeing with it would simply be ignored. It refuses to write when there is no
  active `launch` line, since writing would drop the setting rather than change it.
- **Free space is quoted; a rootfs's size never is.** `StatFs` on the app's files directory is an
  honest number and goes in the dialog, because "each install takes a few GB" is only actionable
  beside how much room is left. A rootfs's own size is not quoted anywhere: `du` from the host side
  misreports it through PRoot's `link2symlink` store, so that figure would be invented or wrong.
- **Removing** a root is the only place the app deletes a user's Linux, and it is the same confirmed
  action as a switch, minus the install that follows.
- **Existing installs migrate silently:** if `files/arch/usr` exists and `files/platform` doesn't,
  the platform is `arch` plus the session implied by the guest's `localdesktop.toml`
  (`platform::for_start`). Nothing moves, nothing re-downloads, and a user who never opens the new
  screen sees no change. **Verified on the device on 2026-12-22.**

## 7. Name and icon: mechanism and limits

Android **cannot** change an installed app's `android:label` or `android:icon` at runtime. What can
change is which launcher entry is enabled, so:

- Ship one `<activity-alias>` per identity, every one targeting the existing `NativeActivity`, each
  with its own `android:label` and `android:icon`, and exactly one enabled. The real activity gives
  up `MAIN`/`LAUNCHER` (otherwise there are two icons). Switching is
  `PackageManager.setComponentEnabledSetting`, which the settings process already does for
  `NotificationBridgeService`, including the lesson from that work: **only write the state when it
  actually changed**.
- **Costs to tell the user in the UI, before they switch:** the launcher drops and re-adds the
  entry, so a home-screen icon loses its place and has to be added again, and anything pinned to
  the old alias (shortcuts, widgets, a Samsung DeX layout) breaks. App info / Settings keeps
  showing "Pocket Penguin", because that is the application label.
- The foreground-service notification icon can change at runtime (`setSmallIcon`), so it should
  follow the identity too; that is `SessionService`'s only change.
- Default stays **Tux + "Pocket Penguin"**, and the identity switch is opt-in, as the request says.

**Trademark and licensing — decided (2026-12-22): our own marks only.** Distribution logos are
trademarks and are mostly *not* under a licence that allows redistribution in a third-party app
(Ubuntu's Circle of Friends, the Fedora logo, the Steam logo, the Arch logo). We publish through
F-Droid, which ships both the APK and a repository page. So:

- **Names, yes** — as accurate, nominative text ("Kubuntu", "Fedora KDE"), never implying
  endorsement, with "Pocket Penguin" kept in About and in the application label.
- **Logos, no** — the APK ships only our own Tux-family marks, one per identity, distinguished by
  colour and motif. No distribution's logo is bundled, at any size, in the app or on the repository
  page.
- A user who wants their distribution's real logo supplies the image themselves (§7.1), on their own
  device. We redistribute nothing.
- **Never** present the gamescope session as "SteamOS", or an Ubuntu + Cinnamon install as "Linux
  Mint": neither claim is true, and both are trademarks of projects we'd be misrepresenting.

### 7.1 A typed name and a user's own image

Presets are one thing; "let the user type a name and pick a picture" is another, and Android splits
them apart:

| Want | Possible? | Mechanism |
|---|---|---|
| Pick one of the identities we shipped | **Yes** | `activity-alias`, as above. A real launcher entry, survives reboots, updates and launcher changes. |
| Type any name, use any image, as the **app's own** launcher entry | **No** | `android:label` and `android:icon` are compiled resources. There is no runtime API to set either, for the application or for an alias; `PackageManager` can only enable and disable components that already exist in the manifest. |
| Type any name, use any image, as a **home-screen shortcut** | **Yes, with caveats** | `ShortcutManager.requestPinShortcut` (API 26+) takes an arbitrary label and an arbitrary bitmap (`Icon.createWithAdaptiveBitmap`) and asks the launcher to pin it. It launches straight into the desktop. |
| Custom icon on the session notification | **Yes** | `Notification.Builder.setSmallIcon(Icon)` accepts a bitmap-backed `Icon`, so `SessionService` can carry it too. |

The pinned-shortcut caveats, all of which must be in the UI copy rather than discovered:

- It needs the user to confirm the pin, once, in the launcher's own dialog.
- `isRequestPinShortcutSupported()` can be false (some launchers, and anything below API 26 — our
  `min_sdk_version` is 24), in which case the option has to be hidden, not failed.
- It is an **extra** entry: the app's own icon still exists in the drawer unless the shipped aliases
  are all disabled, and disabling every launcher entry leaves the app reachable only through the
  pinned shortcut and Android's App info page. If that is offered at all, it needs a loud warning
  and a way back.
- Deleting the shortcut doesn't tell us, so the app can't keep its own state in step with it.

**The image picker is the easy part:** `ACTION_OPEN_DOCUMENT` needs no storage permission, and the
bitmap is scaled and stored in `files/identity-icon.png`. The hard part is that it doesn't belong on
the consent screen.

### 7.2 Where each of these goes

The consent screen has one job — a clear, honest, easy-to-decline answer to "what may this app
download", which is also what F-Droid's inclusion policy asks of it. A file picker and a text field
in the middle of that is scope creep on the one screen that must not grow confusing. So:

- **Consent screen, last section before the buttons:** "Name and icon", one compact control with the
  shipped identities — **Pocket Penguin (Tux)** selected by default, plus the identity for the pair
  just chosen ("Show as Kubuntu"). One tap, no dialogs, no pickers. This is exactly what was asked
  for and it is cheap: `ConsentChoices` already builds its sections in order, so it is one more
  `heading` + `radios` call.
- **Settings, "Name and icon":** the same presets, plus the typed name and the chosen image, plus
  the pinned-shortcut flow and its warnings. Room to explain, and the user is past first run.

### 7.3 A side benefit worth noting

A user supplying their own image is the cleanest answer to the trademark problem above. We ship only
our own Tux-family marks; anyone who wants their distribution's real logo on their own home screen
can put it there themselves, with no redistribution of a trademarked logo by us.

## 8. The consent screen and the settings

The first-run screen is already the right place: `proot::setup` runs **no stage** until
`choices_answered`, so the platform choice lands before the first 500 MB download — exactly the
property we need. Changes:

- A **Linux** section above the existing ones: distribution, then the sessions that distribution
  offers (`sessions_for`), then a live line showing the resolved identity ("Ubuntu + Plasma
  Desktop — **Kubuntu**") and, optionally, the matching icon.
- Each choice shows its download size and what it can and can't do (for example "Steam needs Arch
  for now").
- `ConsentChoices` is shared with the settings, so the settings get the same control, plus the
  installed-roots list, the switch warning, and the identity toggle.
- Existing installs keep seeing "your choices" + Continue; the platform shown is the migrated one
  and changing it is an explicit action, never a side effect of opening the screen.

## 9. Order of work

Each phase ends with something installable and testable on the phone.

| Phase | Work | Done when |
|---|---|---|
| **1. De-Arch the code, change nothing** ✅ | `core::platform` + `core::packages` with **only** Arch/Xfce/Plasma Mobile registered; `guest_root()`; stage applicability; commands from the registry; Java paths via one helper; migration of the existing install. | **Done 2026-12-22.** The phone's existing install behaved exactly as before, `files/platform` says `arch plasma-mobile`, no re-download, GPU path intact, 33 unit tests pass. |
| **2. Ubuntu, end to end** ⬅ next | `ubuntu-plucky` with apt: rootfs fetch with a checked sha256, the apt backend in the guest (`localdesktop-pkg`), Xfce and Plasma package sets, the update daemon on apt, **Turnip portability to Ubuntu's glibc verified first**. Plus the consent-screen pickers, so the choice can actually be made, and the confirmed destructive switch (§6). | A clean install of **Xubuntu** and **Kubuntu** reaches a GPU-composited desktop with sound and the Android keyboard. |
| **3. Sessions on an installed base** | Plasma Desktop (Tier A) and Cinnamon (Tier B) as first-class sessions; session scripts directory; `localdesktop-appearance` for GTK-only sessions. | Switching session on one base works without reinstalling the base. |
| **4. Identity** | activity-aliases, per-identity Tux marks, build-path support, the switch warning, notification icon. | Icon and launcher name follow the chosen pair, and switching back to Tux + "Pocket Penguin" works. |
| **5. Fedora** | dnf backend; Fedora Workstation blocked on the GNOME spike, Fedora KDE not blocked. | A clean **Fedora KDE** install works. |
| **6. Alpine / Nura, and Steam beyond Arch** | musl rebuild of every Linux part; `Base::capabilities`; gamescope as a `.deb`. | Alpine + Plasma Mobile works; "Include Steam" is correct on every base it offers. |
| **Spike (parallel, any time)** | Can GNOME Shell run nested under PRoot without logind? | A yes/no with evidence, before GNOME appears in any list. |

**Not planned, and the screen should say so plainly:** Linux Mint and Pop!\_OS as themselves. We
can offer Ubuntu + Cinnamon and Ubuntu + COSMIC, named as Ubuntu flavours.

## 10. Risks

- **Scope.** This touches setup, packaging, every guest script, the build system and the store
  identity at once. Phase 1 exists precisely so the risky refactor is proved against an unchanged
  product before any second distribution is added.
- **The GPU stack is the project's value, and it is Arch-shaped today.** If `/opt/turnip-kgsl`
  turns out not to be portable across glibc distributions, Phase 2 grows a per-base Turnip build
  and the publishing work that comes with it. Verify early, in Phase 2's first hour.
- **Support surface.** Every (base, session) pair is a thing that can break on its own. The pair
  list should start short and only grow when a pair has actually been run on a phone; an untested
  pair must not be offered.
- **F-Droid.** New per-base downloads must stay built-from-source with pinned checksums, inside the
  existing consent wording, or the main-catalogue work in the roadmap regresses.
- **Phantom process limit.** Heavier sessions (Plasma Desktop, GNOME) use *more* processes than
  Plasma Mobile, so the child-process restriction bites harder. The warning work already in flight
  covers it, but the session list should say which sessions are heavier.

## 11. Could the choice be made at install time?

Short answer: **not in the Android sense — Android installs are silent and have no options screen —
but two of the three things people mean by "at install time" are available, and one of them we
already get for free.**

Android has no mechanism for asking the user anything while an APK installs: no install wizard, no
parameters, no post-install prompt. Google Play's "install-time delivery" is a *packaging* term for
feature modules in an App Bundle, needs Play as the installer (a side-loaded or F-Droid-installed
app reports `APP_NOT_OWNED` and cannot fetch modules at all), and is not a user choice in any case.
F-Droid serves one APK per `applicationId` per version; its support for several APKs covers
different ABIs by version code, and Gradle flavours of one application ID can't be installed side
by side or picked by the user. So "ask during installation" is off the table everywhere we publish.

That leaves three readings:

**(a) "Before anything is downloaded" — we already have this, and it is the strongest version.**
The APK is 8.1 MB and contains **no Linux at all**: the rootfs, the desktop packages and our own
Linux parts are all downloaded after the consent screen is answered, and `proot::setup` runs no
stage until then. A choice made on first run therefore happens before a single byte of distribution
is fetched. Functionally that *is* choosing at install time — the user installs an empty shell and
then says what to put in it. The only thing it doesn't give is a distinct name and icon from the
moment of install, and a distinct entry in the repository.

**(b) "One published build per platform" — possible, and the only true install-time choice.**
Separate editions (`io.github.pocketpenguinapp.kubuntu`, `…​.fedorakde`, …), each a normal app with
its own label and icon, listed separately in our F-Droid repository. The user picks the edition they
install. The code is identical: once `core::platform` exists, an edition is a **build-time default**
(a `PP_PLATFORM=ubuntu+plasma` constant selecting the registry entry, plus the package name, label
and icon in `manifest.yaml`, which the build already reads from there rather than hard-coding).
That part is a day's work. The costs are not in the code:

| Cost | Detail |
|---|---|
| Release work multiplies by N | Every edition needs its own build, signing, 16 KB check, reproducible-build verification (`scripts/check-reproducible`), GitHub release asset (the F-Droid recipe's `Binaries:` points at it) and repository publish. One release currently takes about an hour. |
| Identifiers multiply | The application ID appears in `manifest.yaml`, the clipboard provider's authority, `fdroid/metadata/<id>.yml` with its `AllowedAPKSigningKeys`, the fastlane metadata tree, `scripts/publish-fdroid-repo`, the device tools' `LD_PKG`, and the F-Droid recipe. All already parameterised, but each edition is a full set. |
| No shared Linux install | PRoot bakes absolute host paths (`/data/data/<package>/files/arch`) into the filesystem, so each edition's rootfs is its own 2–8 GB copy, private to that app. Moving one across is the `scripts/device/ld-move-install` job — 558,371 entries and 4,348 symlinks relinked, which we have done exactly once. Trying a second distribution means a second full download. |
| F-Droid's main catalogue | N separate apps, each needing its own inclusion review, rather than one. Our own repository has no such limit. |
| Switching is a reinstall | Changing your mind means installing a different app and downloading everything again. |

What it buys: a real name and icon from the first launch, with no `activity-alias` juggling and no
home-screen icon being dropped and re-added (§7), and a visible "Kubuntu for Android" entry in the
repository.

**(c) A middle path: one app, pre-picked by the link you installed from.** The repository website is
ours, so it can carry per-edition links (`…/fdroid/?platform=ubuntu+plasma`, or a
`pocketpenguin://platform/ubuntu+plasma` deep link) that open the consent screen with that pair
already selected and the edition name shown. One build, one install, one rootfs, and the
discoverability of named editions. The icon still changes through the alias mechanism, after the
user opts in.

**Decided: (a).** One APK, with the distribution and the desktop chosen on the consent screen, as
designed in §3–§9. Per-platform edition builds (b) are **not planned**; the design doesn't foreclose
them, but they multiply the release work and give every edition its own unshareable 2–8 GB rootfs,
for nothing the consent screen can't do. (c) stays available as a cheap convenience later.

The one consequence of a single APK is that the name and icon must change the only way one package
can change them — the `activity-alias` mechanism in §7, with its cost of the launcher dropping and
re-adding the entry. That is a UI wording problem, not a blocker.

## 12. The third axis: what the device can run

§1–§11 model two axes, base × session, and treat every phone as equivalent. A second test device
(2026-12-28) showed that assumption failing three ways in one morning, all with the same shape:
**state an established install already satisfies, a fresh install has to derive.** The first device
had satisfied all three years ago, so none of them were visible there.

| What broke | Why only a new phone could show it |
|---|---|
| `target not found: index-fm` | An existing install answers the check command, so the install command never runs and a package dropped from the repositories is never queried. |
| Picked Plasma Mobile, got Xfce | The launch command came from `CommandConfig`'s compiled-in default (Arch + Xfce). A guest config with an explicit `launch` line hides it; a fresh root has no config at all. |
| Desktop killed in a loop | Android's phantom-process limit is a *device* prerequisite. A phone where it was lifted once never shows it again. |

And one the registry cannot express at all: **Plasma Mobile does not work without a GPU.** On that
device Turnip refuses the Adreno generation outright (`device (chip_id = …, gpu_id = …) is
unsupported`), and KWin then starts, accepts clients on its own socket, logs only "The used
windowing system requires compositing", and presents nothing — forever. Xfce on the same phone, same
session, same software rendering, draws a full desktop. A plain Qt client run inside KWin stayed
invisible too, which rules out the shell and puts it in KWin's nested software path.

### 12.1 Sessions declare what they need

A session is not just packages and a launch command; it has requirements:

```rust
pub struct Needs {
    pub gpu: GpuNeed,   // Accelerated | Optional
}
```

(`Needs`, not `Requires`: that name already belongs to the enum saying which guests a managed file
applies to. This one is about hardware.)

`GpuNeed::Accelerated` for both Plasma Mobile sets, `Optional` for Xfce. One piece of data then
drives three things that are currently guesses: the picker does not offer a session this phone
cannot run, the install path does not commit to one, and the UI can say *why* in a sentence instead
of leaving a user at a black screen. `builds_on` already names the foundation to land on.

### 12.2 Capability is probed, never inferred

Twice now a healthy-looking check has preceded a dark screen: `libdisplay-info` resolving said
nothing about the driver working, and the driver loading said nothing about it accepting the GPU.
So the verdict comes from asking the driver — `vulkaninfo` under the session's own preloads, which
`localdesktop-gpu-env.sh` now does — and is cached per (device, driver build, guest Mesa version),
invalidated when any of those change. It belongs in `files/device.json`, published to the UI the way
`platforms.json` publishes `present`, so the consent screen explains itself before the install rather
than after it.

### 12.3 The fallback chain needs a presentation signal, not a timer

The chain KWin → labwc → Xfce triggers on **exit**. The failure above never exits, so nothing ever
falls back: liveness is the wrong signal. The only component that knows the truth is the app's own
compositor — whether any client has committed a buffer to the output. A one-way latch
(`first_frame_seen`) is the signal.

A flat timeout on that latch is **wrong**, and would be a worse bug than the one it fixes: a desktop
can legitimately show nothing for a long stretch on startup, especially a first start with cold
caches, and killing it then would make a working session look broken. So the watchdog is
progress-aware and self-calibrating:

- **A generous floor**, longer for the first start of a session than for later ones.
- **Extend on progress**: new processes appearing, or the session log growing, means it is still
  coming up. A session that is working is never interrupted, however slow.
- **Fall back only on silence**: no frame *and* no progress for a stretch. That is the shape of
  "alive but presenting nothing", which is what we actually saw.
- **Record time-to-first-frame** per (base, session) in `device.json` and set later thresholds from
  it. The device teaches the app its own normal, which is the only device-agnostic way to tell slow
  from stuck.

### 12.4 Adding a desktop stays data, not code

A new session should be one `PackageSet` plus one guest launcher honouring a contract — start the
compositor, exec the session, log to `/tmp/<session>-session.log`, exit non-zero on failure, respect
`LOCALDESKTOP_GPU` — with no Rust or Java change. Three things still stand in the way, in the order
they should be fixed:

1. **Session truth per install.** Non-Arch roots carry no `localdesktop.toml`, so the session lives
   only in the marker and `rewrite_launch` has nothing to rewrite. One rule: the marker is truth, a
   config `launch` line is a user override, every root gets both.
2. **Launch from the registry** (fixed 2026-12-28). Wherever a compiled-in default stands in for a
   decision, the decision is eventually lost — this is the same class as the package commands.
3. **Name rot across the matrix.** `scripts/device/check-packages` asks a guest's own repositories
   for every name in this file; it should cover the full base × session matrix, not just the
   installed pair.
