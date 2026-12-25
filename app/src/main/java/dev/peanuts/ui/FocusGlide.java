package dev.peanuts.ui;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.PixelFormat;
import android.graphics.RectF;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.widget.EditText;
import android.widget.ListView;

import java.lang.ref.WeakReference;

/**
 * The controller's place as one ring of glass per window (ThemeParts.Focus.GLIDE): when the focus moves the ring glides from the control it left to the
 * one it reached, on Motion's spring, taking that control's corners. One ring for the window, drawn over everything on the window's overlay, so no frame is
 * ever left behind on a control that lost the focus, was made again or scrolled away. It follows its control while that scrolls or grows (a focused cover
 * grows a little), checked before each frame the window draws anyway; with nothing moving it draws nothing and asks for no frame. Touch hides it, as it
 * hides PadFocus's frame. Under reduced motion (the app's Motion, battery saver, heat, a screen reader) or with Android's animations off it jumps.
 *
 * PadFocus.watch hands every focus change here instead of putting its frame on the view. A view that shows the focus on a part of itself (HomeShelf: the
 * chosen cover of its strip) says where through {@link Part}.
 */
public final class FocusGlide extends Drawable {

    /** A focusable view whose focus shows round a part of it, not round the whole view (in the view's own coordinates; false: round the whole view) */
    public interface Part {
        boolean focusRect(RectF out);
        /** The corner radius of that part, in pixels */
        float focusRadius();
    }

    private static final java.util.Map<View, FocusGlide> RINGS = new java.util.WeakHashMap<>();

    private final View root;
    private Glass.RingPaint paint;
    private String paintedFor;   // the theme the ring's colours are from
    private final RectF cur = new RectF(), from = new RectF(), to = new RectF(), seen = new RectF();
    private float radius, radiusFrom, radiusTo, alpha;
    private WeakReference<View> target = new WeakReference<>(null);
    private ValueAnimator move, fade;
    private boolean waits;   // the control has the focus but no size yet
    private final int[] a = new int[2], b = new int[2];
    private final float out;

    private FocusGlide(View root) {
        this.root = root;
        Context c = root.getContext();
        paint = new Glass.RingPaint(c);
        paintedFor = Themes.current(c);
        out = 4f * c.getResources().getDisplayMetrics().density;   // the ring sits 4 dp outside its control, as the covers' ring
        root.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override public boolean onPreDraw() { track(); return true; }
        });
        root.getViewTreeObserver().addOnTouchModeChangeListener(touch -> { if (touch) follow(null); });
    }

    /** Hide immediately with no fade (LaunchLift: the overlay draws above the lift layer) */
    static void hideNow(View root) {
        FocusGlide g = RINGS.get(root);
        if (g == null) return;
        g.target = new WeakReference<>(null);
        if (g.move != null) g.move.cancel();
        if (g.fade != null) g.fade.cancel();
        g.alpha = 0f;
        g.invalidateSelf();
    }

    /** PadFocus.watch: the focus moved in the window whose decor is root (now: the view that has it, or null) */
    public static void follow(View root, View now) {
        FocusGlide g = RINGS.get(root);
        if (g != null && !Themes.current(root.getContext()).equals(g.paintedFor)) {   // the window outlived a theme (Activity.recreate): the accent anew
            g.paint = new Glass.RingPaint(root.getContext());
            g.paintedFor = Themes.current(root.getContext());
        }
        if (g == null) {
            if (now == null) return;
            g = new FocusGlide(root);
            RINGS.put(root, g);
            if (root instanceof ViewGroup) ((ViewGroup) root).getOverlay().add(g);
            else root.getOverlay().add(g);
            g.setBounds(0, 0, root.getWidth(), root.getHeight());
        }
        g.follow(now);
    }

    private void follow(View v) {
        View was = target.get();
        if (v == null || v.isInTouchMode() || v instanceof EditText || v instanceof ListView || !v.isShown() || v.getAlpha() < 0.05f || LaunchLift.activeDecor(root)) {
            target = new WeakReference<>(null);
            show(false);
            return;
        }
        target = new WeakReference<>(v);
        waits = !rect(v, to);
        if (waits) return;   // made in this frame (a list read again): track() goes on once it is laid out
        radiusTo = corner(v);
        boolean jump = alpha < 0.05f || was == null || !Motion.on();
        if (move != null) move.cancel();
        if (jump) { cur.set(to); radius = radiusTo; invalidateSelf(); }
        else glide();
        show(true);
    }

    private void glide() {
        from.set(cur);
        radiusFrom = radius;
        move = ValueAnimator.ofFloat(0f, 1f);
        move.setDuration(Math.round(Motion.FOCUS * ThemeParts.SPRING_TIME * 1.5f));
        move.setInterpolator(ThemeParts.SPRING);
        move.addUpdateListener(x -> {
            float k = (float) x.getAnimatedValue();
            cur.set(from.left + (to.left - from.left) * k, from.top + (to.top - from.top) * k, from.right + (to.right - from.right) * k, from.bottom + (to.bottom - from.bottom) * k);
            radius = radiusFrom + (radiusTo - radiusFrom) * k;
            invalidateSelf();
        });
        move.start();
    }

    private void show(boolean on) {
        float goal = on ? 1f : 0f;
        if (fade != null) fade.cancel();
        if (Math.abs(alpha - goal) < 0.01f || !Motion.on()) { alpha = goal; invalidateSelf(); return; }   // reduced motion: no fade either
        fade = ValueAnimator.ofFloat(alpha, goal);
        fade.setDuration(on ? Motion.FOCUS : Motion.EXIT);
        fade.addUpdateListener(x -> { alpha = (float) x.getAnimatedValue(); invalidateSelf(); });
        fade.start();
    }

    /** Before a frame: the control may have scrolled, grown or gone. Only a change draws */
    private void track() {
        if (getBounds().width() != root.getWidth() || getBounds().height() != root.getHeight()) setBounds(0, 0, root.getWidth(), root.getHeight());
        View v = target.get();
        if (v == null) return;
        if (!v.isAttachedToWindow() || !v.isShown() || v.getAlpha() < 0.05f || LaunchLift.activeDecor(root)) { target = new WeakReference<>(null); show(false); return; }
        if (waits) { if (v.getWidth() > 0) follow(v); return; }
        if (!rect(v, seen) || seen.equals(to)) return;
        float dx = seen.left - to.left, dy = seen.top - to.top;
        boolean resized = Math.abs(seen.width() - to.width()) > 0.5f || Math.abs(seen.height() - to.height()) > 0.5f;
        to.set(seen);
        if (move != null && move.isRunning()) { if (!resized) from.offset(dx, dy); }   // a scroll during the glide carries its start along
        else cur.set(to);
        invalidateSelf();
    }

    /** v's place in the root, as drawn (its scale and translation), 4 dp outside it; or its Part's */
    private boolean rect(View v, RectF out) {
        if (v.getWidth() == 0) return false;
        v.getLocationInWindow(a);
        root.getLocationInWindow(b);
        float x = a[0] - b[0], y = a[1] - b[1];
        if (v instanceof Part && ((Part) v).focusRect(out)) out.offset(x, y);
        else out.set(x, y, x + v.getWidth() * v.getScaleX(), y + v.getHeight() * v.getScaleY());
        out.inset(-this.out, -this.out);
        return true;
    }

    /** The ring's corners: the control's own (its background's), 4 dp larger */
    private float corner(View v) {
        float r = -1;
        if (v instanceof Part) r = ((Part) v).focusRadius();
        else {
            Drawable d = v.getBackground();
            if (d instanceof android.graphics.drawable.RippleDrawable && ((android.graphics.drawable.RippleDrawable) d).getNumberOfLayers() > 0)
                d = ((android.graphics.drawable.RippleDrawable) d).getDrawable(0);
            if (d instanceof GradientDrawable) { try { r = ((GradientDrawable) d).getCornerRadius(); } catch (RuntimeException ignored) {} }
            else if (d instanceof Glass.Shape) r = ((Glass.Shape) d).rad;
        }
        if (r < 0) r = ThemeParts.radius(v.getContext(), ThemeParts.Part.CARD, PUi.dp(v.getContext(), 16));
        return Math.min(r, Math.min(v.getWidth(), v.getHeight()) / 2f) + out;
    }

    @Override public void draw(Canvas c) { paint.draw(c, cur, radius, alpha); }

    @Override public void setAlpha(int a) {}
    @Override public void setColorFilter(ColorFilter cf) {}
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
}
