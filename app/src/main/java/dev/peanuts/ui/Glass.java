package dev.peanuts.ui;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorFilter;
import android.graphics.LinearGradient;
import android.graphics.Outline;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.RenderEffect;
import android.graphics.RenderNode;
import android.graphics.Shader;
import android.graphics.drawable.Drawable;
import android.os.Build;
import android.util.Log;
import android.view.View;
import android.view.ViewTreeObserver;

import dev.peanuts.app.R;

/**
 * The glass materials of {@link ThemeParts}: drawables a builder puts on a view as its background.
 * <ul>
 * <li>{@link Frost}: the fill laid see-through, a light along its top and a rim lit from above. Reads nothing behind it, so it costs a plain shape.</li>
 * <li>{@link Gloss}: the fill as it is, with the same light and rim: a bead of coloured glass (the primary button, a picked tab, a progress bar's fill).</li>
 * <li>{@link Slab}: the theme's background seen through the surface. The piece of the background under the view is painted again (Backdrop.paint, the
 * same field and the same moment the background view drew) into a RenderNode, and a RuntimeShader bends it: a rounded-rect distance field gives the
 * surface a round bevel at its rim, the rim pulls the picture in from further inside, red and blue part along the bevel's slope (a coloured fringe),
 * the rim catches light more the steeper it is (Fresnel) and most along the top, and a tint keeps the words on it readable. Android 13 and newer;
 * Android 12 sees the piece blurred under the tint (frost); without a background in the window (a dialog's window, a software canvas) the slab draws
 * as Frost.</li>
 * <li>{@link Rim}: a light round a cover's picture, {@link Ring}: the controller's ring of glass.</li>
 * </ul>
 * A slab draws again only when something it shows changed: its view moved on screen (a scroll, a page coming in) or the background under it moved
 * ({@link #watch}; at most 30 times a second, the background drifts slowly). With a still background and nothing moving no frame is drawn.
 */
public final class Glass {
    private Glass() {}

    private static final String TAG = "PeanutsGlass";

    /** How much of the card's colour lies over the background in a slab's middle (its rim gets a third of it), so quiet text keeps 4.5:1 over the
     *  brightest part of Lens's field where words sit (test_themes) */
    static final float READ = 0.40f;
    /** The same where a slab cannot read the background (Frost in its place): the tint carries the words alone */
    static final float READ_FALLBACK = 0.88f;

    private static float dp(Context c) { return c.getResources().getDisplayMetrics().density; }

    private static boolean light(Context c) { return Themes.light(c, Themes.current(c)); }

    private static int alpha(int color, float a) { return (Math.round(Math.max(0f, Math.min(1f, a)) * 255) << 24) | (color & 0x00FFFFFF); }

    /** A rounded rect's path and the radius it really has (a capsule's is half the short side) */
    private static float shape(Path path, RectF r, float radius) {
        float rad = Math.min(radius, Math.min(r.width(), r.height()) / 2f);
        path.reset();
        path.addRoundRect(r, rad, rad, Path.Direction.CW);
        return rad;
    }

    /** The rim: a hairline, bright where the light comes from (above, a little from the left), faint round the far side */
    private static LinearGradient rim(RectF r, boolean light) {
        return new LinearGradient(r.left, r.top, r.left + r.width() * 0.35f, r.bottom,
                new int[] {light ? 0xF2FFFFFF : 0xB3FFFFFF, light ? 0x80FFFFFF : 0x33FFFFFF, light ? 0x4DFFFFFF : 0x14FFFFFF},
                new float[] {0f, 0.45f, 1f}, Shader.TileMode.CLAMP);
    }

    /** The light along the top: white fading out before the middle */
    private static LinearGradient sheen(RectF r, int topAlpha) {
        return new LinearGradient(0, r.top, 0, r.top + r.height() * 0.55f, topAlpha << 24 | 0xFFFFFF, 0x00FFFFFF, Shader.TileMode.CLAMP);
    }

    /** What every glass drawable shares: the rounded shape, its outline (for a clip, a shadow and a ripple's mask) and the rim */
    abstract static class Shape extends Drawable {
        final float radius, stroke;
        final boolean light;
        final Path path = new Path();
        final RectF r = new RectF();
        final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG), edge = new Paint(Paint.ANTI_ALIAS_FLAG);
        float rad;
        private int alpha = 255, color;

        Shape(Context c, float radius) {
            this.radius = radius;
            stroke = Math.max(1f, dp(c));
            light = light(c);
            edge.setStyle(Paint.Style.STROKE);
            edge.setStrokeWidth(stroke);
        }

        @Override protected void onBoundsChange(Rect b) {
            r.set(b);
            r.inset(stroke / 2f, stroke / 2f);
            rad = shape(path, r, radius);
            edge.setShader(rim(r, light));
            shaped(b);
        }

        /** The bounds changed: the shaders that depend on them made again */
        void shaped(Rect b) {}

        void drawRim(Canvas c) { c.drawPath(path, edge); }

        @Override public void getOutline(Outline o) {
            Rect b = getBounds();
            o.setRoundRect(b, Math.min(radius, Math.min(b.width(), b.height()) / 2f));
            o.setAlpha(Color.alpha(color) / 255f);
        }

        /** The fill's colour, its own alpha kept apart from the drawable's (setAlpha multiplies it) */
        void color(int argb) { color = argb; fill.setColor(argb); fill.setAlpha(Math.round(Color.alpha(argb) * alpha / 255f)); }

        @Override public void setAlpha(int a) { alpha = a; color(color); edge.setAlpha(a); invalidateSelf(); }
        @Override public int getAlpha() { return alpha; }
        @Override public void setColorFilter(ColorFilter cf) { fill.setColorFilter(cf); edge.setColorFilter(cf); invalidateSelf(); }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }

    /**
     * Frosted: the fill see-through (or, for an outline, a faint white), the light along the top and the rim. An edge of 2 dp or more (a field that has the
     * focus, a picked swatch) keeps its own colour and width as the rim, so what it marks still shows; a hairline becomes the lit rim
     */
    static final class Frost extends Shape {
        private final Paint top = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final int topAlpha, edgeColor;

        Frost(Context c, int fill, float radius, int outline, int outlinePx) { this(c, fill, radius, outline, outlinePx, false); }

        /** exact: the fill as given, its alpha too (a window's own background, Toasts), not laid see-through here */
        Frost(Context c, int fill, float radius, int outline, int outlinePx, boolean exact) {
            super(c, radius);
            int base = exact ? fill : Color.alpha(fill) == 0 ? (light ? 0x59FFFFFF : 0x14FFFFFF) : alpha(fill, (Color.alpha(fill) / 255f) * (light ? 0.62f : 0.55f));
            color(base);
            topAlpha = light ? 0x40 : 0x1A;
            edgeColor = outlinePx >= 2f * dp(c) && Color.alpha(outline) != 0 ? outline : 0;
            if (edgeColor != 0) edge.setStrokeWidth(outlinePx);
        }

        Frost(Context c, int fill, float radius) { this(c, fill, radius, 0, 0); }

        @Override void drawRim(Canvas c) {
            if (edgeColor == 0) { super.drawRim(c); return; }
            edge.setShader(null);
            edge.setColor(edgeColor);
            c.drawPath(path, edge);
        }

        @Override void shaped(Rect b) { top.setShader(sheen(r, topAlpha)); }

        @Override public void draw(Canvas c) {
            if (getBounds().isEmpty()) return;
            c.drawPath(path, fill);
            c.drawPath(path, top);
            drawRim(c);
        }
    }

    /** Gloss: the fill itself, lit along its top, with the rim */
    static final class Gloss extends Shape {
        private final Paint top = new Paint(Paint.ANTI_ALIAS_FLAG);

        Gloss(Context c, int fill, float radius) {
            super(c, radius);
            color(fill);
        }

        @Override void shaped(Rect b) { top.setShader(sheen(r, 0x47)); }

        @Override public void draw(Canvas c) {
            if (getBounds().isEmpty()) return;
            c.drawPath(path, fill);
            c.drawPath(path, top);
            drawRim(c);
        }
    }

    /** A cover's rim: the light round its picture and a faint sheen across its top corner; the picture under it is not touched */
    static final class Rim extends Shape {
        private final Paint top = new Paint(Paint.ANTI_ALIAS_FLAG);

        Rim(Context c, float radius) { super(c, radius); }

        @Override void shaped(Rect b) {
            top.setShader(new LinearGradient(r.left, r.top, r.left + r.width() * 0.5f, r.top + r.height() * 0.5f, 0x2EFFFFFF, 0x00FFFFFF, Shader.TileMode.CLAMP));
        }

        @Override public void draw(Canvas c) {
            if (getBounds().isEmpty()) return;
            c.drawPath(path, top);
            drawRim(c);
        }

        @Override public void getOutline(Outline o) { Rect b = getBounds(); o.setRoundRect(b, Math.min(radius, Math.min(b.width(), b.height()) / 2f)); o.setAlpha(0f); }
    }

    // ---- The ring of glass (the controller's focus) ----

    /**
     * The focus as a ring of glass: a soft glow in the accent outside it, a tube lit white along its top fading into the accent below, a dark hairline inside
     * it so it shows on a light surface and on the accent itself (a yellow button) too, and a bright fleck where the light hits. alpha 0 to 1
     */
    static final class RingPaint {
        private final Paint glow = new Paint(Paint.ANTI_ALIAS_FLAG), tube = new Paint(Paint.ANTI_ALIAS_FLAG), inner = new Paint(Paint.ANTI_ALIAS_FLAG),
                fleck = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF at = new RectF();
        private final float d;
        private final int accent;
        private float shadedTop = Float.NaN, shadedBottom = Float.NaN;

        RingPaint(Context c) {
            d = dp(c);
            accent = c.getColor(R.color.pn_accent);
            for (Paint p : new Paint[] {glow, tube, inner, fleck}) p.setStyle(Paint.Style.STROKE);
            tube.setStrokeWidth(3f * d);
            inner.setStrokeWidth(Math.max(1f, 1.2f * d));
            inner.setColor(0xCC0B0F1A);
            fleck.setStrokeWidth(1.4f * d);
            fleck.setStrokeCap(Paint.Cap.ROUND);
        }

        /** r: the ring's middle line; radius its corners */
        void draw(Canvas c, RectF r, float radius, float alpha) {
            if (alpha <= 0.01f || r.isEmpty()) return;
            float rad = Math.min(radius, Math.min(r.width(), r.height()) / 2f);
            for (int i = 3; i >= 1; i--) {   // the glow: three wider, fainter strokes outside (a blur mask would draw in software)
                glow.setStrokeWidth((3f + i * 3f) * d);
                glow.setColor(alpha(accent, alpha * (0.10f / i + 0.03f)));
                at.set(r);
                at.inset(-i * 1.2f * d, -i * 1.2f * d);
                c.drawRoundRect(at, rad + i * 1.2f * d, rad + i * 1.2f * d, glow);
            }
            if (r.top != shadedTop || r.bottom != shadedBottom) {
                tube.setShader(new LinearGradient(0, r.top, 0, r.bottom, new int[] {0xFFFFFFFF, accent, accent}, new float[] {0f, 0.45f, 1f}, Shader.TileMode.CLAMP));
                shadedTop = r.top;
                shadedBottom = r.bottom;
            }
            tube.setAlpha(Math.round(255 * alpha));
            c.drawRoundRect(r, rad, rad, tube);
            at.set(r);
            at.inset(2.1f * d, 2.1f * d);
            inner.setAlpha(Math.round(0xCC * alpha));
            float ir = Math.max(0f, rad - 2.1f * d);
            c.drawRoundRect(at, ir, ir, inner);
            fleck.setColor(alpha(0xFFFFFFFF, alpha * 0.9f));   // where the light hits: a short bright stroke on the top left corner
            float x = r.left + rad * 0.35f, y = r.top + rad * 0.35f;
            if (rad > 4 * d) c.drawArc(r.left, r.top, r.left + 2 * rad, r.top + 2 * rad, 200f, 45f, false, fleck);
            else c.drawLine(x, r.top, x + 10 * d, r.top, fleck);
        }
    }

    /** The ring of glass on one view (ThemeParts.focusFrame: a focused view's foreground, a dialog list's selection), drawn inside its bounds */
    static final class Ring extends Drawable {
        private final RingPaint paint;
        private final float radius, inset;
        private final RectF r = new RectF();
        private int alpha = 255;

        Ring(Context c, float radius) {
            paint = new RingPaint(c);
            this.radius = radius;
            inset = 2.5f * dp(c);
        }

        @Override public void draw(Canvas c) {
            Rect b = getBounds();
            if (b.isEmpty()) return;
            r.set(b);
            r.inset(inset, inset);
            paint.draw(c, r, radius, alpha / 255f);
        }

        @Override public void setAlpha(int a) { alpha = a; invalidateSelf(); }
        @Override public void setColorFilter(ColorFilter cf) {}
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }

    // ---- The slab: the background through the surface ----

    /**
     * The shader. The panel lies at (pad, pad) in a piece of the background a pad larger all round (the rim reads from outside the panel too). Lengths in
     * pixels. The surface is a slab with a round bevel bevel wide: flat in the middle, curving down to its edge. Light passing through bends with the
     * bevel's slope, so the rim pulls the picture in from further inside (bend at the steepest), red and blue part along the slope (split), and the
     * middle magnifies a little (zoom). A light from the top left gives the rim a bright edge and a glint where it faces the light, the lower rim a shade
     * (shine). The tint (premultiplied, its alpha in a) is dense in the middle, where words sit, and thin at the rim, so the edge stays clear glass
     */
    static final String AGSL =
            "uniform shader back;\n" +
            "uniform float2 size;\n" +
            "uniform float pad;\n" +
            "uniform float radius;\n" +
            "uniform float bevel;\n" +
            "uniform float bend;\n" +
            "uniform float split;\n" +
            "uniform float zoom;\n" +
            "uniform float shine;\n" +
            "uniform float4 tint;\n" +
            "float box(float2 p, float2 b, float r) {\n" +
            "    float2 q = abs(p) - b + float2(r);\n" +
            "    return length(max(q, float2(0.0))) + min(max(q.x, q.y), 0.0) - r;\n" +
            "}\n" +
            "float3 at(float2 xy) {\n" +
            "    float2 hi = size + float2(2.0 * pad) - float2(0.5);\n" +
            "    return float3(back.eval(clamp(xy, float2(0.5), hi)).rgb);\n" +
            "}\n" +
            "half4 main(float2 xy) {\n" +
            "    float2 h = size * 0.5;\n" +
            "    float2 p = xy - float2(pad) - h;\n" +
            "    float r = min(radius, min(h.x, h.y));\n" +
            "    float d = box(p, h, r);\n" +
            "    if (d > 0.5) return half4(0.0);\n" +
            "    float inside = max(-d, 0.0);\n" +
            "    float2 g = float2(box(p + float2(1.0, 0.0), h, r) - box(p - float2(1.0, 0.0), h, r),\n" +
            "                      box(p + float2(0.0, 1.0), h, r) - box(p - float2(0.0, 1.0), h, r));\n" +
            "    float gl = length(g);\n" +
            "    float2 n = gl > 0.0001 ? g / gl : float2(0.0);\n" +
            "    float k = clamp(1.0 - inside / bevel, 0.0, 1.0);\n" +
            "    float slope = k / sqrt(max(1.0 - k * k, 0.01));\n" +
            "    float s = min(slope, 6.0) / 6.0;\n" +
            "    float3 N = normalize(float3(n * min(slope, 6.0), 1.0));\n" +
            "    float2 from = float2(pad) + h + p * (1.0 - zoom) - n * bend * s;\n" +
            "    float2 c = n * split * (0.25 + 0.75 * s);\n" +
            "    float3 col = float3(at(from + c).r, at(from).g, at(from - c).b);\n" +
            "    float depth = smoothstep(0.0, bevel * 0.6, inside);\n" +
            "    float ta = tint.a * (0.3 + 0.7 * depth);\n" +
            "    col = col * (1.0 - ta) + tint.rgb * (ta / max(tint.a, 0.001));\n" +
            "    float3 L = normalize(float3(-0.45, -0.75, 0.5));\n" +
            "    float glint = pow(max(dot(N, L), 0.0), 18.0) * s;\n" +
            "    float fres = pow(1.0 - N.z, 2.0);\n" +
            "    float facing = clamp(0.5 - 0.6 * n.y - 0.35 * n.x, 0.0, 1.0);\n" +
            "    float edge = 1.0 - smoothstep(0.0, 1.8, inside);\n" +
            "    col += float3(shine * (glint * 0.9 + fres * 0.35 * facing + edge * (0.25 + 0.6 * facing)));\n" +
            "    col *= 1.0 - shine * 0.28 * fres * clamp(0.5 + 0.6 * n.y, 0.0, 1.0);\n" +
            "    return half4(half3(col), 1.0);\n" +
            "}\n";

    /** The shader's effect for one size, Android 13 and newer only (RuntimeShader) */
    @android.annotation.TargetApi(33)
    private static final class Bender {
        private final android.graphics.RuntimeShader shader = new android.graphics.RuntimeShader(AGSL);

        RenderEffect effect(int w, int h, float pad, float radius, float d, int tint, float blur) {
            float half = Math.min(w, h) * 0.5f;
            shader.setFloatUniform("size", w, h);
            shader.setFloatUniform("pad", pad);
            shader.setFloatUniform("radius", radius);
            shader.setFloatUniform("bevel", Math.max(1f, Math.min(30f * d, half * 0.9f)));
            shader.setFloatUniform("bend", Math.min(26f * d, half * 0.8f));
            shader.setFloatUniform("split", 5f * d);
            shader.setFloatUniform("zoom", 0.05f);
            shader.setFloatUniform("shine", 0.85f);
            float a = Color.alpha(tint) / 255f;
            shader.setFloatUniform("tint", Color.red(tint) / 255f * a, Color.green(tint) / 255f * a, Color.blue(tint) / 255f * a, a);
            RenderEffect bend = RenderEffect.createRuntimeShaderEffect(shader, "back");
            return blur > 0.5f ? RenderEffect.createChainEffect(bend, RenderEffect.createBlurEffect(blur, blur, Shader.TileMode.CLAMP)) : bend;   // blurred first, then bent
        }
    }

    private static boolean benderFailed;

    /** The background through a surface, see the class's words */
    static final class Slab extends Shape {
        private final Context ctx;
        private final int tint, fallback;
        private final Paint tintPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final float d, pad;
        private RenderNode node;
        private Object bender;   // a Bender, made on the first draw on Android 13 and newer
        private int effectW = -1, effectH = -1;
        private float effectR = -1;
        private final Frost frost;
        private final Rect seen = new Rect(), piece = new Rect();

        Slab(Context c, int fill, float radius) {
            super(c, radius);
            ctx = c;
            d = dp(c);
            pad = 30f * d;   // the rim reads from as far out as it bends
            int card = Color.alpha(fill) == 0 ? c.getColor(R.color.pn_card) : fill;
            tint = alpha(card, READ);
            fallback = alpha(card, READ_FALLBACK);
            color(fallback);
            tintPaint.setColor(tint);
            frost = new Frost(c, fallback, radius, 0, 0, true);
        }

        @Override void shaped(Rect b) { frost.setBounds(b); }

        @Override public void draw(Canvas c) {
            Rect b = getBounds();
            if (b.isEmpty()) return;
            View host = host(this);
            if (host == null || !c.isHardwareAccelerated() || !through(c, host, b)) { frost.draw(c); return; }
            if (Build.VERSION.SDK_INT < 33 || bender == null) {   // Android 12, or no shader: the piece blurred, the tint over it, the rim
                c.drawPath(path, tintPaint);
                drawRim(c);
            }
        }

        /** The background's piece under b, bent (or blurred), clipped to the shape. False when the window has no background to read */
        private boolean through(Canvas c, View host, Rect b) {
            double[] f = Backdrop.field(host);
            if (f == null) return false;
            watch(host);
            if (!host.getLocalVisibleRect(seen)) return false;   // scrolled out of sight: no layer kept for it (a list of every game has hundreds)
            b = near(b, seen, host.getRootView().getWidth(), host.getRootView().getHeight());
            int w = b.width(), h = b.height(), pw = (int) Math.ceil(w + 2 * pad), ph = (int) Math.ceil(h + 2 * pad);
            try {
                if (node == null) node = new RenderNode("peanuts-glass");
                node.setPosition(0, 0, pw, ph);
                Canvas rc = node.beginRecording(pw, ph);
                try {
                    Backdrop.paint(rc, ctx, Themes.current(ctx), (float) f[0] + (b.left - pad) / d, (float) f[1] + (b.top - pad) / d, (float) f[2], (float) f[3], (float) f[4], pw / d, ph / d, d, f[5]);
                } finally { node.endRecording(); }
                if (w != effectW || h != effectH || rad != effectR) {
                    node.setRenderEffect(effect(w, h));
                    effectW = w; effectH = h; effectR = rad;
                }
                int save = c.save();
                c.clipPath(path);
                c.translate(b.left - pad, b.top - pad);
                c.drawRenderNode(node);
                c.restoreToCount(save);
                return true;
            } catch (RuntimeException e) {
                Log.w(TAG, "glass: " + e);
                return false;
            }
        }

        /**
         * The part of b that is painted: b itself, or for a panel larger than the window (the card of a long list) a piece round what shows, with ends far
         * enough outside that their rim is not seen. The GPU has no layer for a whole one: past its largest texture the glass was gone
         */
        private Rect near(Rect b, Rect shows, int rw, int rh) {
            int out = (int) Math.ceil(2 * pad), w = Math.min(b.width(), rw + 2 * out), h = Math.min(b.height(), rh + 2 * out);
            int x = Math.max(b.left, Math.min(shows.left - out, b.right - w)), y = Math.max(b.top, Math.min(shows.top - out, b.bottom - h));
            piece.set(x, y, x + w, y + h);
            return piece;
        }

        private RenderEffect effect(int w, int h) {
            if (Build.VERSION.SDK_INT >= 33 && !benderFailed) {
                try {
                    if (bender == null) bender = new Bender();
                    return ((Bender) bender).effect(w, h, pad, rad, d, tint, 2f * d);
                } catch (RuntimeException e) {   // a driver that cannot make the shader: blurred glass from now on
                    benderFailed = true;
                    bender = null;
                    Log.w(TAG, "glass shader: " + e);
                }
            }
            return RenderEffect.createBlurEffect(9f * d, 9f * d, Shader.TileMode.CLAMP);
        }
    }

    /** The view a drawable is on: its callback, through any drawable that holds it (a ripple, a state list, a layer) */
    static View host(Drawable d) {
        Object cb = d.getCallback();
        for (int i = 0; i < 8 && cb instanceof Drawable; i++) cb = ((Drawable) cb).getCallback();
        return cb instanceof View ? (View) cb : null;
    }

    // ---- Drawing again when what shows through moved ----

    /** The views with a slab, by their window's root, and where each was on screen when it last drew */
    private static final java.util.Map<View, java.util.WeakHashMap<View, Long>> HOSTS = new java.util.WeakHashMap<>();
    private static final int[] AT = new int[2];
    private static final Rect SEEN = new Rect();
    /** How often glass follows a moving background at most (ms) */
    static final long LIVE_MS = 33;
    /** In HOSTS for a view that is out of sight */
    private static final long OFF = Long.MIN_VALUE;

    private static long place(View v) {
        if (!v.getGlobalVisibleRect(SEEN)) return OFF;
        v.getLocationOnScreen(AT);
        return ((long) AT[0] << 32) | (AT[1] & 0xFFFFFFFFL);
    }

    /**
     * A view drew a slab: from now on, before each frame of its window, it draws again when it moved on screen or when the window's background moved in this
     * frame (Backdrop.live). One listener per window; it does nothing in a frame where neither happened, and asks for no frame of its own
     */
    static void watch(View host) {
        View root = host.getRootView();
        java.util.WeakHashMap<View, Long> hosts = HOSTS.get(root);
        if (hosts == null) {
            hosts = new java.util.WeakHashMap<>();
            HOSTS.put(root, hosts);
            java.util.WeakHashMap<View, Long> mine = hosts;
            java.lang.ref.WeakReference<View> rootRef = new java.lang.ref.WeakReference<>(root);
            root.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
                private long liveAt;

                @Override public boolean onPreDraw() {
                    View r = rootRef.get();
                    if (r == null) return true;
                    // the background drifts a few pixels a second: following it at most 30 times a second looks the same and costs a quarter (a
                    // panel that moved, a scroll, still draws in its frame)
                    long now = android.os.SystemClock.uptimeMillis();
                    boolean live = now - liveAt >= LIVE_MS && Backdrop.live(r);
                    if (live) liveAt = now;
                    for (java.util.Map.Entry<View, Long> e : mine.entrySet()) {
                        View v = e.getKey();
                        if (v == null || !v.isAttachedToWindow() || !v.isShown()) continue;
                        long at = place(v);
                        Long was = e.getValue();
                        if (live && at != OFF || was == null || was != at) { e.setValue(at); v.invalidate(); }   // also once as it goes out of sight: its layer goes
                    }
                    return true;
                }
            });
        }
        if (!hosts.containsKey(host)) hosts.put(host, place(host));
    }
}
