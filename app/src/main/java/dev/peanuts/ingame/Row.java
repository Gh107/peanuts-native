package dev.peanuts.ingame;

import android.content.Context;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.os.Bundle;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.function.Consumer;
import java.util.function.IntConsumer;

import dev.peanuts.ui.MenuFeel;

/**
 * One setting in the in-game menu ({@link Cards}): an icon, its name, and at the end a switch, a short choice, a value that opens a dialog, or a value over a slider.
 * A row is one stop for the controller: left and right change its value ({@link #step}), A presses it (a switch flips, a choice goes on to the next, a value opens its
 * dialog). help is the line the menu's foot shows while the row has the focus. For a screen reader a row is what it does: a switch, a slider or a button.
 */
public final class Row extends LinearLayout {
    private static final int SWITCH = 0, CHOICE = 1, SLIDER = 2, OPEN = 3;
    private final Context c;
    private final float text;
    private final TextView label, sub, value;
    private final LinearLayout top;
    private int kind;
    private String[] names;
    private int at;
    private Bars.Toggle toggle;
    private Bars.Seg seg;
    private Bars.Notch notch;
    private IntConsumer changed;
    private Runnable open;
    private ImageView arrow;
    private java.util.function.IntFunction<String> words;
    String help = "";
    Consumer<Row> told;   // the row was touched or focused: its help goes to the foot

    Row(Context c, String icon, CharSequence name, float text, int rowPx) {
        super(c);
        this.c = c;
        this.text = text;
        setOrientation(VERTICAL);
        setGravity(Gravity.CENTER_VERTICAL);
        setMinimumHeight(Math.max(Look.dp(c, 48), rowPx));
        setPadding(Look.dp(c, 12), Look.dp(c, 5), Look.dp(c, 12), Look.dp(c, 5));
        setFocusable(true);
        setClickable(true);
        setDefaultFocusHighlightEnabled(false);
        setClipChildren(false);   // the thumb's ring and glow reach over the slider's own edge
        setClipToPadding(false);
        top = new LinearLayout(c);
        top.setOrientation(HORIZONTAL);
        top.setGravity(Gravity.CENTER_VERTICAL);
        top.setMinimumHeight(Look.dp(c, 38));
        Drawable d = Look.line(c, icon);
        if (d != null) {
            ImageView ic = new ImageView(c);
            ic.setImageDrawable(d);
            ic.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            LayoutParams il = new LayoutParams(Look.dp(c, 20), Look.dp(c, 20));
            il.rightMargin = Look.dp(c, 11);
            top.addView(ic, il);
        }
        LinearLayout words = new LinearLayout(c);
        words.setOrientation(VERTICAL);
        label = say(14, Look.TEXT);
        label.setText(name);
        label.setLineSpacing(0, 1.05f);
        sub = say(12, Look.TAN);
        sub.setVisibility(GONE);
        words.addView(label);
        words.addView(sub);
        top.addView(words, new LayoutParams(0, LayoutParams.WRAP_CONTENT, 1));
        value = say(14, Look.YELLOW);
        value.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        value.setMaxLines(1);
        value.setEllipsize(TextUtils.TruncateAt.END);
        value.setFontFeatureSettings("tnum");
        addView(top, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        setOnClickListener(v -> press());
    }

    private TextView say(int sp, int color) {
        TextView t = new TextView(c);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp * text);
        t.setTextColor(color);
        return t;
    }

    private void end(View v, int leftDp) {
        LayoutParams l = new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
        l.leftMargin = Look.dp(c, leftDp);
        top.addView(v, l);
    }

    Row toggle(boolean on, Consumer<Boolean> set) {
        kind = SWITCH;
        at = on ? 1 : 0;
        toggle = new Bars.Toggle(c, on);
        end(toggle, 10);
        changed = i -> set.accept(i == 1);
        return this;
    }

    /** width: the row's (px). The choice stands beside the name, or on a line of its own where the name's longest word has no room there */
    Row choice(String[] names, int at, int width, IntConsumer set) {
        kind = CHOICE;
        this.names = names;
        this.at = at;
        int in = width - getPaddingLeft() - getPaddingRight();
        seg = new Bars.Seg(c, names, at, text, (in - Look.dp(c, 6)) / (float) names.length, this::take);
        float word = 0;
        for (String w : label.getText().toString().split(" ")) word = Math.max(word, label.getPaint().measureText(w));
        if (seg.room() + word <= in - Look.dp(c, 31 + 8 + 2)) end(seg, 8);
        else {
            seg.wide();
            LayoutParams l = new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT);
            l.bottomMargin = Look.dp(c, 5);
            addView(seg, l);
        }
        changed = set;
        return this;
    }

    /** names: a notch for each (what stands under it), null: a plain slider over 0..steps; words: the value at a place, at the row's end */
    Row slider(String[] names, int steps, int at, java.util.function.IntFunction<String> words, IntConsumer set) {
        kind = SLIDER;
        this.names = names;
        this.at = at;
        this.words = words;
        end(value, 8);
        value.setText(words.apply(at));
        notch = new Bars.Notch(c, names, steps, at, text, this::take);
        addView(notch, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));
        setPadding(getPaddingLeft(), getPaddingTop(), getPaddingRight(), Look.dp(c, names == null ? 4 : 8));
        changed = set;
        return this;
    }

    Row open(String now, Runnable run) {
        kind = OPEN;
        open = run;
        value.setMaxWidth(Look.dp(c, 150));
        end(value, 8);
        value.setText(now);
        ImageView go = new ImageView(c);
        Drawable d = c.getDrawable(dev.peanuts.app.R.drawable.ic_chevron);
        if (d != null) { d = d.mutate(); d.setTint(Look.QUIET); go.setImageDrawable(d); }
        LayoutParams gl = new LayoutParams(Look.dp(c, 20), Look.dp(c, 20));
        gl.rightMargin = -Look.dp(c, 4);
        top.addView(go, gl);
        arrow = go;
        return this;
    }

    /** The widest the value gets (px), at most as wide as open() lets it */
    Row room(int px) { value.setMaxWidth(Math.min(px, value.getMaxWidth())); return this; }

    // ---- What a tab changes while it shows

    /** A line under the name ("From the next start"), null: none */
    public Row sub(CharSequence s) { sub.setText(s); sub.setVisibility(s == null || s.length() == 0 ? GONE : VISIBLE); return this; }
    /** What A or a tap does on a row that opens or does something */
    public Row act(Runnable run) { open = run; return this; }
    /** Whether the row leads somewhere (its arrow); a row that does something here has none */
    public Row leads(boolean on) { if (arrow != null) arrow.setVisibility(on ? VISIBLE : GONE); return this; }
    public Row name(CharSequence s) { label.setText(s); return this; }
    public Row value(CharSequence s) { value.setText(s); return this; }
    public Row help(String s) { help = s; if (told != null && isFocused()) told.accept(this); return this; }
    /** Shows this place without telling the setting */
    public Row at(int i) {
        at = i;
        if (toggle != null) toggle.set(i == 1);
        if (seg != null) seg.set(i);
        if (notch != null) { notch.set(i); value.setText(words.apply(i)); }
        return this;
    }
    public int at() { return at; }
    public String help() { return help; }
    /** The notches that can be chosen now */
    public Row can(boolean[] can) { if (notch != null) notch.can(can); return this; }
    /** The game decides: the thumb is the game's own, at the place it picks */
    public Row own(boolean on) { if (notch != null) notch.own(on); return this; }
    /** The strongest setting's effect */
    public Row hot(boolean on) {
        if (notch == null) return this;
        notch.hot(on);
        value.setTextColor(on ? Bars.HOT : Look.YELLOW);
        if (on && Bars.moves(c) && isLaidOut()) { value.setScaleX(0.72f); value.setScaleY(0.72f); value.animate().scaleX(1).scaleY(1).setDuration(340).setInterpolator(Look.SPRING).start(); }
        setBackground(on ? glow() : null);
        return this;
    }

    private Drawable glow() {
        android.graphics.drawable.GradientDrawable g = new android.graphics.drawable.GradientDrawable(android.graphics.drawable.GradientDrawable.Orientation.LEFT_RIGHT,
                new int[] {0x00FF9E3D, 0x14FFD54F, 0x3CFF9E3D});
        g.setCornerRadius(Look.dp(c, 14));
        return g;
    }

    @Override public void setEnabled(boolean on) {
        super.setEnabled(on);
        setFocusable(on);
        top.setAlpha(on ? 1 : 0.45f);
        if (notch != null) notch.setEnabled(on);
        if (seg != null) seg.setEnabled(on);
    }

    // ---- What the player does

    /** Left or right of the controller: true when the row used it (at its end too, so the focus does not leave a slider sideways) */
    public boolean step(int dir) {
        if (!isEnabled() || kind == SWITCH) return false;
        int to;
        if (kind == CHOICE) to = Math.max(0, Math.min(names.length - 1, at + dir));
        else if (kind == SLIDER && names != null) to = Notches.step(notch.can(), at, dir);
        else if (kind == SLIDER) to = Math.max(0, Math.min(notch.steps(), at + dir * (notch.steps() >= 40 ? 5 : 1)));   // a long slider: 5 a press
        else return false;
        if (to == at) { if (dir < 0 && kind != SLIDER) return false; MenuFeel.edge(this); return true; }   // left of a switch that is off or a first choice: back to the tabs
        take(to);
        return true;
    }

    /** In a dialog the keys come to the row itself (in the menu SidePanel.move calls step) */
    @Override public boolean onKeyDown(int k, android.view.KeyEvent e) {
        if ((k == android.view.KeyEvent.KEYCODE_DPAD_LEFT || k == android.view.KeyEvent.KEYCODE_DPAD_RIGHT) && step(k == android.view.KeyEvent.KEYCODE_DPAD_RIGHT ? 1 : -1)) return true;
        return super.onKeyDown(k, e);
    }

    private void press() {
        if (told != null) told.accept(this);
        if (kind == SWITCH) take(1 - at);
        else if (kind == CHOICE) take((at + 1) % names.length);
        else if (kind == OPEN && open != null) open.run();
    }

    private void take(int i) {
        if (told != null) told.accept(this);
        at(i);
        MenuFeel.move(this);
        if (changed != null) changed.accept(i);
        sendAccessibilityEvent(android.view.accessibility.AccessibilityEvent.TYPE_VIEW_SELECTED);
    }

    // ---- For a screen reader

    private CharSequence state() { return kind == SWITCH ? null : kind == CHOICE ? at < 0 ? "None" : names[at] : value.getText(); }

    @Override public CharSequence getAccessibilityClassName() { return kind == SWITCH ? "android.widget.Switch" : kind == SLIDER || kind == CHOICE ? "android.widget.SeekBar" : "android.widget.Button"; }

    @Override public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo n) {
        super.onInitializeAccessibilityNodeInfo(n);
        n.setContentDescription(sub.getVisibility() == VISIBLE ? label.getText() + ", " + sub.getText() : label.getText());
        if (kind == SWITCH) { n.setCheckable(true); n.setChecked(at == 1); }
        else n.setStateDescription(state());
        if (kind == CHOICE || kind == SLIDER) {
            int hi = kind == CHOICE ? names.length - 1 : notch.steps();
            n.setRangeInfo(AccessibilityNodeInfo.RangeInfo.obtain(AccessibilityNodeInfo.RangeInfo.RANGE_TYPE_INT, 0, hi, at));
            if (at < hi) n.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_FORWARD);
            if (at > 0) n.addAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SCROLL_BACKWARD);
        }
    }

    @Override public boolean performAccessibilityAction(int a, Bundle b) {
        if (a == AccessibilityNodeInfo.ACTION_SCROLL_FORWARD) return step(1);
        if (a == AccessibilityNodeInfo.ACTION_SCROLL_BACKWARD) return step(-1);
        return super.performAccessibilityAction(a, b);
    }
}
