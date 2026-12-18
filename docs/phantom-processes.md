# Android's child-process limit

Android 12 and later count the processes an app forks ("phantom processes") and kill them. A Linux
desktop is about 40 processes, the limit is 32, so this one platform setting decides whether a
session lives. This note records what the platform does, what Pocket Penguin may do about it without
root, and how the app applies the setting when the user has Shizuku.

The mechanism below is read from AOSP; DroidDeck's
[`docs/development/phantom-processes.md`](https://github.com/Droid-Deck/DroidDeck/blob/main/docs/development/phantom-processes.md)
documents the same code paths with line references, and FluxLinux's `PhantomProcessFixer.kt` is the
other prior art for applying the setting from inside the app. Both are credited rather than copied.

## What the platform does

Discovery is a **cgroup scan, not a parent-child relation**: for every app process the platform
knows, it reads that process's `cgroup.procs` and treats every pid in it that is not a known app
process as a phantom of that app. Two kill paths follow from it:

1. **Count trim** — when the device-wide number of phantom processes passes
   `MAX_PHANTOM_PROCESSES` (default 32), the surplus is killed, least-important app first.
2. **Backgrounded CPU group kill** — every five minutes the platform measures each app's CPU use;
   for an app at HOME importance or lower, a phantom over its threshold is killed *together with its
   phantom siblings and the app process itself*. This is the one that ends a session with no error
   in the guest log: the app dies with the desktop.

A foreground app is exempt from path 2, which is why sessions survive while the user watches and die
after switching away.

## What cannot work, and why

| Idea | Why it fails |
|---|---|
| `setsid()`, double fork, orphaning the parent | Cgroup membership is inherited at fork; only writing another cgroup's `cgroup.procs` leaves it, and the app uid may not. The scan still finds the pids. |
| A separate `:process` service for the guest | The scan covers *every* app process, so the tree is simply counted against that service instead. |
| Fork from an app zygote (the platform's own blind spot) | `android.os.AppZygote` is `@hide` and blocked by hidden-API enforcement. |
| Detach the guest from the app's tree | The session deliberately keeps the tree under a subreaper so double-forked clients are reparented inside the session; detaching leaves nothing to reap them. |
| A per-app exemption | Android has none. |

So the only lever is the platform setting itself, which is why every project in this space ends up
asking the user for one manual step or applying it with shell privileges.

## The levers, per Android version

| Android | Lever | Who may write it | Covers |
|---|---|---|---|
| ≤ 11 (SDK ≤ 30) | — | — | No limit exists |
| 12.0 (SDK 31) | `device_config put activity_manager max_phantom_processes <n>` | shell/root | Count trim only; the CPU group kill has no gate at all on 12.0 |
| 12L+ (SDK 32+) | `settings put global settings_enable_monitor_phantom_procs false` | shell/root (`WRITE_SECURE_SETTINGS`) | Both kill paths, and from 12L also the periodic cgroup scan |
| 14+ (SDK 34+) | Developer options → **Disable child process restrictions** | the user, by hand | Same flag, via the UI |

`FeatureFlagUtils` reads `Settings.Global` **first** and only then the
`persist.sys.fflag.override.…` system property. Two consequences the app depends on:

- A `Settings.Global` value is authoritative: it overrides whatever the Developer-options toggle
  left in the property, including when Android flips that property back on (seen repeatedly on the
  test device, which is why the old advice was "check the toggle first").
- `Settings.Global` is **readable by any app**, while the property is not. Writing the flag there is
  therefore also the only way the app can ever *show* the user that the limit is off.

## What Pocket Penguin does

Three appliers, tried in order, and a fourth path that is always available:

1. **Its own permission**, if the user turned on the upkeep choice (see "Keeping it fixed"): the app
   writes the one key itself, with Shizuku stopped, uninstalled or never installed.
2. **Shizuku** — if the Shizuku server is running and has granted Pocket Penguin permission, the app
   runs the version-appropriate command as uid 2000 and reads the value back. One tap, no computer.
3. **Root** — if `su` exists, the same commands through it. Untested here (no rooted device), kept
   deliberately trivial: the same command list, a different launcher.
4. **Manual** — the Developer-options toggle (14+) or the documented `adb` command (12/12L/13),
   which is what the consent screen and the F-Droid listing show when neither of the above is there.

After any of them, **verification**: the app reads `Settings.Global` back and states plainly whether
the limit is off, on, or unknown (unset: the unreadable property decides). A command that exits 0
and changes nothing does not count as success.

The same framed box appears on the consent screen (`ConsentActivity`, before anything is
downloaded) and in the settings page (`SettingsActivity`, under "Android's child-process limit"),
and both refresh it in `onResume`, because Developer options, the setting and Shizuku's permission
can all change while the screen sits in the background.

## Keeping it fixed

Two things undo the fix, and they coincide: Android has been seen to re-enable the restriction
around a restart, and Shizuku's server dies at every reboot (it needs an adb kick unless the device
is rooted). So the moment the fix is most needed is the moment Shizuku is least likely to answer.

`ChildProcessLimit.reassert` therefore runs at every session start (`SessionService`) and re-applies
silently whenever it can. For when Shizuku cannot answer, the settings page carries an **opt-in,
off by default**:

> **Let Pocket Penguin keep this setting itself** — asks Shizuku, once, to grant Pocket Penguin
> `WRITE_SECURE_SETTINGS`, after which the app re-asserts that one key on its own, with or without
> Shizuku. Turning it off revokes the permission again.

`WRITE_SECURE_SETTINGS` carries `development` in its protection level, so a shell-level `pm grant`
can give it to an app that declares it; `manifest.yaml` declares it with that comment. Nothing uses
it until the switch is on: `mayWriteItself` requires the stored choice *and* a live
`checkSelfPermission`, so revoking the permission anywhere stops the app writing, and the switch
going off revokes it. Android hands a freshly granted permission to an already-running process only
at its next start, so the switch stays on and the box says the permission arrives when the app
restarts.

### Optionality is a hard rule

Shizuku is a convenience, never a requirement:

- The app builds, installs, starts and runs a desktop with Shizuku absent; nothing in the session
  path calls it.
- Every Shizuku call sits behind `pingBinder()` and a permission check, and a failure degrades to
  the manual instructions with the error shown.
- The client libraries (`dev.rikka.shizuku:{api,aidl,provider,shared}:13.1.5`, MIT, ~58 KB of AARs
  from Maven Central, pinned) are a *build* dependency only. The merged manifest gains the
  `moe.shizuku.manager.permission.API_V23` permission and the `V3_SUPPORT` meta-data, which do
  nothing on a device without Shizuku.
- Users who want it should get it from IzzyOnDroid (`moe.shizuku.privileged.api`), which is
  F-Droid-compatible; the app never offers to download anything.

### Commands the app runs

```sh
# SDK 32 and later: the flag, which covers both kill paths
settings put global settings_enable_monitor_phantom_procs false

# SDK 31 (Android 12.0): no flag exists, so raise the count limit
device_config put activity_manager max_phantom_processes 2147483647
```

On SDK 31 a DeviceConfig sync from the server can reset that value. FluxLinux also runs
`device_config set_sync_disabled_for_tests persistent`, which stops DeviceConfig syncing **for every
component on the device**; Pocket Penguin does not do that silently. It is offered as an explicit
extra step in the instructions, and the residual 12.0 gap (the ungated CPU group kill, whose
thresholds live in the shared `activity_manager_constants` string) is documented rather than papered
over.

## Phases

1. **Detect and report** — read `Settings.Global`, show off/on/unknown wherever the limit is
   explained. *Done when:* the consent screen and the settings entry state the real value on the
   test device, with no Shizuku installed.
2. **Apply through Shizuku** — binder lifecycle, permission request, command, read-back. *Done
   when:* one tap flips a device whose flag was unset to a verified "off", and the session survives
   being backgrounded.
3. **Re-assert at session start** — when a granted Shizuku is alive and the flag is not off, apply
   it before the desktop starts and log the result. *Done when:* a session started after the flag
   was set back to `true` comes up with it off again, without the user doing anything.
4. **Root and manual paths** — `su` applier, instructions kept for everything else. *Done when:* an
   unrooted device with no Shizuku still shows the current, correct manual steps.

## Risks and open decisions

- **`newProcess` is deprecated in the Shizuku API.** The high-level helper is private and the AIDL
  method is "planned to be removed in API 14"; the server still implements it (verified in the
  published AIDL of 13.1.5). Plan B is the documented UserService channel, which needs our own AIDL
  interface and a service class; it is not built yet because it is strictly more code for the same
  three commands. Pin the artifacts and revisit when an API 14 server ships.
- **Shizuku's server dies at every reboot** and needs an adb kick (or root) to come back, which is
  exactly when Android tends to flip the restriction back on. **Decided:** the app can take
  `WRITE_SECURE_SETTINGS` from Shizuku once, behind an opt-in switch that is off by default, and
  then keep the setting with Shizuku gone (see "Keeping it fixed"). The permission is declared
  unconditionally and unused until the switch is on.
- **Samsung and other OEMs** ship their own process managers on top of this one; the flag covers the
  AOSP paths only.
- **Not a crash.** When the desktop dies with the app alive, this limit is the first suspect; the
  app should keep saying so.
- **The committed `src/android/dex/classes.dex`** (only the on-device `cargo run` APK builder uses
  it; F-Droid's recipe deletes it) must carry the Shizuku classes, or an APK from that builder
  cannot start: the manifest names `rikka.shizuku.ShizukuProvider`. The recipe in
  `src/android/dex/README.md` says how.
