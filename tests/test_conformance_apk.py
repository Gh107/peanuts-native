# Peanuts Native Core v2 — Conformance APK and LS-2 tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx

import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest


ROOT = pathlib.Path(__file__).resolve().parents[1]


def _find_tool(name: str, extra_dirs: list[pathlib.Path]) -> str | None:
    found = shutil.which(name)
    if found:
        return found
    exts = [".exe", ".bat", ".cmd", ""] if os.name == "nt" else [""]
    for d in extra_dirs:
        if not d.is_dir():
            continue
        for ext in exts:
            cand = d / f"{name}{ext}"
            if cand.is_file():
                return str(cand)
    return None


def _find_ndk_clang() -> str | None:
    candidates: list[pathlib.Path] = []
    for env_key in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"):
        val = os.environ.get(env_key)
        if val:
            candidates.append(pathlib.Path(val))
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    if sdk:
        ndk_dir = pathlib.Path(sdk) / "ndk"
        if ndk_dir.is_dir():
            for child in sorted(ndk_dir.iterdir(), reverse=True):
                candidates.append(child)
    candidates.extend([
        pathlib.Path(r"D:\David\Development\OpenSource\devenv\android-sdk\ndk"),
        pathlib.Path(r"C:\Android\Sdk\ndk"),
    ])
    for base in candidates:
        roots = [base]
        if base.name == "ndk" and base.is_dir():
            roots = sorted(base.iterdir(), reverse=True)
        for root in roots:
            prebuilt = root / "toolchains" / "llvm" / "prebuilt"
            if not prebuilt.is_dir():
                continue
            for host in prebuilt.iterdir():
                bin_dir = host / "bin"
                for tool_name in ("aarch64-linux-android28-clang", "aarch64-linux-android26-clang", "clang"):
                    found = _find_tool(tool_name, [bin_dir])
                    if found:
                        return found
    return None


def _extract_java_string_literals(src: str) -> list[str]:
    literals: list[str] = []
    n = len(src)
    i = 0
    while i < n:
        c = src[i]
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            i += 2
            while i < n and src[i] != "\n":
                i += 1
        elif c == "/" and i + 1 < n and src[i + 1] == "*":
            i += 2
            while i + 1 < n and not (src[i] == "*" and src[i + 1] == "/"):
                i += 1
            i += 2
        elif c == "'":
            i += 1
            while i < n:
                if src[i] == "\\" and i + 1 < n:
                    i += 2
                elif src[i] == "'":
                    i += 1
                    break
                else:
                    i += 1
        elif c == '"':
            i += 1
            buf: list[str] = []
            while i < n:
                if src[i] == "\\" and i + 1 < n:
                    buf.append(src[i : i + 2])
                    i += 2
                elif src[i] == '"':
                    i += 1
                    break
                else:
                    buf.append(src[i])
                    i += 1
            literals.append("".join(buf))
        else:
            i += 1
    return literals


class ConformanceApkTests(unittest.TestCase):
    def test_conformance_gradle_and_manifest_wiring(self) -> None:
        gradle_text = (ROOT / "app" / "build.gradle").read_text(encoding="utf-8")
        self.assertIn("nxConformance", gradle_text)
        self.assertIn("nxApp == 'conformance'", gradle_text)
        self.assertIn("def nxAppBase = (nxRelease && nxAppId == 'peanuts') ? 'dev.nxnative.android' : 'dev.peanuts.android'", gradle_text)
        self.assertIn('applicationId nxApp ? "${nxAppBase}.${nxAppId}" : nxAppBase', gradle_text)
        self.assertIn("providers.gradleProperty('nxAppId').getOrElse(nxApp)", gradle_text)
        self.assertIn("src/conformance/AndroidManifest.xml", gradle_text)
        self.assertRegex(gradle_text, r"nxConformance\)\s*\?\s*'true'")
        self.assertRegex(gradle_text, r"nxConformance\s*\?\s*'fake'")

        manifest = (ROOT / "app" / "src" / "conformance" / "AndroidManifest.xml").read_text(encoding="utf-8")
        self.assertIn('android:name=".ConformanceActivity"', manifest)
        self.assertIn("android.intent.action.MAIN", manifest)
        self.assertIn("android.intent.category.LAUNCHER", manifest)
        self.assertIn("${applicationId}.logs", manifest)
        self.assertIn("${applicationId}.theme", manifest)
        self.assertIn('android:name=".LogProvider"', manifest)

        log_provider = (ROOT / "app" / "src" / "main" / "java" / "dev" / "peanuts" / "app" / "LogProvider.java").read_text(encoding="utf-8")
        self.assertIn(".json", log_provider)
        self.assertIn("application/json", log_provider)

    def test_jni_and_native_conformance_wiring(self) -> None:
        vk_android_h = (ROOT / "engine" / "gfx" / "vk_android" / "vk_android.h").read_text(encoding="utf-8")
        self.assertIn("nxhost_conformance_run(", vk_android_h)

        vka_conf = (ROOT / "engine" / "gfx" / "vk_android" / "vka_conformance.c").read_text(encoding="utf-8")
        self.assertIn("int nxhost_conformance_run(", vka_conf)
        self.assertIn("vka_hal_reapply_overrides(", vka_conf)
        self.assertIn('\\"simulation\\"', vka_conf)
        self.assertIn("rgba8_max_diff(", vka_conf)
        self.assertIn("slope_rss > 2.0", vka_conf)
        self.assertIn("driver_id == 21", vka_conf)
        for sym in (
            '"hal.adaptive"',
            "run_hal_adaptive",
            "vka_hal_adapt_init",
            "vka_hal_adapt_step",
            "vka_hal_bcn_mask",
            "bcn_mask=0x%02x",
        ):
            self.assertIn(sym, vka_conf)

        nxlaunch = (ROOT / "app" / "src" / "main" / "cpp" / "nxlaunch.c").read_text(encoding="utf-8")
        self.assertIn("#pragma weak nxhost_conformance_run", nxlaunch)
        self.assertIn("Java_dev_peanuts_app_Native_conformanceRun", nxlaunch)

        native_java = (ROOT / "app" / "src" / "main" / "java" / "dev" / "peanuts" / "app" / "Native.java").read_text(encoding="utf-8")
        self.assertIn("static native int conformanceRun(", native_java)

    def test_ls2_rust_ffi_and_afbc_layout_wiring(self) -> None:
        hdr = (ROOT / "engine" / "include" / "pn_framegen.h").read_text(encoding="utf-8")
        for sym in ("pn_fg_validate_lossless_dll", "pn_fg_load_lossless_dll", "pn_fg_free_lossless_modules"):
            self.assertIn(sym, hdr)

        lsfg_dll = (ROOT / "engine" / "gfx" / "vk_android" / "lsfg" / "lsfg_dll.c").read_text(encoding="utf-8")
        self.assertIn("PN_HAS_RT_FRAMEGEN", lsfg_dll)
        self.assertIn("pn_fg_load_lossless_dll", lsfg_dll)
        self.assertIn("pn_fg_validate_lossless_dll", lsfg_dll)
        self.assertIn("pn_fg_free_lossless_modules", lsfg_dll)
        self.assertIn("GPL-3.0-or-later", lsfg_dll)

        lsfg_chain = (ROOT / "engine" / "gfx" / "vk_android" / "lsfg" / "lsfg_chain.c").read_text(encoding="utf-8")
        self.assertIn("VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL", lsfg_chain)
        self.assertIn("VkImageMemoryBarrier", lsfg_chain)
        self.assertIn("lsfg_chain_prepare_input", lsfg_chain)
        self.assertNotIn("static void cbar(", lsfg_chain)

    def test_conformance_activity_ui_hygiene(self) -> None:
        src = (ROOT / "app" / "src" / "main" / "java" / "dev" / "peanuts" / "app" / "ConformanceActivity.java").read_text(encoding="utf-8")
        forbidden = ("\u2014", "\u2013", "\u00b7", "\u2022", "!")
        for lit in _extract_java_string_literals(src):
            for ch in forbidden:
                self.assertNotIn(ch, lit, f"Forbidden UI glyph {ch!r} in literal {lit!r}")
        lower = src.lower()
        for banned in ("prod.keys", "title.keys", "bis_key", "nand dump"):
            self.assertNotIn(banned, lower)

    def test_conformance_activity_jvm_compile_and_json_parse(self) -> None:
        jdk_dirs = [
            pathlib.Path(r"D:\David\Development\OpenSource\devenv\jdk17\bin"),
            pathlib.Path(os.environ.get("JAVA_HOME", "")) / "bin",
        ]
        javac = _find_tool("javac", jdk_dirs)
        java = _find_tool("java", jdk_dirs)
        if not javac or not java:
            self.skipTest("JDK 17 javac/java not found")

        activity_src = ROOT / "app" / "src" / "main" / "java" / "dev" / "peanuts" / "app" / "ConformanceActivity.java"
        with tempfile.TemporaryDirectory() as tmpdir:
            tmp = pathlib.Path(tmpdir)
            src_dir = tmp / "src"
            out_dir = tmp / "out"
            out_dir.mkdir(parents=True, exist_ok=True)

            stubs: dict[str, str] = {
                "android/app/Activity.java": """package android.app;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.view.Display;
import android.view.View;
public class Activity extends Context {
    protected void onCreate(Bundle b) {}
    public void setContentView(View v) {}
    public void finish() {}
    public boolean isFinishing() { return false; }
    public boolean isDestroyed() { return false; }
    public void startActivity(Intent i) {}
    public String getPackageName() { return "dev.peanuts.android.conformance"; }
    public Display getDisplay() { return new Display(); }
}
""",
                "android/app/ActivityManager.java": """package android.app;
public class ActivityManager {
    public int getMemoryClass() { return 256; }
    public int getLargeMemoryClass() { return 512; }
    public boolean isLowRamDevice() { return false; }
}
""",
                "android/app/AlertDialog.java": """package android.app;
import android.content.Context;
import android.content.DialogInterface;
import android.view.View;
public class AlertDialog {
    public void show() {}
    public static class Builder {
        public Builder(Context c) {}
        public Builder setTitle(CharSequence t) { return this; }
        public Builder setMessage(CharSequence m) { return this; }
        public Builder setView(View v) { return this; }
        public Builder setPositiveButton(CharSequence t, DialogInterface.OnClickListener l) { return this; }
        public Builder setNegativeButton(CharSequence t, DialogInterface.OnClickListener l) { return this; }
        public AlertDialog show() { return new AlertDialog(); }
    }
}
""",
                "android/content/ClipData.java": """package android.content;
import android.net.Uri;
public class ClipData {
    public static ClipData newRawUri(CharSequence l, Uri u) { return new ClipData(); }
}
""",
                "android/content/Context.java": """package android.content;
import java.io.File;
public class Context {
    public static final String ACTIVITY_SERVICE = "activity";
    public static final String POWER_SERVICE = "power";
    public static final String BATTERY_SERVICE = "batterymanager";
    public File getFilesDir() { return new File("."); }
    public File getCacheDir() { return new File("."); }
    public Object getSystemService(String name) { return null; }
}
""",
                "android/content/DialogInterface.java": """package android.content;
public interface DialogInterface {
    interface OnClickListener { void onClick(DialogInterface d, int w); }
}
""",
                "android/content/Intent.java": """package android.content;
import android.net.Uri;
public class Intent {
    public static final String ACTION_SEND = "android.intent.action.SEND";
    public static final String EXTRA_STREAM = "android.intent.extra.STREAM";
    public static final String EXTRA_SUBJECT = "android.intent.extra.SUBJECT";
    public static final String EXTRA_TEXT = "android.intent.extra.TEXT";
    public static final int FLAG_GRANT_READ_URI_PERMISSION = 1;
    public Intent(String a) {}
    public Intent setType(String t) { return this; }
    public Intent putExtra(String k, String v) { return this; }
    public Intent putExtra(String k, Uri v) { return this; }
    public Intent setClipData(ClipData c) { return this; }
    public Intent addFlags(int f) { return this; }
    public static Intent createChooser(Intent i, CharSequence t) { return i; }
}
""",
                "android/graphics/Color.java": """package android.graphics;
public class Color {
    public static final int TRANSPARENT = 0;
    public static int rgb(int r, int g, int b) { return 0; }
    public static int argb(int a, int r, int g, int b) { return 0; }
}
""",
                "android/graphics/drawable/Drawable.java": "package android.graphics.drawable; public class Drawable {}\n",
                "android/net/Uri.java": """package android.net;
public class Uri {
    public static Uri parse(String s) { return new Uri(); }
}
""",
                "android/os/Build.java": """package android.os;
public class Build {
    public static final String MANUFACTURER = "TestMaker";
    public static final String MODEL = "TestDevice";
    public static final String SOC_MODEL = "TestSoC";
    public static class VERSION {
        public static final int SDK_INT = 34;
        public static final String RELEASE = "14";
    }
}
""",
                "android/os/BatteryManager.java": """package android.os;
public class BatteryManager {
    public static final int BATTERY_PROPERTY_CAPACITY = 4;
    public int getIntProperty(int id) { return 85; }
    public boolean isCharging() { return false; }
}
""",
                "android/os/PowerManager.java": """package android.os;
public class PowerManager {
    public static final int THERMAL_STATUS_NONE = 0;
    public static final int THERMAL_STATUS_LIGHT = 1;
    public static final int THERMAL_STATUS_MODERATE = 2;
    public static final int THERMAL_STATUS_SEVERE = 3;
    public static final int THERMAL_STATUS_CRITICAL = 4;
    public static final int THERMAL_STATUS_EMERGENCY = 5;
    public static final int THERMAL_STATUS_SHUTDOWN = 6;
    public int getCurrentThermalStatus() { return THERMAL_STATUS_NONE; }
}
""",
                "android/view/Display.java": """package android.view;
public class Display {
    public float getRefreshRate() { return 60.0f; }
}
""",
                "android/os/Bundle.java": "package android.os; public class Bundle {}\n",
                "android/os/Handler.java": """package android.os;
public class Handler {
    public Handler(Looper l) {}
    public void post(Runnable r) { r.run(); }
}
""",
                "android/os/Looper.java": """package android.os;
public class Looper {
    public static Looper getMainLooper() { return new Looper(); }
}
""",
                "android/view/Gravity.java": """package android.view;
public class Gravity { public static final int CENTER_VERTICAL = 16; public static final int END = 5; }
""",
                "android/view/Surface.java": "package android.view; public class Surface {}\n",
                "android/view/ViewParent.java": "package android.view; public interface ViewParent {}\n",
                "android/view/View.java": """package android.view;
import android.graphics.drawable.Drawable;
public class View {
    public static final int VISIBLE = 0;
    public static final int GONE = 8;
    public interface OnClickListener { void onClick(View v); }
    public void setOnClickListener(OnClickListener l) {}
    public void setVisibility(int v) {}
    public void setPadding(int l, int t, int r, int b) {}
    public void setBackgroundColor(int c) {}
    public void setBackground(Drawable d) {}
    public void setClickable(boolean b) {}
    public void setFocusable(boolean b) {}
    public void setEnabled(boolean b) {}
    public ViewParent getParent() { return null; }
}
""",
                "android/view/ViewGroup.java": """package android.view;
public class ViewGroup extends View implements ViewParent {
    public static class LayoutParams {
        public static final int MATCH_PARENT = -1;
        public static final int WRAP_CONTENT = -2;
        public LayoutParams(int w, int h) {}
    }
    public void addView(View v) {}
    public void addView(View v, LayoutParams p) {}
    public void removeAllViews() {}
}
""",
                "android/widget/Button.java": "package android.widget; public class Button extends TextView {}\n",
                "android/widget/FrameLayout.java": """package android.widget;
import android.content.Context;
import android.view.ViewGroup;
public class FrameLayout extends ViewGroup {
    public FrameLayout(Context c) {}
    public static class LayoutParams extends ViewGroup.LayoutParams {
        public LayoutParams(int w, int h) { super(w, h); }
    }
}
""",
                "android/widget/LinearLayout.java": """package android.widget;
import android.content.Context;
import android.view.ViewGroup;
public class LinearLayout extends ViewGroup {
    public static final int VERTICAL = 1;
    public static final int HORIZONTAL = 0;
    public LinearLayout(Context c) {}
    public void setOrientation(int o) {}
    public void setGravity(int g) {}
    public static class LayoutParams extends ViewGroup.LayoutParams {
        public float weight;
        public int topMargin;
        public int bottomMargin;
        public LayoutParams(int w, int h) { super(w, h); }
        public LayoutParams(int w, int h, float wt) { super(w, h); this.weight = wt; }
    }
}
""",
                "android/widget/ProgressBar.java": """package android.widget;
import android.view.View;
public class ProgressBar extends View {
    public void setIndeterminate(boolean b) {}
}
""",
                "android/widget/TextView.java": """package android.widget;
import android.view.View;
public class TextView extends View {
    public void setText(CharSequence t) {}
    public void setTextColor(int c) {}
    public void setTextSize(float s) {}
    public void setSingleLine(boolean b) {}
}
""",
                "dev/peanuts/app/BuildConfig.java": """package dev.peanuts.app;
public class BuildConfig {
    public static final String VERSION_NAME = "0.2.1";
    public static final String APPLICATION_ID = "dev.peanuts.android.conformance";
    public static final String NX_COMMIT = "deadbeef";
}
""",
                "dev/peanuts/app/GpuDriver.java": """package dev.peanuts.app;
import android.content.Context;
import java.io.File;
public class GpuDriver {
    public static class Info { public File dir = new File("."); }
    public static Info selected(Context c) { return null; }
}
""",
                "dev/peanuts/app/LogProvider.java": """package dev.peanuts.app;
import android.content.Context;
import android.net.Uri;
import java.io.File;
public class LogProvider {
    public static File dir(Context c) { return new File("."); }
    public static Uri uri(File f) { return Uri.parse("content://test/" + f.getName()); }
}
""",
                "dev/peanuts/app/Native.java": """package dev.peanuts.app;
import android.view.Surface;
public class Native {
    public static void loadStandalone() {}
    public static void openLog(String p) {}
    public static void selftestEnv(String[] e) {}
    public static void note(String s) {}
    public static String halProbe(String[] e) { return "{}"; }
    public static int conformanceRun(String filter, String outJsonPath, boolean shadow, boolean bcn, boolean noNull) { return 0; }
}
""",
                "dev/peanuts/app/PeanutBackgroundView.java": """package dev.peanuts.app;
import android.content.Context;
import android.view.View;
public class PeanutBackgroundView extends View {
    public PeanutBackgroundView(Context c) {}
}
""",
                "dev/peanuts/app/R.java": """package dev.peanuts.app;
public class R {
    public static class color {
        public static final int pn_bg = 1;
        public static final int pn_tint = 2;
        public static final int pn_leaf = 3;
        public static final int pn_accent = 4;
        public static final int pn_danger = 5;
        public static final int pn_text = 6;
    }
}
""",
                "dev/peanuts/ui/ThemeParts.java": """package dev.peanuts.ui;
import android.content.Context;
import android.graphics.drawable.Drawable;
public class ThemeParts {
    public enum Part { ROW, SECTION, HEADER, PAGE }
    public static Drawable pressable(Context c, Part p, int bg, int r, int a, int b) { return new Drawable(); }
}
""",
                "dev/peanuts/ui/Sheet.java": """package dev.peanuts.ui;
import android.content.Context;
import android.view.View;
import android.widget.LinearLayout;
public class Sheet {
    public interface TabSelect { void onSelect(int i); }
    public static class Body extends LinearLayout {
        public Body(Context c) { super(c); }
        public void group(View v) {}
    }
    public static PUi.Segmented tabs(Context c, String[] labels, int active, TabSelect cb) {
        return new PUi.Segmented(c);
    }
}
""",
                "dev/peanuts/ui/PUi.java": """package dev.peanuts.ui;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
public class PUi {
    public static final int SECTION_GAP = 12;
    public enum Kind { PRIMARY, TONAL }
    public static class Segmented extends LinearLayout {
        public Segmented(Context c) { super(c); }
    }
    public static class Action extends LinearLayout {
        public Action(Context c) { super(c); }
        public void setEnabled(boolean e) {}
    }
    public static int col(Context c, int id) { return 0; }
    public static int dp(Context c, int v) { return v; }
    public static LinearLayout page(Activity a, FrameLayout f, int maxW) { return new LinearLayout(a); }
    public static View header(Context c, View badge, String title, String sub, Runnable back) { return new LinearLayout(c); }
    public static View badge(Context c, int size) { return new View(); }
    public static LinearLayout card(Context c) { return new LinearLayout(c); }
    public static LinearLayout listCard(Context c) { return new LinearLayout(c); }
    public static LinearLayout inner(Context c, int color) { return new LinearLayout(c); }
    public static LinearLayout row(Context c) { return new LinearLayout(c); }
    public static View divider(Context c) { return new View(); }
    public static View section(Context c, String title) { return new LinearLayout(c); }
    public static TextView heading(Context c, String t) { return new TextView(); }
    public static TextView body(Context c, String t) { return new TextView(); }
    public static TextView small(Context c, String t) { return new TextView(); }
    public static TextView text(Context c, String t, float sz, int col, int w) { return new TextView(); }
    public static TextView status(Context c, String t, int col) { return new TextView(); }
    public static Action action(Context c, int icon, String label, Kind k, View.OnClickListener l) { return new Action(c); }
    public static Button button(Context c, String t, Kind k, View.OnClickListener l) { return new Button(); }
    public static ProgressBar progress(Context c) { return new ProgressBar(); }
    public static void add(LinearLayout parent, View child, int topDp) {}
    public static LinearLayout.LayoutParams weight() { return new LinearLayout.LayoutParams(0, -2, 1f); }
    public static LinearLayout.LayoutParams wrap() { return new LinearLayout.LayoutParams(-2, -2); }
    public static LinearLayout.LayoutParams fill() { return new LinearLayout.LayoutParams(-1, -2); }
    public static AlertDialog.Builder sheet(Activity a, String title, View body) { return new AlertDialog.Builder(a); }
}
""",
                "ConformanceDriver.java": r"""import dev.peanuts.app.ConformanceActivity;
public class ConformanceDriver {
    public static void main(String[] args) {
        String halJson = "{\"gpu_name\":\"Immortalis-G715\",\"vk_api\":\"1.3.260\",\"vulkan_tier\":\"1.3\",\"driver_name\":\"Mali\",\"driver_version\":\"49.0\",\"selected_backend\":\"mali\",\"memory_strategy\":\"shadow_pool\"}";
        ConformanceActivity.HalSummary hal = ConformanceActivity.parseHalProbeJson(halJson);
        if (!"Immortalis-G715".equals(hal.gpuName)) throw new AssertionError("gpuName=" + hal.gpuName);
        if (!"mali".equals(hal.selectedBackend)) throw new AssertionError("backend=" + hal.selectedBackend);
        if (!"shadow_pool".equals(hal.memoryStrategy)) throw new AssertionError("strategy=" + hal.memoryStrategy);

        String reportJson = "{"
            + "\"format\":\"peanuts-conformance/2\","
            + "\"app_version\":\"0.2.1\","
            + "\"commit\":\"abc1234\","
            + "\"platform\":\"android\","
            + "\"arch\":\"aarch64\","
            + "\"vulkan_impl\":\"native\","
            + "\"device\":{\"model\":\"Pixel 9\",\"soc\":\"Tensor G4\",\"android_api\":35,\"gpu_renderer\":\"Mali-G715\",\"driver_name\":\"arm\",\"driver_version\":\"49.1\",\"selected_backend\":\"MaliStock\",\"memory_strategy\":\"ShadowBufferPool\",\"ram_total_mb\":11500,\"ram_available_start_mb\":6400,\"swap_total_mb\":4096,\"memory_class_mb\":256,\"large_memory_class_mb\":512,\"low_ram_device\":false,\"thermal_status_start\":\"none\",\"battery_pct\":88,\"charging\":false,\"refresh_hz\":120.0},"
            + "\"simulation\":{\"force_shadow\":true,\"force_bcn_fallback\":true,\"force_no_null_desc\":true},"
            + "\"summary\":{\"passed\":2,\"passed_fallback\":2,\"failed\":1,\"skipped\":1,\"duration_sec\":1.25},"
            + "\"perf_micro_soak\":{\"fps_avg\":59.5,\"cpu_frame_ms\":6.1,\"gpu_frame_ms\":8.2,\"power_w_avg\":3.4,\"temp_delta_c\":1.5,\"rss_delta_mb\":0.00},"
            + "\"results\":["
            + "{\"id\":\"mem.alias\",\"version\":1,\"category\":\"memory\",\"status\":\"PASS-FALLBACK\",\"path\":\"shadow\",\"simulated\":true,\"ms\":12,\"rss_peak_mb\":42.5,\"mem_available_end_mb\":6380,\"detail\":\"mode=shadow_pool\"},"
            + "{\"id\":\"fg.chain_smoke\",\"version\":1,\"category\":\"perf\",\"status\":\"PASS-FALLBACK\",\"path\":\"dummy_desc\",\"simulated\":true,\"ms\":45,\"rss_peak_mb\":55.0,\"mem_available_end_mb\":6350,\"detail\":\"native=ok\",\"rp_delta\":10,\"bar_full_delta\":0,\"bar_scoped_delta\":40,\"bar_kept_delta\":8},"
            + "{\"id\":\"tex.rgba_bcn\",\"version\":1,\"category\":\"textures\",\"status\":\"FAIL\",\"path\":\"bcn_transcode\",\"simulated\":true,\"ms\":19,\"rss_peak_mb\":60.0,\"mem_available_end_mb\":6340,\"detail\":\"sw_fallback=1\"},"
            + "{\"id\":\"rg.coalesce\",\"version\":1,\"category\":\"rendergraph\",\"status\":\"SKIP\",\"path\":\"native\",\"simulated\":false,\"ms\":1,\"rss_peak_mb\":40.0,\"mem_available_end_mb\":6390,\"detail\":\"unsupported\"}"
            + "]"
            + "}";
        ConformanceActivity.ReportData rep = ConformanceActivity.parseReportJson(reportJson);
        if (!"peanuts-conformance/2".equals(rep.format)) throw new AssertionError("format");
        if (!"aarch64".equals(rep.arch) || !"native".equals(rep.vulkanImpl) || !"Tensor G4".equals(rep.soc)) throw new AssertionError("platform/soc");
        if (rep.ramTotalMb != 11500 || rep.ramAvailableStartMb != 6400 || rep.memoryClassMb != 256 || rep.batteryPct != 88 || !"none".equals(rep.thermalStatusStart)) throw new AssertionError("fingerprint");
        if (!"MaliStock".equals(rep.selectedBackend) || !"ShadowBufferPool".equals(rep.memoryStrategy)) throw new AssertionError("hal fields");
        if (!rep.forceShadow || !rep.forceBcnFallback || !rep.forceNoNullDesc) throw new AssertionError("simulation flags");
        if (rep.passed != 2 || rep.passedFallback != 2 || rep.failed != 1 || rep.skipped != 1) throw new AssertionError("counts");
        if (rep.perf == null || rep.perf.fpsAvg < 59.0) throw new AssertionError("perf");
        if (rep.results.size() != 4) throw new AssertionError("results.size");
        ConformanceActivity.ScenarioResult fg = rep.results.get(1);
        if (!"PASS-FALLBACK".equals(fg.status) || !"dummy_desc".equals(fg.path) || !fg.simulated || fg.version != 1 || fg.memAvailableEndMb != 6350) {
            throw new AssertionError("fg v2 metadata mismatch");
        }
        if (!fg.hasRpMetrics || fg.rpDelta != 10 || fg.barFullDelta != 0 || fg.barScopedDelta != 40 || fg.barKeptDelta != 8) {
            throw new AssertionError("fg metrics mismatch");
        }
        System.out.println("JVM_CONFORMANCE_PARSE_OK");
    }
}
""",
            }

            java_files: list[str] = []
            for rel, content in stubs.items():
                target = src_dir / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(content, encoding="utf-8", newline="\n")
                java_files.append(str(target))

            copied_activity = src_dir / "dev" / "peanuts" / "app" / "ConformanceActivity.java"
            copied_activity.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(activity_src, copied_activity)
            java_files.append(str(copied_activity))

            comp = subprocess.run(
                [javac, "-Xlint:all", "-Werror", "-d", str(out_dir), *java_files],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(comp.returncode, 0, f"javac failed:\n{comp.stdout}\n{comp.stderr}")

            run = subprocess.run(
                [java, "-cp", str(out_dir), "ConformanceDriver"],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(run.returncode, 0, f"java driver failed:\n{run.stdout}\n{run.stderr}")
            self.assertIn("JVM_CONFORMANCE_PARSE_OK", run.stdout)

    def test_ndk_clang_syntax_checks(self) -> None:
        clang = _find_ndk_clang()
        if not clang:
            self.skipTest("Android NDK clang not found")

        with tempfile.TemporaryDirectory() as tmpdir:
            gen_inc = pathlib.Path(tmpdir)
            shutil.copyfile(ROOT / "engine/peanuts/profile/game_profile_generic.h", gen_inc / "game_profile.h")
            shutil.copyfile(ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h", gen_inc / "vk_prewarm_seed.h")
            (gen_inc / "pn_host_version.h").write_text(
                '#pragma once\n#define NX_APP_VERSION "0.2.1"\n#define NX_COMMIT "deadbeef"\n',
                encoding="utf-8",
                newline="\n",
            )
            includes = [
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/include'}",
                f"-I{ROOT / 'engine/gfx/vk_android'}",
                f"-I{ROOT / 'engine/gfx/vk_android/lsfg'}",
                f"-I{ROOT / 'engine/gfx/nvn/include'}",
                f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                f"-I{ROOT / 'engine/host'}",
                f"-I{ROOT / 'engine/host/android'}",
                f"-I{ROOT / 'engine/peanuts/coop'}",
            ]
            common = ["-fsyntax-only", "-std=gnu11", "-Wall", "-Wno-unused-function", "-Wno-format", "-D_GNU_SOURCE", "-DNX_COOP_VENDOR=1"]

            checks = [
                (["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=1", "-DPN_HAS_RT_GPU_HAL=1"], ROOT / "engine/gfx/vk_android/lsfg/lsfg_dll.c"),
                (["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=0", "-DPN_HAS_RT_GPU_HAL=0"], ROOT / "engine/gfx/vk_android/lsfg/lsfg_dll.c"),
                (["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=1", "-DPN_HAS_RT_GPU_HAL=1"], ROOT / "engine/gfx/vk_android/lsfg/lsfg_chain.c"),
                (["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=1", "-DPN_HAS_RT_GPU_HAL=1"], ROOT / "engine/gfx/vk_android/vka_framegen.c"),
                (["-DPN_HAS_RT_GPU_HAL=1"], ROOT / "engine/gfx/vk_android/vka_hal.c"),
                (["-DPN_HAS_RT_GPU_HAL=1"], ROOT / "engine/gfx/vk_android/vka_tex.c"),
                (["-DNX_LSFG", "-DPN_HAS_RT_FRAMEGEN=1", "-DPN_HAS_RT_GPU_HAL=1"], ROOT / "engine/gfx/vk_android/vka_conformance.c"),
                ([], ROOT / "app/src/main/cpp/nxlaunch.c"),
            ]
            for extra_flags, path in checks:
                res = subprocess.run(
                    [clang, *common, *extra_flags, *includes, str(path)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, f"clang syntax check failed for {path} ({extra_flags}):\n{res.stderr}")


if __name__ == "__main__":
    unittest.main()
