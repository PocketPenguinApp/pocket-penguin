package io.github.localdesktop;

import android.app.Activity;
import android.content.SharedPreferences;
import android.graphics.Typeface;
import android.os.Build;
import android.os.Bundle;
import android.text.InputType;
import android.text.util.Linkify;
import android.util.TypedValue;
import android.view.View;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.text.DateFormat;
import java.util.Date;

import org.json.JSONObject;

/**
 * Pocket Penguin's settings, opened from the app's page in Android's settings. It runs in its own
 * process, so a desktop that is stuck or keeps crashing can still be fixed from here.
 *
 * The desktop reads these when it starts (see `core::config` and `ApplicationContext`), and
 * writes what it starts with to the "defaults" preferences for "Restore defaults".
 */
public final class SettingsActivity extends Activity {
    static final String PREFERENCES = "settings";
    static final String DEFAULTS = "defaults";
    private static final String[] TEXTS = {"username", "check", "install", "launch", "sleep_minutes"};
    /** The on/off settings, by key; their defaults are in the defaults preferences. */
    private static final String[] SWITCHES = {"android_keyboard", "native_touch"};

    private final Switch[] switches = new Switch[SWITCHES.length];
    private final EditText[] texts = new EditText[TEXTS.length];
    private ConsentChoices choices;
    /** Android's child-process limit (`ChildProcessLimit`), or null where it doesn't apply. */
    private LinearLayout childProcessLimit;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (getActionBar() != null) {
            // Android 15 lays the page out under it; the title goes in the page instead.
            getActionBar().hide();
        }
        LinearLayout list = new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        list.setPadding(dp(16), dp(8), dp(16), dp(24));
        TextView title = new TextView(this);
        title.setText("Pocket Penguin settings");
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 28);
        title.setPadding(0, dp(24), 0, 0);
        list.addView(title);

        LinearLayout keyboardBox = Section.box(this, list, "Android keyboard");
        note(keyboardBox, "Your phone's keyboard comes up when a text field takes focus. Off: Squeekboard, the desktop's own on-screen keyboard.");
        switches[0] = Section.toggle(this, keyboardBox, "Use the Android keyboard");

        LinearLayout touchBox = Section.box(this, list, "Touch");
        note(touchBox, "Touches reach the desktop as touches, for touch-first desktops such as Plasma Mobile, which drag, flick and swipe from the edges themselves. Off: a touch is a mouse pointer, for desktops such as Xfce.");
        switches[1] = Section.toggle(this, touchBox, "Touch as touch");

        LinearLayout userBox = Section.box(this, list, "User");
        note(userBox, "Log in as this user. It has to exist in Linux first.");
        texts[0] = field(userBox, "User", false);

        LinearLayout sleepBox = Section.box(this, list, "Background");
        note(sleepBox, "When Pocket Penguin is in the background this long, Linux goes to sleep: every program pauses where it is and carries on when you come back. Nothing closes. Playing sound, a download or a package update keeps it awake, and the time counts from when they stop. 0 never sleeps.");
        texts[4] = field(sleepBox, "Sleep after (minutes)", false);
        texts[4].setInputType(InputType.TYPE_CLASS_NUMBER);

        // Android closing the desktop's programs behind the app's back: the same box as on the
        // consent screen, titled by what Android is doing rather than by the setting's name.
        if (ChildProcessLimit.applies()) {
            childProcessLimit = ChildProcessLimit.add(this, list);
        }

        // Linux updates, Steam and Android notifications: the consent screen's choices.
        choices = new ConsentChoices(this, list, updateStatus());

        LinearLayout commandsBox = Section.box(this, list, "Commands");
        note(commandsBox, "How Pocket Penguin checks for, installs and starts the desktop environment.");
        note(commandsBox, "/etc/localdesktop/localdesktop.toml in Linux, if there is one, overrides what it sets of these and the switches above: an installer there (such as the Plasma Mobile one) chooses its desktop that way.");
        texts[1] = field(commandsBox, "Check", true);
        texts[2] = field(commandsBox, "Install", true);
        texts[3] = field(commandsBox, "Launch", true);

        Button restore = new Button(this);
        restore.setText("Restore defaults");
        restore.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                SharedPreferences.Editor editor = getSharedPreferences(PREFERENCES, MODE_PRIVATE).edit();
                for (String key : SWITCHES) {
                    editor.remove(key);
                }
                for (String key : TEXTS) {
                    editor.remove(key);
                }
                editor.commit();
                load();
            }
        });
        Button restart = new Button(this);
        restart.setText("Restart Pocket Penguin");
        restart.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                save();
                restartDesktop();
            }
        });
        // Before the buttons, not after them: the answer to "what will this do?" has to arrive
        // before the thing that does it.
        note(list, "Changes apply the next time Pocket Penguin starts.");
        LinearLayout buttons = new LinearLayout(this);
        buttons.setPadding(0, dp(16), 0, 0);
        buttons.addView(restore);
        buttons.addView(restart);
        list.addView(buttons);

        LinearLayout aboutBox = Section.box(this, list, "About");
        note(aboutBox, "An Arch Linux ARM desktop on the Linux kernel your phone is already running: rootless, with "
                + "no ads, no tracking, no analytics and no crash reporting. Free software under the GPL-3.0.");
        // Linus Torvalds on the linux-kernel mailing list, 25 August 2000 (thread "SCO: thread
        // creation is about a thousand times faster than on native Linux").
        TextView quote = Section.body(this, aboutBox, "\u201cTalk is cheap. Show me the code.\u201d\n\u2014 Linus Torvalds");
        quote.setTypeface(Typeface.create(Typeface.SERIF, Typeface.ITALIC));
        quote.setTextSize(TypedValue.COMPLEX_UNIT_SP, 17);
        TextView links = Section.body(this, aboutBox,
                "Source and changes: https://github.com/PocketPenguinApp/pocket-penguin\n"
                + "F-Droid repository: https://pocketpenguinapp.github.io/fdroid\n"
                + "Child-process limit script: https://pocketpenguinapp.github.io/fdroid/fix-child-process-limit.sh");
        links.setAutoLinkMask(Linkify.WEB_URLS);
        links.setText(links.getText());
        note(aboutBox, "Built from the Local Desktop project's code, also GPL-3.0, and not endorsed by or affiliated "
                + "with it: github.com/localdesktop/localdesktop.github.io");
        // GPL-3 section 7(b), as applied by external/MaliBridge/NOTICE: the attribution has to appear
        // in the documentation (docs/third-party/malibridge/README.md) and wherever credits are
        // shown. This line is that second place, and it has to stay here for as long as a build can
        // ship the bridge — which is why it is written before any build does.
        TextView bridge = Section.body(this, aboutBox,
                "GPU bridge for phones whose GPU has no open driver: MaliBridge by ASEbrahim "
                + "(GPL-3.0-or-later), https://github.com/ASEbrahim/MaliBridge");
        bridge.setAutoLinkMask(Linkify.WEB_URLS);
        bridge.setText(bridge.getText());

        // Opens at the top, without a field taking focus and bringing up the keyboard.
        list.setFocusableInTouchMode(true);
        list.requestFocus();
        final ScrollView scroll = new ScrollView(this);
        scroll.addView(list);
        if (Build.VERSION.SDK_INT >= 30) {
            // Clear of the status and navigation bars, which Android 15 draws over the page.
            scroll.setOnApplyWindowInsetsListener(new View.OnApplyWindowInsetsListener() {
                @Override
                public WindowInsets onApplyWindowInsets(View view, WindowInsets insets) {
                    android.graphics.Insets bars = insets.getInsets(
                            WindowInsets.Type.systemBars() | WindowInsets.Type.ime());
                    view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                    return insets;
                }
            });
        }
        setContentView(scroll);
        load();
    }

    @Override
    protected void onPause() {
        super.onPause();
        save();
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Back from Android's settings or from Shizuku: the limit, Developer options and Shizuku's
        // permission can all have changed while this page was in the background.
        if (childProcessLimit != null) {
            ChildProcessLimit.refresh(this, childProcessLimit);
        }
    }

    /** What is set, and the defaults for the rest. */
    private void load() {
        SharedPreferences preferences = getSharedPreferences(PREFERENCES, MODE_PRIVATE);
        SharedPreferences defaults = getSharedPreferences(DEFAULTS, MODE_PRIVATE);
        for (int i = 0; i < SWITCHES.length; i++) {
            switches[i].setChecked(preferences.getBoolean(SWITCHES[i], defaults.getBoolean(SWITCHES[i], false)));
        }
        for (int i = 0; i < TEXTS.length; i++) {
            texts[i].setText(preferences.getString(TEXTS[i], defaults.getString(TEXTS[i], "")));
        }
    }

    /**
     * Keeps only what differs from the defaults, so a default that changes in an update still
     * reaches settings nobody touched.
     */
    private void save() {
        choices.save(false);
        SharedPreferences defaults = getSharedPreferences(DEFAULTS, MODE_PRIVATE);
        SharedPreferences.Editor editor = getSharedPreferences(PREFERENCES, MODE_PRIVATE).edit();
        for (int i = 0; i < SWITCHES.length; i++) {
            if (switches[i].isChecked() == defaults.getBoolean(SWITCHES[i], false)) {
                editor.remove(SWITCHES[i]);
            } else {
                editor.putBoolean(SWITCHES[i], switches[i].isChecked());
            }
        }
        for (int i = 0; i < TEXTS.length; i++) {
            String value = texts[i].getText().toString().trim();
            if (value.isEmpty() || value.equals(defaults.getString(TEXTS[i], null))) {
                editor.remove(TEXTS[i]);
            } else {
                editor.putString(TEXTS[i], value);
            }
        }
        // Written before the desktop restarts and reads them.
        editor.commit();
    }

    /** Ends the desktop's process, which takes its Linux processes with it, and starts it again. */
    private void restartDesktop() {
        ConsentChoices.restartDesktop(this);
    }

    /**
     * When Linux was last updated and checked, from the state file localdesktop-update writes in
     * the guest (/var/lib/localdesktop-update/state.json).
     */
    private String updateStatus() {
        JSONObject state;
        try {
            File file = GuestFiles.path(this, "var/lib/localdesktop-update/state.json");
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            try (InputStream in = new FileInputStream(file)) {
                byte[] buffer = new byte[4096];
                for (int n; (n = in.read(buffer)) > 0; ) {
                    bytes.write(buffer, 0, n);
                }
            }
            state = new JSONObject(bytes.toString("UTF-8"));
        } catch (Exception e) {
            return "Not checked yet: the first check runs a few minutes after the desktop starts.";
        }
        DateFormat format = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT);
        StringBuilder text = new StringBuilder();
        long updated = state.optLong("last_update", 0);
        String result = state.optString("last_update_result", "");
        if (updated == 0) {
            text.append("Last update: none through Pocket Penguin yet.");
        } else if (result.equals("ok")) {
            text.append("Last update: ").append(format.format(new Date(updated * 1000)))
                    .append(", ").append(state.optInt("last_update_count", 0)).append(" packages.");
        } else {
            text.append("Last update failed (").append(format.format(new Date(updated * 1000)))
                    .append("): ").append(result);
        }
        long checked = state.optLong("last_check", 0);
        if (checked != 0) {
            int pending = state.optInt("pending", 0);
            text.append("\nLast check: ").append(format.format(new Date(checked * 1000))).append(", ")
                    .append(pending == 0 ? "up to date." : pending + (pending == 1 ? " update" : " updates") + " waiting.");
        }
        return text.toString();
    }

    // One look for every choice on both screens: `Section` holds it.

    private void note(LinearLayout parent, String text) {
        Section.note(this, parent, text);
    }

    private EditText field(LinearLayout list, String label, boolean command) {
        TextView title = new TextView(this);
        title.setText(label);
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        title.setPadding(0, dp(16), 0, 0);
        list.addView(title);
        EditText edit = new EditText(this);
        // Empty until Local Desktop has started once and written its defaults; empty means those.
        edit.setHint("Default");
        edit.setTextSize(TypedValue.COMPLEX_UNIT_SP, command ? 13 : 16);
        if (command) {
            edit.setTypeface(Typeface.MONOSPACE);
            edit.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        } else {
            edit.setSingleLine(true);
            edit.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        }
        list.addView(edit);
        return edit;
    }

    private int accentColor() {
        TypedValue value = new TypedValue();
        getTheme().resolveAttribute(android.R.attr.colorAccent, value, true);
        return value.data;
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
