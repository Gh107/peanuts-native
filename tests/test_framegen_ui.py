"""Tests for LSFG v2 UI hygiene (FrameGenSheet), JVM readiness/label logic, and NDK C syntax checks."""

from __future__ import annotations

import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FRAMEGEN_SHEET = ROOT / "app/src/main/java/dev/peanuts/ui/FrameGenSheet.java"
MAIN_ACTIVITY = ROOT / "app/src/main/java/dev/peanuts/app/MainActivity.java"
LSFG_JAVA = ROOT / "app/src/main/java/dev/peanuts/app/Lsfg.java"

NDK_CLANG = Path(
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358"
    r"\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android33-clang.cmd"
)

FORBIDDEN_UI_CHARS = ("—", "–", "·", "•", "!")

ANDROID_STUBS = {
    "android/app/AlertDialog.java": """
package android.app;
import android.content.Context;
import android.content.DialogInterface;
import android.view.View;
public class AlertDialog {
    public void dismiss() {}
    public static class Builder {
        public Builder(Context c) {}
        public Builder(Context c, int theme) {}
        public Context getContext() { return null; }
        public Builder setTitle(CharSequence t) { return this; }
        public Builder setView(View v) { return this; }
        public Builder setPositiveButton(CharSequence t, DialogInterface.OnClickListener l) { return this; }
        public Builder setOnDismissListener(DialogInterface.OnDismissListener l) { return this; }
        public AlertDialog show() { return new AlertDialog(); }
    }
}
""",
    "android/app/Activity.java": """
package android.app;
import android.content.Context;
public class Activity extends Context {}
""",
    "android/content/Context.java": """
package android.content;
public class Context {}
""",
    "android/content/DialogInterface.java": """
package android.content;
public interface DialogInterface {
    interface OnClickListener { void onClick(DialogInterface d, int w); }
    interface OnDismissListener { void onDismiss(DialogInterface d); }
}
""",
    "android/graphics/Color.java": """
package android.graphics;
public final class Color { public static final int TRANSPARENT = 0; }
""",
    "android/graphics/drawable/Drawable.java": """
package android.graphics.drawable;
public class Drawable {}
""",
    "android/view/Gravity.java": """
package android.view;
public final class Gravity { public static final int CENTER_VERTICAL = 16; }
""",
    "android/view/View.java": """
package android.view;
import android.content.Context;
import android.graphics.drawable.Drawable;
public class View {
    public static final int VISIBLE = 0;
    public static final int GONE = 8;
    public View(Context c) {}
    public interface OnClickListener { void onClick(View v); }
    public void setVisibility(int v) {}
    public void setClickable(boolean b) {}
    public void setFocusable(boolean b) {}
    public void setBackground(Drawable d) {}
    public void setOnClickListener(OnClickListener l) {}
    public void setLayoutParams(ViewGroup.LayoutParams lp) {}
}
""",
    "android/view/ViewGroup.java": """
package android.view;
import android.content.Context;
public class ViewGroup extends View {
    public ViewGroup(Context c) { super(c); }
    public static class LayoutParams {
        public static final int MATCH_PARENT = -1;
        public static final int WRAP_CONTENT = -2;
        public LayoutParams(int w, int h) {}
    }
}
""",
    "android/widget/CompoundButton.java": """
package android.widget;
import android.content.Context;
import android.view.View;
public class CompoundButton extends View {
    public CompoundButton(Context c) { super(c); }
    public interface OnCheckedChangeListener { void onCheckedChanged(CompoundButton b, boolean isChecked); }
}
""",
    "android/widget/Switch.java": """
package android.widget;
import android.content.Context;
public class Switch extends CompoundButton {
    private boolean enabled = true;
    private boolean checked;
    public Switch(Context c) { super(c); }
    public void setEnabled(boolean b) { enabled = b; }
    public boolean isEnabled() { return enabled; }
    public void setChecked(boolean b) { checked = b; }
    public void toggle() { checked = !checked; }
    public void setOnCheckedChangeListener(OnCheckedChangeListener l) {}
}
""",
    "android/widget/LinearLayout.java": """
package android.widget;
import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
public class LinearLayout extends ViewGroup {
    public static final int VERTICAL = 1;
    public LinearLayout(Context c) { super(c); }
    public static class LayoutParams extends ViewGroup.LayoutParams {
        public int leftMargin;
        public LayoutParams(int w, int h) { super(w, h); }
        public LayoutParams(int w, int h, float weight) { super(w, h); }
    }
    public void setOrientation(int o) {}
    public void setGravity(int g) {}
    public void addView(View v) {}
    public void addView(View v, ViewGroup.LayoutParams lp) {}
}
""",
    "android/widget/TextView.java": """
package android.widget;
import android.content.Context;
import android.view.View;
public class TextView extends View {
    public TextView(Context c) { super(c); }
}
""",
    "dev/peanuts/app/R.java": """
package dev.peanuts.app;
public final class R {
    public static final class color {
        public static final int pn_leaf = 1;
        public static final int pn_accent = 2;
        public static final int pn_danger = 3;
        public static final int pn_tint = 4;
        public static final int pn_text = 5;
        public static final int pn_text_2 = 6;
    }
}
""",
    "dev/peanuts/ui/Feel.java": """
package dev.peanuts.ui;
import android.view.View;
public final class Feel {
    public static void toggled(View v, boolean on) {}
}
""",
    "dev/peanuts/ui/ThemeParts.java": """
package dev.peanuts.ui;
import android.content.Context;
import android.graphics.drawable.Drawable;
public final class ThemeParts {
    public enum Part { ROW, CARD, INNER, PILL, PRIMARY }
    public static Drawable pressable(Context c, Part p, int fill, float r, int stroke, int sw) { return new Drawable(); }
}
""",
    "dev/peanuts/ui/Sheet.java": """
package dev.peanuts.ui;
import android.app.AlertDialog;
import android.content.Context;
import android.content.DialogInterface;
import android.view.View;
import android.widget.LinearLayout;
import java.util.function.IntConsumer;
public class Sheet extends AlertDialog.Builder {
    public Sheet(Context c) { super(c); }
    @Override public Sheet setTitle(CharSequence t) { return this; }
    @Override public Sheet setView(View v) { return this; }
    @Override public Sheet setPositiveButton(CharSequence t, DialogInterface.OnClickListener l) { return this; }
    @Override public Sheet setOnDismissListener(DialogInterface.OnDismissListener l) { return this; }
    public static class Body extends LinearLayout {
        public Body(Context c) { super(c); }
        public <V extends View> V group(V v) { return v; }
    }
    public static PUi.Segmented tabs(Context c, String[] labels, int sel, IntConsumer pick) {
        return new PUi.Segmented(c, labels, sel, pick);
    }
}
""",
    "dev/peanuts/ui/PUi.java": """
package dev.peanuts.ui;
import android.app.Activity;
import android.content.Context;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.function.IntConsumer;
public final class PUi {
    public enum Kind { PRIMARY, TONAL, SOFT, DANGER, QUIET }
    public static int dp(Context c, float v) { return Math.round(v); }
    public static LinearLayout card(Context c) { return new LinearLayout(c); }
    public static LinearLayout inner(Context c, int fill) { return new LinearLayout(c); }
    public static LinearLayout row(Context c) { return new LinearLayout(c); }
    public static TextView heading(Context c, CharSequence s) { return new TextView(c); }
    public static TextView small(Context c, CharSequence s) { return new TextView(c); }
    public static TextView text(Context c, CharSequence s, float sp, int col, int w) { return new TextView(c); }
    public static TextView status(Context c, CharSequence s, int col) { return new TextView(c); }
    public static View divider(Context c) { return new View(c); }
    public static View spacer(Context c) { return new View(c); }
    public static View button(Context c, CharSequence s, Kind k, View.OnClickListener l) { return new View(c); }
    public static LinearLayout.LayoutParams fill() { return new LinearLayout.LayoutParams(-1, -2); }
    public static LinearLayout.LayoutParams wrap() { return new LinearLayout.LayoutParams(-2, -2); }
    public static LinearLayout.LayoutParams weight() { return new LinearLayout.LayoutParams(0, -2, 1f); }
    public static <V extends View> V add(LinearLayout p, V v, int gap) { p.addView(v); return v; }
    public static Sheet sheet(Activity a, CharSequence title, View content) { return new Sheet(a); }
    public static final class Segmented extends LinearLayout {
        public Segmented(Context c, String[] labels, int sel, IntConsumer pick) { super(c); }
    }
}
""",
    "FrameGenSheetJvmTest.java": """
import dev.peanuts.ui.FrameGenSheet;
import dev.peanuts.ui.FrameGenSheet.ReadinessInput;
import dev.peanuts.ui.FrameGenSheet.ReadinessReport;
import dev.peanuts.ui.FrameGenSheet.ReadinessStatus;
import dev.peanuts.ui.FrameGenSheet.State;

public final class FrameGenSheetJvmTest {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    public static void main(String[] args) {
        ReadinessInput in = new ReadinessInput();
        in.buildEnabled = false;
        ReadinessReport rDisabled = FrameGenSheet.evaluateReadiness(in);
        check(rDisabled.status == ReadinessStatus.DISABLED_BUILD, "expected DISABLED_BUILD");

        in.buildEnabled = true;
        in.dllFound = false;
        ReadinessReport rMissing = FrameGenSheet.evaluateReadiness(in);
        check(rMissing.status == ReadinessStatus.MISSING_DLL, "expected MISSING_DLL");

        in.dllFound = true;
        in.gpuChecked = true;
        in.shaderFloat16 = false;
        ReadinessReport rNoFp16 = FrameGenSheet.evaluateReadiness(in);
        check(rNoFp16.status == ReadinessStatus.UNAVAILABLE, "expected UNAVAILABLE");

        in.shaderFloat16 = true;
        in.storageExtended = true;
        in.storageFormatsOk = true;
        in.hasNullDescriptor = false;
        in.panelMaxHz = 60;
        ReadinessReport rDummy = FrameGenSheet.evaluateReadiness(in);
        check(rDummy.status == ReadinessStatus.READY_DUMMY_FALLBACK, "expected READY_DUMMY_FALLBACK");
        check(rDummy.cappedAt60Hz, "expected 60Hz cap flag");
        check(rDummy.detailText.contains("1x1 zeroed dummy descriptor fallback"), "expected fallback message");

        in.hasNullDescriptor = true;
        in.panelMaxHz = 120;
        ReadinessReport rReady = FrameGenSheet.evaluateReadiness(in);
        check(rReady.status == ReadinessStatus.READY, "expected READY");
        check(!rReady.cappedAt60Hz, "expected uncapped 120Hz");

        State s = new State();
        s.buildEnabled = true;
        s.enabled = false;
        check("Off".equals(FrameGenSheet.summaryText(s)), "expected Off summary");

        s.enabled = true;
        s.multiplier = 3;
        s.targetRate = 0;
        s.dllInstalled = true;
        check("On (3x)".equals(FrameGenSheet.summaryText(s)), "expected On (3x)");

        s.targetRate = 90;
        s.dllInstalled = false;
        check("On (90 FPS, Lossless.dll missing)".equals(FrameGenSheet.summaryText(s)), "expected target + missing");

        check(FrameGenSheet.clampMultiplier(99) == 2, "clampMultiplier default");
        check(FrameGenSheet.clampFlow(42) == 50, "clampFlow default");
        System.out.println("FrameGenSheetJvmTest: OK");
    }
}
""",
}


class FrameGenUiAndHalTests(unittest.TestCase):
    def test_framegen_sheet_hygiene_and_wiring(self) -> None:
        src = FRAMEGEN_SHEET.read_text(encoding="utf-8")
        literals = re.findall(r'"((?:\\.|[^"\\])*)"', src)
        self.assertGreater(len(literals), 10, "expected UI string literals in FrameGenSheet.java")
        for lit in literals:
            for bad in FORBIDDEN_UI_CHARS:
                self.assertNotIn(bad, lit, f"forbidden glyph {bad!r} in string literal {lit!r}")

        self.assertIn("PUi.sheet(", src)
        self.assertIn("Sheet.Body", src)
        self.assertIn("Sheet.tabs(", src)
        self.assertIn("ThemeParts.", src)
        self.assertNotIn("Class.forName", src)
        self.assertNotIn("new AlertDialog.Builder", src)

        main_src = MAIN_ACTIVITY.read_text(encoding="utf-8")
        self.assertIn("FrameGenSheet.show(", main_src)
        self.assertIn("FrameGenSheet.summaryText(", main_src)

        lsfg_src = LSFG_JAVA.read_text(encoding="utf-8")
        self.assertIn("FrameGenSheet.State state(Context c)", lsfg_src)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_framegen_sheet_jvm_logic_compiles_and_passes(self) -> None:
        with tempfile.TemporaryDirectory(prefix="fg-ui-jvm-") as td:
            root = Path(td)
            src_dir = root / "src"
            cls_dir = root / "classes"
            cls_dir.mkdir(parents=True, exist_ok=True)
            files: list[str] = []
            for rel, body in ANDROID_STUBS.items():
                p = src_dir / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(body, encoding="utf-8")
                files.append(str(p))

            files.append(str(FRAMEGEN_SHEET))
            c = subprocess.run(
                [
                    "javac",
                    "-Xlint:all",
                    "-Werror",
                    "-encoding",
                    "UTF-8",
                    "-d",
                    str(cls_dir),
                    *files,
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(
                c.returncode,
                0,
                f"javac failed:\nSTDOUT:\n{c.stdout}\nSTDERR:\n{c.stderr}",
            )
            r = subprocess.run(
                ["java", "-cp", str(cls_dir), "FrameGenSheetJvmTest"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(
                r.returncode,
                0,
                f"java failed:\nSTDOUT:\n{r.stdout}\nSTDERR:\n{r.stderr}",
            )
            self.assertIn("FrameGenSheetJvmTest: OK", r.stdout)

    @unittest.skipUnless(NDK_CLANG.is_file(), "Android NDK clang required")
    def test_ndk_syntax_compile_lsfg_v2_c_files(self) -> None:
        with tempfile.TemporaryDirectory(prefix="fg-v2-inc-") as td:
            gen_inc = Path(td)
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/game_profile_generic.h",
                gen_inc / "game_profile.h",
            )
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h",
                gen_inc / "vk_prewarm_seed.h",
            )

            includes = [
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/include'}",
                f"-I{ROOT / 'engine/gfx/nvn/include'}",
                f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                f"-I{ROOT / 'engine/host'}",
                f"-I{ROOT / 'engine/peanuts/coop'}",
            ]
            c_files = [
                str(ROOT / "engine/gfx/vk_android/lsfg/lsfg_chain.c"),
                str(ROOT / "engine/gfx/vk_android/vka_framegen.c"),
                str(ROOT / "engine/gfx/vk_android/vka_conformance.c"),
            ]
            variants = [
                ("lsfg_on_rust_on", ["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=1", "-DPN_HAS_RT_GPU_HAL=1"]),
                ("lsfg_on_rust_off", ["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=0", "-DPN_HAS_RT_GPU_HAL=0"]),
                ("lsfg_off", ["-DPN_HAS_RT_FRAMEGEN=0", "-DPN_HAS_RT_GPU_HAL=0"]),
            ]
            for label, flags in variants:
                with self.subTest(variant=label):
                    res = subprocess.run(
                        [
                            str(NDK_CLANG),
                            "-fsyntax-only",
                            "-Wall",
                            "-Wno-unused-function",
                            "-Wno-format",
                            "-D_GNU_SOURCE",
                            "-DNX_COOP_VENDOR=1",
                            *flags,
                            *includes,
                            *c_files,
                        ],
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(
                        res.returncode,
                        0,
                        f"{label} failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}",
                    )


if __name__ == "__main__":
    unittest.main()
