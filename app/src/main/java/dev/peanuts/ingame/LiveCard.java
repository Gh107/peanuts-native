package dev.peanuts.ingame;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.Locale;

/** How the game runs now, over Performance's rows: the frame rate, the last frames' times as a line, the power and the heat. Reads only while it is in sight */
public final class LiveCard extends LinearLayout {
    private static final long EVERY_MS = 250;
    private final TextView fps, right;
    private final Line line;
    private final Runnable tick = this::tick;
    private int shown = -1;
    private boolean visible;

    public LiveCard(Context c) {
        super(c);
        setOrientation(HORIZONTAL);
        setGravity(Gravity.CENTER_VERTICAL);
        setPadding(Look.dp(c, 14), Look.dp(c, 10), Look.dp(c, 14), Look.dp(c, 10));
        LinearLayout left = new LinearLayout(c);
        left.setOrientation(VERTICAL);
        fps = Pop.text(c, "-", 32, Look.YELLOW);
        fps.setTypeface(Typeface.DEFAULT_BOLD);
        fps.setIncludeFontPadding(false);
        fps.setFontFeatureSettings("tnum");
        fps.setMinWidth(Look.dp(c, 62));
        left.addView(fps);
        left.addView(Pop.text(c, "fps now", 12, Look.QUIET));
        addView(left);
        line = new Line(c);
        LayoutParams ll = new LayoutParams(0, Look.dp(c, 40), 1);
        ll.leftMargin = ll.rightMargin = Look.dp(c, 12);
        addView(line, ll);
        right = Pop.text(c, "", 14, Look.TEXT);
        right.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        right.setGravity(Gravity.END);
        right.setMinWidth(Look.dp(c, 60));   // "9.9 W" and "10.1 W" leave the line its width
        right.setLineSpacing(Look.dp(c, 4), 1);
        right.setFontFeatureSettings("tnum");
        addView(right, new LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
    }

    @Override public void onVisibilityAggregated(boolean isVisible) {
        super.onVisibilityAggregated(isVisible);
        visible = isVisible;
        removeCallbacks(tick);
        if (isVisible) { post(tick); line.invalidate(); }
    }

    private void tick() {
        removeCallbacks(tick);
        if (!visible) return;
        float f = Session.fps(), w = Session.watts();
        int goal = Float.isNaN(f) ? -1 : Math.round(f);
        if (goal < 0) fps.setText("-");
        else {   // a large change counts there, a small one is just the new number
            int d = goal - shown;
            shown = shown < 0 || Math.abs(d) < 3 || !Bars.moves(getContext()) ? goal : shown + Math.round(d * 0.6f);
            fps.setText(String.valueOf(shown));
        }
        int soc = Session.soc();
        int state = Session.batteryState();
        String power = state == dev.peanuts.ui.GameStats.CHARGING ? "Charging"
                : state == dev.peanuts.ui.GameStats.DIRECT_POWER ? "Direct Power \uD83D\uDD0C"
                : state == dev.peanuts.ui.GameStats.FULL ? "Full"
                : Float.isNaN(w) ? "" : String.format(Locale.ROOT, "%.1f W", w), heat = soc == dev.peanuts.overlay.SocTemp.NONE ? "" : soc + " °C";
        right.setText(power.isEmpty() ? heat : heat.isEmpty() ? power : power + "\n" + heat);
        right.setTextColor(soc != dev.peanuts.overlay.SocTemp.NONE && soc >= dev.peanuts.overlay.SocTemp.HOT ? Look.BAD : Look.TEXT);
        if (!Bars.moves(getContext())) line.invalidate();   // else it runs by itself
        postDelayed(tick, EVERY_MS);
    }

    /** The newest frames' times over two seconds, the newest at the right; it runs on evenly between two frames and fades out to the left */
    private static final class Line extends View {
        private static final float SPAN = 2000;   // ms
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private float[] ms = new float[240], was = new float[240];
        private final float[] pts = new float[4 * 240];
        private int n;
        private double end, at;   // ms: the newest frame's moment, the right edge's
        private long last;
        private float hi;

        Line(Context c) {
            super(c);
            p.setStrokeWidth(Look.dp(c, 1.6f));
            p.setStrokeCap(Paint.Cap.ROUND);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        private void read() {
            float[] t = was;
            was = ms;
            ms = t;
            int before = n;
            try { n = dev.peanuts.Bridge.frameTimes(ms); } catch (UnsatisfiedLinkError e) { n = 0; }
            for (int i = n - FrameTimes.fresh(was, before, ms, n); i < n; i++) end += ms[i];
        }

        @Override protected void onSizeChanged(int w, int h, int ow, int oh) { p.setShader(new LinearGradient(0, 0, w * 0.3f, 0, Look.YELLOW & 0xFFFFFF, Look.YELLOW, Shader.TileMode.CLAMP)); }

        @Override protected void onDraw(Canvas c) {
            boolean moves = Bars.moves(getContext());
            long now = System.nanoTime();
            float dt = last == 0 ? 0 : Math.min(100, (now - last) / 1e6f);
            last = now;
            read();
            at = moves ? FrameTimes.head(at, end, dt) : end;
            int w = getWidth(), h = getHeight(), k = 0;
            float most = 0, sum = 0;
            double t = end;
            for (int i = n - 1; i >= 0 && at - t < SPAN; i--) { most = Math.max(most, ms[i]); sum += ms[i]; k++; t -= ms[i]; }
            if (k > 1) {
                float goal = Math.max(2 * sum / k, Math.min(3 * sum / k, most));   // even frames lie in the middle; a long one goes up, a very long one does not press the others flat
                hi = hi == 0 || !moves ? goal : hi + (goal - hi) * Math.min(1, dt / 200);
                float pad = p.getStrokeWidth(), px = 0, py = 0;
                t = end;
                for (int i = 0; i < k; i++) {
                    float v = ms[n - 1 - i], x = (float) (w - (at - t) * w / SPAN), y = Math.max(pad, h - pad - (h - 2 * pad) * v / hi);
                    if (i > 0) { int o = 4 * (i - 1); pts[o] = px; pts[o + 1] = py; pts[o + 2] = x; pts[o + 3] = y; }
                    px = x;
                    py = y;
                    t -= v;
                }
                c.drawLines(pts, 0, 4 * (k - 1), p);
            }
            if (moves && isShown()) postInvalidateDelayed(12);   // each picture of a 60 Hz screen, every second one of a 120 Hz screen
        }
    }
}
