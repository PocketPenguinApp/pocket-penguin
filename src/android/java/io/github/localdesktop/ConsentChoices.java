package io.github.localdesktop;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Typeface;
import android.os.Build;
import android.os.Process;
import android.provider.Settings;
import android.util.TypedValue;
import android.view.View;
import android.widget.CompoundButton;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

/**
 * What Pocket Penguin may download or read beyond the app itself, as the user chose it: on the
 * consent screen (`ConsentActivity`) before anything is downloaded, and later in the settings
 * (`SettingsActivity`). Every choice starts off.
 *
 * Kept in the "settings" preferences: `choices_answered` (the user chose to set up Linux),
 * `linux_updates` ("off", "manual" or "automatic") and `steam`. The desktop reads them when it
 * starts (`utils::settings`, `core::config::Choices`) and hands them to Linux in
 * /etc/localdesktop/choices. The notification bridge's choice is the enabled state of
 * `NotificationBridgeService` itself: while it is off, the app doesn't even appear in Android's
 * notification access list. The same screens also hold Appearance (light, dark or following
 * Android), which `Appearance` keeps.
 */
final class ConsentChoices {
    static final String ANSWERED = "choices_answered";
    static final String LINUX_UPDATES = "linux_updates";
    static final String STEAM = "steam";
    private static final String[] UPDATE_MODES = {"off", "manual", "automatic"};

    private final Activity activity;
    private final RadioButton[] updates = new RadioButton[UPDATE_MODES.length];
    private final RadioButton[] appearance = new RadioButton[Appearance.MODES.length];
    private final Switch steam;
    private final Switch notifications;

    /**
     * Adds the choices to `list`, showing what is set now; `updateStatus`, if given, says under
     * "Linux updates" when Linux was last updated and checked.
     */
    ConsentChoices(final Activity activity, LinearLayout list, String updateStatus) {
        this.activity = activity;

        heading(list, "Linux updates");
        if (updateStatus != null) {
            note(list, updateStatus);
        }
        note(list, "Arch Linux has no separate security updates: every fix arrives with the next full update. "
                + "Checking downloads the package lists from the Arch Linux ARM mirrors, outside F-Droid's checks.");
        String[] labels = {
            "Off: no checks. Linux updates only when Update Linux is opened on the desktop.",
            "Manual (recommended): checks about once a day and sends a notification when updates are ready to install.",
            "Automatic: checks about once a day and installs updates as they're found.",
        };
        radios(list, updates, labels);

        heading(list, "Steam and x86 games");
        steam = toggle(list, "Include Steam");
        note(list, "Installs Valve's Steam client the first time Steam is opened, along with the FEX x86 emulator and "
                + "the Steam runtimes that games need, and downloads Pocket Penguin's gamescope and controller support. "
                + "Steam is proprietary software. Steam and FEX come from Valve and "
                + "DroidDeck and keep themselves up to date, outside F-Droid's checks. When off, Steam isn't installed "
                + "or started.");

        heading(list, "Android notifications on the desktop");
        notifications = toggle(list, "Show Android notifications on the desktop");
        note(list, "This needs Android's notification access, which is granted on the next screen. Pocket Penguin "
                + "then reads the text of notifications and passes it to the Linux desktop on this phone, where Linux "
                + "programs can read it too. It goes nowhere else. Notifications from Linux programs appear on Android "
                + "either way.");
        notifications.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton button, boolean checked) {
                setNotificationBridge(activity, checked);
                if (checked && !notificationAccessGranted(activity)) {
                    openNotificationAccess(activity);
                }
            }
        });

        heading(list, "Appearance");
        note(list, "Light or dark for the Linux desktop: Plasma or Xfce, and the GTK apps in it.");
        radios(list, appearance, new String[] {
            "Follow Android: light or dark as Android is, switching when it does.",
            "Light",
            "Dark",
        });
        String look = Appearance.setting(activity);
        for (int i = 0; i < Appearance.MODES.length; i++) {
            appearance[i].setChecked(Appearance.MODES[i].equals(look));
        }

        SharedPreferences settings = activity.getSharedPreferences(SettingsActivity.PREFERENCES, Activity.MODE_PRIVATE);
        String mode = settings.getString(LINUX_UPDATES, "off");
        int checked = 0;
        for (int i = 0; i < UPDATE_MODES.length; i++) {
            if (UPDATE_MODES[i].equals(mode)) {
                checked = i;
            }
        }
        updates[checked].setChecked(true);
        steam.setChecked(settings.getBoolean(STEAM, false));
        // Set before the listener matters: setChecked fires it, which only re-applies the same state
        // (and opens Android's page only if access is missing, which can't be while it was on).
        notifications.setChecked(notificationBridgeOn(activity));
    }

    /** Stores the choices; `answered` also records that the user chose to set up Linux. */
    void save(boolean answered) {
        SharedPreferences.Editor editor =
                activity.getSharedPreferences(SettingsActivity.PREFERENCES, Activity.MODE_PRIVATE).edit();
        for (int i = 0; i < UPDATE_MODES.length; i++) {
            if (updates[i].isChecked()) {
                editor.putString(LINUX_UPDATES, UPDATE_MODES[i]);
            }
        }
        editor.putBoolean(STEAM, steam.isChecked());
        if (answered) {
            editor.putBoolean(ANSWERED, true);
        }
        // Written before the desktop restarts and reads them.
        editor.commit();
        setNotificationBridge(activity, notifications.isChecked());
        for (int i = 0; i < Appearance.MODES.length; i++) {
            if (appearance[i].isChecked()) {
                Appearance.setSetting(activity, Appearance.MODES[i]);
            }
        }
        // Shows at once on a running desktop.
        Appearance.write(activity);
    }

    // --- the notification bridge (Android → desktop) ---

    private static ComponentName bridge(Context context) {
        return new ComponentName(context, NotificationBridgeService.class);
    }

    /**
     * Whether the bridge is on. It ships disabled (manifest.yaml). An install from before the
     * choice existed counts as on if the user had already granted access then.
     */
    static boolean notificationBridgeOn(Context context) {
        int state = context.getPackageManager().getComponentEnabledSetting(bridge(context));
        if (state == PackageManager.COMPONENT_ENABLED_STATE_DEFAULT) {
            return notificationAccessGranted(context);
        }
        return state == PackageManager.COMPONENT_ENABLED_STATE_ENABLED;
    }

    static void setNotificationBridge(Context context, boolean on) {
        int wanted = on ? PackageManager.COMPONENT_ENABLED_STATE_ENABLED : PackageManager.COMPONENT_ENABLED_STATE_DISABLED;
        // Only on a real change: Android unbinds a listener whose enabled state is set, even to
        // the same value, and doesn't bind it again by itself (see reconnectNotificationBridge).
        if (context.getPackageManager().getComponentEnabledSetting(bridge(context)) == wanted) {
            return;
        }
        context.getPackageManager().setComponentEnabledSetting(bridge(context), wanted, PackageManager.DONT_KILL_APP);
    }

    /**
     * Asks Android to connect the bridge again if it is on and has access. Android drops the
     * connection when the listener's enabled state changes or its process ends, and doesn't
     * always reconnect it; the desktop calls this at every start.
     */
    static void reconnectNotificationBridge(Context context) {
        if (Build.VERSION.SDK_INT < 24 || !notificationBridgeOn(context) || !notificationAccessGranted(context)) {
            return;
        }
        try {
            android.service.notification.NotificationListenerService.requestRebind(bridge(context));
        } catch (RuntimeException error) {
            android.util.Log.w("NotificationBridge", "requestRebind failed: " + error);
        }
    }

    static boolean notificationAccessGranted(Context context) {
        String enabled = Settings.Secure.getString(context.getContentResolver(), "enabled_notification_listeners");
        return enabled != null && enabled.contains(bridge(context).flattenToString());
    }

    private static void openNotificationAccess(Activity activity) {
        Intent intent;
        if (Build.VERSION.SDK_INT >= 30) {
            intent = new Intent(Settings.ACTION_NOTIFICATION_LISTENER_DETAIL_SETTINGS);
            intent.putExtra(Settings.EXTRA_NOTIFICATION_LISTENER_COMPONENT_NAME, bridge(activity).flattenToString());
        } else {
            intent = new Intent("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS");
        }
        try {
            activity.startActivity(intent);
        } catch (RuntimeException detailPageMissing) {
            activity.startActivity(new Intent("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS"));
        }
    }

    // --- restarting the desktop ---

    /** Ends the desktop's process, which takes its Linux processes with it. */
    static void stopDesktop(Activity activity) {
        ActivityManager manager = (ActivityManager) activity.getSystemService(Context.ACTIVITY_SERVICE);
        if (manager.getRunningAppProcesses() != null) {
            for (ActivityManager.RunningAppProcessInfo info : manager.getRunningAppProcesses()) {
                if (info.processName.equals(activity.getPackageName())) {
                    Process.killProcess(info.pid);
                }
            }
        }
    }

    /** Ends the desktop's process and starts it again, so it reads the settings anew. */
    static void restartDesktop(Activity activity) {
        stopDesktop(activity);
        Intent launch = activity.getPackageManager().getLaunchIntentForPackage(activity.getPackageName());
        if (launch == null) {
            Toast.makeText(activity, "Open Pocket Penguin to apply the changes.", Toast.LENGTH_LONG).show();
            return;
        }
        launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TASK);
        activity.startActivity(launch);
        activity.finish();
    }

    // --- layout, as in SettingsActivity ---

    private void heading(LinearLayout list, String text) {
        TextView view = new TextView(activity);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        view.setTypeface(Typeface.DEFAULT_BOLD);
        view.setTextColor(accentColor(activity));
        view.setPadding(0, dp(24), 0, 0);
        list.addView(view);
    }

    private void note(LinearLayout list, String text) {
        TextView view = new TextView(activity);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        view.setAlpha(0.7f);
        view.setPadding(0, dp(4), 0, 0);
        list.addView(view);
    }

    /** One radio group of `buttons`, labelled `labels`. */
    private void radios(LinearLayout list, RadioButton[] buttons, String[] labels) {
        RadioGroup group = new RadioGroup(activity);
        group.setPadding(0, dp(4), 0, 0);
        for (int i = 0; i < buttons.length; i++) {
            buttons[i] = new RadioButton(activity);
            buttons[i].setId(View.generateViewId());
            buttons[i].setText(labels[i]);
            buttons[i].setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
            buttons[i].setPadding(dp(4), dp(8), 0, dp(8));
            group.addView(buttons[i]);
        }
        list.addView(group);
    }

    private Switch toggle(LinearLayout list, String label) {
        Switch toggle = new Switch(activity);
        toggle.setText(label);
        toggle.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        toggle.setPadding(0, dp(12), 0, 0);
        list.addView(toggle);
        return toggle;
    }

    static int accentColor(Activity activity) {
        TypedValue value = new TypedValue();
        activity.getTheme().resolveAttribute(android.R.attr.colorAccent, value, true);
        return value.data;
    }

    private int dp(int value) {
        return Math.round(value * activity.getResources().getDisplayMetrics().density);
    }
}
