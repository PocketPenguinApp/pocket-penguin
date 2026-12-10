package io.github.localdesktop;

import android.app.Activity;
import android.content.ComponentCallbacks;
import android.content.Context;
import android.content.res.Configuration;
import android.util.Log;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;

/**
 * Light or dark for the Linux desktop. The "appearance" setting is "android" (the default: follow
 * Android's dark theme, and switch when it does), "light" or "dark". What it comes to is written
 * as one word to /etc/localdesktop/appearance in the guest, which `localdesktop-appearance`
 * applies to Plasma or Xfce.
 *
 * The desktop's process writes it when the session starts and whenever Android's configuration
 * changes (`watch`); the settings process writes it when the setting changes, so a new choice
 * shows at once.
 */
final class Appearance {
    static final String KEY = "appearance";
    static final String[] MODES = {"android", "light", "dark"};
    private static final String TAG = "LocalDesktopAppearance";
    private static boolean watching;

    private Appearance() {}

    /**
     * The setting, from files/appearance. Not in the SharedPreferences: those are cached per
     * process, and the desktop's process has to see a change the settings process makes.
     */
    static String setting(Context context) {
        String mode = "android";
        try (FileInputStream in = new FileInputStream(new File(context.getFilesDir(), KEY))) {
            byte[] bytes = new byte[16];
            int length = in.read(bytes);
            if (length > 0) {
                mode = new String(bytes, 0, length, "UTF-8").trim();
            }
        } catch (IOException missing) {
            // Never set: the default.
        }
        for (String known : MODES) {
            if (known.equals(mode)) {
                return mode;
            }
        }
        return "android";
    }

    static void setSetting(Context context, String mode) {
        try (FileOutputStream out = new FileOutputStream(new File(context.getFilesDir(), KEY))) {
            out.write(mode.getBytes("UTF-8"));
        } catch (IOException error) {
            Log.w(TAG, "Failed to store the appearance setting: " + error);
        }
    }

    /** "light" or "dark", from the setting and, when it follows Android, from `config`. */
    static String resolve(String setting, Configuration config) {
        if (!setting.equals("android")) {
            return setting;
        }
        int night = config.uiMode & Configuration.UI_MODE_NIGHT_MASK;
        return night == Configuration.UI_MODE_NIGHT_YES ? "dark" : "light";
    }

    /** Writes what the desktop should be now; nothing before Linux is set up. */
    static void write(Context context, Configuration config) {
        File dir = new File(context.getFilesDir(), "arch/etc/localdesktop");
        if (!dir.isDirectory()) {
            return;
        }
        String mode = resolve(setting(context), config);
        File file = new File(dir, "appearance");
        // Replaced in one step, so the guest never reads half a word.
        File temporary = new File(dir, ".appearance.new");
        try (FileOutputStream out = new FileOutputStream(temporary)) {
            out.write((mode + "\n").getBytes("UTF-8"));
        } catch (IOException error) {
            Log.w(TAG, "Failed to write the appearance: " + error);
            return;
        }
        if (!temporary.renameTo(file)) {
            Log.w(TAG, "Failed to replace " + file);
            return;
        }
        Log.i(TAG, "Desktop appearance: " + mode);
    }

    static void write(Context context) {
        write(context, context.getResources().getConfiguration());
    }

    /** Writes it now, and again whenever Android's configuration (its dark theme) changes. */
    static void watch(Activity activity) {
        final Context app = activity.getApplicationContext();
        write(app);
        if (watching) {
            return;
        }
        watching = true;
        app.registerComponentCallbacks(new ComponentCallbacks() {
            private String last = resolve(setting(app), app.getResources().getConfiguration());

            @Override
            public void onConfigurationChanged(Configuration config) {
                String mode = resolve(setting(app), config);
                if (!mode.equals(last)) {
                    last = mode;
                    write(app, config);
                }
            }

            @Override
            public void onLowMemory() {}
        });
    }
}
