---
title: "xkbcommon: ERROR: failed to add default include path"
sidebar_label: xkbcommon include path
description: Why libxkbcommon cannot find its keyboard data on Android, and how Local Desktop builds it with the right XKB config root.
---

## Issue

You may encounter this issue while doing a cross build. This error is related to cross build issues with xkbcommon specifically:

```
xkbcommon: ERROR: failed to add default include path /usr/share/X11/xkb
```

This error occurs because by default, xkbcommon will look for configuration files in `/usr/share/X11/xkb`. And of course, they are not found in the expected location, so you have to specify otherwise during cross compilation.

## Solution

The app now points libxkbcommon at the guest's `/usr/share/X11/xkb` and `/usr/share/X11/locale` at run time, with `XKB_CONFIG_ROOT` and `XLOCALEDIR` (`src/android/utils/application_context.rs`), so the paths compiled into it (`tools/xkbcommon/build.sh`) no longer matter. If this error comes back, check that those variables reach the compositor.

That path is different for secondary Android users and Private Space, so at runtime Local Desktop also sets `XKB_CONFIG_ROOT` and `XLOCALEDIR` to the real location (`src/android/utils/application_context.rs`). And the last setup stage, `fix_xkb_symlink`, makes sure the XKB data in the guest is where libxkbcommon expects it.
