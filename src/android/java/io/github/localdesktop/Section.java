package io.github.localdesktop;

import android.app.Activity;
import android.content.Context;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.util.TypedValue;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.Switch;
import android.widget.TextView;

/**
 * One look for every choice the app asks about, on the consent screen and in the settings alike:
 * Steam, Linux updates, notifications, the appearance, Android's child-process limit. Each is a
 * framed box with an accent title, then what it means, then the control — in that order, because a
 * switch explains nothing before its description and the user reads top to bottom.
 *
 * It exists because the three screens each grew their own `heading`/`note`/`dp` helpers, which
 * drifted: a framed box here, a bare heading there, a toggle above its explanation in one place and
 * below it in another. Add a new kind of choice through `box` and it matches everything else.
 *
 * Plain prose that is not a choice — what Pocket Penguin is, what it may download — is not a box:
 * it stays above the boxes, so the screen reads as "here is what this is" and then "here is what
 * you choose".
 */
final class Section {
    private Section() {}

    /**
     * A framed box in `list`, with `title` in the accent colour. Returns the box: put the notes and
     * controls in it. A null title leaves the box empty for a caller that redraws its own contents
     * (`ChildProcessLimit`, whose title follows the state).
     */
    static LinearLayout box(Activity activity, LinearLayout list, String title) {
        LinearLayout box = new LinearLayout(activity);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = dp(activity, 14);
        box.setPadding(pad, dp(activity, 12), pad, dp(activity, 12));
        GradientDrawable frame = new GradientDrawable();
        int accent = accent(activity);
        // Faint, because every choice wears it: the frame groups, it doesn't shout.
        frame.setStroke(dp(activity, 1), (accent & 0x00ffffff) | 0x59000000);
        frame.setColor((accent & 0x00ffffff) | 0x12000000);
        frame.setCornerRadius(dp(activity, 12));
        box.setBackground(frame);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        params.topMargin = dp(activity, 16);
        list.addView(box, params);
        if (title != null) {
            title(activity, box, title);
        }
        return box;
    }

    /** The title of a box, in the accent colour. */
    static TextView title(Activity activity, LinearLayout box, String text) {
        TextView view = new TextView(activity);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        view.setTypeface(Typeface.DEFAULT_BOLD);
        view.setTextColor(accent(activity));
        box.addView(view);
        return view;
    }

    /** What a choice means, under its title and above its control. */
    static TextView note(Activity activity, LinearLayout parent, String text) {
        TextView view = new TextView(activity);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        view.setAlpha(0.7f);
        view.setPadding(0, dp(activity, 6), 0, 0);
        parent.addView(view);
        return view;
    }

    /** A line the user must not miss, such as what Android is doing right now. */
    static TextView body(Activity activity, LinearLayout parent, String text) {
        TextView view = new TextView(activity);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        view.setPadding(0, dp(activity, 6), 0, 0);
        parent.addView(view);
        return view;
    }

    /** The control of a box: a switch, under the description. */
    static Switch toggle(Activity activity, LinearLayout parent, String label) {
        Switch toggle = new Switch(activity);
        toggle.setText(label);
        toggle.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
        toggle.setPadding(0, dp(activity, 12), 0, 0);
        parent.addView(toggle);
        return toggle;
    }

    /** The control of a box: one radio group, `buttons` labelled `labels`. */
    static void radios(Activity activity, LinearLayout parent, RadioButton[] buttons, String[] labels) {
        RadioGroup group = new RadioGroup(activity);
        group.setPadding(0, dp(activity, 8), 0, 0);
        for (int i = 0; i < buttons.length; i++) {
            buttons[i] = new RadioButton(activity);
            buttons[i].setId(View.generateViewId());
            buttons[i].setText(labels[i]);
            buttons[i].setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);
            buttons[i].setPadding(dp(activity, 4), dp(activity, 8), 0, dp(activity, 8));
            group.addView(buttons[i]);
        }
        parent.addView(group);
    }

    /** The control of a box: a button that does the thing the box is about. */
    static Button action(Activity activity, LinearLayout parent, String label) {
        Button button = new Button(activity);
        button.setText(label);
        button.setPadding(0, dp(activity, 12), 0, 0);
        parent.addView(button);
        return button;
    }

    /** A quieter second way, or an address: underlined, in the accent colour. */
    static TextView link(Activity activity, LinearLayout parent, String text, boolean monospace) {
        TextView view = new TextView(activity);
        view.setText(text);
        view.setTextSize(TypedValue.COMPLEX_UNIT_SP, monospace ? 13 : 14);
        view.setTextColor(accent(activity));
        view.setPaintFlags(view.getPaintFlags() | Paint.UNDERLINE_TEXT_FLAG);
        view.setPadding(0, dp(activity, 8), 0, 0);
        if (monospace) {
            view.setTypeface(Typeface.MONOSPACE);
            view.setTextIsSelectable(true);
        }
        parent.addView(view);
        return view;
    }

    static int accent(Activity activity) {
        TypedValue value = new TypedValue();
        activity.getTheme().resolveAttribute(android.R.attr.colorAccent, value, true);
        return value.data;
    }

    static int dp(Context context, int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }
}
