package dev.peanuts.ui;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.BitmapShader;
import android.graphics.Canvas;
import android.graphics.ColorFilter;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RadialGradient;
import android.graphics.PixelFormat;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.util.LruCache;
import android.widget.TextView;

import dev.peanuts.app.R;

import java.io.File;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Home's cartridges. The tile keeps its game icon as a label even if it arrives after the scan.
 * Only a drawn tile asks for a cutout. The strip can hold hundreds of views, so none keeps a decoded cutout alive.
 */
final class LibraryArt extends Drawable {
    private static final Handler UI = new Handler(Looper.getMainLooper());
    private static final ExecutorService READER = Executors.newSingleThreadExecutor(r -> new Thread(r, "peanuts-art"));
    private static final LruCache<String, Bitmap> IMAGES = new LruCache<String, Bitmap>(16 << 20) {
        @Override protected int sizeOf(String key, Bitmap value) { return value.getAllocationByteCount(); }
    };
    // Main thread only. A replacement or removal retires the outstanding read, including across a Home rebuild.
    private static final class Read {
        LibraryArt target;
    }
    private static final Map<String, Read> READING = new HashMap<>();

    private final File file;
    private final Bitmap logo;
    private final String key, thumbKey, letter, time;
    private float yaw;
    private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
    private final RectF dst = new RectF();
    private Bitmap icon;
    private boolean missing;
    private int alpha = 255;

    private LibraryArt(TextView tile, String id, Bitmap icon, long playedMs) {
        time = HomeViews.cartridgeTime(playedMs);
        logo = badge(tile.getContext());
        this.icon = icon;
        key = id.toUpperCase(Locale.ROOT);
        letter = tile.getText().toString();
        file = GamePictures.art(tile.getContext(), id);
        thumbKey = key + ".thumb";
    }

    static void bind(TextView tile, String id, Bitmap icon, long playedMs) {
        tile.setBackground(new LibraryArt(tile, id, icon, playedMs));
        tile.setTextColor(android.graphics.Color.TRANSPARENT);
    }

    void tilt(float degrees) {
        if (yaw == degrees) return;
        yaw = degrees;
        invalidateSelf();
    }

    void icon(Bitmap b) {
        icon = b;
        invalidateSelf();
    }

    static void changed(String key, TextView tile) {
        IMAGES.remove(key);
        IMAGES.remove(key + ".thumb");
        READING.remove(key);
        READING.remove(key + ".thumb");
        if (tile == null || !(tile.getBackground() instanceof LibraryArt)) return;
        LibraryArt a = (LibraryArt) tile.getBackground();
        if (!a.key.equals(key)) return;
        a.missing = false;
        a.invalidateSelf();
    }

    private void load(String sizeKey, boolean thumb) {
        if (missing) return;
        Read pending = READING.get(sizeKey);
        if (pending != null) {
            pending.target = this;
            return;
        }
        Read read = new Read();
        read.target = this;
        READING.put(sizeKey, read);
        READER.execute(() -> {
            BitmapFactory.Options options = new BitmapFactory.Options();
            if (thumb) options.inSampleSize = 2;
            Bitmap picture = file.isFile() ? BitmapFactory.decodeFile(file.getPath(), options) : null;
            UI.post(() -> {
                if (!READING.remove(sizeKey, read)) return;
                LibraryArt tile = read.target;
                if (picture != null) IMAGES.put(sizeKey, picture);
                else tile.missing = true;
                tile.invalidateSelf();
            });
        });
    }

    @Override public void draw(Canvas c) {
        if (getBounds().isEmpty() || alpha == 0) return;
        boolean thumb = Math.max(getBounds().width(), getBounds().height()) <= 384;
        String sizeKey = thumb ? thumbKey : key;
        Bitmap picture = IMAGES.get(sizeKey);
        if (picture == null) load(sizeKey, thumb);
        dst.set(getBounds());
        fit(dst, picture == null ? HomeViews.CARD_ASPECT : (float) picture.getWidth() / picture.getHeight());
        if (alpha == 255) c.save();
        else c.saveLayerAlpha(dst, alpha);
        if (picture != null) {
            paint.setColor(0xffffffff);
            c.drawBitmap(picture, null, dst, paint);
        }
        c.translate(dst.left, dst.top);
        c.scale(dst.width() / 414f, dst.height() / 600f);
        if (picture == null) {
            shell(c, paint, yaw);
            card(c, paint, icon, letter, key, logo, yaw);
            arrow(c, paint);
        }
        playtime(c, paint, time, picture != null);
        c.restore();
    }

    @Override public void setAlpha(int alpha) { this.alpha = alpha; invalidateSelf(); }
    @Override public void setColorFilter(ColorFilter filter) { paint.setColorFilter(filter); invalidateSelf(); }
    @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }

    private static void fit(RectF area, float aspect) {
        if (area.width() > area.height() * aspect) area.inset((area.width() - area.height() * aspect) / 2, 0);
        else area.inset(0, (area.height() - area.width() / aspect) / 2);
    }

    private static void panel(Canvas c, Paint p, int color, float l, float t, float r, float b, float radius) {
        p.setColor(color);
        c.drawRoundRect(l, t, r, b, radius, radius, p);
    }

    private static final int RED = 0xffe60012;
    private static final Typeface HEAVY = Typeface.create(Typeface.SANS_SERIF, 850, false);

    private static void gradient(Canvas c, Paint p, RectF area, float radius, boolean vertical, int... colours) {
        p.setColor(0xffffffff);
        p.setShader(new LinearGradient(area.left, area.top, vertical ? area.left : area.right,
                vertical ? area.bottom : area.top, colours, null, Shader.TileMode.CLAMP));
        c.drawRoundRect(area, radius, radius, p);
        p.setShader(null);
    }

    /** Centre a line within the label. */
    private static void line(Canvas c, Paint p, String text, float x, float y, float size, float maxWidth, float tracking) {
        if (text == null || text.isEmpty()) return;
        p.setColor(0xffffffff);
        p.setTextAlign(Paint.Align.CENTER);
        p.setTextSize(size);
        p.setLetterSpacing(tracking);
        float width = p.measureText(text);
        if (width > maxWidth) p.setTextSize(size * maxWidth / width);
        c.drawText(text, x, y - (p.ascent() + p.descent()) / 2, p);
        p.setLetterSpacing(0);
    }

    private static Bitmap cachedBadge;

    /** The monochrome launcher peanut, without the adaptive icon's padding or coloured disc. */
    private static synchronized Bitmap badge(Context context) {
        if (cachedBadge == null) {
            // The 108-unit vector's visible shell spans 37 by 68 units, centred at (54, 54.5).
            Bitmap b = Bitmap.createBitmap(78, 140, Bitmap.Config.ARGB_8888);
            Drawable peanut = context.getDrawable(R.drawable.ic_peanut_happy_mono);
            peanut.setBounds(-69, -39, 147, 177);
            peanut.draw(new Canvas(b));
            cachedBadge = b;
        }
        return cachedBadge;
    }

    private static void mark(Canvas c, Paint p, Bitmap logo, float x, float y, float height, String generation) {
        c.save();
        c.translate(x, y);
        c.scale(height / 52, height / 52);
        // Tilt just the peanut so its two screen cutouts don't read as an 8 beside the generation.
        if (!generation.isEmpty()) c.translate(-20, 0);
        p.setColor(0xffffffff);
        c.save();
        c.rotate(38);
        c.drawBitmap(logo, null, new RectF(-16, -28, 16, 28), p);
        c.restore();
        if (!generation.isEmpty()) {
            p.setTypeface(HEAVY);
            line(c, p, generation, 44, -1, 64, 35, 0);
        }
        c.restore();
    }

    private static void wordmark(Canvas c, Paint p, float x, float y, float width) {
        p.setTypeface(HEAVY);
        line(c, p, "PEANUTS", x, y - width * 0.07f, width * 0.205f, width, 0.03f);
        line(c, p, "NATIVE", x, y + width * 0.096f, width * 0.134f, width, 0.32f);
    }

    private static void sleeve(Canvas c, Paint p, Bitmap image, String letter, RectF area, float aspectCorrection) {
        if (image == null) {
            panel(c, p, 0xffffd553, area.left, area.top, area.right, area.bottom, 5);
            p.setColor(0xff302513);
            p.setTextAlign(Paint.Align.CENTER);
            p.setTypeface(Typeface.DEFAULT_BOLD);
            p.setTextSize(area.width() * 0.54f);
            c.drawText(letter, area.centerX(), area.centerY() - (p.ascent() + p.descent()) / 2f, p);
            return;
        }
        RectF inside = new RectF(area);
        // Compensate for the different horizontal and vertical scales of the moulding's drawing space.
        fit(inside, aspectCorrection * image.getWidth() / image.getHeight());
        float zoom = Math.max(area.width() / inside.width(), area.height() / inside.height());
        inside.inset(inside.width() * (1 - zoom) / 2, inside.height() * (1 - zoom) / 2);
        c.save();
        c.clipRect(area);
        c.drawBitmap(image, null, inside, p);
        c.restore();
    }

    // One small, fixed grain pattern for every cartridge. It stays attached to the moulding as it turns.
    private static final Shader GRAIN = grain();
    private static Shader grain() {
        int size = 128;
        int[] pixels = new int[size * size];
        java.util.Random noise = new java.util.Random(31);
        for (int i = 0; i < pixels.length; i++) {
            int level = noise.nextInt(31) - 15;
            pixels[i] = (Math.abs(level) << 24) | (level < 0 ? 0x240f0a : 0xffefe4);
        }
        Bitmap texture = Bitmap.createBitmap(pixels, size, size, Bitmap.Config.ARGB_8888);
        return new BitmapShader(texture, Shader.TileMode.REPEAT, Shader.TileMode.REPEAT);
    }

    private static final Shader RIM = new LinearGradient(0, 0, 176, 598,
            new int[]{0xffff9983, 0xffd14a38, 0xffaf231c, 0xff7b1814, 0xff601310},
            new float[]{0, 0.07f, 0.45f, 0.93f, 1}, Shader.TileMode.CLAMP);
    private static final Shader RESIN = new LinearGradient(32, 0, 372, 604,
            new int[]{0xffdf3a2d, 0xffc9281f, 0xffbe211a, 0xffac1f19},
            null, Shader.TileMode.CLAMP);
    private static final Shader REFLECTION = new RadialGradient(0, 0, 500,
            0x35ffe8d9, 0x00ffe8d9, Shader.TileMode.CLAMP);

    // In the 414 x 600 moulding, the artwork takes all the space above the fixed-height time strip.
    private static final float LABEL_BOTTOM = 535;
    private static final float TIME_HEIGHT = 54;
    private static final float ARROW_Y = (LABEL_BOTTOM + 6 + 591) / 2;

    /** The light moves across the satin plastic. The paper sits in its own shallow recess. */
    private static void card(Canvas c, Paint p, Bitmap image, String letter, String id, Bitmap logo, float yaw) {
        panel(c, p, 0xff791710, 2, 3, 412, 599, 42);
        p.setColor(0xffffffff);
        p.setShader(RIM);
        c.drawRoundRect(2, 1, 411, 597, 42, 42, p);
        p.setShader(RESIN);
        c.drawRoundRect(6, 5, 406, 591, 39, 39, p);
        c.save();
        float light = 64 - 8 * yaw;
        c.translate(light, 0);
        p.setShader(REFLECTION);
        c.drawRoundRect(6 - light, 5, 406 - light, 591, 39, 39, p);
        c.restore();
        p.setShader(GRAIN);
        c.drawRoundRect(4, 3, 409, 594, 41, 41, p);
        p.setShader(null);
        gradient(c, p, new RectF(139, 25, 272, 46), 5, true, 0xff801910, 0xff9d2118, 0xffbb2d22);

        panel(c, p, 0x52ffbda3, 29, 43, 384, LABEL_BOTTOM + 6, 17);
        panel(c, p, 0xff941e16, 29, 41, 384, LABEL_BOTTOM + 3, 17);
        panel(c, p, 0xff611811, 31, 44, 382, LABEL_BOTTOM + 2, 15);
        panel(c, p, 0xff121115, 33, 48, 380, LABEL_BOTTOM, 13);
        panel(c, p, RED, 33, 48, 380, 164, 12);
        mark(c, p, logo, 206, 84, 51, HomeViews.generation(id));
        wordmark(c, p, 206, 131, 112);
        sleeve(c, p, image, letter, new RectF(33, 156, 380, LABEL_BOTTOM - TIME_HEIGHT), 0.69f / HomeViews.CARD_ASPECT);
        gradient(c, p, new RectF(33, 48, 380, LABEL_BOTTOM), 12, false, 0x1affffff, 0, 0, 0x0b000000);
    }

    private static final Shader SHADOW = new RadialGradient(0, 0, 1, 0x5331231e, 0x0031231e, Shader.TileMode.CLAMP);
    private static final Shader EDGE = new LinearGradient(0, 0, 0, 600,
            new int[]{0xff85241c, 0xffb83c2c, 0xff941f16, 0xff80180f, 0xff57160e},
            new float[]{0, 0.055f, 0.15f, 0.9f, 1}, Shader.TileMode.CLAMP);

    /** The view rotates the face and its one continuous side wall together. */
    private static void shell(Canvas c, Paint p, float yaw) {
        float dx = 414 * HomeViews.edge(yaw);
        p.setColor(0xffffffff);
        c.save();
        c.translate(207 + dx / 2, 603);
        c.scale(254, 17);
        p.setShader(SHADOW);
        c.drawCircle(0, 0, 1, p);
        c.restore();
        p.setShader(null);
        if (Math.abs(dx) < 0.5f) return;
        c.save();
        if (dx < 0) c.scale(-1, 1, 207, 300);
        p.setShader(EDGE);
        c.drawRoundRect(210, 5, 412 + Math.abs(dx), 594, 43, 43, p);
        p.setShader(null);
        c.restore();
    }

    private static final Typeface MEDIUM = Typeface.create(Typeface.SANS_SERIF, 600, false);

    private static void playtime(Canvas c, Paint p, String time, boolean cutout) {
        // Finished cartridge pictures already have a printed strip and insertion mark.
        float bottom = cutout ? 521 : LABEL_BOTTOM;
        if (cutout) panel(c, p, 0xff141316, 33, bottom - TIME_HEIGHT, 380, bottom, 7);
        float y = bottom - TIME_HEIGHT / 2 - 1;
        p.setTypeface(MEDIUM);
        p.setTextSize(28);
        p.setLetterSpacing(0.035f);
        p.setTextAlign(Paint.Align.CENTER);
        p.setColor(0xfff6f5f4);
        float x = 201 - p.measureText(time) / 2;
        c.drawText(time, 225, y - (p.ascent() + p.descent()) / 2, p);
        p.setLetterSpacing(0);
        p.setStyle(Paint.Style.STROKE);
        p.setStrokeWidth(2.6f);
        c.drawCircle(x, y, 11, p);
        c.drawLine(x, y - 7, x, y + 1, p);
        c.drawLine(x, y, x + 5, y + 3, p);
        p.setStyle(Paint.Style.FILL);
    }

    private static final Path ARROW = new Path();
    static {
        ARROW.moveTo(175, ARROW_Y - 13);
        ARROW.lineTo(239, ARROW_Y - 13);
        ARROW.lineTo(207, ARROW_Y + 11);
        ARROW.close();
    }

    private static void arrow(Canvas c, Paint p) {
        p.setColor(0xff891e15);
        c.drawPath(ARROW, p);
        p.setColor(0x66ffb299);
        p.setStrokeWidth(2);
        c.drawLine(175, ARROW_Y - 11, 207, ARROW_Y + 13, p);
        c.drawLine(207, ARROW_Y + 13, 239, ARROW_Y - 11, p);
    }
}
