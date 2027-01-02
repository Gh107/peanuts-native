package dev.peanuts.ingame;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;

/**
 * Battery target (the quick menu's Peanuts tab; igawa6/peanuts-native#477): three profiles and a time to play for, over the one lever that moves the power
 * most and changes nothing else in the picture, the frame rate cap. Max lets the game run up to 60 or at its own rate, Balanced holds 30 (or the next cap the
 * game takes), Battery the lowest cap the game takes from 20 up. A profile is kept per game, its cap as Performance keeps one. With a time to play for
 * ("Play for 2h 30m", this session only) Peanuts compares, every 30 seconds, the power the game draws (Session.average) with the budget the battery's energy
 * left gives for the time left, and moves the cap one step down or up inside the profile's range (PowerPlan); those steps are this session's only. The caps
 * and how they are set are Performance's own (dev.peanuts.app.InGamePeanuts.FpsCaps), so a game that takes a cap only at its next start is left alone.
 */
public final class Power {
    private Power() {}

    /** The frame rate caps this game takes while it runs (0 = the game's own rate), the one in effect (-1 unknown), and setting one (keep: also as the game's
     *  Frame rate cap for its next start, as Performance keeps it; the goal's steps are this session's only) */
    public interface Caps {
        int[] live();
        int current();
        /** The rate the game is held to now, 0 its own: a chosen 120 is 60 on a 60 Hz screen, 45 is 30 in a game that takes whole frames only */
        int running();
        void set(int fps, boolean keep);
    }

    public static final int BATTERY = PowerPlan.BATTERY, BALANCED = PowerPlan.BALANCED, MAX = PowerPlan.MAX;
    public static final String[] NAMES = {"Battery", "Balanced", "Max"};
    /** The goal's steps (minutes): off, then 30 minutes to 5 hours */
    public static final int[] GOALS = {0, 30, 45, 60, 90, 120, 150, 180, 240, 300};

    static final long EVERY_MS = 30_000;
    /** The power the goal compares: the last 20 seconds (the first 10 after a step still drew at the old cap) */
    static final int SAMPLES = 10;
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static Caps caps;
    private static Context app;
    private static String titleId = "";
    private static int goal;        // minutes, 0 none: this session's, so a new start does not hold a time set days ago
    private static long goalFrom;   // when it was set (elapsedRealtime)

    /** InGamePeanuts.attach: the screen made anew keeps the goal; another game in this process starts without one */
    public static void attach(Context c, String tid, Caps cs) {
        app = c.getApplicationContext();
        if (!tid.equals(titleId)) goal = 0;
        titleId = tid;
        caps = cs;
        UI.removeCallbacks(TICK);
        if (goal > 0) UI.postDelayed(TICK, EVERY_MS);
    }

    private static SharedPreferences prefs(Context c) { return c.getSharedPreferences("peanuts_panel", Context.MODE_PRIVATE); }

    /** The profile picked for this game, -1 none */
    public static int profile(Context c) { return prefs(c).getInt("power_" + titleId, -1); }
    /** The time to play for, in minutes, 0 none */
    public static int goal() { return goal; }

    /** A profile picked: its cap at once (the goal then works inside its range). Null when it was set, else the line that says why nothing moved */
    public static String profile(Context c, int p) {
        prefs(c).edit().putInt("power_" + titleId, p).apply();
        if (caps == null) return null;
        int[] live = caps.live();
        if (live.length == 0) return "This game changes its frame rate only at its next start, so there is nothing to move now.";
        int v = PowerPlan.start(PowerPlan.range(live, p), p);
        if (v < 0) return "This game runs only at its own frame rate, so there is nothing to move.";
        caps.set(v, true);
        return null;
    }

    /** A time picked (minutes, 0 off): the loop starts or stops */
    public static void goal(int minutes) {
        goal = minutes;
        goalFrom = SystemClock.elapsedRealtime();
        UI.removeCallbacks(TICK);
        if (minutes > 0) UI.postDelayed(TICK, EVERY_MS);
    }

    /** The goal's time left in ms (0 once it is over); 0 without a goal */
    static long left() { return goal <= 0 ? 0 : Math.max(0, goal * 60_000L - (SystemClock.elapsedRealtime() - goalFrom)); }

    private static final Runnable TICK = new Runnable() {
        @Override public void run() {
            try { step(); } catch (RuntimeException | UnsatisfiedLinkError e) { android.util.Log.w("peanuts", "power goal: " + e); }
            if (goal > 0 && left() > 0) UI.postDelayed(this, EVERY_MS);
        }
    };

    private static void step() {
        if (caps == null || app == null || Session.plugged() || goal <= 0) return;
        int p = profile(app);
        int v = PowerPlan.step(PowerPlan.range(caps.live(), p < 0 ? BALANCED : p), caps.current(), Session.average(true, SAMPLES), Session.whLeft(), left());
        if (v >= 0) caps.set(v, false);
    }

    /** The frame rate cap in effect: 0 the game's own rate, -1 unknown */
    static int cap() { return caps == null ? -1 : caps.running(); }

    /** One line for the tab: the power now, the time left, and the cap Peanuts holds */
    public static String line(Context c) {
        float w = Session.watts();
        int left = Session.minutesLeft();
        StringBuilder s = new StringBuilder();
        int state = Session.batteryState();
        if (state == dev.peanuts.ui.GameStats.CHARGING) s.append("Charging.");
        else if (state == dev.peanuts.ui.GameStats.DIRECT_POWER) s.append("Direct Power.");
        else if (state == dev.peanuts.ui.GameStats.FULL) s.append("Full.");
        else if (!Float.isNaN(w)) s.append(String.format(java.util.Locale.ROOT, "Now %.1f W", w)).append(left > 0 ? ", about " + dev.peanuts.ui.GameStats.duration(left) + " left." : ".");
        else if (left > 0) s.append("About ").append(dev.peanuts.ui.GameStats.duration(left)).append(" left.");
        int cur = caps == null ? -1 : caps.current();
        String at = cur == 0 ? "the game's own rate" : cur + " fps";
        if (goal > 0 && cur >= 0) {
            long l = left();
            if (l <= 0) s.append(s.length() > 0 ? " " : "").append("The time to play for is over; the cap stays at ").append(at).append('.');
            else s.append(s.length() > 0 ? " " : "").append("To last another ").append(dev.peanuts.ui.GameStats.duration((int) Math.ceil(l / 60_000.0))).append(", Peanuts holds ").append(at).append('.');
        } else if (cur >= 0) {
            s.append(s.length() > 0 ? " " : "").append("Frame rate limit: ").append(at).append('.');
        }
        return s.toString();
    }
}
