package dev.peanuts.ui;

import android.animation.ValueAnimator;
import android.graphics.Bitmap;
import android.graphics.BitmapShader;
import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.drawable.Drawable;
import android.view.View;
import android.view.ViewTreeObserver;
import android.widget.FrameLayout;

import java.util.HashMap;
import java.util.Map;

/**
 * Covers that glide to their new place when Home changes its view (Grid to Row, Row to Covers, ...), instead of the page switching at once: where every
 * cover in sight was is noted before Home is drawn again, and after the new layout a copy of each cover flies from there to its new place in the page's
 * overlay while the real one waits hidden (300 ms, Motion.OUT). Only covers with a picture, at most 30, and only those in sight before or after; nothing
 * under reduced motion. The same game's cover in both views is the same title ID.
 */
final class FlipCovers {
    private FlipCovers() {}

    private static final int MAX = 30;
    private static final long MS = 300;

    /** Where each cover is now, in the frame's coordinates, by title ID */
    static Map<String, Rect> capture(FrameLayout frame, Map<String, ? extends View> tiles) {
        Map<String, Rect> out = new HashMap<>();
        if (frame == null || !Motion.on()) return out;
        for (Map.Entry<String, ? extends View> e : tiles.entrySet()) {
            Rect r = in(frame, e.getValue());
            if (r != null) out.put(e.getKey(), r);
        }
        return out;
    }

    /** After the next layout: each cover that was in from flies from there to where it is now */
    static void run(FrameLayout frame, Map<String, Rect> from, Map<String, ? extends View> tiles, Map<String, Bitmap> icons, float radiusPx) {
        if (frame == null || from == null || from.isEmpty() || !Motion.on()) return;
        ViewTreeObserver vto = frame.getViewTreeObserver();
        vto.addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override public boolean onPreDraw() {
                if (vto.isAlive()) vto.removeOnPreDrawListener(this);
                Rect sight = new Rect(0, 0, frame.getWidth(), frame.getHeight());
                int n = 0;
                for (Map.Entry<String, ? extends View> e : tiles.entrySet()) {
                    Rect old = from.get(e.getKey()), now = in(frame, e.getValue());
                    Bitmap bm = icons.get(e.getKey());
                    if (old == null || now == null || bm == null || old.equals(now)) continue;
                    if (!Rect.intersects(old, sight) && !Rect.intersects(now, sight)) continue;
                    if (n++ >= MAX) break;
                    fly(frame, e.getValue(), bm, old, now, radiusPx);
                }
                return true;
            }
        });
    }

    private static void fly(android.view.ViewGroup frame, View tile, Bitmap bm, Rect old, Rect now, float radius) {
        Cover d = new Cover(bm, radius);
        d.setBounds(old);
        frame.getOverlay().add(d);
        tile.setAlpha(0f);
        ValueAnimator x = ValueAnimator.ofFloat(0f, 1f);
        x.setDuration(MS);
        x.setInterpolator(Motion.OUT);
        x.addUpdateListener(v -> {
            float f = (float) v.getAnimatedValue();
            d.setBounds(Math.round(old.left + (now.left - old.left) * f), Math.round(old.top + (now.top - old.top) * f),
                    Math.round(old.right + (now.right - old.right) * f), Math.round(old.bottom + (now.bottom - old.bottom) * f));
        });
        x.addListener(new android.animation.AnimatorListenerAdapter() {
            @Override public void onAnimationEnd(android.animation.Animator an) { frame.getOverlay().remove(d); tile.setAlpha(1f); }
            @Override public void onAnimationCancel(android.animation.Animator an) { frame.getOverlay().remove(d); tile.setAlpha(1f); }
        });
        tile.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {   // drawn again meanwhile: the copy goes with it
            @Override public void onViewAttachedToWindow(View v) { }
            @Override public void onViewDetachedFromWindow(View v) { x.cancel(); }
        });
        x.start();
    }

    /**
     * A game's page opens from its cover: a copy of the cover flies from where it was on Home (from, in the window) to the page's own cover once that is
     * laid out, which waits hidden meanwhile (the page's cover carries the tag GamePage.COVER_TAG)
     */
    static void toPage(android.view.ViewGroup decor, Rect from, Bitmap bm, float radiusPx) {
        if (decor == null || from == null || bm == null || !Motion.on()) return;
        View target = decor.findViewWithTag(GamePage.COVER_TAG);
        if (target == null) return;
        target.setAlpha(0f);
        boolean[] flew = {false};
        target.postDelayed(() -> { if (!flew[0]) target.setAlpha(1f); }, 700);   // a cover that never lays out (an area opened straight away) still shows
        ViewTreeObserver vto = target.getViewTreeObserver();
        vto.addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override public boolean onPreDraw() {
                if (target.getWidth() == 0) return true;
                if (vto.isAlive()) vto.removeOnPreDrawListener(this);
                Rect now = in(decor, target);
                int[] d = new int[2];
                decor.getLocationInWindow(d);
                Rect old = new Rect(from);
                old.offset(-d[0], -d[1]);
                flew[0] = true;
                if (now == null) { target.setAlpha(1f); return true; }
                fly(decor, target, bm, old, now, radiusPx);
                return true;
            }
        });
    }

    /** Where a view is in the window, null when it is not laid out */
    static Rect inWindow(View v) {
        if (v == null || !v.isAttachedToWindow() || v.getWidth() == 0) return null;
        int[] p = new int[2];
        v.getLocationInWindow(p);
        return new Rect(p[0], p[1], p[0] + v.getWidth(), p[1] + v.getHeight());
    }

    /** A view's rectangle in the frame, null when it is not laid out or not in the frame */
    private static Rect in(android.view.ViewGroup frame, View v) {
        if (v == null || !v.isAttachedToWindow() || v.getWidth() == 0) return null;
        int[] f = new int[2], p = new int[2];
        frame.getLocationInWindow(f);
        v.getLocationInWindow(p);
        int l = p[0] - f[0], t = p[1] - f[1];
        return new Rect(l, t, l + v.getWidth(), t + v.getHeight());
    }

    /** A cover's picture with its round corners, drawn at whatever bounds it has */
    private static final class Cover extends Drawable {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
        private final Bitmap bm;
        private final float radius;
        private final Matrix m = new Matrix();
        private final RectF r = new RectF();

        Cover(Bitmap bm, float radius) {
            this.bm = bm;
            this.radius = radius;
            paint.setShader(new BitmapShader(bm, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP));
        }

        @Override public void draw(Canvas c) {
            Rect b = getBounds();
            if (b.isEmpty()) return;
            float s = Math.max(b.width() / (float) bm.getWidth(), b.height() / (float) bm.getHeight());   // as the tile: the picture fills the square
            m.setScale(s, s);
            m.postTranslate(b.left + (b.width() - bm.getWidth() * s) / 2f, b.top + (b.height() - bm.getHeight() * s) / 2f);
            paint.getShader().setLocalMatrix(m);
            r.set(b);
            float rad = Math.min(radius, Math.min(b.width(), b.height()) / 2f);
            c.drawRoundRect(r, rad, rad, paint);
        }

        @Override public void setAlpha(int alpha) { paint.setAlpha(alpha); invalidateSelf(); }
        @Override public void setColorFilter(ColorFilter cf) { paint.setColorFilter(cf); invalidateSelf(); }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }
}
