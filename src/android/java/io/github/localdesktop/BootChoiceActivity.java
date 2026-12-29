package io.github.localdesktop;

import android.app.Activity;
import android.content.Context;
import android.graphics.Color;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.CheckBox;
import android.widget.CompoundButton;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/**
 * Which installed Linux to start, when there is more than one.
 *
 * <p>This is the app's boot menu, and the comparison to stop making is GRUB: a bootloader list is
 * built for a keyboard and a five-second timeout, and both are wrong here. The phone is held in one
 * hand, often folded, so every entry is a full-width row at least 72dp tall that can be hit with a
 * thumb, there is no timeout racing the user, and the reading order is name first, detail second.
 *
 * <p>It appears only when two or more installs exist. With one install — which is every user until
 * they add a second — the app starts exactly as it always has and this class is never constructed.
 *
 * <p><b>Two steps, distribution first.</b> A flat list of pairs reads badly as soon as a
 * distribution offers more than one desktop: the rows repeat the distribution's name, and an
 * edition name like "Arch Linux ARM" hides which desktop it would start, so the user cannot see
 * the thing they are choosing — the first phone to hold two installs showed "Arch Linux ARM" and
 * "Fedora + KDE Plasma Mobile" side by side, which names the desktop on one row and not the other.
 * Step one asks which Linux, step two asks which desktop on it. The desktop step is also where a
 * desktop is *changed*, which is why it lists every desktop the base can run rather than only the
 * one it last started.
 *
 * <p>The choice is written to {@code files/switch-request} as a "keep" request, so the ordinary
 * switch path carries it out: nothing here deletes anything, and nothing here needs to know how an
 * install is activated.
 */
public final class BootChoiceActivity extends Activity {
    private static final String TAG = "LocalDesktopBootChoice";
    private static final String CATALOGUE = "platforms.json";
    private static final String REQUEST = "switch-request";
    /** Set when the user ticks "start this one from now on"; read before the menu is shown. */
    static final String SKIP = "boot_choice_skip";

    /** One desktop a base can run. */
    private static final class Desk {
        String sessionId = "";
        String name = "";
        /** The desktop this install last started, so the menu can say so instead of guessing. */
        boolean running;
    }

    /** One installed distribution, with every desktop it can run. */
    private static final class Install {
        String baseId = "";
        String name = "";
        boolean active;
        final List<Desk> desks = new ArrayList<>();
    }

    private boolean remember;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        List<Install> installs = installed(this);
        if (installs.size() < 2) {
            // Nothing to choose between: never show a menu with one option on it.
            finish();
            return;
        }
        showDistributions(installs);
    }

    /** Step one: which Linux. */
    private void showDistributions(final List<Install> installs) {
        LinearLayout page = page();
        page.addView(heading("Select a Linux Distro"));
        page.addView(note("Each one is installed separately on this phone. Only one runs at a time;"
                + " the other is left exactly as you left it."));
        for (final Install install : installs) {
            page.addView(row(install.name, install.active ? "Started last time" : "Installed",
                    new View.OnClickListener() {
                        @Override
                        public void onClick(View view) {
                            showDesktops(install);
                        }
                    }));
        }
        setContentView(scrolled(page));
    }

    /**
     * Step two: which desktop on the chosen Linux. Every desktop the base can run is listed, not
     * only the installed one — picking another is how a desktop is changed, and the switch path
     * installs what that desktop needs.
     */
    private void showDesktops(final Install install) {
        LinearLayout page = page();
        page.addView(heading("Select a Desktop Environment"));
        page.addView(note("On " + install.name + ". The one it used last is marked. Choosing another"
                + " changes this install's desktop, and may need to download packages the first"
                + " time."));
        for (final Desk desk : install.desks) {
            page.addView(row(desk.name, desk.running ? "Used last time" : "Switches to this desktop",
                    new View.OnClickListener() {
                        @Override
                        public void onClick(View view) {
                            choose(install.baseId, desk.sessionId);
                        }
                    }));
        }

        final CheckBox skip = new CheckBox(this);
        skip.setText("Start this one from now on, without asking");
        skip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        skip.setMinHeight(Section.dp(this, 48));
        skip.setPadding(Section.dp(this, 8), Section.dp(this, 16), 0, 0);
        skip.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
            @Override
            public void onCheckedChanged(CompoundButton button, boolean checked) {
                remember = checked;
            }
        });
        page.addView(skip);

        TextView hint = new TextView(this);
        hint.setText("You can change this later in the app's settings.");
        hint.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12);
        hint.setPadding(Section.dp(this, 8), Section.dp(this, 4), 0, 0);
        page.addView(hint);

        // A way back that does not depend on the system back gesture, which is easy to miss on a
        // phone held one-handed and is not visible at all while the desktop is fullscreen.
        page.addView(row("Select a different Linux Distro", "Back to the list",
                new View.OnClickListener() {
                    @Override
                    public void onClick(View view) {
                        showDistributions(installed(BootChoiceActivity.this));
                    }
                }));
        setContentView(scrolled(page));
    }

    private LinearLayout page() {
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        int pad = Section.dp(this, 20);
        page.setPadding(pad, pad, pad, pad);
        return page;
    }

    private ScrollView scrolled(View page) {
        ScrollView scroller = new ScrollView(this);
        scroller.addView(page);
        return scroller;
    }

    private TextView heading(String text) {
        TextView heading = new TextView(this);
        heading.setText(text);
        heading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22);
        heading.setPadding(0, Section.dp(this, 8), 0, Section.dp(this, 4));
        return heading;
    }

    private TextView note(String text) {
        TextView note = new TextView(this);
        note.setText(text);
        note.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        note.setPadding(0, 0, 0, Section.dp(this, 16));
        return note;
    }

    /** One tappable choice: big enough for a thumb, name first, detail under it. */
    private View row(String title, String detail, View.OnClickListener onClick) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setMinimumHeight(Section.dp(this, 72));
        int pad = Section.dp(this, 16);
        row.setPadding(pad, pad, pad, pad);

        GradientDrawable frame = new GradientDrawable();
        frame.setCornerRadius(Section.dp(this, 12));
        frame.setStroke(Section.dp(this, 1), Section.accent(this));
        frame.setColor(Color.TRANSPARENT);
        row.setBackground(frame);

        LinearLayout.LayoutParams spacing = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        spacing.bottomMargin = Section.dp(this, 12);
        row.setLayoutParams(spacing);

        ImageView mark = new ImageView(this);
        mark.setImageResource(android.R.drawable.sym_def_app_icon);
        int size = Section.dp(this, 40);
        LinearLayout.LayoutParams markSize = new LinearLayout.LayoutParams(size, size);
        markSize.rightMargin = Section.dp(this, 16);
        mark.setLayoutParams(markSize);
        row.addView(mark);

        LinearLayout text = new LinearLayout(this);
        text.setOrientation(LinearLayout.VERTICAL);
        row.addView(text);

        TextView name = new TextView(this);
        name.setText(title);
        name.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        text.addView(name);

        TextView under = new TextView(this);
        under.setText(detail);
        under.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        text.addView(under);

        row.setClickable(true);
        row.setOnClickListener(onClick);
        return row;
    }

    /**
     * Writes the choice as an ordinary "keep" switch request and closes. The desktop process acts
     * on it at the start that follows, which is the same path the settings use — this screen has no
     * privileges of its own and can delete nothing.
     */
    private void choose(String baseId, String sessionId) {
        File target = new File(getFilesDir(), REQUEST);
        File temporary = new File(getFilesDir(), REQUEST + ".tmp");
        try (FileOutputStream out = new FileOutputStream(temporary)) {
            out.write((baseId + " " + sessionId + " keep\n").getBytes("UTF-8"));
            out.getFD().sync();
        } catch (IOException error) {
            Log.w(TAG, "Could not write " + REQUEST + ": " + error);
        }
        if (!temporary.renameTo(target)) {
            Log.w(TAG, "Could not put " + REQUEST + " in place");
        }
        if (remember) {
            getSharedPreferences(SettingsActivity.PREFERENCES, MODE_PRIVATE)
                    .edit()
                    .putBoolean(SKIP, true)
                    .apply();
        }
        setResult(RESULT_OK);
        // The desktop process is sitting on the waiting page: stop it and bring it back, so it
        // reads the request. The same step the consent screen takes after it is answered.
        ConsentChoices.restartDesktop(this);
    }

    /** Whether the menu has anything to ask: two or more installs, and not switched off. */
    static boolean needed(Context context) {
        if (context.getSharedPreferences(SettingsActivity.PREFERENCES, MODE_PRIVATE)
                .getBoolean(SKIP, false)) {
            return false;
        }
        return installed(context).size() >= 2;
    }

    /**
     * The installs on disk, from the catalogue the app publishes crossed with what is actually
     * there. A rootfs is "there" when its {@code usr} directory is, the same test the Rust side
     * uses — PRoot's link2symlink store makes anything else unreliable from outside the guest.
     */
    private static List<Install> installed(Context context) {
        List<Install> found = new ArrayList<>();
        String activeBase = GuestFiles.base(context);
        String activeSession = GuestFiles.session(context);
        File catalogue = new File(context.getFilesDir(), CATALOGUE);
        try (FileInputStream in = new FileInputStream(catalogue)) {
            byte[] bytes = new byte[(int) Math.min(catalogue.length(), 1 << 20)];
            int length = in.read(bytes);
            JSONObject root = new JSONObject(new String(bytes, 0, Math.max(length, 0), "UTF-8"));
            JSONArray bases = root.getJSONArray("bases");
            for (int i = 0; i < bases.length(); i++) {
                JSONObject base = bases.getJSONObject(i);
                File rootfs = new File(context.getFilesDir(), base.getString("installed"));
                if (!new File(rootfs, "usr").isDirectory()) {
                    continue;
                }
                Install install = new Install();
                install.baseId = base.getString("id");
                install.name = base.getString("name");
                install.active = install.baseId.equals(activeBase);
                // What this install last started. The marker is the authority for the active one;
                // for the others the catalogue carries what the app recorded, and an empty answer
                // simply leaves no row marked rather than marking the wrong one.
                String running = install.active
                        ? activeSession
                        : base.optString("runningSession", "");
                JSONArray sessions = base.getJSONArray("sessions");
                for (int j = 0; j < sessions.length(); j++) {
                    JSONObject candidate = sessions.getJSONObject(j);
                    Desk desk = new Desk();
                    desk.sessionId = candidate.getString("id");
                    desk.name = candidate.getString("name");
                    desk.running = desk.sessionId.equals(running);
                    install.desks.add(desk);
                }
                if (!install.desks.isEmpty()) {
                    found.add(install);
                }
            }
        } catch (IOException | RuntimeException | org.json.JSONException error) {
            Log.w(TAG, "Could not read " + CATALOGUE + ": " + error);
        }
        return found;
    }
}
