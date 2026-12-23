package dev.peanuts.ingame;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.RadialGradient;
import android.graphics.Rect;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.BitmapDrawable;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.function.IntConsumer;

import dev.peanuts.ui.MenuFeel;
import dev.peanuts.ui.Sheet;

/**
 * The screen filter's dialog: the game's own picture of this moment under each filter. A tap or A puts the filter on at once and the dialog stays, so several can be
 * tried on the game behind it. The tiles are drawn here to look like what the host draws (engine/gfx/vk_android/vka_present.c crt_copy); the middle of the picture is
 * shown, so a filter that is on already does not show twice.
 */
public final class FilterPick {
    private FilterPick() {}

    /** The filters by CrtFilter.MODES' index */
    private static final int OFF = 0, SCANLINES = 1, CRT = 2, CURVED = 3, DOTS = 4, LCD = 5;

    public static void open(Activity a, String[] names, int at, IntConsumer pick, Runnable closed) {
        Sheet.Body body = new Sheet.Body(a);
        android.util.DisplayMetrics m = a.getResources().getDisplayMetrics();
        int wide = Math.min(Look.dp(a, 560), m.widthPixels - Look.dp(a, 32)), columns = wide >= Look.dp(a, 460) ? 3 : 2, gap = Look.dp(a, 8);
        int w = (wide - 2 * Look.dp(a, Sheet.SIDE) - gap * (columns - 1)) / columns, h = Math.round((w - Look.dp(a, 6)) * 9 / 16f);
        View[] tiles = new View[names.length];
        LinearLayout row = null;
        for (int i = 0; i < names.length; i++) {
            if (i % columns == 0) { row = new LinearLayout(a); row.setOrientation(LinearLayout.HORIZONTAL); body.add(row, 8); }
            int k = i;
            tiles[i] = tile(a, names[i], h, i == at);
            tiles[i].setOnClickListener(v -> {
                MenuFeel.select(v);
                pick.accept(k);
                for (int j = 0; j < tiles.length; j++) chosen(tiles[j], j == k);
            });
            LinearLayout.LayoutParams l = new LinearLayout.LayoutParams(w, ViewGroup.LayoutParams.WRAP_CONTENT);
            if (i % columns > 0) l.leftMargin = gap;
            row.addView(tiles[i], l);
        }
        AlertDialog d = Pop.show(a, Pop.hints(a, Pop.sheet(a, "crt", "Screen filter").closes().setView(body)), 560, tiles[Math.max(0, Math.min(at, tiles.length - 1))]);
        d.setOnDismissListener(x -> closed.run());
        for (int i = 0; i < tiles.length; i++) chosen(tiles[i], i == at);   // again: Sheet lightens dark words on its dark panel, and the chosen name stands on yellow
        int iw = w - Look.dp(a, 6);
        paint(a, tiles, null, iw, h);
        if (Pop.picture != null) Pop.picture.accept(b -> { if (d.isShowing() && b != null) paint(a, tiles, b, iw, h); });
    }

    private static View tile(Context c, String name, int h, boolean on) {
        LinearLayout t = new LinearLayout(c);
        t.setOrientation(LinearLayout.VERTICAL);
        int p = Look.dp(c, 3);
        t.setPadding(p, p, p, Look.dp(c, 2));
        t.setFocusable(true);
        t.setClickable(true);
        FrameLayout pic = new FrameLayout(c);
        pic.setClipToOutline(true);
        pic.setBackground(Look.round(0xFF17181A, Look.dp(c, 10)));
        t.addView(pic, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, h));
        TextView n = Pop.text(c, name, 13, Look.TEXT);
        n.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        n.setGravity(Gravity.CENTER);
        n.setPadding(0, Look.dp(c, 4), 0, Look.dp(c, 4));
        t.addView(n);
        chosen(t, on);
        return t;
    }

    private static void chosen(View t, boolean on) {
        t.setBackground(Look.round(on ? Look.YELLOW : 0, Look.dp(t.getContext(), 13)));
        t.setSelected(on);
        ((TextView) ((ViewGroup) t).getChildAt(1)).setTextColor(on ? Look.ON_YELLOW : Look.TEXT);
    }

    private static void paint(Context c, View[] tiles, Bitmap game, int w, int h) {
        for (int i = 0; i < tiles.length; i++) {
            View pic = new View(c);
            pic.setBackground(new BitmapDrawable(c.getResources(), draw(game, i, w, h, c.getResources().getDisplayMetrics().density)));
            FrameLayout f = (FrameLayout) ((ViewGroup) tiles[i]).getChildAt(0);
            f.removeAllViews();
            f.addView(pic);
        }
    }

    private static Bitmap draw(Bitmap game, int mode, int w, int h, float dp) {
        Bitmap out = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(out);
        Paint p = new Paint(Paint.FILTER_BITMAP_FLAG | Paint.ANTI_ALIAS_FLAG);
        Bitmap src = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
        Canvas s = new Canvas(src);
        if (game != null) {   // the middle 60 %, in the tile's shape
            float cw = game.getWidth() * 0.6f, ch = Math.min(game.getHeight() * 0.6f, cw * h / w);
            cw = ch * w / h;
            int x = Math.round((game.getWidth() - cw) / 2), y = Math.round((game.getHeight() - ch) / 2);
            s.drawBitmap(game, new Rect(x, y, x + Math.round(cw), y + Math.round(ch)), new Rect(0, 0, w, h), p);
        } else {   // no picture yet: a sky over hills
            p.setShader(new LinearGradient(0, 0, 0, h, new int[] {0xFF3F7FC4, 0xFFBFE0F2, 0xFF6FAE5B, 0xFF3C7A3E}, new float[] {0, 0.55f, 0.56f, 1}, Shader.TileMode.CLAMP));
            s.drawRect(0, 0, w, h, p);
            p.setShader(null);
        }
        float pitch = Math.max(3, 1.6f * dp);
        if (mode == CURVED) {
            c.drawColor(Color.BLACK);
            int mx = 16, my = 10;
            float[] v = new float[(mx + 1) * (my + 1) * 2];
            for (int j = 0, k = 0; j <= my; j++) for (int i = 0; i <= mx; i++) {   // the tube's glass: the corners drawn in
                float x = 2f * i / mx - 1, y = 2f * j / my - 1;
                v[k++] = w / 2f * (1 + x * (1 - 0.07f * y * y) * 0.985f);
                v[k++] = h / 2f * (1 + y * (1 - 0.09f * x * x) * 0.985f);
            }
            c.drawBitmapMesh(src, mx, my, v, 0, null, 0, p);
        } else if (mode == DOTS) {
            float cell = pitch * 1.3f;
            Bitmap small = Bitmap.createScaledBitmap(src, Math.max(1, Math.round(w / cell)), Math.max(1, Math.round(h / cell)), true);
            c.drawBitmap(small, null, new Rect(0, 0, w, h), null);   // unfiltered: one colour a dot
            p.setColor(0x70000000);
            for (float x = 0; x < w; x += cell) c.drawRect(x, 0, x + cell * 0.22f, h, p);
            for (float y = 0; y < h; y += cell) c.drawRect(0, y, w, y + cell * 0.22f, p);
        } else c.drawBitmap(src, 0, 0, p);
        if (mode == CRT || mode == CURVED || mode == LCD) {   // the mask: red, green and blue stripes
            int o = mode == LCD ? 0x96 : 0xC0;   // what a stripe lets through of the other two colours; it darkens, so black stays black
            float st = pitch / 3;
            int[] rgb = {Color.rgb(255, o, o), Color.rgb(o, 255, o), Color.rgb(o, o, 255)};
            p.setXfermode(new android.graphics.PorterDuffXfermode(android.graphics.PorterDuff.Mode.MULTIPLY));
            for (int i = 0; i * st < w; i++) { p.setColor(rgb[i % 3]); c.drawRect(i * st, 0, (i + 1) * st, h, p); }
            p.setXfermode(null);
        }
        if (mode == SCANLINES || mode == CRT || mode == CURVED || mode == LCD) {
            p.setColor((mode == LCD ? 0x48 : 0x6B) << 24);
            for (float y = 0; y < h; y += pitch) c.drawRect(0, y, w, y + pitch * 0.4f, p);
        }
        if (mode == CRT || mode == CURVED) {
            p.setShader(new RadialGradient(w / 2f, h / 2f, w * 0.62f, new int[] {0, 0, 0xA0000000}, new float[] {0, 0.55f, 1}, Shader.TileMode.CLAMP));
            c.drawRect(0, 0, w, h, p);
            p.setShader(null);
        }
        src.recycle();
        return out;
    }
}
