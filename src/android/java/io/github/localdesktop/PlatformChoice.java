package io.github.localdesktop;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.DialogInterface;
import android.content.SharedPreferences;
import android.os.StatFs;
import android.util.Log;
import android.view.View;
import android.widget.CompoundButton;
import android.widget.LinearLayout;
import android.widget.Button;
import android.widget.RadioButton;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.File;
import java.io.BufferedReader;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.util.ArrayList;
import java.util.List;

/**
 * Which Linux distribution and which desktop to install, on the consent screen and in the
 * settings.
 *
 * <p>The options are not written here. The app writes {@code files/platforms.json} from
 * {@code core::platform} at every start, before anything is installed, and this renders whatever
 * it finds — a second copy of those tables in Java would drift from the Rust one the first time a
 * package set changed. If the file is missing or unreadable, this falls back to the one
 * combination the app has always installed, so the screen is never empty.
 *
 * <p>The choice is stored as {@code platform_base} and {@code platform_session} in the settings
 * preferences, which {@code utils::settings} reads into {@code core::config::Choices}. It only
 * decides a <em>first</em> install: once a rootfs exists, {@code platform::for_start} prefers what
 * is installed, so nothing is ever reinstalled behind the user's back. That is also why an install
 * that already exists gets a line of text here instead of a picker — switching means deleting a
 * 2–8 GB rootfs, and that flow does not exist yet (docs/platforms.md §6).
 */
final class PlatformChoice {
    static final String BASE = "platform_base";
    static final String SESSION = "platform_session";
    private static final String CATALOGUE = "platforms.json";
    /** {@code core::switch::REQUEST_FILE}: what the desktop process reads at its next start. */
    private static final String REQUEST = "switch-request";
    private static final String TAG = "LocalDesktopPlatform";

    /** One distribution, as the catalogue describes it. */
    private static final class Base {
        String id = "";
        String name = "";
        boolean steam;
        boolean updates;
        // Whether this base has a rootfs on the phone. Published by the app from the filesystem;
        // never inferred from runningSession, which is empty for an install whose root carries no
        // guest config — Fedora's does not, and offering to "set up" it would be a lie.
        boolean present;
        // The desktop this base's own install is running, or empty when it is not installed.
        // Published per base by the app, because the settings process cannot read a guest config
        // and the active install's desktop is not this one's.
        String runningSession = "";
        final List<String> sessionIds = new ArrayList<>();
        final List<String> sessionNames = new ArrayList<>();
        final List<String> sessionLabels = new ArrayList<>();
        final List<Boolean> sessionHeavy = new ArrayList<>();
    }

    private final Activity activity;
    private final List<Base> bases;
    private final LinearLayout sessionBox;
    private final TextView identity;
    /** Only non-null once Linux is installed, alongside {@code apply}. */
    private final TextView pending;
    private final Button cancel;
    /** Null until Linux is installed: before that, the choice is saved with the other answers. */
    private final Button apply;
    private final List<RadioButton> baseButtons = new ArrayList<>();
    private final List<RadioButton> sessionButtons = new ArrayList<>();
    private int chosenBase;
    private int chosenSession;
    /** No picker was shown, so there is nothing to save. */
    private final boolean installed;

    PlatformChoice(Activity activity, LinearLayout list) {
        this.activity = activity;
        this.bases = read(activity);
        this.installed = GuestFiles.installed(activity);

        LinearLayout box = Section.box(activity, list, "Linux distribution and desktop");

        if (installed) {
            // An install exists. The pickers still work, but applying them is a different, and
            // partly destructive, operation — so it goes behind a button and a confirmation.
            Section.note(activity, box, "Running: " + describe(GuestFiles.base(activity))
                    + ". Each distribution you install keeps its own desktop and its own files, and"
                    + " you choose which one starts. Adding another takes a few GB; deleting one is"
                    + " offered separately, and says so plainly.");
        } else {
            Section.note(activity, box, "Which Linux to download and set up. The desktop packages"
                    + " come from that distribution's own mirrors, outside F-Droid's checks, the"
                    + " same way Arch Linux always has.");
        }

        for (int i = 0; i < bases.size(); i++) {
            final int index = i;
            Base entry = bases.get(i);
            StringBuilder label = new StringBuilder(entry.name);
            if (!entry.steam || !entry.updates) {
                List<String> missing = new ArrayList<>();
                if (!entry.steam) {
                    missing.add("Steam");
                }
                if (!entry.updates) {
                    missing.add("automatic Linux updates");
                }
                label.append(" — no ").append(join(missing, " and ")).append(" yet");
            }
            RadioButton button = new RadioButton(activity);
            button.setText(label.toString());
            button.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 15);
            button.setPadding(0, Section.dp(activity, 4), 0, Section.dp(activity, 4));
            button.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
                @Override
                public void onCheckedChanged(CompoundButton which, boolean checked) {
                    if (checked) {
                        select(index);
                    }
                }
            });
            box.addView(button);
            baseButtons.add(button);
        }

        sessionBox = new LinearLayout(activity);
        sessionBox.setOrientation(LinearLayout.VERTICAL);
        sessionBox.setPadding(Section.dp(activity, 12), Section.dp(activity, 8), 0, 0);
        box.addView(sessionBox);

        identity = Section.note(activity, box, "");

        // On an existing install the choice is applied by an explicit, named action: writing the
        // request file the desktop process reads at its next start.
        if (installed) {
            // What a choice already waiting to be applied says, and the way back out of it. A
            // written request used to leave a disabled button and no way to change or cancel it,
            // which strands anyone who picked the wrong desktop until the app next starts.
            pending = Section.note(activity, box, "");
            pending.setVisibility(View.GONE);
            apply = Section.action(activity, box, "Apply");
            apply.setOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View which) {
                    confirm();
                }
            });
            cancel = Section.action(activity, box, "Cancel this change");
            cancel.setVisibility(View.GONE);
            cancel.setOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View which) {
                    clearRequest();
                }
            });
        } else {
            apply = null;
            pending = null;
            cancel = null;
        }

        // What the app would install if the user changed nothing.
        SharedPreferences settings =
                activity.getSharedPreferences(SettingsActivity.PREFERENCES, Activity.MODE_PRIVATE);
        String storedBase = settings.getString(BASE, "");
        int start = 0;
        for (int i = 0; i < bases.size(); i++) {
            if (bases.get(i).id.equals(storedBase)) {
                start = i;
            }
        }
        baseButtons.get(start).setChecked(true);
        select(start);
    }

    /** Shows the sessions this base offers, and the name the pair goes by. */
    private void select(int index) {
        chosenBase = index;
        for (int i = 0; i < baseButtons.size(); i++) {
            if (i != index) {
                baseButtons.get(i).setChecked(false);
            }
        }
        Base base = bases.get(index);
        sessionBox.removeAllViews();
        sessionButtons.clear();
        for (int i = 0; i < base.sessionIds.size(); i++) {
            final int session = i;
            String text = base.sessionNames.get(i);
            if (Boolean.TRUE.equals(base.sessionHeavy.get(i))) {
                text += " — more processes, which Android's limit can cut short";
            }
            RadioButton button = new RadioButton(activity);
            button.setText(text);
            button.setTextSize(android.util.TypedValue.COMPLEX_UNIT_SP, 14);
            button.setOnCheckedChangeListener(new CompoundButton.OnCheckedChangeListener() {
                @Override
                public void onCheckedChanged(CompoundButton which, boolean checked) {
                    if (checked) {
                        chosenSession = session;
                        for (int j = 0; j < sessionButtons.size(); j++) {
                            if (j != session) {
                                sessionButtons.get(j).setChecked(false);
                            }
                        }
                        showIdentity();
                        // Separately, and not through showIdentity(): the button that performs the
                        // operation must never depend on whether a descriptive line could be drawn.
                        showApply();
                    }
                }
            });
            sessionBox.addView(button);
            sessionButtons.add(button);
        }
        // Start on the desktop this base's own install is running, so selecting Fedora shows
        // Fedora's desktop rather than the running install's. Falls back to the first offered.
        chosenSession = 0;
        int running = base.sessionIds.indexOf(base.runningSession);
        if (running >= 0) {
            chosenSession = running;
        }
        if (!sessionButtons.isEmpty()) {
            sessionButtons.get(chosenSession).setChecked(true);
        }
        showIdentity();
        showApply();
    }

    private void showIdentity() {
        if (identity == null) {
            return;
        }
        Base base = bases.get(chosenBase);
        if (chosenSession >= base.sessionLabels.size()) {
            identity.setText("");
            identity.setVisibility(View.GONE);
            return;
        }
        identity.setVisibility(View.VISIBLE);
        identity.setText("This is known as " + base.sessionLabels.get(chosenSession)
                + ". Pocket Penguin keeps its own name and icon; that can be changed later.");
    }

    /** Adds the choice to an editor the caller commits. Does nothing once Linux is installed. */
    void save(SharedPreferences.Editor editor) {
        if (installed || bases.isEmpty()) {
            return;
        }
        Base base = bases.get(chosenBase);
        editor.putString(BASE, base.id);
        if (chosenSession < base.sessionIds.size()) {
            editor.putString(SESSION, base.sessionIds.get(chosenSession));
        }
    }

    /**
     * Shows what applying would do to the install the user has selected — which is not necessarily
     * the one running. With two installs there are four different answers, and labelling them all
     * "Apply" would hide which of them is about to happen.
     */
    private void showApply() {
        if (apply == null) {
            return;
        }
        Base base = bases.get(chosenBase);
        String session = chosenSession < base.sessionIds.size()
                ? base.sessionIds.get(chosenSession) : "";
        boolean active = base.id.equals(GuestFiles.base(activity));
        boolean baseInstalled = base.present;
        // An install whose desktop is unknown counts as "a different desktop": re-applying is
        // harmless (the packages are checked, not reinstalled) and claiming a match would hide the
        // only control that can set one.
        boolean sameSession = !base.runningSession.isEmpty() && base.runningSession.equals(session);

        // A request already waiting is shown first: it, not the radios, is what the next start will
        // act on, and it can be replaced or cancelled.
        String waiting = readRequest();
        if (pending != null) {
            if (waiting.isEmpty()) {
                pending.setVisibility(View.GONE);
            } else {
                pending.setVisibility(View.VISIBLE);
                pending.setText("Waiting to be applied: " + describeRequest(waiting)
                        + ". It happens the next time the app starts, and you can change or cancel"
                        + " it until then.");
            }
        }
        if (cancel != null) {
            cancel.setVisibility(waiting.isEmpty() ? View.GONE : View.VISIBLE);
        }

        if (!baseInstalled) {
            // Not on the phone at all: this is an install, and confirm() asks keep-or-replace.
            apply.setVisibility(View.VISIBLE);
            apply.setText("Set up " + base.name);
            return;
        }
        if (!sameSession) {
            // Installed, but with a different desktop. Naming the distribution matters here: this
            // changes Fedora's desktop while Arch may be the one running.
            apply.setVisibility(View.VISIBLE);
            apply.setText("Change " + base.name + "'s desktop");
            return;
        }
        if (!active) {
            // Installed with this very desktop, just not the one that starts.
            apply.setVisibility(View.VISIBLE);
            apply.setText("Start " + base.name + " from now on");
            return;
        }
        // Installed, this desktop, already running: nothing to apply.
        apply.setVisibility(View.GONE);
    }

    /** The request waiting to be applied, or an empty string. */
    private String readRequest() {
        File file = new File(activity.getFilesDir(), REQUEST);
        try (BufferedReader reader = new BufferedReader(new InputStreamReader(
                new FileInputStream(file), "UTF-8"))) {
            String line = reader.readLine();
            return line == null ? "" : line.trim();
        } catch (IOException absent) {
            return "";
        }
    }

    /** "Fedora with Xfce", from the two or three words in a request line. */
    private String describeRequest(String request) {
        String[] words = request.split("\\s+");
        String baseName = words.length > 0 ? describe(words[0]) : request;
        if (words.length < 2) {
            return baseName;
        }
        for (Base base : bases) {
            if (!base.id.equals(words[0])) {
                continue;
            }
            int index = base.sessionIds.indexOf(words[1]);
            if (index >= 0) {
                return baseName + " with " + base.sessionNames.get(index);
            }
        }
        return baseName;
    }

    /** Drops a request that has not been applied yet, so a wrong choice is not a one-way door. */
    private void clearRequest() {
        File file = new File(activity.getFilesDir(), REQUEST);
        if (file.exists() && !file.delete()) {
            Log.w(TAG, "Could not remove the pending request");
            Toast.makeText(activity, "Could not cancel the change.", Toast.LENGTH_LONG).show();
            return;
        }
        Toast.makeText(activity, "The change was cancelled.", Toast.LENGTH_SHORT).show();
        showApply();
    }

    /** Free space on the phone, in whole gigabytes — a number that can be measured honestly. */
    private String freeSpace() {
        try {
            StatFs stat = new StatFs(activity.getFilesDir().getAbsolutePath());
            long bytes = stat.getAvailableBytes();
            return (bytes / (1024L * 1024L * 1024L)) + " GB free on this phone";
        } catch (RuntimeException unavailable) {
            Log.w(TAG, "Could not read the free space: " + unavailable);
            return "";
        }
    }

    /** States plainly what the choice will do, then asks. Nothing is written until "yes". */
    private void confirm() {
        Base base = bases.get(chosenBase);
        final String baseId = base.id;
        final String sessionId = chosenSession < base.sessionIds.size()
                ? base.sessionIds.get(chosenSession) : "";
        String name = chosenSession < base.sessionNames.size()
                ? base.sessionNames.get(chosenSession) : base.name;
        final String current = describe(GuestFiles.base(activity));
        boolean baseInstalled = base.present;
        boolean sameSession = !base.runningSession.isEmpty()
                && base.runningSession.equals(sessionId);

        if (baseInstalled && sameSession) {
            // Already installed with this desktop: this only changes which install starts. Nothing
            // is downloaded and nothing is removed, so it does not need a warning, just a sentence.
            new AlertDialog.Builder(activity)
                    .setTitle("Start " + base.name + " from now on?")
                    .setMessage(base.name + " is already set up with " + name + ". It becomes the"
                            + " one that starts; " + current + " stays exactly as it is and you can"
                            + " switch back whenever you like.")
                    .setNegativeButton("Cancel", null)
                    .setPositiveButton("Start " + base.name, new DialogInterface.OnClickListener() {
                        @Override
                        public void onClick(DialogInterface dialog, int which) {
                            request(baseId, sessionId, false);
                        }
                    })
                    .show();
            return;
        }

        if (baseInstalled) {
            // Installed, different desktop. Not destructive, and it should not read as though it
            // were — and it names the distribution, because this may not be the running one.
            new AlertDialog.Builder(activity)
                    .setTitle("Change " + base.name + "'s desktop to " + name + "?")
                    .setMessage("Everything in the " + base.name + " install stays: your files, the"
                            + " programs you added, your settings. " + name + "'s packages are"
                            + " downloaded and installed the next time " + base.name + " starts,"
                            + " which takes a while and needs a network connection.")
                    .setNegativeButton("Cancel", null)
                    .setPositiveButton("Change the desktop", new DialogInterface.OnClickListener() {
                        @Override
                        public void onClick(DialogInterface dialog, int which) {
                            request(baseId, sessionId, false);
                        }
                    })
                    .show();
            return;
        }

        // A different distribution: two genuinely different operations, so both are offered and
        // neither is hidden behind the other. Keeping both is the safe one and gets the plain
        // button; deleting says what it deletes.
        String free = freeSpace();
        new AlertDialog.Builder(activity)
                .setTitle("Add " + base.name + ", or replace " + current + "?")
                .setMessage("Keep both: " + base.name + " is set up in its own space and " + current
                        + " stays exactly as it is. You choose which one starts when the app opens,"
                        + " and only one runs at a time. Each install takes a few GB"
                        + (free.isEmpty() ? "." : " — " + free + ".") + "\n\n"
                        + "Replace: everything in " + current + " is deleted — the programs you"
                        + " installed, your home directory, and any settings you changed inside"
                        + " Linux. This cannot be undone, and the app has no backup of it.\n\n"
                        + "Either way, nothing happens until you start the app again.")
                .setNegativeButton("Cancel", null)
                .setNeutralButton("Delete " + current, new DialogInterface.OnClickListener() {
                    @Override
                    public void onClick(DialogInterface dialog, int which) {
                        confirmDeletion(baseId, sessionId, current);
                    }
                })
                .setPositiveButton("Keep both", new DialogInterface.OnClickListener() {
                    @Override
                    public void onClick(DialogInterface dialog, int which) {
                        request(baseId, sessionId, false);
                    }
                })
                .show();
    }

    /**
     * The second ask before a deletion. One tap on a dialog is not enough for an operation with no
     * undo, and the two dialogs say different things: this one names only what is destroyed.
     */
    private void confirmDeletion(final String baseId, final String sessionId, String current) {
        new AlertDialog.Builder(activity)
                .setTitle("Delete " + current + "?")
                .setMessage("Everything in it goes: the programs you installed, your home"
                        + " directory, and any settings you changed inside Linux. The app keeps no"
                        + " backup and this cannot be undone.")
                .setNegativeButton("Keep it", null)
                .setPositiveButton("Delete it", new DialogInterface.OnClickListener() {
                    @Override
                    public void onClick(DialogInterface dialog, int which) {
                        request(baseId, sessionId, true);
                    }
                })
                .show();
    }

    /**
     * Writes the request the desktop process acts on at its next start ({@code
     * core::switch::REQUEST_FILE}), by a rename so that process can never read half a line.
     *
     * <p>A file, not a preference: the settings run in their own process and preferences are cached
     * per process, so a stale read here would delete a rootfs on out-of-date information.
     */
    private void request(String baseId, String sessionId, boolean replace) {
        File target = new File(activity.getFilesDir(), REQUEST);
        File temporary = new File(activity.getFilesDir(), REQUEST + ".tmp");
        try (FileOutputStream out = new FileOutputStream(temporary)) {
            // The third word decides whether the old install is deleted. Anything but "replace"
            // keeps it (`core::switch::Mode`), so a half-written file can never destroy anything.
            out.write((baseId + " " + sessionId + (replace ? " replace" : " keep") + "\n")
                    .getBytes("UTF-8"));
            out.getFD().sync();
        } catch (IOException error) {
            Log.w(TAG, "Could not write " + REQUEST + ": " + error);
            Toast.makeText(activity, "Could not save that choice", Toast.LENGTH_LONG).show();
            return;
        }
        if (!temporary.renameTo(target)) {
            Log.w(TAG, "Could not put " + REQUEST + " in place");
            Toast.makeText(activity, "Could not save that choice", Toast.LENGTH_LONG).show();
            return;
        }
        // The preferences follow, so the picker opens on this choice next time.
        activity.getSharedPreferences(SettingsActivity.PREFERENCES, Activity.MODE_PRIVATE)
                .edit()
                .putString(BASE, baseId)
                .putString(SESSION, sessionId)
                .apply();
        Toast.makeText(activity, "This happens the next time the app starts",
                Toast.LENGTH_LONG).show();
        // Re-render rather than disable: the screen now shows what is waiting, and offers to
        // change or cancel it. Disabling the button left no way back from a wrong choice.
        showApply();
    }

    private String describe(String baseId) {
        for (Base base : bases) {
            if (base.id.equals(baseId)) {
                return base.name;
            }
        }
        return baseId;
    }

    private static String join(List<String> parts, String separator) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < parts.size(); i++) {
            if (i > 0) {
                out.append(separator);
            }
            out.append(parts.get(i));
        }
        return out.toString();
    }

    /**
     * The catalogue the app wrote, or the one combination it has always installed if that file is
     * missing or damaged — an empty screen would leave the user with no way to continue.
     */
    private static List<Base> read(Activity activity) {
        List<Base> bases = new ArrayList<>();
        File file = new File(activity.getFilesDir(), CATALOGUE);
        try (FileInputStream in = new FileInputStream(file)) {
            byte[] bytes = new byte[(int) Math.min(file.length(), 1 << 20)];
            int length = in.read(bytes);
            JSONObject root = new JSONObject(new String(bytes, 0, Math.max(length, 0), "UTF-8"));
            JSONArray list = root.getJSONArray("bases");
            for (int i = 0; i < list.length(); i++) {
                JSONObject entry = list.getJSONObject(i);
                Base base = new Base();
                base.id = entry.getString("id");
                base.name = entry.getString("name");
                base.runningSession = entry.optString("runningSession", "");
                base.present = entry.optBoolean("present", false);
                base.steam = entry.optBoolean("steam", false);
                base.updates = entry.optBoolean("updates", false);
                JSONArray sessions = entry.getJSONArray("sessions");
                for (int j = 0; j < sessions.length(); j++) {
                    JSONObject session = sessions.getJSONObject(j);
                    base.sessionIds.add(session.getString("id"));
                    base.sessionNames.add(session.getString("name"));
                    base.sessionLabels.add(session.optString("label", session.getString("name")));
                    base.sessionHeavy.add(session.optBoolean("heavy", false));
                }
                if (!base.sessionIds.isEmpty()) {
                    bases.add(base);
                }
            }
        } catch (IOException | RuntimeException | org.json.JSONException error) {
            Log.w(TAG, "No usable " + CATALOGUE + ", offering the default only: " + error);
        }
        if (bases.isEmpty()) {
            Base arch = new Base();
            arch.id = "arch";
            arch.name = "Arch Linux ARM";
            arch.steam = true;
            arch.updates = true;
            arch.sessionIds.add("xfce");
            arch.sessionNames.add("Xfce");
            arch.sessionLabels.add("Arch Linux ARM");
            arch.sessionHeavy.add(false);
            bases.add(arch);
        }
        return bases;
    }
}
