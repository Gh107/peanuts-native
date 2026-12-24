package dev.peanuts.companion;

import android.graphics.Matrix;
import android.graphics.RectF;
import android.graphics.RenderEffect;
import android.graphics.RuntimeShader;
import android.graphics.drawable.Drawable;
import android.os.Build;
import android.util.Log;
import android.widget.ImageView;

/**
 * Peanuts Native: the CRT filter on the companion's page (the second screen), when Settings › Graphics › CRT filter › "Also on the bottom screen" is on.
 * The top screen's look is drawn by the present (engine/gfx/vk_android/crt/crt.frag, DM_VK_CRT); the companion's page is an ImageView of a bitmap the host
 * rasterises (CompanionPage), so the same looks are drawn here as an AGSL RuntimeShader set on that view (RenderEffect, Android 13 and later). The shader is
 * crt.frag's math, kept in step with it by hand: change one, change the other. The look follows the top screen's choice for the game (CrtFilter), live.
 */
public final class CompanionCrt {
    private CompanionCrt() {}

    /** Whether this Android can draw it (RuntimeShader as a RenderEffect: API 33) */
    public static boolean supported() { return Build.VERSION.SDK_INT >= 33; }

    // crt.frag in AGSL. rect: the picture inside the view (FIT_CENTER); the rest of the view (black bars) is left as it is
    private static final String AGSL =
        "uniform shader content;\n" +
        "uniform float4 rect;\n" +   // the picture in view pixels: x, y, w, h
        "uniform float4 k;\n" +      // rows over the height, scanline strength, mask strength, curvature
        "uniform float4 k2;\n" +     // vignette strength, brightness, mask pitch in pixels, look (0 the CRT looks, 1 dot matrix, 2 LCD3x)
        "half4 main(float2 fc) {\n" +
        "  float2 p = fc - rect.xy;\n" +
        "  float2 l = p / rect.zw;\n" +
        "  if (l.x < 0.0 || l.y < 0.0 || l.x > 1.0 || l.y > 1.0) return content.eval(fc);\n" +
        "  float2 c = l * 2.0 - 1.0;\n" +
        "  c *= 1.0 + k.w * c.yx * c.yx;\n" +
        "  l = c * 0.5 + 0.5;\n" +
        "  float2 e = clamp((0.5 - abs(l - 0.5)) * rect.zw, 0.0, 1.0);\n" +
        "  float edge = e.x * e.y;\n" +
        "  if (edge <= 0.0) return half4(0.0, 0.0, 0.0, 1.0);\n" +
        "  float3 col = content.eval(rect.xy + l * rect.zw).rgb;\n" +
        "  if (k2.w > 1.5) {\n" +
        "    float2 a = p * (k.x / rect.w) * 6.2831853;\n" +
        "    float yf = (16.0 + sin(a.y)) / 17.0;\n" +
        "    float3 xf = (4.0 + sin(a.x + 3.1415927 * float3(0.5, 0.5 - 2.0 / 3.0, 0.5 - 4.0 / 3.0))) / 5.0;\n" +
        "    return half4(half3(clamp(col * yf * xf, 0.0, 1.0) * edge), 1.0);\n" +
        "  }\n" +
        "  if (k2.w > 0.5) {\n" +
        "    float2 f = fract(p * (k.x / rect.w));\n" +
        "    float b = mix(1.05, 0.95, dot(col, float3(0.30, 0.59, 0.11)));\n" +
        "    float w = 0.0;\n" +
        "    for (int y = -1; y <= 1; y++) { for (int x = -1; x <= 1; x++) { w += exp(-2.4 * length(f - float2(float(x), float(y)) - 0.5) * b); } }\n" +
        "    float3 mid = col * exp(-2.4 * length(f - 0.5) * b);\n" +
        "    return half4(half3(clamp(mix(1.2 * mid, col * w, 0.65), 0.0, 1.0) * edge), 1.0);\n" +
        "  }\n" +
        "  col = col * col;\n" +
        "  float lum = dot(col, float3(0.299, 0.587, 0.114));\n" +
        "  float f = fract(l.y * k.x) - 0.5;\n" +
        "  float sigma = mix(0.22, 0.42, sqrt(lum));\n" +
        "  float beam = exp(-0.5 * (f * f) / (sigma * sigma));\n" +
        "  col *= mix(1.0, beam * 1.25, k.y);\n" +
        "  if (k.z > 0.0) {\n" +
        "    float s = fract(p.x / k2.z) * 3.0;\n" +
        "    float3 mk = float3(s < 1.0 ? 1.0 : 0.0, (s >= 1.0 && s < 2.0) ? 1.0 : 0.0, s >= 2.0 ? 1.0 : 0.0);\n" +
        "    col *= mix(float3(1.0), mk * 2.0 + 0.25, k.z);\n" +
        "  }\n" +
        "  float v = 16.0 * l.x * l.y * (1.0 - l.x) * (1.0 - l.y);\n" +
        "  col *= mix(1.0, pow(clamp(v, 0.0, 1.0), 0.35), k2.x);\n" +
        "  col = sqrt(clamp(col * k2.y, 0.0, 1.0));\n" +
        "  return half4(half3(col * edge), 1.0);\n" +
        "}\n";

    /** the present's looks (rt-vk-backend present/passes.rs), by DM_VK_CRT: rows, scanline strength, mask strength, curvature, vignette, brightness, look */
    static final float[][] LOOKS = {{0}, {360, 0.55f, 0, 0, 0, 1.20f, 0}, {270, 0.70f, 0.30f, 0, 0.20f, 1.40f, 0}, {270, 0.70f, 0.30f, 0.035f, 0.40f, 1.45f, 0},
                                    {270, 0, 0, 0, 0, 1, 1}, {180, 0, 0, 0, 0, 1, 2}};

    /** The rows a look draws over a picture h pixels high: at most one per 3 pixels, as the present keeps them */
    static float rows(int mode, float h) { return Math.max(1f, Math.min(LOOKS[mode][0], h / 3f)); }

    /** the present's mask pitch: one red, green and blue stripe over 3 pixels, 4 on a dense picture */
    static float maskPitch(float w, float h) { return w >= 2400 || h >= 1400 ? 4f : 3f; }

    private static boolean failed;   // the shader did not compile on this phone: logged once, never tried again

    /** Sets the look (a DM_VK_CRT value; 0 or unsupported: none) on the page; called again when the look or the picture's place changes */
    static void apply(ImageView page, int mode) {
        if (!supported() || failed) return;
        if (mode <= 0 || mode >= LOOKS.length) { page.setRenderEffect(null); return; }
        RectF r = picture(page);
        if (r == null || r.width() < 3 || r.height() < 3) { page.setRenderEffect(null); return; }
        try {
            RuntimeShader s = new RuntimeShader(AGSL);
            float[] L = LOOKS[mode];
            s.setFloatUniform("rect", r.left, r.top, r.width(), r.height());
            s.setFloatUniform("k", rows(mode, r.height()), L[1], L[2], L[3]);
            s.setFloatUniform("k2", L[4], L[5], maskPitch(r.width(), r.height()), L[6]);
            page.setRenderEffect(RenderEffect.createRuntimeShaderEffect(s, "content"));
        } catch (RuntimeException e) {
            failed = true;
            page.setRenderEffect(null);
            Log.w("peanuts", "[RED] CRT filter on the bottom screen: the shader could not be made (" + e + "); the page is shown without it");
        }
    }

    /** Where the bitmap is drawn in the view (its FIT_CENTER box), in view pixels */
    private static RectF picture(ImageView page) {
        Drawable d = page.getDrawable();
        if (d == null || d.getIntrinsicWidth() <= 0 || d.getIntrinsicHeight() <= 0) return null;
        RectF r = new RectF(0, 0, d.getIntrinsicWidth(), d.getIntrinsicHeight());
        Matrix m = page.getImageMatrix();
        if (m != null) m.mapRect(r);
        r.offset(page.getPaddingLeft(), page.getPaddingTop());
        return r;
    }
}
