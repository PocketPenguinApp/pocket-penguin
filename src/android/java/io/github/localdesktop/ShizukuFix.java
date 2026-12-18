package io.github.localdesktop;

import android.content.Context;
import android.content.pm.PackageManager;
import android.os.ParcelFileDescriptor;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;

import moe.shizuku.server.IRemoteProcess;
import moe.shizuku.server.IShizukuService;

import rikka.shizuku.Shizuku;
import rikka.shizuku.ShizukuProvider;

/**
 * Runs a shell command as Android's shell user, through Shizuku, if the user happens to have it.
 *
 * Pocket Penguin never needs Shizuku: it is one way of turning off Android's child-process limit
 * (`ChildProcessLimit`) without a computer, nothing else. Everything here is wrapped so that no
 * Shizuku at all, an old Shizuku, a Shizuku whose service isn't running, or a future Shizuku that
 * drops the call used here, all end up as "it can't" rather than a crash: this class is the only
 * place in the app that touches those classes, and every entry point catches `Throwable`, which
 * includes the `NoClassDefFoundError` from a build without the library (`src/android/dex`).
 *
 * The commands run as uid 2000 (`shell`), the same user an `adb shell` command runs as, so they
 * can write the setting the app itself may not. Shizuku's own service has to be started once per
 * boot from a computer, or by root; that is the user's business, not the app's.
 */
final class ShizukuFix {
    private static final String TAG = "LocalDesktopLimit";
    /** Any number; it comes back in the permission result. */
    private static final int PERMISSION_REQUEST = 4270;

    private ShizukuFix() {}

    /** What `run` did; `message` is for the log and, when it failed, for the user. */
    static final class Outcome {
        final boolean ok;
        final String message;

        Outcome(boolean ok, String message) {
            this.ok = ok;
            this.message = message;
        }
    }

    /** Whether Shizuku is installed at all, so the UI can offer it (or suggest installing it). */
    static boolean installed(Context context) {
        try {
            context.getPackageManager().getPackageInfo(ShizukuProvider.MANAGER_APPLICATION_ID, 0);
            return true;
        } catch (Throwable error) {
            return false;
        }
    }

    /**
     * Asks the app's main process for the Shizuku binder. Shizuku hands it to the provider in the
     * process that holds it (the desktop's), and the settings and consent screens run in their own
     * process (`:settings`), where it has to be fetched across. Cheap, and safe to call again.
     */
    static void connect(Context context) {
        try {
            ShizukuProvider.requestBinderForNonProviderProcess(context);
        } catch (Throwable error) {
            Log.i(TAG, "Shizuku binder not available in this process: " + error);
        }
    }

    /** Whether Shizuku's service is running and reachable right now. */
    static boolean running() {
        try {
            return Shizuku.pingBinder();
        } catch (Throwable error) {
            return false;
        }
    }

    /** Whether the user has already allowed Pocket Penguin to use Shizuku. */
    static boolean granted() {
        try {
            return Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED;
        } catch (Throwable error) {
            return false;
        }
    }

    /**
     * Asks Shizuku for permission; the user answers in Shizuku's own dialog. `whenAnswered` runs on
     * the main thread with the answer. Returns false if the request couldn't even be made.
     */
    static boolean requestPermission(final Answer whenAnswered) {
        try {
            final Shizuku.OnRequestPermissionResultListener listener =
                    new Shizuku.OnRequestPermissionResultListener() {
                        @Override
                        public void onRequestPermissionResult(int requestCode, int grantResult) {
                            if (requestCode != PERMISSION_REQUEST) {
                                return;
                            }
                            Shizuku.removeRequestPermissionResultListener(this);
                            whenAnswered.answered(grantResult == PackageManager.PERMISSION_GRANTED);
                        }
                    };
            Shizuku.addRequestPermissionResultListener(listener);
            Shizuku.requestPermission(PERMISSION_REQUEST);
            return true;
        } catch (Throwable error) {
            Log.w(TAG, "Can't ask Shizuku for permission: " + error);
            return false;
        }
    }

    /** The answer to `requestPermission`. */
    interface Answer {
        void answered(boolean granted);
    }

    /**
     * Runs one command through `sh`, waits for it, and returns what happened. Blocking: never call
     * it on the main thread.
     *
     * It goes through Shizuku's service interface directly because the library's own wrapper for
     * this is not public API. If a future Shizuku drops the call, this returns a failure and the
     * app falls back to telling the user how to do it by hand; nothing else breaks.
     */
    static Outcome run(String command) {
        IRemoteProcess process = null;
        try {
            IShizukuService service = IShizukuService.Stub.asInterface(Shizuku.getBinder());
            if (service == null) {
                return new Outcome(false, "Shizuku isn't running");
            }
            process = service.newProcess(new String[] {"sh", "-c", command}, null, null);
            // Nothing is written to it, and an open stdin keeps some commands waiting.
            close(process.getOutputStream());
            String out = read(process.getInputStream());
            String error = read(process.getErrorStream());
            int status = process.waitFor();
            String said = !error.isEmpty() ? error : out;
            if (status == 0) {
                return new Outcome(true, said.isEmpty() ? "ok" : said);
            }
            return new Outcome(false, said.isEmpty() ? "exit status " + status : said);
        } catch (Throwable error) {
            return new Outcome(false, message(error));
        } finally {
            if (process != null) {
                try {
                    process.destroy();
                } catch (Throwable ignored) {
                    // Already gone.
                }
            }
        }
    }

    /** The version of Shizuku's service, for the log. 0 when it isn't running. */
    static int version() {
        try {
            return Shizuku.getVersion();
        } catch (Throwable error) {
            return 0;
        }
    }

    private static String read(ParcelFileDescriptor descriptor) {
        if (descriptor == null) {
            return "";
        }
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(descriptor)) {
            byte[] buffer = new byte[4096];
            for (int n; (n = in.read(buffer)) > 0; ) {
                bytes.write(buffer, 0, n);
                if (bytes.size() > 8192) {
                    break; // A setting command says nothing; this is only for an error message.
                }
            }
        } catch (Throwable error) {
            return "";
        }
        return bytes.toString().trim();
    }

    private static void close(ParcelFileDescriptor descriptor) {
        if (descriptor == null) {
            return;
        }
        try {
            descriptor.close();
        } catch (Throwable ignored) {
            // Nothing to do about it.
        }
    }

    private static String message(Throwable error) {
        Throwable cause = error.getCause() != null ? error.getCause() : error;
        String text = cause.getMessage();
        return text != null && !text.isEmpty() ? text : cause.getClass().getSimpleName();
    }
}
