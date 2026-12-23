package dev.peanuts.ingame;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Matrix;
import android.graphics.Outline;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Shader;
import android.view.View;
import android.view.ViewOutlineProvider;

/** A picture as a card that floats over the game: it sways a little by itself, shows a thin edge on the side turned away, and a soft light passes over it. With Reduced motion it lies still */
final class FloatingCard extends View {
    private static final float LEAN_X = 0.7f, LEAN_Y = 1.3f, EDGE_DP = 2;   // how far it sways (degrees), its thickness
    private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG), edge = new Paint(Paint.ANTI_ALIAS_FLAG), light = new Paint(Paint.ANTI_ALIAS_FLAG), rim = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF card = new RectF();
    private final Matrix move = new Matrix();
    private final float d, radius;   // radius: of the picture's own corners, as a part of its width
    private final boolean moves;
    private Bitmap b;
    private LinearGradient shine;
    private float x, y;   // -1 to 1: how far it leans now
    private long began;

    FloatingCard(Context c, float radius) {
        super(c);
        this.radius = radius;
        d = c.getResources().getDisplayMetrics().density;
        moves = Bars.moves(c);
        setCameraDistance(3000 * d);
        edge.setColor(0xFF3B3833);
        rim.setStyle(Paint.Style.STROKE);
        rim.setStrokeWidth(d);
        rim.setColor(0x2EFFFFFF);
        setElevation(24 * d);
        setOutlineProvider(new ViewOutlineProvider() {
            @Override public void getOutline(View v, Outline o) { o.setRoundRect(Math.round(card.left), Math.round(card.top), Math.round(card.right), Math.round(card.bottom), FloatingCard.this.radius * card.width()); }
        });
    }

    void picture(Bitmap b) { this.b = b; invalidate(); }

    @Override protected void onSizeChanged(int w, int h, int ow, int oh) {
        float in = EDGE_DP * d;
        card.set(in, in, w - in, h - in);
        shine = new LinearGradient(0, 0, w * 0.5f, h * 0.45f, new int[] {0x00FFFFFF, 0x15FFFFFF, 0x00FFFFFF}, null, Shader.TileMode.CLAMP);
        light.setShader(shine);
        invalidateOutline();
    }

    @Override protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        if (!moves) return;
        began = android.os.SystemClock.uptimeMillis();
        postOnAnimation(this::step);
    }

    private void step() {
        if (!isAttachedToWindow()) return;
        float t = (android.os.SystemClock.uptimeMillis() - began) / 1000f;
        x = (float) Math.sin(t * 0.7f);
        y = (float) Math.sin(t * 0.5f);
        setRotationX(LEAN_X * x);
        setRotationY(LEAN_Y * y);
        setTranslationY(1.5f * d * (float) Math.sin(t * 0.8f));
        invalidate();
        postOnAnimation(this::step);
    }

    @Override protected void onDraw(Canvas c) {
        if (b == null) return;
        float r = radius * card.width(), ox = y * EDGE_DP * d, oy = -x * EDGE_DP * d;
        c.drawRoundRect(card.left + ox, card.top + oy, card.right + ox, card.bottom + oy, r, r, edge);
        c.drawBitmap(b, null, card, p);
        if (moves) {
            move.setTranslate(getWidth() * (0.25f - y * 0.5f), 0);
            shine.setLocalMatrix(move);
            c.drawRoundRect(card, r, r, light);
        }
        c.drawRoundRect(card, r, r, rim);
    }
}
