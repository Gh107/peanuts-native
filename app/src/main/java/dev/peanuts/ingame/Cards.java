package dev.peanuts.ingame;

import android.content.Context;
import android.graphics.Typeface;
import android.util.TypedValue;
import android.view.View;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.function.Consumer;
import java.util.function.IntConsumer;
import java.util.function.IntFunction;

/**
 * A tab of the in-game menu as cards: a heading in peanut tan over a rounded card of rows ({@link Row}). dev.peanuts.app.SidePanel builds its tabs with it. text is the
 * menu's text size (PanelLook.textScale), rowPx its row height, width the room for the rows, help where the focused row's line goes.
 */
public final class Cards {
    /** Views built here keep their own look: PanelPolish and SidePanel.look leave a view with this tag alone, and all in it */
    public static final String TAG = "pn_cards";

    private final Context c;
    private final LinearLayout box;
    private final float text;
    private final int rowPx, width;
    private final Consumer<String> help;
    private LinearLayout card;

    public Cards(Context c, LinearLayout box, float text, int rowPx, int width, Consumer<String> help) {
        this.c = c; this.box = box; this.text = text; this.rowPx = rowPx; this.width = width; this.help = help;
    }

    /** A heading and the card the next rows go into; name null: a card alone */
    public LinearLayout section(String name) {
        LinearLayout group = new LinearLayout(c);
        group.setOrientation(LinearLayout.VERTICAL);
        group.setTag(TAG);
        if (name != null) {
            TextView h = new TextView(c);
            h.setText(name);
            h.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12 * text);
            h.setTypeface(Typeface.DEFAULT_BOLD);
            h.setAllCaps(true);
            h.setLetterSpacing(0.08f);
            h.setTextColor(Look.TAN);
            h.setAccessibilityHeading(true);
            h.setPadding(Look.dp(c, 4), Look.dp(c, box.getChildCount() == 0 ? 4 : 14), 0, Look.dp(c, 7));
            group.addView(h);
        }
        card = new LinearLayout(c);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setBackground(Look.round(Look.ROW, Look.dp(c, 14)));
        group.addView(card, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        box.addView(group, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        return card;
    }

    private Row row(int id, String icon, CharSequence name, String line) {
        Row r = new Row(c, icon, name, text, rowPx);
        r.setId(id != 0 ? id : 0x500000 | name.toString().hashCode() & 0xFFFFF);   // a rebuilt tab gives the focus back by it
        r.help = line == null ? "" : line;
        r.told = x -> help.accept(x.help);
        card.addView(r, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        return r;
    }

    public Row toggle(int id, String icon, CharSequence name, String line, boolean on, Consumer<Boolean> set) { return row(id, icon, name, line).toggle(on, set); }

    /** A short choice beside its name, up to 4 parts */
    public Row choice(int id, String icon, CharSequence name, String line, String[] names, int at, IntConsumer set) {
        return row(id, icon, name, line).choice(names, at, width, set);
    }

    /** A slider with a notch for each name; words: the value at the row's end */
    public Row notches(int id, String icon, CharSequence name, String line, String[] names, int at, IntFunction<String> words, IntConsumer set) {
        return row(id, icon, name, line).slider(names, names.length - 1, at, words, set);
    }

    /** A plain slider over 0..steps */
    public Row slider(int id, String icon, CharSequence name, String line, int steps, int at, IntFunction<String> words, IntConsumer set) {
        return row(id, icon, name, line).slider(null, steps, at, words, set);
    }

    /** A value that opens a dialog or a page */
    public Row open(int id, String icon, CharSequence name, String line, String now, Runnable run) { return row(id, icon, name, line).open(now, run).room(Math.round(width * 0.42f)); }

    /** Text in the card, as far in as the rows' names */
    public TextView note(CharSequence s) {
        TextView t = new TextView(c);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12 * text);
        t.setTextColor(Look.QUIET);
        t.setLineSpacing(0, 1.15f);
        t.setPadding(Look.dp(c, 14), Look.dp(c, 2), Look.dp(c, 14), Look.dp(c, 10));
        card.addView(t);
        return t;
    }

    /** Who made it, small and centred under a tab's last card, with the peanut */
    public void credit(String s) {
        LinearLayout l = new LinearLayout(c);
        l.setTag(TAG);
        l.setOrientation(LinearLayout.HORIZONTAL);
        l.setGravity(android.view.Gravity.CENTER);
        l.setPadding(0, Look.dp(c, 20), 0, Look.dp(c, 8));
        android.widget.ImageView nut = new android.widget.ImageView(c);
        nut.setImageDrawable(Look.icon(c, "peanut", Look.Ink.REST));
        nut.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        l.addView(nut, new LinearLayout.LayoutParams(Look.dp(c, 18), Look.dp(c, 18)));
        TextView t = Pop.text(c, s, 13 * text, Look.TAN);
        t.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        t.setPadding(Look.dp(c, 7), 0, 0, 0);
        l.addView(t);
        box.addView(l, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
    }

    /** A picture's place, rounded, dark while there is none */
    static android.widget.ImageView picture(Context c, int radiusDp) {
        android.widget.ImageView v = new android.widget.ImageView(c);
        v.setScaleType(android.widget.ImageView.ScaleType.CENTER_CROP);
        v.setBackgroundColor(0xFF151618);
        v.setOutlineProvider(new android.view.ViewOutlineProvider() { @Override public void getOutline(View x, android.graphics.Outline o) { o.setRoundRect(0, 0, x.getWidth(), x.getHeight(), Look.dp(c, radiusDp)); } });
        v.setClipToOutline(true);
        v.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return v;
    }

    public <V extends View> V add(V v) { card.addView(v, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)); return v; }

    /** The groups of a tab come up one after the other: any tab's top rows, also those built the old way. Only fades under Reduced motion */
    public static void enter(ViewGroup box) {
        boolean moves = Bars.moves(box.getContext());
        ViewGroup in = box.getChildCount() == 1 && box.getChildAt(0) instanceof ViewGroup ? (ViewGroup) box.getChildAt(0) : box;   // a tab that is one column of its own (Peanuts, Players)
        for (int i = 0; i < in.getChildCount(); i++) {
            View v = in.getChildAt(i);
            if (v.getVisibility() != View.VISIBLE) continue;
            v.animate().cancel();
            float was = v.isEnabled() ? 1f : v.getAlpha();
            v.setAlpha(0f);
            v.setTranslationY(moves ? Look.dp(box.getContext(), 10) : 0);
            v.animate().alpha(was).translationY(0).setStartDelay(moves ? 24L * Math.min(i, 10) : 0).setDuration(moves ? 260 : 120).setInterpolator(Look.OUT).withLayer().start();
        }
    }
}
