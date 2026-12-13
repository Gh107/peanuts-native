package dev.peanuts.settings;

import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
import android.widget.CompoundButton;
import android.widget.LinearLayout;

import dev.peanuts.app.Ui;

/**
 * The PEANUTS sections of a game's settings page (CompanionSection, ModsSection) using {@link Ui}.
 */
public final class SectionUi {
    static final String PRIMARY = "PRIMARY", DANGER = "DANGER", QUIET = "QUIET";
    final Context c;

    public SectionUi(Context c) {
        this.c = c;
    }

    static LinearLayout.LayoutParams lp(int bottomDp, int topDp) {
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        p.topMargin = dp(topDp); p.bottomMargin = dp(bottomDp);
        return p;
    }

    static int dp(int v) { return Math.round(v * android.content.res.Resources.getSystem().getDisplayMetrics().density); }

    /** The row of buttons under a section's row: {@link #add} puts each button in at an equal share of the width */
    static LinearLayout buttons(Context c) {
        LinearLayout buttons = new LinearLayout(c);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        buttons.setPadding(dp(10), 0, dp(12), dp(8));
        return buttons;
    }

    static void add(LinearLayout row, View b, boolean enabled) {
        b.setEnabled(enabled);
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1);
        p.rightMargin = dp(8);
        row.addView(b, p);
    }

    public View section(String s) {
        return Ui.section(c, s);
    }

    /** A row with its value line; l null: the row does nothing (no chevron) */
    public View setting(String emoji, String title, CharSequence value, View.OnClickListener l) { return row(emoji, title, value, l, false, false, null); }

    /** A row with a switch at its end (a tap anywhere on the row flips it) */
    public View toggle(String emoji, String title, CharSequence value, boolean on, CompoundButton.OnCheckedChangeListener l) { return row(emoji, title, value, null, true, on, l); }

    private View row(String emoji, String title, CharSequence value, View.OnClickListener l, boolean toggle, boolean on, CompoundButton.OnCheckedChangeListener tl) {
        Ui.Setting s = new Ui.Setting(c, emoji, title, l).value(value);
        if (toggle) s.toggle(c, on, tl);
        else if (l != null) s.chevron(c);
        return s.view;
    }

    View button(String label, String kindName, View.OnClickListener l) {
        return Ui.button(c, label, Ui.Kind.valueOf(kindName), l);
    }
}
