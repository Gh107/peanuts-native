package dev.peanuts.ui;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapShader;
import android.graphics.BlurMaskFilter;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Matrix;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RadialGradient;
import android.graphics.RectF;
import android.graphics.Shader;
import android.os.SystemClock;
import android.view.View;

import dev.peanuts.PeanutsPrefs;

import java.util.Random;

/**
 * The themes' backgrounds, drawn by Banana's PeanutBackgroundView (four hook lines: {@link #draw}, {@link #moves}, {@link #frameNs}, {@link #taps}), so every place
 * that shows the peanut field shows the theme's instead without being touched. Classic answers draw false and the peanuts draw as before.
 * One field over both screens: the view finds its place in BackgroundFlow's field (on one screen the view is the field). Everything is in dp of
 * that field. Still themes draw once per layout; Aurora and Horizon's stars move with the view's own frames, and stand still under reduced motion.
 * Game art (GameArt) and Custom (CustomTheme) draw pictures and ask the views to draw again when the picture changes.
 */
public final class Backdrop {
    private Backdrop() {}

    /** Horizon over two screens: the horizon a little above the top screen's lower edge, so its sun and first ridge show there whole, not cut by the edge */
    private static final float HORIZON_ON_TOP = 0.85f;

    /** The views that drew a theme's background, drawn again when Game art's or Custom's picture changes ({@link #redraw}) */
    private static final java.util.Set<View> SHOWN = java.util.Collections.newSetFromMap(new java.util.WeakHashMap<>());

    /** PeanutBackgroundView.onDraw's first line: true when the theme drew the background (then the peanuts are not drawn) */
    public static boolean draw(View v, Canvas c) {
        String k = Themes.current(v.getContext());
        if (Themes.CLASSIC.equals(k)) return false;
        SHOWN.add(v);
        int w = v.getWidth(), h = v.getHeight();
        if (w == 0 || h == 0) return true;
        float d = v.getResources().getDisplayMetrics().density;
        float[] f = BackgroundFlow.place(v);
        float ox = 0, oy = 0, fw = w / d, fh = h / d, hz = fh * 0.56f;
        if (f != null) { ox = f[0]; oy = f[1]; fw = f[2]; fh = f[3]; hz = f[4] * HORIZON_ON_TOP; }
        double t = BackgroundFlow.ms(v) / 1000.0;   // Home's backgrounds stand still while idle (Ambient) or under reduced motion
        double[] at = DRAWN.get(v);
        if (at == null) { at = new double[2]; DRAWN.put(v, at); }
        if (!moves(v) || !android.animation.ValueAnimator.areAnimatorsEnabled()) t = at[0];
        at[0] = t;
        at[1] = SystemClock.uptimeMillis();
        paint(c, v.getContext(), k, ox, oy, fw, fh, hz, w / d, h / d, d, t);
        return true;
    }

    /** The background views that drew a theme's field, with the moment they drew it (its seconds) and when (uptime, ms): what glass reads (Glass.Slab) */
    private static final java.util.Map<View, double[]> DRAWN = new java.util.WeakHashMap<>();
    private static final int[] WIN = new int[2], HOST = new int[2];

    /**
     * For a view over a background (a slab of glass): its top-left corner in the background's field, the field's size, its horizon (all dp) and the moment
     * the background last drew (seconds), so the piece of field it paints again lies exactly on what the background shows. Null when no background in its
     * window drew a theme's field (a dialog's own window, Classic's peanuts)
     */
    static double[] field(View host) {
        View root = host.getRootView(), bg = null;
        for (View v : DRAWN.keySet()) if (v != null && v.isAttachedToWindow() && v.getRootView() == root) { bg = v; break; }
        if (bg == null || bg.getWidth() == 0) return null;
        double t = DRAWN.get(bg)[0];
        float[] f = BackgroundFlow.place(host);
        if (f != null) return new double[] {f[0], f[1], f[2], f[3], f[4] * HORIZON_ON_TOP, t};
        float d = host.getResources().getDisplayMetrics().density, fh = bg.getHeight() / d;
        bg.getLocationInWindow(WIN);
        host.getLocationInWindow(HOST);
        return new double[] {(HOST[0] - WIN[0]) / d, (HOST[1] - WIN[1]) / d, bg.getWidth() / d, fh, fh * 0.56f, t};
    }

    /** Whether the background in root's window is moving: it drew in the last frames and its theme moves (glass over it then draws with it) */
    static boolean live(View root) {
        long now = SystemClock.uptimeMillis();
        for (java.util.Map.Entry<View, double[]> e : DRAWN.entrySet()) {
            View v = e.getKey();
            if (v != null && v.getRootView() == root && now - e.getValue()[1] < 100 && v.isAttachedToWindow() && moves(v)) return true;
        }
        return false;
    }

    /** A view that draws a theme's field itself (the Theme page's previews): drawn again with the others ({@link #redraw}) */
    static void watch(View v) { SHOWN.add(v); }

    private static final android.os.Handler MAIN = new android.os.Handler(android.os.Looper.getMainLooper());

    /** Every view showing a theme's background draws again (Game art's picture or one of Custom's settings changed); from any thread */
    static void redraw() {
        if (android.os.Looper.myLooper() != android.os.Looper.getMainLooper()) { MAIN.post(Backdrop::redraw); return; }
        for (View v : SHOWN) v.invalidate();
    }

    /** One theme's field, its part at (ox, oy) of vw x vh dp, on a canvas in pixels of density d (the Theme page's previews draw it too) */
    static void paint(Canvas c, Context ctx, String k, float ox, float oy, float fw, float fh, float hz, float vw, float vh, float d, double t) {
        c.save();
        c.scale(d, d);
        c.translate(-ox, -oy);
        switch (k) {
            case Themes.AURORA: aurora(c, fw, fh, t); break;
            case Themes.CONTOURS: contours(c, fw, fh); break;
            case Themes.HORIZON: horizon(c, fw, fh, hz, t); break;
            case Themes.PAPER: paper(c, ox, oy, vw, vh, d); break;
            case Themes.BLACK: FILL.setColor(0xFF000000); c.drawRect(ox, oy, ox + vw, oy + vh, FILL); break;
            case Themes.MONO: mono(c, ox, oy, fw, fh, vw, vh, d, t); break;
            case Themes.FROST: frost(c, ox, oy, fw, fh, vw, vh, d, t); break;
            case Themes.IRIDESCENT: iridescent(c, ox, oy, fw, fh, vw, vh, d, t); break;
            case Themes.GLASS: lens(c, ox, oy, fw, fh, vw, vh, t); break;
            case Themes.GAMEART: GameArt.paint(c, ctx, ox, oy, vw, vh); break;
            case Themes.CUSTOM: CustomTheme.paint(c, ctx, ox, oy, fw, fh, vw, vh); break;
            case Themes.WINTER: Winter.paint(c, ox, oy, fw, fh, hz, vw, vh, t); break;
            default: break;
        }
        c.restore();
    }

    /** The shapes made for a field's size (the bands, the rings, the ridges, the gradients), kept for the last few sizes: the page and its previews */
    private static final java.util.LinkedHashMap<String, Object> MADE = new java.util.LinkedHashMap<String, Object>(16, 0.75f, true) {
        @Override protected boolean removeEldestEntry(java.util.Map.Entry<String, Object> e) { return size() > 64; }
    };

    @SuppressWarnings("unchecked")
    private static <T> T made(String what, float a, float b, float c2, java.util.function.Supplier<T> make) {
        String key = what + ':' + a + 'x' + b + 'x' + c2;
        Object o = MADE.get(key);
        if (o == null) { o = make.get(); MADE.put(key, o); }
        return (T) o;
    }

    /** PeanutBackgroundView's least time between two of its frames (ns): Lens drifts a few dp a second, so 30 frames a second show it as smoothly as 60 */
    public static long frameNs(View v, long built) { return Themes.GLASS.equals(Themes.current(v.getContext())) ? 32_000_000L : built; }

    /** PeanutBackgroundView.running(): whether the background animates. Classic's drift and the moving themes stop under reduced motion */
    public static boolean moves(View v) {
        Context c = v.getContext();
        String k = Themes.current(c);
        if (Themes.GAMEART.equals(k)) return GameArt.fading();
        if (!(Themes.CLASSIC.equals(k) || Themes.AURORA.equals(k) || Themes.HORIZON.equals(k) || Themes.MONO.equals(k) || Themes.FROST.equals(k) || Themes.IRIDESCENT.equals(k) || Themes.GLASS.equals(k) || Themes.WINTER.equals(k))) return false;
        return !reduced(c);
    }

    /** PeanutBackgroundView.popAt's first line: only Classic's peanuts crack on a tap (Peanuts cracked counts them); in Winter a tap shakes a puff of snow loose */
    public static boolean taps(View v, float x, float y) {
        String k = Themes.current(v.getContext());
        if (Themes.WINTER.equals(k) && moves(v) && android.animation.ValueAnimator.areAnimatorsEnabled()) Winter.puff(v, x, y);
        return Themes.CLASSIC.equals(k);
    }

    private static long strainedAt;
    private static boolean strained;

    /** The app's Motion: Reduced, battery saver, heat or a screen reader (asked at most every 2 s: running() asks on every frame) */
    static boolean reduced(Context c) {
        if (PeanutsPrefs.motionReduced(c)) return true;
        long now = SystemClock.uptimeMillis();
        if (now - strainedAt > 2000) { strained = Haptics.strained(c); strainedAt = now; }
        return strained;
    }

    private static final Paint FILL = new Paint(Paint.ANTI_ALIAS_FLAG), LINE = new Paint(Paint.ANTI_ALIAS_FLAG), BITMAP = new Paint(Paint.FILTER_BITMAP_FLAG);
    static { LINE.setStyle(Paint.Style.STROKE); LINE.setStrokeCap(Paint.Cap.ROUND); }

    // ---- Aurora: bands of light that move across the field, and still stars ----

    private static final float[][] STARS = stars(30, 11, 0.62f);

    private static void aurora(Canvas c, float fw, float fh, double t) {
        FILL.setShader(made("aurora-sky", fw, fh, 0, () -> new LinearGradient(0, 0, 0, fh, new int[] {0xFF0B1C27, 0xFF071219, 0xFF040B10}, new float[] {0, 0.5f, 1}, Shader.TileMode.CLAMP)));
        c.drawRect(0, 0, fw, fh, FILL);
        FILL.setShader(null);
        Bitmap bands = made("aurora-bands", fw, fh, 0, () -> auroraBands(fw, fh));
        BitmapShader tiles = made("aurora-tiles", fw, fh, 0, () -> new BitmapShader(bands, Shader.TileMode.REPEAT, Shader.TileMode.CLAMP));
        float shift = (float) ((t / 60.0) % 1.0) * fw, sway = (float) (6 * Math.sin(t * 2 * Math.PI / 45));
        BANDS_AT.setScale(fw / bands.getWidth(), fh / bands.getHeight());
        BANDS_AT.postTranslate(-shift, sway);
        tiles.setLocalMatrix(BANDS_AT);   // repeated by the shader, so the filtering wraps too: no seam where the bands meet themselves
        BITMAP.setShader(tiles);
        c.drawRect(0, 0, fw, fh, BITMAP);
        BITMAP.setShader(null);
        FILL.setColor(0xFFD8ECFF);
        for (float[] s : STARS) { FILL.setAlpha((int) (s[3] * 255)); c.drawCircle(s[0] * fw, s[1] * fh, s[2], FILL); }
        FILL.setAlpha(255);
    }

    private static final Matrix BANDS_AT = new Matrix();

    /** The bands, blurred once at half a pixel per dp; seamless across the field's width, so they can wrap */
    private static Bitmap auroraBands(float fw, float fh) {
        float q = 0.5f;
        Bitmap b = Bitmap.createBitmap(Math.max(1, Math.round(fw * q)), Math.max(1, Math.round(fh * q)), Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(b);
        c.scale(q, q);
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setStyle(Paint.Style.STROKE);
        p.setStrokeCap(Paint.Cap.ROUND);
        p.setMaskFilter(new BlurMaskFilter(22, BlurMaskFilter.Blur.NORMAL));
        float s = fh / 822f;
        band(c, p, fw, 110 * s, 34 * s, 0.4, 0xFF7B5CE0, 0.36f, 44 * s);
        band(c, p, fw, 200 * s, 46 * s, 1.7, 0xFF2BD49A, 0.42f, 74 * s);
        band(c, p, fw, 305 * s, 40 * s, 3.1, 0xFF17AFC0, 0.28f, 52 * s);
        band(c, p, fw, 545 * s, 36 * s, 0.9, 0xFF2BD49A, 0.14f, 70 * s);
        band(c, p, fw, 690 * s, 28 * s, 2.4, 0xFF7B5CE0, 0.12f, 50 * s);
        return b;
    }

    private static void band(Canvas c, Paint p, float fw, float y, float amp, double phase, int color, float alpha, float width) {
        Path path = new Path();
        for (int i = -64; i <= 128; i++) {   // three widths: the blur at each edge sees the band that wraps in there
            float x = fw * i / 64f;
            double a = 2 * Math.PI * i / 64.0;
            float yy = y + (float) (amp * Math.sin(a + phase) + amp * 0.4 * Math.sin(2 * a + phase * 1.7));
            if (i == -64) path.moveTo(x, yy); else path.lineTo(x, yy);
        }
        p.setColor(color);
        p.setAlpha(Math.round(alpha * 255));
        p.setStrokeWidth(width);
        c.drawPath(path, p);
    }

    // ---- Lens: pools of coloured light flowing slowly over a deep ground, behind clear glass ----

    /** Each pool: where it rests (a share of the field), its radius (a share of the field's long side), how far it wanders (shares), and its path's speed (a
     *  turn in about 70 to 110 s) and phase */
    private static final float[][] POOLS = {
            {0.16f, 0.20f, 0.42f, 0.10f, 0.08f, 0.071f, 0.0f},
            {0.82f, 0.30f, 0.38f, 0.09f, 0.10f, 0.063f, 1.7f},
            {0.50f, 0.62f, 0.46f, 0.14f, 0.07f, 0.057f, 3.1f},
            {0.24f, 0.86f, 0.34f, 0.08f, 0.06f, 0.083f, 4.4f},
            {0.78f, 0.84f, 0.36f, 0.11f, 0.08f, 0.066f, 5.6f},
    };
    /** Electric blue, violet, sea teal, magenta, sky: deep, saturated light that the glass bends and splits */
    private static final int[] POOL_COLOURS = {0x9E2F6BFF, 0x948A3FFF, 0x8000B8C8, 0x80FF4FA3, 0x6640C8FF};

    private static void lens(Canvas c, float ox, float oy, float fw, float fh, float vw, float vh, double t) {
        Bed bed = lensBed(fw, fh, t);
        c.save();
        c.clipRect(ox, oy, ox + vw, oy + vh);
        c.drawBitmap(bed.b, null, bed.field, BITMAP);   // the whole field's place: every screen and every glass card map it the same way
        c.restore();
        // what the glass has to bend: thin lines of light flowing slowly sideways (one shape two widths long, moved, so nothing is made per frame) and
        // a scatter of small soft points drifting up
        Path[] lines = made("lens-lines", fw, fh, 0, () -> lensLines(fw, fh));
        float shift = (float) ((t / 90.0) % 1.0) * fw;
        for (int i = 0; i < lines.length; i++) {
            LINE.setColor(LENS_LINES[i]);
            LINE.setStrokeWidth(2.4f - i * 0.5f);
            c.save();
            c.translate(-((shift * (1 + i * 0.35f)) % fw), 0);
            c.drawPath(lines[i], LINE);
            c.restore();
        }
        FILL.setColor(0xFFFFFFFF);
        for (float[] s : LENS_POINTS) {
            float px = s[0] * fw, py = (float) ((((s[1] - t * s[3] / fh) % 1.0) + 1.0) % 1.0) * fh;
            if (px < ox - 8 || px > ox + vw + 8 || py < oy - 8 || py > oy + vh + 8) continue;
            FILL.setAlpha(Math.round(s[4] * 255));
            c.drawCircle(px, py, s[2], FILL);
        }
        FILL.setAlpha(255);
    }

    /** Lens's ground and pools for one moment, painted small (a quarter of a pixel per dp; they are soft enough that the small picture drawn large looks
     *  the same as painting them full size) and painted again only when the moment changed: a screen fills one layer for them instead of six, and the
     *  screens and the glass cards over them share one picture per frame */
    private static final float BED = 0.25f;

    private static final class Bed {
        final Bitmap b;
        final Canvas c;
        final RectF field;
        double t = Double.NaN;

        Bed(float fw, float fh) {
            b = Bitmap.createBitmap(Math.max(1, Math.round(fw * BED)), Math.max(1, Math.round(fh * BED)), Bitmap.Config.ARGB_8888);
            c = new Canvas(b);
            c.scale(b.getWidth() / fw, b.getHeight() / fh);
            field = new RectF(0, 0, fw, fh);
        }
    }

    private static Bed lensBed(float fw, float fh, double t) {
        Bed bed = made("lens-bed", fw, fh, 0, () -> new Bed(fw, fh));
        if (bed.t == t) return bed;
        bed.t = t;
        bed.b.eraseColor(0);   // also marks the pixels changed, so the renderer takes the new picture
        Canvas c = bed.c;
        FILL.setShader(made("lens-ground", fw, fh, 0, () -> new LinearGradient(0, 0, fw * 0.35f, fh, new int[] {0xFF0D1330, 0xFF080B1A, 0xFF05060E}, new float[] {0, 0.55f, 1}, Shader.TileMode.CLAMP)));
        c.drawRect(0, 0, fw, fh, FILL);
        float big = Math.max(fw, fh);
        for (int i = 0; i < POOLS.length; i++) {
            float[] p = POOLS[i];
            double a = t * p[5] + p[6];
            float x = fw * (p[0] + p[3] * (float) Math.sin(a)), y = fh * (p[1] + p[4] * (float) Math.cos(a * 1.31 + i)), r = big * p[2];
            int col = POOL_COLOURS[i];
            RadialGradient g = made("lens-pool" + i, r, 0, 0, () -> new RadialGradient(0, 0, r, new int[] {col, (col & 0x00FFFFFF) | ((Color.alpha(col) * 2 / 5) << 24), col & 0x00FFFFFF},
                    new float[] {0, 0.45f, 1}, Shader.TileMode.CLAMP));
            FILL.setShader(g);
            c.save();
            c.translate(x, y);
            c.drawCircle(0, 0, r, FILL);
            c.restore();
        }
        FILL.setShader(null);
        return bed;
    }

    /** The lines' colours: ice blue, lilac, sea green; see-through */
    private static final int[] LENS_LINES = {0x669BC4FF, 0x59C4A8FF, 0x4D7FE8D8};
    /** The points: x, y (shares), radius (dp), rise (dp a second), alpha */
    private static final float[][] LENS_POINTS = lensPoints(46, 41);

    private static float[][] lensPoints(int n, long seed) {
        Random r = new Random(seed);
        float[][] out = new float[n][];
        for (int i = 0; i < n; i++) out[i] = new float[] {r.nextFloat(), r.nextFloat(), 1.2f + r.nextFloat() * 2.4f, 2f + r.nextFloat() * 5f, 0.18f + r.nextFloat() * 0.32f};
        return out;
    }

    /** Three waves across two widths of the field, so a shift by one width wraps without a seam */
    private static Path[] lensLines(float fw, float fh) {
        Path[] out = new Path[3];
        float[] y = {0.32f, 0.55f, 0.76f}, amp = {0.07f, 0.09f, 0.06f};
        for (int i = 0; i < 3; i++) {
            Path p = new Path();
            for (int k = 0; k <= 128; k++) {
                float x = fw * 2 * k / 128f;
                double a = 2 * Math.PI * 2 * k / 128.0;   // one period a width
                float yy = fh * (y[i] + amp[i] * (float) Math.sin(a + i * 1.9) + amp[i] * 0.35f * (float) Math.sin(2 * a + i));
                if (k == 0) p.moveTo(x, yy); else p.lineTo(x, yy);
            }
            out[i] = p;
        }
        return out;
    }

    // ---- Contours: the rings of one hill, its peak in the field's middle (on the hinge on a Thor) ----

    private static void contours(Canvas c, float fw, float fh) {
        Path[] rings = made("rings", fw, fh, 0, () -> rings(fw, fh));
        for (int i = 0; i < rings.length; i++) {
            boolean index = i % 5 == 4;
            LINE.setColor(index ? 0xFF35434B : 0xFF263037);
            LINE.setStrokeWidth(index ? 1.8f : 1.3f);
            c.drawPath(rings[i], LINE);
        }
    }

    private static Path[] rings(float fw, float fh) {
        Path blob = new Path();
        blob.moveTo(100, 0);
        blob.cubicTo(100, 48, 66, 98, 12, 102);
        blob.cubicTo(-44, 106, -98, 66, -104, 12);
        blob.cubicTo(-110, -46, -74, -96, -20, -104);
        blob.cubicTo(38, -112, 100, -58, 100, 0);
        blob.close();
        float sc = (float) Math.hypot(fw, fh) / 1100f, cx = fw * 0.52f, cy = fh * 0.572f;
        Path[] out = new Path[18];
        Matrix m = new Matrix();
        for (int i = 0; i < out.length; i++) {
            m.reset();
            m.postScale((0.30f + 0.34f * i) * sc, (0.30f + 0.34f * i) * sc);
            m.postRotate(6 * i);
            m.postTranslate(cx - 2 * i * sc, cy - 2 * i * sc);
            out[i] = new Path();
            blob.transform(m, out[i]);
        }
        return out;
    }

    // ---- Horizon: the sky on the first screen, hills on the second, the sun on the hinge; small stars drift slowly ----

    private static final float[][] HSTARS = stars(40, 23, 0.72f);
    private static final int[] HILLS = {0xFF3A2140, 0xFF2A1631, 0xFF1F1026, 0xFF170C1D};

    private static void horizon(Canvas c, float fw, float fh, float hz, double t) {
        float s = fw / 731f;
        FILL.setShader(made("sky", fw, hz, 0, () -> new LinearGradient(0, 0, 0, hz, new int[] {0xFF140C26, 0xFF2C1740, 0xFF4B2247, 0xFF62304B}, new float[] {0, 0.55f, 0.85f, 1}, Shader.TileMode.CLAMP)));
        c.drawRect(0, 0, fw, hz + 19 * s + 1, FILL);   // down to the ground: the first ridge dips below the horizon
        FILL.setShader(made("glow", fw, hz, 0, () -> new RadialGradient(fw * 0.74f, hz, 210 * s, 0x4DFF9A5C, 0x00FF9A5C, Shader.TileMode.CLAMP)));
        c.drawRect(0, hz - 210 * s, fw, hz + 210 * s, FILL);
        FILL.setShader(null);
        FILL.setColor(0xFFF4E4F0);
        for (int i = 0; i < HSTARS.length; i++) {
            float[] st = HSTARS[i];
            float x = (float) ((st[0] * fw + t * 2.2) % fw), y = st[1] * hz;
            FILL.setAlpha((int) (255 * st[3] * (0.75 + 0.25 * Math.sin(t * 0.7 + i))));
            c.drawCircle(x, y, st[2] * 0.8f, FILL);
        }
        FILL.setAlpha(255);
        FILL.setColor(0xEBFFB36B);
        c.drawCircle(fw * 0.74f, hz + 1, 30 * s, FILL);
        Path[] hills = made("hills", fw, fh, hz, () -> hills(fw, fh, hz));
        FILL.setColor(0xFF150B1B);
        c.drawRect(0, hz + 19 * s, fw, Math.max(fh, hz + 20), FILL);
        for (int i = 0; i < hills.length; i++) { FILL.setColor(HILLS[i]); c.drawPath(hills[i], FILL); }
    }

    /** Four ridges, drawn for a 731 dp wide field whose horizon is at 411 dp, stretched to this field */
    private static Path[] hills(float fw, float fh, float hz) {
        float[][] tops = {
            {-200, 432, 0, 418, 80, 404, 170, 412, 260, 420, 330, 428, 420, 414, 510, 400, 600, 397, 700, 408, 760, 414, 800, 420, 931, 416},
            {-200, 500, 40, 470, 140, 462, 260, 486, 360, 503, 450, 520, 560, 492, 640, 472, 720, 458, 800, 470, 860, 474, 900, 476, 931, 476},
            {-200, 610, 60, 580, 200, 600, 320, 590, 420, 575, 520, 560, 640, 590, 710, 605, 780, 620, 860, 610, 900, 604, 920, 601, 931, 600},
            {-200, 722, 100, 700, 250, 730, 400, 712, 520, 701, 650, 690, 800, 703, 860, 708, 900, 712, 920, 714, 931, 715, 931, 715, 931, 715}};
        float sx = fw / 731f, below = Math.max(1, fh - hz) / 411f;
        Path[] out = new Path[tops.length];
        for (int i = 0; i < tops.length; i++) {
            float[] p = tops[i];
            Path path = new Path();
            path.moveTo(p[0] * sx, hz + (p[1] - 411) * below);
            for (int j = 2; j + 5 < p.length; j += 6)
                path.cubicTo(p[j] * sx, hz + (p[j + 1] - 411) * below, p[j + 2] * sx, hz + (p[j + 3] - 411) * below, p[j + 4] * sx, hz + (p[j + 5] - 411) * below);
            path.lineTo(931 * sx, hz + 700 * below);
            path.lineTo(-200 * sx, hz + 700 * below);
            path.close();
            out[i] = path;
        }
        return out;
    }

    // ---- Paper: a faint dot every 22 dp, one grid over both screens ----

    private static void paper(Canvas c, float ox, float oy, float vw, float vh, float d) {
        FILL.setShader(made("dots", d, 0, 0, () -> {
            int px = Math.max(1, Math.round(22 * d));
            Bitmap tile = Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888);
            Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
            p.setColor(0xFFCFC5B3);
            new Canvas(tile).drawCircle(px / 2f, px / 2f, 1.1f * d, p);
            BitmapShader dots = new BitmapShader(tile, Shader.TileMode.REPEAT, Shader.TileMode.REPEAT);
            Matrix m = new Matrix();
            m.setScale(1 / d, 1 / d);
            dots.setLocalMatrix(m);
            return dots;
        }));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(null);
    }

    // ---- Monochrome: charcoal silk. Soft folds of light drift very slowly across both screens, under a fine film grain and a soft vignette ----

    private static final Matrix SILK_AT = new Matrix();

    private static void mono(Canvas c, float ox, float oy, float fw, float fh, float vw, float vh, float d, double t) {
        FILL.setShader(made("mono", fw, fh, 0, () -> new LinearGradient(0, 0, fw * 0.3f, fh, 0xFF1C1C1C, 0xFF0C0C0C, Shader.TileMode.CLAMP)));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        Bitmap silk = made("silk", fw, fh, 0, () -> silk(fw, fh));
        // the cloth moves as if a slow air went under it: a sway, a little lift, a turn of a degree
        float sx = (float) (fw * 0.04 * Math.sin(2 * Math.PI * t / 83)), sy = (float) (fh * 0.03 * Math.cos(2 * Math.PI * t / 67));
        SILK_AT.setScale(fw * 1.2f / silk.getWidth(), fh * 1.2f / silk.getHeight());
        SILK_AT.postTranslate(-fw * 0.1f + sx, -fh * 0.1f + sy);
        SILK_AT.postRotate((float) (1.5 * Math.sin(2 * Math.PI * t / 97)), fw / 2, fh / 2);
        c.drawBitmap(silk, SILK_AT, BITMAP);
        FILL.setShader(made("mono-vignette", fw, fh, 0, () -> new RadialGradient(fw * 0.5f, fh * 0.45f, (float) Math.hypot(fw, fh) * 0.62f,
                new int[] {0x00000000, 0x00000000, 0x8C050505}, new float[] {0, 0.55f, 1}, Shader.TileMode.CLAMP)));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(made("mono-grain", d, 0, 0, () -> grain(d, 5, 0xFFFFFF, 16)));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(null);
    }

    /** The folds, made once at a quarter pixel per dp: wide soft bands of grey light along slow curves, blurred, a highlight on each crest */
    private static Bitmap silk(float fw, float fh) {
        float q = 0.25f;
        Bitmap b = Bitmap.createBitmap(Math.max(1, Math.round(fw * q)), Math.max(1, Math.round(fh * q)), Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(b);
        c.scale(q, q);
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setStyle(Paint.Style.STROKE);
        p.setStrokeCap(Paint.Cap.ROUND);
        float s = fh / 822f;
        float[][] folds = {   // y of the curve's start as a part of fh, its rise across the field, the bend, width dp, the light (0-255), the blur
                {0.10f, 0.26f, 0.18f, 150, 34, 60}, {0.30f, 0.22f, -0.16f, 110, 46, 40}, {0.47f, 0.30f, 0.14f, 170, 30, 70},
                {0.66f, 0.18f, -0.12f, 120, 40, 46}, {0.84f, 0.20f, 0.16f, 140, 28, 60}};
        for (float[] f : folds) {
            Path path = new Path();
            float y0 = f[0] * fh, rise = f[1] * fh, bend = f[2] * fh;
            path.moveTo(-0.1f * fw, y0 + rise);
            path.cubicTo(0.3f * fw, y0 + rise - bend, 0.6f * fw, y0 + bend, 1.1f * fw, y0);
            p.setMaskFilter(new BlurMaskFilter(f[5] * s, BlurMaskFilter.Blur.NORMAL));
            p.setStrokeWidth(f[3] * s);
            p.setColor(Color.argb((int) f[4], 200, 200, 200));
            c.drawPath(path, p);
            p.setMaskFilter(new BlurMaskFilter(f[5] * s * 0.35f, BlurMaskFilter.Blur.NORMAL));   // the crest, where the light catches
            p.setStrokeWidth(f[3] * s * 0.18f);
            p.setColor(Color.argb((int) (f[4] * 1.4f), 235, 235, 235));
            c.drawPath(path, p);
        }
        return b;
    }

    // ---- Liquid frost: frosted glass. Soft fields of icy colour flow slowly behind it, a fine frost grain, and a shine that passes over the glass ----

    /** Each field: where it circles (centre x, y and reach x, y as parts of the field), its two periods in s, its size x, y as parts, its colour */
    private static final float[][] ICE = {
            {0.22f, 0.20f, 0.14f, 0.10f, 61, 47, 0.55f, 0.38f}, {0.78f, 0.30f, 0.12f, 0.14f, 53, 71, 0.48f, 0.42f}, {0.45f, 0.56f, 0.18f, 0.10f, 67, 43, 0.60f, 0.34f},
            {0.80f, 0.78f, 0.12f, 0.10f, 49, 59, 0.44f, 0.40f}, {0.20f, 0.86f, 0.14f, 0.08f, 73, 37, 0.50f, 0.30f}};
    private static final int[] ICE_COLOURS = {0xE6FFFFFF, 0xCC9CC7EA, 0xB8C9BFF2, 0xB8A9E3D6, 0xD9FFFFFF};
    private static final Matrix AT = new Matrix();

    private static void frost(Canvas c, float ox, float oy, float fw, float fh, float vw, float vh, float d, double t) {
        FILL.setShader(made("frost", fw, fh, 0, () -> new LinearGradient(0, 0, fw * 0.4f, fh, new int[] {0xFFE9F1F8, 0xFFD5E3EE, 0xFFE0DDF0}, null, Shader.TileMode.CLAMP)));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        ellipses(c, ICE, ICE_COLOURS, fw, fh, t, "ice");
        // the glass: a slanted shine, white to clear, that passes slowly from one side to the other
        LinearGradient shine = made("frost-shine", fw, fh, 0, () -> new LinearGradient(0, 0, fw * 0.5f, fh * 0.29f,
                new int[] {0x00FFFFFF, 0x00FFFFFF, 0x59FFFFFF, 0x00FFFFFF, 0x00FFFFFF}, new float[] {0, 0.42f, 0.5f, 0.58f, 1}, Shader.TileMode.CLAMP));
        float pass = (float) (((t / 23.0) % 1.0) * 3 - 1);   // -1 to 2 widths: off the field, across it, off again, then a rest
        AT.setTranslate(pass * fw, pass * fh * 0.58f);
        shine.setLocalMatrix(AT);
        FILL.setShader(shine);
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(made("frost-grain", d, 0, 0, () -> grain(d, 7, 0xFFFFFF, 40)));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(null);
    }

    /** Soft elliptic fields of colour, each circling its place and turning slowly; a shared unit gradient per colour, placed by its matrix */
    private static void ellipses(Canvas c, float[][] fields, int[] colours, float fw, float fh, double t, String name) {
        for (int i = 0; i < fields.length; i++) {
            float[] f = fields[i];
            float x = fw * (f[0] + f[2] * (float) Math.sin(2 * Math.PI * t / f[4] + i)), y = fh * (f[1] + f[3] * (float) Math.cos(2 * Math.PI * t / f[5] + 1.3 * i));
            float rx = fw * f[6], ry = fh * f[7];
            int col = colours[i];
            RadialGradient g = made(name + i, 0, 0, 0, () -> new RadialGradient(0, 0, 1, new int[] {col, (col & 0x00FFFFFF) | ((col >>> 25) << 24), col & 0x00FFFFFF},
                    new float[] {0, 0.45f, 1}, Shader.TileMode.CLAMP));
            AT.setScale(rx, ry);
            AT.postRotate((float) (t * 3 + i * 47), 0, 0);
            AT.postTranslate(x, y);
            g.setLocalMatrix(AT);
            FILL.setShader(g);
            float r = Math.max(rx, ry);
            c.drawRect(x - r, y - r, x + r, y + r, FILL);
        }
        FILL.setShader(null);
    }

    /** A tile of random specks of one colour (up to alpha max), drawn at 1 px per screen pixel */
    private static BitmapShader grain(float d, long seed, int rgb, int max) {
        int px = Math.max(1, Math.round(96 * d));
        Bitmap tile = Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888);
        Random r = new Random(seed);
        int[] g = new int[px * px];
        for (int i = 0; i < g.length; i++) g[i] = (r.nextInt(max) << 24) | rgb;
        tile.setPixels(g, 0, px, 0, 0, px, px);
        BitmapShader s = new BitmapShader(tile, Shader.TileMode.REPEAT, Shader.TileMode.REPEAT);
        Matrix m = new Matrix();
        m.setScale(1 / d, 1 / d);
        s.setLocalMatrix(m);
        return s;
    }

    // ---- Iridescent: a holographic mesh. Large soft fields of a soap film's colours flow into each other over night, a thin rainbow shine passes ----

    private static final float[][] FILM_FIELDS = {
            {0.20f, 0.22f, 0.12f, 0.10f, 59, 41, 0.62f, 0.40f}, {0.80f, 0.28f, 0.10f, 0.12f, 47, 67, 0.55f, 0.42f}, {0.50f, 0.52f, 0.16f, 0.12f, 71, 53, 0.66f, 0.36f},
            {0.18f, 0.80f, 0.12f, 0.08f, 43, 61, 0.55f, 0.36f}, {0.82f, 0.82f, 0.10f, 0.10f, 65, 49, 0.58f, 0.38f}};
    private static final int[] FILM_COLOURS = {0x3DF0A8E8, 0x38B9A4FF, 0x338FE3E0, 0x30C6F0A8, 0x30FFC9A0};
    private static final Matrix SHEEN_AT = new Matrix();

    private static void iridescent(Canvas c, float ox, float oy, float fw, float fh, float vw, float vh, float d, double t) {
        FILL.setColor(0xFF0E0B16);
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        ellipses(c, FILM_FIELDS, FILM_COLOURS, fw, fh, t, "film");
        // the foil's shine: a thin band through the film's colours, slanted, passing slowly
        LinearGradient shine = made("film-shine", fw, fh, 0, () -> new LinearGradient(0, 0, fw * 0.5f, fh * 0.3f,
                new int[] {0x00F0A8E8, 0x00F0A8E8, 0x2EF0A8E8, 0x2EB9A4FF, 0x2E8FE3E0, 0x2EC6F0A8, 0x00C6F0A8, 0x00C6F0A8},
                new float[] {0, 0.40f, 0.45f, 0.48f, 0.52f, 0.55f, 0.60f, 1}, Shader.TileMode.CLAMP));
        float pass = (float) (((t / 29.0) % 1.0) * 3 - 1);
        SHEEN_AT.setTranslate(pass * fw, pass * fh * 0.6f);
        shine.setLocalMatrix(SHEEN_AT);
        FILL.setShader(shine);
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(made("film-grain", d, 0, 0, () -> grain(d, 9, 0xFFFFFF, 12)));
        c.drawRect(ox, oy, ox + vw, oy + vh, FILL);
        FILL.setShader(null);
    }

    /** n stars: {x, y as parts of the field (y up to maxY), radius dp, alpha}, the same every time */
    private static float[][] stars(int n, long seed, float maxY) {
        Random r = new Random(seed);
        float[][] out = new float[n][];
        for (int i = 0; i < n; i++)
            out[i] = new float[] {r.nextFloat(), r.nextFloat() * maxY, 0.6f + r.nextFloat() * 0.7f, 0.4f + r.nextFloat() * 0.45f};
        return out;
    }
}
