package dev.peanuts.ui;

import android.animation.ValueAnimator;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.View;
import android.view.animation.AnimationUtils;

/**
 * One background across both screens while a Peanuts page is on the second one (BottomScreen, GameScreen).
 * Both displays sit in one field, the second centred right below the first. The phase is the clock's, the same in
 * every process, so the launcher's page and the game's line up. The drift itself is PeanutBackgroundView's, unchanged.
 */
public final class BackgroundFlow {
    private static final float GAP_DP = 0;   // none: a peanut leaving the top screen comes in below where it left

    private static Display top, bottom;
    private static double phase;              // seconds
    private static final int[] AT = new int[2];
    private static int topId = -1, bottomId = -1;
    private static float topW, topH, bottomW, bottomH;  // dp

    private BackgroundFlow() {}

    /** A Peanuts page on bottom, under top's */
    static void field(Display t, Display b) { top = t; bottom = b; stale(); }
    static void clear() { top = null; bottom = null; }

    /**
     * A page of its own with a half on the second screen (users/Bottom: Who's playing?, the Miis, the pictures): one field while it shows, and the field from
     * before back when it goes (the launcher's bottom screen may still show beneath it). Returns what was there, for {@link #pop}
     */
    public static Display[] push(Display t, Display b) { Display[] was = {top, bottom}; field(t, b); return was; }
    public static void pop(Display[] was) { if (was != null && was[0] != null && was[1] != null) field(was[0], was[1]); else clear(); }
    static void stale() { topId = -1; bottomId = -1; }

    /**
     * PeanutBackgroundView.onDraw and popAt (PEANUTS hooks): the grid's drift in px (PeanutGrid's wx, wy, not wrapped) that puts this view's grid into the
     * field, or null to draw as before. Arguments are upstream's own grid tilt and drift.
     */
    public static double[] drift(View v, float gridDeg, float speedX, float speedY) {
        Display t = top, b = bottom, d = v.getDisplay();
        if (t == null || b == null || d == null || !t.isValid() || !b.isValid()) return clocked(v, speedX, speedY);
        boolean onTop = d.getDisplayId() == t.getDisplayId();
        if (!onTop && d.getDisplayId() != b.getDisplayId()) return clocked(v, speedX, speedY);
        if (t.getDisplayId() != topId || b.getDisplayId() != bottomId) measure(t, b);
        if (ValueAnimator.areAnimatorsEnabled()) phase = ms(v) / 1000.0;   // still while animations are off
        float density = v.getResources().getDisplayMetrics().density;
        v.getLocationOnScreen(AT);
        // this view's centre in the field (dp)
        float cx = (AT[0] + v.getWidth() / 2f) / density + (onTop ? 0 : (topW - bottomW) / 2f);
        float cy = (AT[1] + v.getHeight() / 2f) / density + (onTop ? 0 : topH + GAP_DP);
        // the grid turns about the top screen's centre: shift it by the distance, in the grid's axes
        double dx = topW / 2f - cx, dy = topH / 2f - cy, a = Math.toRadians(gridDeg), cos = Math.cos(a), sin = Math.sin(a);
        return new double[] {(dx * cos + dy * sin + phase * speedX) * density, (-dx * sin + dy * cos + phase * speedY) * density};
    }

    /**
     * The themes' backgrounds (Backdrop): this view's top-left corner in the field and the field's size, all in dp ({x, y, width, height}), or null
     * while there is no field for it (one screen: the view is the field). The fifth value is the first screen's height, topH (Horizon puts its horizon a little above that edge, Backdrop).
     */
    static float[] place(View v) {
        Display t = top, b = bottom, d = v.getDisplay();
        if (t == null || b == null || d == null || !t.isValid() || !b.isValid()) return null;
        boolean onTop = d.getDisplayId() == t.getDisplayId();
        if (!onTop && d.getDisplayId() != b.getDisplayId()) return null;
        if (t.getDisplayId() != topId || b.getDisplayId() != bottomId) measure(t, b);
        float density = v.getResources().getDisplayMetrics().density;
        v.getLocationOnScreen(AT);
        return new float[] {AT[0] / density + (onTop ? 0 : (topW - bottomW) / 2f), AT[1] / density + (onTop ? 0 : topH + GAP_DP), topW, topH + GAP_DP + bottomH, topH};
    }

    /**
     * The time a background view draws at (ms): the animation clock, or for Home's backgrounds (Ambient) that clock less the time they stood still while
     * nobody used the app, so they go on where they stopped. The clock views ({@link #clock}) and the game's screens keep the plain clock
     */
    static long ms(View v) {
        long now = AnimationUtils.currentAnimationTimeMillis();
        return Ambient.gated(v) ? Ambient.clock(now) : now;
    }

    private static final java.util.Set<View> CLOCK = java.util.Collections.newSetFromMap(new java.util.WeakHashMap<>());

    /**
     * A background whose drift follows the clock on any screen, with or without a field (StartCover: Home's layer while a game starts from its cover, and the
     * game's start screen), so the two windows' peanuts lie on each other when Android switches between them. It turns about its own centre, as upstream's
     */
    static void clock(View v) { CLOCK.add(v); }

    private static double[] clocked(View v, float speedX, float speedY) {
        if (!CLOCK.contains(v)) return null;
        if (ValueAnimator.areAnimatorsEnabled()) phase = AnimationUtils.currentAnimationTimeMillis() / 1000.0;
        float density = v.getResources().getDisplayMetrics().density;
        return new double[] {phase * speedX * density, phase * speedY * density};
    }

    @SuppressWarnings("deprecation")   // getRealMetrics
    private static void measure(Display t, Display b) {
        DisplayMetrics m = new DisplayMetrics();
        t.getRealMetrics(m);
        topW = m.widthPixels / m.density; topH = m.heightPixels / m.density;
        b.getRealMetrics(m);
        bottomW = m.widthPixels / m.density; bottomH = m.heightPixels / m.density;
        topId = t.getDisplayId(); bottomId = b.getDisplayId();
    }
}
