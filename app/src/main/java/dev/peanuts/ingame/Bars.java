package dev.peanuts.ingame;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.Shader;
import android.graphics.SweepGradient;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.view.View;

import java.util.function.IntConsumer;

/**
 * The moving parts of the in-game menu's rows ({@link Row}): a switch, a short choice on one track and a slider, with notches or without. They draw themselves, take
 * a finger, and are no focus stops: the row has the controller's focus and tells them what to do. Under Reduced motion they jump to their new place.
 */
public final class Bars {
    private Bars() {}

    /** Whether the menus move: the system's animations are on and Reduced motion (Menu settings, Settings › App › Feel) is off. Fades stay */
    public static boolean moves(Context c) { return android.animation.ValueAnimator.areAnimatorsEnabled() && !dev.peanuts.PeanutsPrefs.motionReduced(c); }

    static final int TRACK = 0xFF5F6368, DARK = 0xFF1B1C1F, OFF = 0xFF3F4145, DOT = 0xFF8E9196, HOT = 0xFFFF9E3D;

    /** A value that moves to its goal; the view draws at each step */
    static final class Glide {
        final View v;
        float at;
        private ValueAnimator a;
        Glide(View v) { this.v = v; }

        void to(float goal, int ms, boolean spring) {
            if (a != null) a.cancel();
            if (!v.isLaidOut() || !moves(v.getContext())) { at = goal; v.invalidate(); return; }
            a = ValueAnimator.ofFloat(at, goal);
            a.setDuration(ms);
            a.setInterpolator(spring ? Look.SPRING : Look.OUT);
            a.addUpdateListener(x -> { at = (float) x.getAnimatedValue(); v.invalidate(); });
            a.start();
        }
    }

    static int mix(int a, int b, float t) {
        t = Math.max(0, Math.min(1, t));
        int r = 0;
        for (int s = 0; s < 32; s += 8) r |= Math.round((a >>> s & 0xFF) + ((b >>> s & 0xFF) - (a >>> s & 0xFF)) * t) << s;
        return r;
    }

    /** A switch, 40 x 22 dp */
    static final class Toggle extends View {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Glide knob = new Glide(this);
        private final float dp;

        Toggle(Context c, boolean on) { super(c); dp = c.getResources().getDisplayMetrics().density; knob.at = on ? 1 : 0; setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO); }

        void set(boolean on) { knob.to(on ? 1 : 0, 240, true); }

        @Override protected void onMeasure(int w, int h) { setMeasuredDimension(Math.round(40 * dp), Math.round(22 * dp)); }

        @Override protected void onDraw(Canvas c) {
            p.setColor(mix(TRACK, 0xFF8C7634, knob.at));
            c.drawRoundRect(0, 0, 40 * dp, 22 * dp, 11 * dp, 11 * dp, p);
            p.setColor(mix(0xFFD0D3D8, Look.YELLOW, knob.at));
            c.drawCircle((11 + 18 * knob.at) * dp, 11 * dp, 9 * dp, p);
        }
    }

    /** A short choice on one track: the chosen part a peanut-brown block that slides to the next one */
    static final class Seg extends View {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Glide block = new Glide(this);
        private final String[] names;
        private final float dp, high;
        private float part;
        private boolean wide;   // as wide as its place, for a line of its own
        private final IntConsumer pick;
        private int at;

        Seg(Context c, String[] names, int at, float text, float maxPart, IntConsumer pick) {
            super(c);
            this.names = names; this.at = at; this.pick = pick;
            dp = c.getResources().getDisplayMetrics().density;
            p.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            p.setTextAlign(Paint.Align.CENTER);
            p.setTextSize(13 * text * c.getResources().getDisplayMetrics().scaledDensity);
            float w = 0;
            for (String s : names) w = Math.max(w, p.measureText(s));
            float want = Math.max(46 * dp, w + 16 * dp);
            if (want > maxPart) p.setTextSize(p.getTextSize() * Math.max(0.7f, (maxPart - 8 * dp) / w));   // three long words at the large text size still fit the row
            part = Math.min(want, maxPart);
            high = Math.max(34 * dp, p.getTextSize() * 2.2f);
            block.at = at;
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        /** The room it takes beside a name */
        float room() { return part * names.length + 6 * dp; }
        void wide() { wide = true; }

        void set(int i) { if (at < 0) block.at = i; at = i; block.to(i, 200, false); }   // the first pick comes up in place

        @Override protected void onMeasure(int w, int h) {
            if (wide) part = (MeasureSpec.getSize(w) - 6 * dp) / names.length;
            setMeasuredDimension(Math.round(part * names.length + 6 * dp), Math.round(high + 6 * dp));
        }

        @Override protected void onDraw(Canvas c) {
            p.setColor(DARK);
            c.drawRoundRect(0, 0, getWidth(), getHeight(), 11 * dp, 11 * dp, p);
            p.setColor(Look.PEANUT);
            float x = 3 * dp + block.at * part;
            if (at >= 0) c.drawRoundRect(x, 3 * dp, x + part, 3 * dp + high, 9 * dp, 9 * dp, p);
            float base = getHeight() / 2f - (p.ascent() + p.descent()) / 2;
            for (int i = 0; i < names.length; i++) {
                p.setColor(at < 0 ? Look.QUIET : mix(0xFFFFF1D2, Look.QUIET, Math.abs(block.at - i)));
                c.drawText(names[i], 3 * dp + (i + 0.5f) * part, base, p);
            }
        }

        @Override public boolean onTouchEvent(MotionEvent e) {
            if (!isEnabled()) return false;
            if (e.getActionMasked() == MotionEvent.ACTION_UP) {
                int i = Math.max(0, Math.min(names.length - 1, (int) ((e.getX() - 3 * dp) / part)));
                if (i != at) pick.accept(i);
            }
            return true;
        }
    }

    /**
     * A slider. With names it has a notch for each, the name under it ("" for none); without, it runs over 0..steps. Two extras: own, the game decides (the thumb is the
     * game's own, breathing, at the rate the game picks), and hot, the strongest setting: the track flows, the thumb glows and throws sparks when it gets there.
     */
    static final class Notch extends View {
        private static final int[] FLOW = {Look.YELLOW, HOT, 0xFFFFF1D2, Look.YELLOW};
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG), glow = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Glide thumb = new Glide(this);
        private final Matrix m = new Matrix();
        private final String[] names;   // null: no notches
        private final int steps;
        private final float dp;
        private final IntConsumer pick;   // a finger's choice
        private boolean[] can;
        private int at;
        private boolean own, hot;
        private long hotAt;
        private Drawable game;
        private Shader flow, sweep, halo;
        private float downX, downY;
        private boolean dragging;

        Notch(Context c, String[] names, int steps, int at, float text, IntConsumer pick) {
            super(c);
            this.names = names; this.steps = Math.max(1, steps); this.at = at; this.pick = pick;
            dp = c.getResources().getDisplayMetrics().density;
            can = new boolean[this.steps + 1];
            java.util.Arrays.fill(can, true);
            thumb.at = at;
            p.setTextAlign(Paint.Align.CENTER);
            p.setTextSize(12 * text * c.getResources().getDisplayMetrics().scaledDensity);
            glow.setAlpha(0);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        int at() { return at; }
        int steps() { return steps; }
        boolean[] can() { return can; }
        void can(boolean[] c) { can = c; invalidate(); }
        void set(int i) { if (i == at) return; at = i; thumb.to(i, dragging && names == null ? 0 : 240, names != null); }
        void own(boolean on) { if (own != on) { own = on; if (on && game == null) game = Look.icon(getContext(), "game", Look.Ink.MENU); invalidate(); } }
        void hot(boolean on) { if (hot != on) { hot = on; hotAt = SystemClock.uptimeMillis(); invalidate(); } }

        private float inset() { return names == null ? 11 * dp : getWidth() / (2f * names.length); }
        private float x(float i) { float in = inset(); return in + (getWidth() - 2 * in) * i / steps; }

        @Override protected void onMeasure(int w, int h) {
            setMeasuredDimension(MeasureSpec.getSize(w), Math.round((names == null ? 30 * dp : 30 * dp + 1.35f * p.getTextSize())));
        }

        @Override protected void onSizeChanged(int w, int h, int ow, int oh) {
            flow = new LinearGradient(0, 0, 120 * dp, 0, FLOW, null, Shader.TileMode.REPEAT);
            sweep = new SweepGradient(0, 0, new int[] {0x00FF9E3D, HOT, 0xFFFFF1D2, 0x00FF9E3D}, new float[] {0, 0.45f, 0.62f, 1});
            halo = new RadialGradient(0, 0, 20 * dp, new int[] {0xB0FFAA3C, 0x30FFAA3C, 0x00FFAA3C}, new float[] {0.35f, 0.7f, 1}, Shader.TileMode.CLAMP);
        }

        @Override protected void onDraw(Canvas c) {
            long now = SystemClock.uptimeMillis();
            boolean moves = moves(getContext());
            float y = 14 * dp, tx = x(thumb.at), a = isEnabled() ? 1 : 0.45f;
            p.setStyle(Paint.Style.FILL);
            p.setShader(null);
            p.setColor(TRACK);
            c.drawRoundRect(x(0) - 2 * dp, y - 2 * dp, x(steps) + 2 * dp, y + 2 * dp, 2 * dp, 2 * dp, p);
            if (hot) {   // the played part flows
                m.setTranslate(moves ? -(now % 2400) / 2400f * 120 * dp : 0, 0);
                flow.setLocalMatrix(m);
                p.setColor(0xFFFFFFFF);
                p.setShader(flow);
            } else p.setColor(own ? 0xFF8C7634 : Look.YELLOW);
            c.drawRoundRect(x(0) - 2 * dp, y - 2 * dp, tx, y + 2 * dp, 2 * dp, 2 * dp, p);
            p.setShader(null);
            if (names != null) for (int i = 0; i <= steps; i++) {
                p.setColor(!can[i] ? OFF : i <= thumb.at + 0.01f ? (own ? 0xFFB79B45 : Look.YELLOW) : DOT);
                c.drawCircle(x(i), y, 4 * dp, p);
            }
            c.save();
            c.translate(tx, y);
            if (hot) {
                glow.setShader(halo);
                glow.setAlpha(255);
                c.drawCircle(0, 0, 20 * dp, glow);
                c.save();
                c.rotate(moves ? (now % 3200) / 3200f * 360 : 30);
                glow.setShader(sweep);
                c.drawCircle(0, 0, 14 * dp, glow);
                c.restore();
                float t = (now - hotAt) / 700f;
                if (moves && t < 1) {   // sparks, once, as it gets there
                    float e = 1 - (1 - t) * (1 - t), r = (8 + 18 * e) * dp;
                    for (int i = 0; i < 10; i++) {
                        double w = Math.toRadians(i * 36 + 12);
                        p.setColor(((int) (255 * (1 - t)) << 24) | (i % 2 == 0 ? HOT : 0xFFFFF1D2) & 0xFFFFFF);
                        c.drawCircle((float) Math.cos(w) * r, (float) Math.sin(w) * r, 2 * dp * (1 - 0.8f * t), p);
                    }
                }
            }
            if (own && moves) {   // the game's own rate: a ring that breathes
                float t = (now % 2200) / 2200f;
                p.setStyle(Paint.Style.STROKE);
                p.setStrokeWidth(2 * dp);
                p.setColor(((int) (255 * (1 - t)) << 24) | Look.YELLOW & 0xFFFFFF);
                c.drawCircle(0, 0, (12 + 8 * t) * dp, p);
                p.setStyle(Paint.Style.FILL);
            }
            float r = (own ? 12 : hot ? 11 : names == null ? 9 : 10) * dp * (dragging ? 1.12f : 1);
            p.setColor(0x50000000);
            c.drawCircle(0, 1.5f * dp, r + 0.5f * dp, p);
            p.setColor(own ? 0xFF2A1D0C : mix(TRACK, Look.YELLOW, a));
            c.drawCircle(0, 0, r, p);
            if (own) {
                p.setStyle(Paint.Style.STROKE);
                p.setStrokeWidth(1.5f * dp);
                p.setColor(Look.YELLOW);
                c.drawCircle(0, 0, r - 0.75f * dp, p);
                p.setStyle(Paint.Style.FILL);
                if (game != null) { int g = Math.round(8 * dp); game.setBounds(-g, -g, g, g); game.draw(c); }
            }
            c.restore();
            if (names != null) {
                float base = 28 * dp - p.ascent();
                for (int i = 0; i <= steps; i++) {
                    if (names[i].isEmpty()) continue;
                    float n = Math.max(0, 1 - Math.abs(thumb.at - i));
                    p.setColor(can[i] ? mix(Look.QUIET, 0xFFFFFFFF, n) : 0xFF85888D);
                    p.setTypeface(n > 0.5f ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
                    float w = p.measureText(names[i]), cx = Math.max(w / 2, Math.min(getWidth() - w / 2, x(i)));   // a long name at an end stays inside
                    c.drawText(names[i], cx, base, p);
                }
            }
            if (moves && (hot || own) && isShown()) postInvalidateDelayed(33);   // about 30 a second: a menu effect takes no frame from the game
        }

        @Override public boolean onTouchEvent(MotionEvent e) {
            if (!isEnabled()) return false;
            switch (e.getActionMasked()) {
                case MotionEvent.ACTION_DOWN: downX = e.getX(); downY = e.getY(); return true;
                case MotionEvent.ACTION_MOVE:
                    if (!dragging && Math.abs(e.getX() - downX) > 6 * dp && Math.abs(e.getX() - downX) > Math.abs(e.getY() - downY)) {   // sideways: the slider's, not the list's scrolling
                        dragging = true;
                        getParent().requestDisallowInterceptTouchEvent(true);
                    }
                    if (dragging) to(e.getX());
                    return true;
                case MotionEvent.ACTION_UP:
                    if (!dragging) to(e.getX());
                    // falls through
                default: dragging = false; invalidate(); return true;
            }
        }

        private void to(float px) {
            float in = inset();
            int i = Notches.nearest(can, (px - in) / Math.max(1, getWidth() - 2 * in));
            if (i >= 0 && (i != at || own)) pick.accept(i);
        }
    }
}
