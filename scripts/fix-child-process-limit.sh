#!/bin/sh
# Turn off Android's child-process limit for a phone over USB, so Pocket Penguin's Linux desktop
# stops being closed behind the app's back. Also restarts Shizuku's service when Shizuku is
# installed, which Android stops at every reboot.
#
# Usage: ./fix-child-process-limit.sh [--undo] [--dry-run]
#
# Needs: a computer with adb (Android platform-tools) and the phone plugged in with USB debugging
# on. Nothing is installed on the phone, and the only setting touched is the one named below.
# No root. Safe to run twice.
set -eu

FLAG=settings_enable_monitor_phantom_procs
SHIZUKU=moe.shizuku.privileged.api
undo=no
dry=no
for arg in "$@"; do
    case "$arg" in
        --undo) undo=yes ;;
        --dry-run) dry=yes ;;
        -h|--help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
    esac
done

say() { printf '%s\n' "$*"; }
run() {
    say "  \$ adb shell $*"
    [ "$dry" = yes ] || adb shell "$@" >/dev/null 2>&1 || true
}

command -v adb >/dev/null 2>&1 || {
    say "adb is not installed, and this script needs it to talk to the phone."
    say ""
    say "  Debian/Ubuntu: sudo apt install adb        Fedora: sudo dnf install android-tools"
    say "  Arch:          sudo pacman -S android-tools   macOS: brew install android-platform-tools"
    say "  Windows/other: https://developer.android.com/tools/releases/platform-tools"
    exit 1
}

# One phone, awake and authorised, or there is nothing to talk to.
devices=$(adb devices | awk 'NR>1 && NF==2 && $2=="device" {print $1}')
count=$(printf '%s\n' "$devices" | grep -c . || true)
if [ "$count" -eq 0 ]; then
    say "No phone is connected and authorised."
    say ""
    say "On the phone: Settings -> About phone -> tap Build number seven times to get Developer"
    say "options, then turn on USB debugging in Developer options. Plug it in, unlock the screen,"
    say "and accept the 'Allow USB debugging?' prompt. Then run this again."
    adb devices | sed '1d;/^$/d' | sed 's/^/  /'
    exit 1
elif [ "$count" -gt 1 ]; then
    say "More than one device is connected; unplug the others, or set ANDROID_SERIAL:"
    printf '%s\n' "$devices" | sed 's/^/  export ANDROID_SERIAL=/'
    exit 1
fi

sdk=$(adb shell getprop ro.build.version.sdk | tr -d '\r\n')
release=$(adb shell getprop ro.build.version.release | tr -d '\r\n')
model=$(adb shell getprop ro.product.model | tr -d '\r\n')
say "Phone: $model, Android $release (API $sdk)"

if [ "$sdk" -lt 31 ]; then
    say "Android $release has no child-process limit. Nothing to do."
    exit 0
fi

# What the app reads, and what Android itself consults first (FeatureFlagUtils.isEnabled:
# Settings.Global, then the sys.fflag.override property, then the built-in default).
before=$(adb shell settings get global $FLAG | tr -d '\r\n')
say "The setting now reads: $before   (false = limit off, null = unset, Android decides)"

if [ "$undo" = yes ]; then
    say ""
    say "Handing the decision back to Android:"
    if [ "$sdk" -ge 32 ]; then
        run settings delete global $FLAG
    else
        run device_config put activity_manager max_phantom_processes 32
    fi
else
    say ""
    say "Turning the limit off for the whole phone (Android has no per-app exemption):"
    if [ "$sdk" -ge 32 ]; then
        run settings put global $FLAG false
    else
        # Android 12.0 has no flag: only the count can be raised, and it must survive a sync.
        run device_config set_sync_disabled_for_tests persistent
        run device_config put activity_manager max_phantom_processes 2147483647
    fi
fi

# Shizuku's service is killed at every reboot and needs an adb start, which is exactly what this
# script is in a position to do. Only then can the app keep the setting on its own. An undo has no
# business touching it, and a server that is already running must not be killed: every app holding
# its binder would have to reconnect.
if [ "$undo" = no ] &&
    adb shell pm list packages 2>/dev/null | tr -d '\r' | grep -qx "package:$SHIZUKU"; then
    if adb shell ps -A -o NAME 2>/dev/null | tr -d '\r' | grep -qx shizuku_server; then
        say ""
        say "Shizuku's service is already running."
    else
        say ""
        say "Shizuku is installed; starting its service so Pocket Penguin can keep this setting itself:"
        apk=$(adb shell pm path $SHIZUKU | tr -d '\r' | sed -n 's/^package://p' | head -1)
        dir=$(dirname "$apk")
        say "  \$ adb shell $dir/lib/arm64/libshizuku.so --apk=$apk"
        [ "$dry" = yes ] || adb shell "$dir/lib/arm64/libshizuku.so --apk=$apk" 2>&1 |
            sed -n 's/^info: /  /p' || true
    fi
fi

if [ "$dry" = yes ]; then
    say ""
    say "Dry run: nothing was changed."
    exit 0
fi

# Trust the setting, not the exit status: a command that changes nothing still succeeds.
say ""
after=$(adb shell settings get global $FLAG | tr -d '\r\n')
if [ "$undo" = yes ]; then
    say "Done. The setting now reads: $after (Android decides again)."
    exit 0
fi
if [ "$sdk" -ge 32 ] && [ "$after" = false ]; then
    say "Done. Android will not close the desktop's programs on this phone any more."
    say "Android has been seen to turn this back on by itself: if the desktop starts closing on"
    say "its own again, run this script again."
elif [ "$sdk" -lt 32 ]; then
    count=$(adb shell device_config get activity_manager max_phantom_processes | tr -d '\r\n')
    say "Done. The phantom-process count is now: $count"
    say "Android 12.0 can still close the desktop after five minutes in the background; only"
    say "Android 12L and later can turn that off."
else
    say "It did not take: the setting still reads '$after'."
    say "Some phones restrict this to the Developer options switch 'Disable child process"
    say "restrictions' (Android 14 and later). Turn that on instead."
    exit 1
fi
