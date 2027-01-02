package dev.peanuts.overlay;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.text.style.ReplacementSpan;

/**
 * one row of the overlay table (Hud.table) in the pill's look: an optional icon (IconSpan) and the label at the left in the menu's quiet grey, the value
 * right-aligned in its colour, in the sans face with tabular digits; with no label (the driver) the value alone, centred and shortened to fit. Every row of a table is
 * the same width ({@code em} times the text size, inner padding included), so the values line up without a monospace face. The first row has PAD above its capitals
 * and the last PAD below its baseline, as at the sides; a group's first row has {@code lead} ems more above it. It replaces its placeholder (the label and the
 * value), so Overlay.key sees a change of value.
 */
final class RowSpan extends ReplacementSpan {
    /** The room left and right of a row inside the table's background, and between an icon and its label, in ems */
    static final float PAD = 0.7f, ICON_GAP = 0.35f;
    private final String label, value;
    private final int icon, labelColor, valueColor;
    private final boolean bold, first, last;
    private final float em, lead;

    RowSpan(String label, String value, int icon, int labelColor, int valueColor, boolean bold, float em, float lead, boolean first, boolean last) {
        this.label = label; this.value = value; this.icon = icon; this.labelColor = labelColor; this.valueColor = valueColor; this.bold = bold; this.em = em;
        this.lead = lead; this.first = first; this.last = last;
    }

    /**
     * The room above the first row's capitals and below the last row's baseline (px): PAD, plus the 2 dp the TextView has more at its sides than above and below
     * (GameActivity.overlayText: 3 dp and 1 dp), so the four sides match
     */
    static int edge(float size) { return Math.round(PAD * size + 2f * android.content.res.Resources.getSystem().getDisplayMetrics().density); }

    private static final Typeface MEDIUM = Typeface.create("sans-serif-medium", Typeface.NORMAL);

    private static Paint face(Paint p, boolean bold) {
        p.setTypeface(bold ? MEDIUM : Typeface.DEFAULT);
        p.setFontFeatureSettings("tnum");   // tabular digits: a value keeps its width as it changes
        return p;
    }

    /** The width a row needs, in ems: padding, icon, label, a gap and the value */
    static float need(String label, String value, boolean icon, boolean bold) {
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setTextSize(100f);
        float w = face(p, false).measureText(label) + face(p, bold).measureText(value);
        return 2 * PAD + (icon ? IconSpan.SIDE + ICON_GAP : 0f) + 1.2f + w / 100f;
    }

    @Override public int getSize(Paint paint, CharSequence text, int start, int end, Paint.FontMetricsInt fm) {
        if (fm != null) {
            Paint.FontMetricsInt f = paint.getFontMetricsInt();
            int lift = Math.round(lead * paint.getTextSize());
            fm.ascent = first ? -cap(paint) - edge(paint.getTextSize()) : f.ascent - lift; fm.top = first ? fm.ascent : f.top - lift;
            fm.descent = last ? edge(paint.getTextSize()) : f.descent; fm.bottom = last ? fm.descent : f.bottom;
        }
        return Math.round(paint.getTextSize() * em);
    }

    @Override public void draw(Canvas canvas, CharSequence text, int start, int end, float x, int top, int y, int bottom, Paint paint) {
        float size = paint.getTextSize(), left = x + PAD * size, right = x + (em - PAD) * size;
        Paint p = new Paint(paint);
        p.clearShadowLayer();   // the table has its own background (PillBg), as the pill
        if (label.isEmpty()) {   // the caption: centred, shortened with an ellipsis when it is wider than the row
            p.setColor(valueColor);
            float iconRoom = icon >= 0 ? (IconSpan.SIDE + ICON_GAP) * size : 0f;
            float maxText = Math.max(0f, (right - left) - iconRoom);
            String v = android.text.TextUtils.ellipsize(value, new android.text.TextPaint(face(p, false)), maxText, android.text.TextUtils.TruncateAt.END).toString();
            float total = iconRoom + p.measureText(v);
            float startX = (left + right - total) / 2f;
            if (icon >= 0) {
                float side = IconSpan.SIDE * size;
                IconSpan.draw(canvas, icon, valueColor, startX, y + (p.descent() + p.ascent()) / 2f, side);
                startX += iconRoom;
            }
            canvas.drawText(v, startX, y, p);
            return;
        }
        if (icon >= 0) {
            float side = IconSpan.SIDE * size;
            IconSpan.draw(canvas, icon, valueColor, left, y + (p.descent() + p.ascent()) / 2f, side);
            left += side + ICON_GAP * size;
        }
        p.setColor(labelColor);
        canvas.drawText(label, left, y, face(p, false));
        p.setColor(valueColor);
        face(p, bold);
        canvas.drawText(value, right - p.measureText(value), y, p);
    }

    private static int cap(Paint paint) {
        android.graphics.Rect b = new android.graphics.Rect();
        paint.getTextBounds("H", 0, 1, b);
        return b.height();
    }
}
