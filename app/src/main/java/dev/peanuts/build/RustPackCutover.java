// Peanuts Native — PackService Rust Shader-Split Cutover
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors

package dev.peanuts.build;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Set;

/**
 * Pure-Java cutover coordinator for routing {@code PackService}'s {@code split} step through
 * {@link RustPackBridge} ({@code libpeanuts_pack.so}) with automatic, corruption-free CPython fallback.
 * <p>
 * Uses zero {@code android.*} imports so host JDK 17 tests compile and verify every decision path directly.
 */
public final class RustPackCutover {

    public static final String ENV_RUST_SPLIT = "PN_RUST_SPLIT";
    public static final String ENV_RUST_REWRITE = "PN_RUST_REWRITE";
    public static final String EXPECTED_MAP_HEADER = "package\tindex\tstage\tdm_ctl_sha16\tsource";

    private static final Set<String> PYTHON_ONLY_ENV_KEYS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "DM_NUP_FD",
            "DM_GLSLC_CAPTURE",
            "DM_NVN_SHDUMP_DIR",
            "DM_SPLIT_FILES",
            "DM_SPLIT_DIFF_DIR"
    )));

    private static final Set<String> PYTHON_ONLY_REWRITE_ENV_KEYS = Collections.unmodifiableSet(new HashSet<>(Arrays.asList(
            "DM_NUP_FD",
            "DM_PATCH_VARIANT"
    )));

    private static final String[] REWRITE_OUTPUT_SUFFIXES = new String[] {
            ".patched.bin",
            ".fixups.tsv",
            ".gates.tsv",
            ".sites.tsv",
            ".cuts.tsv",
            ".obs.tsv",
            ".changed.tsv",
            ".orig.bin",
            ".android.key"
    };

    private RustPackCutover() {}

    /** Diagnostic line consumer (writes `[rust-pack] ...` lines to step/service logs). */
    @FunctionalInterface
    public interface LogSink {
        void log(String line);
    }

    /** Eligibility decision for running Rust `shader-split` before CPython fallback. */
    public static final class Decision {
        public final boolean eligible;
        public final String mode;
        public final String reason;

        private Decision(boolean eligible, String mode, String reason) {
            this.eligible = eligible;
            this.mode = mode == null ? "" : mode;
            this.reason = reason == null ? "" : reason;
        }

        public static Decision allow(String mode, String reason) {
            return new Decision(true, mode, reason);
        }

        public static Decision deny(String reason) {
            return new Decision(false, "", reason);
        }
    }

    /** Result of attempting a Rust `shader-split` or `rewrite-nso` cutover. */
    public static final class Outcome {
        public final boolean usedRust;
        public final boolean fellBack;
        public final String errorCode;
        public final String reason;
        public final RustPackBridge.SplitResult result;
        public final RustPackBridge.RewriteResult rewriteResult;

        private Outcome(
                boolean usedRust,
                boolean fellBack,
                String errorCode,
                String reason,
                RustPackBridge.SplitResult result,
                RustPackBridge.RewriteResult rewriteResult) {
            this.usedRust = usedRust;
            this.fellBack = fellBack;
            this.errorCode = errorCode == null ? "" : errorCode;
            this.reason = reason == null ? "" : reason;
            this.result = result;
            this.rewriteResult = rewriteResult;
        }

        public static Outcome success(RustPackBridge.SplitResult result, String reason) {
            return new Outcome(true, false, "", reason, result, null);
        }

        public static Outcome success(RustPackBridge.RewriteResult rewriteResult, String reason) {
            return new Outcome(true, false, "", reason, null, rewriteResult);
        }

        public static Outcome fallback(String errorCode, String reason) {
            return new Outcome(false, true, errorCode, reason, null, null);
        }
    }

    public static Decision decideSplit(
            File splitIn,
            Map<String, String> envOverrides,
            boolean hasExtraAddons) {
        return decideSplit(splitIn, null, envOverrides, hasExtraAddons, false, false);
    }

    public static Decision decideSplit(
            File splitIn,
            String explicitMode,
            Map<String, String> envOverrides,
            boolean hasExtraAddons) {
        return decideSplit(splitIn, explicitMode, envOverrides, hasExtraAddons, false, false);
    }

    /**
     * Evaluates whether the `split` step is eligible to execute in Rust (`libpeanuts_pack.so`).
     * Disabled when {@code PN_RUST_SPLIT=0}, when {@code simulated} is true, when add-ons or Python-only
     * flags are active, or when {@code splitIn} is missing or not a supported directory/`.nup`/`.romfs`/`.pfs0`/`.nsp`.
     */
    public static Decision decideSplit(
            File splitIn,
            String explicitMode,
            Map<String, String> envOverrides,
            boolean hasExtraAddons,
            boolean simulated,
            boolean tryAnyway) {
        if (simulated) {
            return Decision.deny("simulated pack engine");
        }
        String optOut = resolveEnv(ENV_RUST_SPLIT, envOverrides);
        if (isDisabledValue(optOut)) {
            return Decision.deny("disabled by " + ENV_RUST_SPLIT + "=" + optOut.trim());
        }
        if (hasExtraAddons) {
            return Decision.deny("extra add-ons require CPython shader_split.py");
        }
        if (envOverrides != null) {
            for (String key : PYTHON_ONLY_ENV_KEYS) {
                String v = envOverrides.get(key);
                if (v != null && !v.trim().isEmpty()) {
                    return Decision.deny("Python-only flag " + key + " is set");
                }
            }
        }
        if (splitIn == null) {
            return Decision.deny("split input is null");
        }
        if (!splitIn.exists()) {
            return Decision.deny("split input does not exist: " + splitIn.getPath());
        }

        String reqMode = explicitMode == null ? "" : explicitMode.trim();
        if (splitIn.isDirectory()) {
            if (reqMode.isEmpty() || "auto".equals(reqMode) || "dir".equals(reqMode) || "directory".equals(reqMode)) {
                String mode = reqMode.isEmpty() ? "directory" : reqMode;
                return Decision.allow(mode, tryAnyway ? "eligible directory split (tryAnyway)" : "eligible directory split");
            }
            return Decision.deny("incompatible mode " + reqMode + " for directory input");
        }

        if (splitIn.isFile()) {
            String lower = splitIn.getName().toLowerCase(Locale.ROOT);
            if (lower.endsWith(".nup")) {
                if (reqMode.isEmpty() || "auto".equals(reqMode)) {
                    return Decision.allow("nup", "eligible .nup split");
                }
                if ("nup".equals(reqMode) || "romfs".equals(reqMode) || "exefs".equals(reqMode) || "root".equals(reqMode)
                        || reqMode.startsWith("nup:")) {
                    return Decision.allow(reqMode, "eligible .nup split");
                }
                return Decision.deny("incompatible mode " + reqMode + " for .nup input");
            }
            if (lower.endsWith(".romfs")) {
                if (reqMode.isEmpty() || "auto".equals(reqMode) || "romfs".equals(reqMode)) {
                    return Decision.allow("romfs", "eligible .romfs split");
                }
                return Decision.deny("incompatible mode " + reqMode + " for .romfs input");
            }
            if (lower.endsWith(".pfs0")) {
                if (reqMode.isEmpty() || "auto".equals(reqMode) || "pfs0".equals(reqMode) || "nsp".equals(reqMode)) {
                    return Decision.allow("pfs0", "eligible .pfs0 split");
                }
                return Decision.deny("incompatible mode " + reqMode + " for .pfs0 input");
            }
            if (lower.endsWith(".nsp")) {
                if (reqMode.isEmpty() || "auto".equals(reqMode) || "nsp".equals(reqMode) || "pfs0".equals(reqMode)
                        || "nup".equals(reqMode) || reqMode.startsWith("nup:")) {
                    String mode = (reqMode.isEmpty() || "auto".equals(reqMode)) ? "nsp" : reqMode;
                    return Decision.allow(mode, "eligible .nsp split");
                }
                return Decision.deny("incompatible mode " + reqMode + " for .nsp input");
            }
            return Decision.deny("unsupported input kind: " + splitIn.getName());
        }

        return Decision.deny("unsupported input path type: " + splitIn.getPath());
    }

    public static Outcome trySplit(
            File input,
            File outDir,
            String mode,
            Map<String, String> envOverrides,
            LogSink sink) {
        return trySplit(new RustPackBridge(), input, outDir, mode, envOverrides, false, false, false, sink);
    }

    public static Outcome trySplit(
            RustPackBridge bridge,
            File input,
            File outDir,
            String mode,
            Map<String, String> envOverrides,
            LogSink sink) {
        return trySplit(bridge, input, outDir, mode, envOverrides, false, false, false, sink);
    }

    /**
     * Attempts streaming shader split via {@link RustPackBridge#splitShaders(File, File, String)}.
     * Appends `[rust-pack] ...` diagnostic lines to {@code sink}. Never leaves partial or corrupt outputs
     * in {@code outDir} when falling back to CPython.
     */
    public static Outcome trySplit(
            RustPackBridge bridge,
            File input,
            File outDir,
            String mode,
            Map<String, String> envOverrides,
            boolean hasExtraAddons,
            boolean simulated,
            boolean tryAnyway,
            LogSink sink) {
        Objects.requireNonNull(bridge, "bridge");
        Decision decision = decideSplit(input, mode, envOverrides, hasExtraAddons, simulated, tryAnyway);
        if (!decision.eligible) {
            emit(sink, "[rust-pack] fallback: " + decision.reason);
            return Outcome.fallback("ineligible", decision.reason);
        }
        if (outDir == null) {
            emit(sink, "[rust-pack] fallback (split_arg): outDir is null");
            return Outcome.fallback("split_arg", "outDir is null");
        }

        emit(sink, "[rust-pack] shader-split start: input=" + input.getPath()
                + " mode=" + decision.mode + " out=" + outDir.getPath());

        final RustPackBridge.SplitResult result;
        try {
            result = bridge.splitShaders(input, outDir, decision.mode);
        } catch (RustPackBridge.PackBridgeException e) {
            cleanSplitOutputs(outDir);
            String msg = e.getMessage() == null ? e.code : e.getMessage();
            emit(sink, "[rust-pack] fallback (" + e.code + "): " + msg);
            return Outcome.fallback(e.code, e.code + ": " + msg);
        } catch (RuntimeException e) {
            cleanSplitOutputs(outDir);
            String msg = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
            emit(sink, "[rust-pack] fallback (runtime_error): " + msg);
            return Outcome.fallback("runtime_error", msg);
        }

        if (result.shaderCount <= 0 || result.uniqueCount <= 0) {
            cleanSplitOutputs(outDir);
            String why = "Rust split found 0 shaders (shaders=" + result.shaderCount
                    + ", unique=" + result.uniqueCount + ")";
            emit(sink, "[rust-pack] fallback (empty_split): " + why);
            return Outcome.fallback("empty_split", why);
        }

        File mapFile = (result.mapPath != null && !result.mapPath.isEmpty())
                ? new File(result.mapPath)
                : new File(outDir, "shader_map.tsv");
        if (!isValidShaderMap(mapFile)) {
            cleanSplitOutputs(outDir);
            String why = "invalid or missing shader_map.tsv at " + mapFile.getPath();
            emit(sink, "[rust-pack] fallback (invalid_output): " + why);
            return Outcome.fallback("invalid_output", why);
        }

        String summary = String.format(
                Locale.ROOT,
                "mode=%s shaders=%d unique=%d elapsed=%dms map=%s",
                result.mode,
                result.shaderCount,
                result.uniqueCount,
                result.elapsedMs,
                mapFile.getPath());
        emit(sink, "[rust-pack] shader-split ok: " + summary);
        return Outcome.success(result, summary);
    }

    public static Decision decideRewrite(
            File nsoFile,
            String moduleName,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated) {
        return decideRewrite(nsoFile, moduleName, "android", envOverrides, hasModOverlays, simulated, false);
    }

    public static Decision decideRewrite(
            File nsoFile,
            String moduleName,
            String target,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated) {
        return decideRewrite(nsoFile, moduleName, target, envOverrides, hasModOverlays, simulated, false);
    }

    /**
     * Evaluates whether a single-module NSO/NRO rewrite is eligible to execute in Rust (`libpeanuts_pack.so`).
     * Disabled when {@code simulated} is true, {@code PN_RUST_REWRITE=0}, Python mod overlays or
     * multi-module/profile cuts are active, or when {@code moduleName}/{@code target}/{@code nsoFile} is unsupported.
     */
    public static Decision decideRewrite(
            File nsoFile,
            String moduleName,
            String target,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated,
            boolean multiModuleOrProfileCuts) {
        if (simulated) {
            return Decision.deny("simulated pack engine");
        }
        String optOut = resolveEnv(ENV_RUST_REWRITE, envOverrides);
        if (isDisabledValue(optOut)) {
            return Decision.deny("disabled by " + ENV_RUST_REWRITE + "=" + optOut.trim());
        }
        if (hasModOverlays) {
            return Decision.deny("mod-exefs/mod-patches overlays require CPython pack_android.py");
        }
        if (multiModuleOrProfileCuts) {
            return Decision.deny("multi-module or profile/SDK cuts require CPython pack_android.py");
        }
        if (envOverrides != null) {
            for (String key : PYTHON_ONLY_REWRITE_ENV_KEYS) {
                String v = envOverrides.get(key);
                if (v != null && !v.trim().isEmpty()) {
                    return Decision.deny("Python-only flag " + key + " is set");
                }
            }
        }
        String cleanModule = moduleName == null ? "" : moduleName.trim();
        if (!isValidSingleModuleName(cleanModule)) {
            return Decision.deny("unsupported or multi-module name: " + moduleName);
        }
        String cleanTarget = target == null || target.trim().isEmpty() ? "android" : target.trim();
        if (!"android".equals(cleanTarget) && !"apple".equals(cleanTarget)) {
            return Decision.deny("unsupported rewrite target: " + cleanTarget);
        }
        if (nsoFile == null) {
            return Decision.deny("rewrite input is null");
        }
        if (!nsoFile.isFile() || nsoFile.length() <= 0) {
            return Decision.deny("rewrite input does not exist or is not a file: " + nsoFile.getPath());
        }
        return Decision.allow(cleanTarget, "eligible single-module rewrite (" + cleanModule + " -> " + cleanTarget + ")");
    }

    public static Outcome tryRewrite(
            File nsoFile,
            File outDir,
            String moduleName,
            String target,
            Map<String, String> envOverrides,
            LogSink sink) {
        return tryRewrite(new RustPackBridge(), nsoFile, outDir, moduleName, target, envOverrides, false, false, false, sink);
    }

    public static Outcome tryRewrite(
            RustPackBridge bridge,
            File nsoFile,
            File outDir,
            String moduleName,
            String target,
            Map<String, String> envOverrides,
            LogSink sink) {
        return tryRewrite(bridge, nsoFile, outDir, moduleName, target, envOverrides, false, false, false, sink);
    }

    public static Outcome tryRewrite(
            RustPackBridge bridge,
            File nsoFile,
            File outDir,
            String moduleName,
            String target,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated,
            LogSink sink) {
        return tryRewrite(bridge, nsoFile, outDir, moduleName, target, envOverrides, hasModOverlays, simulated, false, sink);
    }

    /**
     * Attempts single-module NSO/NRO rewriting via {@link RustPackBridge#rewriteNso(File, File, String, String)}.
     * Logs `[rust-pack] rewriteNso ...` diagnostics, validates output `.patched.bin` and SHA-256 parity,
     * and cleans partial outputs cleanly before falling back to CPython `scripts/pack_android.py`.
     */
    public static Outcome tryRewrite(
            RustPackBridge bridge,
            File nsoFile,
            File outDir,
            String moduleName,
            String target,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated,
            boolean multiModuleOrProfileCuts,
            LogSink sink) {
        Objects.requireNonNull(bridge, "bridge");
        Decision decision = decideRewrite(
                nsoFile,
                moduleName,
                target,
                envOverrides,
                hasModOverlays,
                simulated,
                multiModuleOrProfileCuts);
        if (!decision.eligible) {
            emit(sink, "[rust-pack] fallback: " + decision.reason);
            return Outcome.fallback("ineligible", decision.reason);
        }
        if (outDir == null) {
            emit(sink, "[rust-pack] fallback (rewrite_arg): outDir is null");
            return Outcome.fallback("rewrite_arg", "outDir is null");
        }

        String cleanModule = moduleName.trim();
        emit(sink, "[rust-pack] rewriteNso start: input=" + nsoFile.getPath()
                + " module=" + cleanModule + " target=" + decision.mode + " out=" + outDir.getPath());

        final RustPackBridge.RewriteResult result;
        try {
            result = bridge.rewriteNso(nsoFile, outDir, cleanModule, decision.mode);
        } catch (RustPackBridge.PackBridgeException e) {
            cleanRewriteOutputs(outDir, cleanModule);
            String msg = e.getMessage() == null ? e.code : e.getMessage();
            emit(sink, "[rust-pack] fallback (" + e.code + "): " + msg);
            return Outcome.fallback(e.code, e.code + ": " + msg);
        } catch (RuntimeException e) {
            cleanRewriteOutputs(outDir, cleanModule);
            String msg = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
            emit(sink, "[rust-pack] fallback (runtime_error): " + msg);
            return Outcome.fallback("runtime_error", msg);
        }

        if (result == null || !isHex64(result.patchedSha256)) {
            cleanRewriteOutputs(outDir, cleanModule);
            String why = "invalid patched_sha256 returned by rewriteNso";
            emit(sink, "[rust-pack] fallback (invalid_output): " + why);
            return Outcome.fallback("invalid_output", why);
        }

        File patchedBin = new File(outDir, cleanModule + ".patched.bin");
        if (!patchedBin.isFile() || patchedBin.length() <= 0) {
            cleanRewriteOutputs(outDir, cleanModule);
            String why = "missing or empty " + patchedBin.getName();
            emit(sink, "[rust-pack] fallback (invalid_output): " + why);
            return Outcome.fallback("invalid_output", why);
        }

        String actualSha = sha256Hex(patchedBin);
        if (actualSha == null || !actualSha.equalsIgnoreCase(result.patchedSha256)) {
            cleanRewriteOutputs(outDir, cleanModule);
            String why = "SHA-256 mismatch for " + patchedBin.getName()
                    + " (expected=" + result.patchedSha256 + ", actual=" + actualSha + ")";
            emit(sink, "[rust-pack] fallback (invalid_output): " + why);
            return Outcome.fallback("invalid_output", why);
        }

        String summary = String.format(
                Locale.ROOT,
                "module=%s target=%s bytes=%d sha256=%s",
                cleanModule,
                decision.mode,
                patchedBin.length(),
                actualSha);
        emit(sink, "[rust-pack] rewriteNso ok: " + summary);
        return Outcome.success(result, summary);
    }

    /** Removes partial/stale rewrite outputs for {@code moduleName} inside {@code outDir}. */
    public static void cleanRewriteOutputs(File outDir, String moduleName) {
        if (outDir == null || !outDir.isDirectory() || !isValidSingleModuleName(moduleName)) {
            return;
        }
        String cleanModule = moduleName.trim();
        for (String suffix : REWRITE_OUTPUT_SUFFIXES) {
            deleteQuietly(new File(outDir, cleanModule + suffix));
        }
    }

    /** Verifies `shader_map.tsv` exists, has the canonical header, and contains at least one valid 16-hex shader row. */
    public static boolean isValidShaderMap(File mapFile) {
        if (mapFile == null || !mapFile.isFile() || mapFile.length() == 0) {
            return false;
        }
        try {
            List<String> lines = Files.readAllLines(mapFile.toPath(), StandardCharsets.UTF_8);
            boolean sawHeader = false;
            int validRows = 0;
            for (String raw : lines) {
                String line = raw.endsWith("\r") ? raw.substring(0, raw.length() - 1) : raw;
                if (line.isEmpty() || line.startsWith("#")) {
                    continue;
                }
                if (!sawHeader) {
                    if (!EXPECTED_MAP_HEADER.equals(line)) {
                        return false;
                    }
                    sawHeader = true;
                    continue;
                }
                String[] cols = line.split("\t", -1);
                if (cols.length != 5 || !isHex16(cols[3])) {
                    return false;
                }
                validRows++;
            }
            return sawHeader && validRows > 0;
        } catch (IOException e) {
            return false;
        }
    }

    private static boolean isHex16(String s) {
        return isHexLen(s, 16);
    }

    private static boolean isHex64(String s) {
        return isHexLen(s, 64);
    }

    private static boolean isHexLen(String s, int len) {
        if (s == null || s.length() != len) {
            return false;
        }
        for (int i = 0; i < len; i++) {
            char c = s.charAt(i);
            boolean hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
            if (!hex) {
                return false;
            }
        }
        return true;
    }

    private static boolean isValidSingleModuleName(String moduleName) {
        if (moduleName == null || moduleName.isEmpty() || ".".equals(moduleName) || "..".equals(moduleName)
                || moduleName.contains("..")) {
            return false;
        }
        for (int i = 0; i < moduleName.length(); i++) {
            char c = moduleName.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')
                    || (c >= '0' && c <= '9') || c == '_' || c == '-' || c == '.';
            if (!ok) {
                return false;
            }
        }
        return true;
    }

    private static String sha256Hex(File file) {
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            byte[] buf = new byte[65536];
            try (InputStream in = Files.newInputStream(file.toPath())) {
                int n;
                while ((n = in.read(buf)) > 0) {
                    md.update(buf, 0, n);
                }
            }
            byte[] digest = md.digest();
            StringBuilder sb = new StringBuilder(64);
            for (byte b : digest) {
                sb.append(Character.forDigit((b >> 4) & 0xF, 16));
                sb.append(Character.forDigit(b & 0xF, 16));
            }
            return sb.toString();
        } catch (IOException | NoSuchAlgorithmException e) {
            return null;
        }
    }

    private static void cleanSplitOutputs(File outDir) {
        if (outDir == null || !outDir.isDirectory()) {
            return;
        }
        for (String name : new String[] {
                "shader_map.tsv", "shader_facts.tsv", "shader_pairs.tsv", "pso_pairs.tsv", "pkg"
        }) {
            deleteQuietly(new File(outDir, name));
        }
    }

    private static void deleteQuietly(File target) {
        if (target == null || !target.exists()) {
            return;
        }
        if (target.isDirectory()) {
            File[] children = target.listFiles();
            if (children != null) {
                for (File child : children) {
                    deleteQuietly(child);
                }
            }
        }
        target.delete();
    }

    private static String resolveEnv(String key, Map<String, String> envOverrides) {
        if (envOverrides != null && envOverrides.containsKey(key)) {
            return envOverrides.get(key);
        }
        return System.getenv(key);
    }

    private static boolean isDisabledValue(String v) {
        if (v == null) {
            return false;
        }
        String t = v.trim();
        return "0".equals(t) || "false".equalsIgnoreCase(t) || "off".equalsIgnoreCase(t);
    }

    private static void emit(LogSink sink, String line) {
        if (sink != null && line != null) {
            sink.log(line);
        }
    }
}
