package dev.peanuts.screens;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.ActivityOptions;
import android.content.Context;
import android.content.Intent;
import android.hardware.display.DeviceProductInfo;
import android.hardware.display.DisplayManager;
import android.os.Build;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Display;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import dev.peanuts.GameReturn;
import dev.peanuts.PeanutsPrefs;
import dev.peanuts.companion.Companion;

/**
 * Which display is which, and where a game starts.
 * <p>
 * Every display is one of the device's own screens, a TV or monitor, or one to leave alone (ScreenRole, GitHub issue #358). The bottom screen, the companion
 * and Swap screens only ever use the device's own screens; a TV gets the companion only when the player chose it.
 * <p>
 * Where a game starts: on a TV or monitor when one is connected that shows the game ({@link #shows}: the player's answer for that screen, or Settings › TV and
 * monitors; without one the game starts on the device and asks); else, with Settings › Screens ›
 * Swap screens (GitHub issue #131) on, on the other screen of the device (the Retroid Pocket 5's clip-on top screen, which Android lists as an external display
 * while its own screen is the default one), and its companion takes the built-in one (Companion.secondDisplay). Otherwise where the launcher is.
 */
public final class Screens {
    /** The game's intent: Play on the TV started it on a TV or monitor (Companion makes the screen it left black) */
    public static final String TV = "peanuts_tv";

    private Screens() {}

    /**
     * Start on the TV, or on the other screen with Swap screens, when there is one and Android allows it. If it disappears or Android
     * rejects the launch, retry on the launcher's display with the original intent. A launcher that is on a TV itself (Samsung DeX) starts the game there.
     */
    public static void startGame(Activity launcher, Intent intent) {
        if (dev.peanuts.users.WhoPlaysActivity.ask(launcher, intent)) return;   // Who's playing? first, with two or more users (Settings › Users); it starts the game
        dev.peanuts.cloud.CloudSaveAutoSync.watchStart(launcher, intent);
        int own = displayOf(launcher);
        Display tv = role(launcher, launcher.getDisplay()) != ScreenRole.TV ? tv(launcher, own) : null;
        if (tv != null && !PeanutsPrefs.TV_GAME.equals(shows(launcher, tv))) tv = null;   // a screen without an answer: the game starts here and asks (Companion)
        if (tv != null && startOn(launcher, new Intent(intent).putExtra(TV, true), tv.getDisplayId())) {
            Log.i(Companion.TAG, "the game starts on the TV or monitor: " + describe(launcher, tv));
            GameReturn.startedOn(launcher, tv.getDisplayId());
            return;
        }
        Display d = PeanutsPrefs.swapScreens(launcher) ? otherScreen(launcher) : null;
        if (d != null && startOn(launcher, intent, d.getDisplayId())) {
            GameReturn.startedOn(launcher, d.getDisplayId());
            return;
        }
        GameReturn.startedOn(launcher, Display.INVALID_DISPLAY);
        boolean lift = dev.peanuts.ui.LaunchLift.go(launcher, intent);   // Home's cover lifts into the start screen while the game starts
        intent.addFlags(Intent.FLAG_ACTIVITY_NO_ANIMATION);   // the game has a task of its own: Android would slide its window in from the side
        try { launcher.startActivity(intent); }
        catch (RuntimeException e) { if (lift) dev.peanuts.ui.LaunchLift.cancel(); throw e; }
        if (lift) dev.peanuts.ui.LaunchLift.transition(launcher);
    }

    /**
     * Starts intent in a task of its own on display id, when that display is still there and Android allows the start on it. False: nothing was started,
     * and the caller starts it as before. GameReturn takes this way too, so the app's icon brings a game back to the display it was started on.
     */
    public static boolean startOn(Activity launcher, Intent intent, int id) {
        Intent there = new Intent(intent).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        try {
            DisplayManager dm = launcher.getSystemService(DisplayManager.class);
            Display d = dm == null || id == Display.INVALID_DISPLAY ? null : dm.getDisplay(id);
            ActivityManager manager = launcher.getSystemService(ActivityManager.class);
            if (d != null && d.isValid() && manager != null && manager.isActivityStartAllowedOnDisplay(launcher, id, there)) {
                launcher.startActivity(there, ActivityOptions.makeBasic().setLaunchDisplayId(id).toBundle());
                return true;
            }
        } catch (SecurityException | IllegalArgumentException e) {
            Log.w(Companion.TAG, "display " + id + " refused the game", e);
        }
        return false;
    }

    /** Swap screens: the first of the device's own screens besides the default one */
    static Display otherScreen(Context c) {
        DisplayManager dm = (DisplayManager) c.getSystemService(Context.DISPLAY_SERVICE);
        return dm == null ? null : deviceScreen(c, dm, Display.DEFAULT_DISPLAY);
    }

    // ---- Which display is which ----

    /** Every display Android lists: the presentation ones first (the AYN Thor lists its Screen-2 only there), then the plain list (an emulator's extra one only there) */
    static List<Display> all(DisplayManager dm) {
        Map<Integer, Display> all = new LinkedHashMap<>();
        for (Display d : dm.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION)) all.put(d.getDisplayId(), d);
        for (Display d : dm.getDisplays()) all.put(d.getDisplayId(), d);
        return new ArrayList<>(all.values());
    }

    /** The first valid screen of the device besides the default display and {@code not} (the AYN Thor's Screen-2); null when there is none */
    public static Display deviceScreen(Context c, DisplayManager dm, int not) {
        for (Display d : all(dm)) {
            int id = d.getDisplayId();
            if (id != Display.DEFAULT_DISPLAY && id != not && d.isValid() && role(c, d) == ScreenRole.DEVICE) return d;
        }
        return null;
    }

    /** The first valid TV or monitor besides display {@code not}; null when there is none */
    public static Display tv(Context c, int not) {
        try {
            DisplayManager dm = (DisplayManager) c.getSystemService(Context.DISPLAY_SERVICE);
            if (dm == null) return null;
            for (Display d : all(dm)) if (d.getDisplayId() != not && d.isValid() && role(c, d) == ScreenRole.TV) return d;
        } catch (RuntimeException ignored) {}
        return null;
    }

    /** Whether a TV or monitor is connected besides the activity's own display (Settings › Screens' picture of the device) */
    public static boolean tvConnected(Activity a) { return tv(a, displayOf(a)) != null; }

    /** Whether the device's second screen is a clip-on one, above the built-in screen (#131): Android lists it as a display on a cable, the Thor's as built in */
    public static boolean clipOn(Context c) {
        Display d = otherScreen(c);
        return d != null && type(d) == ScreenRole.EXTERNAL;
    }

    /** Whether a screen on a cable is small enough to be a clip-on one: Swap screens can make it the device's own */
    public static boolean smallOnCable(Context c) {
        DisplayManager dm = c.getSystemService(DisplayManager.class);
        if (dm != null) for (Display d : all(dm)) if (d.isValid() && type(d) == ScreenRole.EXTERNAL && inches(d) > 0 && inches(d) <= ScreenRole.CLIP_ON_MAX_INCHES) return true;
        return false;
    }

    // ---- What an outside screen shows (the player's answer, dev.peanuts.ui.ScreenAsk) ----

    /** A screen that is not part of the device, whatever its size: on a cable (not with Swap screens, whose clip-on screen that is), wireless, or a simulated one */
    static boolean outside(Context c, Display d) {
        if (d == null || !d.isValid() || d.getDisplayId() == Display.DEFAULT_DISPLAY) return false;
        int role = role(c, d);
        return role == ScreenRole.TV || role == ScreenRole.DEVICE && type(d) == ScreenRole.EXTERNAL && !PeanutsPrefs.swapScreens(c);
    }

    /** The outside screen connected now, the activity on it or not; null: none */
    public static Display outside(Activity a) {
        if (onOutside(a)) return a.getDisplay();
        try {
            DisplayManager dm = a.getSystemService(DisplayManager.class);
            if (dm != null) for (Display d : all(dm)) if (outside(a, d)) return d;
        } catch (RuntimeException ignored) {}
        return null;
    }

    /** Whether the activity is on an outside screen */
    public static boolean onOutside(Activity a) { return outside(a, a.getDisplay()); }

    /** What names a screen again at its next connection: its maker, name and product; a wireless one only has its name */
    private static String key(Display d) {
        DeviceProductInfo p = productInfo(d);
        return p == null ? d.getName() : p.getManufacturerPnpId() + "/" + p.getName() + "/" + p.getProductId();
    }

    /** The question's countdown ran out, or it was closed: the game is on this display until that screen goes, and is not kept */
    private static int gameOnce = Display.INVALID_DISPLAY;

    /** What screen d shows: the answer kept for it, else Settings' choice for all, else this connection's; TV_ASK: the player has not said */
    public static String shows(Context c, Display d) {
        String v = PeanutsPrefs.tvAnswer(c, key(d));
        if (v == null) v = PeanutsPrefs.tvShows(c);
        return PeanutsPrefs.TV_ASK.equals(v) && d.getDisplayId() == gameOnce ? PeanutsPrefs.TV_GAME : v;
    }

    /** What the connected outside screen shows; without one, Settings' choice */
    public static String shows(Activity a) {
        Display d = outside(a);
        return d == null ? PeanutsPrefs.tvShows(a) : shows(a, d);
    }

    /** The answer for screen d; keep: also at its next connections, else it is the default, the game */
    public static void answer(Context c, Display d, String what, boolean keep) {
        if (keep) PeanutsPrefs.tvAnswer(c, key(d), what);
        else gameOnce = d.getDisplayId();
    }

    /** Whether the activity is on a TV or monitor (a game Play on the TV started there) */
    public static boolean onTv(Activity a) { return role(a, a.getDisplay()) == ScreenRole.TV; }

    /** Whether the display is one of the device's own screens */
    public static boolean ownScreen(Context c, Display d) { return role(c, d) == ScreenRole.DEVICE; }

    /** ScreenRole of a display; the default display is always the device's own */
    public static int role(Context c, Display d) {
        if (d == null) return ScreenRole.NONE;
        if (d.getDisplayId() == Display.DEFAULT_DISPLAY) return ScreenRole.DEVICE;
        int type = type(d);
        if (copyOfDefault(c, d, type)) return ScreenRole.NONE;
        return ScreenRole.of(type, (d.getFlags() & Display.FLAG_PRIVATE) != 0, productInfo(d) != null, inches(d),
                PeanutsPrefs.swapScreens(c), PeanutsPrefs.TV_COMPANION.equals(shows(c, d)), type == ScreenRole.VIRTUAL || type == ScreenRole.UNKNOWN ? emulatorScreen(d) : false);
    }

    private static Method getType;
    private static boolean typeLooked;

    /**
     * Display.getType(), which Android keeps out of the public API but has had since 4.2 (and lets apps call). Without it the role comes from what the public
     * API tells (the display's maker and its size), which cannot tell a Wi-Fi TV from another app's virtual display: both are left alone then
     */
    static int type(Display d) {
        try {
            if (!typeLooked) { typeLooked = true; getType = Display.class.getMethod("getType"); }
            if (getType != null) {
                int t = (Integer) getType.invoke(d);
                return t >= ScreenRole.INTERNAL && t <= ScreenRole.VIRTUAL ? t : ScreenRole.UNKNOWN;
            }
        } catch (ReflectiveOperationException | RuntimeException | LinkageError e) {
            if (getType != null) Log.w(Companion.TAG, "display type not readable: " + e);
            getType = null;
        }
        return ScreenRole.UNKNOWN;
    }

    private static DeviceProductInfo productInfo(Display d) {
        try { return d.getDeviceProductInfo(); } catch (RuntimeException e) { return null; }
    }

    @SuppressWarnings("deprecation")
    private static double inches(Display d) {
        DisplayMetrics m = new DisplayMetrics();
        d.getRealMetrics(m);
        return ScreenRole.inches(m.widthPixels, m.heightPixels, m.xdpi, m.ydpi);
    }

    /** A second built-in display that copies the default one and that nobody sees (ScreenRole.copyOfDefault): the AYN Odin 2's display 4 (#774, #1049) */
    @SuppressWarnings("deprecation")
    private static boolean copyOfDefault(Context c, Display d, int type) {
        DisplayManager dm = c.getSystemService(DisplayManager.class);
        Display main = dm == null ? null : dm.getDisplay(Display.DEFAULT_DISPLAY);
        if (main == null) return false;
        DisplayMetrics m = new DisplayMetrics(), mm = new DisplayMetrics();
        d.getRealMetrics(m);
        main.getRealMetrics(mm);
        return ScreenRole.copyOfDefault(type, d.getName(), m.widthPixels, m.heightPixels, main.getName(), mm.widthPixels, mm.heightPixels);
    }

    /** The Android emulator's extra display (Extended controls › Displays), the second built-in screen of the development setup */
    private static boolean emulatorScreen(Display d) {
        String n = d.getName();
        return n != null && n.startsWith("Emulator") && (Build.HARDWARE.equals("ranchu") || Build.HARDWARE.equals("goldfish") || Build.FINGERPRINT.contains("generic"));
    }

    /** One line for the log: what Android tells about a display and what Peanuts makes of it (a report of a TV problem needs it) */
    @SuppressWarnings("deprecation")
    public static String describe(Context c, Display d) {
        if (d == null) return "none";
        DisplayMetrics m = new DisplayMetrics();
        d.getRealMetrics(m);
        DeviceProductInfo p = productInfo(d);
        Display.Mode mode = d.getMode();
        return "display " + d.getDisplayId() + " \"" + d.getName() + "\" " + ScreenRole.typeName(type(d)) + ", " + m.widthPixels + "x" + m.heightPixels
                + " at " + Math.round(mode.getRefreshRate()) + " Hz, " + String.format(java.util.Locale.ROOT, "%.1f in", inches(d))
                + (p != null ? ", maker " + p.getManufacturerPnpId() + " \"" + p.getName() + "\"" : ", no maker")
                + ((d.getFlags() & Display.FLAG_PRESENTATION) != 0 ? ", presentation" : "") + ((d.getFlags() & Display.FLAG_PRIVATE) != 0 ? ", private" : "")
                + ": " + ScreenRole.name(role(c, d));
    }

    /** Every display in the log, when the displays change (Companion, BottomScreen) */
    public static void log(Context c, String why) {
        try {
            DisplayManager dm = (DisplayManager) c.getSystemService(Context.DISPLAY_SERVICE);
            if (dm == null) return;
            StringBuilder b = new StringBuilder("displays (").append(why).append("):");
            for (Display d : all(dm)) b.append("\n  ").append(describe(c, d));
            Log.i(Companion.TAG, b.toString());
        } catch (RuntimeException e) { Log.w(Companion.TAG, "displays not listed: " + e); }
    }

    private static int displayOf(Activity a) { Display d = a.getDisplay(); return d != null ? d.getDisplayId() : Display.DEFAULT_DISPLAY; }
}
