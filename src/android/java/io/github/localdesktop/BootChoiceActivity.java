package io.github.localdesktop;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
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

    /** One installed platform, as the menu shows it. */
    private static final class Entry {
        String baseId = "";
        String sessionId = "";
        String name = "";
        String label = "";
        boolean active;
    }

    private boolean remember;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        List<Entry> entries = installed(this);
        if (entries.size() < 2) {
            // Nothing to choose between: never show a menu with one option on it.
            finish();
            return;
        }
        setContentView(build(entries));
    }

    private View build(List<Entry> entries) {
        ScrollView scroller = new ScrollView(this);
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        int pad = Section.dp(this, 20);
        page.setPadding(pad, pad, pad, pad);
        scroller.addView(page);

        TextView heading = new TextView(this);
        heading.setText("Which Linux do you want to start?");
        heading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22);
        heading.setPadding(0, Section.dp(this, 8), 0, Section.dp(this, 4));
        page.addView(heading);

        TextView note = new TextView(this);
        note.setText("Both are installed on this phone. Only one runs at a time; the other is left"
                + " exactly as you left it.");
        note.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        note.setPadding(0, 0, 0, Section.dp(this, 16));
        page.addView(note);

        for (final Entry entry : entries) {
            page.addView(row(entry));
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

        return scroller;
    }

    /** One tappable install: big enough for a thumb, name first, detail under it. */
    private View row(final Entry entry) {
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
        name.setText(entry.label.isEmpty() ? entry.name : entry.label);
        name.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        text.addView(name);

        TextView detail = new TextView(this);
        detail.setText(entry.active ? "Started last time" : "Installed");
        detail.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        text.addView(detail);

        row.setClickable(true);
        row.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                choose(entry);
            }
        });
        return row;
    }

    /**
     * Writes the choice as an ordinary "keep" switch request and closes. The desktop process acts
     * on it at the start that follows, which is the same path the settings use — this screen has no
     * privileges of its own and can delete nothing.
     */
    private void choose(Entry entry) {
        File target = new File(getFilesDir(), REQUEST);
        File temporary = new File(getFilesDir(), REQUEST + ".tmp");
        try (FileOutputStream out = new FileOutputStream(temporary)) {
            out.write((entry.baseId + " " + entry.sessionId + " keep\n").getBytes("UTF-8"));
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
    private static List<Entry> installed(Context context) {
        List<Entry> found = new ArrayList<>();
        String activeBase = GuestFiles.base(context);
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
                Entry entry = new Entry();
                entry.baseId = base.getString("id");
                entry.name = base.getString("name");
                entry.active = entry.baseId.equals(activeBase);
                // The desktop this install last used, when the marker names one; otherwise the
                // first the catalogue offers for it.
                String session = entry.active ? GuestFiles.session(context) : "";
                JSONArray sessions = base.getJSONArray("sessions");
                for (int j = 0; j < sessions.length(); j++) {
                    JSONObject candidate = sessions.getJSONObject(j);
                    boolean matches = session.isEmpty()
                            ? j == 0
                            : session.equals(candidate.getString("id"));
                    if (matches) {
                        entry.sessionId = candidate.getString("id");
                        entry.label = candidate.optString("label", entry.name);
                        break;
                    }
                }
                if (!entry.sessionId.isEmpty()) {
                    found.add(entry);
                }
            }
        } catch (IOException | RuntimeException | org.json.JSONException error) {
            Log.w(TAG, "Could not read " + CATALOGUE + ": " + error);
        }
        return found;
    }
}
