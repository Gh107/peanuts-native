"""Prewarm 2.0 Android UI and weak JNI bridge tests (Track 21B).

Verifies:
1. Wiring of the 9-int nxhost_prewarm_status contract across nxlaunch.c, Native.java, GameActivity.java, and PrepareCover.java.
2. Pure formatting and state helpers directly on the real PrepareCover.java compiled with minimal stubs on the JVM.
"""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
NXLAUNCH = REPO / 'app/src/main/cpp/nxlaunch.c'
NATIVE = REPO / 'app/src/main/java/dev/peanuts/app/Native.java'
GAME_ACT = REPO / 'app/src/main/java/dev/peanuts/app/GameActivity.java'
PREPARE = REPO / 'app/src/main/java/dev/peanuts/ui/PrepareCover.java'

STUBS = {
    'android/animation/ValueAnimator.java': '''package android.animation;
public class ValueAnimator {
    public static final int INFINITE = -1;
    public interface AnimatorUpdateListener { void onAnimationUpdate(ValueAnimator v); }
    public static boolean areAnimatorsEnabled() { return false; }
    public static ValueAnimator ofFloat(float... v) { return new ValueAnimator(); }
    public void setDuration(long d) {}
    public void setRepeatCount(int c) {}
    public void setInterpolator(Object i) {}
    public void addUpdateListener(AnimatorUpdateListener l) {}
    public void start() {}
    public void cancel() {}
    public Object getAnimatedValue() { return 0f; }
}
''',
    'android/view/animation/LinearInterpolator.java': '''package android.view.animation;
public class LinearInterpolator {}
''',
    'android/content/res/Configuration.java': '''package android.content.res;
public class Configuration { public int screenWidthDp = 731, screenHeightDp = 411; }
''',
    'android/util/DisplayMetrics.java': '''package android.util;
public class DisplayMetrics { public float density = 2f; }
''',
    'android/content/res/Resources.java': '''package android.content.res;
import android.util.DisplayMetrics;
public class Resources {
    public Configuration getConfiguration() { return new Configuration(); }
    public DisplayMetrics getDisplayMetrics() { return new DisplayMetrics(); }
}
''',
    'android/content/Context.java': '''package android.content;
import android.content.res.Resources;
import java.io.File;
public class Context {
    public Resources getResources() { return new Resources(); }
    public File getFilesDir() { return new File("."); }
}
''',
    'android/app/Activity.java': '''package android.app;
import android.content.Context;
public class Activity extends Context {}
''',
    'android/graphics/Bitmap.java': '''package android.graphics;
public class Bitmap {}
''',
    'android/graphics/BitmapFactory.java': '''package android.graphics;
public class BitmapFactory {
    public static class Options { public boolean inJustDecodeBounds; public int inSampleSize, outWidth, outHeight; }
    public static Bitmap decodeFile(String p, Options o) { return null; }
}
''',
    'android/graphics/Canvas.java': '''package android.graphics;
public class Canvas {
    public void save() {}
    public void restore() {}
    public void translate(float x, float y) {}
    public void scale(float x, float y) {}
    public void rotate(float deg, float px, float py) {}
}
''',
    'android/graphics/Outline.java': '''package android.graphics;
public class Outline { public void setRoundRect(int l, int t, int r, int b, float rad) {} }
''',
    'android/graphics/drawable/Drawable.java': '''package android.graphics.drawable;
public class Drawable {}
''',
    'android/graphics/drawable/GradientDrawable.java': '''package android.graphics.drawable;
public class GradientDrawable extends Drawable {}
''',
    'android/view/Gravity.java': '''package android.view;
public class Gravity {
    public static final int CENTER = 17, CENTER_HORIZONTAL = 1, CENTER_VERTICAL = 16;
    public static final int TOP = 48, BOTTOM = 80, END = 8388613;
}
''',
    'android/view/ViewOutlineProvider.java': '''package android.view;
import android.graphics.Outline;
public abstract class ViewOutlineProvider { public abstract void getOutline(View v, Outline o); }
''',
    'android/view/View.java': '''package android.view;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
public class View {
    public static final int VISIBLE = 0, GONE = 8, LAYER_TYPE_SOFTWARE = 1, IMPORTANT_FOR_ACCESSIBILITY_NO = 2;
    public interface OnClickListener { void onClick(View v); }
    public View(Context c) {}
    public void setClickable(boolean b) {}
    public void setFocusable(boolean b) {}
    public void setEnabled(boolean b) {}
    public void setAlpha(float a) {}
    public void setVisibility(int v) {}
    public void setElevation(float e) {}
    public void setBackground(Drawable d) {}
    public void setBackgroundColor(int c) {}
    public void setPadding(int l, int t, int r, int b) {}
    public void setMinimumHeight(int h) {}
    public void setOutlineProvider(ViewOutlineProvider p) {}
    public void setClipToOutline(boolean b) {}
    public void setContentDescription(CharSequence s) {}
    public void setImportantForAccessibility(int m) {}
    public void setOnClickListener(OnClickListener l) {}
    public void setLayerType(int t, Object p) {}
    public boolean isInTouchMode() { return true; }
    public boolean requestFocus() { return true; }
    public int getWidth() { return 100; }
    public int getHeight() { return 100; }
    public void invalidate() {}
    protected void onAttachedToWindow() {}
    protected void onDetachedFromWindow() {}
    protected void onDraw(Canvas c) {}
}
''',
    'android/view/ViewGroup.java': '''package android.view;
import android.content.Context;
public class ViewGroup extends View {
    public static class LayoutParams {
        public int width, height, leftMargin, topMargin, rightMargin, bottomMargin, gravity;
        public LayoutParams(int w, int h) { width = w; height = h; }
    }
    public ViewGroup(Context c) { super(c); }
    public void addView(View v, LayoutParams lp) {}
    public int getChildCount() { return 0; }
    public View getChildAt(int i) { return null; }
}
''',
    'android/widget/FrameLayout.java': '''package android.widget;
import android.content.Context;
import android.view.ViewGroup;
public class FrameLayout extends ViewGroup {
    public static class LayoutParams extends ViewGroup.LayoutParams {
        public LayoutParams(int w, int h) { super(w, h); }
        public LayoutParams(int w, int h, int g) { super(w, h); gravity = g; }
    }
    public FrameLayout(Context c) { super(c); }
}
''',
    'android/widget/LinearLayout.java': '''package android.widget;
import android.content.Context;
import android.view.ViewGroup;
public class LinearLayout extends ViewGroup {
    public static final int HORIZONTAL = 0, VERTICAL = 1;
    public static class LayoutParams extends ViewGroup.LayoutParams {
        public LayoutParams(int w, int h) { super(w, h); }
    }
    public LinearLayout(Context c) { super(c); }
    public void setOrientation(int o) {}
    public void setGravity(int g) {}
}
''',
    'android/widget/ImageView.java': '''package android.widget;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.drawable.Drawable;
import android.view.View;
public class ImageView extends View {
    public enum ScaleType { CENTER_CROP }
    public ImageView(Context c) { super(c); }
    public void setImageBitmap(Bitmap b) {}
    public void setImageDrawable(Drawable d) {}
    public void setScaleType(ScaleType s) {}
}
''',
    'android/widget/ProgressBar.java': '''package android.widget;
import android.content.Context;
import android.view.View;
public class ProgressBar extends View {
    public ProgressBar(Context c) { super(c); }
    public void setMax(int m) {}
    public void setProgress(int p) {}
}
''',
    'android/widget/TextView.java': '''package android.widget;
import android.content.Context;
import android.view.View;
public class TextView extends View {
    public TextView(Context c) { super(c); }
    public void setText(CharSequence s) {}
    public void setGravity(int g) {}
    public void setMaxLines(int m) {}
    public void setMaxWidth(int w) {}
    public void setSingleLine(boolean b) {}
    public void setIncludeFontPadding(boolean b) {}
}
''',
    'dev/peanuts/app/R.java': '''package dev.peanuts.app;
public final class R {
    public static final class color {
        public static final int pn_bg = 1, pn_card = 2, pn_primary_deep = 3, pn_text = 4, pn_card_stroke = 5;
        public static final int pn_text_2 = 6, pn_primary = 7, pn_on_primary = 8;
    }
    public static final class drawable {
        public static final int ic_play = 10, ic_close = 11;
    }
}
''',
    'dev/peanuts/app/PeanutBackgroundView.java': '''package dev.peanuts.app;
import android.content.Context;
import android.view.View;
public class PeanutBackgroundView extends View {
    public PeanutBackgroundView(Context c) { super(c); }
    public void setRunning(boolean r) {}
}
''',
    'dev/peanuts/ui/PeanutArt.java': '''package dev.peanuts.ui;
import android.graphics.Canvas;
final class PeanutArt { void draw(Canvas c, float crack, float swing, float deg, int alpha) {} }
''',
    'dev/peanuts/ui/PUi.java': '''package dev.peanuts.ui;
import android.content.Context;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.widget.LinearLayout;
import android.widget.TextView;
public final class PUi {
    public static int col(Context c, int res) { return 0; }
    public static int dp(Context c, float v) { return Math.round(v * 2f); }
    public static GradientDrawable round(int fill, float r, int stroke, int sw) { return new GradientDrawable(); }
    public static Drawable icon(Context c, int d, int col) { return new Drawable(); }
    public static TextView text(Context c, CharSequence s, float sp, int col, int w) { return new TextView(c); }
    public static TextView small(Context c, CharSequence s) { return new TextView(c); }
    public static LinearLayout.LayoutParams wrap() { return new LinearLayout.LayoutParams(-2, -2); }
    public static CharSequence joined(CharSequence... parts) { return ""; }
}
''',
    'dev/peanuts/ui/Strip.java': '''package dev.peanuts.ui;
import android.content.Context;
import android.widget.ProgressBar;
public final class Strip { public static ProgressBar of(Context c, int track, boolean indet) { return new ProgressBar(c); } }
''',
    'dev/peanuts/ui/ThemeParts.java': '''package dev.peanuts.ui;
import android.content.Context;
import android.graphics.drawable.Drawable;
public final class ThemeParts {
    public enum Part { PRIMARY }
    public static Drawable pressable(Context c, Part p, int fill, float r, int stroke, int sw) { return new Drawable(); }
}
''',
    'dev/peanuts/ui/Library.java': '''package dev.peanuts.ui;
import android.app.Activity;
import android.graphics.drawable.Drawable;
import android.view.View;
public final class Library {
    public static View headerAction(Activity a, int icon, String label, String desc, Drawable key, View.OnClickListener l) {
        return new View(a);
    }
}
''',
    'dev/peanuts/ui/PrepareCoverJvmTest.java': '''package dev.peanuts.ui;
public final class PrepareCoverJvmTest {
    private static void eq(String got, String want, String label) {
        if (!want.equals(got)) {
            throw new AssertionError(label + ": expected <" + want + "> but got <" + got + ">");
        }
    }
    public static void main(String[] args) {
        eq(PrepareCover.formatEta(0), "", "eta 0");
        eq(PrepareCover.formatEta(-1), "", "eta -1");
        eq(PrepareCover.formatEta(-100), "", "eta -100");
        eq(PrepareCover.formatEta(5), "~5s left", "eta 5");
        eq(PrepareCover.formatEta(59), "~59s left", "eta 59");
        eq(PrepareCover.formatEta(60), "~1m left", "eta 60");
        eq(PrepareCover.formatEta(85), "~1m 25s left", "eta 85");
        eq(PrepareCover.formatEta(120), "~2m left", "eta 120");
        eq(PrepareCover.formatEta(3599), "~59m 59s left", "eta 3599");
        eq(PrepareCover.formatEta(3600), "~1h left", "eta 3600");
        eq(PrepareCover.formatEta(3725), "~1h 2m left", "eta 3725");
        eq(PrepareCover.formatEta(7200), "~2h left", "eta 7200");

        eq(PrepareCover.stageHeading(0, false), "Preparing shaders", "heading 0/false");
        eq(PrepareCover.stageHeading(1, false), "Preparing essential shaders", "heading 1/false");
        eq(PrepareCover.stageHeading(2, false), "Full shader cache", "heading 2/false");
        eq(PrepareCover.stageHeading(0, true), "Full shader cache", "heading 0/true");
        eq(PrepareCover.stageHeading(1, true), "Full shader cache", "heading 1/true");
        eq(PrepareCover.stageHeading(2, true), "Full shader cache", "heading 2/true");
        eq(PrepareCover.stageHeading(99, false), "Preparing shaders", "heading 99/false");

        eq(PrepareCover.buttonLabel(false), "Play anyway", "btn false");
        eq(PrepareCover.buttonLabel(true), "Ready to play", "btn true");

        eq(PrepareCover.subtitleText(false),
                "This happens once for each graphics driver, and once more after some app updates.",
                "sub false");
        eq(PrepareCover.subtitleText(true),
                "Essential shaders ready. Tap Ready to play now, or wait for 100% cache.",
                "sub true");
        for (boolean r : new boolean[] {false, true}) {
            String s = PrepareCover.subtitleText(r);
            if (s.indexOf('\\u2013') >= 0 || s.indexOf('\\u2014') >= 0) {
                throw new AssertionError("dash in subtitleText(" + r + "): " + s);
            }
        }

        eq(PrepareCover.formatCountLine(1, false, 120, 400, 35),
                "Preparing essential shaders | 120 of 400 | 30% | ~35s left", "count s1 eta");
        eq(PrepareCover.formatCountLine(1, false, 120, 400, 0),
                "Preparing essential shaders | 120 of 400 | 30%", "count s1 no eta");
        eq(PrepareCover.formatCountLine(2, true, 1250, 2500, 85),
                "Full shader cache | 1,250 of 2,500 | 50% | ~1m 25s left", "count s2 comma eta");
        eq(PrepareCover.formatCountLine(2, true, 3000, 2500, 0),
                "Full shader cache | 2,500 of 2,500 | 100%", "count clamp hi");
        eq(PrepareCover.formatCountLine(1, false, -5, 100, 10),
                "Preparing essential shaders | 0 of 100 | 0% | ~10s left", "count clamp lo");
        eq(PrepareCover.formatCountLine(1, false, 5, 0, 20),
                "Preparing essential shaders", "count total 0");
        eq(PrepareCover.formatCountLine(2, true, 5, -1, 20),
                "Full shader cache", "count total neg");
        eq(PrepareCover.formatCountLine(0, false, 50, 100, 0),
                "Preparing shaders | 50 of 100 | 50%", "count s0");

        System.out.println("ok 33");
    }
}
''',
}


class Wiring(unittest.TestCase):
    def test_nxlaunch_weak_bridge(self):
        c = NXLAUNCH.read_text(encoding='utf-8')
        self.assertIn('#pragma weak nxhost_prewarm_status', c)
        self.assertIn('void nxhost_prewarm_status(int32_t *out, int count);', c)
        self.assertIn('Java_dev_peanuts_app_Native_prewarmStatus', c)
        self.assertIn('if (!nxhost_prewarm_status || !out) return JNI_FALSE;', c)
        self.assertIn('GetArrayLength(env, out) < 9', c)
        self.assertIn('int32_t buf[9] = {0};', c)
        self.assertIn('nxhost_prewarm_status(buf, 9);', c)
        self.assertIn('SetIntArrayRegion(env, out, 0, 9,', c)

    def test_native_java_declaration(self):
        n = NATIVE.read_text(encoding='utf-8')
        self.assertIn('static native boolean prewarmStatus(int[] out);', n)

    def test_game_activity_polling(self):
        g = GAME_ACT.read_text(encoding='utf-8')
        self.assertIn('private final int[] prewarmBuf = new int[9];', g)
        self.assertIn('Native.prewarmStatus(prewarmBuf)', g)
        self.assertIn('catch (UnsatisfiedLinkError ignored)', g)
        self.assertIn('prewarmCover.setStatus(', g)
        self.assertIn('prewarmCover.set((int) progress, (int) (progress >>> 32));', g)
        self.assertIn('prewarmBuf[0] == 0 && progress == 0', g)
        self.assertIn('prewarmBuf[3] > 0 || (prewarmBuf[0] != 0 && prewarmCover != null)', g)

    def test_prepare_cover_ux(self):
        p = PREPARE.read_text(encoding='utf-8')
        self.assertIn('R.color.pn_primary', p)
        self.assertIn('R.color.pn_on_primary', p)
        self.assertIn('Saving cache, starting game...', p)
        self.assertNotIn('\u2013', p)
        self.assertNotIn('\u2014', p)
        self.assertIn('boolean narrow = screenWdp > 0 && screenWdp < 680;', p)
        self.assertIn('updateDedup(0);', p)
        self.assertIn('lastStage', p)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Helpers(unittest.TestCase):
    def test_prepare_cover_helpers_on_jvm(self):
        with tempfile.TemporaryDirectory(prefix='prewarm2_ui_') as tmp:
            root = Path(tmp)
            src = root / 'src'
            classes = root / 'classes'
            classes.mkdir()
            files = [str(PREPARE)]
            for rel, code in STUBS.items():
                p = src / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(code, encoding='utf-8')
                files.append(str(p))
            c = subprocess.run(
                ['javac', '-encoding', 'UTF-8', '-d', str(classes), *files],
                capture_output=True, text=True, encoding='utf-8',
            )
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(
                ['java', '-Dstdout.encoding=UTF-8', '-cp', str(classes), 'dev.peanuts.ui.PrepareCoverJvmTest'],
                capture_output=True, text=True, encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout.strip(), r'^ok \d+$')


if __name__ == '__main__':
    unittest.main()
