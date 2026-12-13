package dev.peanuts.overlay;

import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.text.style.ReplacementSpan;

/**
 * PEANUTS: the pill's frame rate segment (Hud.pill): the number and "FPS" on a soft tint of the state's colour, in that colour (the in-game menu's yellow while
 * the game keeps its pace, Look.BAD and red when it is slow), as the tinted highlights of the in-game menu. It makes its line a little taller, so the whole pill
 * gets room above and below its text, and keeps a ring of the pill's grey round itself. Every size follows the text's, Size's RelativeSizeSpan included.
 */
final class ChipSpan extends ReplacementSpan {
    private static final Typeface MEDIUM = Typeface.create("sans-serif-medium", Typeface.NORMAL);
    private final int color;

    ChipSpan(int color) { this.color = color; }

    private static Paint face(Paint p) { Paint t = new Paint(p); t.setTypeface(MEDIUM); return t; }

    /** Inside the chip: across and above/below the text; outside: the ring to the pill's edge */
    private static float padX(Paint p) { return p.getTextSize() * 0.6f; }
    private static float padY(Paint p) { return p.getTextSize() * 0.25f; }
    private static float ring(Paint p) { return p.getTextSize() * 0.2f; }

    @Override public int getSize(Paint paint, CharSequence text, int start, int end, Paint.FontMetricsInt fm) {
        Paint t = face(paint);
        if (fm != null) {
            Paint.FontMetricsInt f = t.getFontMetricsInt();
            int more = Math.round(padY(paint) + ring(paint));
            fm.top = fm.ascent = f.ascent - more; fm.bottom = fm.descent = f.descent + more;   // even room above and below the text, so the chip sits in the middle
        }
        return Math.round(ring(paint) * 2 + padX(paint) * 2 + t.measureText(text, start, end));
    }

    @Override public void draw(Canvas c, CharSequence text, int start, int end, float x, int top, int y, int bottom, Paint paint) {
        Paint t = face(paint);
        Paint.FontMetrics f = t.getFontMetrics();
        float l = x + ring(paint), w = padX(paint) * 2 + t.measureText(text, start, end);
        RectF r = new RectF(l, y + f.ascent - padY(paint), l + w, y + f.descent + padY(paint));
        Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
        bg.setColor((color & 0xFFFFFF) | 0x26000000);   // about 15 %, as Look's tinted highlight
        c.drawRoundRect(r, r.height() / 2f, r.height() / 2f, bg);
        String s = text.subSequence(start, end).toString();
        int cut = s.lastIndexOf(' ') + 1;   // the number, then the unit a little quieter
        t.setColor(color);
        c.drawText(s, 0, cut, l + padX(paint), y, t);
        t.setAlpha(0xCC);
        c.drawText(s, cut, s.length(), l + padX(paint) + t.measureText(s, 0, cut), y, t);
    }
}
