package dev.peanuts.overlay;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.text.style.ReplacementSpan;

/** Draws the frame-time trace over its placeholder text (FrameStats.placeholder): one point per char, as wide as {@code chars} monospace chars. */
final class HistogramSpan extends ReplacementSpan {
    /** A point on pace is green, a slow one yellow, a very slow one red; plain (the pill and the table): light grey and orange, as the pill's yellow means on pace. As rt-companion graph.rs paints them */
    private static final int[] COLORS = {0xFF4CAF50, 0xFFFFC107, 0xFFF44336};
    private static final int PLAIN = 0xFFBDBDBD;
    private final int chars, cols;
    private final boolean plain, solid;
    private final boolean columns = Hud.graphColumns();
    private final boolean first, last;   // the table's: its first or last line, which gets RowSpan's room above its bars or below them
    /** The table's: the room it adds under the graph when a row follows, in the table's ems */
    private static final float BELOW = 0.6f;
    private final float em, pad;   // the table's: its width and the room at each side in ems (RowSpan); 0 for the pill's, which is chars monospace chars wide

    HistogramSpan(int chars, boolean plain) { this.chars = chars; this.plain = plain; em = 0f; pad = 0f; cols = 0; solid = false; first = false; last = false; }
    /**
     * The table's: a row {@code em} wide whose points leave RowSpan's padding at each side, {@code cols} columns, a frame each, the newest on the right; solid, yellow on
     * pace (Bridge.graphSolid)
     */
    HistogramSpan(float em, float pad, int cols, boolean first, boolean last) {
        chars = 0; plain = true; solid = true; this.em = em; this.pad = pad; this.cols = cols; this.first = first; this.last = last;
    }

    private float width(Paint p) {
        if (em > 0f) return p.getTextSize() * em;
        Paint m = new Paint(p);
        m.setTypeface(Typeface.MONOSPACE);
        return m.measureText("0") * chars;
    }

    @Override public int getSize(Paint paint, CharSequence text, int start, int end, Paint.FontMetricsInt fm) {
        if (fm != null) {
            Paint.FontMetricsInt f = paint.getFontMetricsInt();
            float room = RowSpan.edge(paint.getTextSize() * pad / RowSpan.PAD);   // RowSpan's, at the table's text size (pad is RowSpan.PAD in this line's ems)
            fm.ascent = first ? Math.round(paint.ascent() + 1f - room) : f.ascent; fm.top = first ? fm.ascent : f.top;   // the graph's top and bottom, as draw puts them
            // below a row: more room than above it, whose empty top is the spikes' (the trace is halfway up on pace, full at twice the target), so the graph reads with
            // the fps above it and not with the row under it
            int below = Math.round(BELOW * paint.getTextSize() * pad / RowSpan.PAD);
            fm.descent = last ? Math.round(paint.descent() - 1f + room) : f.descent + below; fm.bottom = last ? fm.descent : f.bottom + below;
        }
        return Math.round(width(paint));
    }

    private float[] live;
    private int liveCount;
    private float liveTarget;
    private boolean following;

    void follow(android.widget.TextView view, android.text.Spanned text) {
        if (columns || following) return;
        following = true;
        int count = cols > 0 ? cols : text.getSpanEnd(this) - text.getSpanStart(this);
        live = new float[count];
        liveCount = 0;
        view.postOnAnimation(new Runnable() {
            final float[] samples = new float[count];
            long sequence = -1;
            @Override public void run() {
                if (!view.isShown() || view.getWindowVisibility() != android.view.View.VISIBLE || view.getText() != text) { following = false; return; }
                int n;
                try {
                    long next = dev.peanuts.Bridge.frameTimesSeq();
                    n = next == sequence ? 0 : dev.peanuts.Bridge.frameTimes(samples);
                    sequence = next;
                }
                catch (UnsatisfiedLinkError e) { following = false; return; }
                if (n >= 10 && (liveCount != n || !java.util.Arrays.equals(samples, live))) {
                    System.arraycopy(samples, 0, live, 0, n);
                    liveCount = n;
                    java.util.Arrays.sort(samples, 0, n);
                    liveTarget = (samples[(n - 1) / 2] + samples[n / 2]) / 2f;
                    view.invalidate();
                }
                view.postOnAnimation(this);
            }
        });
    }

    @Override public void draw(Canvas canvas, CharSequence text, int start, int end, float x, int top, int y, int bottom, Paint paint) {
        int n = liveCount > 0 ? liveCount : end - start;
        if (n <= 0) return;
        int all = cols > 0 ? cols : n;
        float side = pad * paint.getTextSize(), w = width(paint) - 2 * side, step = w / (columns ? all : Math.max(1, all - 1));
        x += side;
        float h = paint.descent() - paint.ascent() - 2f, base = y + paint.descent() - 1f;
        if (!canvas.isHardwareAccelerated()) report(canvas, x, base - h, x + w, base, all, plain, solid);   // the overlay's bitmap: the host paints the new trace there
        x += (all - n) * step;   // the table's columns before it has that many frames stay empty, newest on the right
        Paint p = new Paint(paint);
        p.clearShadowLayer();   // the text's shadow would land on the host's background sample left of the bars
        float stroke = Math.max(1f, h / 12f);
        p.setStrokeWidth(stroke);
        p.setStrokeCap(Paint.Cap.ROUND);
        p.setAntiAlias(true);
        canvas.save();
        canvas.clipRect(x, base - h, x + w, base);
        float prev = 0;
        for (int i = 0; i < n; i++) {
            char c = liveCount > 0 ? 0 : text.charAt(start + i);
            int lv = liveCount > 0 ? FrameStats.level(live[i], liveTarget) : FrameStats.levelOf(c);
            p.setColor(plain && lv < 2 ? (lv == 0 ? (solid ? dev.peanuts.ingame.Look.YELLOW : PLAIN) : dev.peanuts.ingame.Look.BAD) : COLORS[lv]);   // the pill: slow segments orange, as its yellow means on pace; the table: yellow on pace (rt-companion graph.rs)
            if (solid) p.setAlpha(255);   // solid, as the host paints the table's bars
            float height = liveCount > 0 && liveTarget > 0 ? Math.min(1f, live[i] / (2 * liveTarget))
                    : (float) FrameStats.bucketOf(c) / (FrameStats.BUCKETS - 1);
            float point = base - stroke / 2 - (h - stroke) * height;
            if (columns) {
                float gap = step > 3 ? 1 : 0, bar = h * (FrameStats.bucketOf(c) * 8 / FrameStats.BUCKETS + 1) / 8;   // 5/8 high on pace, as rt-companion graph.rs paints them
                canvas.drawRect(x + i * step, base - bar, x + (i + 1) * step - gap, base, p);
            } else if (i > 0) canvas.drawLine(x + (i - 1) * step, prev, x + i * step, point, p);
            prev = point;
        }
        canvas.restore();
    }

    /** Tells the host where the points are in the bitmap (the canvas's matrix applied), so it can draw a new point every game frame (dev.peanuts.Bridge.graphRect) */
    private void report(Canvas canvas, float l, float t, float r, float b, int bars, boolean plain, boolean solid) {
        float[] pt = {l, t, r, b};
        canvas.getMatrix().mapPoints(pt);
        int x = Math.round(Math.min(pt[0], pt[2])), y = Math.round(Math.min(pt[1], pt[3]));
        int x2 = Math.round(Math.max(pt[0], pt[2])), y2 = Math.round(Math.max(pt[1], pt[3]));
        try { dev.peanuts.Bridge.graphRect(x, y, x2 - x, y2 - y); } catch (UnsatisfiedLinkError e) { /* no host: the span's own bars stay */ }
        try { dev.peanuts.Bridge.graphColumns(columns); } catch (UnsatisfiedLinkError e) { /* older host */ }
        try { dev.peanuts.Bridge.graphBars(bars); } catch (UnsatisfiedLinkError e) { /* an older host: 48 columns */ }
        try { dev.peanuts.Bridge.graphPlain(plain); } catch (UnsatisfiedLinkError e) { /* an older host: green */ }
        try { dev.peanuts.Bridge.graphSolid(solid); } catch (UnsatisfiedLinkError e) { /* an older host: its colours */ }
    }
}
