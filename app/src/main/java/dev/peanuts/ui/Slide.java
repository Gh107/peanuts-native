package dev.peanuts.ui;

import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.Outline;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.drawable.Drawable;
import android.view.View;
import android.view.ViewGroup;
import android.view.animation.AnimationUtils;

/**
 * The picked mark that slides (ThemeParts.slide, in a look that moves on the spring): a group's own background with one piece drawn over it, behind the
 * children, at the chosen child's place (a sidebar's entry, a segmented choice). A new choice moves it there on the spring: the edge in front leads and
 * passes its place a little, the edge behind follows, so the piece stretches as it goes and settles round, as a drop would. The first time, and under
 * reduced motion, it is simply there. The piece follows the chosen child's place while it draws, so a layout that moves it is followed too.
 */
final class Slide extends Drawable implements Drawable.Callback {
    /** How long the edge behind takes to settle; the edge in front takes LEAD of it */
    private static final float MS = 520f, LEAD = 0.72f;

    private final Drawable base;
    private Drawable piece;
    private View chosen;
    private final RectF from = new RectF(), now = new RectF(), goal = new RectF();
    private final Rect at = new Rect();
    private long start = -1;
    private boolean placed;

    private Slide(Drawable base) {
        this.base = base;
        if (base != null) base.setCallback(this);
    }

    /** group's picked mark goes to chosen (a child of group, or deeper), drawn by piece; group's background is wrapped the first time */
    static void to(ViewGroup group, View chosen, Drawable piece) {
        Drawable bg = group.getBackground();
        Slide s;
        if (bg instanceof Slide) s = (Slide) bg;
        else {
            s = new Slide(bg);
            int l = group.getPaddingLeft(), t = group.getPaddingTop(), r = group.getPaddingRight(), b = group.getPaddingBottom();
            group.setBackground(s);
            group.setPadding(l, t, r, b);   // the wrap takes no padding of its own
        }
        if (s.piece != null) s.piece.setCallback(null);
        s.piece = piece;
        piece.setCallback(s);
        if (s.chosen != chosen) {   // the same choice again (a page styled anew) leaves a move that runs as it is
            if (s.placed && Motion.on()) { s.from.set(s.now); s.start = AnimationUtils.currentAnimationTimeMillis(); }
            else s.start = -1;
            s.chosen = chosen;
        }
        s.invalidateSelf();
    }

    /** Where chosen is in the group's own coordinates; false before it is laid out */
    private boolean goal() {
        View v = chosen, g = host();
        if (v == null || g == null || v.getWidth() == 0) return false;
        float x = 0, y = 0;
        for (View p = v; p != null && p != g; p = p.getParent() instanceof View ? (View) p.getParent() : null) {
            x += p.getLeft() + p.getTranslationX() - (p.getParent() instanceof View && p.getParent() != g ? ((View) p.getParent()).getScrollX() : 0);
            y += p.getTop() + p.getTranslationY() - (p.getParent() instanceof View && p.getParent() != g ? ((View) p.getParent()).getScrollY() : 0);
        }
        goal.set(x, y, x + v.getWidth(), y + v.getHeight());
        return true;
    }

    private View host() {
        Object cb = getCallback();
        for (int i = 0; i < 8 && cb instanceof Drawable; i++) cb = ((Drawable) cb).getCallback();
        return cb instanceof View ? (View) cb : null;
    }

    @Override public void draw(Canvas c) {
        if (base != null) base.draw(c);
        if (piece == null || !goal()) return;
        boolean moving = false;
        if (start < 0 || !placed) { now.set(goal); placed = true; }
        else {
            float t = (AnimationUtils.currentAnimationTimeMillis() - start) / MS;
            if (t >= 1f) { now.set(goal); start = -1; }
            else {
                // the edge in front of the move runs on a quicker spring than the edge behind it
                float lead = ThemeParts.SPRING.getInterpolation(Math.min(1f, t / LEAD)), tail = ThemeParts.SPRING.getInterpolation(t);
                boolean right = goal.centerX() >= from.centerX(), down = goal.centerY() >= from.centerY();
                now.left = lerp(from.left, goal.left, right ? tail : lead);
                now.right = lerp(from.right, goal.right, right ? lead : tail);
                now.top = lerp(from.top, goal.top, down ? tail : lead);
                now.bottom = lerp(from.bottom, goal.bottom, down ? lead : tail);
                moving = true;
            }
        }
        at.set(Math.round(now.left), Math.round(now.top), Math.round(now.right), Math.round(now.bottom));
        piece.setBounds(at);
        piece.draw(c);
        if (moving) invalidateSelf();
    }

    private static float lerp(float a, float b, float f) { return a + (b - a) * f; }

    @Override protected void onBoundsChange(Rect b) { if (base != null) base.setBounds(b); }
    @Override public boolean getPadding(Rect padding) { if (base != null) base.getPadding(padding); else padding.setEmpty(); return false; }
    @Override public void getOutline(Outline o) { if (base != null) base.getOutline(o); else super.getOutline(o); }
    @Override public boolean isStateful() { return base != null && base.isStateful(); }
    @Override protected boolean onStateChange(int[] state) { return base != null && base.setState(state); }
    @Override public void jumpToCurrentState() { if (base != null) base.jumpToCurrentState(); }
    @Override public void setAlpha(int alpha) { if (base != null) base.setAlpha(alpha); }
    @Override public void setColorFilter(ColorFilter cf) { if (base != null) base.setColorFilter(cf); }
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    @Override public void setHotspot(float x, float y) { if (base != null) base.setHotspot(x, y); }
    @Override public void setHotspotBounds(int l, int t, int r, int b) { if (base != null) base.setHotspotBounds(l, t, r, b); }

    @Override public void invalidateDrawable(Drawable who) { invalidateSelf(); }
    @Override public void scheduleDrawable(Drawable who, Runnable what, long when) { scheduleSelf(what, when); }
    @Override public void unscheduleDrawable(Drawable who, Runnable what) { unscheduleSelf(what); }
}
