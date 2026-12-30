// Peanuts Native — Typed Java Bridge for Rust Build Engine
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.build;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;

/**
 * Pure-Java typed facade over {@link PnkNative} (`libpeanuts_pack.so`) for streaming shader splitting,
 * streaming Switch archive extraction, NSO rewriting, and profile compilation.
 * Uses only `java.*` and `org.json.*` so host JDK tests compile and verify JSON contracts directly.
 */
public final class RustPackBridge {

    /** Transport interface over the Rust build-engine JNI contracts. */
    public interface Backend {
        String splitShaders(String inputPath, String outDir, String mode);
        /** With the game profile's game.tsv (shader groups, note, key skip); a backend without it splits without the profile */
        default String splitShaders(String inputPath, String outDir, String mode, String gameTsv) {
            return splitShaders(inputPath, outDir, mode);
        }
        String extractArchive(String archivePath, String outDir, String filter);
        String rewriteNso(String nsoPath, String outDir, String moduleName, String target);
        default String rewritePack(
                String dumpPath,
                String outPackDir,
                String gameDir,
                String sdkPatchesTsvPath,
                String modulesCsv,
                String variant) {
            return "{\"ok\":false,\"code\":\"native_unavailable\",\"error\":\"rewritePack is not implemented\"}";
        }
        default String canBuild(String inputPath, String profileDir, String envJson) {
            return "{\"ok\":false,\"code\":\"native_unavailable\",\"error\":\"canBuild is not implemented\"}";
        }
        String compileProfile(String runtimeTomlPath, String outProfileBinPath);
    }

    public static final Backend NATIVE_BACKEND = new Backend() {
        @Override public String canBuild(String inputPath, String profileDir, String envJson) {
            return PnkNative.canBuild(inputPath, profileDir, envJson);
        }
        @Override public String splitShaders(String inputPath, String outDir, String mode) {
            return PnkNative.splitShaders(inputPath, outDir, mode);
        }

        @Override public String splitShaders(String inputPath, String outDir, String mode, String gameTsv) {
            return PnkNative.splitShaders(inputPath, outDir, mode, gameTsv);
        }

        @Override public String extractArchive(String archivePath, String outDir, String filter) {
            return PnkNative.extractArchive(archivePath, outDir, filter);
        }

        @Override public String rewriteNso(String nsoPath, String outDir, String moduleName, String target) {
            return PnkNative.rewriteNso(nsoPath, outDir, moduleName, target);
        }

        @Override public String rewritePack(
                String dumpPath,
                String outPackDir,
                String gameDir,
                String sdkPatchesTsvPath,
                String modulesCsv,
                String variant) {
            return PnkNative.rewritePack(dumpPath, outPackDir, gameDir, sdkPatchesTsvPath, modulesCsv, variant);
        }

        @Override public String compileProfile(String runtimeTomlPath, String outProfileBinPath) {
            return PnkNative.compileProfile(runtimeTomlPath, outProfileBinPath);
        }
    };

    /** Result of `nativeCanBuild` (matching `peanuts-pack can-build --json`). */
    public static final class CanBuildResult {
        public final String mode;
        public final String inputKind;
        public final List<String> reasons;
        public final List<String> missingFormats;
        public final boolean needsOodle;
        public final boolean needsRuntimeCapture;
        public final boolean nativeImportAvailable;

        public CanBuildResult(
                String mode,
                String inputKind,
                List<String> reasons,
                List<String> missingFormats,
                boolean needsOodle,
                boolean needsRuntimeCapture,
                boolean nativeImportAvailable) {
            this.mode = mode == null ? "unsupported" : mode;
            this.inputKind = inputKind == null ? "unknown" : inputKind;
            this.reasons = Collections.unmodifiableList(new ArrayList<>(reasons));
            this.missingFormats = Collections.unmodifiableList(new ArrayList<>(missingFormats));
            this.needsOodle = needsOodle;
            this.needsRuntimeCapture = needsRuntimeCapture;
            this.nativeImportAvailable = nativeImportAvailable;
        }

        public boolean isNative() {
            return "native".equals(mode);
        }

        public boolean isBuildable() {
            return !"unsupported".equals(mode);
        }
    }

    /** Result of `nativeSplitShaders`. */
    public static final class SplitResult {
        public final String mode;
        public final long shaderCount;
        public final long uniqueCount;
        public final String mapPath;
        public final long elapsedMs;

        public SplitResult(String mode, long shaderCount, long uniqueCount, String mapPath, long elapsedMs) {
            this.mode = mode;
            this.shaderCount = shaderCount;
            this.uniqueCount = uniqueCount;
            this.mapPath = mapPath;
            this.elapsedMs = elapsedMs;
        }
    }

    /** Result of `nativeExtractArchive`. */
    public static final class ExtractResult {
        public final String format;
        public final long extractedFiles;
        public final long totalBytes;
        public final long elapsedMs;

        public ExtractResult(String format, long extractedFiles, long totalBytes, long elapsedMs) {
            this.format = format;
            this.extractedFiles = extractedFiles;
            this.totalBytes = totalBytes;
            this.elapsedMs = elapsedMs;
        }
    }

    /** Result of `nativeRewriteNso`. */
    public static final class RewriteResult {
        public final String patchedSha256;

        public RewriteResult(String patchedSha256) {
            this.patchedSha256 = patchedSha256;
        }
    }

    /** Per-module summary inside `nativeRewritePack`. */
    public static final class RewritePackModuleResult {
        public final String name;
        public final String buildId;
        public final String inputSha256;
        public final String patchedSha256;
        public final long elapsedMs;
        public final String variant;
        /** The rewriter's lines about the module; one that starts "[RED] " names something that is not as it should be */
        public final List<String> log;

        public RewritePackModuleResult(
                String name,
                String buildId,
                String inputSha256,
                String patchedSha256,
                long elapsedMs,
                String variant,
                List<String> log) {
            this.name = name;
            this.buildId = buildId;
            this.inputSha256 = inputSha256;
            this.patchedSha256 = patchedSha256;
            this.elapsedMs = elapsedMs;
            this.variant = variant == null ? "" : variant;
            this.log = Collections.unmodifiableList(log);
        }
    }

    /** Result of `nativeRewritePack`. */
    public static final class RewritePackResult {
        public final String target;
        public final long totalElapsedMs;
        public final int modulesCount;
        public final List<RewritePackModuleResult> modules;
        public final List<RewritePackModuleResult> variants;

        public RewritePackResult(
                String target,
                long totalElapsedMs,
                int modulesCount,
                List<RewritePackModuleResult> modules,
                List<RewritePackModuleResult> variants) {
            this.target = target;
            this.totalElapsedMs = totalElapsedMs;
            this.modulesCount = modulesCount;
            this.modules = Collections.unmodifiableList(new ArrayList<>(modules));
            this.variants = Collections.unmodifiableList(new ArrayList<>(variants));
        }
    }

    /** Result of `nativeCompileProfile`. */
    public static final class CompileResult {
        public final String titleId;
        public final String enginePreset;
        public final int engineBaseline;
        public final int bytesWritten;
        public final int ruleCount;
        public final int optionCount;

        public CompileResult(
                String titleId,
                String enginePreset,
                int engineBaseline,
                int bytesWritten,
                int ruleCount,
                int optionCount) {
            this.titleId = titleId;
            this.enginePreset = enginePreset;
            this.engineBaseline = engineBaseline;
            this.bytesWritten = bytesWritten;
            this.ruleCount = ruleCount;
            this.optionCount = optionCount;
        }
    }

    /** Structured exception carrying the Rust bridge error `code`. */
    public static final class PackBridgeException extends Exception {
        private static final long serialVersionUID = 1L;
        public final String code;

        public PackBridgeException(String code, String message) {
            super(message);
            this.code = (code == null || code.isEmpty()) ? "unknown" : code;
        }
    }

    private final Backend backend;

    public RustPackBridge() {
        this(NATIVE_BACKEND);
    }

    public RustPackBridge(Backend backend) {
        this.backend = Objects.requireNonNull(backend, "backend");
    }

    public static boolean isNativeAvailable() {
        return PnkNative.load();
    }

    public static String nativeVersion() {
        return PnkNative.version();
    }

    public CanBuildResult canBuild(File inputPath, File profileDir, java.util.Map<String, String> envFlags)
            throws PackBridgeException {
        Objects.requireNonNull(inputPath, "inputPath");
        String prof = profileDir == null ? "" : profileDir.getPath();
        String envJson = encodeStringMapJson(envFlags);
        return parseCanBuildJson(backend.canBuild(inputPath.getPath(), prof, envJson));
    }

    private static String encodeStringMapJson(java.util.Map<String, String> map) {
        if (map == null || map.isEmpty()) {
            return "";
        }
        StringBuilder sb = new StringBuilder();
        sb.append('{');
        boolean first = true;
        for (java.util.Map.Entry<String, String> e : map.entrySet()) {
            if (e.getKey() == null || e.getValue() == null) {
                continue;
            }
            if (!first) sb.append(',');
            first = false;
            appendJsonString(sb, e.getKey());
            sb.append(':');
            appendJsonString(sb, e.getValue());
        }
        sb.append('}');
        return sb.toString();
    }

    private static void appendJsonString(StringBuilder sb, String s) {
        sb.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"': sb.append("\\\""); break;
                case '\\': sb.append("\\\\"); break;
                case '\b': sb.append("\\b"); break;
                case '\f': sb.append("\\f"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default:
                    if (c < 0x20) {
                        sb.append(String.format(java.util.Locale.ROOT, "\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
                    break;
            }
        }
        sb.append('"');
    }

    public static CanBuildResult parseCanBuildJson(String json) throws PackBridgeException {
        JSONObject obj = requireOkObject(json);
        try {
            String mode = obj.getString("mode");
            String inputKind = obj.getString("input_kind");
            List<String> reasons = parseStringArray(obj.optJSONArray("reasons"));
            List<String> missing = parseStringArray(obj.optJSONArray("missing_formats"));
            boolean needsOodle = obj.optBoolean("needs_oodle", false);
            boolean needsRuntime = obj.optBoolean("needs_runtime_capture", false);
            boolean nativeImport = obj.optBoolean("native_import_available", false);
            return new CanBuildResult(mode, inputKind, reasons, missing, needsOodle, needsRuntime, nativeImport);
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Invalid canBuild payload: " + e.getMessage());
        }
    }

    private static List<String> parseStringArray(JSONArray arr) throws JSONException {
        if (arr == null) {
            return Collections.emptyList();
        }
        List<String> out = new ArrayList<>(arr.length());
        for (int i = 0; i < arr.length(); i++) {
            out.add(arr.getString(i));
        }
        return out;
    }

    public SplitResult splitShaders(File inputPath, File outDir, String mode) throws PackBridgeException {
        Objects.requireNonNull(inputPath, "inputPath");
        Objects.requireNonNull(outDir, "outDir");
        return splitShaders(inputPath.getPath(), outDir.getPath(), mode);
    }

    public SplitResult splitShaders(String inputPath, String outDir, String mode) throws PackBridgeException {
        Objects.requireNonNull(inputPath, "inputPath");
        Objects.requireNonNull(outDir, "outDir");
        String resolvedMode = mode == null ? "auto" : mode;
        return parseSplitJson(backend.splitShaders(inputPath, outDir, resolvedMode));
    }

    /** The split with the game profile's {@code game.tsv}, so its tables group and key the shaders as {@code shader_split.py} does for that game; null = none */
    public SplitResult splitShaders(File inputPath, File outDir, String mode, File gameTsv) throws PackBridgeException {
        Objects.requireNonNull(inputPath, "inputPath");
        Objects.requireNonNull(outDir, "outDir");
        if (gameTsv == null || !gameTsv.isFile()) return splitShaders(inputPath, outDir, mode);
        return parseSplitJson(backend.splitShaders(inputPath.getPath(), outDir.getPath(), mode == null ? "auto" : mode, gameTsv.getPath()));
    }

    public ExtractResult extractArchive(File archivePath, File outDir, String filter) throws PackBridgeException {
        Objects.requireNonNull(archivePath, "archivePath");
        Objects.requireNonNull(outDir, "outDir");
        return extractArchive(archivePath.getPath(), outDir.getPath(), filter);
    }

    public ExtractResult extractArchive(String archivePath, String outDir, String filter) throws PackBridgeException {
        Objects.requireNonNull(archivePath, "archivePath");
        Objects.requireNonNull(outDir, "outDir");
        String resolvedFilter = filter == null ? "" : filter;
        return parseExtractJson(backend.extractArchive(archivePath, outDir, resolvedFilter));
    }

    public RewriteResult rewriteNso(File nsoPath, File outDir, String moduleName, String target)
            throws PackBridgeException {
        Objects.requireNonNull(nsoPath, "nsoPath");
        Objects.requireNonNull(outDir, "outDir");
        Objects.requireNonNull(moduleName, "moduleName");
        Objects.requireNonNull(target, "target");
        return parseRewriteJson(backend.rewriteNso(nsoPath.getPath(), outDir.getPath(), moduleName, target));
    }

    public RewritePackResult rewritePack(
            String dumpPath,
            File outPackDir,
            File gameDir,
            File sdkPatchesTsv,
            String modulesCsv,
            String variant) throws PackBridgeException {
        Objects.requireNonNull(dumpPath, "dumpPath");
        Objects.requireNonNull(outPackDir, "outPackDir");
        Objects.requireNonNull(gameDir, "gameDir");
        String sdkPath = sdkPatchesTsv == null ? "" : sdkPatchesTsv.getPath();
        String mods = modulesCsv == null ? "" : modulesCsv;
        String var = variant == null ? "" : variant;
        return parseRewritePackJson(
                backend.rewritePack(dumpPath, outPackDir.getPath(), gameDir.getPath(), sdkPath, mods, var));
    }

    public CompileResult compileProfile(File runtimeTomlFile, File outProfileBinFile) throws PackBridgeException {
        Objects.requireNonNull(runtimeTomlFile, "runtimeTomlFile");
        Objects.requireNonNull(outProfileBinFile, "outProfileBinFile");
        return parseCompileJson(backend.compileProfile(runtimeTomlFile.getPath(), outProfileBinFile.getPath()));
    }

    public static SplitResult parseSplitJson(String json) throws PackBridgeException {
        JSONObject obj = requireOkObject(json);
        try {
            return new SplitResult(
                    obj.getString("mode"),
                    obj.getLong("shader_count"),
                    obj.getLong("unique_count"),
                    obj.getString("map_path"),
                    obj.optLong("elapsed_ms", 0L));
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Invalid splitShaders payload: " + e.getMessage());
        }
    }

    public static ExtractResult parseExtractJson(String json) throws PackBridgeException {
        JSONObject obj = requireOkObject(json);
        try {
            return new ExtractResult(
                    obj.getString("format"),
                    obj.getLong("extracted_files"),
                    obj.getLong("total_bytes"),
                    obj.optLong("elapsed_ms", 0L));
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Invalid extractArchive payload: " + e.getMessage());
        }
    }

    public static RewriteResult parseRewriteJson(String json) throws PackBridgeException {
        JSONObject obj = requireOkObject(json);
        try {
            return new RewriteResult(obj.getString("patched_sha256"));
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Invalid rewriteNso payload: " + e.getMessage());
        }
    }

    public static RewritePackResult parseRewritePackJson(String json) throws PackBridgeException {
        JSONObject obj = requireOkObject(json);
        try {
            String target = obj.optString("target", "android");
            long totalElapsedMs = obj.optLong("total_elapsed_ms", 0L);
            int modulesCount = obj.getInt("modules_count");
            JSONArray modArr = obj.getJSONArray("modules");
            List<RewritePackModuleResult> modules = parsePackModuleList(modArr);
            List<RewritePackModuleResult> variants = obj.has("variants") && !obj.isNull("variants")
                    ? parsePackModuleList(obj.getJSONArray("variants"))
                    : Collections.emptyList();
            return new RewritePackResult(target, totalElapsedMs, modulesCount, modules, variants);
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Invalid rewritePack payload: " + e.getMessage());
        }
    }

    private static List<RewritePackModuleResult> parsePackModuleList(JSONArray arr) throws JSONException {
        List<RewritePackModuleResult> out = new ArrayList<>(arr.length());
        for (int i = 0; i < arr.length(); i++) {
            JSONObject m = arr.getJSONObject(i);
            List<String> log = new ArrayList<>();
            if (m.has("log")) {
                JSONArray lines = m.getJSONArray("log");
                for (int k = 0; k < lines.length(); k++) log.add(lines.getString(k));
            }
            out.add(new RewritePackModuleResult(
                    m.getString("name"),
                    m.getString("build_id"),
                    m.getString("input_sha256"),
                    m.getString("patched_sha256"),
                    m.optLong("elapsed_ms", 0L),
                    m.optString("variant", ""),
                    log));
        }
        return out;
    }

    public static CompileResult parseCompileJson(String json) throws PackBridgeException {
        JSONObject obj = requireOkObject(json);
        try {
            return new CompileResult(
                    obj.getString("title_id"),
                    obj.getString("engine_preset"),
                    obj.getInt("engine_baseline"),
                    obj.getInt("bytes_written"),
                    obj.getInt("rule_count"),
                    obj.getInt("option_count"));
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Invalid compileProfile payload: " + e.getMessage());
        }
    }

    private static JSONObject requireOkObject(String json) throws PackBridgeException {
        if (json == null || json.trim().isEmpty()) {
            throw new PackBridgeException("empty", "Empty response from native pack engine");
        }
        final JSONObject obj;
        try {
            obj = new JSONObject(json);
        } catch (JSONException e) {
            throw new PackBridgeException("json", "Malformed JSON from native pack engine: " + e.getMessage());
        }
        if (obj.has("ok") && !obj.optBoolean("ok", false)) {
            throw new PackBridgeException(
                    obj.optString("code", "native_error"),
                    obj.optString("error", "Native pack operation failed"));
        }
        return obj;
    }
}
