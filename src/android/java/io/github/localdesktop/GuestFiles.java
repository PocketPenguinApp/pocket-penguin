package io.github.localdesktop;

import android.content.Context;
import android.util.Log;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;

/**
 * Where the Linux filesystem is, for the Java side of the app.
 *
 * <p>This mirrors {@code core::platform} in the Rust code, which owns the decision: the app writes
 * the chosen platform to {@code files/platform} as one line, {@code "<base> <session>"}, and a
 * base's rootfs lives under the app's files directory at that base's directory. Arch's is the
 * bare {@code arch} and must stay so forever — PRoot bakes absolute host paths into the
 * filesystem, so an install made before platforms existed cannot be moved (see
 * {@code scripts/device/ld-move-install}).
 *
 * <p>No marker means an install from before any of this, which is Arch, so the default is the
 * same path the app has always used. Nothing here creates anything: callers check whether what
 * they want exists, because before Linux is installed none of it does.
 */
final class GuestFiles {
    private static final String TAG = "LocalDesktopGuestFiles";
    /** Written by the Rust side on every start; {@code core::platform::MARKER_FILE}. */
    private static final String MARKER = "platform";
    private static final String DEFAULT_BASE = "arch";
    /** Arch's historical directory, which is also its {@code Base::root_dir}. */
    private static final String LEGACY_ARCH_ROOT_DIR = "arch";
    /** Where every base added after Arch keeps its rootfs. */
    private static final String ROOTS_DIR = "roots";

    private GuestFiles() {}

    /** The guest's root directory. It may not exist yet. */
    static File root(Context context) {
        String base = base(context);
        File files = context.getFilesDir();
        return DEFAULT_BASE.equals(base)
                ? new File(files, LEGACY_ARCH_ROOT_DIR)
                : new File(new File(files, ROOTS_DIR), base);
    }

    /** A path inside the guest, given without a leading slash, e.g. {@code "etc/localdesktop"}. */
    static File path(Context context, String relative) {
        return new File(root(context), relative);
    }

    /** Whether Linux is installed: the marker alone doesn't mean the rootfs is there. */
    static boolean installed(Context context) {
        return new File(root(context), "usr").isDirectory();
    }

    /** The chosen base, or Arch when nothing has been chosen or the marker is unreadable. */
    static String base(Context context) {
        return marker(context, 0, DEFAULT_BASE);
    }

    /**
     * The installed desktop's id, or an empty string when the marker predates it. Note the guest's
     * own {@code localdesktop.toml} outranks this — it is the documented way to switch by hand — so
     * treat it as "what was installed", not as "what will start".
     */
    static String session(Context context) {
        return marker(context, 1, "");
    }

    /** One word of the marker, or {@code fallback} when it is missing or too short. */
    private static String marker(Context context, int index, String fallback) {
        File file = new File(context.getFilesDir(), MARKER);
        try (FileInputStream in = new FileInputStream(file)) {
            byte[] bytes = new byte[64];
            int length = in.read(bytes);
            if (length > 0) {
                String[] words = new String(bytes, 0, length, "UTF-8").trim().split("\\s+");
                if (words.length > index && !words[index].isEmpty()) {
                    return words[index];
                }
            }
        } catch (IOException missing) {
            // No marker: an install from before platforms existed, or no install at all.
        } catch (RuntimeException malformed) {
            Log.w(TAG, "Unreadable platform marker, assuming " + fallback + ": " + malformed);
        }
        return fallback;
    }
}
