package dev.peanuts.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Typeface;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.TextView;

import dev.peanuts.controllers.PadPrefs;
import dev.peanuts.controllers.PadSetup;
import dev.peanuts.controllers.PadView;
import dev.peanuts.ingame.Look;
import dev.peanuts.ingame.Pop;
import dev.peanuts.ui.MenuFeel;

import java.util.HashMap;
import java.util.Map;
import java.util.function.Consumer;

/**
 * The Button mapping editor (PadMap): the player's controller drawn beside the sixteen Switch buttons, each with the controller button that presses it. A tap or A on one waits
 * for a press on the controller and puts that button there, swapping with the one it replaces; the drawing lights the button a row is on. Save stores the map (DM_PAD_MAP
 * for the next start), Reset to default drops it. Settings has the default for every game; a game's own (Game settings, the in-game menu) wins. The on-screen controls
 * are not changed.
 */
final class PadMapUi {
    private PadMapUi() {}

    /** The Controllers page's Button mapping for every game: the default of every game, under each controller's own buttons */
    static void forDefault(Activity a, Runnable done) {
        new Editor(a, "Every game without a mapping of its own", Prefs.padMap(a), Prefs.appPadMap(), spec -> { Prefs.padMapDefault(a, spec); done.run(); }, () -> { Prefs.padMapReset(a); done.run(); }).show();   // padMapReset (was padMapDefault(a, ""))
    }

    /** Game settings › Button mapping: this game's own; Reset follows Settings again */
    static void forGame(Activity a, Game g, Runnable done) {
        String id = g.titleId;
        new Editor(a, "This game only", Prefs.padMap(a, id), Prefs.padMap(a), spec -> { Prefs.padMap(a, id, spec); done.run(); }, () -> { Prefs.padMap(a, id, null); done.run(); }).show();
    }

    /** The value a settings row shows */
    static String label(Activity a, String titleId) {
        if (titleId == null) return PadMap.summary(Prefs.padMap(a));
        return PadMap.gameLabel(Prefs.ownPadMap(a, titleId), Prefs.padMap(a, titleId));
    }

    private static final class Editor {
        /** A wait nobody answers ends by itself: with a controller alone every button is an answer, so none can cancel */
        private static final int WAIT_MS = 8000;
        private final Activity a;
        private final PadMap m, base;   // base: what Reset goes back to; a button that differs from it is marked
        private final Consumer<String> save;
        private final Runnable reset;
        private final String where;
        private final InputDevice pad = Pop.attached();
        private final String drawing;
        private final int layout;
        private final Map<String, String> parts;   // key name (BUTTON_A) to the drawing's part (south)
        private final PadView view;
        private final TextView says;
        private final Cell[] cells = new Cell[PadMap.SWITCH.length];
        private final Runnable over = () -> stop("Nothing pressed, so nothing changed");
        private int waiting = -1;   // the Switch button that waits for a press
        private int eat = -1;       // the taken press' key: its release is no confirm

        Editor(Activity a, String where, String spec, String usual, Consumer<String> save, Runnable reset) {
            this.a = a; this.save = save; this.reset = reset; this.where = where;
            base = PadMap.parse(usual, 0);
            m = PadMap.parse(spec, 0);   // 0, Xbox button label swap removed
            drawing = pad == null ? PadView.kind(dev.peanuts.controllers.PadKind.HANDHELD) : PadView.kind(PadPrefs.kind(pad));
            layout = pad == null ? PadSetup.layoutOf(dev.peanuts.controllers.PadKind.HANDHELD, "thor".equals(drawing)) : PadPrefs.get(a, pad).layout;
            parts = pad == null ? PadSetup.parts(drawing, "") : PadSetup.parts(drawing, pad.getVendorId(), pad.getProductId(), PadPrefs.parts(a, pad));
            view = new PadView(Pop.dark(a)).kind(drawing).layout(layout).tilt(PadView.TEST_TILT).shoulderTilt(true);
            Map<Integer, String> keys = new HashMap<>();
            for (Map.Entry<String, String> e : parts.entrySet()) { int k = KeyEvent.keyCodeFromString("KEYCODE_" + e.getKey()); if (k > 0) keys.put(k, e.getValue()); }
            view.parts(keys);
            says = new TextView(a);
        }

        void show() {
            android.util.DisplayMetrics dm = a.getResources().getDisplayMetrics();
            boolean side = dm.widthPixels > dm.heightPixels && dm.widthPixels >= Look.dp(a, 640);
            LinearLayout both = new LinearLayout(a) {
                @Override public boolean dispatchGenericMotionEvent(MotionEvent e) {
                    if ((e.getSource() & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK && e.getAction() == MotionEvent.ACTION_MOVE) {
                        view.motion(e);
                        if (waiting >= 0) { axes(e); return true; }   // a stick moves no focus while a press is awaited
                    }
                    return super.dispatchGenericMotionEvent(e);
                }
            };
            both.setOrientation(side ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
            LinearLayout left = new LinearLayout(a);
            left.setOrientation(LinearLayout.VERTICAL);
            left.setGravity(Gravity.CENTER);
            left.setBackground(Look.round(0xFF232427, Look.dp(a, 18)));
            left.setPadding(Look.dp(a, 10), Look.dp(a, 8), Look.dp(a, 10), Look.dp(a, 8));
            left.addView(view, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, side ? 0 : Look.dp(a, 170), side ? 1 : 0));
            says.setTextSize(14);
            says.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            says.setGravity(Gravity.CENTER);
            says.setMinHeight(Look.dp(a, 32));
            says.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
            left.addView(says, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            both.addView(left, side ? new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1) : new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            LinearLayout list = new LinearLayout(a);
            list.setOrientation(LinearLayout.HORIZONTAL);
            for (int c = 0; c < 2; c++) {
                LinearLayout col = new LinearLayout(a);
                col.setOrientation(LinearLayout.VERTICAL);
                for (int i = 0; i < 8; i++) {
                    int sw = PadMap.EDIT_ORDER[c * 8 + i];
                    cells[sw] = new Cell(a, sw);
                    LinearLayout.LayoutParams l = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Look.dp(a, side ? 33 : 40));
                    if (i > 0) l.topMargin = Look.dp(a, 4);
                    col.addView(cells[sw], l);
                }
                LinearLayout.LayoutParams l = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1);
                if (c > 0) l.leftMargin = Look.dp(a, 8);
                list.addView(col, l);
            }
            LinearLayout.LayoutParams ll = side ? new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1.15f) : new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            if (side) ll.leftMargin = Look.dp(a, 16); else ll.topMargin = Look.dp(a, 12);
            both.addView(list, ll);
            refresh();
            say(null, false);
            dev.peanuts.ui.Sheet.Body body = new dev.peanuts.ui.Sheet.Body(a);
            body.group(both);
            dev.peanuts.ui.Sheet s = Pop.sheet(a, "buttons", "Button mapping").closes().setView(body);
            s.setPositiveButton("Save", (x, w) -> save.accept(m.edited() ? m.spec() : "")).setNeutralButton("Reset to default", (x, w) -> reset.run()).setNegativeButton("Cancel", null);
            AlertDialog d = Pop.show(a, s, 860, cells[PadMap.EDIT_ORDER[0]], (x, code, e) -> key(code, e));
            d.setOnDismissListener(x -> view.removeCallbacks(over));
        }

        /** Every key while the editor shows: the drawing lights it, and while a press is awaited it is the answer */
        private boolean key(int code, KeyEvent e) {
            view.key(e);
            boolean up = e.getAction() == KeyEvent.ACTION_UP;
            if (code == eat) { if (up) eat = -1; return true; }
            if (waiting < 0) return false;
            int src = PadMap.sourceOfKey(code);
            if (src < 0) { if (code != KeyEvent.KEYCODE_BACK) return false; if (up) stop(null); return true; }   // Android's own Back ends the wait, the editor stays
            if (!up && e.getRepeatCount() == 0) { eat = code; take(src); }
            return true;
        }

        private void axes(MotionEvent e) {
            if (Math.max(e.getAxisValue(MotionEvent.AXIS_LTRIGGER), e.getAxisValue(MotionEvent.AXIS_BRAKE)) > 0.5f) take(PadMap.source("BUTTON_L2"));
            else if (Math.max(e.getAxisValue(MotionEvent.AXIS_RTRIGGER), e.getAxisValue(MotionEvent.AXIS_GAS)) > 0.5f) take(PadMap.source("BUTTON_R2"));
            else if (e.getAxisValue(MotionEvent.AXIS_HAT_X) < -0.5f) take(PadMap.source("DPAD_LEFT"));
            else if (e.getAxisValue(MotionEvent.AXIS_HAT_X) > 0.5f) take(PadMap.source("DPAD_RIGHT"));
            else if (e.getAxisValue(MotionEvent.AXIS_HAT_Y) < -0.5f) take(PadMap.source("DPAD_UP"));
            else if (e.getAxisValue(MotionEvent.AXIS_HAT_Y) > 0.5f) take(PadMap.source("DPAD_DOWN"));
        }

        private void pick(int sw) {
            if (waiting == sw) { stop(null); return; }
            MenuFeel.select(cells[sw]);
            waiting = sw;
            cells[sw].requestFocusFromTouch();   // after a tap nothing has the focus, and the triggers' and sticks' events go only where it is
            view.removeCallbacks(over);
            view.postDelayed(over, WAIT_MS);
            refresh();
            say("Press the button for " + name(sw), true);
        }

        private void take(int src) {
            int sw = waiting, other = m.target[src];
            stop(null);
            if (other == sw) { say(name(sw) + " stays as it is", false); return; }
            m.assign(src, sw);
            refresh();
            MenuFeel.select(cells[sw]);
            cells[sw].pop();
            boolean swapped = other >= 0 && src < PadMap.STANDARD;
            if (swapped) cells[other].pop();
            say(swapped ? name(sw) + " and " + name(other) + " swapped" : name(sw) + " is set", false);
        }

        private void stop(String why) {
            view.removeCallbacks(over);
            waiting = -1;
            refresh();
            say(why, false);
        }

        private void say(String s, boolean now) {
            int n = m.moved(base);
            says.setText(s != null ? s : n == 0 ? where + ", from the next start" : n + (n == 1 ? " button changed" : " buttons changed"));
            says.setTextColor(now ? Look.YELLOW : s != null ? 0xFFFFF1D2 : Look.QUIET);
        }

        private void refresh() { for (Cell c : cells) c.set(); }

        /** The first standard button that presses a Switch button (-1: none) */
        private int source(int sw) { for (int i = 0; i < PadMap.SOURCES.length; i++) if (m.target[i] == sw) return i; return -1; }

        private static String name(int sw) { String n = PadMap.SWITCH_NAMES[sw]; return n.equals("+") ? "Plus" : n.equals("−") ? "Minus" : n; }

        private String printed(int src) {
            if (src < 0) return "None";
            String part = parts.get(PadMap.SOURCES[src]);
            if (part == null) return PadMap.label(src);
            switch (part) {   // short enough for a cell
                case "ls": return "L3";
                case "rs": return "R3";
                case "dup": return "Up";
                case "ddown": return "Down";
                case "dleft": return "Left";
                case "dright": return "Right";
                default: return PadSetup.partName(part, layout, drawing);
            }
        }

        /** One Switch button: its sign, what it is, and the controller button that presses it, yellow-edged when it is not the default */
        private final class Cell extends LinearLayout {
            private final int sw;
            private final TextView from, to;

            Cell(Context c, int sw) {
                super(c);
                this.sw = sw;
                setOrientation(HORIZONTAL);
                setGravity(Gravity.CENTER_VERTICAL);
                setPadding(Look.dp(c, 8), 0, Look.dp(c, 8), 0);
                setBackground(Look.round(0xFF38393D, Look.dp(c, 11)));
                setFocusable(true);
                setClickable(true);
                setOnClickListener(v -> pick(sw));
                setOnFocusChangeListener((v, on) -> { if (waiting < 0) { int s = source(sw); view.pulse(on && s >= 0 ? parts.get(PadMap.SOURCES[s]) : null); } });
                String sign = PadMap.SWITCH[sw];
                boolean stick = sign.equals("LS") || sign.equals("RS"), letter = PadMap.SWITCH_NAMES[sw].length() <= 2;
                from = chip(c, letter ? PadMap.SWITCH_NAMES[sw] : stick ? sign.substring(0, 1) : sign.equals("UP") ? "↑" : sign.equals("DOWN") ? "↓" : sign.equals("LEFT") ? "←" : "→");
                from.setBackground(edge(0xFF4A4B50, stick ? 0xFF8E9196 : 0));
                addView(from, new LayoutParams(LayoutParams.WRAP_CONTENT, Look.dp(c, 24)));
                TextView what = new TextView(c);
                what.setText(stick ? "Stick press" : letter ? "" : "D-pad");
                what.setTextSize(12);
                what.setSingleLine(true);
                what.setTextColor(Look.QUIET);
                what.setPadding(Look.dp(c, 7), 0, Look.dp(c, 4), 0);
                addView(what, new LayoutParams(0, LayoutParams.WRAP_CONTENT, 1));
                to = chip(c, "");
                addView(to, new LayoutParams(LayoutParams.WRAP_CONTENT, Look.dp(c, 24)));
            }

            private TextView chip(Context c, String s) {
                TextView t = new TextView(c);
                t.setText(s);
                t.setTextSize(12);
                t.setTypeface(Typeface.DEFAULT_BOLD);
                t.setTextColor(0xFFFFF1D2);
                t.setGravity(Gravity.CENTER);
                t.setIncludeFontPadding(false);
                t.setSingleLine(true);
                t.setMinWidth(Look.dp(c, 26));
                t.setPadding(Look.dp(c, 6), 0, Look.dp(c, 6), 0);
                return t;
            }

            private android.graphics.drawable.GradientDrawable edge(int fill, int stroke) {
                android.graphics.drawable.GradientDrawable d = Look.round(fill, Look.dp(a, 12));
                if (stroke != 0) d.setStroke(Look.dp(a, 1.5f), stroke);
                return d;
            }

            void set() {
                int s = source(sw);
                boolean wait = waiting == sw, changed = s < 0 || base.target[s] != sw;
                to.setText(wait ? "Press" : printed(s));
                to.setTextColor(wait ? Look.YELLOW : 0xFFFFF1D2);
                to.setBackground(edge(wait ? 0 : changed ? 0xFF6B5426 : 0xFF17181A, wait ? Look.YELLOW : changed ? Look.YELLOW : 0xFF55565B));
                setAlpha(waiting >= 0 && !wait ? 0.4f : 1);
                setContentDescription("Switch " + PadMap.SWITCH_NAMES[sw] + (wait ? ", waiting for a press" : ", pressed with " + printed(s)));
                if (wait) view.pulse(null);
            }

            void pop() {
                if (!dev.peanuts.ingame.Bars.moves(getContext())) return;
                to.setScaleX(0.7f); to.setScaleY(0.7f);
                to.animate().scaleX(1).scaleY(1).setDuration(360).setInterpolator(Look.SPRING).start();
            }
        }
    }
}
