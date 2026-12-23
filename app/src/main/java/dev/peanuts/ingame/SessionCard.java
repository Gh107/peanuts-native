package dev.peanuts.ingame;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.text.TextPaint;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.time.LocalDate;
import java.time.format.DateTimeFormatter;
import java.util.Locale;

import dev.peanuts.ui.MenuFeel;

/** The session as one picture to share: the game's picture of now, its cover, the average, the whole session's frame rate as a line, and the numbers under it.
 *  It floats over the game (FloatingCard) and is shared as it is: a card with round corners */
final class SessionCard {
    private SessionCard() {}

    /** What the card says; a value that was not measured is left out */
    static final class Facts {
        String game, played, average, device, how;   // how: the driver and the limit
        String[][] numbers;   // {value, name}
        float[] line;
    }

    private static final int W = 1310, H = 688, RADIUS = 44;   // 2 px for each of the design's units

    static Bitmap paint(Activity a, Facts f, Bitmap game, Bitmap cover, boolean device) {
        Bitmap out = Bitmap.createBitmap(W, H, Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(out);
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
        c.drawColor(0xFF17130C);
        if (game != null) c.drawBitmap(game, crop(game, W, H), new RectF(0, 0, W, H), p);
        p.setShader(new LinearGradient(0, H, 0, 0, new int[] {0xFF17130C, 0xFF17130C, 0xD117130C, 0x5217130C, 0x8C17130C}, new float[] {0, .3f, .54f, .78f, 1}, Shader.TileMode.CLAMP));
        c.drawRect(0, 0, W, H, p);
        p.setShader(null);
        int x = 52;
        if (cover != null) {
            RectF r = new RectF(52, 44, 176, 168);
            Path clip = new Path();
            clip.addRoundRect(r, 28, 28, Path.Direction.CW);
            c.save();
            c.clipPath(clip);
            c.drawBitmap(cover, crop(cover, 1, 1), r, p);
            c.restore();
            p.setStyle(Paint.Style.STROKE);
            p.setStrokeWidth(4);
            p.setColor(0xD9FFFFFF);
            c.drawRoundRect(r, 28, 28, p);
            p.setStyle(Paint.Style.FILL);
            x = 204;
        }
        int right = W - 52;
        TextPaint big = words(124, Look.YELLOW, true), t = words(50, 0xFFFFFFFF, true), s = words(28, 0xFFF4EBD8, false);
        big.setTextAlign(Paint.Align.RIGHT);
        c.drawText(f.average, right, 134, big);
        s.setTextAlign(Paint.Align.RIGHT);
        c.drawText("fps on average", right, 178, s);
        s.setTextAlign(Paint.Align.LEFT);
        float room = right - Math.max(big.measureText(f.average), s.measureText("fps on average")) - 40 - x;
        c.drawText(TextUtils.ellipsize(f.game, t, room, TextUtils.TruncateAt.END).toString(), x, 100, t);
        c.drawText(TextUtils.ellipsize(f.played + ", " + LocalDate.now().format(DateTimeFormatter.ofPattern("d MMMM yyyy", Locale.ENGLISH)), s, room, TextUtils.TruncateAt.END).toString(), x, 146, s);
        FpsLine.draw(c, f.line, 52, 268, right - 50, 436, 2, 1.1f, 0x33FFFFFF, 0xFFF4EBD8);
        TextPaint n = words(40, 0xFFFFFFFF, true), l = words(24, 0xFFD8CBAE, false);
        float each = (right - 52) / (float) Math.max(1, f.numbers.length);
        for (int i = 0; i < f.numbers.length; i++) {
            c.drawText(f.numbers[i][0], 52 + each * i, 526, n);
            c.drawText(f.numbers[i][1], 52 + each * i, 560, l);
        }
        p.setColor(0x29FFFFFF);
        c.drawRect(52, 592, right, 594, p);
        Drawable nut = Look.icon(a, "peanut", Look.Ink.SELECTED);
        if (nut != null) { nut.setBounds(50, 616, 90, 656); nut.draw(c); }
        c.drawText("Peanuts Native", 100, 646, words(28, 0xFFFFF1D2, true));
        TextPaint d = words(26, 0xFFD8CBAE, false);
        String who = device ? f.device + (f.how.isEmpty() ? "" : ", " + f.how) : f.how;
        who = TextUtils.ellipsize(who, d, right - 340, TextUtils.TruncateAt.END).toString();
        d.setTextAlign(Paint.Align.RIGHT);
        c.drawText(who, right, 646, d);
        Bitmap round = Bitmap.createBitmap(W, H, Bitmap.Config.ARGB_8888);   // a card of its own, also where it is shared: round corners, nothing behind them
        p.setColor(0xFFFFFFFF);   // whole: the rule's own colour is a faint one
        p.setShader(new android.graphics.BitmapShader(out, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP));
        new Canvas(round).drawRoundRect(0, 0, W, H, RADIUS, RADIUS, p);
        return round;
    }

    private static TextPaint words(float px, int color, boolean bold) {
        TextPaint t = new TextPaint(Paint.ANTI_ALIAS_FLAG);
        t.setTextSize(px);
        t.setColor(color);
        t.setTypeface(bold ? Typeface.DEFAULT_BOLD : Typeface.create("sans-serif-medium", Typeface.NORMAL));
        if (color != 0xFFD8CBAE) t.setShadowLayer(px / 5, 0, 2, 0x99000000);
        return t;
    }

    /** The middle of b in the shape w : h */
    private static Rect crop(Bitmap b, int w, int h) {
        int bw = b.getWidth(), bh = b.getHeight(), cw = Math.min(bw, bh * w / h), ch = Math.min(bh, bw * h / w);
        return new Rect((bw - cw) / 2, (bh - ch) / 2, (bw + cw) / 2, (bh + ch) / 2);
    }

    static void open(Activity a, Facts f, PeanutsTab.Host host) {
        Bitmap[] game = new Bitmap[1], cover = new Bitmap[1], card = new Bitmap[1];
        boolean[] device = {true};
        FloatingCard v = new FloatingCard(a, RADIUS / (float) W);
        Runnable draw = () -> v.picture(card[0] = paint(a, f, game[0], cover[0], device[0]));
        draw.run();
        host.picture(1280, b -> { game[0] = b; draw.run(); });
        host.cover(b -> { cover[0] = b; draw.run(); });
        android.util.DisplayMetrics m = a.getResources().getDisplayMetrics();
        int w = Math.min(Math.round(m.widthPixels * 0.84f), (m.heightPixels - Look.dp(a, 104)) * W / H);   // the buttons and the room to lean
        LinearLayout all = new LinearLayout(a);
        all.setOrientation(LinearLayout.VERTICAL);
        all.setGravity(Gravity.CENTER);
        all.setClipChildren(false);
        LinearLayout.LayoutParams vl = new LinearLayout.LayoutParams(w, w * H / W);
        all.addView(v, vl);
        v.setContentDescription("The session card: " + f.played + " in " + f.game + ", " + f.average + " fps on average");
        // Under it, as wide as the card: whether it names the device at the left, what to do with it at the right
        LinearLayout foot = new LinearLayout(a), who = new LinearLayout(a);
        foot.setGravity(Gravity.CENTER_VERTICAL);
        who.setGravity(Gravity.CENTER_VERTICAL);
        who.setPadding(Look.dp(a, 10), 0, Look.dp(a, 12), 0);
        Bars.Toggle on = new Bars.Toggle(a, true);
        who.addView(on);
        TextView says = Pop.text(a, "Show my device", 14, Look.TEXT);
        says.setPadding(Look.dp(a, 11), 0, 0, 0);
        who.addView(says);
        who.setFocusable(true);
        who.setAccessibilityDelegate(new android.view.View.AccessibilityDelegate() {
            @Override public void onInitializeAccessibilityNodeInfo(android.view.View v, android.view.accessibility.AccessibilityNodeInfo n) {
                super.onInitializeAccessibilityNodeInfo(v, n);
                n.setClassName("android.widget.Switch");
                n.setCheckable(true);
                n.setChecked(device[0]);
                n.setContentDescription("Show my device");
            }
        });
        who.setOnClickListener(x -> { MenuFeel.select(x); device[0] = !device[0]; on.set(device[0]); draw.run(); });
        foot.addView(who, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, Look.dp(a, 42)));
        foot.addView(new android.widget.Space(a), new LinearLayout.LayoutParams(0, 1, 1));
        TextView close = pill(a, "Close", false), save = pill(a, "Save picture", false), share = pill(a, "Share", true);
        Drawable icon = Look.line(a, "share");
        if (icon != null) {
            icon.setTint(Look.ON_YELLOW);
            icon.setBounds(0, 0, Look.dp(a, 18), Look.dp(a, 18));
            share.setCompoundDrawablesRelative(icon, null, null, null);
            share.setCompoundDrawablePadding(Look.dp(a, 7));
        }
        for (TextView b : new TextView[] {close, save, share}) {
            LinearLayout.LayoutParams l = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, Look.dp(a, 42));
            l.leftMargin = Look.dp(a, 9);
            foot.addView(b, l);
        }
        LinearLayout.LayoutParams fl = new LinearLayout.LayoutParams(w, ViewGroup.LayoutParams.WRAP_CONTENT);
        fl.topMargin = Look.dp(a, 18);
        all.addView(foot, fl);
        save.setOnClickListener(x -> {
            MenuFeel.select(x);
            save.setText("Saving");
            host.savePicture(card[0], "Peanuts session " + new java.text.SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new java.util.Date()), ok -> save.setText(ok ? "Saved" : "Not saved"));
        });
        share.setOnClickListener(x -> {
            MenuFeel.select(x);
            Bitmap b = card[0];
            File to = new File(Session.dir(a), "session-card.png");
            new Thread(() -> {
                boolean ok;
                try (FileOutputStream o = new FileOutputStream(to)) { ok = b.compress(Bitmap.CompressFormat.PNG, 100, o); } catch (IOException e) { ok = false; }
                boolean done = ok;
                x.post(() -> { if (done) PeanutsTab.send(a, to, "image/png", "Share the session card"); else share.setText("Not shared"); });
            }, "peanuts-session-card").start();
        });
        android.app.Dialog d = Pop.bare(a, all, share);
        close.setOnClickListener(x -> { MenuFeel.back(x); d.dismiss(); });
    }

    /** A button with round ends */
    private static TextView pill(Activity a, String s, boolean primary) {
        TextView b = PeanutsTab.button(a, s, primary);
        b.setBackground(Look.round(primary ? Look.YELLOW : Look.CHIP, Look.dp(a, 21)));
        b.setPadding(Look.dp(a, 19), 0, Look.dp(a, 20), 0);
        b.setTag(primary ? Pop.PILL_ON : Pop.PILL);
        return b;
    }
}
