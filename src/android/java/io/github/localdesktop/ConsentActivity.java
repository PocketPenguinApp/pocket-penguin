package io.github.localdesktop;

import android.app.Activity;
import android.app.ActivityManager;
import android.os.Build;
import android.graphics.Typeface;
import android.os.Bundle;
import android.text.util.Linkify;
import android.util.TypedValue;
import android.view.View;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.io.File;

/**
 * The consent screen: what Pocket Penguin may download, asked before it downloads anything. The
 * desktop brings it up while the question is unanswered (`utils::consent`) and waits; nothing is
 * set up until then (`proot::setup`). It runs in the settings process: answering restarts the
 * desktop's process, which then reads the answers.
 *
 * Declining is as easy as accepting: "Not now" (or Back) closes Pocket Penguin, and it asks again
 * on the next start. The choices can be changed later in the settings.
 */
public final class ConsentActivity extends Activity {
    private ConsentChoices choices;
    /** Android's child process limit (`ChildProcessLimit`), or null where it doesn't apply. */
    private LinearLayout childProcessLimit;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (getActionBar() != null) {
            getActionBar().hide();
        }
        // An install from before this screen existed already holds Linux.
        boolean installed = new File(getFilesDir(), "arch/usr").isDirectory();

        LinearLayout list = new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        list.setPadding(dp(16), dp(8), dp(16), dp(24));
        TextView title = new TextView(this);
        title.setText("Welcome to Pocket Penguin");
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 28);
        title.setPadding(0, dp(24), 0, 0);
        list.addView(title);

        TextView intro = new TextView(this);
        intro.setText("Pocket Penguin is an Arch Linux ARM desktop sitting on the Linux kernel used by your Android "
                + "phone. It's FOSS (GPL-3.0).");
        intro.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        intro.setPadding(0, dp(12), 0, 0);
        list.addView(intro);

        // Linus Torvalds on the linux-kernel mailing list, 25 August 2000 (thread "SCO: thread
        // creation is about a thousand times faster than on native Linux").
        TextView quote = new TextView(this);
        quote.setText("\u201cTalk is cheap. Show me the code.\u201d\n\u2014 Linus Torvalds");
        quote.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18);
        quote.setTypeface(Typeface.create(Typeface.SERIF, Typeface.ITALIC));
        quote.setPadding(dp(16), dp(16), dp(16), dp(4));
        list.addView(quote);
        TextView repository = new TextView(this);
        repository.setText("Pocket Penguin's F-Droid repository: https://pocketpenguinapp.github.io/fdroid");
        repository.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        repository.setAutoLinkMask(Linkify.WEB_URLS);
        repository.setPadding(dp(16), dp(4), dp(16), 0);
        list.addView(repository);

        heading(list, "Private");
        note(list, "Pocket Penguin has no ads, no tracking, no analytics and no crash reporting. It sends nothing about "
                + "you anywhere. Nothing is downloaded until a choice is made below, and everything optional starts off.");

        heading(list, "Rootless");
        note(list, "The ideal mobile Linux experience would be a fully Linux device, such as one running Nura "
                + "(formerly postmarketOS). Pocket Penguin is intended to be the next best thing: a Linux environment "
                + "on any Android device, even without root access.");

        heading(list, "Linux");
        if (installed) {
            note(list, "Linux is already installed on this phone. Pocket Penguin now asks before downloading anything "
                    + "beyond what the desktop needs.");
            note(list, "At each start, Pocket Penguin installs any desktop packages that are missing, from the Arch "
                    + "Linux ARM package mirrors, and its own Linux programs (the GPU driver and helpers it builds "
                    + "from its source code) from its F-Droid repository's website, outside F-Droid's checks.");
        } else {
            note(list, "The app doesn't contain Linux: it has to download it. \"Download and set up\" downloads the "
                    + "Arch Linux ARM base system from GitHub, the desktop and its programs from the Arch Linux "
                    + "ARM package mirrors, and Pocket Penguin's own Linux programs (the GPU driver and helpers it "
                    + "builds from its source code) from its F-Droid repository's website. It's a large download: "
                    + "Wi-Fi is best. This software comes from outside "
                    + "F-Droid and isn't checked by F-Droid.");
        }

        // The choices start here, each one a box of the same shape (`Section`). This one comes
        // first because without it Android closes the desktop minutes after it starts.
        if (ChildProcessLimit.applies()) {
            childProcessLimit = ChildProcessLimit.add(this, list);
        }

        choices = new ConsentChoices(this, list, null);

        note(list, "\nThese can be changed later in Pocket Penguin's settings: Android's App info > Pocket Penguin > "
                + "Additional settings in the app.");

        Button decline = new Button(this);
        decline.setText("Not now");
        decline.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                decline();
            }
        });
        Button accept = new Button(this);
        accept.setText(installed ? "Continue" : "Download and set up");
        accept.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                choices.save(true);
                ConsentChoices.restartDesktop(ConsentActivity.this);
            }
        });
        // Side by side and the same size: neither answer is the easier one.
        LinearLayout buttons = new LinearLayout(this);
        buttons.setPadding(0, dp(24), 0, 0);
        LinearLayout.LayoutParams half = new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f);
        buttons.addView(decline, half);
        buttons.addView(accept, new LinearLayout.LayoutParams(half));
        list.addView(buttons);

        final ScrollView scroll = new ScrollView(this);
        scroll.addView(list);
        if (Build.VERSION.SDK_INT >= 30) {
            scroll.setOnApplyWindowInsetsListener(new View.OnApplyWindowInsetsListener() {
                @Override
                public WindowInsets onApplyWindowInsets(View view, WindowInsets insets) {
                    android.graphics.Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
                    view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                    return insets;
                }
            });
        }
        setContentView(scroll);

        // Back declines too; otherwise the waiting desktop would bring this screen straight back.
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    new android.window.OnBackInvokedCallback() {
                        @Override
                        public void onBackInvoked() {
                            decline();
                        }
                    });
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Back from Android's settings: Developer options may have been turned on meanwhile.
        if (childProcessLimit != null) {
            ChildProcessLimit.refresh(this, childProcessLimit);
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        decline();
    }

    /**
     * Closes Pocket Penguin without setting anything up; it asks again next time. The app's tasks
     * go first: with the desktop's activity still in the task, Android would relaunch it as soon as
     * its process ended, and it would bring this screen straight back.
     */
    private void decline() {
        ActivityManager manager = (ActivityManager) getSystemService(ACTIVITY_SERVICE);
        for (ActivityManager.AppTask task : manager.getAppTasks()) {
            task.finishAndRemoveTask();
        }
        ConsentChoices.stopDesktop(this);
        finish();
    }

    private void heading(LinearLayout list, String text) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        view.setTypeface(Typeface.DEFAULT_BOLD);
        view.setTextColor(ConsentChoices.accentColor(this));
        view.setPadding(0, dp(24), 0, 0);
        list.addView(view);
    }

    private void note(LinearLayout list, String text) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        view.setAlpha(0.7f);
        view.setPadding(0, dp(4), 0, 0);
        list.addView(view);
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
