// Peanuts Native — Standalone Conformance APK Activity
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

package dev.peanuts.app;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.ClipData;
import android.content.Intent;
import android.graphics.Color;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.view.Display;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Standalone Multi-GPU Conformance Suite activity (dev.nxnative.android.conformance).
 * Runs synthetic Vulkan/HAL/LSFG conformance scenarios without Switch dumps or keys,
 * supports Standard Mode vs Simulated Mali Mode, displays live HAL and per-test
 * metrics, and exports conformance-report.json via LogProvider.
 */
public final class ConformanceActivity extends Activity {
    public static final String REPORT_FILE_NAME = "conformance-report.json";

    public static final class HalSummary {
        public final String gpuName;
        public final String vkApi;
        public final String vulkanTier;
        public final String driverName;
        public final String driverVersion;
        public final String selectedBackend;
        public final String memoryStrategy;
        public final String error;

        public HalSummary(String gpuName, String vkApi, String vulkanTier, String driverName,
                          String driverVersion, String selectedBackend, String memoryStrategy, String error) {
            this.gpuName = gpuName;
            this.vkApi = vkApi;
            this.vulkanTier = vulkanTier;
            this.driverName = driverName;
            this.driverVersion = driverVersion;
            this.selectedBackend = selectedBackend;
            this.memoryStrategy = memoryStrategy;
            this.error = error;
        }
    }

    public static final class PerfMetrics {
        public final double fpsAvg;
        public final double cpuFrameMs;
        public final double gpuFrameMs;
        public final double powerWAvg;
        public final double tempDeltaC;
        public final double rssDeltaMb;

        public PerfMetrics(double fpsAvg, double cpuFrameMs, double gpuFrameMs,
                           double powerWAvg, double tempDeltaC, double rssDeltaMb) {
            this.fpsAvg = fpsAvg;
            this.cpuFrameMs = cpuFrameMs;
            this.gpuFrameMs = gpuFrameMs;
            this.powerWAvg = powerWAvg;
            this.tempDeltaC = tempDeltaC;
            this.rssDeltaMb = rssDeltaMb;
        }
    }

    public static final class ScenarioResult {
        public final String id;
        public final int version;
        public final String category;
        public final String status;
        public final String path;
        public final boolean simulated;
        public final double ms;
        public final double rssPeakMb;
        public final long memAvailableEndMb;
        public final String detail;
        public final long rpDelta;
        public final long barFullDelta;
        public final long barScopedDelta;
        public final long barKeptDelta;
        public final boolean hasRpMetrics;

        public ScenarioResult(String id, int version, String category, String status, String path,
                              boolean simulated, double ms, double rssPeakMb, long memAvailableEndMb,
                              String detail, long rpDelta, long barFullDelta, long barScopedDelta,
                              long barKeptDelta, boolean hasRpMetrics) {
            this.id = id;
            this.version = version;
            this.category = category;
            this.status = status;
            this.path = path;
            this.simulated = simulated;
            this.ms = ms;
            this.rssPeakMb = rssPeakMb;
            this.memAvailableEndMb = memAvailableEndMb;
            this.detail = detail;
            this.rpDelta = rpDelta;
            this.barFullDelta = barFullDelta;
            this.barScopedDelta = barScopedDelta;
            this.barKeptDelta = barKeptDelta;
            this.hasRpMetrics = hasRpMetrics;
        }
    }

    public static final class ReportData {
        public final String format;
        public final String appVersion;
        public final String commit;
        public final String platform;
        public final String arch;
        public final String vulkanImpl;
        public final String model;
        public final String soc;
        public final int androidApi;
        public final String gpuRenderer;
        public final String driverName;
        public final String driverVersion;
        public final String selectedBackend;
        public final String memoryStrategy;
        public final long ramTotalMb;
        public final long ramAvailableStartMb;
        public final long swapTotalMb;
        public final long memoryClassMb;
        public final long largeMemoryClassMb;
        public final boolean lowRamDevice;
        public final String thermalStatusStart;
        public final int batteryPct;
        public final boolean charging;
        public final double refreshHz;
        public final boolean forceShadow;
        public final boolean forceBcnFallback;
        public final boolean forceNoNullDesc;
        public final int passed;
        public final int passedFallback;
        public final int failed;
        public final int skipped;
        public final double durationSec;
        public final PerfMetrics perf;
        public final List<ScenarioResult> results;

        public ReportData(String format, String appVersion, String commit,
                          String platform, String arch, String vulkanImpl,
                          String model, String soc, int androidApi,
                          String gpuRenderer, String driverName, String driverVersion,
                          String selectedBackend, String memoryStrategy,
                          long ramTotalMb, long ramAvailableStartMb, long swapTotalMb,
                          long memoryClassMb, long largeMemoryClassMb, boolean lowRamDevice,
                          String thermalStatusStart, int batteryPct, boolean charging, double refreshHz,
                          boolean forceShadow, boolean forceBcnFallback, boolean forceNoNullDesc,
                          int passed, int passedFallback, int failed, int skipped, double durationSec,
                          PerfMetrics perf, List<ScenarioResult> results) {
            this.format = format;
            this.appVersion = appVersion;
            this.commit = commit;
            this.platform = platform;
            this.arch = arch;
            this.vulkanImpl = vulkanImpl;
            this.model = model;
            this.soc = soc;
            this.androidApi = androidApi;
            this.gpuRenderer = gpuRenderer;
            this.driverName = driverName;
            this.driverVersion = driverVersion;
            this.selectedBackend = selectedBackend;
            this.memoryStrategy = memoryStrategy;
            this.ramTotalMb = ramTotalMb;
            this.ramAvailableStartMb = ramAvailableStartMb;
            this.swapTotalMb = swapTotalMb;
            this.memoryClassMb = memoryClassMb;
            this.largeMemoryClassMb = largeMemoryClassMb;
            this.lowRamDevice = lowRamDevice;
            this.thermalStatusStart = thermalStatusStart;
            this.batteryPct = batteryPct;
            this.charging = charging;
            this.refreshHz = refreshHz;
            this.forceShadow = forceShadow;
            this.forceBcnFallback = forceBcnFallback;
            this.forceNoNullDesc = forceNoNullDesc;
            this.passed = passed;
            this.passedFallback = passedFallback;
            this.failed = failed;
            this.skipped = skipped;
            this.durationSec = durationSec;
            this.perf = perf;
            this.results = results;
        }
    }

    private static final class JsonParser {
        private final String src;
        private int pos;

        JsonParser(String src) {
            this.src = src == null ? "" : src;
        }

        Object parse() {
            skipWs();
            if (pos >= src.length()) return null;
            return readValue();
        }

        private void skipWs() {
            while (pos < src.length()) {
                char c = src.charAt(pos);
                if (c == ' ' || c == '\t' || c == '\n' || c == '\r') pos++;
                else break;
            }
        }

        private Object readValue() {
            skipWs();
            if (pos >= src.length()) throw new IllegalArgumentException("Unexpected end of JSON");
            char c = src.charAt(pos);
            if (c == '{') return readObject();
            if (c == '[') return readArray();
            if (c == '"') return readString();
            if (c == 't') { expect("true"); return Boolean.TRUE; }
            if (c == 'f') { expect("false"); return Boolean.FALSE; }
            if (c == 'n') { expect("null"); return null; }
            return readNumber();
        }

        private void expect(String lit) {
            if (!src.startsWith(lit, pos)) throw new IllegalArgumentException("Expected " + lit + " at " + pos);
            pos += lit.length();
        }

        private Map<String, Object> readObject() {
            Map<String, Object> map = new LinkedHashMap<>();
            pos++; // '{'
            skipWs();
            if (pos < src.length() && src.charAt(pos) == '}') { pos++; return map; }
            while (pos < src.length()) {
                skipWs();
                String key = readString();
                skipWs();
                if (pos >= src.length() || src.charAt(pos) != ':') {
                    throw new IllegalArgumentException("Expected ':' at " + pos);
                }
                pos++;
                Object val = readValue();
                map.put(key, val);
                skipWs();
                if (pos < src.length() && src.charAt(pos) == ',') { pos++; continue; }
                if (pos < src.length() && src.charAt(pos) == '}') { pos++; return map; }
                throw new IllegalArgumentException("Expected ',' or '}' at " + pos);
            }
            throw new IllegalArgumentException("Unterminated object");
        }

        private List<Object> readArray() {
            List<Object> list = new ArrayList<>();
            pos++; // '['
            skipWs();
            if (pos < src.length() && src.charAt(pos) == ']') { pos++; return list; }
            while (pos < src.length()) {
                list.add(readValue());
                skipWs();
                if (pos < src.length() && src.charAt(pos) == ',') { pos++; continue; }
                if (pos < src.length() && src.charAt(pos) == ']') { pos++; return list; }
                throw new IllegalArgumentException("Expected ',' or ']' at " + pos);
            }
            throw new IllegalArgumentException("Unterminated array");
        }

        private String readString() {
            if (pos >= src.length() || src.charAt(pos) != '"') {
                throw new IllegalArgumentException("Expected string at " + pos);
            }
            pos++;
            StringBuilder sb = new StringBuilder();
            while (pos < src.length()) {
                char c = src.charAt(pos++);
                if (c == '"') return sb.toString();
                if (c == '\\') {
                    if (pos >= src.length()) throw new IllegalArgumentException("Unterminated escape");
                    char e = src.charAt(pos++);
                    switch (e) {
                        case '"': case '\\': case '/': sb.append(e); break;
                        case 'b': sb.append('\b'); break;
                        case 'f': sb.append('\f'); break;
                        case 'n': sb.append('\n'); break;
                        case 'r': sb.append('\r'); break;
                        case 't': sb.append('\t'); break;
                        case 'u':
                            if (pos + 4 > src.length()) throw new IllegalArgumentException("Bad unicode escape");
                            sb.append((char) Integer.parseInt(src.substring(pos, pos + 4), 16));
                            pos += 4;
                            break;
                        default:
                            sb.append(e);
                            break;
                    }
                } else {
                    sb.append(c);
                }
            }
            throw new IllegalArgumentException("Unterminated string");
        }

        private Number readNumber() {
            int start = pos;
            if (pos < src.length() && src.charAt(pos) == '-') pos++;
            boolean isFloat = false;
            while (pos < src.length()) {
                char c = src.charAt(pos);
                if (c >= '0' && c <= '9') pos++;
                else if (c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-') { isFloat = true; pos++; }
                else break;
            }
            String num = src.substring(start, pos);
            if (num.isEmpty()) throw new IllegalArgumentException("Invalid number at " + start);
            return isFloat ? Double.valueOf(num) : Long.valueOf(num);
        }
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> asMap(Object o) {
        return (o instanceof Map<?, ?>) ? (Map<String, Object>) o : Collections.emptyMap();
    }

    @SuppressWarnings("unchecked")
    private static List<Object> asList(Object o) {
        return (o instanceof List<?>) ? (List<Object>) o : Collections.emptyList();
    }

    private static String strVal(Map<String, Object> m, String key, String def) {
        Object v = m.get(key);
        return v instanceof String ? (String) v : def;
    }

    private static int intVal(Map<String, Object> m, String key, int def) {
        Object v = m.get(key);
        return v instanceof Number ? ((Number) v).intValue() : def;
    }

    private static long longVal(Map<String, Object> m, String key, long def) {
        Object v = m.get(key);
        return v instanceof Number ? ((Number) v).longValue() : def;
    }

    private static double doubleVal(Map<String, Object> m, String key, double def) {
        Object v = m.get(key);
        return v instanceof Number ? ((Number) v).doubleValue() : def;
    }

    private static boolean boolVal(Map<String, Object> m, String key, boolean def) {
        Object v = m.get(key);
        return v instanceof Boolean ? (Boolean) v : def;
    }

    public static HalSummary parseHalProbeJson(String json) {
        if (json == null || json.trim().isEmpty()) return null;
        try {
            Map<String, Object> root = asMap(new JsonParser(json).parse());
            if (root.isEmpty()) return null;
            return new HalSummary(
                    strVal(root, "gpu_name", "Unknown GPU"),
                    strVal(root, "vk_api", "0.0.0"),
                    strVal(root, "vulkan_tier", ""),
                    strVal(root, "driver_name", ""),
                    strVal(root, "driver_version", ""),
                    strVal(root, "selected_backend", "Unknown"),
                    strVal(root, "memory_strategy", "Unknown"),
                    strVal(root, "error", "")
            );
        } catch (RuntimeException e) {
            return null;
        }
    }

    public static ReportData parseReportJson(String json) {
        if (json == null || json.trim().isEmpty()) return null;
        try {
            Map<String, Object> root = asMap(new JsonParser(json).parse());
            if (root.isEmpty()) return null;
            Map<String, Object> dev = asMap(root.get("device"));
            Map<String, Object> sim = asMap(root.get("simulation"));
            Map<String, Object> sum = asMap(root.get("summary"));
            Map<String, Object> perfMap = root.get("perf_micro_soak") instanceof Map<?, ?>
                    ? asMap(root.get("perf_micro_soak")) : null;
            PerfMetrics perf = perfMap == null ? null : new PerfMetrics(
                    doubleVal(perfMap, "fps_avg", 0.0),
                    doubleVal(perfMap, "cpu_frame_ms", 0.0),
                    doubleVal(perfMap, "gpu_frame_ms", 0.0),
                    doubleVal(perfMap, "power_w_avg", 0.0),
                    doubleVal(perfMap, "temp_delta_c", 0.0),
                    doubleVal(perfMap, "rss_delta_mb", 0.0)
            );
            List<ScenarioResult> rows = new ArrayList<>();
            for (Object item : asList(root.get("results"))) {
                Map<String, Object> rm = asMap(item);
                if (rm.isEmpty()) continue;
                boolean hasRp = rm.containsKey("rp_delta");
                rows.add(new ScenarioResult(
                        strVal(rm, "id", ""),
                        intVal(rm, "version", 1),
                        strVal(rm, "category", ""),
                        strVal(rm, "status", "FAIL"),
                        strVal(rm, "path", "native"),
                        boolVal(rm, "simulated", false),
                        doubleVal(rm, "ms", 0.0),
                        doubleVal(rm, "rss_peak_mb", 0.0),
                        longVal(rm, "mem_available_end_mb", -1L),
                        strVal(rm, "detail", ""),
                        longVal(rm, "rp_delta", 0L),
                        longVal(rm, "bar_full_delta", 0L),
                        longVal(rm, "bar_scoped_delta", 0L),
                        longVal(rm, "bar_kept_delta", 0L),
                        hasRp
                ));
            }
            return new ReportData(
                    strVal(root, "format", ""),
                    strVal(root, "app_version", "unknown"),
                    strVal(root, "commit", "unknown"),
                    strVal(root, "platform", "android"),
                    strVal(root, "arch", "unknown"),
                    strVal(root, "vulkan_impl", "native"),
                    strVal(dev, "model", ""),
                    strVal(dev, "soc", "unknown"),
                    intVal(dev, "android_api", 0),
                    strVal(dev, "gpu_renderer", ""),
                    strVal(dev, "driver_name", ""),
                    strVal(dev, "driver_version", ""),
                    strVal(dev, "selected_backend", "Unknown"),
                    strVal(dev, "memory_strategy", "Unknown"),
                    longVal(dev, "ram_total_mb", -1L),
                    longVal(dev, "ram_available_start_mb", -1L),
                    longVal(dev, "swap_total_mb", -1L),
                    longVal(dev, "memory_class_mb", -1L),
                    longVal(dev, "large_memory_class_mb", -1L),
                    boolVal(dev, "low_ram_device", false),
                    strVal(dev, "thermal_status_start", "unknown"),
                    intVal(dev, "battery_pct", -1),
                    boolVal(dev, "charging", false),
                    doubleVal(dev, "refresh_hz", 0.0),
                    boolVal(sim, "force_shadow", false),
                    boolVal(sim, "force_bcn_fallback", false),
                    boolVal(sim, "force_no_null_desc", false),
                    intVal(sum, "passed", 0),
                    intVal(sum, "passed_fallback", 0),
                    intVal(sum, "failed", 0),
                    intVal(sum, "skipped", 0),
                    doubleVal(sum, "duration_sec", 0.0),
                    perf,
                    Collections.unmodifiableList(rows)
            );
        } catch (RuntimeException e) {
            return null;
        }
    }

    private final Handler ui = new Handler(Looper.getMainLooper());
    private LinearLayout content;
    private boolean simulatedMaliMode;
    private boolean running;
    private boolean nativeEnvApplied;
    private HalSummary halSummary;
    private ReportData lastReport;
    private int lastReturnCode = Integer.MIN_VALUE;
    private String lastError;
    private File reportFile;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        reportFile = new File(LogProvider.dir(this), REPORT_FILE_NAME);
        FrameLayout frame = new FrameLayout(this);
        frame.setBackgroundColor(PUi.col(this, R.color.pn_bg));
        frame.addView(new PeanutBackgroundView(this), new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setContentView(frame);
        content = PUi.page(this, frame, 760);
        ((View) content.getParent()).setFocusable(false);
        render();
        probeHalAsync();
    }

    private static String mapThermalStatus(int st) {
        switch (st) {
            case PowerManager.THERMAL_STATUS_NONE: return "none";
            case PowerManager.THERMAL_STATUS_LIGHT: return "light";
            case PowerManager.THERMAL_STATUS_MODERATE: return "moderate";
            case PowerManager.THERMAL_STATUS_SEVERE: return "severe";
            case PowerManager.THERMAL_STATUS_CRITICAL: return "critical";
            case PowerManager.THERMAL_STATUS_EMERGENCY: return "emergency";
            case PowerManager.THERMAL_STATUS_SHUTDOWN: return "shutdown";
            default: return "unknown";
        }
    }

    private String[] collectDeviceContextEnvs() {
        List<String> envs = new ArrayList<>();
        if (Build.VERSION.SDK_INT >= 31 && Build.SOC_MODEL != null && !Build.SOC_MODEL.isEmpty()
                && !"UNKNOWN".equalsIgnoreCase(Build.SOC_MODEL)) {
            envs.add("NX_CONF_SOC=" + Build.SOC_MODEL);
        }
        ActivityManager am = (ActivityManager) getSystemService(ACTIVITY_SERVICE);
        if (am != null) {
            envs.add("NX_CONF_MEMORY_CLASS_MB=" + am.getMemoryClass());
            envs.add("NX_CONF_LARGE_MEMORY_CLASS_MB=" + am.getLargeMemoryClass());
            envs.add("NX_CONF_LOW_RAM_DEVICE=" + (am.isLowRamDevice() ? "1" : "0"));
        }
        PowerManager pm = (PowerManager) getSystemService(POWER_SERVICE);
        if (pm != null && Build.VERSION.SDK_INT >= 29) {
            envs.add("NX_CONF_THERMAL_STATUS=" + mapThermalStatus(pm.getCurrentThermalStatus()));
        }
        BatteryManager bm = (BatteryManager) getSystemService(BATTERY_SERVICE);
        if (bm != null) {
            int pct = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY);
            if (pct >= 0 && pct <= 100) envs.add("NX_CONF_BATTERY_PCT=" + pct);
            envs.add("NX_CONF_CHARGING=" + (bm.isCharging() ? "1" : "0"));
        }
        if (Build.VERSION.SDK_INT >= 30) {
            Display disp = getDisplay();
            if (disp != null) {
                envs.add(String.format(Locale.US, "NX_CONF_REFRESH_HZ=%.2f", disp.getRefreshRate()));
            }
        }
        return envs.toArray(new String[0]);
    }

    private void ensureNativeReady() {
        Native.loadStandalone();
        if (!nativeEnvApplied) {
            File log = new File(LogProvider.dir(this),
                    "conformance-" + new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.ROOT).format(new Date()) + ".log");
            Native.openLog(log.getPath());
            GpuDriver.Info drv = GpuDriver.selected(this);
            List<String> envs = new ArrayList<>();
            envs.add("NX_APP_VERSION=" + BuildConfig.VERSION_NAME);
            envs.add("NX_COMMIT=" + BuildConfig.NX_COMMIT);
            if (drv != null) envs.add("DM_VK_DRIVER=" + drv.dir.getPath());
            Collections.addAll(envs, collectDeviceContextEnvs());
            Native.selftestEnv(envs.toArray(new String[0]));
            Native.note("conformance apk: " + BuildConfig.VERSION_NAME + " (" + BuildConfig.NX_COMMIT + "), device "
                    + Build.MANUFACTURER + " " + Build.MODEL + ", Android " + Build.VERSION.RELEASE);
            nativeEnvApplied = true;
        }
    }

    private void probeHalAsync() {
        new Thread(() -> {
            HalSummary parsed = null;
            String err = null;
            try {
                ensureNativeReady();
                String json = Native.halProbe(new String[0]);
                parsed = parseHalProbeJson(json);
                if (parsed == null) err = "HAL probe returned empty output";
                else if (!parsed.error.isEmpty()) err = parsed.error;
            } catch (Throwable t) {
                err = t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
            }
            HalSummary finalParsed = parsed;
            String finalErr = err;
            ui.post(() -> {
                if (isFinishing() || isDestroyed()) return;
                halSummary = finalParsed;
                if (finalErr != null && lastReport == null) lastError = finalErr;
                render();
            });
        }, "nxconformance-probe").start();
    }

    private void runSuiteAsync() {
        if (running) return;
        running = true;
        lastError = null;
        final boolean maliMode = simulatedMaliMode;
        render();
        new Thread(null, () -> {
            int rc = -1;
            ReportData parsed = null;
            String err = null;
            try {
                ensureNativeReady();
                Native.selftestEnv(collectDeviceContextEnvs());
                rc = Native.conformanceRun("", reportFile.getPath(), maliMode, maliMode, maliMode);
                if (reportFile.isFile()) {
                    byte[] bytes = Files.readAllBytes(reportFile.toPath());
                    parsed = parseReportJson(new String(bytes, StandardCharsets.UTF_8));
                    if (parsed == null) err = "Could not parse conformance-report.json";
                } else {
                    err = "conformance-report.json was not written (rc=" + rc + ")";
                }
            } catch (Throwable t) {
                err = t.getMessage() != null ? t.getMessage() : t.getClass().getSimpleName();
            }
            int finalRc = rc;
            ReportData finalParsed = parsed;
            String finalErr = err;
            ui.post(() -> {
                if (isFinishing() || isDestroyed()) return;
                running = false;
                lastReturnCode = finalRc;
                if (finalParsed != null) lastReport = finalParsed;
                lastError = finalErr;
                render();
            });
        }, "nxconformance-run", 1 << 20).start();
    }

    private void shareReport() {
        if (reportFile == null || !reportFile.isFile()) return;
        Uri uri = LogProvider.uri(reportFile);
        Intent send = new Intent(Intent.ACTION_SEND)
                .setType("application/json")
                .putExtra(Intent.EXTRA_STREAM, uri)
                .putExtra(Intent.EXTRA_SUBJECT, "Peanuts Conformance report")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        send.setClipData(ClipData.newRawUri(reportFile.getName(), uri));
        startActivity(Intent.createChooser(send, "Share conformance-report.json"));
    }

    private void showScenarioSheet(ScenarioResult r) {
        Sheet.Body body = new Sheet.Body(this);
        LinearLayout box = PUi.inner(this, R.color.pn_tint);
        PUi.add(box, PUi.status(this, r.status, statusColor(r.status)), 0);
        PUi.add(box, PUi.small(this, String.format(Locale.US,
                "Category: %s (v%d), Path: %s%s, Duration: %.2f ms",
                r.category, r.version, r.path, r.simulated ? " (simulated)" : "", r.ms)), 6);
        if (r.rssPeakMb > 0.0 || r.memAvailableEndMb >= 0) {
            PUi.add(box, PUi.small(this, String.format(Locale.US,
                    "Peak RSS: %.1f MiB, MemAvailable end: %d MiB", r.rssPeakMb, r.memAvailableEndMb)), 6);
        }
        if (r.detail != null && !r.detail.isEmpty()) {
            PUi.add(box, PUi.body(this, r.detail), 8);
        }
        if (r.hasRpMetrics) {
            PUi.add(box, PUi.small(this, String.format(Locale.US,
                    "RenderPasses: %d, Full barriers: %d, Scoped barriers: %d, Kept barriers: %d",
                    r.rpDelta, r.barFullDelta, r.barScopedDelta, r.barKeptDelta)), 8);
        }
        body.group(box);
        PUi.sheet(this, r.id, body)
                .setPositiveButton("Close", null)
                .show();
    }

    private static int statusColor(String st) {
        if ("PASS".equals(st) || "PASS-FALLBACK".equals(st)) return R.color.pn_leaf;
        if ("SKIP".equals(st)) return R.color.pn_accent;
        return R.color.pn_danger;
    }

    private void render() {
        content.removeAllViews();
        String subtitle = BuildConfig.VERSION_NAME + " (" + BuildConfig.NX_COMMIT + ")";
        content.addView(PUi.header(this, PUi.badge(this, 36), "Peanuts Conformance", subtitle, null));
        PUi.add(content, PUi.body(this,
                "Standalone synthetic Vulkan and HAL verification suite. Zero game dumps or keys required."), 4);

        // 1. Mode & Controls Card
        LinearLayout ctrlCard = PUi.card(this);
        PUi.add(ctrlCard, PUi.heading(this, "Execution mode"), 0);
        PUi.Segmented modeTabs = Sheet.tabs(
                this,
                new String[]{"Standard Mode", "Simulated Mali Mode"},
                simulatedMaliMode ? 1 : 0,
                idx -> {
                    simulatedMaliMode = (idx == 1);
                    render();
                });
        PUi.add(ctrlCard, modeTabs, 10);
        String modeDesc = simulatedMaliMode
                ? "Forces ShadowBufferPool, software BCn decode, and 1x1 dummy descriptor fallback (no nullDescriptor)."
                : "Uses native GPU features, memory placement, and BCn hardware support as reported by this device.";
        PUi.add(ctrlCard, PUi.small(this, modeDesc), 8);

        PUi.Action runBtn = PUi.action(this, 0, running ? "Running Conformance Suite..." : "Run Conformance Suite",
                PUi.Kind.PRIMARY, v -> runSuiteAsync());
        runBtn.setEnabled(!running);
        PUi.add(ctrlCard, runBtn, 14);

        if (running) {
            ProgressBar bar = PUi.progress(this);
            bar.setIndeterminate(true);
            PUi.add(ctrlCard, bar, 10);
        }

        boolean canShare = !running && reportFile != null && reportFile.isFile();
        Button shareBtn = PUi.button(this, "Share conformance-report.json", PUi.Kind.TONAL, v -> shareReport());
        shareBtn.setEnabled(canShare);
        PUi.add(ctrlCard, shareBtn, 10);
        PUi.add(content, ctrlCard, 12);

        // 2. HAL & Summary Card
        LinearLayout halCard = PUi.card(this);
        LinearLayout halHead = PUi.row(this);
        halHead.setGravity(Gravity.CENTER_VERTICAL);
        halHead.addView(PUi.heading(this, "HAL and device summary"), PUi.weight());
        if (lastReport != null) {
            boolean ok = lastReport.failed == 0 && lastReturnCode == 0;
            String badge = ok ? "ALL PASSED" : (lastReport.failed + " FAILED");
            halHead.addView(PUi.status(this, badge, ok ? R.color.pn_leaf : R.color.pn_danger), PUi.wrap());
        } else if (halSummary != null && halSummary.error.isEmpty()) {
            halHead.addView(PUi.status(this, halSummary.selectedBackend, R.color.pn_leaf), PUi.wrap());
        } else {
            halHead.addView(PUi.status(this, running ? "Probing" : "Ready", R.color.pn_accent), PUi.wrap());
        }
        PUi.add(halCard, halHead, 0);

        LinearLayout halBox = PUi.inner(this, R.color.pn_tint);
        if (lastReport != null) {
            String activeMode = lastReport.forceShadow
                    ? "Simulated Mali (Shadow + SW BCn + DummyDesc)"
                    : "Standard Device HAL";
            PUi.add(halBox, PUi.text(this, "Backend: " + lastReport.selectedBackend + " | Memory: " + lastReport.memoryStrategy,
                    13, R.color.pn_text, 600), 0);
            PUi.add(halBox, PUi.small(this, "GPU: " + lastReport.gpuRenderer + " (" + lastReport.vulkanImpl + ")"), 4);
            PUi.add(halBox, PUi.small(this, "Driver: " + lastReport.driverName + " (" + lastReport.driverVersion + ")"), 4);
            PUi.add(halBox, PUi.small(this, "Profile mode: " + activeMode), 4);
            if (lastReport.ramTotalMb > 0) {
                PUi.add(halBox, PUi.small(this, String.format(Locale.US,
                        "RAM: %d MiB free / %d MiB total (class %d / %d MiB), thermal: %s",
                        lastReport.ramAvailableStartMb, lastReport.ramTotalMb,
                        lastReport.memoryClassMb, lastReport.largeMemoryClassMb,
                        lastReport.thermalStatusStart)), 4);
            }
            PUi.add(halBox, PUi.small(this, String.format(Locale.US,
                    "Results: %d passed (%d fallback), %d failed, %d skipped in %.2f s",
                    lastReport.passed, lastReport.passedFallback, lastReport.failed, lastReport.skipped, lastReport.durationSec)), 6);
            if (lastReport.perf != null) {
                PUi.add(halBox, PUi.small(this, String.format(Locale.US,
                        "Perf micro-soak: %.1f FPS, CPU %.2f ms, frame %.2f ms, RSS delta %.2f MiB, temp delta %.2f C",
                        lastReport.perf.fpsAvg, lastReport.perf.cpuFrameMs, lastReport.perf.gpuFrameMs,
                        lastReport.perf.rssDeltaMb, lastReport.perf.tempDeltaC)), 4);
            }
        } else if (halSummary != null && halSummary.error.isEmpty()) {
            PUi.add(halBox, PUi.text(this, "Backend: " + halSummary.selectedBackend + " | Memory: " + halSummary.memoryStrategy,
                    13, R.color.pn_text, 600), 0);
            PUi.add(halBox, PUi.small(this, "GPU: " + halSummary.gpuName + " (Vulkan " + halSummary.vkApi + ")"), 4);
            PUi.add(halBox, PUi.small(this, "Driver: " + halSummary.driverName + " (" + halSummary.driverVersion + ")"), 4);
        } else {
            PUi.add(halBox, PUi.small(this, lastError != null ? lastError : "Probing Vulkan HAL capabilities..."), 0);
        }
        PUi.add(halCard, halBox, 10);
        if (lastError != null && lastReport != null) {
            PUi.add(halCard, PUi.status(this, lastError, R.color.pn_danger), 8);
        }
        PUi.add(content, halCard, 12);

        // 3. Per-test scenario rows
        if (lastReport != null && !lastReport.results.isEmpty()) {
            PUi.add(content, PUi.section(this, "Scenario results"), PUi.SECTION_GAP);
            LinearLayout list = PUi.listCard(this);
            for (int i = 0; i < lastReport.results.size(); i++) {
                ScenarioResult r = lastReport.results.get(i);
                if (i > 0) list.addView(PUi.divider(this));
                LinearLayout row = PUi.row(this);
                row.setPadding(PUi.dp(this, 12), PUi.dp(this, 10), PUi.dp(this, 12), PUi.dp(this, 10));
                row.setBackground(ThemeParts.pressable(this, ThemeParts.Part.ROW, Color.TRANSPARENT, PUi.dp(this, 14), 0, 0));
                row.setClickable(true);
                row.setFocusable(true);
                row.setOnClickListener(v -> showScenarioSheet(r));

                LinearLayout col = new LinearLayout(this);
                col.setOrientation(LinearLayout.VERTICAL);
                LinearLayout top = PUi.row(this);
                top.addView(PUi.text(this, r.id, 15, R.color.pn_text, 600), PUi.weight());
                top.addView(PUi.status(this, r.status, statusColor(r.status)), PUi.wrap());
                col.addView(top, PUi.fill());

                String simTag = r.simulated ? " sim" : "";
                String meta = String.format(Locale.US, "%s v%d | %s%s | %.1f ms",
                        r.category, r.version, r.path, simTag, r.ms);
                if (r.detail != null && !r.detail.isEmpty()) meta = meta + " | " + r.detail;
                PUi.add(col, PUi.small(this, meta), 4);
                row.addView(col, PUi.fill());
                list.addView(row);
            }
            PUi.add(content, list, 8);
        }
    }
}
