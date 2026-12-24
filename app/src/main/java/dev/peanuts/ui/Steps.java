package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.view.Gravity;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import dev.peanuts.app.R;

/** A dialog of a few short steps that run one after the other (a kit file read, checked and put in place): what is done, what runs and what comes. Main thread */
final class Steps {
    private final Activity a;
    private final AlertDialog dialog;
    private final View[][] marks;   // each step's check, ring and dot
    private final TextView[] words;
    private boolean closed;

    /** cancel: what its button does, null for a step that is too short to stop */
    Steps(Activity a, String icon, String title, CharSequence sub, String note, Runnable cancel, String... steps) {
        this.a = a;
        Sheet.Body box = new Sheet.Body(a);
        if (sub != null) box.group(PUi.small(a, sub));
        marks = new View[steps.length][];
        words = new TextView[steps.length];
        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        for (int i = 0; i < steps.length; i++) {
            LinearLayout r = PUi.row(a);
            r.setGravity(Gravity.CENTER_VERTICAL);
            r.setMinimumHeight(PUi.dp(a, 38));
            ImageView done = new ImageView(a);
            done.setImageDrawable(Icons.get(a, "check", Icons.Ink.NORMAL));
            View dot = new View(a);
            dot.setBackground(PUi.round(PUi.col(a, R.color.pn_text_2), PUi.dp(a, 4), 0, 0));
            marks[i] = new View[] {done, ring(a, 20), dot};
            android.widget.FrameLayout f = new android.widget.FrameLayout(a);
            for (View v : marks[i]) {
                int s = PUi.dp(a, v == dot ? 8 : 20);
                f.addView(v, new android.widget.FrameLayout.LayoutParams(s, s, Gravity.CENTER));
            }
            r.addView(f, new LinearLayout.LayoutParams(PUi.dp(a, 24), PUi.dp(a, 24)));
            words[i] = PUi.body(a, steps[i]);
            words[i].setPadding(PUi.dp(a, 12), 0, 0, 0);
            r.addView(words[i], PUi.weight());
            list.addView(r);
        }
        box.add(list, 10);
        if (note != null) box.add(PUi.small(a, note), 12);
        Sheet s = new Sheet(a).icon(icon).setTitle(title).setView(box);
        s.setCancelable(false);
        if (cancel != null) s.setNegativeButton("Cancel", (d, w) -> { closed = true; cancel.run(); });
        dialog = s.show();
        to(0);
    }

    /** A small ring that turns, in the app's yellow: something works and does not say how far it is */
    static ProgressBar ring(Context c, int dp) {
        ProgressBar p = new ProgressBar(c, null, android.R.attr.progressBarStyleSmall);
        p.setIndeterminateTintList(ColorStateList.valueOf(PUi.col(c, R.color.pn_primary)));
        p.setMinimumWidth(PUi.dp(c, dp));
        p.setContentDescription("Working");
        return p;
    }

    /** The step that runs now; those before it are done */
    void to(int at) {
        for (int i = 0; i < marks.length; i++) {
            marks[i][0].setVisibility(i < at ? View.VISIBLE : View.GONE);
            marks[i][1].setVisibility(i == at ? View.VISIBLE : View.GONE);
            marks[i][2].setVisibility(i > at ? View.VISIBLE : View.GONE);
            words[i].setTextColor(PUi.col(a, i <= at ? R.color.pn_text : R.color.pn_text_2));
        }
    }

    boolean closed() { return closed || a.isFinishing() || a.isDestroyed(); }

    void close() {
        closed = true;
        if (!a.isFinishing() && !a.isDestroyed() && dialog.isShowing()) dialog.dismiss();
    }
}
