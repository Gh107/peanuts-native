// Peanuts Native — Typed Java Bridge for Rust Build Engine
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

package dev.peanuts.build;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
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
        String extractArchive(String archivePath, String outDir, String filter);
        String rewriteNso(String nsoPath, String outDir, String moduleName, String target);
        String compileProfile(String runtimeTomlPath, String outProfileBinPath);
    }

    public static final Backend NATIVE_BACKEND = new Backend() {
        @Override public String splitShaders(String inputPath, String outDir, String mode) {
            return PnkNative.splitShaders(inputPath, outDir, mode);
        }

        @Override public String extractArchive(String archivePath, String outDir, String filter) {
            return PnkNative.extractArchive(archivePath, outDir, filter);
        }

        @Override public String rewriteNso(String nsoPath, String outDir, String moduleName, String target) {
            return PnkNative.rewriteNso(nsoPath, outDir, moduleName, target);
        }

        @Override public String compileProfile(String runtimeTomlPath, String outProfileBinPath) {
            return PnkNative.compileProfile(runtimeTomlPath, outProfileBinPath);
        }
    };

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
