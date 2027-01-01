package dev.peanuts.app;

import android.app.Activity;
import android.graphics.Typeface;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.CompoundButton;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;

/**
 * The in-game panel: slides in from the right over the running game, which goes on behind it, in tabs (TAB_NAMES; with the others ModsPanel adds) that InGamePanel puts on
 * a rail, so that each fits the screen of a phone held in landscape. Its own four are cards of rows (dev.peanuts.ingame.Cards): Performance (what the game runs at, the frame
 * rate cap, the picture's quality, frame generation: Native.fpsCapSet, ResPresets, GameUpscaler, Prefs.DRS, Lsfg), Display (the overlay: HudSettings; the picture:
 * GameActivity.picture; the filter: CrtFilter), Controls (Player 1: PadOrder; Button mapping, which applies at the next start: PadMapUi; rumble, motion, the on-screen
 * controls: TouchControls) and General (the menu itself: PanelLook, MenuFeel). A long choice opens a dialog in the middle of the screen (dev.peanuts.ingame.Pop). Every other
 * change applies at once, without going back to the launcher, and is
 * kept for the next start. Opened by Back (the phone's button or its edge swipe), a long press on the on-screen controls'
 * show / hide button, a swipe in from the right edge, or a controller (PadPanel: Home, or − and + held; Settings › Controller: in-game panel); closed the same
 * ways, by a tap beside it, or by the controller's B. With a controller (padKey, padMotion) the D-pad and the left stick move the focus (held: repeated),
 * left / right also change a row's value (Row.step), A presses, L / R switch tabs; A and B are the buttons that are the Switch's A and B in this game
 * (PadPanel.confirmBack, the game's Button mapping). The focused row has a yellow frame (focusMoved): the theme's own focus highlight is hard to see on the panel.
 */
final class SidePanel extends FrameLayout {
    private final Activity act;
    private final LinearLayout box, tabs;
    private final View sheet;
    private final ScrollView scroll;
    private final Rows rows;
    private dev.peanuts.ingame.Row rateRow, ownRow, autoRow, fgRow;   // Performance's rows with live lines (refresh)
    private int[] rates;       // the limit's notches, the lowest first (Prefs.PACE_CAPS' or the fps_target list's values)
    private boolean[] canRate;   // which of them this game takes now
    private boolean rateSet;   // the limit's row shows its value (its first time)
    private int gameOwned;     // the value for the game's own rate in that list
    private boolean open;
    private final Runnable tick = this::refresh;

    // The tabs: each a builder of its own (build); Performance's rows refresh twice a second while it shows
    static String[] TAB_NAMES = {"Performance", "Display", "Controls", "General"};   // not final, ModsPanel.opening puts Mods between Controls and General
    static int TAB_PERF = 0, TAB_DISPLAY = 1, TAB_CONTROLS = 2, TAB_GENERAL = 3;   // not final: ModsPanel puts Peanuts first, Cheats and Mods before Controls, General last
    private int tab = TAB_PERF;
    private static final int FOCUS = 0xFFFFD54F;   // the tab bar's selected tab and the focus frame: a banana yellow, dark text on it

    // A controller: its confirm and back keys (padButtons), the held direction and its repeat
    private int confirm = KeyEvent.KEYCODE_BUTTON_B, back = KeyEvent.KEYCODE_BUTTON_A;
    private int heldDir = PadPanel.NONE, stickHeld = PadPanel.NONE, repeats;
    private final Runnable repeat = this::repeatTick;
    private View lit;   // the view with the focus frame
    /** GameActivity: the game's held buttons released when the panel opens (releaseGameInput) */
    Runnable onOpen;

    /** What the panel sets beside its own settings: GameActivity's on-screen controls and the picture's position */
    interface Rows { TouchControls touch(); }

    // The ids of the rows a rebuild gives the focus back to (restyle)
    private static final int ID_SIZE = 5000, ID_TEXT = 5001, ID_LAYOUT = 5002, ID_RATE = 5010, ID_OWN = 5011, ID_AUTO = 5033, ID_CONSOLE = 5012, ID_RES = 5013, ID_RES_PRESET = 5014, ID_UP = 5015, ID_SHARP = 5016,
            ID_DRS = 5017, ID_FG = 5018, ID_FG_TARGET = 5019, ID_OVERLAY = 5020, ID_LINES = 5021, ID_LOOK = 5022, ID_FIT = 5023, ID_PICTURE = 5024, ID_PLACE = 5025, ID_CRT = 5026,
            ID_MAP = 5030, ID_ONE = 5031, ID_TOUCH = 5032, ID_JOYCONS = 5034, ID_DEAD_ZONES = 5035, ID_OPT_GROUP = 6000 /* 16 at most */, ID_OPT = 6300 /* the restart options by place (6300-6399) */;

    SidePanel(Activity a, Rows rows) {
        super(a);
        act = a;
        this.rows = rows;
        float dp = getResources().getDisplayMetrics().density;
        View scrim = new View(a);
        scrim.setBackgroundColor(0x66000000);
        scrim.setOnClickListener(v -> close());
        addView(scrim, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
        box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        int p = Math.round(16 * dp);
        box.setPadding(p, p, p, p);
        scroll = new ScrollView(a);
        dev.peanuts.ingame.Look.soft(scroll);
        scroll.addView(box);
        LinearLayout sh = new LinearLayout(a);   // the tab bar fixed at the top, the tab's rows scrolling under it
        sh.setOrientation(LinearLayout.VERTICAL);
        sh.setBackgroundColor(0xF0202124);
        tabs = new LinearLayout(a);
        tabs.setOrientation(LinearLayout.HORIZONTAL);
        tabs.setBackgroundColor(0xFF2D2E31);
        sh.addView(tabs, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
        sh.addView(scroll, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f));
        addView(sh, new LayoutParams(PanelLook.widthPx(Prefs.panelSize(a), dp, a.getResources().getDisplayMetrics().widthPixels), LayoutParams.MATCH_PARENT, Gravity.END));
        sheet = sh;
        InGamePanel.frame(this, sh, tabs, scroll);   // the quick menu, its tabs on a rail at the left with a header over the rows (dev.peanuts.ingame.Rail)
        dev.peanuts.ingame.Look.focusListener(this, this::focusMoved);   // kept from window to window (the bottom screen's menu gets a new window at each opening)
        setVisibility(GONE);
    }

    /** The controller's confirm and back keys (PadPanel.confirmBack: the buttons that are the Switch's A and B in this game) */
    void padButtons(int[] cb) { confirm = cb[0]; back = cb[1]; }

    /** each controller's own confirm and back keys (InGamePanel.keys: its own map over the game's, by device id); null: padButtons' for all */
    java.util.function.IntFunction<int[]> padKeysOf;

    /** The confirm and back keys of the controller a key came from */
    private int[] padButtons(KeyEvent e) { return padKeysOf != null ? padKeysOf.apply(e.getDeviceId()) : new int[] {confirm, back}; }

    boolean isOpen() { return open; }
    @Override public boolean isInTouchMode() { return super.isInTouchMode() && !InGamePanel.keyDriven(this); }   // the bottom screen's menu driven by keys: Android keeps that display in touch mode (InGamePanel.keyDriven)
    Rows rows() { return rows; }   // the bottom screen's menu builds the same rows (InGamePanel)
    void toggle() { if (open) close(); else open(); }
    /** Opened or closed by a controller (GameActivity: Home, or − and + held): opened, the focus on its first row, out of touch mode */
    void padToggle() { if (open) close(); else { open(); post(this::ensureFocus); } }

    void open() {
        if (open) return;
        if (InGamePanel.instead(this)) return;   // with one menu at the right, the swipe and the controls' button open that menu instead
        open = true;
        if (onOpen != null) onOpen.run();
        box.removeAllViews();
        tab = ModsPanel.opening(this, act, game(), tab);   // the tabs with Mods (dev.peanuts.mods.ModsTab) when it shows, and the tab shown last
        build();
        look();
        setVisibility(VISIBLE);
        InGamePanel.slideIn(this, sheet);   // in from the right, decelerating, the scrim fading in (dev.peanuts.ingame.Look's motion)
        post(() -> { if (open && !isInTouchMode()) focusFirst(); });
        removeCallbacks(tick);
        refresh();
    }

    void close() {
        if (!open) return;
        open = false;
        heldDir = stickHeld = PadPanel.NONE;
        removeCallbacks(repeat);
        InGamePanel.slideOut(this, sheet, () -> { if (!open) setVisibility(GONE); });   // out to the right, accelerating, the scrim fading
    }

    /**
     * A controller key while the panel is open (GameActivity.dispatchKeyEvent): back closes it, confirm presses what has the focus, the D-pad moves the focus (held:
     * repeated; left / right step a radio group or a slider), L / R switch tabs. Each acts on its press. Every key but Back is the panel's: false lets Back through
     */
    boolean padKey(KeyEvent e) {
        int k = e.getKeyCode();
        if (k == KeyEvent.KEYCODE_BACK) return false;   // the activity's Back closes the panel
        boolean press = e.getAction() == KeyEvent.ACTION_DOWN && e.getRepeatCount() == 0, up = e.getAction() == KeyEvent.ACTION_UP;
        int dir = PadPanel.ofKey(k);
        if (dir != PadPanel.NONE) { if (press) press(dir); else if (up) release(dir); return true; }
        if (!press) return true;
        int[] cb = padButtons(e);
        int confirm = cb[0], back = cb[1];   // this controller's own
        if (ModsPanel.padKey(k, findFocus(), confirm)) return true;   // Y (details) and X (All off) on the Mods tab
        boolean lost = findFocus() == null || isInTouchMode();
        if (k == back) InGamePanel.panelBack(this);   // back to the game menu when that opened the quick menu, else to the game
        else if (k == KeyEvent.KEYCODE_BUTTON_L1 || k == KeyEvent.KEYCODE_BUTTON_R1) { if (lost) ensureFocus(); showTab(PadPanel.tab(tab, k == KeyEvent.KEYCODE_BUTTON_L1 ? -1 : 1, TAB_NAMES.length)); }
        else if (k == confirm || k == KeyEvent.KEYCODE_DPAD_CENTER || k == KeyEvent.KEYCODE_ENTER) { if (lost) ensureFocus(); else activate(); }   // the first press only shows where the focus is
        return true;
    }

    /** A controller's sticks and hat while the panel is open: the hat or the left stick as a direction (PadPanel.stick), held like a D-pad key. The game gets none */
    boolean padMotion(MotionEvent e) {
        if (e.getAction() != MotionEvent.ACTION_MOVE) return true;
        int d = PadPanel.stick(e.getAxisValue(MotionEvent.AXIS_HAT_X), e.getAxisValue(MotionEvent.AXIS_HAT_Y), stickHeld);
        if (d == PadPanel.NONE) d = PadPanel.stick(e.getAxisValue(MotionEvent.AXIS_X), e.getAxisValue(MotionEvent.AXIS_Y), stickHeld);
        if (d != stickHeld) {
            if (stickHeld != PadPanel.NONE) release(stickHeld);
            stickHeld = d;
            if (d != PadPanel.NONE) press(d);
        }
        return true;
    }

    private void press(int dir) {
        if (dir == heldDir) return;   // the same direction from the D-pad's keys and its hat
        heldDir = dir;
        repeats = 0;
        move(dir);
        removeCallbacks(repeat);
        postDelayed(repeat, PadPanel.repeatDelay(0));
    }
    private void release(int dir) { if (dir == heldDir) { heldDir = PadPanel.NONE; removeCallbacks(repeat); } }
    private void repeatTick() {
        if (!open || heldDir == PadPanel.NONE) return;
        move(heldDir);
        postDelayed(repeat, PadPanel.repeatDelay(++repeats));
    }

    /** One step: left / right on a slider or a radio group change it, otherwise the focus moves to the nearest row that way (the ScrollView keeps it in sight) */
    private void move(int dir) {
        View f = findFocus();
        if (f == null || isInTouchMode()) { ensureFocus(); return; }
        if (dir == PadPanel.LEFT || dir == PadPanel.RIGHT) {
            int code = dir == PadPanel.LEFT ? KeyEvent.KEYCODE_DPAD_LEFT : KeyEvent.KEYCODE_DPAD_RIGHT;
            if (f instanceof dev.peanuts.ingame.Row && ((dev.peanuts.ingame.Row) f).step(dir == PadPanel.LEFT ? -1 : 1)) return;
            if (f instanceof SeekBar) { f.onKeyDown(code, new KeyEvent(KeyEvent.ACTION_DOWN, code)); return; }   // its own step, as the user's change (keyProgressIncrement)
            if (f instanceof RadioButton && f.getParent() instanceof RadioGroup && stepRadio((RadioGroup) f.getParent(), f, dir == PadPanel.RIGHT ? 1 : -1)) return;
        }
        int fd = dir == PadPanel.UP ? View.FOCUS_UP : dir == PadPanel.DOWN ? View.FOCUS_DOWN : dir == PadPanel.LEFT ? View.FOCUS_LEFT : View.FOCUS_RIGHT;
        View n = f.focusSearch(fd);
        if (n != null && inside(n) && !(fd == View.FOCUS_DOWN && under(f, box) && !under(n, box))) n.requestFocus();   // down from a tab's last row stays in the tab, not onto the rail beside it
        else if (fd == View.FOCUS_UP || fd == View.FOCUS_DOWN) scroll.smoothScrollBy(0, (fd == View.FOCUS_UP ? -1 : 1) * scroll.getHeight() / 3);   // the notes past the last row
    }

    /** Left / right on a radio group: the next choice that can be chosen, from the checked one in a list (vertical), from the focused one in a row */
    private boolean stepRadio(RadioGroup g, View f, int delta) {
        boolean[] can = new boolean[g.getChildCount()];
        for (int i = 0; i < can.length; i++) { View c = g.getChildAt(i); can[i] = c instanceof RadioButton && c.isEnabled() && c.getVisibility() == VISIBLE; }
        View checked = g.getCheckedRadioButtonId() != View.NO_ID ? g.findViewById(g.getCheckedRadioButtonId()) : null;
        int cur = g.getOrientation() == LinearLayout.VERTICAL && checked != null ? g.indexOfChild(checked) : g.indexOfChild(f);
        int t = PadPanel.step(can, cur, delta);
        if (t == cur) return g.getOrientation() == LinearLayout.VERTICAL;   // a list's ends: stay; a row's ends: on to what is beside it
        View c = g.getChildAt(t);
        c.requestFocus();
        c.performClick();
        return true;
    }

    /** Confirm: presses what has the focus (a slider takes left / right instead) */
    private void activate() {
        View f = findFocus();
        if (f != null && !(f instanceof SeekBar)) f.performClick();
    }

    private boolean inside(View v) { return under(v, sheet); }
    private static boolean under(View v, View in) {
        for (Object p = v; p instanceof View; p = ((View) p).getParent()) if (p == in) return true;
        return false;
    }

    /** Out of touch mode (a controller is in use: requestFocusFromTouch), the focus on the panel: kept where it is, else on the tab's first row */
    private void ensureFocus() {
        if (!open) return;
        View f = findFocus();
        if (f != null && !isInTouchMode()) return;
        View t = tabs.getChildAt(tab);
        if (t != null) t.requestFocusFromTouch();
        focusFirst();
    }
    private View firstRow() { java.util.ArrayList<View> l = box.getFocusables(View.FOCUS_FORWARD); return l.isEmpty() ? null : l.get(0); }
    private void focusFirst() {
        View f = firstRow() == null ? tabs.getChildAt(tab) : firstRow();
        if (f != null) f.requestFocus();
    }

    /** The focus frame: a yellow outline on the focused row of the panel (not in touch mode, where nothing has the focus) */
    private void focusMoved(View old, View now) {
        if (lit != null) { lit.setForeground(null); lit = null; }
        if (now == null || !inside(now) || isInTouchMode()) return;
        boolean row = now instanceof dev.peanuts.ingame.Row;
        InGamePanel.help(this, row ? ((dev.peanuts.ingame.Row) now).help() : "");
        if (row && now == firstRow()) scroll.smoothScrollTo(0, 0);   // the first row brings what stands over it back into sight
        float dp = getResources().getDisplayMetrics().density;
        android.graphics.drawable.GradientDrawable d = new android.graphics.drawable.GradientDrawable();
        d.setColor(0x26FFD54F);
        now.setDefaultFocusHighlightEnabled(false);   // the frame alone, no grey veil under it
        android.graphics.drawable.GradientDrawable own = now.getBackground() instanceof android.graphics.drawable.GradientDrawable ? (android.graphics.drawable.GradientDrawable) now.getBackground() : null;
        boolean yellow = own != null && own.getColor() != null && own.getColor().getDefaultColor() == FOCUS;
        d.setStroke(Math.round(2.5f * dp), yellow ? 0xFFFFFFFF : FOCUS);   // yellow on yellow is no frame
        d.setCornerRadius(row ? 14 * dp : own != null && own.getCornerRadius() > 0 ? own.getCornerRadius() : 6 * dp);   // the button's own corners
        now.setForeground(d);
        lit = now;
    }

    /** The tab bar: one button per tab (the selected one filled), then ✕; large enough to tap (the panel's row height, 48 dp at least), named for TalkBack */
    private void tabBar() {
        if (InGamePanel.rail(this, tab, this::showTab)) return;   // the rail instead of the bar
        tabs.removeAllViews();
        float dp = getResources().getDisplayMetrics().density;
        int h = Math.max(Math.round(48 * dp), PanelLook.rowPx(Prefs.panelSize(act), dp)), pad = Math.round(4 * dp);
        for (int i = 0; i < TAB_NAMES.length; i++) {
            int k = i;
            boolean on = i == tab;
            TextView t = new TextView(act);
            t.setText(TAB_NAMES[i]);
            t.setGravity(Gravity.CENTER);
            t.setMaxLines(1);
            t.setIncludeFontPadding(false);
            t.setTextSize(TypedValue.COMPLEX_UNIT_SP, 16);   // one size for every tab, set once the bar is laid out (tabTextSize)
            t.setPadding(pad, 0, pad, 0);
            t.setTypeface(on ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
            t.setTextColor(on ? 0xFF000000 : 0xFFE8EAED);
            t.setBackgroundColor(on ? FOCUS : 0);
            t.setSelected(on);
            t.setFocusable(true);
            t.setOnClickListener(v -> showTab(k));
            t.setContentDescription(TAB_NAMES[i] + " tab, " + (i + 1) + " of " + TAB_NAMES.length + (on ? ", selected" : ""));
            tabs.addView(t, new LinearLayout.LayoutParams(0, h, 1f));
        }
        TextView x = new TextView(act);
        x.setText("×");
        x.setGravity(Gravity.CENTER);
        x.setTextSize(18);
        x.setTextColor(0xFFE8EAED);
        x.setFocusable(true);
        x.setOnClickListener(v -> close());
        x.setContentDescription("Close the panel, back to the game");
        tabs.addView(x, new LinearLayout.LayoutParams(h, h));
        ModsPanel.afterLayout(tabs, this::tabTextSize);   // once the bar is laid out, also at the panel's first opening (a post ran before it: no fit, which five tabs need)
    }

    /** One text size for all tab labels: the largest (16 sp at most, 10 at least) at which the widest label, in bold as when selected, fits its tab.
     *  Auto-sizing each label on its own shrank "Performance" alone and set it lower than the others */
    private void tabTextSize() {
        if (tabs.getChildCount() <= TAB_NAMES.length) return;
        float sp = getResources().getDisplayMetrics().scaledDensity, fit = 16;
        android.graphics.Paint p = new android.graphics.Paint();
        p.setTypeface(Typeface.DEFAULT_BOLD);
        p.setTextSize(16 * sp);
        for (int i = 0; i < TAB_NAMES.length; i++) {
            TextView t = (TextView) tabs.getChildAt(i);
            int room = t.getWidth() - t.getPaddingLeft() - t.getPaddingRight();
            float w = p.measureText(TAB_NAMES[i]);
            if (room > 0 && w > room) fit = Math.min(fit, 16 * room / w);
        }
        float size = Math.max(10, (float) Math.floor(fit * 2) / 2);
        for (int i = 0; i < TAB_NAMES.length; i++) ((TextView) tabs.getChildAt(i)).setTextSize(TypedValue.COMPLEX_UNIT_SP, size);
    }

    /** Another tab: its rows built, scrolled to its top; with a controller the focus on its first row */
    private void showTab(int k) {
        if (!open || k == tab) return;
        tab = k;
        box.removeAllViews();
        build();
        look();
        scroll.scrollTo(0, 0);
        if (!isInTouchMode() && !InGamePanel.railFocused()) focusFirst();   // a tab switched from the rail keeps the focus there
        refresh();
    }

    /** The panel's size and text size (Prefs.panelSize / panelText): its width, and every row's least height and text size, over what build() made */
    private void look() {
        float dp = getResources().getDisplayMetrics().density;
        int size = Prefs.panelSize(act), w = PanelLook.widthPx(size, dp, getResources().getDisplayMetrics().widthPixels);
        if (sheet.getLayoutParams().width != w) { sheet.getLayoutParams().width = w; sheet.requestLayout(); }
        look(box, PanelLook.textScale(Prefs.panelText(act)), PanelLook.rowPx(size, dp));
        dev.peanuts.ui.PanelPolish.apply(box);   // the panel's segmented choices, headings, notes and buttons
        InGamePanel.laid(this, box, tab);   // what moved to the game menu (Pause, Stop, Back to the game, Button mapping); a new tab fades in
    }
    private static void look(View v, float text, int row) {
        if (dev.peanuts.ingame.Cards.TAG.equals(v.getTag())) return;   // made at this size
        if (v instanceof TextView) {
            TextView t = (TextView) v;
            if (text != 1f) t.setTextSize(TypedValue.COMPLEX_UNIT_PX, t.getTextSize() * text);
            if (v instanceof Button || v instanceof CompoundButton) t.setMinHeight(row);
        } else if (v instanceof SeekBar) v.setMinimumHeight(row);
        if (v instanceof ViewGroup) for (int i = 0; i < ((ViewGroup) v).getChildCount(); i++) look(((ViewGroup) v).getChildAt(i), text, row);
    }

    /** Built again with the new look or labels, at once (from a choice's listener: after it returns), the focus back on the choice that was pressed */
    private void restyle(int focusId) {
        int of = tab;
        int rows = cardRows(box.findViewById(focusId));
        postDelayed(() -> {
            if (!open || tab != of) return;
            int y = scroll.getScrollY();
            View now = box.findFocus();   // the controller may be a row further by now
            int id = now != null && now.getId() != NO_ID ? now.getId() : focusId;
            box.removeAllViews();
            build();
            look();
            scroll.post(() -> {
                scroll.scrollTo(0, y);
                View f = id != 0 ? box.findViewById(id) : null;
                if (f != null) f.requestFocus();
                unfold(box.findViewById(focusId), rows);
            });
            refresh();
        }, dev.peanuts.ingame.Bars.moves(act) ? 210 : 0);   // once the choice that was made has slid to its place
    }

    private static int cardRows(View row) { return row != null && row.getParent() instanceof LinearLayout ? ((LinearLayout) row.getParent()).getChildCount() : 0; }

    /** The rows a choice added under it come in and the list goes down with them, so far as the choice itself stays in sight */
    private void unfold(View row, int before) {
        int now = cardRows(row);
        if (before == 0 || now <= before) return;
        LinearLayout card = (LinearLayout) row.getParent();
        boolean moves = dev.peanuts.ingame.Bars.moves(act);
        float dp = getResources().getDisplayMetrics().density;
        for (int i = card.indexOfChild(row) + 1, k = 0; i < card.getChildCount() && k < now - before; i++, k++) {
            View v = card.getChildAt(i);
            v.setAlpha(0);
            if (moves) v.setTranslationY(-10 * dp);
            v.animate().alpha(1).translationY(0).setStartDelay(moves ? 40L * k : 0).setDuration(moves ? 240 : 120).setInterpolator(dev.peanuts.ingame.Look.OUT).start();
        }
        android.graphics.Rect r = new android.graphics.Rect(0, 0, card.getWidth(), card.getHeight());
        scroll.offsetDescendantRectToMyCoords(card, r);
        int y = scroll.getScrollY(), top = r.top + row.getTop() - Math.round(8 * dp), to = Math.min(r.bottom + Math.round(12 * dp) - scroll.getHeight(), top);
        if (to <= y) return;
        if (moves) scroll.smoothScrollTo(0, to); else scroll.scrollTo(0, to);
    }

    /** A tab's cards at the panel's text size and row height, the rows' lines in its foot */
    private dev.peanuts.ingame.Cards cards() {
        return new dev.peanuts.ingame.Cards(act, box, PanelLook.textScale(Prefs.panelText(act)), PanelLook.rowPx(Prefs.panelSize(act), getResources().getDisplayMetrics().density), rowsWidth(act, box),
                t -> InGamePanel.help(this, t));
    }

    /** The room for a tab's rows: the panel less its rail and the rows' side padding */
    static int rowsWidth(Activity a, LinearLayout box) {
        android.util.DisplayMetrics m = a.getResources().getDisplayMetrics();
        return PanelLook.widthPx(Prefs.panelSize(a), m.density, m.widthPixels) - Math.round(60 * m.density) - box.getPaddingLeft() - box.getPaddingRight();
    }

    /** Shows the tab of this name, the controller on its first row */
    void go(String name) {
        for (int i = 0; i < TAB_NAMES.length; i++) if (TAB_NAMES[i].equals(name)) { showTab(i); return; }
    }

    /** The running game's title ID (GameActivity's intent): the panel's settings are that game's own */
    private String game() { return String.valueOf(act.getIntent().getStringExtra("title_id")); }

    /** The tab's rows (TAB_NAMES) */
    private void build() {
        tabBar();
        rateRow = ownRow = autoRow = null;
        rateSet = false;
        fgRow = null;
        if (ModsPanel.build(this, act, box, tab)) return;   // the Mods tab (dev.peanuts.mods.ModsTab); keeps which tab shows
        if (tab == TAB_DISPLAY) display();
        else if (tab == TAB_CONTROLS) controls();
        else if (tab == TAB_GENERAL) general();
        else performance();
    }

    // ---- Performance: how it runs now, the frame rate, the picture's quality, frame generation

    private void performance() {
        dev.peanuts.ingame.Cards k = cards();
        k.section(null).addView(new dev.peanuts.ingame.LiveCard(act));
        frameRate(k);
        quality(k);
        frameGen(k);
        gameOptions(k);
    }

    /** The limit as a slider over every rate, the ones this game or screen does not take in grey, and "Let the game decide", which puts the point on the game's own rate */
    private void frameRate(dev.peanuts.ingame.Cards k) {
        String g = game();
        boolean limited = Prefs.limited(g);   // a frame limit, no locking (Prefs.PACE_CAPS)
        int[] menu = limited ? FrameRateCaps.menu() : FrameRateCaps.targetMenu();
        gameOwned = limited ? FrameRateCaps.GAME_OWNED : 0;
        java.util.List<Integer> up = new java.util.ArrayList<>();
        for (int i = menu.length - 1; i >= 0; i--) if (menu[i] != gameOwned) up.add(menu[i]);   // the lowest first
        rates = new int[up.size()];
        String[] names = new String[rates.length];
        for (int i = 0; i < rates.length; i++) { rates[i] = up.get(i); names[i] = String.valueOf(fps(rates[i])); }
        k.section("Frame rate");
        rateRow = k.notches(ID_RATE, "gauge", "Limit", "", names, 0, i -> (cap() == gameOwned ? "Game, " : automatic() ? "Automatic, " : "") + names[i] + " fps", i -> pickCap(rates[i]));
        ownRow = k.toggle(ID_OWN, "game", "Let the game decide", "The point moves to the rate the game picks itself.", cap() == gameOwned, on -> {
            int i = on || canRate == null ? rateRow.at() : dev.peanuts.ingame.Notches.nearest(canRate, rateRow.at() / (rates.length - 1f));   // off: the nearest rate this game takes
            if (on || i >= 0) pickCap(on ? gameOwned : rates[i]); else refresh();
        });
        autoRow = limited && !FrameRateCaps.autoRates(Profile.of(g)).isEmpty() ? k.toggle(ID_AUTO, "gauge", "Automatic", "Picks the highest rate this phone keeps steady.", automatic(), on -> {
            int i = on || canRate == null ? rateRow.at() : dev.peanuts.ingame.Notches.nearest(canRate, rateRow.at() / (rates.length - 1f));   // off: the rate it held
            if (on || i >= 0) pickCap(on ? FrameRateCaps.AUTO : rates[i]); else refresh();
        }) : null;
        if (Prefs.paced(g))   // Full game speed at low frame rates: sead's controller at the measured rate (Game settings has the same), live in the host
            k.toggle(0, "fast-forward", "Full speed below 60 fps", "The game keeps its normal speed at 30 or 40 fps.", Prefs.decouple(act, g), on -> { Prefs.decouple(act, g, on); Native.decoupleSet(on); });
        if (Prefs.steps(g))   // Hold 60 fps: one step a frame at the cap of 60 (Game settings has the same), live in the host
            k.toggle(0, "lock", "Hold 60 fps", "Never drops to 30 by itself. May slow down in heavy scenes.", Prefs.hold60(act, g), on -> { Prefs.hold60(act, g, on); Native.hold60Set(on); });
        if (limited && Prefs.presentOnly(g)) k.note(Prefs.PRESENT_ONLY_NOTE);   // fps_limit_present: the limit paces the presents only
        if (limited && Prefs.fpsVariant(g)) k.note(Prefs.FPS_VARIANT_NOTE);     // the cap starts another version of the game (Profile.fpsVariant)
        showRate();
    }

    private boolean automatic() { return Prefs.limited(game()) && cap() == FrameRateCaps.AUTO; }
    private static int fps(int cap) { return cap <= 0 ? 60 : cap; }   // a limited game's 60 is stored as 0

    /** The cap chosen, gameOwned when the game picks its own */
    private int cap() {
        if (Prefs.limited(game())) return Prefs.paceCap(act, game());
        if (Prefs.ownRate(act, game())) return 0;
        int live = Integer.parseInt(Native.fpsCapStatus().split(" ")[0]);
        return Math.max(0, live >= 0 ? live : Prefs.fpsCap(act, game()));   // the cap in effect (env.txt or DM_CTL may have set another)
    }

    private void pickCap(int v) {
        Prefs.fpsCap(act, game(), v);   // the running game's own cap from now on (the main screen's stays the default of the others)
        if (Prefs.limited(game())) {
            if (act instanceof GameActivity) ((GameActivity) act).holdNow(v);
        } else Native.fpsCapSet(v);
        refresh();
    }

    private Integer held(int pick) { return act instanceof GameActivity ? ((GameActivity) act).heldNow(pick) : null; }

    /** The two rows as things are now: the point, the rates in grey, the line that says what waits or holds */
    private void showRate() {
        String[] f = Native.fpsCapStatus().split(" ");
        int cap = Integer.parseInt(f[0]), held = Integer.parseInt(f[1]), now = Integer.parseInt(f[2]);
        String g = game();
        boolean limited = Prefs.limited(g), heat = f.length > 4 && f[4].equals("1");   // held for heat (the thermal cap; a profile's thermal_cap)
        // the caps the host holds now, 40 and 45 too (Prefs.offeredCaps, the stats page and adb take the same); its answer counts once the game presents
        int[] offered = limited ? Prefs.paceOffered(act, g) : Prefs.offeredCaps(act, g, cap >= 0 && now > 0 ? held : -1);
        if (!limited && cap >= 0 && now > 0) { Prefs.ownRate(act, g, held == 0); Prefs.hostRates(act, g, held); }   // remember native-rate-only titles for Game settings; and the rates it holds
        boolean fixed = !limited && (cap < 0 || held == 0 && now > 0);   // no cap in this build, or a game that picks its own frame rate: nothing to set
        boolean[] can = new boolean[rates.length];
        for (int i = 0; i < rates.length; i++) can[i] = !fixed && FrameRateCaps.contains(offered, rates[i]);
        int chosen = cap();
        boolean own = chosen == gameOwned || fixed, auto = limited && chosen == FrameRateCaps.AUTO;
        int[] shown = new int[rates.length];
        for (int i = 0; i < rates.length; i++) shown[i] = fps(rates[i]);
        // the game's own rate: what it runs at when it decides already, else its profile's, else 60
        float measured = dev.peanuts.ingame.Session.fps();
        boolean runsOwn = !limited || act instanceof GameActivity && ((GameActivity) act).gameOwnedAtStart();
        float goal = auto ? GameActivity.autoRate() : !own ? fps(chosen) : runsOwn && measured > 5 ? measured : Prefs.profileLimit(g) > 0 ? Prefs.profileLimit(g) : 60;
        canRate = can;
        rateRow.can(can).own(own || auto);
        int at = dev.peanuts.ingame.Notches.nearestValue(shown, goal);
        boolean autoWas = autoRow != null && autoRow.at() == 1;
        if (at != rateRow.at() || own != (ownRow.at() == 1) || auto != autoWas || !rateSet) { rateSet = true; rateRow.at(at); }
        if (own != (ownRow.at() == 1)) ownRow.at(own ? 1 : 0);
        ownRow.setEnabled(!fixed && !Prefs.needsClock(act, g));
        if (autoRow != null) {
            if (auto != autoWas) autoRow.at(auto ? 1 : 0);
            autoRow.sub(auto ? GameLaunchPolicy.autoText(Native.autoStatus(), "fps") : null);
            autoRow.setEnabled(FrameRateCaps.contains(offered, FrameRateCaps.AUTO));
        }

        String line = null;
        if (heat) line = Prefs.HEAT_TEXT;
        else if (limited) {
            boolean startedOwned = act instanceof GameActivity && ((GameActivity) act).gameOwnedAtStart();
            boolean restart = act instanceof GameActivity ? ((GameActivity) act).fpsRestartRequired(chosen) : (chosen == FrameRateCaps.GAME_OWNED) != startedOwned;
            int runs = f.length > 3 ? Integer.parseInt(f[3]) : 0;
            // a game whose frame step moves in whole vsyncs (rt-horizon host_os/fps_lock/limit.rs dm_fps_limit_step) runs 45 and 40 at 30, at full speed
            boolean other = now > 0 && chosen > 0 && runs > 0 && 60 % chosen != 0 && runs < chosen;
            if (restart && held(chosen) == null) line = "Restart the game to apply this.";
            else if (other) line = chosen + " fps runs at " + runs + " here, at full game speed.";
            else line = Prefs.screenRunsNote(act, g);   // a stored 90 or 120 above the display's highest rate runs at that rate
        } else if (cap < 0) line = "This build has no frame rate cap.";
        else if (fixed) line = "This game picks its own frame rate.";
        rateRow.sub(line == null ? null : dev.peanuts.smooth.DevView.panel(act, line));   // Developer view off: player words
        Integer hold = limited && own && !runsOwn ? held(chosen) : null;
        ownRow.sub(hold != null ? "Held at " + fps(hold) + " fps. From the next start the game decides." : limited && own != runsOwn ? "From the next start" : null);
        String why = Prefs.screenNote(act, g);   // why 90 or 120 is grey (fps cap audit B5)
        rateRow.help(fixed ? "This game sets its own frame rate, so there is nothing to choose." : own ? "Move the point to set your own limit." : "Lower saves battery and heat." + (why != null ? " " + why : ""));
    }

    /** Console mode, Resolution, the Upscaler with its sharpness, and the dynamic resolution: each only for a game that has it */
    private void quality(dev.peanuts.ingame.Cards k) {
        String g = game();
        Profile p = Profile.of(g);
        boolean console = ScreenMode.fixed(g) == null, res = p != null && p.hasResolution();
        boolean simple = Prefs.simpleRes(act, g);   // a game with Resolution presets, tester rows off: no Upscaler or Dynamic resolution here (Settings › Help › Tester settings)
        boolean up = !simple && (Prefs.dlssGame(g) || GameUpscaler.shown(act, g)), drs = Prefs.drsGame(g) && !simple;
        String scale = GameLaunchPolicy.autoText(Native.autoStatus(), "res");   // Resolution scale on Automatic: decided at the start, for the whole run
        if (!console && !res && !up && !drs && scale == null) return;
        k.section("Picture quality");
        if (scale != null) k.note("Resolution scale, Automatic: " + scale);
        // Console mode (Docked / Handheld) while the game runs, for a game whose Resolution does not set the mode (ScreenMode): the host changes the
        // operation mode and posts the console's change notifications, as when a Switch is taken out of its dock (Native.graphicsModeSet with the scale following the
        // mode, rt-horizon host_os/oe.rs nxhost_graphics_mode_set); the choice is kept for the game
        if (console) k.choice(ID_CONSOLE, "docked", "Console mode", "As when a Switch leaves its dock. Some games change at their next scene.", ScreenMode.SHORT, ScreenMode.mode(act, g), m -> {
            ScreenMode.set(act, g, m);
            if (act instanceof GameActivity && !Native.graphicsModeSet(-1, 1 - m)) Native.note("Console mode: this host cannot change it while the game runs; it applies at the next start");
        });
        if (res) resolution(k, p, simple);
        if (up) upscaler(k);
        if (drs) {   // the render size's range (Prefs.DRS), applied at each step: the smallest size at the left, Off (the full size) at the right
            int n = Prefs.DRS.length;
            String[] names = new String[n];
            for (int i = 0; i < n; i++) names[i] = Prefs.DRS_NAMES[n - 1 - i];
            k.notches(ID_DRS, "dynamic", "Dynamic resolution", "How small the game may draw for a moment when a scene gets heavy.", names, n - 1 - Prefs.drs(act, g),
                    i -> i == n - 1 ? "Off" : "Down to " + names[i], i -> { int v = n - 1 - i; Prefs.drs(act, g, v); Native.drsSet(Prefs.DRS[v][0], Prefs.DRS[v][1]); });
        }
    }

    /**
     * Resolution: this game's Game resolution (the same choices and the same setting as Game settings › Game resolution), only for a game whose profile has a lever
     * (Profile.hasResolution). A game with graphics_scale rows changes now: the host takes the choice's graphics scale and operation mode and posts the console's change
     * notifications, which the game answers by querying them again and resizing its scenes (Native.graphicsModeSet, rt-horizon host_os/oe.rs nxhost_graphics_mode_set). A window_fn
     * game takes it at the next start. A game with one docked and one handheld row gets those two as a choice instead (Profile.modes).
     * A game with Resolution presets (ResPresets) gets them instead: the preset's window changes now, its 3D scene at the next start (the RomFS overlay is read at boot);
     * under Advanced the window row follows as before.
     */
    private void resolution(dev.peanuts.ingame.Cards k, Profile p, boolean simple) {
        String g = game(), next = "From the next start";
        boolean now = p.resolutionLive() && act instanceof GameActivity;
        java.util.List<ResPresets.Preset> ps = ResPresets.presets(p);
        if (!ps.isEmpty()) {
            String rc = Prefs.resolutionChoice(act, g);
            ResPresets.Preset cur = ResPresets.of(ps, rc);
            k.open(ID_RES_PRESET, "resolution", "Resolution", "Lower is faster and softer. The 3D picture changes at the next start.", cur != null ? cur.label : simple ? "Custom" : "Advanced", () -> {
                String rec = Prefs.rec(act, g, Recommend.RES_PRESET);
                int n = ps.size() + (simple ? 0 : 1);   // the tester rows are off (Settings › Help): the profile's choices alone
                String[] names = new String[n], notes = new String[n];
                for (int i = 0; i < ps.size(); i++) {
                    names[i] = ps.get(i).label;
                    notes[i] = ps.get(i).detail() + (ps.get(i).id.equals(rec) ? ". Recommended for this device" : i == 0 ? ". The game's own" : "");
                }
                if (!simple) { names[n - 1] = "Advanced"; notes[n - 1] = "For testers: the window and the 3D scene set apart"; }
                dev.peanuts.ingame.Pop.choose(act, "resolution", "Resolution", names, notes, cur != null ? ps.indexOf(cur) : simple ? -1 : ps.size(), w -> {
                    Prefs.resPreset(act, g, w < ps.size() ? ps.get(w).id : ResPresets.ADVANCED);   // the game's own setting: the next start takes it too
                    if (now) window(p.resolutionLive(Prefs.startWindow(act, game())));
                    restyle(ID_RES_PRESET);
                });
            });
            if (!ResPresets.ADVANCED.equals(rc) || simple) return;
        }
        String title = ps.isEmpty() ? "Resolution" : "Window", cur = Prefs.gameWindow(act, g), line = now ? "The size the game draws at." : "The size the game draws at, from its next start.";
        String[] modes = p.modes();
        java.util.function.Consumer<String> set = v -> {
            Prefs.gameWindow(act, g, v);   // the game's own setting: the next start takes it too
            if (!ps.isEmpty()) Prefs.resPreset(act, g, ResPresets.ADVANCED);   // a window chosen under Advanced keeps Advanced
            if (now) window(p.resolutionLive(Prefs.gameWindow(act, g)));
        };
        if (modes != null) {   // one docked and one handheld row (Profile.modes)
            k.choice(ID_RES, "docked", "Console mode", line, ScreenMode.SHORT, Math.max(0, p.modeOf(cur)), i -> set.accept(modes[i])).sub(now ? null : next);   // Original shows as Docked (Profile.modeOf)
            return;
        }
        k.open(ID_RES, "resolution", title, line, Prefs.ownWindow(act, g) ? shortWindow(cur) : "Default", () -> {
            String[] names = new String[Prefs.WINDOWS.length + 1], notes = new String[names.length];
            names[0] = "Default";
            notes[0] = shortWindow(Prefs.defaultWindow(act, g)) + ", as in Settings";
            for (int i = 0; i < Prefs.WINDOWS.length; i++) {   // a choice the game draws at another size says so (Profile.windowLabel)
                String[] s = split(p.windowLabel(Prefs.WINDOWS[i], Prefs.WINDOW_NAMES[i]));
                names[i + 1] = s[0]; notes[i + 1] = s[1];
            }
            int at = Prefs.ownWindow(act, g) ? 1 + Math.max(0, java.util.Arrays.asList(Prefs.WINDOWS).indexOf(cur)) : 0;
            dev.peanuts.ingame.Pop.choose(act, "resolution", title, names, notes, at, w -> { set.accept(w == 0 ? null : Prefs.WINDOWS[w - 1]); restyle(ID_RES); });
        }).sub(now ? null : next);
    }

    private static void window(int[] m) { if (m != null && !Native.graphicsModeSet(m[0], m[1])) Native.note("Resolution: this host cannot change the window live; it applies at the next start"); }
    private static String shortWindow(String w) { int i = java.util.Arrays.asList(Prefs.WINDOWS).indexOf(w); return i < 0 ? w : Prefs.WINDOW_SHORT[i]; }

    /** "Bilinear (fastest, softest)" as a name and its line: "Bilinear", "Fastest, softest" */
    static String[] split(String s) {
        int a = s.indexOf(" ("), b = s.lastIndexOf(')');
        if (a < 0 || b < a) return new String[] {s, ""};
        String n = s.substring(a + 2, b);
        return new String[] {s.substring(0, a), n.isEmpty() ? "" : Character.toUpperCase(n.charAt(0)) + n.substring(1)};
    }

    private static void choose(Activity a, String icon, String title, String[] all, int at, java.util.function.IntConsumer pick) {
        String[] names = new String[all.length], notes = new String[all.length];
        for (int i = 0; i < all.length; i++) { String[] s = split(all[i]); names[i] = s[0]; notes[i] = s[1]; }
        dev.peanuts.ingame.Pop.choose(a, icon, title, names, notes, at, pick);
    }

    /** The Upscaler (the game's own upscaler and the window's scaling to the screen), for games whose network it replaces; for a game on the DLSS stand-in (no network to
     *  replace), the stand-in's modes with Motion clarity. Sharpness only where the choice has one */
    private void upscaler(dev.peanuts.ingame.Cards k) {
        String g = game();
        boolean dlss = Prefs.dlssGame(g);
        String[] all = dlss ? DlssTune.MODE_NAMES : GameUpscaler.MODES;
        int at = dlss ? GameUpscaler.dlssMode(act, g) : GameUpscaler.mode(act, g);
        dev.peanuts.ingame.Row up = k.open(ID_UP, "upscale", "Upscaler", "Brings the picture to the size of your screen.", split(all[at])[0], () ->
                choose(act, "upscale", "Upscaler", all, dlss ? GameUpscaler.dlssMode(act, g) : GameUpscaler.mode(act, g), i -> {
                    if (dlss) GameUpscaler.dlssMode(act, g, i); else GameUpscaler.mode(act, g, i);
                    restyle(ID_UP);
                }));
        if (act instanceof GameActivity && !((GameActivity) act).live()) up.sub("From the next start");   // this run takes no live changes: DM_CTL is off
        if (dlss && DlssTune.showsClarity(at)) {
            String[] c = {"Steady", "", "", "", "Clear"};
            k.notches(0, "clarity", "Motion clarity", "Clear shows more in motion and may flicker.", c, GameUpscaler.clarity(act, g), i -> DlssTune.CLARITY_NAMES[i], i -> GameUpscaler.clarity(act, g, i));
        }
        if (dlss ? !DlssTune.showsSharp(at) : at != GameUpscaler.MODE_FSR) return;
        String[] names = dlss ? DlssTune.sharpNames() : GameUpscaler.SHARP_NAMES;
        int max = names.length - 1, s = dlss ? GameUpscaler.dlssSharp(act, g) : GameUpscaler.sharpIndex(GameUpscaler.sharp(act, g));
        dev.peanuts.ingame.Row[] row = new dev.peanuts.ingame.Row[1];
        java.util.function.IntConsumer look = i -> row[0].hot(i == max).help(i == max ? "Every edge as crisp as it gets." : "Sharpens the picture after upscaling.");
        row[0] = k.notches(ID_SHARP, "sharpness", "Sharpness", "", names, s, i -> i == max ? "Max" : names[i], i -> {
            if (dlss) GameUpscaler.dlssSharp(act, g, i); else GameUpscaler.sharp(act, g, GameUpscaler.SHARPS[i]);
            look.accept(i);
        });
        look.accept(s);
    }

    /** Frame generation: the generator is this game's own, its options count for every game; each applied at once (Lsfg.push) */
    private void frameGen(dev.peanuts.ingame.Cards k) {
        if (!BuildConfig.NX_LSFG) return;
        String g = game();
        int cur = Lsfg.choice(act, g), at = 0;
        int[] kinds = Lsfg.offered(act, cur);
        String[] names = new String[kinds.length];
        for (int i = 0; i < kinds.length; i++) { names[i] = FrameGenChoice.name(kinds[i]); if (kinds[i] == cur) at = i; }
        k.section("Frame generation");
        fgRow = k.choice(ID_FG, "frame-gen", "Method", "Adds frames between the game's own. LSFG needs your Lossless.dll.", names, at, i -> { Lsfg.choice(act, g, kinds[i]); Lsfg.push(act, g); restyle(ID_FG); });
        if (cur == FrameGenChoice.OFF) return;
        java.util.function.Consumer<Runnable> set = r -> { r.run(); Lsfg.push(act, g); refresh(); };
        int target = Lsfg.target(act);
        k.choice(ID_FG_TARGET, "aim", "Target", "The frame rate to reach. Fixed adds the same number of frames each time.", new String[] {"Fixed", "60", "90", "120"}, index(Lsfg.TARGETS, target),
                i -> { set.accept(() -> Lsfg.target(act, Lsfg.TARGETS[i])); if ((Lsfg.TARGETS[i] == 0) != (target == 0)) restyle(ID_FG_TARGET); });
        if (target == 0) k.choice(0, "layers", "Frames shown", "For each frame the game draws.", new String[] {"2x", "3x", "4x"}, index(Lsfg.MULTS, Lsfg.multiplier(act)), i -> set.accept(() -> Lsfg.multiplier(act, Lsfg.MULTS[i])));
        if (cur == FrameGenChoice.LSFG) k.choice(0, "motion", "Motion detail", "Lower is faster.", new String[] {"25%", "50%", "75%", "100%"}, index(Lsfg.FLOWS, Lsfg.flow(act)), i -> set.accept(() -> Lsfg.flow(act, Lsfg.FLOWS[i])));
        if (cur == FrameGenChoice.LSFG4) {
            String[] flows = {"Auto", "25%", "50%", "75%", "100%"};
            k.notches(0, "motion", "Motion detail", "Lower is faster. Auto takes what your GPU has time for.", flows, index(Lsfg.FLOWS4, Lsfg.flow4(act)), i -> flows[i], i -> set.accept(() -> Lsfg.flow4(act, Lsfg.FLOWS4[i])));
        }
    }

    private static int index(int[] values, int v) { for (int i = 0; i < values.length; i++) if (values[i] == v) return i; return 0; }

    /** The game's own switches: live ones, the groups of restart options (game.tsv option_group: Default, then each member) and the restart options themselves */
    private void gameOptions(dev.peanuts.ingame.Cards k) {
        Profile p = Profile.of(game());
        if (p == null || p.options.isEmpty() || !(act instanceof GameActivity)) return;
        String next = "From the next start";
        boolean live = false, later = false;
        for (Profile.Option o : p.options) { live |= o.live; later |= !o.live; }
        if (live) {
            k.section("This game");
            for (Profile.Option o : p.options) if (o.live) k.toggle(0, "settings", o.label, "", Prefs.gameOption(act, game(), o.env), on -> Prefs.gameOption(act, game(), o.env, on));
        }
        if (!later) return;
        k.section(live ? next : "This game");
        int n = 0;
        for (Profile.OptionGroup grp : p.optionGroups) {
            java.util.List<Profile.Option> members = Profile.groupMembers(p.options, grp.name);
            if (members.isEmpty() || n == 16) continue;   // 16 groups at most: their ids stay in ID_OPT_GROUP's range
            Profile.Option cur = Profile.groupChoice(p.options, grp.name, env -> Prefs.gameOption(act, game(), env));
            int id = ID_OPT_GROUP + n++;
            String[] names = new String[members.size() + 1];
            names[0] = "Default";
            for (int i = 1; i < names.length; i++) names[i] = members.get(i - 1).label;
            int at = cur == null ? 0 : 1 + members.indexOf(cur);
            k.open(id, "layers", grp.label, "", names[at], () -> dev.peanuts.ingame.Pop.choose(act, "layers", grp.label, names, null, at, i -> {
                Prefs.gameOptionGroup(act, game(), grp.name, i == 0 ? null : members.get(i - 1).env);
                restyle(id);
            })).sub(live ? null : next);
        }
        int place = 0;
        for (Profile.Option o : p.options) {
            if (o.live || !o.group.isEmpty()) continue;
            int id = place < 100 ? ID_OPT + place : 0;
            place++;
            boolean implied = Profile.findImpliedBy(p.options, o, env -> Prefs.gameOption(act, game(), env)) != null;
            dev.peanuts.ingame.Row r = k.toggle(id, "settings", o.label, "", implied || Prefs.gameOption(act, game(), o.env), on -> {
                Prefs.gameOption(act, game(), o.env, on);
                if (o.hasImplies()) restyle(id);   // the rows again, the controller on this one
            }).sub(live ? null : next);
            if (implied) r.setEnabled(false);
        }
    }

    // ---- Display: the overlay, the picture on the screen and its filter

    private void display() {
        String g = game();
        dev.peanuts.ingame.Cards k = cards();
        k.section("Overlay");
        String[] help = {"No numbers over the game.", "The frame rate and its graph.", "Adds heat, power and battery.", "Everything, with GPU, CPU and memory.", "Pick each line yourself."};
        int level = dev.peanuts.overlay.HudSettings.level(act);
        dev.peanuts.ingame.Row[] row = new dev.peanuts.ingame.Row[3];
        java.util.function.IntConsumer under = i -> {   // the rows under the slider come and go in place: it may still be under a finger
            row[1].setVisibility(i == dev.peanuts.overlay.HudSettings.CUSTOM ? VISIBLE : GONE);
            row[2].setVisibility(i > 0 ? VISIBLE : GONE);
        };
        row[0] = k.notches(ID_OVERLAY, "overlay", "Performance overlay", help[level], dev.peanuts.overlay.HudSettings.LEVELS, level, i -> dev.peanuts.overlay.HudSettings.LEVELS[i], i -> {
            dev.peanuts.overlay.HudSettings.level(act, i);
            row[0].help(help[i]);
            row[1].value(overlayLines());
            under.accept(i);
        });
        row[1] = k.open(ID_LINES, "list", "Lines", "Choose what the overlay shows.", overlayLines(), () -> dev.peanuts.ingame.OverlayLook.lines(act, () -> row[1].value(overlayLines())));
        row[2] = k.open(ID_LOOK, "corner", "Style and position", "How the overlay looks and where it sits.", overlayStyle(), () -> dev.peanuts.ingame.OverlayLook.open(act, () -> { row[2].value(overlayStyle()); row[1].value(overlayLines()); }));
        under.accept(level);

        picture(k);

        k.section("Filter");
        int crt = CrtFilter.mode(act, g);
        k.open(ID_CRT, "crt", "Screen filter", "Makes the picture look like an old screen.", CrtFilter.label(crt), () -> {
            String[] names = new String[CrtFilter.MODES.length];
            for (int i = 0; i < names.length; i++) names[i] = CrtFilter.label(i);
            dev.peanuts.ingame.FilterPick.open(act, names, CrtFilter.mode(act, g), i -> CrtFilter.mode(act, g, i), () -> restyle(ID_CRT));
        });
        if (crt != CrtFilter.OFF && dev.peanuts.companion.CompanionCrt.supported())   // the bottom screen's companion page, live (dev.peanuts.companion.CompanionPage follows it)
            k.toggle(0, "companion", "Also on the bottom screen", "The companion gets the same filter.", CrtFilter.bottom(act), on -> CrtFilter.bottom(act, on));
    }

    private String overlayStyle() { return dev.peanuts.overlay.HudSettings.STYLE_NAMES[dev.peanuts.overlay.HudSettings.style(act)]; }
    private String overlayLines() { return dev.peanuts.overlay.HudSettings.count(act); }

    /** Picture: Fit / Stretch / Fill and the size (GameActivity.picture: live through DM_CTL, kept for this game), then the position on this screen (TouchControls) */
    private void picture(dev.peanuts.ingame.Cards k) {
        GameActivity ga = act instanceof GameActivity ? (GameActivity) act : null;
        String g = game();
        boolean live = ga != null && ga.live();
        boolean st = live ? ga.runStretch() : Prefs.stretch(act, g);   // what the game shows now (an env.txt line may have set it), else what the next start uses
        int sz = live ? ga.runPictureSize() : Prefs.pictureSize(act, g);
        String noFill = GameSettings.noFill(act, g);   // null for a game that can fill, else the line that says why Fill is not offered
        boolean canFill = noFill == null, fillRun = ga != null && ga.runFill();   // whether this run started with Fill
        k.section("Picture");
        dev.peanuts.ingame.Row[] shape = new dev.peanuts.ingame.Row[1], size = new dev.peanuts.ingame.Row[1];
        Runnable send = () -> { if (ga != null) ga.picture(shape[0].at() == 1, PictureFit.sizeOfStep(size[0].at())); };
        // Fill is kept at once and applies at the next start (the game's own shape number is set before its code is sealed: rt-memory aspect_plan.rs);
        // Fit and Stretch after Fill clear it. One line says when this run and the stored choice differ
        Runnable say = () -> {
            boolean want = canFill && GameSettings.filling(act, g);
            shape[0].sub(want != fillRun && canFill ? want ? "Restart the game to apply Fill." : "Restart the game to leave Fill." : live ? null : "From the next start");
        };
        String line = "Fit keeps the game's shape, Stretch fills the screen" + (canFill ? ", Fill draws the game for this screen." + (Profile.of(g).aspectUntested ? " Untested on this game." : "") : ". " + noFill);
        shape[0] = k.choice(ID_FIT, "aspect", "Shape", line, canFill ? new String[] {"Fit", "Stretch", "Fill"} : new String[] {"Fit", "Stretch"}, canFill && GameSettings.filling(act, g) ? 2 : st ? 1 : 0, i -> {
            if (canFill) {
                if (i == 2) Prefs.aspect(act, g, ScreenShape.CHOICE);
                else if (GameSettings.filling(act, g)) Prefs.aspect(act, g, null);
                say.run();
            }
            send.run();
        });
        say.run();
        size[0] = k.slider(ID_PICTURE, "resize", "Size", "Smaller leaves room for the on-screen controls.", PictureFit.steps(), PictureFit.stepOfSize(sz), i -> PictureFit.sizeOfStep(i) + "%", i -> send.run());
        TouchControls t = rows.touch();
        float y = t.picturePosition();
        k.choice(ID_PLACE, "place", "Position", "Where the picture sits in the free space of this screen.", new String[] {"Top", "Centre", "Bottom"}, Math.abs(y * 2 - Math.round(y * 2)) < 0.02f ? Math.round(y * 2) : -1, i -> t.setPicturePosition(i / 2f));   // -1: moved somewhere else (Arrange screens)
        k.open(0, "picture", "Arrange screens", "Move the picture and the companion where you want them.", "", () -> {
            if (t.onEditStart != null) t.onEditStart.run();   // closes the panel
            dev.peanuts.companion.ArrangeScreens.open(act);
        }).setEnabled(dev.peanuts.companion.CompanionBeside.notArrangeable(act) == null);
    }

    // ---- Controls: who plays, the buttons, and the controls on the screen

    private void controls() {
        String g = game();
        GameActivity ga = act instanceof GameActivity ? (GameActivity) act : null;
        dev.peanuts.ingame.Cards k = cards();
        k.section("Controllers");
        if (ga != null) {
            playerOne(k, ga);
            if (ga.joyCons.any()) k.choice(ID_JOYCONS, "controller", "Joy-Cons", "A left and a right one as one player's pair, or each for its own player, held sideways.",
                    new String[] {"Together", "One each"}, Prefs.joyConsTogether(act) ? 0 : 1, i -> { ga.joyCons.together(i == 0); restyle(ID_JOYCONS); });
            k.open(ID_DEAD_ZONES, "controller", "Stick dead zones", "Ignore small stick movements in this game.", StickDeadZones.label(act, g),
                    () -> StickDeadZones.edit(act, g, () -> { ga.refreshPadSetups(); restyle(ID_DEAD_ZONES); }));
            int moved = Prefs.ownPadMap(act, g) ? PadMap.parse(Prefs.padMap(act, g), 0).moved(PadMap.parse(Prefs.padMap(act), 0)) : 0;   // against Settings' mapping, which a game without its own has
            k.open(ID_MAP, "buttons", "Button mapping", "Which button does what in this game.", moved == 0 ? "Default" : moved + " changed", () -> PadMapUi.forGame(act, ga.game(), () -> restyle(ID_MAP))).sub("From the next start");
        }
        // Rumble: the game's vibration on the controller or the phone, this game's setting (Game settings › Rumble), applied at once (GameActivity.rumble)
        k.toggle(0, "rumble", "Rumble", "The game's vibration on the controller or the phone.", Prefs.rumble(act, g), on -> { if (ga != null) ga.rumble(on); else Prefs.rumble(act, g, on); });
        String[] ends = new String[Prefs.MOTION_NAMES.length];   // the phone's gyro scale (Prefs.MOTION_PCT), applied at each step and kept for the game (the same setting as Game settings › Controls)
        java.util.Arrays.fill(ends, "");
        ends[0] = "Slow";
        ends[ends.length - 1] = "Fast";
        k.notches(0, "tilt", "Motion sensitivity", "How strongly the game answers when you tilt.", ends, Prefs.motionSens(act, g), i -> Prefs.MOTION_NAMES[i], i -> { Prefs.motionSens(act, g, i); Native.motionSens(Prefs.MOTION_PCT[i] / 100f); });

        TouchControls t = rows.touch();
        t.refreshPrefs();   // the rows show what the page may have changed since the game started
        k.section("On-screen controls");
        k.choice(ID_TOUCH, "touch-controls", "Show", "Auto hides them while a controller is in use.", TouchControls.MODE_NAMES, t.mode(), i -> { boolean off = t.mode() == TouchControls.MODE_OFF; t.pickMode(i); if (off != (i == TouchControls.MODE_OFF)) restyle(ID_TOUCH); });
        if (t.mode() != TouchControls.MODE_OFF) {
            k.slider(0, "contrast", "Opacity", "How strongly the buttons cover the game.", 90, t.opacityPct() - 10, i -> i + 10 + "%", i -> t.opacityPct(i + 10));
            int lo = dev.peanuts.touch.ControllerSettings.SIZE_LO;
            k.slider(0, "resize", "Size", "All buttons at once.", dev.peanuts.touch.ControllerSettings.SIZE_HI - lo, t.sizePct() - lo, i -> i + lo + "%", i -> t.sizePct(i + lo));
            k.open(0, "edit", "Edit layout", "Move, resize and hide each button over the game.", "", t::startEditLayout);
        }
        k.toggle(0, "log", "Log over the game", "The newest lines of the game's log, for a bug report.", TouchControls.showLog(act), on -> TouchControls.showLog(act, on));
    }

    /**
     * Player 1 (PadOrder): the gamepad on player 1, and a choice of the gamepads connected or Automatic (an external controller before a phone's own gamepad-like
     * device). Applies at once and is kept for every game, by the device's descriptor.
     */
    private void playerOne(dev.peanuts.ingame.Cards k, GameActivity ga) {
        java.util.List<PadOrder.Pad> pads = ga.gamepads();
        if (pads.isEmpty()) return;
        PadOrder.Pad one = ga.playerOne();
        String chosen = Prefs.padFirst(act);
        k.open(ID_ONE, "controller", "Player 1", "The controller that plays as player 1.", one != null ? one.name : "None", () -> {
            String[] names = new String[pads.size() + 1], notes = new String[names.length];
            names[0] = "Automatic";
            notes[0] = "A connected controller before the device's own";
            int at = 0;
            for (int i = 0; i < pads.size(); i++) { names[i + 1] = pads.get(i).name; notes[i + 1] = ""; if (!chosen.isEmpty() && chosen.equals(pads.get(i).key)) at = i + 1; }
            dev.peanuts.ingame.Pop.choose(act, "controller", "Player 1", names, notes, at, w -> { ga.choosePlayerOne(w == 0 ? "" : pads.get(w - 1).key); restyle(ID_ONE); });
        }).sub(chosen.isEmpty() ? "Automatic" : null);
    }

    /**
     * Cheats: the cheats this run started with (GameActivity.cheats: the profile's file and the player's imported ones, merged), one switch each, live in the host
     * (Native.cheatSet, host_os/cheats.rs nxhost_cheat_set) and kept per game (Prefs.cheatOn). Only when the game started with Game settings › Cheats on: otherwise the
     * list is empty and the section is not shown (Cheats.panel). Grouped by the file's sections
     */
    private void cheatRows(dev.peanuts.ingame.Cards k) {
        if (!(act instanceof GameActivity)) return;
        java.util.List<Cheats.Entry> list = ((GameActivity) act).cheats();
        if (list.isEmpty()) return;
        java.util.Set<String> on = Prefs.cheatsOn(act, game());
        String sec = null;
        for (Cheats.Entry e : list) {
            if (!e.section.equals(sec)) { boolean first = sec == null; sec = e.section; k.section(sec.isEmpty() ? act.getString(R.string.cheats_title) : sec); if (first) k.note(act.getString(R.string.cheats_caution)); }
            k.toggle(0, "flask", e.name, "", on.contains(e.key), x -> {
                Prefs.cheatOn(act, game(), e.key, x);
                int r = Native.cheatSet(e.key, x);
                if (r != 1) Native.note("[RED] [nxlaunch] cheat \"" + e.key + "\" " + (x ? "on" : "off") + ": the host did not take it (" + r + (r == 0 ? ": no plain cheat, see the cheats lines above" : r == -1 ? ": no such cheat" : ": not in this host") + ")");
            });
        }
    }

    // ---- General: the menu itself, for every game. Pause, Stop and Back to the game are the game menu's (InGamePanel)

    private void general() {
        dev.peanuts.ingame.Cards k = cards();
        k.section("This menu");
        k.choice(ID_SIZE, "resize", "Size", "How wide the menu is and how high its rows are.", PanelLook.NAMES, Prefs.panelSize(act), i -> { Prefs.panelSize(act, i); restyle(ID_SIZE); });
        k.choice(ID_TEXT, "text", "Text", "The size of the text in the menu.", PanelLook.NAMES, Prefs.panelText(act), i -> { Prefs.panelText(act, i); restyle(ID_TEXT); });
        InGamePanel.layoutRow(this, k, ID_LAYOUT, () -> restyle(ID_LAYOUT));
        k.section("Feel");
        k.toggle(0, "haptics", "Vibrate on each step", "A short tick as you move through the menu.", dev.peanuts.ui.MenuFeel.haptics(act), on -> { dev.peanuts.ui.MenuFeel.haptics(act, on); if (on) dev.peanuts.ui.MenuFeel.select(box); });
        k.toggle(0, "sound", "Menu sounds", "Soft sounds on each step and choice.", dev.peanuts.ui.MenuFeel.sounds(act), on -> { dev.peanuts.ui.MenuFeel.sounds(act, on); if (on) dev.peanuts.ui.MenuFeel.select(box); });
        k.toggle(0, "motion", "Reduced motion", "Only gentle fades. The same setting as in the app.", dev.peanuts.PeanutsPrefs.motionReduced(act), on -> dev.peanuts.PeanutsPrefs.motionReducedInGame(act, on));
        k.section("This game");
        k.toggle(0, "pause", "Start paused", "The game waits when you come back from another app.", Prefs.pauseOnReturn(act, game()), on -> Prefs.pauseOnReturn(act, game(), on));
        if (!ModsPanel.shows()) cheatRows(k);   // the cheat switches are in the Cheats tab when it shows
        k.credit("Menu by davdxpx");
    }

    /** Twice a second while open: what the frame rate's rows and frame generation say */
    private void refresh() {
        if (!open || tab != TAB_PERF) return;   // only Performance has live lines (showTab calls it again)
        if (rateRow != null) showRate();
        if (fgRow != null) {
            String st = Native.frameGenStatus();
            int sp = st.indexOf(' ');
            fgRow.sub(Lsfg.on(act, game()) ? dev.peanuts.smooth.DevView.frameGen(act, st, "Now: " + (sp > 0 ? st.substring(sp + 1) : st)) : null);   // Developer view off: the state in player words
        }
        removeCallbacks(tick);   // a change calls refresh too: one loop, not one more per change
        postDelayed(tick, 500);
    }
}
