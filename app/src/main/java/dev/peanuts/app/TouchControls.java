package dev.peanuts.app;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.DashPathEffect;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Shader;
import android.util.TypedValue;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.inputmethod.EditorInfo;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.SeekBar;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

import dev.peanuts.touch.AutoHide;
import dev.peanuts.touch.Colors;
import dev.peanuts.touch.ControllerSettings;
import dev.peanuts.touch.ControlsDoc;
import dev.peanuts.touch.Defaults;
import dev.peanuts.touch.EditorModel;
import dev.peanuts.touch.GameLayouts;
import dev.peanuts.touch.KitLayouts;
import dev.peanuts.touch.LegacyLayout;
import dev.peanuts.touch.Presets;
import dev.peanuts.touch.PressFeel;
import dev.peanuts.touch.TimedButtons;

/**
 * The on-screen controls over the game's SurfaceView: a virtual Pro Controller drawn by the launcher and driven by the host. The view places each control from the
 * player's layout (ControlsDoc, pref "layout": one list of controls per screen shape, each with its centre, size and whether it is shown; a shape without one takes the
 * default, Defaults; in a game, the game's own for a shape it has one for, pref "layout@<title ID>", GameLayouts), hands the layout to the host (nxhost_touch_controls_set) and passes every touch on (nxhost_input_touch); the host decides what each touch
 * drives, a control (its buttons and sticks go to the game as the handheld controller, dm_input_set) or the game's touchscreen, so a touch on a control never reaches the
 * touchscreen. The view reads back what each control holds to draw it and to give a haptic tick on each press.
 * The small button at the top centre (faint, its touch area larger than its drawing) shows or hides the controls; holding it opens the in-game panel. Settings ›
 * On-screen controller › Show / hide button turns it off: the controls then always show (in Auto, until a controller is used).
 * Show (Settings › On-screen controller, the in-game panel; for every game): Auto (the default) draws nothing from the first input of a real controller (AutoHide),
 * not even the show / hide button or the panel's handle (Back or the gamepad's Home button opens the panel), and everything comes back when the last controller
 * disconnects; On keeps them with a controller too; Off never draws them, and every touch is the game's touchscreen. Hide after no touch (Settings) hides them in
 * Auto and On after its seconds without a touch; the next touch only brings them back. Touch beside the buttons off drops a touch on no control instead of
 * giving it to the game's touchscreen.
 * Without a game (withoutHost: Settings' preview, TouchPage, and its editor, TouchEditor) nothing reaches a game: the controls are drawn over a dark sample
 * picture, and a touch on the preview, or with the editor's Try on, goes the way it goes in a game, to the host's touch code in a library of its own (TouchTry).
 * Sticks (Settings › On-screen controller; for every game): Fixed (the default) tilts a stick from its drawn centre; Floating takes a touch near a stick
 * (StickFloat.ZONE) as the stick's centre, draws the stick there while it is held and back home after; Hidden draws no sticks, and a touch anywhere on a stick's half
 * of the view that is on no other control becomes that stick's centre (L3 / R3 stay drawn). In both, the stick is drawn under the thumb from the touch-down on (its
 * knob in the middle until it moves), and goes back home if the touch turns out a tap. The input of a floated touch waits for its first move
 * (StickFloat.settle): moved, it is the stick; lifted first, it is a tap on the game's touchscreen where it came down (the host has the sticks parked off the view, PARK,
 * so that holds on a stick's own spot too), and a game's taps still land. A drag or a hold that starts in a zone is the stick's, not the game's (Hidden: anywhere off the
 * buttons and the D-pad while the controls show). In a portrait window (the controls in a band under the picture) a touch on the picture is floated only inside the grab of a stick moved onto it in the layout editor, in either mode, so the picture stays the game's touchscreen.
 * Turbo and macro buttons (a button's Mode in the editor) are the launcher's own, as Home and Capture: TimedButtons says what they hold when, and each Switch button
 * one of them presses is a control of the host's parked off the view (TIMED_X), pressed and let go with a pointer of its own (sendTimed). A toggle runs from one tap to
 * the next; it stops with a new layout, the controls hidden, the game menu, a dialog and the game leaving the screen (releaseTimed).
 */
final class TouchControls extends View implements dev.peanuts.companion.ArrangeScreens.Picture {
    // DM_BTN_* of the D-pad (engine/host/dm_input.h, nn::hid::NpadButton order; ControlsDoc.PRESS has them all)
    private static final long LEFT = 1 << 12, UP = 1 << 13, RIGHT = 1 << 14, DOWN = 1 << 15;
    private static final int BUTTON = 0, STICK = 1, DPAD = 2, MAX = 24;   // input_map.h NXT_*, NXT_MAX
    private static final int HOME = 3, CAPTURE = 4, ALL = MAX + 2;   // Home and Capture (and the timed buttons): the launcher's own, after the host's controls, never sent to it
    private static final int SHAPE_ROUND = 0, SHAPE_SHOULDER = 1;

    private final boolean input;   // the host takes touches (nxhost_input_touch)
    private final boolean host;    // a host is loaded in this process; without one (Settings' preview and editor, withoutHost) touches go to tried
    private final TouchTry tried;   // the host's touch code without a host, null with one
    private SharedPreferences prefs() { return Prefs.open(getContext(), "touch_controls"); }   // read again when the other process wrote it (Prefs.open)
    private boolean available;     // the host takes a layout (nxhost_touch_controls_set): the controls can be drawn
    private boolean shown = true;
    // Auto (a real controller used hides them until the last one disconnects) and Hide after no touch (hideAfter s; the touch that brings them back goes nowhere)
    private final AutoHide rule = new AutoHide();
    private int hideAfter;
    private boolean beside = ControllerSettings.BESIDE;   // Touch beside the buttons: off drops a touch on no control instead of giving it to the game's touchscreen
    private final java.util.HashSet<Integer> dropped = new java.util.HashSet<>();   // pointers that go nowhere (the waking touch, a touch beside the buttons)
    private boolean button = true;   // the show / hide button is there (toggleButton): without it the controls are never hidden by it
    private int mode = MODE_AUTO;   // the "On-screen controls" setting (setMode)
    private float opacity, scale;
    private boolean roomy;   // the default grows on a large screen (keepOldSize)
    private boolean haptics, fit;   // fit: Fit to screen, everything shrinks on a short screen
    private final PressHaptics pressFeel = new PressHaptics(this);   // what a press of a control plays (Settings › On-screen controller › Vibration)
    private float gridDp = ControllerSettings.GRID_DP;   // Grid size: a centre dragged with Grid on lands on a multiple of it

    // The layout in pixels, as the host has it (src: each one's index in the screen's list of controls)
    private int n, nHost;   // drawn; the first nHost go to the host
    private final int[] kind = new int[ALL], stick = new int[ALL], shape = new int[ALL], src = new int[ALL];
    private final long[] buttons = new long[ALL];
    private final float[] cx = new float[ALL], cy = new float[ALL], r = new float[ALL];
    private final float[] padArm = new float[ALL], padWide = new float[ALL], padTall = new float[ALL];   // a cross D-pad's shape (1: as round, and every other control)
    private final boolean[] padCentre = new boolean[ALL];   // a cross D-pad's centre presses too
    private final String[] label = new String[ALL];
    private final boolean[] held = new boolean[ALL];   // Home, Capture and the timed buttons pressed now (the host knows nothing of them)
    private final java.util.HashMap<Integer, Integer> ownPtr = new java.util.HashMap<>();   // a finger on Home, Capture or a timed button: the control
    // Turbo and macro buttons: what they hold, the Switch buttons parked for them (timedBits) and those pressed there now (timedDown)
    private final TimedButtons timed = new TimedButtons();
    private long timedBits, timedDown;
    private static final float TIMED_X = -8;   // view widths, further off than the parked sticks (PARK); one every 2 widths, each Switch button at its bit
    private static final int TIMED_ID = 40;    // their pointer ids, after Android's (to 31) and the stick taps' (tap)
    private final Runnable timedTick = this::runTimed;
    /** What Home and Capture do (GameActivity: the game menu, a picture of the game) */
    Runnable onHome, onCapture;
    private float tx, ty, tr;      // the show / hide button
    private float picX, picY, picW = 1, picH = 1;   // the game's picture in the view, normalized

    // The player's layout, one per screen shape (prof: the view's size in steps of 40 units, so a foldable's two screens keep one each), and where the picture sits
    // in the free space (placeX, placeY: 0 left / top, 0.5 centred, 1 right / bottom; nxhost_picture_place, pref picture@<shape>)
    private String prof;
    private String layoutRead;   // the "layout" pref as last read or written (refreshPrefs: another process changed it)
    private ControlsDoc doc = new ControlsDoc();
    // In a game (setGame): its own layout (null while it has none) in its pref; forGame: the editor edits it (This game) rather than all games' (All games)
    private String gameKey;
    private ControlsDoc game;
    // The kit layout the game draws as game (KitLayouts: the player's layout_choice@), null when it draws its own or all games'; choiceRead: that choice and the kit's
    // layouts as read (refreshPrefs: the game's page may have switched)
    private String kitChoice, choiceRead;
    private boolean forGame;
    private List<ControlsDoc.Control> list = new ArrayList<>();   // this screen's controls as drawn now
    private boolean placed;   // placed by the player (or moved over from the groups): kept where they are; the default is pushed apart where it overlaps
    private String source = "";   // for the log
    // A screen whose controls were moved in groups before each one was placed on its own (pref group<g>@<shape>, never deleted): drawn as it was, and written into
    // the layout as placed controls once the picture's place is known (pictureKnown: the game's picture settings came, so the side bars are what the player saw)
    private float[][] legacy;
    private boolean detach, pictureKnown;
    private float placeX = 0.5f, placeY = 0.5f;
    private boolean stretch;   // the replay stretches the picture over the whole view (DM_VK_STRETCH)
    private int pictureSize = PictureFit.SIZE_MAX;   // the picture's share of its fitted or stretched size (DM_VK_PICTURE_SIZE), %
    /** Stretch to screen and the picture size (GameActivity: from the game's environment at start, and the in-game panel's Picture rows while it runs, which send the
     *  host the same values): touches map to the rectangle the present draws (PictureFit.rect) */
    private float aspect = 16f / 9f;   // the picture's shape when fitted (DM_VK_PICTURE_ASPECT: 4:3 with Game settings › Aspect ratio 4:3)
    void setAspect(float a) { if (a > 0 && a != aspect) { aspect = a; layout(getWidth(), getHeight()); invalidate(); } }
    void setPicture(boolean on, int sizePct) {
        int sz = PictureFit.size(sizePct);
        boolean known = pictureKnown;
        pictureKnown = true;
        if (stretch == on && pictureSize == sz && (known || legacy == null)) return;
        stretch = on; pictureSize = sz;
        layout(getWidth(), getHeight()); invalidate();
    }
    // The layout editor (startEditLayout): touches move, size and hide the controls instead of going to the host
    private boolean editing;
    private EditorModel editor;

    private int dragI = -1, dragId = -1, pinchId = -1;   // dragI: a control (its index in the editor's list)
    private boolean moved, sliding;
    private int toolHeld = -1;   // the finger came down on this button of the top bar with a control under it: a tap is the button's, a drag the control's
    private float downX, downY, startX, startY, lastX, lastY, pinchD0, pinchS0;
    private final RectF[] tool = new RectF[7];   // the editor's buttons along the top (This game / All games only in a game)
    private static final String[] TOOL = {"This game", "Undo", "Grid", "Buttons", "Colors", "Reset", "Done"};
    private static final int T_SCOPE = 0, T_UNDO = 1, T_GRID = 2, T_BUTTONS = 3, T_COLORS = 4, T_RESET = 5;
    // Settings' full-screen editor (no game): Try, the top bar's first button there, lets the controls be pressed as in a game instead of moved
    private boolean trying;
    /** Run when the preview (no game, no editor) is tapped: Settings' page opens the full-screen editor */
    Runnable onTap;
    private final RectF bar = new RectF(), slider = new RectF();   // the control bar of the control tapped (editor.selected)
    private final RectF[] barBtn = new RectF[10];
    private static final String[] BAR = {"−", "+", "Hide", "Reset", "Cancel", "OK", "Mode", "Look", "Shape", "Mode"};   // the first Mode: a stick's, named by the mode it has; the D-pad's style. Shape: a cross's. The last: a button's
    private final DashPathEffect dash = new DashPathEffect(new float[] {6 * getResources().getDisplayMetrics().density, 4 * getResources().getDisplayMetrics().density}, 0);

    private final long[] pressed = new long[ALL], prev = new long[ALL];
    private final float[] sticks = new float[4];
    private int toggleId = -1;
    private boolean toggleLong;
    private final Runnable longPress = () -> { toggleLong = true; performHapticFeedback(HapticFeedbackConstants.LONG_PRESS); settings(); };

    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), line = new Paint(Paint.ANTI_ALIAS_FLAG), text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF rect = new RectF();
    private final ControlsPainter painter = new ControlsPainter(getResources().getDisplayMetrics().density);   // the controls' look and colours

    TouchControls(Context c, boolean input) { this(c, input, true); }

    /** The controls without a game or host (Settings' preview and its editor): always drawn, over a dark sample picture; a touch presses the control */
    static TouchControls withoutHost(Context c) { return new TouchControls(c, false, false); }

    private TouchControls(Context c, boolean input, boolean host) {
        super(c);
        this.input = input;
        this.host = host;
        tried = host ? null : new TouchTry();
        keepOldSize();
        readPrefs();
        rule.wake(android.os.SystemClock.uptimeMillis());
        shown = !host || prefs().getBoolean("shown", true);   // the preview shows the controls even when they were hidden in a game
        line.setStyle(Paint.Style.STROKE);
        text.setTextAlign(Paint.Align.CENTER);
        text.setFakeBoldText(true);
        setHapticFeedbackEnabled(true);
    }

    /** Once: a player who had set Size or Spacing and offset before the default grew on a large screen fitted them to the small one, and keeps it (Reset the controls gives the new) */
    private void keepOldSize() {
        SharedPreferences p = prefs();
        if (!p.contains("large_size")) p.edit().putBoolean("large_size", !ControllerSettings.sized(p.getAll().keySet())).commit();
    }

    private void readPrefs() {
        SharedPreferences p = prefs();
        opacity = p.getFloat(own(p, "opacity"), ControllerSettings.OPACITY);
        scale = p.getFloat(own(p, "scale"), ControllerSettings.SIZE);
        haptics = p.getBoolean(own(p, "haptics"), ControllerSettings.HAPTICS);
        pressFeel.set(PressFeel.steps(p.getString(own(p, PressFeel.FEEL), PressFeel.SYSTEM), p.getString(own(p, PressFeel.OWN), null)),
                p.getFloat(own(p, PressFeel.STRENGTH), PressFeel.STRENGTH_DEFAULT));
        fit = p.getBoolean(own(p, "fit"), ControllerSettings.FIT);
        hideAfter = p.getInt(own(p, "hide_after"), ControllerSettings.HIDE_AFTER);
        beside = p.getBoolean(own(p, "beside"), ControllerSettings.BESIDE);
        swipeSens = p.getFloat(own(p, "swipe"), ControllerSettings.SWIPE);
        roomy = p.getBoolean("large_size", true);
        invert = ControllerSettings.invert(p.getBoolean(own(p, "invert_x"), ControllerSettings.INVERT), p.getBoolean(own(p, "invert_y"), ControllerSettings.INVERT));
        painter.skin = Skins.load(getContext(), p.getString(own(p, "skin"), ""));   // "": the default look; a skin that cannot be read draws as none
    }

    /** The pref this view reads a setting from: in a game its own (the game page's On-screen controller, the quick menu) when it has one, else every game's */
    private String own(SharedPreferences p, String key) { return ControllerSettings.own(p.getAll().keySet(), key, titleId); }

    /** The old group layout of this screen is still waiting for a game to move it over (the picture's place is known only there): without a game the editor would save
     *  it for an assumed 16:9 picture, so Settings' page leaves it to the first game */
    boolean legacyPending() { return !host && legacy != null && !pictureKnown; }

    /** Settings' page, after a row changed or the editor closed: every setting and the layout read again, laid out anew */
    void reload() { readPrefs(); prof = null; relayout(); }

    /** A running game: the page (another process, or the other screen) may have changed the prefs since the last read. Opacity and the tick only redraw; Size, Fit,
     *  Spacing and offset or the layout lay the controls out anew, which the host answers by letting go of every held finger, so that happens only when one changed */
    /** Left / Right stick as the page has them now: every game's and this game's own */
    private String sticksNow() {
        SharedPreferences p = prefs();
        String g = titleId == null ? "" : p.getString(ControllerSettings.gameKey("stick_l", titleId), "") + "," + p.getString(ControllerSettings.gameKey("stick_r", titleId), "");
        return stickMode(getContext(), false) + " " + stickMode(getContext(), true) + " " + g;
    }

    void refreshPrefs() {
        if (editing) return;
        if (host) { int m = mode(getContext(), titleId); if (m != mode) setMode(m); }   // Show changed on a page
        float[] before = shiftValues(w2l());
        float scaleBefore = scale;
        boolean fitBefore = fit;
        readPrefs();
        boolean layoutChanged = prof != null && (!java.util.Objects.equals(prefs().getString("layout", null), layoutRead)
                || gameKey != null && !java.util.Objects.equals(prefs().getString(gameKey, null), gameRead)   // the page may have reset this game's own
                || gameKey != null && !choiceNow().equals(choiceRead));   // or switched the layout it draws
        if (layoutChanged) prof = null;   // as reload(): the layout read again
        boolean sticksChanged = !sticksNow().equals(sticksRead);   // Left / Right stick on the page (every game's on a default screen, or the game's own)
        if (layoutChanged || sticksChanged || scale != scaleBefore || fit != fitBefore || !java.util.Arrays.equals(before, shiftValues(w2l()))) layout(getWidth(), getHeight());
        if (input) Native.touchInvert(invert);
        scheduleHide();   // Hide after no touch may have changed on the page
        invalidate();
    }

    private boolean w2l() { return getWidth() >= getHeight(); }

    private float[] shiftValues(boolean landscape) {
        float[] v = new float[4];
        for (int k = 0; k < 4; k++) v[k] = prefs().getFloat(ControllerSettings.shiftKey(ControllerSettings.SHIFTS[k], landscape), 0);
        return v;
    }

    /** The game this view runs over (GameActivity, before its first layout): a screen it has its own layout for draws that one, and the editor edits it */
    void setGame(String titleId) { gameKey = GameLayouts.key(titleId); this.titleId = gameKey == null ? null : titleId; prof = null; readPrefs(); }
    private String titleId;   // in a game (setGame): its settings of its own override every game's

    private void note(String line) { if (host) Native.note(line); }

    private boolean touchPlays;
    /** The controls can be drawn in this game (the host took their layout) */
    boolean available() { return available; }
    /** The Players window gave the controls player 1 beside controllers (CtrlScreen): while it holds they stay shown in Auto, a controller's input does not hide them */
    void setTouchPlays(boolean on) {
        if (touchPlays == on) return;
        touchPlays = on;
        if (on && rule.padUsed()) rule.padsGone();
        note("on-screen controls " + (on ? "player 1 beside the controllers" : "no longer player 1 beside the controllers"));
        tell();
        apply();
    }

    /** A real controller used, its first button or a stick pushed past half (Auto hides the controls), or the last one gone (they come back, unless the user hid them) */
    void setGamepad(boolean used) {
        if (used && touchPlays) return;   // player 1 beside the controllers: Auto keeps them
        if (rule.padUsed() == used) return;
        if (used) rule.padInput(); else rule.padsGone();
        rule.wake(android.os.SystemClock.uptimeMillis());   // a hide after no touch does not outlive the change
        note("on-screen controls " + (active() ? "shown" : "hidden") + (used ? ": a controller was used" : ": no controller"));
        tell();
        apply();
    }

    private boolean active() { return visible() && (shown || !button); }
    /** Whether the controls would show now but for Hide after no touch: only then does it hide them, and only then is the touch that wakes them dropped */
    private boolean wouldShow() { return available && (mode == MODE_ON || mode == MODE_AUTO && !rule.padUsed()) && (shown || !button); }

    static final int MODE_AUTO = 0, MODE_ON = 1, MODE_OFF = 2;
    static final String[] MODE_NAMES = {"Auto", "On", "Off"};
    /** Show: Auto (hidden once a controller is used, until it disconnects), On or Off; a game's own when it has one (titleId null: every game's) */
    static int mode(Context c, String titleId) {
        SharedPreferences p = Prefs.open(c, "touch_controls");
        int m = p.getInt(ControllerSettings.own(p.getAll().keySet(), "mode", titleId), MODE_AUTO);
        return m >= 0 && m < MODE_NAMES.length ? m : MODE_AUTO;
    }
    /** Each stick's mode as the player reads it, at StickFloat's index (Swipe: the right stick only) */
    static final String[] STICK_NAMES = {"Fixed", "Floating", "Hidden", "Swipe"};
    /** Settings' Left stick / Right stick: a stick's mode on a screen without a layout (pref stick_l / stick_r, the layout's names; fixed by default) */
    static String stickMode(Context c, boolean right) {
        String m = StickFloat.MODES[StickFloat.mode(Prefs.open(c, "touch_controls").getString(right ? "stick_r" : "stick_l", "fixed"))];
        return !right && m.equals("swipe") ? "fixed" : m;
    }
    /**
     * Settings' Left stick / Right stick: kept as the default for a screen without a layout, and put on that stick on every screen of the layout for all games
     * (read again first); games with their own layout keep theirs, changed in their editor
     */
    static void stickMode(Context c, boolean right, String mode) {
        SharedPreferences p = Prefs.open(c, "touch_controls");
        SharedPreferences.Editor e = p.edit().putString(right ? "stick_r" : "stick_l", mode);
        String id = right ? "stick_r" : "stick_l", kept = p.getString(GameLayouts.ALL, null);
        if (kept != null) try {
            ControlsDoc d = ControlsDoc.read(kept);
            for (List<ControlsDoc.Control> cs : d.screens.values()) for (ControlsDoc.Control k : cs) if (k.id.equals(id)) k.mode = mode;
            e.putString(GameLayouts.ALL, d.write());
        } catch (IllegalArgumentException x) { /* unreadable: left as it is (the default is used and logged where it is read) */ }
        e.commit();
    }
    private final int[] smode = new int[2];   // each stick's mode on this screen (StickFloat.FIXED ...), from its layout
    private String sticksRead = "";   // Settings' Left stick / Right stick as the last layout used them (a screen without a layout)
    private float swipeSens = ControllerSettings.SWIPE;
    private int invert;   // Invert right stick, the host's bits: it turns the stick over for the game, the drawn one follows the thumb
    // Swipe: where its finger was at its last event, the stick's radius, and what brings the stick back to its centre once the finger rests
    private final float[] swX = new float[2], swY = new float[2], floatR = new float[2];
    private final long[] swT = new long[2];   // Swipe: when the finger was last at swX, swY (event time)
    private final Runnable[] rest = {() -> restStick(0), () -> restStick(1)};
    private final boolean[] tiltSaid = new boolean[2];   // the log has a floated stick's first tilt (once per touch)
    // Floating: the pointer on each stick (0 left, 1 right; -1 none) and what its touches are shifted by for the host (the parked stick's centre − where it came down)
    private final int[] floatId = {-1, -1};
    private final float[] floatDx = new float[2], floatDy = new float[2];
    // Floating and Hidden: the host has the sticks PARK view widths to the left (layout), out of every finger's reach. Only the floated pointers, shifted onto that
    // spot, reach them, so every other touch off the buttons and the D-pad is the game's touchscreen, a tap where a stick is drawn (or hidden) too
    private static final float PARK = 4;
    // a floated pointer waits for its first move (StickFloat.settle), the host told nothing yet: when it came down (event time; -1, not waiting) and where
    private final long[] waitT = {-1, -1};
    private final float[] waitX = new float[2], waitY = new float[2];
    /** Whether anything is drawn, the show / hide button included; onSwitch gets each change (GameActivity: the panel's handle) */
    private boolean visible() { return available && rule.shown(mode); }
    java.util.function.Consumer<Boolean> onSwitch;
    private boolean told = true;
    private void tell() { boolean v = mode == MODE_ON || mode == MODE_AUTO && !rule.padUsed(); if (v != told) { told = v; if (onSwitch != null) onSwitch.accept(v); } }

    void setMode(int m) {
        mode = m;
        rule.wake(android.os.SystemClock.uptimeMillis());
        note("on-screen controls: " + MODE_NAMES[m] + " (" + (active() ? "shown" : "hidden") + ")");
        tell();
        apply();
    }

    private void apply() {
        stopTimed();
        if (input) Native.touchControlsEnable(active() && !editing);   // off: every touch in the picture is the game's touchscreen
        scheduleHide();
        Arrays.fill(pressed, 0); Arrays.fill(prev, 0); Arrays.fill(sticks, 0);
        if (!active() || editing && !trying) Arrays.fill(floatId, -1);   // disabled: the host let go of every pointer (it keeps them while it stays enabled)
        invalidate();
    }

    /** Hide after no touch: checked when the time since the last touch is up (never while a finger is down or a toggle is on: the lift, or its stop, checks again) */
    private final Runnable hideCheck = () -> {
        if (editing || !wouldShow() || timed.toggled()) return;
        if (rule.tick(android.os.SystemClock.uptimeMillis(), hideAfter * 1000L)) { note("on-screen controls hidden after " + hideAfter + " s without a touch"); apply(); }
        else if (!rule.idle() && !rule.fingers()) scheduleHide();
    };
    private void scheduleHide() {
        removeCallbacks(hideCheck);
        if (host && hideAfter > 0 && !editing && wouldShow() && !rule.idle() && !rule.fingers() && !timed.toggled())
            postDelayed(hideCheck, Math.max(0, rule.due(hideAfter * 1000L) - android.os.SystemClock.uptimeMillis()) + 20);
    }

    /** A turbo or macro button starts, stops or goes on: what they hold now to the host, and again when that changes */
    private void runTimed() {
        removeCallbacks(timedTick);
        long now = android.os.SystemClock.uptimeMillis();
        sendTimed(timed.tick(now));
        long next = timed.next();
        if (next >= 0) postDelayed(timedTick, Math.max(0, next - now));
    }

    private void stopTimed() {
        timed.clear();
        removeCallbacks(timedTick);
        sendTimed(0);
    }

    /** The game menu or a dialog opens, or the game leaves the screen: no turbo, macro or toggle goes on behind it */
    void releaseTimed() {
        if (timed.next() < 0 && !timed.toggled()) return;
        stopTimed();
        scheduleHide();
        invalidate();
    }

    /** The parked buttons of want pressed and every other let go, a pointer for each */
    private void sendTimed(long want) {
        want &= timedBits;
        for (int down = 0; input && down < 2; down++)   // let go first, so a step never shows the one before with it
            for (int k = 0; k < ControlsDoc.PRESS.length; k++)
                if (((want ^ timedDown) >> k & 1) != 0 && (want >> k & 1) == down)
                    Native.touch2(down == 1 ? MotionEvent.ACTION_POINTER_DOWN : MotionEvent.ACTION_POINTER_UP, TIMED_ID + k, TIMED_X - 2 * k, 0.5f, 0);
        timedDown = want;
    }

    @Override protected void onDetachedFromWindow() { stopTimed(); super.onDetachedFromWindow(); }

    /** Home or Capture under a touch (the nearest within 1.2 radii), or a timed button it is on and on no other control more; -1 for none */
    private int ownHit(float x, float y) {
        int on = EditorModel.hit(cx, cy, r, n, x, y, 0);
        if (on >= nHost && kind[on] == BUTTON) return on;
        int best = -1; float bd = 0;
        for (int i = nHost; i < n; i++) {
            if (kind[i] == BUTTON) continue;
            float d = (float) Math.hypot(x - cx[i], y - cy[i]) / r[i];
            if (d <= 1.2f && (best < 0 || d < bd)) { best = i; bd = d; }
        }
        return best;
    }

    /** The game's picture in the view, in pixels (Capture saves what is in it) */
    android.graphics.Rect pictureRect() {
        int w = getWidth(), h = getHeight();
        return new android.graphics.Rect(Math.round(picX * w), Math.round(picY * h), Math.round((picX + picW) * w), Math.round((picY + picH) * h));
    }

    /**
     * A touch the controls take, as the host reaches them (input_map.c): a button within its radius, the D-pad 1.3, a stick 1.4, and the middle between two
     * of A, B, X and Y within 1.5 radii of both (pressed together); Touch beside the buttons decides the rest
     */
    private boolean onControls(float x, float y) {
        int face = 0;
        for (int i = 0; i < n; i++) {
            float dx = (x - cx[i]) / padWide[i], dy = (y - cy[i]) / padTall[i], d = (float) Math.sqrt(dx * dx + dy * dy) / r[i];   // a cross D-pad by its reach
            if (d <= (kind[i] == STICK ? 1.4f : kind[i] == DPAD ? 1.3f : 1f)) return true;
            if (kind[i] == BUTTON && (buttons[i] & 0xF) != 0 && d <= 1.5f && ++face >= 2) return true;   // A B X Y: bits 0 to 3
        }
        return false;
    }

    private void toggle() {
        shown = !shown;
        rule.wake(android.os.SystemClock.uptimeMillis());
        prefs().edit().putBoolean("shown", shown).commit();
        note("on-screen controls " + (active() ? "shown" : "hidden") + " by the user");
        apply();
    }

    @Override protected void onSizeChanged(int w, int h, int ow, int oh) {
        super.onSizeChanged(w, h, ow, oh);
        layout(w, h);
    }

    // ---- Layout: each control where the player's layout (or the default) puts it, its radius in units of 1/135 inch × its size × the overall size ----
    private int add(int k, long b, int s, int sh, float x, float y, float rad, String lb) {
        if (n >= ALL) return -1;
        kind[n] = k; buttons[n] = b; stick[n] = s; shape[n] = sh; cx[n] = x; cy[n] = y; r[n] = rad; label[n] = lb;
        padArm[n] = padWide[n] = padTall[n] = 1; padCentre[n] = false;
        return n++;
    }

    /** The screen shape this view lays out (null before its first layout) and its size in units at Size 100 %: where an imported RetroArch overlay goes */
    String screen() { return prof; }
    float[] sizeInUnits() { float u = unit(); return new float[] {getWidth() / u, getHeight() / u}; }

    /** Pixels per layout unit: 1/135 inch from the screen's physical dpi, which is a dp on the phone the layout was tuned on (Honor PNM-N49's outer screen, 405 dpi at
     *  density 3), so the controls keep their physical size whatever the display size setting; the dp when the screen reports a dpi far from its density */
    private float unit() {
        android.util.DisplayMetrics dm = getResources().getDisplayMetrics();
        float ppi = (dm.xdpi + dm.ydpi) / 2, u = ppi / 135f;
        return u > dm.density * 0.6f && u < dm.density * 1.6f ? u : dm.density;
    }

    /** Where the picture sits in the free space by default: the middle; in a portrait window (Settings › Screen rotation: Automatic) the top, so the controls have the free area below it */
    private float defY() { return getHeight() > getWidth() ? 0f : 0.5f; }

    private void layout(int w, int h) {
        if (w <= 0 || h <= 0) return;
        float dp = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, 1, getResources().getDisplayMetrics()), u = unit();
        String key = Math.round(w / u / 40) + "x" + Math.round(h / u / 40);
        if (!key.equals(prof)) {   // a new screen shape (a fold, an unfold): its own layout; an open editor keeps what it has for the shape before and closes
            if (editor != null) {
                editor.okBar(); saveEdits();
                editing = false; editor = null; dragI = -1; dragId = -1; pinchId = -1; sliding = false;
                if (onEditEnd != null) onEditEnd.run();
            }
            prof = key; load();
        }
        float[] p = PictureFit.rect(w, h, placeX, placeY, stretch, pictureSize, aspect);
        picX = p[0]; picY = p[1]; picW = p[2]; picH = p[3];
        if (input) {
            Native.picturePlace(placeX, placeY); Native.touchLayout(w, h, picX, picY, picW, picH);
            SharedPreferences t = prefs();   // the feel: no rows yet, the defaults unless the store has values
            Native.touchTune(t.getInt("pair", 50), t.getInt("diagonal", 80), t.getBoolean("dpad_slide", true), t.getInt("method", 0), t.getInt("contact", 100));
            Native.touchInvert(invert);
        } else if (tried != null) {
            SharedPreferences t = prefs();
            tried.tune(t.getInt("pair", 50), t.getInt("diagonal", 80), t.getBoolean("dpad_slide", true), t.getInt("method", 0), t.getInt("contact", 100));
        }
        float d = unitSize(w, h), m = 14 * u;
        list = controls(w, h, u);
        for (ControlsDoc.Control c : list) {
            if (!ControlsDoc.STICK.equals(c.kind)) continue;
            boolean right = c.id.equals("stick_r");
            if (!placed) c.mode = stickMode(getContext(), right);   // a screen without a layout: Settings' Left stick / Right stick
            String gm = titleId == null ? null : prefs().getString(ControllerSettings.gameKey(right ? "stick_r" : "stick_l", titleId), null);   // the game's own: over any layout's
            smode[right ? 1 : 0] = StickFloat.mode(gm != null ? gm : c.mode);
        }
        sticksRead = sticksNow();
        float[][] at = ControlsDoc.place(shifted(list, w >= h), w, h, d, !placed);
        stopTimed();
        n = 0; timedBits = 0;
        for (int pass = 0; pass < 2; pass++) {   // the host's controls first, then Home, Capture and the timed buttons
            for (int i = 0; i < list.size(); i++) {
                ControlsDoc.Control c = list.get(i);
                if (at[2][i] <= 0 || (c.host() && !c.timed()) == (pass == 1)) continue;   // hidden
                int k = ControlsDoc.STICK.equals(c.kind) ? STICK : ControlsDoc.DPAD.equals(c.kind) ? DPAD : ControlsDoc.HOME.equals(c.kind) ? HOME
                        : ControlsDoc.CAPTURE.equals(c.kind) ? CAPTURE : BUTTON;
                int sh = c.id.equals("zl") || c.id.equals("l") || c.id.equals("zr") || c.id.equals("r") ? SHAPE_SHOULDER : SHAPE_ROUND;
                int j = add(k, c.bits(), c.id.equals("stick_r") ? 1 : 0, sh, at[0][i], at[1][i], at[2][i], ControlsDoc.label(c));
                if (j >= 0) src[j] = i;
                if (j >= 0 && k == DPAD && ControlsDoc.CROSS.equals(c.style)) { padArm[j] = c.arm; padWide[j] = c.wide; padTall[j] = c.tall; padCentre[j] = c.centre; }
                if (j >= 0 && c.timed()) timedBits |= c.allBits();
            }
            if (pass == 0) nHost = n;
        }
        Arrays.fill(held, false); ownPtr.clear();
        tr = 10 * u; tx = w / 2f; ty = m + tr;   // small and faint (onDraw); its touch area is larger (onToggle)
        // The host's units: centres normalized to the view, radii in units of its height; a stick's grab ring is its own (input_map.c)
        while (nHost + Long.bitCount(timedBits) > MAX) timedBits &= ~Long.highestOneBit(timedBits);   // a file can ask for more than the editor lets a screen have
        float[] f = new float[(nHost + Long.bitCount(timedBits)) * 6];
        for (int i = 0; i < nHost; i++) {
            f[6 * i] = kind[i]; f[6 * i + 1] = buttons[i]; f[6 * i + 2] = stick[i];
            f[6 * i + 3] = cx[i] / w - (kind[i] == STICK && smode[stick[i]] != StickFloat.FIXED ? PARK : 0); f[6 * i + 4] = cy[i] / h; f[6 * i + 5] = r[i] / h;
        }
        for (int k = 0, i = nHost; k < ControlsDoc.PRESS.length; k++) {   // the timed buttons' Switch buttons, parked
            if ((timedBits >> k & 1) == 0) continue;
            f[6 * i] = BUTTON; f[6 * i + 1] = 1 << k; f[6 * i + 3] = TIMED_X - 2 * k; f[6 * i + 4] = 0.5f; f[6 * i + 5] = 0.05f;
            i++;
        }
        if (tried != null) tried.set(w, h, f);
        int kept = input ? Native.touchControlsSet(f) : host ? -1 : f.length / 6;   // without a host everything is drawn
        if (kept == f.length / 6) for (int i = 0; i < nHost; i++) {   // a cross D-pad's shape; an older host keeps it round
            if (kind[i] != DPAD || padWide[i] == 1 && padTall[i] == 1 && !padCentre[i]) continue;
            if (input) Native.touchDpadShape(i, padWide[i], padTall[i], padCentre[i]);
            else if (tried != null) tried.dpadShape(i, padWide[i], padTall[i], padCentre[i]);
        }
        Arrays.fill(floatId, -1);   // a new layout: the host let go of every pointer
        boolean was = available;
        available = kept == f.length / 6;
        if (!available && was != available) note("on-screen controls: this host takes no layout (" + kept + "): not drawn");
        if (!editing) note(String.format(java.util.Locale.ROOT, "on-screen controls: %d in a %dx%d view (%.1f dp high, %.2f px a unit, screen %s, %s), picture x %.3f y %.3f, size %.2f, opacity %.2f, %s",
                n, w, h, h / dp, u, prof, source, picX, picY, scale, opacity, active() ? "shown" : "hidden")
                + (stretch || pictureSize < PictureFit.SIZE_MAX ? ", picture " + (stretch ? "stretched" : "fitted") + " at " + pictureSize + " %" : ""));
        if (!host) sample = new LinearGradient(0, picY * h, 0, (picY + picH) * h, Color.rgb(44, 54, 68), Color.rgb(14, 17, 22), Shader.TileMode.CLAMP);
        apply();
        if (onLaidOut != null) onLaidOut.run();
    }

    /** Run after each layout (Settings' page: Buttons shown's count) */
    Runnable onLaidOut;
    /** This screen's controls as laid out now, hidden ones included */
    List<ControlsDoc.Control> laidOut() { return list; }

    /** Spacing and offset of this orientation (Settings' page), applied to the centres before they are kept inside the view */
    private List<ControlsDoc.Control> shifted(List<ControlsDoc.Control> cs, boolean landscape) {
        float[] v = shiftValues(landscape);
        return v[0] == 0 && v[1] == 0 && v[2] == 0 && v[3] == 0 ? cs : ControllerSettings.shifted(cs, v[0], v[1], v[2], v[3]);
    }

    /** A control's name in the editor's lists: a button's label ("A", "A+B"), the sticks, the D-pad, Home and Capture by name */
    private static String name(ControlsDoc.Control c) {
        switch (c.id) {
            case "stick_l": return "Left stick";
            case "stick_r": return "Right stick";
            case "dpad": return "D-pad";
            case "home": return "Home";
            case "capture": return "Capture";
            default: return ControlsDoc.label(c);
        }
    }

    /** The Switch buttons a button can press, as the Presses list names them (ControlsDoc.PRESS order) */
    private static final String[] PRESS_NAMES = {"A", "B", "X", "Y", "L3", "R3", "L", "R", "ZL", "ZR", "+", "−", "Left", "Up", "Right", "Down"};

    /** Presses: the Switch buttons a button presses, several at once (their bits ORed); done gets them, never none */
    private void pressesDialog(String title, List<String> now, java.util.function.Consumer<List<String>> done) { pressesDialog(title, now, done, null); }

    /** As above; cancelled (or null) runs when it closes without any */
    private void pressesDialog(String title, List<String> now, java.util.function.Consumer<List<String>> done, Runnable cancelled) {
        if (!(getContext() instanceof Activity)) return;
        boolean[] on = new boolean[ControlsDoc.PRESS.length];
        for (int k = 0; k < on.length; k++) on[k] = now != null && now.contains(ControlsDoc.PRESS[k]);
        new dev.peanuts.ui.Sheet(getContext()).setTitle(title)
                .setMultiChoiceItems(PRESS_NAMES, on, (d, k, v) -> on[k] = v)
                .setPositiveButton("OK", (d, b) -> {
                    List<String> got = new ArrayList<>();
                    for (int k = 0; k < on.length; k++) if (on[k]) got.add(ControlsDoc.PRESS[k]);
                    if (!got.isEmpty()) done.accept(got);
                    else if (cancelled != null) cancelled.run();
                })
                .setNegativeButton("Cancel", (d, b) -> { if (cancelled != null) cancelled.run(); })
                .setOnCancelListener(d -> { if (cancelled != null) cancelled.run(); }).show();
    }

    private static final int TURBO = 10;   // what the fields start with: this many presses in 1 second

    /** A button's Mode in the bar: a button pressed as long as it is held or again and again (turbo), each also from one tap to the next, or a macro's steps */
    private void modeDialog(int s) {
        if (!(getContext() instanceof Activity)) return;
        ControlsDoc.Control c = editor.get(s);
        boolean tap = c.toggle, turbo = c.turbo > 0;
        String[] items = {"Pressed while you hold it (default)",
                "Stays pressed until you tap it again",
                "Turbo: " + (turbo ? rate(c.turbo, c.turboSeconds) + (tap ? " until you tap it again" : " while you hold it") : "presses again and again"),
                "Macro: " + (c.macro == null ? "one tap presses several buttons in turn" : c.macro.size() + (c.macro.size() == 1 ? " step" : " steps") + " played by one tap")};
        new dev.peanuts.ui.Sheet(getContext()).setTitle(name(c) + ": how it presses").setSingleChoiceItems(items, c.macro != null ? 3 : turbo ? 2 : tap ? 1 : 0, (d, k) -> {
            d.dismiss();
            if (k < 2) { timing(() -> editor.setTurbo(s, 0, 1, k == 1)); return; }
            if (k == 2) { turboDialog(s, turbo ? c.turbo : TURBO, c.turboSeconds, turbo && tap); return; }
            List<ControlsDoc.Step> steps = c.macro == null ? new ArrayList<>() : ControlsDoc.steps(c.macro);
            macroDialog(steps, () -> timing(() -> editor.setMacro(s, steps)));
        }).show();   // no Close button (Back or a tap beside it closes it): in landscape it would hide the last row
    }

    /** "12 times a second", "once in 2 seconds" */
    private static String rate(int times, int seconds) {
        return (times == 1 ? "once" : times + " times") + (seconds == 1 ? " a second" : " in " + seconds + " seconds");
    }

    /** Turbo's presses and the seconds they are spread over, typed (a number outside its range is the nearest one inside, an empty field changes nothing), and whether it runs from one tap to the next rather than while held */
    private void turboDialog(int s, int times, int seconds, boolean toggle) {
        android.widget.EditText n = number(times, 4, EditorInfo.IME_ACTION_NEXT), sec = number(seconds, 2, EditorInfo.IME_ACTION_DONE);
        android.widget.CheckBox tap = new android.widget.CheckBox(getContext());
        tap.setText("Tap to start, tap again to stop (no need to hold)");
        tap.setTextSize(16);
        tap.setChecked(toggle);
        Runnable set = () -> {
            int a = typed(n), b = typed(sec);
            if (a >= 0 && b >= 0) timing(() -> editor.setTurbo(s, Math.max(1, a), b, tap.isChecked()));
        };
        android.widget.Button ok = new android.widget.Button(getContext(), null, android.R.attr.buttonBarButtonStyle);
        ok.setText("OK");
        LinearLayout row = new LinearLayout(getContext());   // one row and the box under it, no title and no buttons below: in landscape the keyboard leaves room for no more
        row.setGravity(android.view.Gravity.CENTER_VERTICAL);
        float dp = getResources().getDisplayMetrics().density;
        boolean wide = getWidth() >= 480 * dp;
        int wrap = LinearLayout.LayoutParams.WRAP_CONTENT, field = Math.round((wide ? 60 : 48) * dp);
        if (wide) row.addView(words("Turbo: press", n), new LinearLayout.LayoutParams(wrap, wrap));
        row.addView(n, new LinearLayout.LayoutParams(field, wrap));
        row.addView(words("times in", sec), new LinearLayout.LayoutParams(wrap, wrap));
        row.addView(sec, new LinearLayout.LayoutParams(field, wrap));
        row.addView(words(wide ? "second(s)" : "s", null), new LinearLayout.LayoutParams(0, wrap, 1));
        row.addView(ok, new LinearLayout.LayoutParams(wrap, Math.round(48 * dp)));
        LinearLayout box = new LinearLayout(getContext());
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(row);
        box.addView(tap, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, Math.round(48 * dp)));
        android.app.AlertDialog d = new dev.peanuts.ui.Sheet(getContext()).setView(box).create();
        ok.setOnClickListener(v -> { set.run(); d.dismiss(); });
        n.setOnEditorActionListener((v, id, ev) -> sec.requestFocus());   // the keyboard's Next, or Enter on a real one
        sec.setOnEditorActionListener((v, id, ev) -> {
            if (id != EditorInfo.IME_ACTION_DONE && ev == null) return false;
            set.run(); d.dismiss();
            return true;
        });
        if (d.getWindow() != null) d.getWindow().setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);   // the keyboard comes with a tap on a number: the box is seen first
        d.show();
    }

    /** A field for a whole number of at most digits digits; typing replaces what it has */
    private android.widget.EditText number(int v, int digits, int action) {
        android.widget.EditText e = new android.widget.EditText(getContext());
        e.setId(View.generateViewId());
        e.setGravity(android.view.Gravity.CENTER);
        e.setInputType(android.text.InputType.TYPE_CLASS_NUMBER);
        e.setImeOptions(action | EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN);
        e.setSingleLine(true);
        e.setFilters(new android.text.InputFilter[] {new android.text.InputFilter.LengthFilter(digits)});
        e.setSelectAllOnFocus(true);
        e.setText(Integer.toString(v));
        return e;
    }

    /** The number in a field, -1 for none */
    private static int typed(android.widget.EditText e) {
        String t = e.getText().toString();
        return t.isEmpty() || !t.chars().allMatch(Character::isDigit) ? -1 : Integer.parseInt(t);
    }

    /** Words in the turbo row, the label of the field after them */
    private TextView words(String s, View of) {
        TextView t = new TextView(getContext());
        t.setText(s);
        t.setTextSize(16);
        t.setSingleLine(true);
        int pad = Math.round(6 * getResources().getDisplayMetrics().density);
        t.setPadding(pad, 0, pad, 0);
        if (of != null) t.setLabelFor(of.getId());
        return t;
    }

    /** A change to the tapped button's presses or timing, drawn and kept; change is false when the screen has no room for it */
    private void timing(java.util.function.BooleanSupplier change) {
        if (editor == null || !editor.barOpen()) return;
        if (!change.getAsBoolean()) full();
        relayout(); saveEdits();
    }

    private void full() { android.widget.Toast.makeText(getContext(), "No room for this: a screen takes at most " + ControlsDoc.HOST_MAX + " buttons, sticks and D-pads, and each button that a turbo or macro presses counts too", android.widget.Toast.LENGTH_LONG).show(); }

    /** A macro's steps: tap one to change it, add one at the end; OK runs done. Without any the first step is asked for at once */
    private void macroDialog(List<ControlsDoc.Step> steps, Runnable done) {
        if (steps.isEmpty()) { addStep(steps, done); return; }
        String[] items = new String[steps.size()];
        for (int k = 0; k < items.length; k++) {
            ControlsDoc.Step p = steps.get(k);
            items[k] = (k + 1) + ".  " + ControlsDoc.pressNames(p.presses) + ":  hold " + p.hold + " ms" + (k == items.length - 1 ? "" : p.pause == 0 ? ", then the next at once" : ", then wait " + p.pause + " ms");
        }
        dev.peanuts.ui.Sheet b = new dev.peanuts.ui.Sheet(getContext());
        b.setTitle("Macro: tap a step to change it").setItems(items, (d, k) -> stepDialog(steps, k, done))
                .setPositiveButton("OK", (d, w) -> done.run()).setNegativeButton("Cancel", null);
        if (steps.size() < ControlsDoc.STEPS_MAX) b.setNeutralButton("Add a step", (d, w) -> addStep(steps, done));
        b.show();
    }

    private void addStep(List<ControlsDoc.Step> steps, Runnable done) {
        Runnable back = () -> { if (!steps.isEmpty()) macroDialog(steps, done); };
        pressesDialog("Step " + (steps.size() + 1) + " presses", null, got -> { steps.add(new ControlsDoc.Step(got)); stepDialog(steps, steps.size() - 1, done); }, back);
    }

    private static final int[] HOLDS = {30, 50, 80, 100, 150, 200, 300, 500, 750, 1000, 1500, 2000}, PAUSES = {0, 30, 50, 80, 100, 150, 200, 300, 500, 750, 1000, 1500, 2000};

    /** A step's press and pause; its buttons and Remove. A time of a file's that is not one of the sliders' stays until its slider moves */
    private void stepDialog(List<ControlsDoc.Step> steps, int k, Runnable done) {
        ControlsDoc.Step p = steps.get(k);
        Context c = getContext();
        dev.peanuts.ui.Sheet.Body box = new dev.peanuts.ui.Sheet.Body(c);
        box.group(dev.peanuts.ui.Sheet.slider(c, "Hold the button for", ms(HOLDS), nearest(HOLDS, p.hold), null, null, v -> p.hold = HOLDS[v]));
        box.group(dev.peanuts.ui.Sheet.slider(c, "Wait before the next step", ms(PAUSES), nearest(PAUSES, p.pause), null, null, v -> p.pause = PAUSES[v]));
        box.note("1000 ms is 1 second. If the game misses a press, make the hold or the wait longer.");
        Runnable list = () -> macroDialog(steps, done);
        new dev.peanuts.ui.Sheet(c).setTitle("Step " + (k + 1) + ": " + ControlsDoc.pressNames(p.presses)).setView(box)
                .setPositiveButton("OK", (d, w) -> list.run())
                .setNeutralButton("Presses", (d, w) -> pressesDialog("Step " + (k + 1) + " presses", p.presses, got -> { p.presses = got; stepDialog(steps, k, done); }, () -> stepDialog(steps, k, done)))
                .setNegativeButton("Remove", (d, w) -> { steps.remove(k); if (!steps.isEmpty()) list.run(); })
                .setOnCancelListener(d -> list.run()).show();
    }

    private static String[] ms(int[] t) { String[] s = new String[t.length]; for (int k = 0; k < t.length; k++) s[k] = t[k] == 0 ? "None" : t[k] + " ms"; return s; }
    private static int nearest(int[] t, int v) { int b = 0; for (int k = 1; k < t.length; k++) if (Math.abs(t[k] - v) < Math.abs(t[b] - v)) b = k; return b; }

    // ---- The player's layout, kept per screen shape ----
    /**
     * This screen's controls: the editor's while it is open, the game's own, all games', a layout moved in groups before (moved over once the picture is known),
     * or the default
     */
    private List<ControlsDoc.Control> controls(int w, int h, float u) {
        if (editor != null) { placed = true; return editor.controls(); }
        List<ControlsDoc.Control> cs = GameLayouts.screen(game, doc, prof, gameKey != null && !(editing && !forGame));
        if (cs != null) { placed = true; source = game != null && cs == game.screens.get(prof) ? "placed for this game" : "placed by the player"; return cs; }
        if (legacy != null) {
            placed = true; source = "moved in groups";
            cs = LegacyLayout.controls(w, h, u, scale, picX, legacy, detach);
            if (pictureKnown && !unreadable) {   // a layout that cannot be read is never written over by itself
                saveScreen(cs);
                legacy = null;
                source = "moved over from its groups";
                note("on-screen controls: screen " + prof + "'s layout moved over from its groups, each control kept where it was");
            }
            return cs;
        }
        cs = GameLayouts.near(game, doc, prof, gameKey != null && !(editing && !forGame));   // a layout made on a screen of a near shape (another device's)
        if (cs != null) { placed = true; source = "placed for a screen of a near shape"; return ControlsDoc.copy(cs); }
        placed = false; source = "the default";
        return Defaults.controls(w >= h, Defaults.band(h, unitSize(w, h), defaultSize(w, h)), defaultSize(w, h));
    }

    /** The saved layout for all games could not be read the last time it was read: its text is kept in the pref "layout.bak" and nothing writes over it but the
     *  player's own edit */
    private boolean unreadable;
    private String gameRead;   // the game's own layout pref as read (refreshPrefs)

    /** A layout from its pref: all games' ("layout"; an empty one when never kept or unreadable) or a game's own ("layout@<title ID>"; null when it has none or
     *  it cannot be read: the layout for all games is used) */
    private ControlsDoc readDoc(String key) {
        boolean all = key.equals(GameLayouts.ALL);
        String s = prefs().getString(key, null);
        if (all) { layoutRead = s; unreadable = false; }   // the "layout" pref as read; layout.bak below is another key
        else gameRead = s;
        if (s == null) return all ? new ControlsDoc() : null;
        try { return ControlsDoc.read(s); }
        catch (IllegalArgumentException e) {
            if (!all) {
                note("on-screen controls: the saved layout " + key + " cannot be read (" + e.getMessage() + "): the layout for all games is used");
                return null;
            }
            unreadable = true;
            String bak = prefs().getString("layout.bak", null);
            if (!s.equals(bak)) {   // a different unreadable text than the one kept: it is kept too, the one before moves to layout.bak2
                android.content.SharedPreferences.Editor ed = prefs().edit();
                if (bak != null) ed.putString("layout.bak2", bak);
                ed.putString("layout.bak", s).commit();   // the player's choices survive a downgrade or a bad control
            }
            note("on-screen controls: the saved layout cannot be read (" + e.getMessage() + "): the default is used, the saved text is kept as layout.bak");
            return new ControlsDoc();
        }
    }

    /** This screen's controls into the layout for all games, read again first so what another process kept for other screens stays */
    private void saveScreen(List<ControlsDoc.Control> cs) {
        ControlsDoc d = readDoc(GameLayouts.ALL);
        d.screens.put(prof, ControlsDoc.copy(cs));
        prefs().edit().putString(GameLayouts.ALL, d.write()).commit();   // commit: the game process may end right after (Stop)
        doc = d;
        layoutRead = prefs().getString("layout", null);
    }

    /** This screen's controls into the game's own layout (made on its first change, which starts from all games' layout), read again first as saveScreen */
    private void saveGame(List<ControlsDoc.Control> cs) {
        game = GameLayouts.with(ownBase(), prof, cs);
        prefs().edit().putString(gameKey, game.write()).putString(KitLayouts.choiceKey(titleId), KitLayouts.OWN).commit();   // the game draws what was just edited
        gameRead = prefs().getString(gameKey, null);
        choiceRead = choiceNow();
    }

    /**
     * The game's own layout an edit of This game changes. While it draws a kit layout, that layout is copied into the player's own first (named as the kit's,
     * the player's own before kept among the game's other layouts, Presets.saveAs), so a kit's update never takes the player's change away and the kit's
     * layout stays as it came
     */
    private ControlsDoc ownBase() {
        if (kitChoice == null || game == null) return readDoc(gameKey);
        Presets.Set s = Presets.saveAs(presets(), game, game.name);
        String others = Presets.write(s.others);
        if (others != null) prefs().edit().putString(Presets.key(titleId), others).commit();   // null only when the game had no own layout to keep
        kitChoice = null;
        return s.active;
    }

    /** The layout the game draws as its own (KitLayouts.choice): its own (layout@), one of its kit's, or null for the layout for all games */
    private ControlsDoc chosenDoc() {
        java.util.Map<String, ?> all = prefs().getAll();
        String c = KitLayouts.choice(all, titleId);
        choiceRead = choiceNow();
        kitChoice = c.startsWith(KitLayouts.KIT) ? c : null;
        if (kitChoice != null) { gameRead = prefs().getString(gameKey, null); return KitLayouts.layout(all, titleId, c); }
        if (KitLayouts.OWN.equals(c)) return readDoc(gameKey);
        gameRead = prefs().getString(gameKey, null);
        return null;
    }

    private String choiceNow() { return prefs().getString(KitLayouts.choiceKey(titleId), "") + "\n" + prefs().getString(KitLayouts.key(titleId), ""); }

    private void load() {
        button = prefs().getBoolean(own(prefs(), "button"), true);
        doc = readDoc(GameLayouts.ALL);
        game = gameKey == null ? null : chosenDoc();
        legacy = null;
        if (!doc.screens.containsKey(prof)) {   // the groups of the layout before: only a screen where one was moved or scaled is moved over
            float[][] g = new float[LegacyLayout.GROUPS][];
            for (int k = 0; k < LegacyLayout.GROUPS; k++) g[k] = LegacyLayout.group(prefs().getString("group" + k + "@" + prof, null));
            detach = Boolean.TRUE.equals(prefs().getAll().get("detach"));   // L3 / R3 apart from their sticks, as an earlier proposal kept it
            if (LegacyLayout.moved(g, detach)) legacy = g;
        }
        String[] v = prefs().getString("picture@" + prof, "0.5 " + defY()).split(" ");
        try { placeX = Float.parseFloat(v[0]); placeY = Float.parseFloat(v[1]); } catch (RuntimeException e) { placeX = 0.5f; placeY = defY(); }
    }

    private void savePicture() {
        prefs().edit().putString("picture@" + prof, placeX + " " + placeY).commit();   // commit: the game process may end right after (Stop)
    }

    private void relayout() { layout(getWidth(), getHeight()); }

    /** Where the picture sits vertically on this screen: 0 top, 0.5 centred, 1 bottom (the panel's Picture row); never scaled or cropped */
    float picturePosition() { return placeY; }
    void setPicturePosition(float y) {
        if (prof == null) return;   // not laid out yet
        placeY = Math.max(0, Math.min(1, y));
        relayout(); savePicture();
        note(String.format(java.util.Locale.ROOT, "picture placed at y %.2f of the free space on screen %s", placeY, prof));
    }

    /** Run when the editor opens, before it draws: closes what opened it (the in-game panel sets it to its close) and hides what lies over the controls (Paused) */
    Runnable onEditStart;
    /** Run when the editor closes (Done): shows again what onEditStart hid */
    Runnable onEditEnd;

    boolean editing() { return editing; }

    /**
     * The layout editor: drag a control to move it (onto the grid when Grid is on), tap it for its bar (Size, Hide, Reset, Cancel, OK), put a second finger down
     * to resize it. Undo goes back step by step, Buttons shows or hides each control, Reset asks first. Each change
     * is kept for this screen shape at once
     */
    void startEditLayout() {
        if (editing || prof == null) return;
        if (onEditStart != null) onEditStart.run();
        forGame = gameKey != null;   // in a game: This game first
        editor = model(prefs().getBoolean("grid", ControllerSettings.GRID));
        gridDp = prefs().getInt("grid_size", ControllerSettings.GRID_DP);
        editing = true; shown = true; rule.padsGone(); rule.wake(android.os.SystemClock.uptimeMillis());
        note("on-screen controls: the layout editor is open (screen " + prof + ", " + source + ", editing " + scope() + ")");
        relayout();
    }

    /** Arrange screens (ArrangeScreens.Picture): the picture's rectangle in this view at a place in its free space (0 left / top, 1 right / bottom), px */
    @Override public float[] pictureAt(float x, float y) {
        int w = getWidth(), h = getHeight();
        float[] p = PictureFit.rect(w, h, x, y, stretch, pictureSize, aspect);
        return new float[] {p[0] * w, p[1] * h, p[2] * w, p[3] * h};
    }
    @Override public float[] picturePlace() { return new float[] {placeX, placeY}; }
    @Override public float[] pictureDefault() { return new float[] {0.5f, defY()}; }
    @Override public void picturePlace(float x, float y) { placeX = x; placeY = y; relayout(); savePicture(); }

    /** An editor over what is drawn now, its Reset going to this view's default: the band (Fit to screen included) and the size */
    private EditorModel model(boolean grid) {
        EditorModel m = new EditorModel(start(), grid);
        m.defaultSize = defaultSize(getWidth(), getHeight());
        m.defaultBand = Defaults.band(getHeight(), unitSize(), m.defaultSize);
        return m;
    }
    private float defaultSize(int w, int h) { return roomy ? Defaults.size(w / unit(), h / unit()) : 1f; }

    private String scope() { return forGame ? "this game's layout" : "the layout for all games"; }

    /** This game / All games (the editor in a game): what was changed is kept, then the editor starts again from the other layout of this screen */
    private void switchScope() {
        editor.okBar(); saveEdits();
        forGame = !forGame;
        restartEditor();
        note("on-screen controls: the editor edits " + scope() + " (screen " + prof + ")");
    }

    /** The editor starts again from what this screen draws now (its Undo with it): after This game / All games, or Reset › This game */
    /**
     * The editor's This game / All games button in a game: which layout it edits and the game draws. For all games, or one of the game's own layouts by name
     * (Presets: the one in use is its own layout, the others wait in presets@<title ID>); Save as… keeps the game's layout under a new name and edits that
     * one; Remove takes the game's layout in use away and uses the next by name (never the only one)
     */
    private void layoutsDialog() {
        if (!(getContext() instanceof Activity) || gameKey == null || titleId == null) { switchScope(); return; }
        editor.okBar(); saveEdits();
        Presets.Set s = presets();
        List<String> names = Presets.names(s);
        String[] items = new String[names.size() + 1];
        items[0] = "For all games";
        for (int k = 0; k < names.size(); k++) items[k + 1] = names.get(k);
        int at = !forGame || s.active == null ? 0 : kitChoice != null ? -1 : names.indexOf(s.active.name) + 1;   // a kit layout drawn: none of these
        dev.peanuts.ui.Sheet sh = new dev.peanuts.ui.Sheet(getContext());
        sh.setTitle("Layout to edit").setSingleChoiceItems(items, at, (d, k) -> {
            d.dismiss();
            if (k == 0) { if (forGame) switchScope(); return; }
            usePresets(Presets.use(s, names.get(k - 1)));
        }).setNeutralButton("Save as…", (d, w) -> saveAsDialog()).setNegativeButton("Close", null);
        if (forGame && s.active != null && !s.others.isEmpty())
            sh.setPositiveButton("Remove", (d, w) -> Ui.confirmDanger((Activity) getContext(), "Remove the layout " + s.active.name + "?",
                    "This game uses its layout " + Presets.remove(s).active.name + " instead.", "Remove", () -> usePresets(Presets.remove(s))));
        sh.show();
    }

    /** This game's layouts as kept now */
    private Presets.Set presets() { return new Presets.Set(readDoc(gameKey), Presets.read(prefs().getString(Presets.key(titleId), null))); }

    /** Save as…: the layout this game draws now (its own, or what the screen draws from the layout for all games) under a new name, then edited */
    private void saveAsDialog() {
        android.widget.EditText name = new android.widget.EditText(getContext());
        name.setSingleLine();
        name.setHint("For example Racing");
        new dev.peanuts.ui.Sheet(getContext()).setTitle("Save this game's layout as").setView(name)
                .setPositiveButton("Save", (d, w) -> {
                    Presets.Set s = presets();
                    ControlsDoc now = kitChoice != null && game != null ? game : s.active != null ? s.active : GameLayouts.with(null, prof, ControlsDoc.copy(editor.controls()));   // a kit layout drawn: a copy of it; none yet: this screen
                    usePresets(Presets.saveAs(s, now, name.getText().toString()));
                }).setNegativeButton("Cancel", null).show();
    }

    /** A game's layouts kept (the one in use as its own layout, the others in presets@), drawn and edited at once */
    private void usePresets(Presets.Set s) {
        SharedPreferences.Editor e = prefs().edit();
        (s.active == null ? e.remove(gameKey) : e.putString(gameKey, s.active.write())).putString(KitLayouts.choiceKey(titleId), KitLayouts.OWN).commit();   // drawn at once
        String others = Presets.write(s.others);
        (others == null ? e.remove(Presets.key(titleId)) : e.putString(Presets.key(titleId), others)).commit();
        game = s.active == null ? null : readDoc(gameKey);
        kitChoice = null; choiceRead = choiceNow();
        forGame = true;
        restartEditor();
        note("on-screen controls: this game's layout " + (s.active == null ? "(none)" : s.active.name) + ", " + s.others.size() + " more kept");
    }

    private void restartEditor() {
        boolean grid = editor.grid;
        editor = null; relayout();
        editor = model(grid);
        relayout();
    }

    /**
     * What the editor starts from: what is drawn now (Spacing and offset aside, which it keeps drawing on top), so nothing jumps: the default's controls
     * where it pushed them apart, every control kept inside the view
     */
    private List<ControlsDoc.Control> start() {
        int w = getWidth(), h = getHeight();
        List<ControlsDoc.Control> s = ControlsDoc.copy(list);
        float[][] at = ControlsDoc.place(list, w, h, unitSize(), !placed);
        for (int i = 0; i < s.size(); i++) if (at[2][i] > 0) { s.get(i).x = at[0][i] / w; s.get(i).y = at[1][i] / h; }
        return s;
    }

    /** Done (the editor's button, or Back in Settings' editor): the layout kept, the editor closed */
    void endEditLayout() {
        editor.okBar();
        saveEdits();
        note("on-screen controls: " + scope() + " kept for screen " + prof + (editor.changed() ? "" : " (unchanged)"));
        editing = false; editor = null; dragI = -1; dragId = -1; pinchId = -1; sliding = false;
        relayout();
        if (onEditEnd != null) onEditEnd.run();
        rule.wake(android.os.SystemClock.uptimeMillis()); scheduleHide();
    }

    /** The editor's controls into the layout it edits (This game: the game's own; All games, or no game: all games'), once anything was changed */
    private void saveEdits() {
        if (editor == null || !editor.changed()) return;
        if (forGame && gameKey != null) saveGame(editor.controls()); else saveScreen(editor.controls());
    }

    /** Pixels per layout unit at size 1: the overall size, and with Fit to screen on a short screen (under 340 units high) everything shrinks with it */
    private float unitSize() { return unitSize(getWidth(), getHeight()); }
    private float unitSize(int w, int h) { float u = unit(); return u * scale * (fit ? Math.min(1f, h / u / 340f) : 1f); }

    private void resetLayout() {
        int w = getWidth(), h = getHeight();
        editor.okBar();
        editor.begin();
        editor.resetAll(w >= h);
        float[][] at = ControlsDoc.place(editor.controls(), w, h, unitSize(), true);   // where the default draws them, pushed apart as it is
        for (int i = 0; i < at[2].length; i++) if (at[2][i] > 0) { editor.get(i).x = at[0][i] / w; editor.get(i).y = at[1][i] / h; }
        relayout(); saveEdits();
        note("on-screen controls: screen " + prof + " reset to the default (" + scope() + ")");
    }

    /** Reset › This game: the game's own controls for this screen go, so it draws the layout for all games again; the editor stays on This game */
    private void resetGame() {
        editor.okBar();
        game = GameLayouts.without(ownBase(), prof);   // a kit layout drawn: its copy, the player's own, without this screen
        SharedPreferences.Editor e = prefs().edit();
        (game == null ? e.remove(gameKey) : e.putString(gameKey, game.write())).putString(KitLayouts.choiceKey(titleId), KitLayouts.OWN).commit();   // only the game's own layout: nothing of all games' or the old keys
        gameRead = prefs().getString(gameKey, null);
        choiceRead = choiceNow();
        forGame = true;
        restartEditor();
        note("on-screen controls: screen " + prof + " draws the layout for all games again in this game");
    }

    /** Colors (the editor's button): the presets and the saved designs, the one picked used at once for every game; a custom design is made in Settings */
    private void colorsDialog() {
        if (!(getContext() instanceof Activity)) return;
        List<String> names = new ArrayList<>(Arrays.asList(Colors.NAMES));
        List<ControlsDoc.Look> looks = new ArrayList<>();
        for (String p : Colors.PRESETS) looks.add(Colors.preset(p));
        for (java.util.Map.Entry<String, ControlsDoc.Look> e : Colors.readDesigns(prefs().getString("designs", null)).entrySet()) { names.add(e.getKey()); looks.add(e.getValue()); }
        int at = Colors.CUSTOM.equals(doc.look.preset) ? -1 : Math.max(0, Arrays.asList(Colors.PRESETS).indexOf(doc.look.preset));
        new dev.peanuts.ui.Sheet(getContext()).setTitle("Colors for all games")
                .setSingleChoiceItems(names.toArray(new String[0]), at, (d, k) -> { setLook(looks.get(k)); d.dismiss(); })
                .setNegativeButton("Close", null).show();
    }

    /** The colours for every game: kept in the layout for all games (read again first, so its screens stay), drawn at once */
    void setLook(ControlsDoc.Look look) {
        ControlsDoc d = readDoc(GameLayouts.ALL);
        d.look = Colors.replace(d.look, look);   // a newer Peanuts' parts of the look stay
        d.look.opacity = Float.NaN; d.look.size = Float.NaN;   // those stay in their own prefs
        prefs().edit().putString(GameLayouts.ALL, d.write()).commit();
        doc = d;
        note("on-screen controls: colors " + Colors.name(d.look));
        invalidate();
    }

    /** The picture's position on this screen (the in-game panel's Picture rows): Top / Centre / Bottom of the free space, or anywhere in it (Arrange screens) */
    void positionRows(Context ctx, LinearLayout box) {
        TextView t = new TextView(ctx);
        t.setText("Position (this screen)");
        android.widget.RadioGroup rg = new android.widget.RadioGroup(ctx);
        rg.setOrientation(LinearLayout.HORIZONTAL);
        String[] names = {"Top", "Centre", "Bottom"};
        float[] at = {0, 0.5f, 1};
        for (int i = 0; i < 3; i++) {
            android.widget.RadioButton b = new android.widget.RadioButton(ctx);
            b.setText(names[i]); b.setId(4100 + i);   // fixed: the panel is built again on each open and each look change (generateViewId would climb into the other rows' ids)
            rg.addView(b);
            if (Math.abs(placeY - at[i]) < 0.01f) b.setChecked(true);
            float y = at[i];
            b.setOnCheckedChangeListener((v, on) -> { if (on) setPicturePosition(y); });
        }
        android.widget.Button move = new android.widget.Button(ctx);
        move.setText("Arrange screens");
        move.setOnClickListener(v -> {
            if (onEditStart != null) onEditStart.run();   // closes the panel
            dev.peanuts.companion.ArrangeScreens.open((Activity) getContext());
        });
        box.addView(t); box.addView(rg); box.addView(move);
    }

    // ---- The editor's touches ----
    private boolean editTouch(MotionEvent e) {
        if (trying) {   // Try: the controls play as in a game; of the editor only the top bar's buttons work
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN)
                for (int k = 0; k < tool.length; k++) if (tool[k] != null && tool[k].contains(e.getX(), e.getY())) { toolTap(k); return true; }
            return play(e);
        }
        int act = e.getActionMasked(), i = e.getActionIndex(), id = e.getPointerId(i);
        float x = e.getX(i), y = e.getY(i);
        int w = getWidth(), h = getHeight();
        switch (act) {
            case MotionEvent.ACTION_DOWN: {
                dragI = -1; moved = false; sliding = false; dragId = id; downX = x; downY = y;
                if (editor.barOpen() && bar.contains(x, y)) { moved = true; barTouch(x, y); return true; }   // moved: its lift is no tap beside the bar, which would close it
                toolHeld = -1;
                if (!editor.barOpen()) for (int k = 0; k < tool.length; k++) if (tool[k] != null && tool[k].contains(x, y)) toolHeld = k;
                int j = EditorModel.hit(cx, cy, r, n, x, y, toolHeld < 0 ? 10 * unit() : 0);
                if (toolHeld >= 0 && j < 0) { toolTap(toolHeld); toolHeld = -1; return true; }
                if (j >= 0) { dragI = src[j]; startX = editor.get(dragI).x; startY = editor.get(dragI).y; }
                invalidate();
                return true;
            }
            case MotionEvent.ACTION_POINTER_DOWN:
                if (dragI >= 0 && pinchId < 0 && toolHeld < 0) {   // a second finger: the control's size
                    int j = e.findPointerIndex(dragId);
                    if (j < 0) return true;
                    pinchId = id; pinchD0 = (float) Math.hypot(x - e.getX(j), y - e.getY(j)); pinchS0 = editor.get(dragI).size;
                    if (!moved) { moved = true; editor.begin(); }
                }
                return true;
            case MotionEvent.ACTION_MOVE: {
                int j = e.findPointerIndex(dragId);
                if (j < 0) return true;
                float mx = e.getX(j), my = e.getY(j);
                if (sliding) { slide(mx); return true; }
                if (dragI == -1) return true;
                if (!moved) {   // a tap until the finger travels the system's touch slop
                    if (Math.hypot(mx - downX, my - downY) < ViewConfiguration.get(getContext()).getScaledTouchSlop()) return true;
                    moved = true; toolHeld = -1;
                    if (dragI >= 0) editor.begin();
                }
                if (pinchId >= 0) {
                    int q = e.findPointerIndex(pinchId);
                    if (q >= 0 && pinchD0 > 0) editor.setSize(dragI, pinchS0 * (float) Math.hypot(mx - e.getX(q), my - e.getY(q)) / pinchD0);
                } else if (dragI >= 0) {
                    editor.moveTo(dragI, startX + (mx - downX) / w, startY + (my - downY) / h, w, h, gridDp * getResources().getDisplayMetrics().density);
                }
                relayout();
                return true;
            }
            case MotionEvent.ACTION_POINTER_UP:
                if (id == pinchId) pinchId = -1;
                else if (id == dragId) editEnd(false);
                return true;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                editEnd(act == MotionEvent.ACTION_UP);
                return true;
            default:
                return true;
        }
    }

    /** The editor's finger is up: a tap on a control opens its bar (a tap beside it closes an open one, keeping it), a drag is kept */
    private void editEnd(boolean up) {
        if (sliding) { sliding = false; saveEdits(); }
        else if (toolHeld >= 0 && !moved) { if (up) toolTap(toolHeld); }
        else if (up && !moved && dragI >= 0) { editor.openBar(dragI); if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP); }
        else if (up && !moved && editor.barOpen()) { editor.okBar(); saveEdits(); }
        else if (moved && dragI >= 0) saveEdits();
        dragI = -1; dragId = -1; pinchId = -1; toolHeld = -1; moved = false;
        invalidate();
    }

    /** A touch on the control bar: its buttons, or the size slider (dragged until the finger is up) */
    private void barTouch(float x, float y) {
        int s = editor.selected();
        float pad = 8 * unit();
        if (x >= slider.left - pad && x <= slider.right + pad && y >= slider.top - pad && y <= slider.bottom + pad) { sliding = true; slide(x); return; }
        int k = -1;
        for (int b = 0; b < barBtn.length; b++) if (barBtn[b] != null && barBtn[b].contains(x, y)) k = b;
        if (k < 0) return;
        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        switch (k) {
            case 0: editor.setSize(s, editor.get(s).size - 0.1f); break;
            case 1: editor.setSize(s, editor.get(s).size + 0.1f); break;
            case 2: if (!editor.remove(s)) editor.setShown(s, false); editor.okBar(); break;
            case 3: editor.reset(s, getWidth() >= getHeight()); break;
            case 4: editor.cancelBar(); break;
            case 6:
                if (ControlsDoc.STICK.equals(editor.get(s).kind)) editor.nextMode(s);
                else if (ControlsDoc.DPAD.equals(editor.get(s).kind)) editor.nextStyle(s);
                else pressesDialog(name(editor.get(s)), editor.get(s).presses, got -> timing(() -> editor.setPresses(s, got)));
                break;
            case 9: modeDialog(s); break;
            case 7: lookDialog(s); break;
            case 8: shapeDialog(s); break;
            default: editor.okBar();
        }
        relayout(); saveEdits();
    }

    /** A control's own opacity in the Look sheet: As the others, then 10 to 100 % */
    private static final String[] OPACITY_NAMES = {"As the others", "10 %", "20 %", "30 %", "40 %", "50 %", "60 %", "70 %", "80 %", "90 %", "100 %"};

    /**
     * The bar's Look: the control's own opacity (a slider, drawn at once, so it can be blended into the game's picture) and its own colour (the swatches of
     * Colors, or As the others), over the overall opacity and the colours for all games. Kept in the layout being edited; the bar's Cancel puts them back
     */
    private void lookDialog(int s) {
        if (!(getContext() instanceof Activity)) return;
        ControlsDoc.Control c = editor.get(s);
        String title = name(c);
        dev.peanuts.ui.Sheet.Body body = new dev.peanuts.ui.Sheet.Body(getContext());
        body.row(dev.peanuts.ui.Sheet.slider(getContext(), "Opacity", OPACITY_NAMES, Float.isNaN(c.opacity) ? 0 : Math.round(c.opacity * 10), "As the others", "100 %",
                k -> { if (editor.barOpen()) { editor.setOpacity(s, k == 0 ? Float.NaN : k / 10f); invalidate(); } }));
        body.note("Color: " + (c.color == null ? "as the others" : c.color));
        android.app.AlertDialog sheet = new dev.peanuts.ui.Sheet(getContext()).setTitle(title + ": look").setView(body)
                .setNeutralButton("Color", (d, b) -> TouchColors.pick(getContext(), title + ": color", c.color, "As the others",
                        hex -> { if (editor.barOpen()) { editor.setColor(s, hex); invalidate(); saveEdits(); } }))
                .setPositiveButton("Done", null)
                .setOnDismissListener(d -> { if (editor != null && editor.barOpen()) saveEdits(); invalidate(); })
                .show();
        keepClear(sheet, c);
    }

    /** The game and the control stay clear while a slider of a sheet moves: no blur or dim behind, the sheet at the edge away from the control */
    private static void keepClear(android.app.AlertDialog sheet, ControlsDoc.Control c) {
        android.view.Window w = sheet.getWindow();
        if (w == null) return;
        android.view.WindowManager.LayoutParams lp = w.getAttributes();
        lp.setBlurBehindRadius(0);
        lp.flags &= ~android.view.WindowManager.LayoutParams.FLAG_DIM_BEHIND;
        lp.gravity = (c.y > 0.5f ? android.view.Gravity.TOP : android.view.Gravity.BOTTOM) | android.view.Gravity.CENTER_HORIZONTAL;
        w.setAttributes(lp);
    }

    /** The Shape sheet's sliders: 50 to 150 % of the default in steps of 10 */
    private static final String[] SHAPE_NAMES = {"50 %", "60 %", "70 %", "80 %", "90 %", "100 %", "110 %", "120 %", "130 %", "140 %", "150 %"};

    /**
     * The bar's Shape for a cross D-pad: its arms' width, how far they reach across and up and down (each a slider, drawn and felt at once), and whether its
     * middle presses too: no dead spot there, each direction reaches the centre like a slice of a pizza. Kept in the layout being edited; Cancel puts them back
     */
    private void shapeDialog(int s) {
        if (!(getContext() instanceof Activity)) return;
        ControlsDoc.Control c = editor.get(s);
        float[] v = {c.arm, c.wide, c.tall};
        boolean[] mid = {c.centre};
        Runnable apply = () -> { if (editor.barOpen()) { editor.setShape(s, v[0], v[1], v[2], mid[0]); relayout(); } };
        dev.peanuts.ui.Sheet.Body body = new dev.peanuts.ui.Sheet.Body(getContext());
        String[] rows = {"Arm width", "Across", "Up and down"};
        for (int k = 0; k < rows.length; k++) {
            int at = k;
            body.row(dev.peanuts.ui.Sheet.slider(getContext(), rows[k], SHAPE_NAMES, Math.round((v[k] - ControlsDoc.SHAPE_MIN) * 10), "50 %", "150 %",
                    i -> { v[at] = ControlsDoc.SHAPE_MIN + i / 10f; apply.run(); }));
        }
        android.widget.CheckBox centre = new android.widget.CheckBox(getContext());
        centre.setText("The middle presses too (no dead spot: each direction reaches the centre)");
        centre.setChecked(c.centre);
        centre.setOnCheckedChangeListener((b, on) -> { mid[0] = on; apply.run(); });
        body.row(centre);
        android.app.AlertDialog sheet = new dev.peanuts.ui.Sheet(getContext()).setTitle(name(c) + ": shape").setView(body)
                .setPositiveButton("Done", null)
                .setOnDismissListener(d -> { if (editor != null && editor.barOpen()) saveEdits(); invalidate(); })
                .show();
        keepClear(sheet, c);
        android.view.Window w = sheet.getWindow();
        if (getWidth() > getHeight() && w != null) {   // landscape: beside the D-pad, not above or below it (the sheet is taller than that room), so its shape shows while a slider moves
            android.view.WindowManager.LayoutParams lp = w.getAttributes();
            lp.gravity = (c.x < 0.5f ? android.view.Gravity.END : android.view.Gravity.START) | android.view.Gravity.CENTER_VERTICAL;
            lp.width = Math.round(getWidth() * 0.5f);
            w.setAttributes(lp);
        }
    }

    /** The size slider: 0.5× at its left end, 4.0× at its right */
    private void slide(float x) {
        float t = Math.max(0, Math.min(1, (x - slider.left) / Math.max(1, slider.width())));
        editor.setSize(editor.selected(), ControlsDoc.SIZE_MIN + t * (ControlsDoc.SIZE_MAX - ControlsDoc.SIZE_MIN));
        relayout();
    }

    /** Settings' Buttons shown: the Buttons list over this screen's controls, each switch kept at once; closed runs when it closes */
    void buttons(Runnable closed) {
        if (prof == null || editor != null) return;
        forGame = gameKey != null;   // a game's page: the switches go into its own layout
        editor = model(false);
        buttonsDialog(() -> { editor = null; relayout(); closed.run(); });
    }

    /** Buttons: every control with a switch, and Show all; one Undo step for what changes while it is open */
    private void buttonsDialog(Runnable closed) {
        if (!(getContext() instanceof Activity)) return;
        List<Integer> at = new ArrayList<>();
        for (int i = 0; i < editor.controls().size(); i++) at.add(i);
        String[] names = new String[at.size()];
        boolean[] on = new boolean[at.size()];
        for (int k = 0; k < at.size(); k++) { names[k] = name(editor.get(at.get(k))); on[k] = editor.get(at.get(k)).shown; }
        boolean[] begun = {false};
        Runnable step = () -> { if (!begun[0]) { begun[0] = true; editor.begin(); } };
        dev.peanuts.ui.Sheet b = new dev.peanuts.ui.Sheet(getContext());
        b.setTitle("Buttons")
                .setMultiChoiceItems(names, on, (d, k, v) -> { step.run(); editor.setShown(at.get(k), v); relayout(); saveEdits(); })
                .setNeutralButton("Show all", (d, w) -> { step.run(); editor.showAll(); relayout(); saveEdits(); })
                .setPositiveButton("Done", null)
                .setOnDismissListener(d -> { if (closed != null) closed.run(); });
        if (closed == null)   // in the editor: a button of your own, in the middle, pressing what you pick
            b.setNegativeButton("Add a button", (d, w) -> pressesDialog("Add a button", null, got -> {
                editor.begin();
                if (editor.add(got, 0.5f, 0.5f) < 0) { editor.undo(); full(); return; }
                relayout(); saveEdits();
                note("on-screen controls: a button of your own pressing " + got);
            }));
        b.show();
    }

    private void toolTap(int k) {
        if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        if (k == T_SCOPE && !host) {   // Settings' editor (a game's page too, which edits that game's layout): Try, and back to moving
            trying = !trying; editor.okBar(); relayout();   // every finger let go
        } else if (k == T_SCOPE) layoutsDialog();   // in a game: the layout for all games, or one of the game's own (Presets)
        else if (k == T_UNDO) { if (editor.undo()) { relayout(); saveEdits(); } }
        else if (k == T_GRID) { editor.grid = !editor.grid; prefs().edit().putBoolean("grid", editor.grid).commit(); }
        else if (k == T_BUTTONS) buttonsDialog(null);
        else if (k == T_COLORS) colorsDialog();
        else if (k == T_RESET) {
            if (!(getContext() instanceof Activity)) return;
            if (gameKey == null)
                Ui.confirmDanger((Activity) getContext(), "Reset the layout?", "Every control on this screen goes back to its default place and size.", "Reset", this::resetLayout);
            else new dev.peanuts.ui.Sheet(getContext()).setTitle("Reset the layout?")   // in a game: which layout
                    .setMessage("This game: this screen goes back to the layout for all games.\n\nAll games: the layout for all games goes back to the default on this screen. Games with their own layout keep it.")
                    .setNeutralButton("This game", (d, b) -> resetGame())
                    .setPositiveButton("All games", (d, b) -> { if (forGame) switchScope(); resetLayout(); })
                    .setNegativeButton("Cancel", null).show();
        } else endEditLayout();
        invalidate();
    }

    // ---- Touches: the show / hide button is the launcher's; every other pointer goes to the host ----
    /** A portrait window (Settings › Screen rotation: Automatic) gives the controls a band of their own under the picture (defY): a touch on the picture there is the
     *  game's touchscreen, never a floated stick. In landscape the picture spans the height, so there is no other room for the thumbs and this never applies */
    private boolean onPicture(float x, float y) {
        int w = getWidth(), h = getHeight();
        return h > w && x >= picX * w && x <= (picX + picW) * w && y >= picY * h && y <= (picY + picH) * h;
    }

    private void send(int action, int id, float x, float y, long t, float major) {
        int w = getWidth(), h = getHeight();
        for (int s = 0; s < 2; s++) if (floatId[s] == id) {   // a floating stick's pointer: to the host as if it came down on the stick's centre
            boolean up = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP;
            if (waitT[s] >= 0) {
                int st = StickFloat.settle(x - waitX[s], y - waitY[s], t - waitT[s], up, ViewConfiguration.get(getContext()).getScaledTouchSlop(), ViewConfiguration.getLongPressTimeout());
                if (st == StickFloat.WAIT) return;
                long held = t - waitT[s];
                swT[s] = waitT[s]; waitT[s] = -1;
                if (st != StickFloat.FLOAT) {   // lifted before it moved: a tap where it came down goes to the game's touchscreen, a rested thumb to nothing
                    floatId[s] = -1; invalidate();   // drawn back home
                    if (st == StickFloat.TAP && input) tap(s, waitX[s] / w, waitY[s] / h, held);
                    return;
                }
                give(MotionEvent.ACTION_POINTER_DOWN, id, (waitX[s] + floatDx[s]) / w, (waitY[s] + floatDy[s]) / h, major / h);   // it moved: the stick, from its centre
                swX[s] = waitX[s]; swY[s] = waitY[s];
            }
            if (smode[s] == StickFloat.SWIPE) {   // the finger's speed tilts it, not its place; full tilt at 0.8 radii (input_map.c STICK_FULL)
                if (!up && x == swX[s] && y == swY[s]) return;   // another finger's event (a MOVE holds every finger): the stick stays as it is, or rests
                float[] v = up ? new float[2] : StickFloat.swipe(x - swX[s], y - swY[s], t - swT[s], floatR[s], swipeSens);
                swX[s] = x; swY[s] = y; swT[s] = t;
                x = waitX[s] + floatDx[s] + v[0] * 0.8f * floatR[s]; y = waitY[s] + floatDy[s] - v[1] * 0.8f * floatR[s];
                removeCallbacks(rest[s]);
                if (!up) postDelayed(rest[s], StickFloat.SWIPE_REST_MS);
            } else { x += floatDx[s]; y += floatDy[s]; }
            if (up) { floatId[s] = -1; invalidate(); }   // drawn back home
        }
        give(action, id, x / w, y / h, major / h);   // with the contact size (input_map.c: Contact area)
    }

    /** A pointer's event to the host, or without one to the host's touch code in this process */
    private void give(int action, int id, float x, float y, float size) {
        if (input) Native.touch2(action, id, x, y, size);
        else if (tried != null) tried.touch(action, id, x, y, size);
    }

    /** Swipe: the finger rested SWIPE_REST_MS, the stick goes back to its centre */
    private void restStick(int s) {
        if (floatId[s] < 0 || waitT[s] >= 0) return;
        give(MotionEvent.ACTION_MOVE, floatId[s], (waitX[s] + floatDx[s]) / getWidth(), (waitY[s] + floatDy[s]) / getHeight(), 0);   // no contact size: the stick back at its centre
        if (tried != null) poll();   // Try draws it
    }

    // a waiting touch that turned out a tap (send): pressed now and let go as long after as the finger was down, as Fixed would have sent it (a press and a release in
    // one go is lost on games that look at the touchscreen once a frame). Its own pointer id, 32 + the stick, as Android's ids stop at 31: the finger's id can come down
    // again before the tap lets go. A new tap on the same side lets the last one go first
    private final Runnable[] tapUp = new Runnable[2];
    private void tap(int s, float x, float y, long held) {
        if (tapUp[s] != null) { removeCallbacks(tapUp[s]); tapUp[s].run(); }
        Native.touch2(MotionEvent.ACTION_POINTER_DOWN, 32 + s, x, y, 0);
        Runnable up = tapUp[s] = () -> { tapUp[s] = null; Native.touch2(MotionEvent.ACTION_POINTER_UP, 32 + s, x, y, 0); };
        postDelayed(up, held);
    }

    private boolean onToggle(float x, float y) { float dx = x - tx, dy = y - ty, g = tr * 2.4f; return host && button && visible() && dx * dx + dy * dy <= g * g; }   // 24 units: a 48 dp target

    @Override public boolean onTouchEvent(MotionEvent e) {
        if (editing) return editTouch(e);
        if (!host) {   // Settings' preview: its page does not scroll while a finger is on it; a tap opens the editor full screen (onTap)
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN && getParent() != null) getParent().requestDisallowInterceptTouchEvent(true);
            play(e);
            if (e.getActionMasked() == MotionEvent.ACTION_UP && onTap != null) onTap.run();
            return true;
        }
        return play(e);
    }

    /** A touch while the controls play: over a game, on the preview and in the editor's Try */
    private boolean play(MotionEvent e) {
        int act = e.getActionMasked();
        long now = e.getEventTime();
        if (act == MotionEvent.ACTION_DOWN || act == MotionEvent.ACTION_POINTER_DOWN) {
            if (available && rule.touchAfterPad(mode)) {   // Auto, hidden by a controller: this touch brings them back and counts, pressing what it lands on
                rule.wake(now);
                note("on-screen controls shown again by a touch after a controller (Auto)");
                tell();
                apply();   // the host takes the controls again before this touch goes on to it below
            }
            if (rule.down(now) && wouldShow()) {   // hidden after no touch: this touch only brings them back, and goes nowhere until it lifts
                dropped.add(e.getPointerId(e.getActionIndex()));
                note("on-screen controls shown again by a touch");
                apply();
                return true;
            }
            scheduleHide();
        } else if (act == MotionEvent.ACTION_UP || act == MotionEvent.ACTION_POINTER_UP) rule.up(now);
        else if (act == MotionEvent.ACTION_MOVE) rule.moved(now);
        else if (act == MotionEvent.ACTION_CANCEL) rule.cancel(now);
        switch (act) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN: {
                int i = e.getActionIndex(), id = e.getPointerId(i);
                if (toggleId < 0 && onToggle(e.getX(i), e.getY(i))) {
                    toggleId = id; toggleLong = false;
                    postDelayed(longPress, 600);
                    if (haptics) performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    return true;
                }
                int own = active() ? ownHit(e.getX(i), e.getY(i)) : -1;
                if (own >= 0) {   // Home or Capture: pressed here, done when it lifts on it; a timed button starts
                    ownPtr.put(id, own); held[own] = true;
                    if (kind[own] == BUTTON) { timed.press(own, list.get(src[own]), android.os.SystemClock.uptimeMillis()); runTimed(); }
                    if (haptics) pressFeel.play();
                    invalidate();
                    break;
                }
                int fs = (smode[0] != StickFloat.FIXED || smode[1] != StickFloat.FIXED) && active()   // inactive: the touchscreen's; Hidden and Swipe: a stick takes its half
                        ? StickFloat.pick(n, kind, stick, cx, cy, r, floatId, e.getX(i), e.getY(i), smode, getWidth() / 2f) : -1;
                if (fs >= 0 && onPicture(e.getX(i), e.getY(i)) && StickFloat.hit(n, kind, cx, cy, r, e.getX(i), e.getY(i)) != fs) fs = -1;   // on the picture: only a stick put there (the host has it parked)
                if (fs >= 0) {
                    int s = stick[fs]; floatId[s] = id; floatDx[s] = cx[fs] - PARK * getWidth() - e.getX(i); floatDy[s] = cy[fs] - e.getY(i); floatR[s] = r[fs];   // onto the parked stick
                    waitX[s] = e.getX(i); waitY[s] = e.getY(i); waitT[s] = e.getEventTime();   // sent once it moves or lifts (send)
                    invalidate();   // drawn under the thumb now, in this frame, not only once it moves
                    break;
                }
                if (!beside && active() && !onControls(e.getX(i), e.getY(i))) { dropped.add(id); break; }   // Touch beside the buttons off: not the game's touchscreen
                send(act, id, e.getX(i), e.getY(i), e.getEventTime(), e.getTouchMajor(i));
                break;
            }
            case MotionEvent.ACTION_MOVE:
                for (int i = 0; i < e.getPointerCount(); i++) if (e.getPointerId(i) != toggleId && !dropped.contains(e.getPointerId(i)) && !ownPtr.containsKey(e.getPointerId(i))) send(act, e.getPointerId(i), e.getX(i), e.getY(i), e.getEventTime(), e.getTouchMajor(i));
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP: {
                int i = e.getActionIndex(), id = e.getPointerId(i);
                if (id == toggleId) {
                    toggleId = -1;
                    removeCallbacks(longPress);
                    if (!toggleLong && onToggle(e.getX(i), e.getY(i))) toggle();
                    return true;
                }
                if (dropped.remove(id)) { scheduleHide(); return true; }
                Integer own = ownPtr.remove(id);
                if (own != null) {
                    held[own] = ownPtr.containsValue(own); invalidate();   // a second finger may still be on it
                    if (kind[own] == BUTTON) { if (!held[own]) { timed.release(own); runTimed(); } }
                    else if (ownHit(e.getX(i), e.getY(i)) == own) {
                        note("on-screen controls: " + (kind[own] == HOME ? "Home" : "Capture") + " pressed");
                        Runnable r0 = kind[own] == HOME ? onHome : onCapture;
                        if (r0 != null) r0.run();
                    }
                    scheduleHide();
                    return true;
                }
                send(act, id, e.getX(i), e.getY(i), e.getEventTime(), e.getTouchMajor(i));
                scheduleHide();
                break;
            }
            case MotionEvent.ACTION_CANCEL:
                dropped.clear(); ownPtr.clear(); Arrays.fill(held, false); stopTimed();
                toggleId = -1;
                removeCallbacks(longPress);
                Arrays.fill(floatId, -1); invalidate();   // a floated stick goes back home, also at zero tilt
                send(act, 0, 0, 0, 0, 0);
                break;
            default:
                return true;
        }
        poll();
        return true;
    }

    /** What the controls hold after a touch: a tick for each new press, a redraw when anything changed */
    private void poll() {
        if (!active()) return;
        float s0 = sticks[0], s1 = sticks[1], s2 = sticks[2], s3 = sticks[3];
        if (host) Native.touchControlsState(pressed, sticks);
        else tried.state(pressed, sticks);
        Arrays.fill(pressed, nHost, ALL, 0);   // the parked buttons, which are not drawn
        boolean changed = s0 != sticks[0] || s1 != sticks[1] || s2 != sticks[2] || s3 != sticks[3], tick = false;
        for (int s = 0; s < 2; s++) {   // a floated stick's first tilt past 0.3, as the host has it: the log says each mode works
            if (floatId[s] < 0) { tiltSaid[s] = false; continue; }
            if (tiltSaid[s] || Math.hypot(sticks[2 * s], sticks[2 * s + 1]) <= 0.3) continue;
            tiltSaid[s] = true;
            note(String.format(java.util.Locale.ROOT, "on-screen controls: %s stick (%s) tilted %.2f %.2f", s == 1 ? "right" : "left", StickFloat.MODES[smode[s]], sticks[2 * s], sticks[2 * s + 1]));
        }
        for (int i = 0; i < n; i++) {
            if (pressed[i] != prev[i]) changed = true;
            if ((pressed[i] & ~prev[i]) != 0) tick = true;
            prev[i] = pressed[i];
        }
        if (tick && haptics) pressFeel.play();
        if (changed) invalidate();
    }

    // ---- Drawing ----
    private int alpha(float a) { return Math.max(0, Math.min(255, Math.round(255 * a * opacity))); }

    private LinearGradient sample;   // without a host: the dark sample picture where the game's picture goes
    private android.graphics.Bitmap backdrop;   // without a host: a game's last frame or the player's picture there instead (EditorBackdrop)
    private final Paint backdropPaint = new Paint(Paint.FILTER_BITMAP_FLAG);

    /** Without a host: the picture drawn where the game's picture goes (EditorBackdrop.load), or null for the dark sample */
    void setBackdrop(android.graphics.Bitmap b) { backdrop = b; invalidate(); }

    private void drawBackdrop(Canvas c) {
        int w = getWidth(), h = getHeight();
        rect.set(picX * w, picY * h, (picX + picW) * w, (picY + picH) * h);
        c.drawBitmap(backdrop, null, rect, backdropPaint);   // the game's own frame has the picture's shape; a picture of your own is fitted to it
    }

    @Override protected void onDraw(Canvas c) {
        if (sample != null && editing) {   // Settings' full-screen editor: a dark grid of Grid size, and the picture's place outlined (drawEditor)
            c.drawColor(Color.rgb(16, 17, 20));
            if (backdrop != null) drawBackdrop(c);   // the grid over it
            float g = gridDp * getResources().getDisplayMetrics().density, sw0 = line.getStrokeWidth();
            line.setColor(Color.argb(40, 255, 255, 255)); line.setStrokeWidth(1);
            for (float gx = g; gx < getWidth(); gx += g) c.drawLine(gx, 0, gx, getHeight(), line);
            for (float gy = g; gy < getHeight(); gy += g) c.drawLine(0, gy, getWidth(), gy, line);
            line.setStrokeWidth(sw0);
        } else if (sample != null) {
            c.drawColor(Color.BLACK);
            if (backdrop != null) drawBackdrop(c);
            else {
                fill.setShader(sample); fill.setColor(Color.BLACK);
                c.drawRect(picX * getWidth(), picY * getHeight(), (picX + picW) * getWidth(), (picY + picH) * getHeight(), fill);
                fill.setShader(null);
            }
        }
        if (!available || !visible() && !editing) return;
        float dp = getResources().getDisplayMetrics().density;
        line.setStrokeWidth(Math.max(1.5f, 1.6f * dp));
        if (editing) { drawControls(c); drawEditor(c, dp); return; }
        // The show / hide button (when it is on): a small pad outline, quiet over the game, fainter still while the controls are hidden
        boolean on = active();
        if (button) painter.toggle(c, tx, ty, tr, on);
        if (!on) return;
        drawControls(c);
    }

    /** Each control in the look of ControlsPainter, with its colour from the layout's look (Colors; the app theme's colour for App theme) */
    private void drawControls(Canvas c) {
        painter.opacity = opacity;
        int accent = getContext().getColor(R.color.pn_accent);
        boolean[] dir = new boolean[4];
        long[] dirs = {UP, RIGHT, DOWN, LEFT};
        for (int i = 0; i < n; i++) {
            ControlsDoc.Control ct = list.get(src[i]);
            int rgb = ct.color != null ? Colors.rgb(ct.color) : Colors.fill(doc.look, ct.id, accent);   // its own look over the layout's
            painter.opacity = Float.isNaN(ct.opacity) ? opacity : ct.opacity;
            if (kind[i] == STICK) {
                int s = stick[i];
                boolean fl = floatId[s] >= 0;   // Floating and Hidden: drawn where the thumb came down from the touch-down on, also while its input waits
                if (!editing && smode[s] == StickFloat.SWIPE || (!editing || trying) && smode[s] == StickFloat.HIDDEN && !fl) continue;   // Hidden: only under the thumb; Swipe: never (the editor shows both, Try a swipe's tilt)
                painter.stick(c, list.get(src[i]).id, fl ? waitX[s] : cx[i], fl ? waitY[s] : cy[i], r[i], sticks[2 * s], sticks[2 * s + 1], rgb);
            }
            else if (kind[i] == DPAD) {
                for (int k = 0; k < 4; k++) dir[k] = (pressed[i] & dirs[k]) != 0;
                painter.dpad(c, cx[i], cy[i], r[i], dir, rgb, ControlsDoc.CROSS.equals(list.get(src[i]).style), padArm[i], padWide[i], padTall[i]);
            } else if (kind[i] == HOME || kind[i] == CAPTURE) painter.icon(c, cx[i], cy[i], r[i], kind[i] == HOME, held[i], rgb);
            else painter.button(c, list.get(src[i]).id, cx[i], cy[i], r[i], label[i], shape[i] == SHAPE_SHOULDER, pressed[i] != 0 || (ct.toggle ? timed.on(i) : held[i]), rgb);   // a toggle is lit while it is on
        }
    }

    /** The editor: the picture's outline, each group's frame (the one held filled), the buttons along the top and what to do */
    private void drawEditor(Canvas c, float dp) {
        int w = getWidth(), h = getHeight();
        float u = unit(), sw = line.getStrokeWidth();
        line.setColor(Color.argb(200, 255, 210, 60));
        rect.set(picX * w, picY * h, (picX + picW) * w, (picY + picH) * h);
        c.drawRect(rect, line);
        if (editor.grid && host) {   // the lines a dragged centre snaps to (Settings' editor has them as its background)
            float g = gridDp * dp;
            line.setColor(Color.argb(36, 255, 255, 255)); line.setStrokeWidth(1);
            for (float gx = g; gx < w; gx += g) c.drawLine(gx, 0, gx, h, line);
            for (float gy = g; gy < h; gy += g) c.drawLine(0, gy, w, gy, line);
            line.setStrokeWidth(sw);
        }
        // The control held or tapped: a yellow ring, and dashed the area a touch reaches it in (the host's: a stick 1.4 times its radius, the D-pad 1.3 of its reach)
        int s = trying ? -1 : dragI >= 0 ? dragI : editor.selected();
        for (int j = 0; j < n; j++) {
            if (src[j] != s) continue;
            float grab = kind[j] == STICK ? 1.4f : kind[j] == DPAD ? 1.3f : 1f;
            line.setColor(Color.rgb(255, 210, 60));
            line.setStrokeWidth(3 * dp);
            rect.set(cx[j] - r[j] * padWide[j] - 6 * dp, cy[j] - r[j] * padTall[j] - 6 * dp, cx[j] + r[j] * padWide[j] + 6 * dp, cy[j] + r[j] * padTall[j] + 6 * dp); c.drawOval(rect, line);
            line.setStrokeWidth(1.5f * dp); line.setPathEffect(dash);
            rect.set(cx[j] - r[j] * grab * padWide[j], cy[j] - r[j] * grab * padTall[j], cx[j] + r[j] * grab * padWide[j], cy[j] + r[j] * grab * padTall[j]); c.drawOval(rect, line);
            line.setPathEffect(null); line.setStrokeWidth(sw);
        }
        float hintY;
        if (editor.barOpen()) hintY = drawBar(c, u);
        else {
            float m = 14 * u, gap = 8 * u, bh = 34 * u;
            int first = gameKey != null || !host ? T_SCOPE : T_UNDO, count = TOOL.length - first, per = count;   // This game / All games in a game, Try in Settings' editor
            if (first > T_SCOPE) tool[T_SCOPE] = null;
            while (per > 1 && per * 64 * u + (per - 1) * gap > w - 2 * m) per = (per + 1) / 2;   // in rows on a narrow screen
            float bw = Math.min(74 * u, (w - 2 * m - (per - 1) * gap) / per), x0 = (w - (per * bw + (per - 1) * gap)) / 2;
            for (int k = first; k < TOOL.length; k++) {
                if (tool[k] == null) tool[k] = new RectF();
                int at = k - first;
                float x = x0 + (at % per) * (bw + gap), y = m + (at / per) * (bh + gap);
                tool[k].set(x, y, x + bw, y + bh);
                boolean cur = k == T_GRID && editor.grid || k == T_SCOPE && (host ? forGame : trying);
                String label = k != T_SCOPE ? TOOL[k] : !host ? "Try" : forGame ? "This game" : "All games";
                if (dragI < 0 || !moved) drawButton(c, tool[k], label, k == TOOL.length - 1 ? 2 : cur ? 1 : k == T_UNDO && !editor.canUndo() ? 3 : 0, u);
            }
            hintY = tool[TOOL.length - 1].bottom + 22 * u;
        }
        text.setTextSize(13 * u);
        text.setShadowLayer(3 * dp, 0, 0, Color.BLACK);   // read over a bright picture too
        text.setColor(Color.rgb(255, 210, 60));   // which layout a change goes to, always in sight
        if (hintY < h) c.drawText(forGame ? "Editing this game's own layout" : "Editing the layout for all games", w / 2f, hintY, text);
        hintY += 20 * u;
        text.setColor(Color.argb(230, 255, 255, 255));
        String hint = dragI >= 0 ? name(editor.get(dragI)) + String.format(java.util.Locale.ROOT, ": %.1f×", editor.get(dragI).size)
                : editor.barOpen() ? "" : trying ? "Press the controls to try them. Tap Try again to move them."
                : "Drag a control to move it. Tap it for its size. Two fingers resize it.";
        if (!hint.isEmpty() && hintY < h) c.drawText(hint, w / 2f, hintY, text);
        text.clearShadowLayer();
    }

    /** A button of the editor: 0 dark, 1 on (white), 2 the main one (yellow), 3 not usable now */
    private void drawButton(Canvas c, RectF b, String t, int style, float u) {
        fill.setColor(style == 2 ? Color.argb(230, 255, 210, 60) : style == 1 ? Color.argb(230, 255, 255, 255) : Color.argb(200, 40, 40, 40));
        c.drawRoundRect(b, 8 * u, 8 * u, fill);
        line.setColor(Color.argb(style == 3 ? 90 : 220, 255, 255, 255));
        c.drawRoundRect(b, 8 * u, 8 * u, line);
        text.setTextSize(Math.min(15 * u, b.width() * 0.21f));
        text.setColor(style == 1 || style == 2 ? Color.BLACK : Color.argb(style == 3 ? 110 : 255, 255, 255, 255));
        c.drawText(t, b.centerX(), b.centerY() - (text.descent() + text.ascent()) / 2, text);
    }

    /**
     * The control bar of the control tapped: its name, Size (−, the slider from 0.5× to 4.0×, +), then (a stick) its Mode or (the D-pad) Round / Cross and for a cross its Shape, Look, Hide, Reset, Cancel and OK. At the top of the view, or at its
     * bottom when the control sits in the top half. Returns where the hint line goes
     */
    private float drawBar(Canvas c, float u) {
        int w = getWidth(), h = getHeight();
        ControlsDoc.Control ctl = editor.get(editor.selected());
        float m = 14 * u, pad = 8 * u, rowH = 34 * u, gap = 8 * u;
        float bw = Math.min(w - 2 * m, 460 * u), bh = 3 * pad + 2 * rowH, left = (w - bw) / 2, top = ctl.y * h > h / 2f ? m : h - m - bh;
        bar.set(left, top, left + bw, top + bh);
        fill.setColor(Color.argb(225, 30, 30, 30));
        c.drawRoundRect(bar, 10 * u, 10 * u, fill);
        float y1 = top + pad, nameW = 72 * u, valW = 52 * u, btnW = rowH;
        text.setTextSize(15 * u); text.setColor(Color.WHITE);
        text.setTextAlign(Paint.Align.LEFT);
        float wide = text.measureText(name(ctl)), room = nameW - 6 * u;
        if (wide > room) text.setTextSize(15 * u * room / wide);   // a long label ends before the − button
        c.drawText(name(ctl), left + pad, y1 + rowH / 2 - (text.descent() + text.ascent()) / 2, text);
        text.setTextSize(15 * u);
        c.drawText(String.format(java.util.Locale.ROOT, "%.1f×", ctl.size), bar.right - pad - valW + 6 * u, y1 + rowH / 2 - (text.descent() + text.ascent()) / 2, text);
        text.setTextAlign(Paint.Align.CENTER);
        for (int b = 0; b < barBtn.length; b++) if (barBtn[b] == null) barBtn[b] = new RectF();
        barBtn[0].set(left + pad + nameW, y1, left + pad + nameW + btnW, y1 + rowH);
        barBtn[1].set(bar.right - pad - valW - btnW, y1, bar.right - pad - valW, y1 + rowH);
        drawButton(c, barBtn[0], BAR[0], 0, u);
        drawButton(c, barBtn[1], BAR[1], 0, u);
        slider.set(barBtn[0].right + 14 * u, y1 + rowH / 2 - 3 * u, barBtn[1].left - 14 * u, y1 + rowH / 2 + 3 * u);
        float t = (ctl.size - ControlsDoc.SIZE_MIN) / (ControlsDoc.SIZE_MAX - ControlsDoc.SIZE_MIN), tx0 = slider.left + t * slider.width();
        fill.setColor(Color.argb(120, 255, 255, 255)); c.drawRoundRect(slider, 3 * u, 3 * u, fill);
        fill.setColor(Color.rgb(255, 210, 60)); rect.set(slider.left, slider.top, tx0, slider.bottom); c.drawRoundRect(rect, 3 * u, 3 * u, fill);
        c.drawCircle(tx0, slider.centerY(), 10 * u, fill);
        boolean st = ControlsDoc.STICK.equals(ctl.kind), bt = ControlsDoc.BUTTON.equals(ctl.kind), dp = ControlsDoc.DPAD.equals(ctl.kind);   // a stick's bar has
        boolean cross = dp && ControlsDoc.CROSS.equals(ctl.style);
        int[] row = cross ? new int[] {6, 8, 7, 2, 3, 4, 5} : bt ? new int[] {6, 9, 7, 2, 3, 4, 5} : st || dp ? new int[] {6, 7, 2, 3, 4, 5} : new int[] {7, 2, 3, 4, 5};   // its Mode first (a tap: the next), a button's Presses and Mode, the D-pad's style (a cross: its Shape)
        if (!cross) barBtn[8].setEmpty();
        float y2 = y1 + rowH + pad, bwn = (bw - 2 * pad - (row.length - 1) * gap) / row.length;
        if (!st && !bt && !dp) barBtn[6].setEmpty();
        if (!bt) barBtn[9].setEmpty();
        for (int k = 0; k < row.length; k++) {
            int b = row[k];
            float x = left + pad + k * (bwn + gap);
            barBtn[b].set(x, y2, x + bwn, y2 + rowH);
            String lb = b == 6 ? (st ? STICK_NAMES[StickFloat.mode(ctl.mode)] : dp ? (ControlsDoc.CROSS.equals(ctl.style) ? "Cross" : "Round") : "Presses") : b == 2 && ctl.id.startsWith("extra") ? "Remove" : BAR[b];   // a button of your own goes
            drawButton(c, barBtn[b], lb, b == 5 ? 2 : 0, u);
        }
        return top > m ? m + 22 * u : bar.bottom + 22 * u;
    }

    // ---- Settings: opacity, size and the haptic tick, kept in the app's preferences ----
    /** What a long press on the show / hide button opens: GameActivity's in-game panel (SidePanel), which holds these rows (controlRows) */
    Runnable openSettings;
    private void settings() { if (openSettings != null) openSettings.run(); }

    /**
     * The on-screen controls' rows of the in-game panel: Auto / On / Off, opacity, size, the layout editor and the log over the game; each applies at once (kept for
     * every game). The rest is on Settings' On-screen controller page (TouchPage)
     */
    void controlRows(Context ctx, LinearLayout box) {
        refreshPrefs();   // the rows show what the page may have changed since the game started
        RadioGroup mg = new RadioGroup(ctx);
        mg.setOrientation(RadioGroup.HORIZONTAL);
        for (int i = 0; i < MODE_NAMES.length; i++) { RadioButton b = new RadioButton(ctx); b.setId(4000 + i); b.setText(MODE_NAMES[i]); mg.addView(b); }
        mg.check(4000 + mode);
        mg.setOnCheckedChangeListener((g, id) -> { prefs().edit().putInt(ControllerSettings.gameKey("mode", titleId), id - 4000).commit(); setMode(id - 4000); });
        if (titleId != null) {   // in a game the rows are this game's own; the page in Settings has them for every game
            TextView hint = new TextView(ctx);
            hint.setText("For this game. Settings › Controls › On-screen controller sets them for every game.");
            box.addView(hint);
        }
        box.addView(mg);
        TextView ol = new TextView(ctx), sl = new TextView(ctx);
        SeekBar os = new SeekBar(ctx), ss = new SeekBar(ctx);
        CheckBox lb = new CheckBox(ctx);
        os.setMax(90); os.setProgress(Math.round(opacity * 100) - 10);   // 10..100 %
        ss.setMax(ControllerSettings.SIZE_HI - ControllerSettings.SIZE_LO); ss.setProgress(Math.round(scale * 100) - ControllerSettings.SIZE_LO);
        os.setKeyProgressIncrement(5); ss.setKeyProgressIncrement(5);   // the D-pad's left / right: 5 % a press
        lb.setText("Show the log over the game"); lb.setChecked(showLog(ctx));
        Runnable labels = () -> { ol.setText("Opacity " + (os.getProgress() + 10) + " %"); sl.setText("Size " + (ss.getProgress() + ControllerSettings.SIZE_LO) + " %"); };
        labels.run();
        SeekBar.OnSeekBarChangeListener live = new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar b, int v, boolean user) {
                labels.run();
                boolean opacityMoved = b == os, sizeMoved = b == ss;   // the slider the finger is on; the other value may have been changed on the page meanwhile
                if (opacityMoved) opacity = (os.getProgress() + 10) / 100f;
                if (sizeMoved) { scale = (ss.getProgress() + ControllerSettings.SIZE_LO) / 100f; layout(getWidth(), getHeight()); }
                invalidate();
                save(opacityMoved, sizeMoved);
            }
            @Override public void onStartTrackingTouch(SeekBar b) {}
            @Override public void onStopTrackingTouch(SeekBar b) {}
        };
        os.setOnSeekBarChangeListener(live);
        ss.setOnSeekBarChangeListener(live);
        lb.setOnCheckedChangeListener((b, v) -> prefs().edit().putBoolean("log", v).commit());
        box.addView(ol); box.addView(os); box.addView(sl); box.addView(ss);
        android.widget.Button ed = new android.widget.Button(ctx);   // the layout editor (runs onEditStart); the picture's position is in the panel's Picture rows (positionRows)
        ed.setText("Edit layout");
        ed.setOnClickListener(v -> startEditLayout());
        box.addView(ed);
        box.addView(lb);
    }

    /** Whether GameActivity keeps the newest log lines over the picture once the game draws (off by default; the settings dialog's last box) */
    static boolean showLog(Context c) { return Prefs.open(c, "touch_controls").getBoolean("log", false); }

    private void save(boolean opacityMoved, boolean sizeMoved) {
        SharedPreferences.Editor e = prefs().edit();
        if (opacityMoved) e.putFloat(ControllerSettings.gameKey("opacity", titleId), opacity);   // in a game: its own
        if (sizeMoved) e.putFloat(ControllerSettings.gameKey("scale", titleId), scale);
        e.commit();
    }
}
