This directory stores JVM bytecode artifacts that the on-device `cargo run` APK builder can embed without requiring a Java or Kotlin toolchain in Termux.

`classes.dex` currently contains the Java classes in [`../java/io/github/localdesktop/`](../java/io/github/localdesktop/): the keyboard accessibility service, the prompt that asks before turning it on, the setup page (`SetupPage`), the clipboard content provider (`ClipboardProvider`), the foreground service that keeps the session running in the background (`SessionService`), the notification bridge (`NotificationBridge`, `NotificationBridgeService`), the consent screen and its choices (`ConsentActivity`, `ConsentChoices`), light or dark for the desktop (`Appearance`), the game controllers' slots and motion sensors (`ControllerMotion`), the external display presentation with its trackpad controls, the Android keyboard on the phone's screen, and the settings page in App info.

To regenerate it on a machine with `javac`, `d8`, and Android platform `android.jar` available:

```bash
mkdir -p /tmp/localdesktop-a11y/classes /tmp/localdesktop-a11y/dex
javac \
  -source 8 \
  -target 8 \
  -bootclasspath "$ANDROID_SDK_ROOT/platforms/android-35/android.jar" \
  -cp "$SHIZUKU/api.jar:$SHIZUKU/aidl.jar:$SHIZUKU/provider.jar:$SHIZUKU/shared.jar" \
  -d /tmp/localdesktop-a11y/classes \
  src/android/java/io/github/localdesktop/*.java
"$ANDROID_SDK_ROOT/build-tools/35.0.0/d8" \
  --lib "$ANDROID_SDK_ROOT/platforms/android-35/android.jar" \
  --min-api 24 \
  --output /tmp/localdesktop-a11y/dex \
  /tmp/localdesktop-a11y/classes/io/github/localdesktop/*.class \
  "$SHIZUKU"/api.jar "$SHIZUKU"/aidl.jar "$SHIZUKU"/provider.jar "$SHIZUKU"/shared.jar
cp /tmp/localdesktop-a11y/dex/classes.dex src/android/dex/classes.dex
```

The platform has to be **android-33 or newer** (the sources use `OnBackInvokedDispatcher`,
`InputDevice.getSensorManager` and `AdaptiveIconDrawable.getMonochrome`), and `--min-api 24` is the
manifest's `min_sdk_version`.

`$SHIZUKU` holds the `classes.jar` of each `dev.rikka.shizuku:{api,aidl,provider,shared}:13.1.5`
AAR from Maven Central, renamed to `api.jar`, `aidl.jar`, `provider.jar` and `shared.jar`. The
Shizuku classes have to be *in* the dex, not only on the compile classpath: `manifest.yaml` names
`rikka.shizuku.ShizukuProvider` as a provider, and an APK whose dex lacks that class cannot start.
They add about 73 KB. `ChildProcessLimit` is the only caller and catches `Throwable`, so a dex built
without the jars still runs — but only if the provider is taken out of the manifest too.

Do **not** copy `classes.dex` out of a debug APK built by gradle: that build is multi-dex (classes,
classes2, classes3) and also carries the Gradle project's Kotlin and AndroidX classes, so a single
file from it is both incomplete and ten times too big. `d8 --min-api 24 --output … classes*.dex`
merges them if a gradle-built dex is ever wanted.
