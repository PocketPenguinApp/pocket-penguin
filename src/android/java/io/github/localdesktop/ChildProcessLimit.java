package io.github.localdesktop;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import android.util.Log;
import android.util.TypedValue;
import android.view.View;
import android.widget.Button;
import android.widget.CompoundButton;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

/**
 * Android's limit on an app's child processes ("phantom processes", Android 12 and later): past 32
 * across all apps, Android kills them, and the Linux desktop alone runs about 40. Android kills
 * proot, KWin and Plasma at once, a few minutes in or as soon as the app goes to the background,
 * and the app is left with a dead desktop.
 *
 * Android has no per-app exemption, so the limit is off for the whole device or not at all. The
 * platform decides from the feature flag `settings_enable_monitor_phantom_procs`, which it reads
 * in this order (`FeatureFlagUtils.isEnabled`): `Settings.Global` first, then the system property
 * `persist.sys.fflag.override.settings_enable_monitor_phantom_procs`, then its built-in default of
 * "on". Developer options' "Disable child process restrictions" writes the property
 * (`FeatureFlagUtils.setEnabled`), which the app can neither read nor write. `Settings.Global` it
 * can read, and the shell user can write, which is what the one-tap fix here rests on:
 *
 * - Checking: any app may read `Settings.Global`, so a value there is a definite answer. No value
 *   means the property or the default decides, and the app can't see which: "unknown".
 * - Fixing: writing `Settings.Global` needs the shell user, through Shizuku (`ShizukuFix`) or adb
 *   from a computer. It outranks the property, so it also holds when Android turns the Developer
 *   options switch back on, which it has been seen to do.
 * - Taking effect: the platform re-reads the flag at every check (`PhantomProcessList`
 *   `trimPhantomProcessesIfNecessary`, `AppProfiler.updateCpuStatsNow`), so it applies at once,
 *   with nothing to restart.
 *
 * Android 12.0 (SDK 31) has no such flag: there the count comes from DeviceConfig
 * (`activity_manager/max_phantom_processes`), and that is raised instead.
 *
 * Because a value in `Settings.Global` outranks Developer options, whoever turns the limit off
 * this way must be able to put it back: hence `undoCommand`, offered once a value is set.
 *
 * One setting, written twice over: Shizuku's service is started from a computer once per restart,
 * and a restart is exactly when Android has been seen to turn the limit back on, so the moment the
 * setting needs re-applying is the moment Shizuku is least likely to answer. The way out is the
 * upkeep choice in the settings (`UPKEEP`, off until the user turns it on): with Shizuku there
 * once, Pocket Penguin has it grant the app `WRITE_SECURE_SETTINGS`, and from then on the app
 * writes that one key itself, with Shizuku stopped or uninstalled. The permission is declared in
 * `manifest.yaml` and unused until then; `mayWriteItself` is what every write checks.
 */
final class ChildProcessLimit {
    private static final String TAG = "LocalDesktopLimit";
    /** The platform's feature flag; the same name in `Settings.Global` and in the property. */
    private static final String FLAG = "settings_enable_monitor_phantom_procs";
    /**
     * The user's choice to let the app keep the setting itself, in the settings preferences
     * (`SettingsActivity.PREFERENCES`). Off until turned on, and turning it off revokes the
     * permission again.
     */
    private static final String UPKEEP = "keep_child_process_limit_off";
    private static final String WRITE_SECURE_SETTINGS = "android.permission.WRITE_SECURE_SETTINGS";
    /**
     * The script that does this from a computer, published beside the F-Droid repository
     * (`scripts/publish-fdroid-repo` copies `scripts/fix-child-process-limit.sh` there). It needs
     * only adb, picks the right command for the phone's Android version, reads the setting back,
     * and starts Shizuku's service when Shizuku is installed.
     */
    private static final String SCRIPT_URL =
            "https://pocketpenguinapp.github.io/fdroid/fix-child-process-limit.sh";
    /** Where Shizuku comes from, for a phone that hasn't got it: F-Droid's IzzyOnDroid repository. */
    private static final String SHIZUKU_URL =
            "https://apt.izzysoft.de/fdroid/index/apk/moe.shizuku.privileged.api";

    private ChildProcessLimit() {}

    /** What the app can tell about the limit. */
    enum State {
        /** Off for certain: `Settings.Global` says so. The desktop is safe. */
        OFF,
        /** On for certain: `Settings.Global` says so. */
        ON,
        /** Nothing in `Settings.Global`: the property or Android's default decides, unreadably. */
        UNKNOWN
    }

    /** Whether this Android version has the limit at all. */
    static boolean applies() {
        return Build.VERSION.SDK_INT >= 31;
    }

    /** What `Settings.Global` says, which is all the app itself can see. */
    static State state(Context context) {
        if (!applies() || Build.VERSION.SDK_INT < 32) {
            // The flag only exists from 12L on; on 12.0 the DeviceConfig count is unreadable here.
            return State.UNKNOWN;
        }
        String value = Settings.Global.getString(context.getContentResolver(), FLAG);
        if (value == null || value.isEmpty()) {
            return State.UNKNOWN;
        }
        return "false".equals(value) || "0".equals(value) ? State.OFF : State.ON;
    }

    /**
     * The shell command that turns the limit off on this Android version: one command, so it can't
     * half-succeed, and nothing device-wide beyond the setting itself.
     */
    static String command() {
        if (Build.VERSION.SDK_INT >= 32) {
            return "settings put global " + FLAG + " false";
        }
        // Android 12.0: no flag, so raise the count instead. Android's own default is 32.
        return "device_config put activity_manager max_phantom_processes 2147483647";
    }

    /** The command that undoes `command`, leaving the decision to Android again. */
    static String undoCommand() {
        if (Build.VERSION.SDK_INT >= 32) {
            return "settings delete global " + FLAG;
        }
        return "device_config delete activity_manager max_phantom_processes";
    }

    /** The same thing from a computer, for the instructions. */
    static String adbCommand() {
        return "adb shell " + command();
    }

    // --- letting the app keep the setting itself (the upkeep choice, off by default) ---

    /** The shell command that gives the app the one permission it needs to keep the setting. */
    static String grantCommand(Context context) {
        return "pm grant " + context.getPackageName() + " " + WRITE_SECURE_SETTINGS;
    }

    /** The command that takes it away again. */
    static String revokeCommand(Context context) {
        return "pm revoke " + context.getPackageName() + " " + WRITE_SECURE_SETTINGS;
    }

    /** Whether Android has granted the app the permission, whatever the user chose. */
    static boolean held(Context context) {
        try {
            return context.checkSelfPermission(WRITE_SECURE_SETTINGS) == PackageManager.PERMISSION_GRANTED;
        } catch (Throwable error) {
            return false;
        }
    }

    /** Whether the user asked the app to keep the setting. */
    static boolean upkeepChosen(Context context) {
        return context.getSharedPreferences(SettingsActivity.PREFERENCES, Context.MODE_PRIVATE)
                .getBoolean(UPKEEP, false);
    }

    private static void setUpkeepChosen(Context context, boolean chosen) {
        SharedPreferences.Editor editor = context
                .getSharedPreferences(SettingsActivity.PREFERENCES, Context.MODE_PRIVATE).edit();
        if (chosen) {
            editor.putBoolean(UPKEEP, true);
        } else {
            editor.remove(UPKEEP);
        }
        editor.commit();
    }

    /**
     * Whether the app may write the flag on its own: the user asked for it, Android granted the
     * permission, and this version has a flag to write (12.0's DeviceConfig count needs a shell
     * either way). Checked before every write, so revoking the permission anywhere stops it.
     */
    static boolean mayWriteItself(Context context) {
        return Build.VERSION.SDK_INT >= 32 && upkeepChosen(context) && held(context);
    }

    /** Writes the flag with the app's own permission; false when Android refused. */
    private static boolean writeItself(Context context, boolean off) {
        try {
            // A null value deletes the key, which hands the decision back to Android.
            return Settings.Global.putString(context.getContentResolver(), FLAG, off ? "false" : null);
        } catch (Throwable error) {
            Log.w(TAG, "Writing " + FLAG + " directly failed: " + error);
            return false;
        }
    }

    /**
     * Turns the limit off, or hands the decision back to Android, whichever way is open: the app's
     * own permission first, since that works with Shizuku stopped, then Shizuku. Blocking, and
     * `ShizukuFix.Outcome` is the shape of the answer whoever did the writing.
     */
    static ShizukuFix.Outcome change(Context context, boolean off) {
        if (mayWriteItself(context) && writeItself(context, off)) {
            return new ShizukuFix.Outcome(true, "written by Pocket Penguin itself");
        }
        return ShizukuFix.run(off ? command() : undoCommand());
    }

    /**
     * Puts the setting back if it has gone. Called when a session starts (`SessionService.start`):
     * Android has been seen to turn the Developer options switch back on by itself, around a
     * restart, which is also when Shizuku's service is still stopped — so this is both the moment
     * worth checking and the moment the upkeep permission earns its keep. Silent, logs only, and
     * does nothing at all when neither way is open.
     */
    static void reassert(final Context context) {
        if (!applies()) {
            return;
        }
        final State before = state(context);
        if (before == State.OFF) {
            return;
        }
        final boolean itself = mayWriteItself(context);
        if (!itself) {
            ShizukuFix.connect(context);
            if (!ShizukuFix.running() || !ShizukuFix.granted()) {
                Log.i(TAG, "The child-process limit may be on (" + before + ") and neither Pocket Penguin "
                        + "nor Shizuku can turn it off; Android may close the desktop");
                return;
            }
        }
        new Thread(new Runnable() {
            @Override
            public void run() {
                ShizukuFix.Outcome outcome = change(context, true);
                Log.i(TAG, "The child-process limit was " + before + "; turning it off "
                        + (itself ? "with Pocket Penguin's own permission " : "through Shizuku ")
                        + (outcome.ok ? "worked" : "failed: " + outcome.message)
                        + ", the setting now reads " + state(context));
            }
        }, "child-process-limit").start();
    }

    /**
     * Adds the notice to `list`: a framed box, so it stands out from the choices around it. Call
     * `refresh` again when the activity resumes: the setting, Developer options and Shizuku can
     * all have changed meanwhile.
     */
    static LinearLayout add(Activity activity, LinearLayout list) {
        // The same box as every other choice (`Section`): what sets this one apart is that it comes
        // first and that its title says what Android is doing, not a frame of its own.
        LinearLayout box = Section.box(activity, list, null);
        // The binder lives in the desktop's process; these screens are in their own.
        ShizukuFix.connect(activity);
        refresh(activity, box);
        return box;
    }

    static void refresh(final Activity activity, final LinearLayout box) {
        box.removeAllViews();
        State state = state(activity);

        // What this means for the user, not what the setting is called.
        String heading;
        if (state == State.OFF) {
            heading = "Android won't close your Linux desktop";
        } else if (state == State.ON) {
            heading = "Android will close your Linux desktop";
        } else {
            heading = "Android may close your Linux desktop";
        }
        TextView title = text(activity, box, heading, 18);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setTextColor(ConsentChoices.accentColor(activity));

        if (state == State.OFF) {
            text(activity, box, "The limit that closes the desktop's programs is off. Nothing to do.", 14);
            // This outranks Developer options' switch, so offer the way back from here too.
            if (Build.VERSION.SDK_INT >= 32
                    && (mayWriteItself(activity) || (ShizukuFix.running() && ShizukuFix.granted()))) {
                Button undo = button(activity, box, "Let Android decide again");
                undo.setOnClickListener(new View.OnClickListener() {
                    @Override
                    public void onClick(View view) {
                        apply(activity, box, false, "Android decides again.");
                    }
                });
            }
            upkeepRow(activity, box);
            return;
        }

        // Short sentences, concrete numbers, and the scope said out loud: the first version of this
        // buried "no per-app exemption" in a paragraph and readers took Shizuku for an app-only fix.
        text(activity, box, "A Linux desktop runs about 40 small programs at once. Android allows 32 before it "
                + "starts closing them, which is what kills the desktop while Pocket Penguin itself stays open.", 14);
        text(activity, box, "Android cannot lift the limit for one app, so it goes off for the whole phone. Two "
                + "ways to do that, with the same result — the difference is only who sets it:", 14);
        if (state == State.UNKNOWN) {
            text(activity, box, "Pocket Penguin cannot tell whether it is on here — the switch that decides is one "
                    + "only Android may read. Turning it off is safe either way.", 14).setAlpha(0.7f);
        }

        // Route one: the app does it, through its own permission or through Shizuku.
        boolean itself = mayWriteItself(activity);
        if (itself || ShizukuFix.running()) {
            Button fix = button(activity, box, "Let Pocket Penguin turn it off");
            String how;
            if (itself) {
                how = "Pocket Penguin already has the permission for this one setting, so this is one tap.";
            } else if (ShizukuFix.granted()) {
                how = "Through Shizuku, which is running and has allowed Pocket Penguin.";
            } else {
                how = "Through Shizuku, which is running. It asks you to allow Pocket Penguin once.";
            }
            text(activity, box, how, 14).setAlpha(0.7f);
            fix.setOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View view) {
                    if (mayWriteItself(activity) || ShizukuFix.granted()) {
                        apply(activity, box, true, "Android's child-process limit is off.");
                        return;
                    }
                    boolean asked = ShizukuFix.requestPermission(new ShizukuFix.Answer() {
                        @Override
                        public void answered(boolean granted) {
                            if (granted) {
                                apply(activity, box, true, "Android's child-process limit is off.");
                            } else {
                                refresh(activity, box);
                            }
                        }
                    });
                    if (!asked) {
                        Toast.makeText(activity, "Shizuku didn't answer. Open Shizuku and try again.",
                                Toast.LENGTH_LONG).show();
                    }
                }
            });
        } else if (ShizukuFix.installed(activity)) {
            text(activity, box, "Shizuku is installed but its service isn't running — Android stops it at every "
                    + "restart, so Pocket Penguin cannot set this until it is started again.", 14).setAlpha(0.7f);
        }

        // Route two: the user does it, in Android's own settings or from a computer.
        manualSteps(activity, box);

        if (!ShizukuFix.installed(activity)) {
            text(activity, box, "Shizuku, an app that lends other apps what adb is allowed to do, can also set this "
                    + "for Pocket Penguin — no computer and no root after its own first start. Pocket Penguin "
                    + "works without it.", 14).setAlpha(0.7f);
            TextView izzy = Section.link(activity, box, "Shizuku in F-Droid's IzzyOnDroid repository", false);
            izzy.setAlpha(0.85f);
            izzy.setOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View view) {
                    try {
                        activity.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(SHIZUKU_URL)));
                    } catch (Throwable error) {
                        Toast.makeText(activity, "No app here opens links.", Toast.LENGTH_LONG).show();
                    }
                }
            });
        }
        text(activity, box, "Android can turn it back on by itself. If the desktop closes on its own, check this "
                + "setting first.", 14).setAlpha(0.7f);
        upkeepRow(activity, box);
    }

    /** Route two: the user sets it, in Android's settings (14+) or from a computer (12/12L/13). */
    private static void manualSteps(final Activity activity, LinearLayout box) {
        if (Build.VERSION.SDK_INT >= 34) {
            final boolean developer = Settings.Global.getInt(activity.getContentResolver(),
                    Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) != 0;
            Button open = button(activity, box, "Turn it off in Android's settings");
            // A step the phone has already satisfied is noise, so it is not shown at all.
            text(activity, box, developer
                    ? "In Developer options, turn on “Disable child process restrictions”."
                    : "First turn on Developer options: in Android's Settings, open About phone and tap Build "
                            + "number seven times. Then turn on “Disable child process restrictions” in it.",
                    14).setAlpha(0.7f);
            open.setOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View view) {
                    open(activity, developer
                            ? Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS
                            : Settings.ACTION_DEVICE_INFO_SETTINGS);
                }
            });
            scriptRow(activity, box, "Or from a computer, without hunting through menus:");
        } else {
            // No switch in Developer options before Android 14: it's set from a computer.
            text(activity, box, "This Android version has no switch for it: it is set once from a computer, with "
                    + "the phone plugged in and USB debugging on. This script does it and checks the result:", 14);
            scriptRow(activity, box, null);
            String command = Build.VERSION.SDK_INT >= 32
                    ? adbCommand()
                    : "adb shell device_config set_sync_disabled_for_tests persistent\n" + adbCommand();
            text(activity, box, "Or by hand, if you would rather type it:", 14).setAlpha(0.7f);
            TextView code = text(activity, box, command, 13);
            code.setTypeface(Typeface.MONOSPACE);
            code.setTextIsSelectable(true);
        }
    }

    /**
     * The script that does the whole thing from a computer: it needs nothing but adb, applies the
     * right command for this Android version, reads the setting back, and starts Shizuku's service
     * if Shizuku is installed — the one thing a phone cannot do for itself after a restart.
     */
    private static void scriptRow(final Activity activity, LinearLayout box, String lead) {
        if (lead != null) {
            text(activity, box, lead, 14).setAlpha(0.7f);
        }
        TextView link = Section.link(activity, box, SCRIPT_URL, true);
        link.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                try {
                    activity.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(SCRIPT_URL)));
                } catch (Throwable error) {
                    Toast.makeText(activity, "No app here opens links. The address is above, to copy.",
                            Toast.LENGTH_LONG).show();
                }
            }
        });
        text(activity, box, "Download it on a computer, plug the phone in with USB debugging on, and run it. It "
                + "installs nothing and changes only this one setting.", 14).setAlpha(0.7f);
    }

    /**
     * The upkeep choice: off until the user turns it on, when Shizuku grants the app
     * `WRITE_SECURE_SETTINGS` so it can keep the setting with Shizuku stopped or gone. Shown only
     * where it can be acted on — Shizuku able to grant it, or the permission already held.
     */
    private static void upkeepRow(final Activity activity, final LinearLayout box) {
        final boolean chosen = upkeepChosen(activity);
        final boolean shizuku = ShizukuFix.running() && ShizukuFix.granted();
        if (Build.VERSION.SDK_INT < 32 || (!shizuku && !chosen && !held(activity))) {
            return;
        }
        final Switch keep = Section.toggle(activity, box, "Let Pocket Penguin keep this setting itself");
        keep.setChecked(chosen);
        text(activity, box, chosen && !held(activity)
                ? "Waiting for the permission: Shizuku granted it, and Android hands it over the next time "
                        + "Pocket Penguin starts."
                : "Asks Shizuku, once, to let Pocket Penguin change this one Android setting, so it can turn "
                        + "the limit off again by itself — after a restart, say, when Android has turned it back "
                        + "on and Shizuku's own service hasn't been started yet. Nothing else is changed with it, "
                        + "and turning this off takes the permission away again.", 13).setAlpha(0.7f);
        keep.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton button, boolean checked) {
                if (checked == chosen) {
                    return;
                }
                if (checked && held(activity)) {
                    // Already granted, from an earlier turn of this switch.
                    setUpkeepChosen(activity, true);
                    refresh(activity, box);
                    return;
                }
                if (!ShizukuFix.running() || !ShizukuFix.granted()) {
                    keep.setChecked(chosen);
                    Toast.makeText(activity, "This needs Shizuku running and allowed.", Toast.LENGTH_LONG).show();
                    return;
                }
                permission(activity, box, checked);
            }
        });
    }

    /**
     * Has Shizuku grant the app the permission, or take it away again, off the main thread. The
     * choice is only stored once the command has worked, so a failure leaves the switch as it was.
     * Android hands a freshly granted permission to a running process only at its next start, so a
     * grant that worked but doesn't read back yet is still kept, and the text says so.
     */
    private static void permission(final Activity activity, final LinearLayout box, final boolean wanted) {
        new Thread(new Runnable() {
            @Override
            public void run() {
                final ShizukuFix.Outcome outcome = ShizukuFix.run(
                        wanted ? grantCommand(activity) : revokeCommand(activity));
                if (outcome.ok) {
                    setUpkeepChosen(activity, wanted);
                }
                Log.i(TAG, (wanted ? "Granting" : "Revoking") + " " + WRITE_SECURE_SETTINGS + " through Shizuku "
                        + (outcome.ok ? "worked" : "failed: " + outcome.message)
                        + "; the app " + (held(activity) ? "holds it" : "does not hold it yet"));
                activity.runOnUiThread(new Runnable() {
                    @Override
                    public void run() {
                        if (activity.isFinishing()) {
                            return;
                        }
                        refresh(activity, box);
                        if (!outcome.ok) {
                            Toast.makeText(activity, "Shizuku couldn't: " + outcome.message, Toast.LENGTH_LONG).show();
                        }
                    }
                });
            }
        }, "child-process-limit-permission").start();
    }

    /**
     * Turns the limit off (`off`) or hands it back to Android, then shows what the setting says
     * now. The result is read back from `Settings.Global` instead of trusted: a command that
     * returns 0 and changes nothing would otherwise pass for success.
     */
    private static void apply(final Activity activity, final LinearLayout box, final boolean off,
            final String done) {
        new Thread(new Runnable() {
            @Override
            public void run() {
                final ShizukuFix.Outcome outcome = change(activity, off);
                Log.i(TAG, "Turning the child-process limit " + (off ? "off " : "back to Android's choice ")
                        + (outcome.ok ? "worked" : "failed") + ": " + outcome.message
                        + " (Shizuku service version " + ShizukuFix.version() + "), the setting now reads "
                        + state(activity));
                activity.runOnUiThread(new Runnable() {
                    @Override
                    public void run() {
                        if (activity.isFinishing()) {
                            return;
                        }
                        refresh(activity, box);
                        Toast.makeText(activity, outcome.ok ? done : "It didn't work: " + outcome.message,
                                Toast.LENGTH_LONG).show();
                    }
                });
            }
        }, "child-process-limit").start();
    }

    private static void open(Activity activity, String action) {
        try {
            activity.startActivity(new Intent(action));
        } catch (ActivityNotFoundException error) {
            activity.startActivity(new Intent(Settings.ACTION_SETTINGS));
        }
    }

    /** As in every other choice: the control of the box, under its description (`Section`). */
    private static Button button(Activity activity, LinearLayout box, String label) {
        return Section.action(activity, box, label);
    }

    /**
     * A line in the box. Size 18 is the title, 14 is a description, 13 an address; `Section` holds
     * the one definition of each, so this box reads like the Steam and Appearance ones.
     */
    private static TextView text(Activity activity, LinearLayout box, String text, int sp) {
        if (sp >= 16) {
            return Section.title(activity, box, text);
        }
        return Section.body(activity, box, text);
    }

    private static int dp(Activity activity, int value) {
        return Section.dp(activity, value);
    }
}
