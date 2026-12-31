// Peanuts Native — PackService Rust Shader-Split Cutover
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.build;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashSet;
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
            ".match.tsv",
            ".android.key"
    };

    private RustPackCutover() {}

    /**
     * The service holds the picked document open for its lifetime. Reopen only the descriptor
     * bound to this exact stand-in, so Rust seeks independently of Java and Python. Providers
     * that do not allow reopening keep the Python path. Preserve the rewrite selector.
     */
    public static String rustNupSpec(String spec, Map<String, String> env) {
        String binding = env == null ? null : env.get("DM_NUP_FD");
        if (binding == null || binding.isEmpty()) return spec;
        int colon = binding.indexOf(':');
        if (colon <= 0 || spec == null) return null;
        String fd = binding.substring(0, colon), path = binding.substring(colon + 1);
        if (!fd.matches("[0-9]+") || !path.endsWith(".nup") || !new File(path).isAbsolute()) return null;
        if (!spec.equals(path) && !(spec.startsWith(path + "#") && spec.length() > path.length() + 1)) return null;
        File source = new File("/proc/self/fd/" + fd);
        return source.isFile() && source.canRead() ? source.getPath() + spec.substring(path.length()) : null;
    }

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

    /** Result of attempting a Rust `shader-split`, `rewrite-nso`, or `rewrite-pack` cutover. */
    public static final class Outcome {
        public final boolean usedRust;
        public final boolean fellBack;
        public final String errorCode;
        public final String reason;
        public final RustPackBridge.SplitResult result;
        public final RustPackBridge.RewriteResult rewriteResult;
        public final RustPackBridge.RewritePackResult rewritePackResult;

        private Outcome(
                boolean usedRust,
                boolean fellBack,
                String errorCode,
                String reason,
                RustPackBridge.SplitResult result,
                RustPackBridge.RewriteResult rewriteResult,
                RustPackBridge.RewritePackResult rewritePackResult) {
            this.usedRust = usedRust;
            this.fellBack = fellBack;
            this.errorCode = errorCode == null ? "" : errorCode;
            this.reason = reason == null ? "" : reason;
            this.result = result;
            this.rewriteResult = rewriteResult;
            this.rewritePackResult = rewritePackResult;
        }

        public static Outcome success(RustPackBridge.SplitResult result, String reason) {
            return new Outcome(true, false, "", reason, result, null, null);
        }

        public static Outcome success(RustPackBridge.RewriteResult rewriteResult, String reason) {
            return new Outcome(true, false, "", reason, null, rewriteResult, null);
        }

        public static Outcome success(RustPackBridge.RewritePackResult rewritePackResult, String reason) {
            return new Outcome(true, false, "", reason, null, null, rewritePackResult);
        }

        public static Outcome fallback(String errorCode, String reason) {
            return new Outcome(false, true, errorCode, reason, null, null, null);
        }
    }

    /**
     * Queries the native Rust capability probe ({@code PnkNative.nativeCanBuild}) via {@link RustPackBridge}.
     * Returns {@code null} cleanly when the native library is unavailable or reports an error so callers
     * can fall back to the pure-Java {@code decideSplit}/{@code decideRewrite}/{@code decideRewritePack} rules.
     */
    public static RustPackBridge.CanBuildResult tryCanBuild(
            RustPackBridge bridge,
            File input,
            File profileDir,
            Map<String, String> envOverrides,
            LogSink sink) {
        Objects.requireNonNull(bridge, "bridge");
        if (input == null) {
            emit(sink, "[rust-pack] can-build skipped: input is null");
            return null;
        }
        try {
            RustPackBridge.CanBuildResult rep = bridge.canBuild(input, profileDir, envOverrides);
            emit(sink, "[rust-pack] can-build: mode=" + rep.mode
                    + " input_kind=" + rep.inputKind
                    + " needs_oodle=" + rep.needsOodle
                    + " needs_runtime_capture=" + rep.needsRuntimeCapture);
            return rep;
        } catch (RustPackBridge.PackBridgeException e) {
            emit(sink, "[rust-pack] can-build fallback (" + e.code + "): " + e.getMessage());
            return null;
        } catch (RuntimeException e) {
            String msg = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
            emit(sink, "[rust-pack] can-build fallback (runtime_error): " + msg);
            return null;
        }
    }

    /** Convenience overload querying the default {@link RustPackBridge} native backend. */
    public static RustPackBridge.CanBuildResult canBuild(
            File input,
            File profileDir,
            Map<String, String> envOverrides) {
        return tryCanBuild(new RustPackBridge(), input, profileDir, envOverrides, null);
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

    public static Decision decideSplit(
            File splitIn,
            String explicitMode,
            Map<String, String> envOverrides,
            boolean hasExtraAddons,
            boolean simulated,
            boolean tryAnyway) {
        return decideSplit(splitIn, explicitMode, envOverrides, hasExtraAddons, simulated, tryAnyway, null);
    }

    /**
     * Inspects a game's checked-in {@code shader_map.tsv} (and sibling {@code shader_files.tsv} when present)
     * and returns a human-readable skip reason when it references container formats not yet handled by
     * {@code crates/shader-split} (e.g. UE3 {@code #UE3@}, {@code .arc#}, {@code #SNVN@},
     * CRI {@code .cpk}, Monolith Soft {@code .wimdo}/{@code .wismt}/{@code .wismda}, {@code .ttarch},
     * {@code .xnb}, or runtime-only/empty maps), or {@code null} if supported.
     */
    public static String unsupportedProfileSplitReason(File profileShaderMap) {
        if (profileShaderMap == null) {
            return null;
        }
        if (profileShaderMap.isFile()) {
            String mapDeny = unsupportedShaderMapReason(profileShaderMap);
            if (mapDeny != null) {
                return mapDeny;
            }
        }
        File parent = profileShaderMap.getParentFile();
        if (parent != null) {
            File shaderFiles = new File(parent, "shader_files.tsv");
            if (shaderFiles.isFile()) {
                return unsupportedShaderFilesReason(shaderFiles);
            }
        }
        return null;
    }

    private static String unsupportedShaderMapReason(File profileShaderMap) {
        try (BufferedReader br = Files.newBufferedReader(profileShaderMap.toPath(), StandardCharsets.UTF_8)) {
            int srcIdx = -1;
            int dataRows = 0;
            String raw;
            while ((raw = br.readLine()) != null) {
                if (raw.isEmpty() || raw.charAt(0) == '#') {
                    continue;
                }
                String[] cols = raw.split("\t", -1);
                if (srcIdx < 0) {
                    srcIdx = cols.length >= 5 ? 4 : -1;
                    for (int i = 0; i < cols.length; i++) {
                        if ("source".equals(cols[i].trim())) {
                            srcIdx = i;
                            break;
                        }
                    }
                    continue;
                }
                dataRows++;
                if (srcIdx >= 0 && srcIdx < cols.length) {
                    String deny = unsupportedProfileSourceReason(cols[srcIdx].trim(), "shader_map.tsv", false);
                    if (deny != null) {
                        return deny;
                    }
                }
                if (dataRows >= 512) {
                    break;
                }
            }
            if (dataRows == 0) {
                return "profile shader_map.tsv lists no RomFS shaders";
            }
            return null;
        } catch (IOException e) {
            return null;
        }
    }

    private static String unsupportedShaderFilesReason(File shaderFiles) {
        try (BufferedReader br = Files.newBufferedReader(shaderFiles.toPath(), StandardCharsets.UTF_8)) {
            String raw;
            while ((raw = br.readLine()) != null) {
                String trimmed = raw.trim();
                if (trimmed.isEmpty() || trimmed.charAt(0) == '#') {
                    continue;
                }
                String deny = unsupportedProfileSourceReason(trimmed, "shader_files.tsv", true);
                if (deny != null) {
                    return deny;
                }
            }
            return null;
        } catch (IOException e) {
            return null;
        }
    }

    private static String unsupportedProfileSourceReason(
            String src,
            String origin,
            boolean allowBareContainerExt) {
        String lower = src.toLowerCase(Locale.ROOT);
        if (src.contains("#UE3@")) {
            return "profile " + origin + " uses UE3/Oodle sources (#UE3@) not yet supported by Rust shader-split";
        }
        if (lower.contains(".arc#")) {
            return "profile " + origin + " uses .arc container sources not yet supported by Rust shader-split";
        }
        if (src.contains("#SNVN@")) {
            return "profile " + origin + " uses #SNVN@ sources not yet supported by Rust shader-split";
        }
        if (lower.contains(".cpk@")
                || lower.contains(".cpk/")
                || lower.contains(".cpk#")
                || (allowBareContainerExt && lower.endsWith(".cpk"))) {
            return "profile " + origin + " uses CRI .cpk sources not yet supported by Rust shader-split";
        }
        if (lower.contains("#pgso")) {
            return "profile " + origin + " uses #PGSO shader objects not yet supported by Rust shader-split";
        }
        if (lower.contains("#needle@")) {
            return "profile " + origin + " uses #NEEDLE@ sources not yet supported by Rust shader-split";
        }
        if (lower.contains("#hcps@")
                || lower.contains("#slct@")
                || lower.contains(".arh#")
                || lower.contains(".arh@")
                || (allowBareContainerExt && lower.endsWith(".arh"))
                || lower.contains(".wimdo")
                || lower.contains(".wishp")
                || lower.contains(".wismda")
                || lower.contains(".wismt")
                || lower.contains(".wiefb")
                || lower.contains(".wismhd")) {
            return "profile " + origin + " uses Monolith Soft container/shader sources not yet supported by Rust shader-split";
        }
        for (String marker : UNSUPPORTED_PROFILE_MARKERS) {
            if (lower.contains(marker)) {
                return "profile " + origin + " uses " + marker + " sources not yet supported by Rust shader-split";
            }
        }
        if (lower.contains(".ttarch")) {
            return "profile " + origin + " uses .ttarch sources not yet supported by Rust shader-split";
        }
        if (lower.contains(".xnb")) {
            return "profile " + origin + " uses .xnb sources not yet supported by Rust shader-split";
        }
        if (!allowBareContainerExt
                && ("runtime".equals(lower) || lower.startsWith("runtime:") || lower.startsWith("runtime "))) {
            return "profile " + origin + " has runtime-only shaders";
        }
        return null;
    }

    private static final String[] UNSUPPORTED_PROFILE_MARKERS = new String[] {
            ".trpfs",
            ".trpfd",
            ".kpka",
            ".pkz",
            ".bdt",
            ".ttdat",
            ".mvgl",
            ".p3a",
            ".ycd",
            ".big",
            "#snowdrop",
            "#phyre",
            "#rfm"
    };

    /**
     * Evaluates whether the `split` step is eligible to execute in Rust (`libpeanuts_pack.so`).
     * Disabled when {@code PN_RUST_SPLIT=0}, when {@code simulated} is true, when add-ons, Python-only
     * flags, or unsupported {@code profileShaderMap} container sources are active, or when {@code splitIn}
     * is missing or not a supported directory/`.nup`/`.romfs`/`.pfs0`/`.nsp`.
     */
    public static Decision decideSplit(
            File splitIn,
            String explicitMode,
            Map<String, String> envOverrides,
            boolean hasExtraAddons,
            boolean simulated,
            boolean tryAnyway,
            File profileShaderMap) {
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
        if (!tryAnyway && profileShaderMap != null) {
            String profileDeny = unsupportedProfileSplitReason(profileShaderMap);
            if (profileDeny != null) {
                return Decision.deny(profileDeny);
            }
        }
        if (splitIn == null) {
            return Decision.deny("split input is null");
        }
        String source = rustNupSpec(splitIn.getPath(), envOverrides);
        if (source == null) return Decision.deny("unavailable or mismatched DM_NUP_FD");
        boolean picked = !source.equals(splitIn.getPath());
        if (!picked && !splitIn.exists()) {
            return Decision.deny("split input does not exist: " + splitIn.getPath());
        }

        String reqMode = explicitMode == null ? "" : explicitMode.trim();
        // The native reader inserts runtime GLSLC outputs between ExeFS and
        // RomFS only for complete base/update NUP scans.
        String capture = envOverrides == null ? null : envOverrides.get("DM_GLSLC_CAPTURE");
        if (capture != null && !capture.trim().isEmpty()) {
            boolean full = reqMode.isEmpty() || "auto".equals(reqMode) || "nup".equals(reqMode)
                    || "nup:base".equals(reqMode) || reqMode.matches("nup:update/[0-9]+");
            if (!full || !splitIn.getName().toLowerCase(Locale.ROOT).endsWith(".nup")
                    || (!picked && !splitIn.isFile())) {
                return Decision.deny("DM_GLSLC_CAPTURE requires a full NUP scan");
            }
        }
        if (!picked && splitIn.isDirectory()) {
            if (reqMode.isEmpty() || "auto".equals(reqMode) || "dir".equals(reqMode) || "directory".equals(reqMode) || "nspdirect".equals(reqMode)) {
                String mode = reqMode.isEmpty() ? "directory" : reqMode;
                return Decision.allow(mode, tryAnyway ? "eligible directory split (tryAnyway)" : "eligible directory split");
            }
            return Decision.deny("incompatible mode " + reqMode + " for directory input");
        }

        if (picked || splitIn.isFile()) {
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
        return trySplit(bridge, input, outDir, mode, envOverrides, hasExtraAddons, simulated, tryAnyway, null, sink);
    }

    /**
     * Attempts streaming shader split via {@link RustPackBridge#splitShaders(File, File, String, File)} with the profile's game.tsv.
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
            File profileShaderMap,
            LogSink sink) {
        Objects.requireNonNull(bridge, "bridge");
        Decision decision = decideSplit(
                input, mode, envOverrides, hasExtraAddons, simulated, tryAnyway, profileShaderMap);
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
            // the profile's game.tsv beside its shader_map.tsv: its shader groups, as shader_split.py groups the packages
            File gameTsv = profileShaderMap == null ? null : new File(profileShaderMap.getParentFile(), "game.tsv");
            String source = rustNupSpec(input.getPath(), envOverrides);
            if (source == null) return Outcome.fallback("io", "picked NUP unavailable");
            result = bridge.splitShaders(new File(source), outDir, decision.mode, gameTsv);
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

    /**
     * Evaluates whether a multi-module / `.nup` / `patches.tsv` / `sdk_patches.tsv` pack rewrite
     * is eligible to execute natively in Rust (`libpeanuts_pack.so`).
     */
    public static Decision decideRewritePack(
            String dumpSpec,
            File gameDir,
            String modulesCsv,
            String variant,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated,
            boolean requiresPython) {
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
        if (requiresPython) {
            return Decision.deny("profile or dump requires CPython pack_android.py");
        }
        if (gameDir == null || !new File(gameDir, "game.tsv").isFile()) {
            return Decision.deny("missing game.tsv in gameDir");
        }
        if (new File(gameDir, "patches.py").isFile()) {
            return Decision.deny("patches.py requires CPython pack_android.py");
        }
        String cleanDump = dumpSpec == null ? "" : dumpSpec.trim();
        if (cleanDump.isEmpty()) {
            return Decision.deny("rewrite pack dump path is empty");
        }
        String source = rustNupSpec(cleanDump, envOverrides);
        if (source == null || (source.equals(cleanDump) && !isValidPackDumpSpec(cleanDump))) {
            return Decision.deny("unsupported or missing rewrite pack dump: " + cleanDump);
        }
        String cleanMods = modulesCsv == null ? "" : modulesCsv.trim();
        if (!cleanMods.isEmpty()) {
            boolean any = false;
            for (String part : cleanMods.split(",")) {
                String m = part.trim();
                if (m.isEmpty()) continue;
                if (!isValidSingleModuleName(m)) {
                    return Decision.deny("invalid module name: " + m);
                }
                any = true;
            }
            if (!any) {
                return Decision.deny("empty modules list");
            }
        }
        String effectiveVar = variant == null ? "" : variant.trim();
        if (effectiveVar.isEmpty()) {
            String envVar = resolveEnv("DM_PATCH_VARIANT", envOverrides);
            if (envVar != null) effectiveVar = envVar.trim();
        }
        if (!effectiveVar.isEmpty() && !isAsciiAlnum(effectiveVar)) {
            return Decision.deny("invalid variant name: " + effectiveVar);
        }
        return Decision.allow("android", "eligible native pack rewrite");
    }

    public static Outcome tryRewritePack(
            RustPackBridge bridge,
            String dumpSpec,
            File outPackDir,
            File gameDir,
            File sdkPatchesTsv,
            String modulesCsv,
            String variant,
            Map<String, String> envOverrides,
            boolean hasModOverlays,
            boolean simulated,
            boolean requiresPython,
            LogSink sink) {
        Objects.requireNonNull(bridge, "bridge");
        Decision decision = decideRewritePack(
                dumpSpec,
                gameDir,
                modulesCsv,
                variant,
                envOverrides,
                hasModOverlays,
                simulated,
                requiresPython);
        if (!decision.eligible) {
            emit(sink, "[rust-pack] fallback: " + decision.reason);
            return Outcome.fallback("ineligible", decision.reason);
        }
        if (outPackDir == null) {
            emit(sink, "[rust-pack] fallback (rewrite_arg): outPackDir is null");
            return Outcome.fallback("rewrite_arg", "outPackDir is null");
        }

        String cleanDump = dumpSpec.trim();
        String cleanMods = modulesCsv == null ? "" : modulesCsv.trim();
        String resolvedVar = variant == null ? "" : variant.trim();
        if (resolvedVar.isEmpty()) {
            String envVar = resolveEnv("DM_PATCH_VARIANT", envOverrides);
            if (envVar != null) resolvedVar = envVar.trim();
        }
        emit(sink, "[rust-pack] rewritePack start: dump=" + cleanDump
                + " game=" + gameDir.getPath()
                + " sdkPatches=" + (sdkPatchesTsv != null ? sdkPatchesTsv.getPath() : "")
                + " modules=" + cleanMods
                + " variant=" + resolvedVar
                + " out=" + outPackDir.getPath());

        final RustPackBridge.RewritePackResult result;
        try {
            String source = rustNupSpec(cleanDump, envOverrides);
            if (source == null) return Outcome.fallback("io", "picked NUP unavailable");
            result = bridge.rewritePack(source, outPackDir, gameDir, sdkPatchesTsv, cleanMods, resolvedVar);
        } catch (RustPackBridge.PackBridgeException e) {
            cleanRewritePackOutputs(outPackDir, gameDir, cleanMods, null, resolvedVar);
            String msg = e.getMessage() == null ? e.code : e.getMessage();
            emit(sink, "[rust-pack] fallback (" + e.code + "): " + msg);
            return Outcome.fallback(e.code, e.code + ": " + msg);
        } catch (RuntimeException e) {
            cleanRewritePackOutputs(outPackDir, gameDir, cleanMods, null, resolvedVar);
            String msg = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
            emit(sink, "[rust-pack] fallback (runtime_error): " + msg);
            return Outcome.fallback("runtime_error", msg);
        }

        if (result == null || result.modulesCount <= 0 || result.modules.size() != result.modulesCount) {
            cleanRewritePackOutputs(outPackDir, gameDir, cleanMods, result, resolvedVar);
            String why = "invalid module count returned by rewritePack";
            emit(sink, "[rust-pack] fallback (invalid_output): " + why);
            return Outcome.fallback("invalid_output", why);
        }

        String validationError = validateRewritePackOutputs(outPackDir, result.modules, false);
        if (validationError == null && !result.variants.isEmpty()) {
            validationError = validateRewritePackOutputs(outPackDir, result.variants, true);
        }
        if (validationError != null) {
            cleanRewritePackOutputs(outPackDir, gameDir, cleanMods, result, resolvedVar);
            emit(sink, "[rust-pack] fallback (invalid_output): " + validationError);
            return Outcome.fallback("invalid_output", validationError);
        }

        String summary = String.format(
                Locale.ROOT,
                "modules=%d variants=%d elapsed=%dms",
                result.modulesCount,
                result.variants.size(),
                result.totalElapsedMs);
        for (RustPackBridge.RewritePackModuleResult m : result.modules) for (String line : m.log) emit(sink, line);
        for (RustPackBridge.RewritePackModuleResult m : result.variants) for (String line : m.log) emit(sink, line);
        emit(sink, "[rust-pack] rewritePack ok: " + summary);
        return Outcome.success(result, summary);
    }

    private static String validateRewritePackOutputs(
            File outPackDir,
            List<RustPackBridge.RewritePackModuleResult> entries,
            boolean isVariantList) {
        for (RustPackBridge.RewritePackModuleResult m : entries) {
            if (!isValidSingleModuleName(m.name) || !isHex64(m.patchedSha256)) {
                return "invalid module summary in rewritePack result: " + m.name;
            }
            File dir = outPackDir;
            if (isVariantList) {
                if (m.variant == null || m.variant.isEmpty() || !isAsciiAlnum(m.variant)) {
                    return "invalid variant name in rewritePack result: " + m.variant;
                }
                dir = new File(outPackDir, m.variant);
            }
            File patchedBin = new File(dir, m.name + ".patched.bin");
            if (!patchedBin.isFile() || patchedBin.length() <= 0) {
                return "missing or empty " + patchedBin.getPath();
            }
            if (!new File(dir, m.name + ".fixups.tsv").isFile()
                    || !new File(dir, m.name + ".gates.tsv").isFile()) {
                return "missing fixups/gates table for " + m.name;
            }
            String actualSha = sha256Hex(patchedBin);
            if (actualSha == null || !actualSha.equalsIgnoreCase(m.patchedSha256)) {
                return "SHA-256 mismatch for " + patchedBin.getPath()
                        + " (expected=" + m.patchedSha256 + ", actual=" + actualSha + ")";
            }
        }
        return null;
    }

    /** Removes partial/stale rewrite outputs across base and variant directories inside {@code outPackDir}. */
    public static void cleanRewritePackOutputs(
            File outPackDir,
            File gameDir,
            String modulesCsv,
            RustPackBridge.RewritePackResult result,
            String explicitVariant) {
        if (outPackDir == null || !outPackDir.isDirectory()) {
            return;
        }
        Set<String> mods = new LinkedHashSet<>();
        if (modulesCsv != null && !modulesCsv.trim().isEmpty()) {
            for (String p : modulesCsv.split(",")) {
                String m = p.trim();
                if (isValidSingleModuleName(m)) mods.add(m);
            }
        }
        if (result != null) {
            for (RustPackBridge.RewritePackModuleResult m : result.modules) {
                if (isValidSingleModuleName(m.name)) mods.add(m.name);
            }
            for (RustPackBridge.RewritePackModuleResult m : result.variants) {
                if (isValidSingleModuleName(m.name)) mods.add(m.name);
            }
        }
        Set<String> variants = new LinkedHashSet<>();
        if (explicitVariant != null && !explicitVariant.trim().isEmpty() && isAsciiAlnum(explicitVariant.trim())) {
            variants.add(explicitVariant.trim());
        }
        if (result != null) {
            for (RustPackBridge.RewritePackModuleResult m : result.variants) {
                if (m.variant != null && isAsciiAlnum(m.variant)) variants.add(m.variant);
            }
        }
        if (gameDir != null) {
            File gt = new File(gameDir, "game.tsv");
            if (gt.isFile()) {
                try {
                    for (String raw : Files.readAllLines(gt.toPath(), StandardCharsets.UTF_8)) {
                        String trimmed = raw.trim();
                        if (trimmed.isEmpty() || trimmed.startsWith("#")) continue;
                        String[] cols = raw.split("\t", -1);
                        if ("modules".equals(cols[0].trim())) {
                            for (int i = 1; i < cols.length; i++) {
                                for (String tok : cols[i].trim().split("\\s+")) {
                                    if (isValidSingleModuleName(tok)) mods.add(tok);
                                }
                            }
                        } else if ("variant".equals(cols[0].trim()) && cols.length >= 2) {
                            String v = cols[1].trim();
                            if (isAsciiAlnum(v)) variants.add(v);
                            if (cols.length >= 3 && !cols[2].trim().isEmpty()) {
                                for (String tok : cols[2].trim().replace(',', ' ').split("\\s+")) {
                                    if (isValidSingleModuleName(tok)) mods.add(tok);
                                }
                            }
                        }
                    }
                } catch (IOException ignored) { /* best-effort cleanup */ }
            }
        }
        for (String m : mods) {
            cleanRewriteOutputs(outPackDir, m);
        }
        for (String v : variants) {
            File vDir = new File(outPackDir, v);
            if (vDir.isDirectory()) {
                for (String m : mods) {
                    cleanRewriteOutputs(vDir, m);
                }
                String[] rem = vDir.list();
                if (rem != null && rem.length == 0) {
                    vDir.delete();
                }
            }
        }
    }

    private static boolean isValidPackDumpSpec(String spec) {
        File direct = new File(spec);
        if (direct.isDirectory()) {
            return true;
        }
        if (direct.isFile()) {
            return direct.getName().toLowerCase(Locale.ROOT).endsWith(".nup");
        }
        int hash = spec.lastIndexOf('#');
        if (hash > 0 && hash < spec.length() - 1) {
            File nup = new File(spec.substring(0, hash));
            return nup.isFile() && nup.getName().toLowerCase(Locale.ROOT).endsWith(".nup");
        }
        return false;
    }

    private static boolean isAsciiAlnum(String s) {
        if (s == null || s.isEmpty()) return false;
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9');
            if (!ok) return false;
        }
        return true;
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
