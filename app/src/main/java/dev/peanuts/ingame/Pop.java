package dev.peanuts.ingame;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.function.IntConsumer;
import java.util.function.IntFunction;

import dev.peanuts.ui.MenuFeel;
import dev.peanuts.ui.Sheet;

/**
 * The dialogs over a running game: the app's one dialog (dev.peanuts.ui.Sheet) in the in-game menu's look, in the middle of the screen, its icon before its title.
 * With a controller the focus starts on what is chosen now, A and B are the buttons that are A and B in this game, on that controller, and the foot says them. The
 * system's bars stay away and the menu under it keeps its place.
 */
public final class Pop {
    private Pop() {}

    /** A controller's confirm and back keys in this game (dev.peanuts.app.InGamePanel.keys), by device id */
    public static volatile IntFunction<int[]> keys = device -> new int[] {KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_B};

    /** A dialog with its icon (pi_<name>) and title; show it with {@link #show} */
    public static Sheet sheet(Activity a, String icon, CharSequence title) {
        Sheet s = new Sheet(a, dev.peanuts.app.R.style.Theme_Peanuts_Dialog_Game);
        s.icon(Look.line(a, icon)).setTitle(title);
        return s;
    }

    /** Shows it, at most widthDp wide; first has the controller's focus (null: Android's own choice) */
    public static AlertDialog show(Activity a, Sheet s, int widthDp, View first) { return show(a, s, widthDp, first, null); }

    /** The same; before sees each key first (the button mapping waits for one) */
    public static AlertDialog show(Activity a, Sheet s, int widthDp, View first, android.content.DialogInterface.OnKeyListener before) {
        boolean pad = padUsed(a);
        AlertDialog d = s.create();
        window(a, d, before);
        d.show();
        Window w = d.getWindow();
        noBars(w);
        View in = s.scrolling();
        if (in != null) Look.soft(in);
        int screen = a.getResources().getDisplayMetrics().widthPixels;
        w.setLayout(Math.min(Look.dp(a, widthDp + 32), screen), ViewGroup.LayoutParams.WRAP_CONTENT);   // 16 dp of the panel's inset on each side
        w.clearFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);
        if (first != null) first.post(() -> { if (pad) first.requestFocusFromTouch(); else first.requestFocus(); });
        return d;
    }

    /** What stands alone in the middle of the dimmed game, with no panel around it (the session card); a tap beside it closes it */
    static android.app.Dialog bare(Activity a, View content, View first) {
        boolean pad = padUsed(a);
        android.app.Dialog d = new android.app.Dialog(a, dev.peanuts.app.R.style.Theme_Peanuts_Dialog_Game);
        d.requestWindowFeature(Window.FEATURE_NO_TITLE);
        d.setContentView(content);
        window(a, d, null);
        Window w = d.getWindow();
        w.setBackgroundDrawable(new android.graphics.drawable.ColorDrawable(0));
        w.setDimAmount(0.84f);
        d.show();
        noBars(w);
        w.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
        w.clearFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);
        content.setOnClickListener(v -> d.dismiss());
        if (first != null) first.post(() -> { if (pad) first.requestFocusFromTouch(); else first.requestFocus(); });
        return d;
    }

    private static void window(Activity a, android.app.Dialog d, android.content.DialogInterface.OnKeyListener before) {
        up = new java.lang.ref.WeakReference<>(d);
        d.setOnKeyListener((x, k, e) -> {
            if (before != null && before.onKey(x, k, e)) return true;
            if (!pad(e)) return false;
            int[] cb = keys.apply(e.getDeviceId());
            if (k == cb[1]) { if (e.getAction() == KeyEvent.ACTION_DOWN && e.getRepeatCount() == 0) { MenuFeel.back(d.getWindow().getDecorView()); d.cancel(); } return true; }
            if (k == cb[0]) {
                if (e.getRepeatCount() == 0) d.dispatchKeyEvent(new KeyEvent(e.getAction(), KeyEvent.KEYCODE_DPAD_CENTER));
                return true;
            }
            return k == KeyEvent.KEYCODE_BUTTON_A || k == KeyEvent.KEYCODE_BUTTON_B;   // the other one of the two: not Android's own confirm or back
        });
        Window w = d.getWindow();
        w.setWindowAnimations(Bars.moves(a) ? dev.peanuts.app.R.style.PeanutsPop : dev.peanuts.app.R.style.PeanutsSheetReduced);
        w.setFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE, WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);   // until it shows: a window that takes the focus brings the system's bars back
        frame(w.getDecorView());
    }

    private static void noBars(Window w) {
        WindowInsetsController bars = w.getInsetsController();
        if (bars != null) { bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE); bars.hide(WindowInsets.Type.systemBars()); }
    }

    private static java.lang.ref.WeakReference<android.app.Dialog> up;   // the newest dialog

    /** Whether one of these dialogs shows */
    public static boolean showing() { android.app.Dialog d = up == null ? null : up.get(); return d != null && d.isShowing(); }

    /** A key of a controller that is no Android device (dev.peanuts.app.UsbPad) while a dialog shows: as the window would take it, the D-pad moving the focus */
    public static void feed(KeyEvent e) {
        android.app.Dialog d = up == null ? null : up.get();
        if (d == null || !d.isShowing() || d.dispatchKeyEvent(e) || e.getAction() != KeyEvent.ACTION_DOWN) return;
        int k = e.getKeyCode(), dir = k == KeyEvent.KEYCODE_DPAD_UP ? View.FOCUS_UP : k == KeyEvent.KEYCODE_DPAD_DOWN ? View.FOCUS_DOWN : k == KeyEvent.KEYCODE_DPAD_LEFT ? View.FOCUS_LEFT : k == KeyEvent.KEYCODE_DPAD_RIGHT ? View.FOCUS_RIGHT : 0;
        View now = d.getCurrentFocus(), next = dir == 0 ? null : now == null ? d.getWindow().getDecorView().findViewById(android.R.id.content) : now.focusSearch(dir);
        if (next != null) next.requestFocusFromTouch();
    }
    /** Its sticks and triggers (the button mapping's drawing and answer) */
    public static void feed(android.view.MotionEvent e) { android.app.Dialog d = up == null ? null : up.get(); if (d != null && d.isShowing()) d.dispatchGenericMotionEvent(e); }

    /** Tags of buttons with round ends, grey and yellow: their focus frame follows the shape */
    static final String PILL = "pill", PILL_ON = "pill_on";

    /** The menus' focus frame on whatever has the focus in this window, with a tick at each step */
    private static void frame(View decor) {
        View[] lit = new View[1];
        decor.getViewTreeObserver().addOnGlobalFocusChangeListener((old, now) -> {
            if (lit[0] != null) { lit[0].setForeground(null); lit[0] = null; }
            if (now == null || now.isInTouchMode()) return;
            now.setDefaultFocusHighlightEnabled(false);
            boolean on = now.getTag() == PILL_ON;
            GradientDrawable f = Look.focus(now.getContext(), on || now.getTag() == PILL ? 21 : 12);
            if (on) f.setStroke(Look.dp(now.getContext(), 2.5f), 0xFFFFFFFF);   // yellow on yellow is no frame
            now.setForeground(f);
            lit[0] = now;
            if (old != null) MenuFeel.move(now);
        });
    }

    /** A list to choose from: each choice's name with a line under it (notes null or an empty line: none), the chosen one on brown with a check */
    public static AlertDialog choose(Activity a, String icon, CharSequence title, CharSequence[] names, CharSequence[] notes, int at, IntConsumer pick) {
        Sheet.Body list = new Sheet.Body(a);
        AlertDialog[] d = new AlertDialog[1];
        View first = null;
        for (int i = 0; i < names.length; i++) {
            int k = i;
            LinearLayout o = option(a, names[i], notes == null ? null : notes[i], i == at);
            o.setOnClickListener(v -> { MenuFeel.select(v); pick.accept(k); d[0].dismiss(); });
            list.add(o, 2);
            LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) o.getLayoutParams();
            lp.leftMargin = lp.rightMargin = -Look.dp(a, 12);   // the block reaches past the title's edge, its words stand on it
            if (i == at || first == null) first = o;
        }
        return d[0] = show(a, hints(a, sheet(a, icon, title).closes().setView(list)), 400, first);
    }

    static LinearLayout option(Context c, CharSequence name, CharSequence note, boolean on) {
        LinearLayout o = new LinearLayout(c);
        o.setOrientation(LinearLayout.HORIZONTAL);
        o.setGravity(Gravity.CENTER_VERTICAL);
        o.setMinimumHeight(Look.dp(c, 48));
        o.setPadding(Look.dp(c, 12), Look.dp(c, 6), Look.dp(c, 12), Look.dp(c, 6));
        o.setBackground(Look.round(on ? Look.PEANUT : 0, Look.dp(c, 12)));
        o.setFocusable(true);
        o.setClickable(true);
        o.setSelected(on);
        o.setLayoutParams(new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        LinearLayout words = new LinearLayout(c);
        words.setOrientation(LinearLayout.VERTICAL);
        TextView n = text(c, name, 15, on ? 0xFFFFF1D2 : Look.TEXT);
        n.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        words.addView(n);
        if (note != null && note.length() > 0) { TextView t = text(c, note, 12, on ? 0xFFD9C8A6 : Look.QUIET); t.setPadding(0, Look.dp(c, 2), 0, 0); words.addView(t); }
        o.addView(words, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        if (on) {
            ImageView check = new ImageView(c);
            check.setImageDrawable(Look.line(c, "check"));
            check.setContentDescription("Chosen");
            o.addView(check, new LinearLayout.LayoutParams(Look.dp(c, 22), Look.dp(c, 22)));
        }
        return o;
    }

    static TextView text(Context c, CharSequence s, float sp, int color) {
        TextView t = new TextView(c);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTextColor(color);
        return t;
    }

    /** The game's picture as it is on the screen now, small; null when there is none yet (set by dev.peanuts.app.InGamePanel) */
    public static volatile java.util.function.Consumer<java.util.function.Consumer<android.graphics.Bitmap>> picture;

    /** The app's own theme, dark, for a view that takes its colours from it (the controller's drawing) */
    public static Context dark(Activity a) {
        android.view.ContextThemeWrapper w = new android.view.ContextThemeWrapper(a, dev.peanuts.app.R.style.Theme_Peanuts);
        android.content.res.Configuration o = new android.content.res.Configuration();
        o.fontScale = 0;   // not set: the device's own
        o.uiMode = android.content.res.Configuration.UI_MODE_NIGHT_YES;
        w.applyOverrideConfiguration(o);
        return w;
    }

    // ---- The controller's buttons in the foot of a dialog or of the menu

    /** What a button does, in a bar that stays under a dialog's scrolling content, while a controller is in use */
    static Sheet hints(Activity a, Sheet s) {
        if (!padAttached()) return s;
        LinearLayout h = hints(a);
        h.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        h.setPadding(Look.dp(a, Sheet.SIDE), Look.dp(a, 10), Look.dp(a, Sheet.SIDE), Look.dp(a, 12));
        LinearLayout bar = new LinearLayout(a);
        bar.setOrientation(LinearLayout.VERTICAL);
        View line = new View(a);
        line.setBackgroundColor(Look.HAIRLINE);
        bar.addView(line, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Math.max(1, Look.dp(a, 1))));
        bar.addView(h);
        bar.setVisibility(padUsed(a) ? View.VISIBLE : View.GONE);
        Look.touchListener(bar, on -> bar.setVisibility(on ? View.GONE : View.VISIBLE));
        return s.foot(bar);
    }

    /** "A Select  B Back", with what is printed on the attached controller's own buttons */
    public static LinearLayout hints(Context c) {
        LinearLayout h = new LinearLayout(c);
        h.setOrientation(LinearLayout.HORIZONTAL);
        h.setGravity(Gravity.CENTER_VERTICAL);
        InputDevice d = attached();
        int[] cb = keys.apply(d == null ? -1 : d.getId());
        hint(h, printed(c, d, cb[0]), "Select");
        hint(h, printed(c, d, cb[1]), "Back");
        h.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        return h;
    }

    private static void hint(LinearLayout h, String button, String does) {
        Context c = h.getContext();
        TextView k = text(c, button, 11, Look.ON_YELLOW);
        k.setTypeface(Typeface.DEFAULT_BOLD);
        k.setGravity(Gravity.CENTER);
        k.setIncludeFontPadding(false);
        k.setMinWidth(Look.dp(c, 20));
        k.setPadding(button.length() > 1 ? Look.dp(c, 6) : 0, 0, button.length() > 1 ? Look.dp(c, 6) : 0, 0);
        GradientDrawable dot = Look.round(Look.TEXT, Look.dp(c, 10));
        k.setBackground(dot);
        LinearLayout.LayoutParams kl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, Look.dp(c, 20));
        if (h.getChildCount() > 0) kl.leftMargin = Look.dp(c, 14);
        h.addView(k, kl);
        TextView t = text(c, does, 12, Look.QUIET);
        t.setPadding(Look.dp(c, 6), 0, 0, 0);
        t.setSingleLine(true);
        h.addView(t);
    }

    /** What this controller has printed on the button that sends key ("B", "Circle", "Start") */
    public static String printed(Context c, InputDevice d, int key) {
        String name = KeyEvent.keyCodeToString(key).replace("KEYCODE_", "");
        if (d == null) return name.replace("BUTTON_", "");
        String kind = dev.peanuts.controllers.PadView.kind(dev.peanuts.controllers.PadPrefs.kind(d));
        String part = dev.peanuts.controllers.PadSetup.parts(kind, d.getVendorId(), d.getProductId(), dev.peanuts.controllers.PadPrefs.parts(c, d)).get(name);
        return part == null ? name.replace("BUTTON_", "") : dev.peanuts.controllers.PadSetup.partName(part, dev.peanuts.controllers.PadPrefs.get(c, d).layout, kind);
    }

    private static boolean pad(KeyEvent e) { return (e.getSource() & InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD || (e.getSource() & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK || KeyEvent.isGamepadButton(e.getKeyCode()); }

    /** The first controller attached (a real device that is a gamepad), null for none */
    public static InputDevice attached() {
        InputDevice own = null;
        for (int id : InputDevice.getDeviceIds()) {
            InputDevice d = InputDevice.getDevice(id);
            if (d == null || d.isVirtual() || !d.supportsSource(InputDevice.SOURCE_GAMEPAD)) continue;
            if (d.isExternal()) return d;   // one the player connected, before a handheld's own
            if (own == null) own = d;
        }
        return own;
    }

    public static boolean padAttached() { return attached() != null; }

    /** Whether a controller drives the menu now: one is attached and no finger was the last to touch it (dev.peanuts.app.InGamePanel knows of the bottom screen's keys) */
    public static volatile java.util.function.Predicate<Activity> finger = a -> a.getWindow().getDecorView().isInTouchMode();
    static boolean padUsed(Activity a) { return padAttached() && !finger.test(a); }
}
