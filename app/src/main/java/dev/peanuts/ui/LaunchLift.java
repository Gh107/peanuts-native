package dev.peanuts.ui;

import android.animation.ValueAnimator;
import android.app.Activity;
import android.app.Application;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;

import java.lang.ref.WeakReference;

import dev.peanuts.GameReturn;
import dev.peanuts.smooth.Smooth;
import dev.peanuts.smooth.SmoothItems;

/**
 * Starting a game from Home's cover (A or a tap): the cover lifts out of the grid and grows into the start screen's place while the game's process starts
 * behind it. Home itself is not touched: a layer over its window (StartCover's own screen) follows LaunchPose from the moment the game is started, and the
 * game's start screen follows the same pose from the same moment (this class's extras on the intent), so the two windows show the same picture whenever
 * Android switches between them. Home's window stays over the game's while that happens (peanuts_lift_out: Android shows the game's window black until it
 * has drawn, and a cold start of its process takes about a second), then fades over it.
 * <p>
 * Only for a start on Home's own display of a game that does not run yet (Screens.startGame: not to the TV or the other screen, not after "Who's playing?"),
 * and while Android's animations are on. Under reduced motion the start screen fades in at its place; with Smooth Experience's start screen off only the
 * cover moves, and the game's window comes after it as before. Colours, background and marks are the start screen's own (StartCover), so they follow the app's
 * look.
 */
public final class LaunchLift {
    static final String EXTRA_AT = "pn_lift_at", EXTRA_FROM = "pn_lift_from", EXTRA_SCREEN = "pn_lift_screen";
    private static final long ARMED_MS = 15_000;     // a start this long after the press is not the press's any more (a question stood between)
    private static final long STALE_MS = 60_000;     // the game's screen made again later (Android recreated it): no motion
    private static final long NO_PAUSE_MS = 3_000;   // Home still in front this long after the start: the game did not come
    private static final int TILE_RADIUS_DP = 16;    // PUi.tile's corners

    private static WeakReference<Activity> armedHome = new WeakReference<>(null);
    private static WeakReference<View> armedTile = new WeakReference<>(null);
    private static String armedId, armedName;
    private static long armedAt;

    private static Activity home;
    private static StartCover layer;
    private static View hidden;
    private static float hiddenAlpha;
    private static boolean marks, paused;
    private static Application.ActivityLifecycleCallbacks watch;

    private LaunchLift() {}

    /** Library.play, before Banana's launch (whose checks may ask a question first): the cover this start lifts once the game really starts */
    static void arm(Activity a, View tile, String titleId, String name) {
        armedHome = new WeakReference<>(a);
        armedTile = new WeakReference<>(tile);
        armedId = titleId;
        armedName = name;
        armedAt = SystemClock.uptimeMillis();
    }

    /** Whether Home's cover of titleId is about to lift (BottomPanel: the bottom screen's cover grows after the lift, so both land together) */
    static boolean armed(String titleId) {
        return armedId != null && armedId.equalsIgnoreCase(titleId) && armedTile.get() != null && SystemClock.uptimeMillis() - armedAt < ARMED_MS;
    }

    /**
     * Screens.startGame, right before the game's screen is started on the launcher's own display: true when the cover lifts; the caller starts the activity
     * and then calls {@link #transition} (or {@link #cancel} when the start was refused)
     */
    public static boolean go(Activity launcher, Intent intent) {
        View tile = armedTile.get();
        armedTile = new WeakReference<>(null);   // one start per press
        String id = intent.getStringExtra("title_id"), listId = intent.getStringExtra("peanuts_list_id");
        boolean mine = armedId != null && (armedId.equalsIgnoreCase(id) || armedId.equalsIgnoreCase(listId));
        if (!mine || tile == null || armedHome.get() != launcher || SystemClock.uptimeMillis() - armedAt > ARMED_MS) return false;
        if (layer != null || !tile.isAttachedToWindow() || !tile.isShown() || !(tile.getParent() instanceof View)) return false;
        Motion.refresh(launcher);
        boolean smooth = Smooth.hides(launcher, SmoothItems.START_LOG);
        if (!ValueAnimator.areAnimatorsEnabled() || !smooth && !Motion.on()) return false;
        if (GameReturn.processAlive(launcher, ":game", -1)) return false;   // the game runs already: its window comes back at once, with no start screen
        View decor = launcher.getWindow().getDecorView();
        if (!(decor instanceof ViewGroup) || decor.getWidth() <= 0 || decor.getHeight() <= 0) return false;

        // the tile's place on screen without its own scale (the focus scale and the press dip are about its centre), and the scale it shows now (the dip
        // goes on under the layer and ends where it belongs, so the tile is right when Home comes back)
        int[] at = new int[2];
        ((View) tile.getParent()).getLocationOnScreen(at);
        float size = Math.min(tile.getWidth(), tile.getHeight());
        if (size <= 0) return false;
        float x = at[0] + tile.getLeft() + (tile.getWidth() - size) / 2f, y = at[1] + tile.getTop() + (tile.getHeight() - size) / 2f;
        float[] from = {x, y, size, tile.getScaleX(), TILE_RADIUS_DP * launcher.getResources().getDisplayMetrics().density};
        int[] screen = {decor.getWidth(), decor.getHeight()};
        long now = SystemClock.uptimeMillis();
        intent.putExtra(EXTRA_AT, now).putExtra(EXTRA_FROM, from).putExtra(EXTRA_SCREEN, screen);

        marks = smooth;
        layer = StartCover.layer(launcher, armedId, armedName, new StartCover.Lift(now, new LaunchPose.From(from[0], from[1], from[2], from[3], from[4]), screen[0], screen[1]), smooth);
        ((ViewGroup) decor).addView(layer, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        if (Motion.on()) { hidden = tile; hiddenAlpha = tile.getAlpha(); tile.setAlpha(0f); }   // the cover travels in the layer now
        home = launcher;
        paused = false;
        watch = new Watch(launcher);
        launcher.registerActivityLifecycleCallbacks(watch);
        StartCover lifted = layer;
        layer.postDelayed(() -> { if (layer == lifted && !paused) done(); }, NO_PAUSE_MS);   // this lift's, not a later one's
        return true;
    }

    /** Right after startActivity: Home's window stays over the game's while the cover moves and the start screen waits for the game's window, then fades */
    @SuppressWarnings("deprecation")   // overrideActivityTransition (API 34) belongs to the activity that opens, upstream's GameActivity in another process
    public static void transition(Activity launcher) {
        int out = id(launcher, marks ? "peanuts_lift_out" : "peanuts_lift_out_short"), stay = id(launcher, marks ? "peanuts_lift_stay" : "peanuts_lift_stay_short");
        if (out != 0 && stay != 0) launcher.overridePendingTransition(stay, out);
    }

    /** The game's screen was not started after all */
    public static void cancel() { done(); }

    /** Motion.launched: this start has its own window animation */
    static boolean active(Activity a) { return layer != null && home == a; }

    /** The game's start screen (StartCover.add): where its cover comes from and when, from the intent; null when the start did not lift Home's cover */
    static StartCover.Lift from(Intent i) {
        if (i == null || !i.hasExtra(EXTRA_AT)) return null;
        float[] f = i.getFloatArrayExtra(EXTRA_FROM);
        int[] s = i.getIntArrayExtra(EXTRA_SCREEN);
        long at = i.getLongExtra(EXTRA_AT, 0);
        if (f == null || f.length < 5 || s == null || s.length < 2 || SystemClock.uptimeMillis() - at > STALE_MS) return null;
        return new StartCover.Lift(at, new LaunchPose.From(f[0], f[1], f[2], f[3], f[4]), s[0], s[1]);
    }

    private static int id(Context c, String name) { return c.getResources().getIdentifier(name, "anim", c.getPackageName()); }

    /** Home is out of sight (or back without a game): the layer goes and the tile shows again */
    private static void done() {
        StartCover l = layer;
        layer = null;
        if (l != null && l.getParent() instanceof ViewGroup) ((ViewGroup) l.getParent()).removeView(l);
        View t = hidden;
        hidden = null;
        if (t != null) t.setAlpha(hiddenAlpha);
        Activity h = home;
        home = null;
        if (h != null && watch != null) h.unregisterActivityLifecycleCallbacks(watch);
        watch = null;
    }

    private static final class Watch implements Application.ActivityLifecycleCallbacks {
        private final Activity of;
        Watch(Activity of) { this.of = of; }
        @Override public void onActivityPaused(Activity x) { if (x == of) paused = true; }
        @Override public void onActivityStopped(Activity x) { if (x == of) done(); }
        @Override public void onActivityResumed(Activity x) { if (x == of && paused) done(); }
        @Override public void onActivityDestroyed(Activity x) { if (x == of) done(); }
        @Override public void onActivityCreated(Activity x, Bundle b) {}
        @Override public void onActivityStarted(Activity x) {}
        @Override public void onActivitySaveInstanceState(Activity x, Bundle b) {}
    }
}
