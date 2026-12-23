package dev.peanuts.ingame;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.view.View;

import java.util.Locale;

/** The session's frame rate as one line over a soft fill, with a mark at a clear dip: in the Session report (a view) and on the session card ({@link #draw}) */
final class FpsLine extends View {
    private float[] v = new float[0];
    private long playedMs;

    FpsLine(Context c) { super(c); setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO); }

    void set(float[] values, long playedMs) { v = known(values); this.playedMs = playedMs; invalidate(); }

    /** The measured rates alone: the first seconds, and a pause, have none, and a game that starts rushes through a few empty frames (hundreds a second) */
    static float[] known(float[] v) {
        float[] sorted = v.clone();
        java.util.Arrays.sort(sorted);   // NaN last
        int n = 0;
        while (n < sorted.length && !Float.isNaN(sorted[n])) n++;
        float most = n == 0 ? 0 : 2.5f * sorted[n / 2];
        float[] out = new float[n];
        int k = 0;
        for (float f : v) if (f <= most) out[k++] = f;
        return java.util.Arrays.copyOf(out, k);
    }

    /** The scale's top: the usual rate at or above the highest one */
    static int top(float[] v) {
        float max = 0;
        for (float f : v) max = Math.max(max, f);
        for (int t : new int[] {30, 60, 90, 120}) if (max <= t + 3) return t;
        return Math.round(max);
    }

    @Override protected void onDraw(Canvas c) {
        float d = getResources().getDisplayMetrics().density, h = getHeight();
        draw(c, v, 0, 7 * d, getWidth() - 26 * d, h - 18 * d, d, 1f, Look.HAIRLINE, Look.QUIET);
        Paint p = text(11 * getResources().getDisplayMetrics().scaledDensity, Look.QUIET);
        float w = getWidth() - 26 * d, base = h - 3 * d;
        c.drawText("Start", 0, base, p);
        p.setTextAlign(Paint.Align.RIGHT);
        c.drawText("Now", w, base, p);
        int dip = dip(v);
        if (dip < 0) return;
        int min = (int) (playedMs * dip / Math.max(1, v.length - 1) / 60000);
        String s = Math.round(v[dip]) + " fps " + (min < 1 ? "in the first minute" : "after " + dev.peanuts.ui.GameStats.duration(min));
        float half = p.measureText(s) / 2, x = Math.max(44 * d + half, Math.min(w - 36 * d - half, w * dip / (v.length - 1)));
        if (x - half < 40 * d) return;   // a narrow menu: the mark alone
        p.setTextAlign(Paint.Align.CENTER);
        p.setColor(0xFFFFB870);
        c.drawText(s, x, base, p);
    }

    /** Where the rate fell clearly below the session's own average (the lowest point); -1: nowhere */
    static int dip(float[] v) {
        if (v.length < 20) return -1;
        float sum = 0;
        int low = 0;
        for (int i = 0; i < v.length; i++) { sum += v[i]; if (v[i] < v[low]) low = i; }
        return v[low] < 0.8f * sum / v.length ? low : -1;
    }

    static Paint text(float px, int color) {
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setTextSize(px);
        p.setColor(color);
        p.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        return p;
    }

    /** v over a scale from 0 (bottom) to its top rate (top); d: a dp in px; the scale's two numbers stand right of right */
    static void draw(Canvas c, float[] v, float left, float top, float right, float bottom, float d, float strong, int grid, int words) {
        int max = top(v);
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG), t = text(11 * d * strong, words);
        p.setColor(grid);
        p.setStrokeWidth(Math.max(1, d));
        t.setTextAlign(Paint.Align.RIGHT);
        for (int k = 2; k >= 1; k--) {
            float y = bottom - (bottom - top) * k / 2;
            c.drawLine(left, y, right, y, p);
            c.drawText(String.format(Locale.ROOT, "%d", max * k / 2), right + 25 * d * strong, y + 4 * d * strong, t);
        }
        if (v.length < 2) return;
        Path line = new Path();
        float px = left, py = bottom - (bottom - top) * Math.min(1, v[0] / max);
        line.moveTo(px, py);
        for (int i = 1; i < v.length; i++) {
            float x = left + (right - left) * i / (v.length - 1), y = bottom - (bottom - top) * Math.min(1.05f, v[i] / max), m = (px + x) / 2;
            line.cubicTo(m, py, m, y, x, y);
            px = x; py = y;
        }
        Path area = new Path(line);
        area.lineTo(right, bottom);
        area.lineTo(left, bottom);
        area.close();
        p.setShader(new LinearGradient(0, top, 0, bottom, strong > 1 ? 0x6BFFD54F : 0x57FFD54F, 0x00FFD54F, Shader.TileMode.CLAMP));
        p.setStyle(Paint.Style.FILL);
        c.drawPath(area, p);
        p.setShader(null);
        p.setColor(Look.YELLOW);
        p.setStyle(Paint.Style.STROKE);
        p.setStrokeWidth(2 * d * strong);
        p.setStrokeJoin(Paint.Join.ROUND);
        p.setStrokeCap(Paint.Cap.ROUND);
        c.drawPath(line, p);
        int dip = dip(v);
        if (dip < 0) return;
        float x = left + (right - left) * dip / (v.length - 1), y = bottom - (bottom - top) * Math.min(1.05f, v[dip] / max);
        p.setStyle(Paint.Style.FILL);
        p.setColor(0xFF17130C);
        c.drawCircle(x, y, 4 * d * strong, p);
        p.setStyle(Paint.Style.STROKE);
        p.setColor(0xFFFF9E3D);
        c.drawCircle(x, y, 4 * d * strong, p);
    }
}
