package dev.peanuts.ui;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorFilter;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.drawable.Drawable;
import android.view.View;
import android.view.animation.AnimationUtils;
import android.widget.CompoundButton;
import android.widget.Switch;

import dev.peanuts.app.R;

/**
 * The switch of the frosted and glass looks (PeanutsParts.Switch names these two in drawable/pn_parts_switch_track.xml and _thumb.xml). The track draws
 * the whole switch: a capsule that fills with the theme's green as the thumb crosses it, and the thumb, a white pill that slides on a spring (it passes
 * its place a little and settles), stretches while it moves and, while a finger holds it, grows into a lens of clear glass with a lit rim that lets the
 * track show through. The platform's Switch still measures, moves (a tap, a drag) and announces it; its thumb drawable is an empty space of the thumb's
 * size. Under reduced motion the thumb is where the switch puts it and does not grow.
 */
public final class GlassSwitch {
    private GlassSwitch() {}

    /** The thumb's room, as Switch measures it: the track is two of them wide at least, and as tall as one */
    static final float ROOM_W = 28f, HEIGHT = 34f;
    /** The visible capsule, the pill at rest and the pill held (dp) */
    static final float TRACK_W = 60f, TRACK_H = 28f, PILL_W = 38f, PILL_H = 22f, HELD_W = 48f, HELD_H = 32f, INSET = 3f;

    /** The empty thumb: only its size counts */
    public static final class Thumb extends Drawable {
        private int w = -1, h = -1;

        @Override public void inflate(android.content.res.Resources r, org.xmlpull.v1.XmlPullParser p, android.util.AttributeSet a, android.content.res.Resources.Theme t)
                throws org.xmlpull.v1.XmlPullParserException, java.io.IOException {
            super.inflate(r, p, a, t);
            float d = r.getDisplayMetrics().density;
            w = Math.round(ROOM_W * d);
            h = Math.round(HEIGHT * d);
        }

        @Override public int getIntrinsicWidth() { return w; }
        @Override public int getIntrinsicHeight() { return h; }
        @Override public void draw(Canvas c) {}
        @Override public void setAlpha(int alpha) {}
        @Override public void setColorFilter(ColorFilter cf) {}
        @Override public int getOpacity() { return PixelFormat.TRANSPARENT; }
    }

    /** The track: the whole switch */
    public static final class Track extends Drawable {
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), line = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF r = new RectF(), t = new RectF(), s = new RectF();
        private float d = 1, alpha = 1;
        private int w = -1, h = -1;
        // the thumb's place (0 off .. 1 on) and how far it is held (0 .. 1), each a spring: value, speed, and the time of the last step
        private float pos = Float.NaN, vel, held, heldVel;
        private boolean pressed, enabled = true;
        private long lastMs;

        @Override public void inflate(android.content.res.Resources res, org.xmlpull.v1.XmlPullParser p, android.util.AttributeSet a, android.content.res.Resources.Theme t)
                throws org.xmlpull.v1.XmlPullParserException, java.io.IOException {
            super.inflate(res, p, a, t);
            d = res.getDisplayMetrics().density;
            w = Math.round(TRACK_W * d);
            h = Math.round(HEIGHT * d);
            line.setStyle(Paint.Style.STROKE);
        }

        @Override public int getIntrinsicWidth() { return w; }
        @Override public int getIntrinsicHeight() { return h; }
        @Override public boolean isStateful() { return true; }

        @Override protected boolean onStateChange(int[] state) {
            boolean p = false, e = false;
            for (int s : state) { if (s == android.R.attr.state_pressed) p = true; else if (s == android.R.attr.state_enabled) e = true; }
            boolean changed = p != pressed || e != enabled;
            pressed = p;
            enabled = e;
            if (changed) invalidateSelf();
            return changed;
        }

        /** Where the platform puts the thumb now, 0 .. 1: the empty thumb's place along the track */
        private float target(View v) {
            if (v instanceof Switch) {
                Drawable t = ((Switch) v).getThumbDrawable();
                Rect b = getBounds(), tb = t == null ? null : t.getBounds();
                if (tb != null && b.width() > tb.width() && !tb.isEmpty()) return Math.max(0f, Math.min(1f, (tb.left - b.left) / (float) (b.width() - tb.width())));
            }
            return v instanceof CompoundButton && ((CompoundButton) v).isChecked() ? 1f : 0f;
        }

        @Override public void draw(Canvas c) {
            Object cb = getCallback();
            View v = cb instanceof View ? (View) cb : null;
            if (v == null) return;
            Context ctx = v.getContext();
            float goal = target(v), heldGoal = pressed && enabled ? 1f : 0f;
            long now = AnimationUtils.currentAnimationTimeMillis();
            boolean still = !Motion.on();
            if (Float.isNaN(pos) || still) { pos = goal; vel = 0; held = still ? 0f : heldGoal; heldVel = 0; }
            else {
                float dt = Math.min(0.032f, Math.max(0.001f, (now - lastMs) / 1000f));
                // a spring that passes its place by about 8 % and settles in half a second; the hold a stiffer one
                vel += (380f * (goal - pos) - 24f * vel) * dt;
                pos += vel * dt;
                heldVel += (520f * (heldGoal - held) - 34f * heldVel) * dt;
                held += heldVel * dt;
            }
            lastMs = now;
            Rect b = getBounds();
            float cx = b.exactCenterX(), cy = b.exactCenterY();
            float tw = Math.min(b.width(), TRACK_W * d), th = TRACK_H * d;
            r.set(cx - tw / 2, cy - th / 2, cx + tw / 2, cy + th / 2);
            float on = Math.max(0f, Math.min(1f, pos));
            int text = ctx.getColor(R.color.bn_text), leaf = ctx.getColor(R.color.bn_leaf);
            int off = (text & 0x00FFFFFF) | (0x38 << 24);
            fill.setShader(null);
            fill.setColor(blend(off, leaf, on));
            fill.setAlpha(Math.round(Color.alpha(fill.getColor()) * alpha * (enabled ? 1f : 0.45f)));
            c.drawRoundRect(r, th / 2, th / 2, fill);
            line.setStrokeWidth(Math.max(1f, d * 0.75f));
            line.setColor((text & 0x00FFFFFF) | (0x1F << 24));
            c.drawRoundRect(r, th / 2, th / 2, line);

            // the thumb: a pill at rest, wider while it moves (the faster, the wider), larger and clear while held
            float speed = Math.min(1f, Math.abs(vel) / 9f), h0 = Math.max(0f, Math.min(1f, held));
            float pw = (PILL_W + (HELD_W - PILL_W) * h0 + 9f * speed) * d, ph = (PILL_H + (HELD_H - PILL_H) * h0 - 2f * speed) * d;
            float left = r.left + INSET * d + PILL_W * d / 2, right = r.right - INSET * d - PILL_W * d / 2;
            float x = left + (right - left) * pos;
            x = Math.max(r.left + INSET * d + pw / 2, Math.min(r.right - INSET * d - pw / 2, x));   // held or stretched at an end, it grows toward the middle, inside the track
            t.set(x - pw / 2, cy - ph / 2, x + pw / 2, cy + ph / 2);
            float a = alpha * (enabled ? 1f : 0.6f);
            // its shadow, fading as it turns to glass
            fill.setShader(null);
            fill.setColor(Color.argb(Math.round(0x40 * (1 - h0) * a), 0, 0, 0));
            s.set(t.left, t.top + d, t.right, t.bottom + 2 * d);
            c.drawRoundRect(s, ph / 2, ph / 2, fill);
            // the body: white, then clear as it is held
            int top = Color.argb(Math.round((255 - 205 * h0) * a), 255, 255, 255), bottom = Color.argb(Math.round((255 - 225 * h0) * a), 240, 243, 248);
            fill.setColor(Color.WHITE);   // a gradient is multiplied by the paint's own alpha: opaque, so the gradient's alpha is the one that counts
            fill.setShader(new LinearGradient(0, t.top, 0, t.bottom, top, bottom, Shader.TileMode.CLAMP));
            c.drawRoundRect(t, ph / 2, ph / 2, fill);
            fill.setShader(null);
            if (h0 > 0.01f) {   // the lens: a rim lit from above, a bright line along its top, a little shade along its bottom
                line.setStrokeWidth(1.4f * d);
                line.setColor(Color.WHITE);
                line.setShader(new LinearGradient(0, t.top, 0, t.bottom, Color.argb(Math.round(235 * h0 * a), 255, 255, 255), Color.argb(Math.round(90 * h0 * a), 255, 255, 255), Shader.TileMode.CLAMP));
                c.drawRoundRect(t, ph / 2, ph / 2, line);
                line.setShader(null);
                fill.setColor(Color.argb(Math.round(150 * h0 * a), 255, 255, 255));
                float hy = t.top + ph * 0.18f;
                s.set(t.left + ph * 0.45f, hy, t.right - ph * 0.45f, hy + 1.6f * d);
                c.drawRoundRect(s, d, d, fill);
                fill.setColor(Color.argb(Math.round(46 * h0 * a), 0, 0, 0));
                s.set(t.left + ph * 0.4f, t.bottom - ph * 0.22f, t.right - ph * 0.4f, t.bottom - ph * 0.22f + 1.4f * d);
                c.drawRoundRect(s, d, d, fill);
            } else {   // at rest: a hairline so the white pill keeps its edge on a light track
                line.setStrokeWidth(Math.max(1f, d * 0.6f));
                line.setColor(Color.argb(Math.round(0x22 * a), 0, 0, 0));
                c.drawRoundRect(t, ph / 2, ph / 2, line);
            }
            boolean moving = !still && (Math.abs(goal - pos) > 0.002f || Math.abs(vel) > 0.02f || Math.abs(heldGoal - held) > 0.004f || Math.abs(heldVel) > 0.02f);
            if (moving) invalidateSelf();
            else { pos = goal; vel = 0; held = heldGoal; heldVel = 0; }
        }

        private static int blend(int a, int b, float f) {
            return Color.argb(Math.round(Color.alpha(a) + (Color.alpha(b) - Color.alpha(a)) * f), Math.round(Color.red(a) + (Color.red(b) - Color.red(a)) * f),
                    Math.round(Color.green(a) + (Color.green(b) - Color.green(a)) * f), Math.round(Color.blue(a) + (Color.blue(b) - Color.blue(a)) * f));
        }

        @Override public void setAlpha(int a) { alpha = a / 255f; invalidateSelf(); }
        @Override public void setColorFilter(ColorFilter cf) { fill.setColorFilter(cf); line.setColorFilter(cf); }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }
}
